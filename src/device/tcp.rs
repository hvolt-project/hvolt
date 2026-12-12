//! TCP device connections: the connected-target registry, real hdc sessions, daemon probes
//! (`checkserver`) and the rows `device list` discovers.
//!
//! hdc keeps TCP devices inside its long-running server: `hdc tconn <ip:port>` adds one,
//! `hdc tconn <ip:port> -remove` drops it, and `hdc list targets` reports what the server
//! holds. hvolt is one process per command and has no server, so the equivalent state lives in
//! `~/.hvolt/tcp-targets.json`, and every command that needs a device re-opens the session.
//!
//! "Connected" therefore means a real hdc session was opened and authenticated (the opening
//! frame, the RSA challenge if the daemon asks for one, then one command on the task channel),
//! not that a TCP port accepted a socket. `device list` re-probes registered addresses within a
//! short budget so a stale entry is reported as `Configured` instead of being claimed live.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::device::hdc_proto::{self, HostIdentity, ServerProbe};
use crate::device::registry::DeviceEntry;
use crate::sdk::manage as sdk;

/// `hdcd` listens on 8710 by default (hdc's own default server port).
pub(crate) const DEFAULT_PORT: u16 = 8710;
/// Host used when the address is given as a bare port.
pub(crate) const LOOPBACK: &str = "127.0.0.1";
/// Protocol version every request announces.
const PROTOCOL_VERSION: &str = "Ver: 3.2.0";
/// Budget for `tconn`: TCP connect + handshake + one reachability command.
const TCONN_TIMEOUT: Duration = Duration::from_secs(20);
/// Budget for one discovery or `checkserver` probe. A dead address must not stall `device list`.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
/// `device list` state for an address the daemon answered from.
const CONNECTED: &str = "Connected";
/// `device list` state for a registered address that did not answer.
const CONFIGURED: &str = "Configured";

/// One address the registry keeps, plus when it last authenticated.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TcpTarget {
    pub addr: String,
    /// Unix seconds of the last successful `tconn`.
    #[serde(default)]
    pub connected_at: u64,
}

/// On-disk shape of the registry. A separate file keeps `config.json`'s documented keys stable.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct RegistryFile {
    #[serde(default)]
    targets: Vec<TcpTarget>,
}

/// What one `tconn` call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TconnReport {
    pub addr: String,
    /// True when an existing record was dropped.
    pub removed: bool,
    /// True when the address was already in the registry before this call.
    pub already_registered: bool,
    /// The protocol version the authenticated daemon answered with (`""` when it said nothing).
    pub version: String,
    /// The install target after the call (`None` when the config names none).
    pub target: Option<String>,
}

/// What `checkserver` learned about one daemon address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerCheck {
    pub addr: String,
    pub probe: ServerProbe,
}

/// Where the connected-target registry lives.
pub(crate) fn registry_path() -> PathBuf {
    sdk::home_dir().join(".hvolt").join("tcp-targets.json")
}

/// `[ip:]port` -> `host:port`. A bare port means loopback; an IPv6 literal must be bracketed.
pub(crate) fn parse_addr(spec: &str) -> Result<String, String> {
    let text = spec.trim();
    if text.is_empty() {
        return Err("device address is empty".to_string());
    }
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| format!("address {spec:?}: missing ']'"))?;
        let port = tail
            .strip_prefix(':')
            .ok_or_else(|| format!("address {spec:?}: missing the port after ']'"))?;
        (host.to_string(), port)
    } else if let Some((host, port)) = text.rsplit_once(':') {
        if host.contains(':') {
            return Err(format!(
                "address {spec:?} looks like a bare IPv6 literal; write it as [{host}]:{port}"
            ));
        }
        (host.to_string(), port)
    } else {
        (String::new(), text)
    };
    let port: u16 = port
        .parse()
        .map_err(|_| format!("address {spec:?}: {port:?} is not a TCP port"))?;
    if port == 0 {
        return Err(format!("address {spec:?}: port 0 cannot be connected to"));
    }
    if host.is_empty() {
        return Ok(format!("{LOOPBACK}:{port}"));
    }
    if host.contains(':') {
        // Keep the brackets: the result is parsed again as `host:port` by the transport.
        return Ok(format!("[{host}]:{port}"));
    }
    Ok(format!("{host}:{port}"))
}

