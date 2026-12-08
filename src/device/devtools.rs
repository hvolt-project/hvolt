//! Device interaction: logs, file transfer, uninstall.
//! Every operation resolves the install target the same way push/run do:
//! explicit device arg > persisted device_target > (remote host or local hdc).

use crate::device::file::{self, TransferReport};
use crate::device::hdc_proto::{self, HdcConn, HostIdentity};
use crate::device::shell::{self, ShellEnd, ShellRun};
use std::path::Path;
use std::time::Duration;

/// Resolve the target address the native transport understands: a USB serial
/// or `<host>:<port>` for a networked device.
pub(crate) fn target_addr_for(device: Option<&str>) -> Result<String, String> {
    if let Some(d) = device {
        if !d.trim().is_empty() {
            return Ok(d.trim().to_string());
        }
    }
    let cfg = crate::sdk::manage::load_global_config();
    if !cfg.device_target.is_empty() {
        return Ok(cfg.device_target);
    }
    Err("no device: pass one, or run `hvolt device connect <serial|ip:port>`".to_string())
}

pub(crate) fn host_identity() -> Result<HostIdentity, String> {
    HostIdentity::load_from_home()
}

/// Run one command on the device over the native hdc protocol and return its
/// output. No hdc binary is spawned.
pub(crate) fn sh(device: Option<&str>, cmdline: &str) -> Result<(String, String), String> {
    let addr = target_addr_for(device)?;
    let out = sh_line_at(&addr, cmdline, Duration::from_secs(90))?;
    Ok((addr, out))
}

/// Run an argv on the device: every element stays one argument, so a bundle name
/// can never turn into shell syntax.
pub(crate) fn sh_argv(device: Option<&str>, argv: &[String]) -> Result<(String, String), String> {
    let addr = target_addr_for(device)?;
    let out = sh_argv_at(&addr, argv, Duration::from_secs(90))?;
    Ok((addr, out))
}

/// Run one already-built `sh` line on an explicit address (no target lookup).
pub(crate) fn sh_line_at(addr: &str, cmdline: &str, idle: Duration) -> Result<String, String> {
    let mut conn = open_conn(addr, idle)?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run(&mut conn, cmdline, idle, &stop)?;
    shell_text(run)
}

/// Run an argv on an explicit address, argument boundaries preserved.
pub(crate) fn sh_argv_at(addr: &str, argv: &[String], idle: Duration) -> Result<String, String> {
    let mut conn = open_conn(addr, idle)?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(&mut conn, argv, idle, &stop)?;
    shell_text(run)
}

/// Connect and authenticate to `addr` for one command session.
pub(crate) fn open_conn(addr: &str, idle: Duration) -> Result<HdcConn, String> {
    hdc_proto::open_session(addr, "Ver: 3.2.0", &host_identity()?, idle)
}

/// The text a completed shell run leaves, or the reason it did not end cleanly.
fn shell_text(run: ShellRun) -> Result<String, String> {
    if run.trailing_after_exit {
        crate::ffi::trace("shell: output arrived after the exit record");
    }
    match run.end {
        ShellEnd::Exited(_) => Ok(String::from_utf8_lossy(&run.output).to_string()),
        end => Err(format!(
            "device shell ended without an exit status ({end:?}): {}",
            preview(&run.output)
        )),
    }
}

/// The head of a command's output, for a failure message that must show what happened.
pub(crate) fn preview(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let head: String = text.chars().take(200).collect();
    if text.chars().count() > 200 {
        format!("{head}…")
    } else {
        head
    }
}

// ─── log ───────────────────────────────────────────────────────────

#[derive(Default)]
pub struct LogOpts {
    pub level: Option<String>,  // D|I|W|E|F (hilog -L, comma list ok)
    pub tag: Option<String>,    // hilog -T, comma list up to 10
    pub domain: Option<String>, // hilog -D, comma list up to 5
    pub bundle: Option<String>, // client-side column match, + device pid filter when running
    pub keyword: Vec<String>,   // first goes to hilog -e regex, rest ANDed client-side
    pub follow: bool,
    pub crash: bool,
    pub tail: Option<usize>,
}

