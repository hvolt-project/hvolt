//! Subservers: `hdc spawn-sub -i <serial> -o <listen>` / `hdc killall-sub`.
//!
//! The SDK's `hdc` help documents the surface ("Spawn a subserver process - `-i`: specify the
//! device serial number - `-o`: specify the listen address", plus `killall-sub`). The
//! subserver manager itself is not in the open source tree (`developtools_hdc` has no
//! `subserver_manager.cpp`; only the SDK binary carries those strings), so hvolt implements the
//! documented behaviour with its own state directory: a child process listens on `<listen>` and
//! proxies every hdc client connection to the daemon address behind `<serial>`. A client can
//! therefore point at the subserver exactly like it points at a daemon (`device tconn
//! <subserver>`), and `killall-sub` stops the children hvolt started.
//!
//! Only TCP serials (`<ip>:<port>`) are accepted: hvolt has no USB/UART transport for the
//! subserver case, and pretending to open one would turn a missing device into a hang.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

/// One running subserver, as recorded on disk.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SubserverState {
    pub pid: u32,
    pub serial: String,
    pub listen: String,
}

/// Parse `-o [ip:]port` into an address the listener can bind.
pub(crate) fn listen_addr(listen: &str) -> Result<SocketAddr, String> {
    let listen = listen.trim();
    if listen.is_empty() {
        return Err("empty listen address".to_string());
    }
    if let Ok(addr) = listen.parse::<SocketAddr>() {
        return Ok(addr);
    }
    // A bare port binds the loopback interface, like hdc's `[ip:]port` default.
    let port = listen
        .parse::<u16>()
        .map_err(|_| format!("listen address must be <ip>:<port> or <port>, got {listen:?}"))?;
    Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
}

/// The daemon address a subserver forwards to. TCP only, and stated as such.
pub(crate) fn serial_daemon_addr(serial: &str) -> Result<SocketAddr, String> {
    serial
        .trim()
        .parse::<SocketAddr>()
        .map_err(|_| {
            format!(
                "subserver serial must be a TCP daemon address (<ip>:<port>); hvolt has no USB/UART subserver transport, got {serial:?}"
            )
        })
}

fn state_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .ok_or_else(|| "HOME is not set".to_string())?;
    let dir = PathBuf::from(home).join(".hvolt").join("subservers");
    std::fs::create_dir_all(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
    Ok(dir)
}

fn state_path(listen: &str) -> Result<PathBuf, String> {
    let port = listen_addr(listen)?.port();
    Ok(state_dir()?.join(format!("subserver-{port}.json")))
}

fn write_state(state: &SubserverState) -> Result<PathBuf, String> {
    let path = state_path(&state.listen)?;
    let body = serde_json::to_vec_pretty(state)
        .map_err(|error| format!("serialize subserver state: {error}"))?;
    std::fs::write(&path, body).map_err(|error| format!("write {}: {error}", path.display()))?;
    Ok(path)
}

fn read_states() -> Result<Vec<(PathBuf, SubserverState)>, String> {
    let dir = state_dir()?;
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(state) = serde_json::from_slice::<SubserverState>(&bytes) else {
            // A corrupt record is stale state: remove it instead of failing every kill.
            let _ = std::fs::remove_file(&path);
            continue;
        };
        out.push((path, state));
    }
    Ok(out)
}

/// Spawn the child process and record it. The child is the same binary in its hidden
/// `device subserver-run` mode; stdin/stdout/stderr are detached so the parent can exit.
pub(crate) fn spawn(serial: &str, listen: &str) -> Result<(SubserverState, PathBuf), String> {
    let serial_addr = serial_daemon_addr(serial)?;
    let listen_addr = listen_addr(listen)?;
    if listen_addr == serial_addr && listen_addr.port() == serial_addr.port() {
        return Err("the subserver listen address and the daemon address are the same".to_string());
    }
    let executable =
        std::env::current_exe().map_err(|error| format!("current executable: {error}"))?;
    let child = std::process::Command::new(&executable)
        .arg("device")
        .arg("subserver-run")
        .arg("-i")
        .arg(serial_addr.to_string())
        .arg("-o")
        .arg(listen_addr.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn {}: {error}", executable.display()))?;
    let state = SubserverState {
        pid: child.id(),
        serial: serial_addr.to_string(),
        listen: listen_addr.to_string(),
    };
    let path = write_state(&state)?;
    Ok((state, path))
}

/// Run the listening child. Blocks forever; each accepted connection is proxied to the daemon.
pub(crate) fn run_child(serial: &str, listen: &str) -> Result<(), String> {
    let daemon = serial_daemon_addr(serial)?;
    let listen = listen_addr(listen)?;
    let listener = TcpListener::bind(listen)
        .map_err(|error| format!("bind subserver on {listen}: {error}"))?;
    eprintln!("subserver listening on {listen} for {daemon}");
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        std::thread::spawn(move || {
            let _ = proxy(stream, daemon);
        });
    }
    Ok(())
}

fn proxy(client: TcpStream, daemon: SocketAddr) -> std::io::Result<()> {
    let _ = client.set_read_timeout(Some(Duration::from_secs(600)));
    let upstream = TcpStream::connect_timeout(&daemon, Duration::from_secs(15))?;
    let mut client_read = client.try_clone()?;
    let mut client_write = client;
    let mut daemon_read = upstream.try_clone()?;
    let mut daemon_write = upstream;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut client_read, &mut daemon_write);
        let _ = daemon_write.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut daemon_read, &mut client_write)?;
    let _ = client_write.shutdown(std::net::Shutdown::Write);
    Ok(())
}

/// Stop one recorded child. Unix gets SIGTERM so the accept loop ends; Windows has no signal
/// for a detached process, so the same request goes through `taskkill /F` (the child is started
/// with its stdio detached, so it shares no console and a Ctrl-C event would not reach it).
#[cfg(unix)]
#[allow(unsafe_code)] // documented site: SIGTERM to the recorded child pid
fn stop_pid(pid: u32) {
    unsafe {
        // SIGTERM: the child exits its accept loop; the record is removed either way.
        libc::kill(pid as i32, libc::SIGTERM);
    }
}

#[cfg(not(unix))]
fn stop_pid(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Kill every subserver this user recorded. Returns the states that were signalled.
pub(crate) fn kill_all() -> Result<Vec<SubserverState>, String> {
    let mut killed = Vec::new();
    for (path, state) in read_states()? {
        stop_pid(state.pid);
        let _ = std::fs::remove_file(&path);
        killed.push(state);
    }
    Ok(killed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_port_binds_loopback_and_an_address_is_kept() {
        assert_eq!(
            listen_addr("18710"),
            Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18710))
        );
        assert_eq!(
            listen_addr("127.0.0.1:18710"),
            Ok("127.0.0.1:18710".parse().unwrap())
        );
        assert!(listen_addr("").is_err());
        assert!(listen_addr("not-a-port").is_err());
    }

    #[test]
    fn only_tcp_serials_are_accepted() {
        assert!(serial_daemon_addr("192.168.3.5:8710").is_ok());
        assert!(serial_daemon_addr("COM5,921600").is_err());
        assert!(serial_daemon_addr("/dev/ttyUSB0,921600").is_err());
    }
}