/// The address this call names: `--server`/`-s` or the positional one, and exactly one.
pub(crate) fn resolved_addr(
    positional: Option<&str>,
    server: Option<&str>,
) -> Result<String, String> {
    match (positional, server) {
        (Some(addr), Some(server)) if addr.trim() != server.trim() => Err(format!(
            "two different addresses given ({addr:?} and {server:?}); name the device once"
        )),
        (Some(addr), _) => parse_addr(addr),
        (None, Some(server)) => parse_addr(server),
        (None, None) => {
            Err("no device address: give <ip>:<port> or --server <ip>:<port>".to_string())
        }
    }
}

/// Read the registry from an explicit path, so tests never touch `$HOME`. A missing or
/// unreadable file is an empty registry, so listing works before the first `tconn` and after
/// the file is deleted by hand.
pub(crate) fn load_from(path: &Path) -> Vec<TcpTarget> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return Vec::new(),
    };
    serde_json::from_str::<RegistryFile>(&text)
        .map(|file| file.targets)
        .unwrap_or_default()
}

/// Replace the registry in one rename, so a crash never leaves a half-written file.
fn save_to(path: &Path, targets: &[TcpTarget]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    let body = serde_json::to_string_pretty(&RegistryFile {
        targets: targets.to_vec(),
    })
    .map_err(|e| format!("encode registry: {e}"))?;
    let staged = path.with_extension("json.hvolt-new");
    std::fs::write(&staged, body).map_err(|e| format!("write {}: {e}", staged.display()))?;
    std::fs::rename(&staged, path).map_err(|e| format!("rename {}: {e}", staged.display()))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// `hdc tconn [ip:]port [-remove]`: connect for real and record the address, or drop the record.
///
/// The address is also adopted as the install target when no target is configured yet, so the
/// next `device shell`/`file` names it without `-d`.
pub(crate) fn tconn(
    positional: Option<&str>,
    server: Option<&str>,
    remove: bool,
) -> Result<TconnReport, String> {
    let addr = resolved_addr(positional, server)?;
    let identity = if remove {
        None
    } else {
        Some(HostIdentity::load_from_home()?)
    };
    let mut report = tconn_at(&addr, remove, identity.as_ref(), &registry_path())?;
    let mut cfg = sdk::load_global_config_checked()?;
    if remove {
        if cfg.device_target == addr {
            cfg.device_target.clear();
            sdk::save_global_config(&cfg)?;
        }
    } else if cfg.device_target.is_empty() {
        cfg.device_target.clone_from(&addr);
        sdk::save_global_config(&cfg)?;
    }
    report.target = (!cfg.device_target.is_empty()).then(|| cfg.device_target.clone());
    Ok(report)
}

/// The registry part of `tconn`, with the registry path and identity passed in for tests.
///
/// Connecting means: open a session (the same opening frame + RSA challenge every other command
/// uses), then run one command so a daemon that authenticates but whose task channel is broken is
/// not recorded as a device.
pub(crate) fn tconn_at(
    addr: &str,
    remove: bool,
    identity: Option<&HostIdentity>,
    registry: &Path,
) -> Result<TconnReport, String> {
    let mut targets = load_from(registry);
    let existing = targets.iter().position(|target| target.addr == addr);
    if remove {
        if let Some(index) = existing {
            targets.remove(index);
            save_to(registry, &targets)?;
        }
        return Ok(TconnReport {
            addr: addr.to_string(),
            removed: existing.is_some(),
            already_registered: existing.is_some(),
            version: String::new(),
            target: None,
        });
    }

    let (mut conn, peer) =
        hdc_proto::open_session_report(addr, PROTOCOL_VERSION, identity, TCONN_TIMEOUT)?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    let argv = ["bm".to_string(), "get".to_string(), "-u".to_string()];
    let run = crate::device::shell::run_argv(&mut conn, &argv, TCONN_TIMEOUT, &stop)
        .map_err(|error| format!("{addr}: handshake succeeded but no command ran: {error}"))?;
    if !matches!(run.end, crate::device::shell::ShellEnd::Exited(_)) {
        return Err(format!(
            "{addr}: handshake succeeded but the task channel ended ({:?})",
            run.end
        ));
    }

    let entry = TcpTarget {
        addr: addr.to_string(),
        connected_at: unix_now(),
    };
    match existing {
        Some(index) => targets[index] = entry,
        None => targets.push(entry),
    }
    save_to(registry, &targets)?;
    Ok(TconnReport {
        addr: addr.to_string(),
        removed: false,
        already_registered: existing.is_some(),
        version: peer.version,
        target: None,
    })
}

/// `hdc checkserver`: check that the daemon answers at `--server`, or at the configured target.
pub(crate) fn checkserver(server: Option<&str>) -> Result<ServerCheck, String> {
    let addr = match server {
        Some(spec) => parse_addr(spec)?,
        None => {
            let cfg = sdk::load_global_config();
            if cfg.device_target.is_empty() {
                format!("{LOOPBACK}:{DEFAULT_PORT}")
            } else {
                parse_addr(&cfg.device_target)?
            }
        }
    };
    let probe = hdc_proto::probe_server(&addr, PROTOCOL_VERSION, PROBE_TIMEOUT)?;
    Ok(ServerCheck { addr, probe })
}

/// The rows the registry contributes to `device list`; each registered address is probed when
/// `probe` is true, so `--no-probe` lists the registry without contacting anything.
pub(crate) fn discover(probe: bool) -> Vec<DeviceEntry> {
    discover_from(&registry_path(), probe, |addr| {
        hdc_proto::probe_server(addr, PROTOCOL_VERSION, PROBE_TIMEOUT)
    })
}

/// Discovery with the registry path and the prober passed in, for tests.
pub(crate) fn discover_from<F>(registry: &Path, probe: bool, mut prober: F) -> Vec<DeviceEntry>
where
    F: FnMut(&str) -> Result<ServerProbe, String>,
{
    load_from(registry)
        .into_iter()
        .map(|target| row_for(&target.addr, probe, &mut prober))
        .collect()
}

fn row_for<F>(addr: &str, probe: bool, prober: &mut F) -> DeviceEntry
where
    F: FnMut(&str) -> Result<ServerProbe, String>,
{
    let (state, description) = if !probe {
        (
            CONFIGURED,
            "registered TCP connection (not probed; `--no-probe`)".to_string(),
        )
    } else {
        match prober(addr) {
            Ok(info) => {
                let version = if info.version.is_empty() {
                    "version unknown".to_string()
                } else {
                    info.version
                };
                (
                    CONNECTED,
                    format!("hdc daemon answered the handshake ({version})"),
                )
            }
            Err(error) => (
                CONFIGURED,
                format!("registered TCP connection (probe failed: {error})"),
            ),
        }
    };
    DeviceEntry {
        serial: addr.to_string(),
        state: state.to_string(),
        transport: "TCP".to_string(),
        connection: addr.to_string(),
        description,
        source: "tcp".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::fake_daemon::FrameIo;
    use crate::device::hdc_proto::{SessionHandShake, HANDSHAKE_MESSAGE};
    use std::time::Duration;

    fn scratch(tag: &str) -> PathBuf {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let path = base.join("device-tests").join(format!(
            "{tag}-{}-{:08x}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&path).expect("create test directory");
        path
    }

    /// Answer the opening handshake frame the way a daemon does.
    fn reply_handshake(io: &mut FrameIo, auth_type: u32, banner: &str) {
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, 1, "handshake frame");
        let request = SessionHandShake::decode(&payload).expect("handshake decodes");
        let reply = SessionHandShake {
            banner: banner.to_string(),
            auth_type,
            session_id: request.session_id,
            connect_key: request.connect_key,
            buf: String::new(),
            version: "Ver: 3.2.0".to_string(),
        };
        io.send(0, 1, &reply.encode());
    }

    #[test]
    fn a_bare_port_means_loopback() {
        assert_eq!(parse_addr("8710").unwrap(), "127.0.0.1:8710");
        assert_eq!(parse_addr(" 8710 ").unwrap(), "127.0.0.1:8710");
    }

    #[test]
    fn host_and_port_are_kept_verbatim() {
        assert_eq!(parse_addr("192.168.1.2:8710").unwrap(), "192.168.1.2:8710");
        assert_eq!(parse_addr("[::1]:8710").unwrap(), "[::1]:8710");
    }

    #[test]
    fn malformed_addresses_are_refused() {
        for spec in ["", "host:", "[::1]", "1.2.3.4:0", "1.2.3.4:99999", "::1"] {
            assert!(parse_addr(spec).is_err(), "{spec:?} must be refused");
        }
    }

    #[test]
    fn exactly_one_address_source_is_required() {
        assert!(resolved_addr(None, None).is_err());
        assert!(resolved_addr(Some("8710"), None).is_ok());
        assert!(resolved_addr(None, Some("8710")).is_ok());
        assert!(resolved_addr(Some("1.2.3.4:8710"), Some("1.2.3.5:8710")).is_err());
        assert!(resolved_addr(Some("8710"), Some("8710")).is_ok());
    }

    #[test]
    fn the_registry_round_trips_without_leaving_a_staged_file() {
        let dir = scratch("tcp-registry");
        let path = dir.join("tcp-targets.json");
        assert!(load_from(&path).is_empty());
        let targets = vec![TcpTarget {
            addr: "10.0.0.1:8710".to_string(),
            connected_at: 7,
        }];
        save_to(&path, &targets).expect("the registry saves");
        assert_eq!(load_from(&path), targets);
        assert!(!path.with_extension("json.hvolt-new").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn discovery_marks_an_answering_address_connected_and_a_silent_one_configured() {
        let dir = scratch("tcp-discover");
        let path = dir.join("tcp-targets.json");
        save_to(
            &path,
            &[
                TcpTarget {
                    addr: "10.0.0.1:8710".to_string(),
                    connected_at: 1,
                },
                TcpTarget {
                    addr: "10.0.0.2:8710".to_string(),
                    connected_at: 2,
                },
            ],
        )
        .expect("registry saves");
        let rows = discover_from(&path, true, |addr| {
            if addr == "10.0.0.1:8710" {
                Ok(ServerProbe {
                    version: "Ver: 3.2.0".to_string(),
                    auth_type: 4,
                    banner: HANDSHAKE_MESSAGE.to_string(),
                    connect_key: addr.to_string(),
                })
            } else {
                Err("connection refused".to_string())
            }
        });
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].serial, "10.0.0.1:8710");
        assert_eq!(rows[0].transport, "TCP");
        assert_eq!(rows[0].source, "tcp");
        assert_eq!(rows[0].state, CONNECTED);
        assert!(rows[0].description.contains("Ver: 3.2.0"));
        assert_eq!(rows[1].state, CONFIGURED);
        assert!(rows[1].description.contains("connection refused"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn discovery_without_probe_contacts_nothing() {
        let dir = scratch("tcp-no-probe");
        let path = dir.join("tcp-targets.json");
        save_to(
            &path,
            &[TcpTarget {
                addr: "10.0.0.9:8710".to_string(),
                connected_at: 0,
            }],
        )
        .expect("registry saves");
        let rows = discover_from(&path, false, |_addr| {
            panic!("--no-probe must not contact the daemon")
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].state, CONFIGURED);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn checkserver_reports_the_answering_daemon() {
        let daemon = crate::device::fake_daemon::FakeDaemon::start(|io| {
            reply_handshake(io, 4, HANDSHAKE_MESSAGE)
        });
        let probe =
            hdc_proto::probe_server(daemon.addr(), PROTOCOL_VERSION, Duration::from_secs(5))
                .expect("probe succeeds");
        assert_eq!(probe.version, "Ver: 3.2.0");
        assert_eq!(probe.auth_type, 4);
        assert_eq!(probe.banner, HANDSHAKE_MESSAGE);
    }

    #[test]
    fn checkserver_refuses_a_service_that_does_not_speak_hdc() {
        let daemon = crate::device::fake_daemon::FakeDaemon::start(|io| {
            reply_handshake(io, 4, "HTTP/1.1 200 OK");
        });
        let error =
            hdc_proto::probe_server(daemon.addr(), PROTOCOL_VERSION, Duration::from_secs(5))
                .expect_err("a foreign service is not a device");
        assert!(error.contains("not the hdc banner"), "{error}");
    }

    #[test]
    fn tconn_authenticates_runs_one_command_and_records_the_address() {
        let daemon = crate::device::fake_daemon::FakeDaemon::start(|io| {
            reply_handshake(io, 4, HANDSHAKE_MESSAGE);
            let (protect, payload) = io.recv();
            assert_eq!(protect.command_flag, 1001, "execute frame");
            let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
            assert!(command.contains("bm"), "reachability command: {command}");
            let channel = protect.channel_id;
            io.send(channel, 10, b"com.example\n");
            io.send(
                channel,
                10,
                &crate::device::fake_daemon::exit_record(
                    &crate::device::fake_daemon::nonce_of(&command),
                    0,
                ),
            );
            io.send(channel, 2, &[1]);
        });
        let dir = scratch("tcp-tconn");
        let path = dir.join("tcp-targets.json");
        let report = tconn_at(daemon.addr(), false, None, &path).expect("tconn succeeds");
        assert!(!report.removed);
        assert!(!report.already_registered);
        assert_eq!(report.version, "Ver: 3.2.0");
        let stored = load_from(&path);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].addr, daemon.addr());

        let report = tconn_at(daemon.addr(), true, None, &path).expect("remove succeeds");
        assert!(report.removed);
        assert!(load_from(&path).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tconn_without_an_identity_refuses_a_daemon_that_demands_a_key() {
        let daemon = crate::device::fake_daemon::FakeDaemon::start(|io| {
            reply_handshake(io, 3, HANDSHAKE_MESSAGE);
        });
        let dir = scratch("tcp-auth");
        let path = dir.join("tcp-targets.json");
        let error = tconn_at(daemon.addr(), false, None, &path)
            .expect_err("a key is required and none was given");
        assert!(error.contains("authentication"), "{error}");
        assert!(
            load_from(&path).is_empty(),
            "a failed tconn records nothing"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn removing_an_absent_address_is_reported_and_writes_nothing() {
        let dir = scratch("tcp-absent");
        let path = dir.join("tcp-targets.json");
        let report = tconn_at("10.9.9.9:8710", true, None, &path).expect("removal is idempotent");
        assert!(!report.removed);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}

// ─── LAN discovery (hdc discover) ───────────────────────────────────────────────────────────

/// The UDP probe hdc broadcasts: `HANDSHAKE_MESSAGE = "OHOS HDC"` (`hdc:src/common/define.h`).
pub(crate) const DISCOVERY_PROBE: &[u8] = b"OHOS HDC";

/// One daemon that answered the LAN broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LanDevice {
    pub addr: String,
    pub port: u16,
}

/// A daemon answers `OHOS HDC-<tcpListenPort>` (`daemon_tcp.cpp` `TransmitConfig`, a
/// `"%s-%d"` of the banner and the TCP listen port); anything else is not a daemon answer.
pub(crate) fn parse_discovery_answer(payload: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(payload).ok()?.trim();
    if !text.starts_with("OHOS HDC") {
        return None;
    }
    let port = text.rsplit_once('-')?.1.trim().parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

/// Every IPv4 subnet broadcast address of this host (from `getifaddrs`, the same interface
/// enumeration hdc's `BroadcastFindDaemon` walks), plus the limited broadcast address.
#[allow(unsafe_code)] // documented site: getifaddrs read-only interface enumeration
fn ipv4_broadcasts() -> Vec<std::net::Ipv4Addr> {
    // The interface walk below is Unix-only, so on Windows the list stays the limited
    // broadcast address and nothing is appended.
    #[allow(unused_mut)]
    let mut out: Vec<std::net::Ipv4Addr> = vec![std::net::Ipv4Addr::BROADCAST];
    #[cfg(unix)]
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut cursor = ifap;
        while !cursor.is_null() {
            let entry = &*cursor;
            if !entry.ifa_addr.is_null() && !entry.ifa_netmask.is_null() {
                let family = (*entry.ifa_addr).sa_family as i32;
                if family == libc::AF_INET {
                    let addr = (*(entry.ifa_addr as *const libc::sockaddr_in))
                        .sin_addr
                        .s_addr;
                    let mask = (*(entry.ifa_netmask as *const libc::sockaddr_in))
                        .sin_addr
                        .s_addr;
                    if addr != 0 && mask != 0 {
                        let broadcast = std::net::Ipv4Addr::from(u32::from_be(addr | !mask));
                        if !out.contains(&broadcast) {
                            out.push(broadcast);
                        }
                    }
                }
            }
            cursor = entry.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    out
}

/// Broadcast the hdc UDP probe on every local subnet and collect the daemons that answer within
/// `timeout`. Read-only: no registry entry is written and no session is opened.
pub(crate) fn discover_lan(port: u16, timeout: Duration) -> Result<Vec<LanDevice>, String> {
    use std::net::UdpSocket;
    // Two shapes are accepted on purpose: hdc's own daemon answers to the sender's IP on port
    // 8710 (`daemon_tcp.cpp:TransmitConfig`), while some builds answer the source port. The
    // probe goes out from both sockets, and either answer is parsed by its payload.
    let mut sockets: Vec<UdpSocket> = Vec::new();
    match UdpSocket::bind(("0.0.0.0", port)) {
        Ok(socket) => sockets.push(socket),
        Err(error) => {
            let fallback = UdpSocket::bind(("0.0.0.0", 0)).map_err(|fallback| {
                format!("bind the discovery socket on UDP {port}: {error}; fallback: {fallback}")
            })?;
            sockets.push(fallback);
        }
    }
    sockets.push(
        UdpSocket::bind(("0.0.0.0", 0))
            .map_err(|error| format!("bind the second discovery socket: {error}"))?,
    );
    let mut sent = 0usize;
    let mut last_error = None;
    for socket in &sockets {
        if let Err(error) = socket.set_broadcast(true) {
            last_error = Some(error.to_string());
            continue;
        }
        for broadcast in ipv4_broadcasts() {
            match socket.send_to(DISCOVERY_PROBE, (broadcast, port)) {
                Ok(_) => sent += 1,
                Err(error) => last_error = Some(error.to_string()),
            }
        }
    }
    if sent == 0 {
        return Err(format!(
            "no local IPv4 interface could send the broadcast: {}",
            last_error.unwrap_or_else(|| "getifaddrs returned no subnet".to_string())
        ));
    }
    let deadline = std::time::Instant::now() + timeout;
    let mut found: Vec<LanDevice> = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        for socket in &sockets {
            socket
                .set_read_timeout(Some(remaining.min(Duration::from_millis(100))))
                .map_err(|error| format!("set the discovery timeout: {error}"))?;
            match socket.recv_from(&mut buffer) {
                Ok((bytes, source)) => {
                    if let Some(port) = parse_discovery_answer(&buffer[..bytes]) {
                        let addr = format!("{}:{}", source.ip(), port);
                        if !found.iter().any(|device| device.addr == addr) {
                            found.push(LanDevice { addr, port });
                        }
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.kind() == std::io::ErrorKind::TimedOut => {}
                Err(error) => return Err(format!("receive a discovery answer: {error}")),
            }
        }
    }
    found.sort_by(|left, right| left.addr.cmp(&right.addr));
    Ok(found)
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn a_daemon_answer_carries_its_tcp_port() {
        assert_eq!(parse_discovery_answer(b"OHOS HDC-8710"), Some(8710));
        assert_eq!(parse_discovery_answer(b"OHOS HDC-5555\n"), Some(5555));
        assert_eq!(parse_discovery_answer(b"OHOS HDC"), None);
        assert_eq!(parse_discovery_answer(b"OHOS HDC-0"), None);
        assert_eq!(parse_discovery_answer(b"something else-8710"), None);
        assert_eq!(parse_discovery_answer(b"\xff\xfe"), None);
    }

    #[test]
    fn the_probe_is_the_documented_handshake_banner() {
        assert_eq!(DISCOVERY_PROBE, b"OHOS HDC");
    }
}

// ─── TCP subnet scan (DEV-01) ───────────────────────────────────────────────────────────────
//
// hdc only finds daemons by broadcast (`hdc discover`, the UDP probe above) and by an address the
// user already knows (`hdc tconn`). A device whose daemon is reachable but which does not answer
// the broadcast — another VLAN, a daemon bound to a routable address — is therefore invisible
// until someone types its address. The scan closes that gap with the *same* read-only probe
// `checkserver` uses: a TCP connect, the opening `SessionHandShake` frame, and the daemon's
// banner as the positive answer. No command runs and no registry entry is written, so a scan is
// discovery, not a connection: nothing on a scanned host is touched beyond that one frame.
//
// Bounds are part of the grammar: `/24`..`/32` (at most 254 hosts), one port, a whole-scan
// deadline and a per-host connect timeout. A `/8` typo is refused instead of probing 16M hosts.

/// One scan the user asked for: a masked IPv4 network, one port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScanPlan {
    pub network: std::net::Ipv4Addr,
    pub prefix: u8,
    pub port: u16,
}

/// The hosts a plan probes, in increasing order. `/24` and narrower keep the network and
/// broadcast addresses out; `/31` and `/32` have no such pair and probe every address they name.
pub(crate) fn scan_hosts(plan: &ScanPlan) -> Vec<std::net::Ipv4Addr> {
    let base = u32::from(plan.network);
    let size = 1u32 << (32 - u32::from(plan.prefix));
    let mut hosts = Vec::new();
    if plan.prefix >= 31 {
        for offset in 0..size {
            hosts.push(std::net::Ipv4Addr::from(base + offset));
        }
    } else {
        for offset in 1..size - 1 {
            hosts.push(std::net::Ipv4Addr::from(base + offset));
        }
    }
    hosts
}

/// `192.168.3.0/24`, `10.1.2.3` (a single host) or `10.1.2.0/30`; the port comes from the flag.
pub(crate) fn parse_scan(spec: &str, port: u16) -> Result<ScanPlan, String> {
    let text = spec.trim();
    if text.is_empty() {
        return Err("scan address is empty".to_string());
    }
    let (addr_text, prefix) = match text.rsplit_once('/') {
        Some((addr_text, prefix_text)) => {
            let prefix = prefix_text
                .parse::<u8>()
                .map_err(|_| format!("scan prefix {prefix_text:?} is not 0..32"))?;
            (addr_text, prefix)
        }
        None => (text, 32),
    };
    let address: std::net::Ipv4Addr = addr_text
        .parse()
        .map_err(|_| format!("scan address {addr_text:?} is not an IPv4 address"))?;
    if !(24..=32).contains(&prefix) {
        return Err(format!(
            "scan prefix /{prefix} is out of bounds: a scan covers /24../32 (at most 254 hosts)"
        ));
    }
    if port == 0 {
        return Err("scan port is 0".to_string());
    }
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(prefix))
    };
    let network = std::net::Ipv4Addr::from(u32::from(address) & mask);
    Ok(ScanPlan {
        network,
        prefix,
        port,
    })
}

/// One daemon the scan found, with the version it answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanHit {
    pub addr: String,
    pub version: String,
}

/// Workers the scan keeps in flight; a /24 finishes in a few rounds at this width.
pub(crate) const SCAN_WORKERS: usize = 32;
/// Per-host connect budget: a live host on the LAN answers in milliseconds, a dead one must not
/// hold a worker. The whole scan still stops at `budget`.
pub(crate) const SCAN_HOST_TIMEOUT: Duration = Duration::from_millis(400);

/// Probe every host of `plan` in parallel and return the daemons that answered within `budget`.
/// Read-only: one opening frame per reachable host, no command, no registry write.
pub(crate) fn scan_subnet(plan: &ScanPlan, budget: Duration) -> Vec<ScanHit> {
    let hosts = scan_hosts(plan);
    let deadline = std::time::Instant::now() + budget;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let hits = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..SCAN_WORKERS.min(hosts.len()) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if index >= hosts.len() {
                    return;
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return;
                }
                let timeout = SCAN_HOST_TIMEOUT.min(remaining);
                let addr = format!("{}:{}", hosts[index], plan.port);
                if let Ok(probe) = hdc_proto::probe_server(&addr, PROTOCOL_VERSION, timeout) {
                    hits.lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .push(ScanHit {
                            addr,
                            version: probe.version,
                        });
                }
            });
        }
    });
    let mut hits = hits
        .into_inner()
        .unwrap_or_else(|poison| poison.into_inner());
    hits.sort_by(|left, right| left.addr.cmp(&right.addr));
    hits
}

/// The default whole-scan budget: a /24 on a quiet LAN needs far less; a saturated one still
/// stops here instead of holding the CLI.
pub(crate) const SCAN_BUDGET: Duration = Duration::from_secs(20);

#[cfg(test)]
mod scan_tests {
    use super::*;

    #[test]
    fn the_scan_grammar_is_bounded_to_a_24() {
        let plan = parse_scan("192.168.3.0/24", DEFAULT_PORT).expect("/24 accepted");
        assert_eq!(plan.network, std::net::Ipv4Addr::new(192, 168, 3, 0));
        assert_eq!(plan.prefix, 24);
        assert_eq!(
            scan_hosts(&plan).len(),
            254,
            "network and broadcast stay out"
        );
        assert!(!scan_hosts(&plan).contains(&std::net::Ipv4Addr::new(192, 168, 3, 0)));
        assert!(!scan_hosts(&plan).contains(&std::net::Ipv4Addr::new(192, 168, 3, 255)));
        // Host bits are masked, so a typo like 192.168.3.77/24 means the same network.
        let masked = parse_scan("192.168.3.77/24", DEFAULT_PORT).expect("host bits mask");
        assert_eq!(masked.network, std::net::Ipv4Addr::new(192, 168, 3, 0));
        // A single host is a /32.
        let single = parse_scan("10.1.2.3", 5555).expect("bare address is one host");
        assert_eq!(single.prefix, 32);
        assert_eq!(single.port, 5555);
        assert_eq!(
            scan_hosts(&single),
            vec![std::net::Ipv4Addr::new(10, 1, 2, 3)]
        );
        // The pair-only prefixes keep both addresses.
        let pair = parse_scan("10.1.2.0/31", DEFAULT_PORT).expect("/31 accepted");
        assert_eq!(scan_hosts(&pair).len(), 2);
        // Everything wider than a /24 is refused before a socket is opened.
        for bad in [
            "10.0.0.0/8",
            "10.0.0.0/16",
            "10.0.0.0/23",
            "10.0.0.0/33",
            "not-an-address",
            "",
        ] {
            assert!(
                parse_scan(bad, DEFAULT_PORT).is_err(),
                "{bad:?} must be refused"
            );
        }
        assert!(parse_scan("10.0.0.0/24", 0).is_err(), "port 0 is refused");
    }

    /// Answer the opening handshake frame the way a daemon does (the same shape `tests` uses).
    fn reply_handshake(io: &mut crate::device::fake_daemon::FrameIo, auth_type: u32, banner: &str) {
        use crate::device::hdc_proto::SessionHandShake;
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, 1, "handshake frame");
        let request = SessionHandShake::decode(&payload).expect("handshake decodes");
        let reply = SessionHandShake {
            banner: banner.to_string(),
            auth_type,
            session_id: request.session_id,
            connect_key: request.connect_key,
            buf: String::new(),
            version: "Ver: 3.2.0".to_string(),
        };
        io.send(0, 1, &reply.encode());
    }

    #[test]
    fn a_loopback_daemon_is_found_by_the_read_only_handshake() {
        use crate::device::fake_daemon::FakeDaemon;
        // One scan hits the fake daemon once: /32 over loopback.
        let daemon = FakeDaemon::start(|io| reply_handshake(io, 4, "OHOS HDC"));
        let port = daemon
            .addr()
            .rsplit_once(':')
            .expect("addr:port")
            .1
            .parse::<u16>()
            .expect("port");
        let plan = parse_scan("127.0.0.1", port).expect("/32 plan");
        let hits = scan_subnet(&plan, Duration::from_secs(3));
        assert_eq!(hits.len(), 1, "one daemon, one hit: {hits:?}");
        assert_eq!(hits[0].addr, daemon.addr());
        assert_eq!(hits[0].version, "Ver: 3.2.0");
    }

    #[test]
    fn a_port_that_is_not_a_daemon_is_not_reported() {
        // A plain listener that answers with a non-hdc banner must not become a device row.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = listener.local_addr().expect("addr").port();
        let plain = std::thread::spawn(move || {
            use std::io::Write;
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
            }
        });
        let plan = parse_scan("127.0.0.1", port).expect("/32 plan");
        let hits = scan_subnet(&plan, Duration::from_secs(2));
        assert!(
            hits.is_empty(),
            "a non-hdc answer is not a device: {hits:?}"
        );
        let _ = plain.join();
    }

    #[test]
    fn an_empty_network_costs_one_budget_not_one_host_at_a_time() {
        // 127.0.0.0/30: three probe-able addresses, none listening, one budget.
        let plan = parse_scan("127.0.0.0/30", 1).expect("/30 plan");
        let started = std::time::Instant::now();
        let hits = scan_subnet(&plan, Duration::from_millis(900));
        assert!(hits.is_empty(), "{hits:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the budget bounds the scan, took {:?}",
            started.elapsed()
        );
    }
}