/// The command a follower should run: hilog without `-x` keeps printing instead of
/// dumping and exiting, which is what makes a real stream possible at all.
/// The legacy `hvolt log` surface: one dump of the kept lines, or a polling follower.
pub fn log(o: &LogOpts, device: Option<&str>) -> Result<(), String> {
    if o.follow {
        let mut seen: std::collections::HashSet<String> = Default::default();
        loop {
            let kept = log_lines(o, device)?;
            for l in kept {
                if seen.insert(l.clone()) {
                    println!("{}", l);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    for l in log_lines(o, device)? {
        println!("{}", l);
    }
    Ok(())
}

pub fn stream_command(o: &LogOpts, device: Option<&str>) -> Result<String, String> {
    let pid = match o.bundle.as_deref() {
        Some(bundle) => Some(resolve_pid(bundle, device)?),
        None => None,
    };
    let filter = filter_of(o);
    let argv = crate::device::log::hilog_follow_argv(&filter, pid.and_then(|pid| pid.parse().ok()));
    crate::device::shell::quote_argv(&argv).map_err(|e| e.to_string())
}

/// One dump of the matching lines, newest last. The embedder's streaming reader calls
/// this on a timer, so the filtering and the tail limit live in `device::log` rather than
/// in the printing path.
pub fn log_lines(o: &LogOpts, device: Option<&str>) -> Result<Vec<String>, String> {
    let filter = filter_of(o);
    let addr = target_addr_for(device)?;
    let mut conn = open_conn(&addr, crate::device::log::LOG_IDLE)?;
    let run = crate::device::log::run(&mut conn, &filter, crate::device::log::LOG_IDLE)
        .map_err(|e| e.to_string())?;
    Ok(run.entries.into_iter().map(|entry| entry.raw).collect())
}

/// The typed filter behind the legacy options object.
fn filter_of(o: &LogOpts) -> crate::device::log::LogFilter {
    let mut filter = crate::device::log::LogFilter::default();
    if let Some(level) = &o.level {
        filter.levels = level
            .split(',')
            .filter_map(|part| part.trim().chars().next())
            .map(|letter| letter.to_ascii_uppercase())
            .collect();
    }
    filter.tags = list_of(&o.tag);
    filter.domains = list_of(&o.domain);
    filter.bundle = o.bundle.clone();
    filter.keywords = o.keyword.clone();
    filter.crash = o.crash;
    filter.tail = o.tail;
    filter
}

fn list_of(value: &Option<String>) -> Vec<String> {
    value
        .as_ref()
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// hdc path to use ON the device host: registered path wins; build-host path
/// is a last resort; callers report which path was used.
pub(crate) fn resolve_pid(bundle: &str, device: Option<&str>) -> Result<String, String> {
    let addr = target_addr_for(device)?;
    let mut conn = open_conn(&addr, crate::device::log::LOG_IDLE)?;
    let pid = crate::device::log::resolve_pid(&mut conn, bundle, crate::device::log::LOG_IDLE)
        .map_err(|e| e.to_string())?;
    Ok(pid.to_string())
}

// ─── file transfer ─────────────────────────────────────────────────

/// Push one local file to `remote` on an explicit address.
pub(crate) fn push_at(
    addr: &str,
    local: &Path,
    remote: &str,
    bundle: Option<&str>,
    idle: Duration,
) -> Result<TransferReport, String> {
    let mut conn = open_conn(addr, idle)?;
    let options = file::PushOptions { bundle };
    let mut progress = |_sent: u64, _total: u64| {};
    file::push(&mut conn, local, remote, &options, &mut progress).map_err(String::from)
}

/// Pull one device file into `local` from an explicit address.
pub(crate) fn pull_at(
    addr: &str,
    remote: &str,
    local: &Path,
    idle: Duration,
) -> Result<TransferReport, String> {
    let mut conn = open_conn(addr, idle)?;
    let mut progress = |_sent: u64, _total: u64| {};
    file::pull(&mut conn, remote, local, &mut progress).map_err(String::from)
}

// ─── fault logs ────────────────────────────────────────────────────

/// HiviewDFX keeps crash records here; the shell user is not allowed to read the directory
/// on retail builds, while the daemon behind file_recv is. So the names come from the
/// uploader that announces every record in hilog, and the bytes come from the file channel.
pub fn faultlog(
    bundle: Option<&str>,
    name: Option<&str>,
    list: bool,
    out: Option<&Path>,
    device: Option<&str>,
) -> Result<(), String> {
    use crate::device::fault::{self, FaultFilter, FaultTarget, FAULT_IDLE};
    let addr = target_addr_for(device)?;
    let mut conn = open_conn(&addr, FAULT_IDLE)?;
    let backend = fault::probe(&mut conn, FAULT_IDLE).map_err(|e| e.to_string())?;
    let filter = FaultFilter {
        process: bundle.map(String::from),
        ..FaultFilter::default()
    };
    if list {
        let records =
            fault::list(&mut conn, backend, &filter, FAULT_IDLE).map_err(|e| e.to_string())?;
        if records.is_empty() {
            return Err("no fault record on the device".to_string());
        }
        for record in &records {
            println!(
                "{}",
                record
                    .record_id
                    .as_deref()
                    .or(record.name.as_deref())
                    .unwrap_or("-")
            );
        }
        return Ok(());
    }
    let target = match name {
        Some(name) => FaultTarget::parse(name).map_err(|e| e.to_string())?,
        None => FaultTarget::Latest,
    };
    match out {
        Some(path) => {
            let report = fault::export(&mut conn, backend, &target, &filter, path, FAULT_IDLE)
                .map_err(|e| e.to_string())?;
            println!(
                "✓ {} ({} bytes, {}, sha256 {})",
                path.display(),
                report.bytes,
                report.bytes_from,
                report.sha256
            );
        }
        None => {
            let (_record, body) = fault::show(&mut conn, backend, &target, &filter, FAULT_IDLE)
                .map_err(|e| e.to_string())?;
            print!("{body}");
        }
    }
    Ok(())
}

// ─── ui capture (screenshot + layout dump) ─────────────────────────

fn timestamped(prefix: &str, ext: &str) -> std::path::PathBuf {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    std::path::PathBuf::from(format!("{}-{}.{}", prefix, secs, ext))
}

/// Device screenshot. snapshot_display FORCES .jpeg suffix on the device
/// side (measured: .png is rejected) — honor that, name locally as asked.
pub fn screenshot(device: Option<&str>, out: Option<&Path>) -> Result<(), String> {
    let remote = "/data/local/tmp/hvolt_capture.jpeg";
    // snapshot_display FORCES .jpeg on the device (measured: .png rejected)
    let (_t, _so) = sh(device, &format!("snapshot_display -f {remote}"))?;
    let staging = std::env::temp_dir().join("hvolt_capture.jpeg");
    let addr = target_addr_for(device)?;
    let n = pull_at(&addr, remote, &staging, Duration::from_secs(180))?.bytes;
    if n == 0 {
        return Err("screenshot recv returned 0 bytes".to_string());
    }
    let final_path = out
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| timestamped("screenshot", "jpeg"));
    std::fs::rename(&staging, &final_path).map_err(|e| format!("save: {}", e))?;
    println!("✓ {}", final_path.display());
    println!("  {n} bytes");
    Ok(())
}

/// Current ArkUI layout tree (uitest dumpLayout) as JSON on the local disk.
pub fn ui_dump(device: Option<&str>, out: Option<&Path>) -> Result<(), String> {
    let remote = "/data/local/tmp/hvolt_layout.json";
    let (_t, so) = sh(device, &format!("uitest dumpLayout -p {remote}"))?;
    if !so.contains("DumpLayout saved to") {
        return Err(format!("dumpLayout failed: {}", so.trim()));
    }
    let staging = std::env::temp_dir().join("hvolt_layout.json");
    let addr = target_addr_for(device)?;
    let n = pull_at(&addr, remote, &staging, Duration::from_secs(180))?.bytes;
    if n == 0 {
        return Err("layout recv returned 0 bytes".to_string());
    }
    let final_path = out
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| timestamped("layout", "json"));
    std::fs::rename(&staging, &final_path).map_err(|e| format!("save: {}", e))?;
    println!("✓ {}", final_path.display());
    println!("  {n} bytes");
    Ok(())
}

// ─── uninstall ─────────────────────────────────────────────────────

pub fn uninstall(bundle: &str, device: Option<&str>) -> Result<(), String> {
    let (t, out) = sh_argv(
        device,
        &[
            "bm".to_string(),
            "uninstall".to_string(),
            "-n".to_string(),
            bundle.to_string(),
        ],
    )?;
    let text = out.trim();
    if text.contains("successfully") || text.contains("[Success]") || text.is_empty() {
        println!("✓ uninstalled {} from {}", bundle, t);
        Ok(())
    } else {
        Err(format!("uninstall failed: {text}"))
    }
}

/// Launch an installed bundle over the device shell (`aa start`).
///
/// The embedder needs this after installing: `run` builds and signs first, which
/// is exactly what an IDE does not want when it only has to start what is there.
pub fn start(device: Option<&str>, target: &str) -> Result<String, String> {
    let (bundle, ability) = match target.split_once('/') {
        Some((b, a)) => (b, a),
        None => (target, "EntryAbility"),
    };
    if bundle.is_empty() {
        return Err("start: bundle name is empty".to_string());
    }
    let (_addr, out) = sh(device, &format!("aa start -a {ability} -b {bundle}"))?;
    if out.contains("start ability successfully") {
        Ok(format!("✓ started {bundle}/{ability}"))
    } else {
        Err(format!(
            "aa start {bundle}/{ability} failed: {}",
            out.trim()
        ))
    }
}
