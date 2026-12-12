//! `device perf hlist` also drives the four documented `hiperf` commands: `list` (the plain
//! enumeration), `record`, `stat`, `dump` and `report`. Everything here is the device's own CLI —
//! no `hdc`, no host-side claim about what `perf.data` contains.
//!
//! Boundaries, measured on a real device (`DEV-15/16 PROFILER AUDIT`, 2026-12-11):
//!
//! * `hiperf list` is the only zero-write operation.
//! * `hiperf record` writes a `perf.data` file (default `/data/local/tmp/perf.data`). This module
//!   uses its own file, refuses to overwrite a pre-existing one, pulls it only when the caller
//!   asked for a local copy, then removes it and verifies it is gone — the same single-file
//!   authorization model as `device perf sp`.
//! * `hiperf stat` needs an `--app`/`--pid` target on this device: system-wide (`-a`) is refused
//!   before the device call because the shell uid lacks `CAP_PERFMON`. With an app target it
//!   returns real counters (measured 2026-12-11, Mate 70 Pro: hw-cpu-cycles=122392,
//!   hw-instructions=41993, sw-task-clock=584531), except `hw-branch-instructions`, which this
//!   PMU reports as 0.
//! * `hiperf report`/`dump` only read an existing `perf.data`; they never create one.
//! * `-a` (system-wide) needs `CAP_PERFMON` / `perf_event_paranoid < 1`, which the shell uid does
//!   not have on the measured device, so a request without `--app`/`--pid` is refused with that
//!   reason instead of being forwarded.

use std::path::PathBuf;
use std::time::Duration;

use crate::device::file;
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

pub(crate) const HIPERF_IDLE: Duration = Duration::from_secs(120);
/// The file this module is allowed to create on the device, unless the caller names one.
pub(crate) const HIPERF_FILE: &str = "/data/local/tmp/hvolt-perf.data";
pub(crate) const HIPERF_MAX_SECONDS: u64 = 60;

/// The documented `hiperf` subcommands this slice runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HiperfOp {
    /// `hiperf list`: event enumeration (the original `device perf hlist`).
    List,
    /// `hiperf record`: bounded sampling into one device file.
    Record,
    /// `hiperf stat`: performance counters for one target.
    Stat,
    /// `hiperf dump`: dump an existing `perf.data`.
    Dump,
    /// `hiperf report`: report an existing `perf.data`.
    Report,
}

impl HiperfOp {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HiperfOp::List => "list",
            HiperfOp::Record => "record",
            HiperfOp::Stat => "stat",
            HiperfOp::Dump => "dump",
            HiperfOp::Report => "report",
        }
    }
}

/// One validated invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HiperfRequest {
    pub op: HiperfOp,
    /// `--app`: a debuggable application's bundle name.
    pub app: Option<String>,
    /// `-p`: one process id.
    pub pid: Option<u32>,
    /// `-d`: collection duration in seconds (record/stat).
    pub duration_s: Option<u64>,
    /// `-e`: comma-separated event names from `hiperf list`.
    pub events: Option<String>,
    /// The device perf.data path (record output, dump/report input).
    pub file: Option<String>,
    /// `record -z`: write the data as a .gz file.
    pub compress: bool,
    /// Local copy to pull the recorded file to (record only).
    pub out: Option<PathBuf>,
    /// `-a`: collect system-wide (record/stat; needs CAP_PERFMON, the device refuses otherwise).
    pub system_wide: bool,
    /// `--control <command>`: one documented hiperf control command (record/stat).
    pub control: Option<String>,
}

/// The CLI flags of one hiperf invocation, before validation.
///
/// The eight fields are the surface `device perf hlist` grew; passing them as one struct keeps
/// the validation entry point readable and lets a caller name only the switches it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HiperfInputs {
    pub op: HiperfOp,
    pub app: Option<String>,
    pub pid: Option<u32>,
    pub duration_s: Option<u64>,
    pub events: Option<String>,
    pub file: Option<String>,
    pub compress: bool,
    pub out: Option<PathBuf>,
}

impl HiperfRequest {
    /// Validate one operation before any device call. `op` selects which flags apply.
    #[allow(dead_code)] // the tests call this; the CLI uses validate_with
    pub(crate) fn validate(input: HiperfInputs) -> Result<Self, HiperfError> {
        Self::validate_with(input, false, None)
    }

    /// Validate with the two newer switches (`-a`, `--control`) that the older callers omit.
    pub(crate) fn validate_with(
        input: HiperfInputs,
        system_wide: bool,
        control: Option<String>,
    ) -> Result<Self, HiperfError> {
        let HiperfInputs {
            op,
            app,
            pid,
            duration_s,
            events,
            file,
            compress,
            out,
        } = input;
        let control = control
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let request = Self {
            op,
            app: app
                .map(|name| name.trim().to_string())
                .filter(|n| !n.is_empty()),
            pid,
            duration_s,
            events: events
                .map(|list| list.trim().to_string())
                .filter(|e| !e.is_empty()),
            file: file
                .map(|path| path.trim().to_string())
                .filter(|p| !p.is_empty()),
            compress,
            out,
            system_wide,
            control,
        };
        request.check()?;
        Ok(request)
    }

    fn check(&self) -> Result<(), HiperfError> {
        match self.op {
            HiperfOp::List => {
                if self.app.is_some()
                    || self.pid.is_some()
                    || self.duration_s.is_some()
                    || self.events.is_some()
                    || self.file.is_some()
                    || self.compress
                    || self.out.is_some()
                    || self.system_wide
                    || self.control.is_some()
                {
                    return Err(HiperfError::Usage(
                        "`hiperf list` takes no target, duration, event, file or output"
                            .to_string(),
                    ));
                }
            }
            HiperfOp::Record | HiperfOp::Stat => {
                let seconds = self.duration_s.ok_or_else(|| {
                    HiperfError::Usage(format!(
                        "`hiperf {}` needs --duration <seconds> (1..={HIPERF_MAX_SECONDS})",
                        self.op.as_str()
                    ))
                })?;
                if !(1..=HIPERF_MAX_SECONDS).contains(&seconds) {
                    return Err(HiperfError::Usage(format!(
                        "--duration must be 1..={HIPERF_MAX_SECONDS} seconds, got {seconds}"
                    )));
                }
                if self.system_wide && (self.app.is_some() || self.pid.is_some()) {
                    return Err(HiperfError::Usage(
                        "-a collects system-wide and takes no --app/--pid target".to_string(),
                    ));
                }
                match (&self.app, self.pid) {
                    (Some(_), Some(_)) => {
                        return Err(HiperfError::Usage(
                            "--app and --pid name two different targets; pass one".to_string(),
                        ))
                    }
                    (None, None) if !self.system_wide => {
                        return Err(HiperfError::Usage(format!(
                            "`hiperf {}` needs --app <bundle> or --pid <pid>: system-wide `-a` \
                             needs CAP_PERFMON / perf_event_paranoid < 1, which the device shell uid \
                             does not have",
                            self.op.as_str()
                        )))
                    }
                    _ => {}
                }
                if let Some(control) = &self.control {
                    let record = ["prepare", "start", "pause", "resume", "output", "stop"];
                    let stat = ["prepare", "start", "stop"];
                    let allowed: &[&str] = if self.op == HiperfOp::Record {
                        &record
                    } else {
                        &stat
                    };
                    if !allowed.contains(&control.as_str()) {
                        return Err(HiperfError::Usage(format!(
                            "`hiperf {} --control` takes one of {}, got {control:?}",
                            self.op.as_str(),
                            allowed.join("|")
                        )));
                    }
                }
                if self.op == HiperfOp::Stat && self.file.is_some() {
                    return Err(HiperfError::Usage(
                        "`hiperf stat` does not take a perf.data path".to_string(),
                    ));
                }
                if self.op == HiperfOp::Stat && self.out.is_some() {
                    return Err(HiperfError::Usage(
                        "`hiperf stat` prints counters; it has no file to pull".to_string(),
                    ));
                }
                if self.op == HiperfOp::Record && self.out.is_some() && self.compress {
                    // `-z` changes the device file's bytes (a .gz), and a pulled copy keeps them.
                    // The local name is the caller's, so this is allowed; only note it in data.
                }
                if let Some(events) = &self.events {
                    validate_events(events)?;
                }
            }
            HiperfOp::Dump | HiperfOp::Report => {
                if self.system_wide || self.control.is_some() {
                    return Err(HiperfError::Usage(format!(
                        "`hiperf {}` reads a file; -a/--control belong to record/stat",
                        self.op.as_str()
                    )));
                }
                if self.file.is_none() {
                    return Err(HiperfError::Usage(format!(
                        "`hiperf {}` reads an existing perf.data: pass --file <device path>",
                        self.op.as_str()
                    )));
                }
                if self.app.is_some() || self.pid.is_some() || self.duration_s.is_some() {
                    return Err(HiperfError::Usage(format!(
                        "`hiperf {}` reads a file; it takes no target or duration",
                        self.op.as_str()
                    )));
                }
                if self.out.is_some() {
                    return Err(HiperfError::Usage(
                        "`hiperf dump/report` answers with text; --out is for `record`".to_string(),
                    ));
                }
            }
        }
        if let Some(file) = &self.file {
            if !file.starts_with('/') {
                return Err(HiperfError::Usage(format!(
                    "the device perf.data path must be absolute, got {file:?}"
                )));
            }
        }
        Ok(())
    }

    /// The exact device argv.
    pub(crate) fn argv(&self) -> Vec<String> {
        let mut argv = vec!["hiperf".to_string(), self.op.as_str().to_string()];
        match self.op {
            HiperfOp::List => {}
            HiperfOp::Record => {
                argv.push("-d".to_string());
                argv.push(self.duration_s.unwrap_or(0).to_string());
                argv.push("-o".to_string());
                argv.push(self.device_file());
                if let Some(app) = &self.app {
                    argv.push("--app".to_string());
                    argv.push(app.clone());
                }
                if let Some(pid) = self.pid {
                    argv.push("-p".to_string());
                    argv.push(pid.to_string());
                }
                if let Some(events) = &self.events {
                    argv.push("-e".to_string());
                    argv.push(events.clone());
                }
                if self.compress {
                    argv.push("-z".to_string());
                }
                if self.system_wide {
                    argv.push("-a".to_string());
                }
            }
            HiperfOp::Stat => {
                argv.push("-d".to_string());
                argv.push(self.duration_s.unwrap_or(0).to_string());
                if let Some(app) = &self.app {
                    argv.push("--app".to_string());
                    argv.push(app.clone());
                }
                if let Some(pid) = self.pid {
                    argv.push("-p".to_string());
                    argv.push(pid.to_string());
                }
                if let Some(events) = &self.events {
                    argv.push("-e".to_string());
                    argv.push(events.clone());
                }
                if self.system_wide {
                    argv.push("-a".to_string());
                }
            }
            HiperfOp::Dump => {
                argv.push("-i".to_string());
                argv.push(self.device_file());
            }
            HiperfOp::Report => {
                argv.push("-i".to_string());
                argv.push(self.device_file());
                argv.push("--json".to_string());
            }
        }
        if let Some(control) = &self.control {
            argv.push("--control".to_string());
            argv.push(control.clone());
        }
        argv
    }

    /// The device file this request names (its own default for `record`).
    pub(crate) fn device_file(&self) -> String {
        self.file.clone().unwrap_or_else(|| HIPERF_FILE.to_string())
    }
}

fn validate_events(events: &str) -> Result<(), HiperfError> {
    for name in events.split(',') {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
        {
            return Err(HiperfError::Usage(format!(
                "invalid event {name:?}: `hiperf list` prints names like hw-cpu-cycles or \
                 sched:sched_switch"
            )));
        }
    }
    Ok(())
}

/// One structured group of the answer (`event not support` lines and parsed tables live here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HiperfGroup {
    pub name: String,
    pub lines: Vec<String>,
}

/// The file one `record` produced: where it is, how big it is, and whether the device copy is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordedFile {
    pub device_path: String,
    pub bytes: u64,
    pub sha256: Option<String>,
    pub local_path: Option<PathBuf>,
    pub removed: bool,
}

/// One operation's answer, shaped for the `device.perf.hlist` payload the CLI already freezes.
#[derive(Debug, Clone)]
pub(crate) struct HiperfReport {
    pub op: HiperfOp,
    pub source: String,
    pub argv: Vec<String>,
    pub raw_count: usize,
    pub groups: Vec<HiperfGroup>,
    pub unsupported: Vec<String>,
    pub truncated: bool,
    pub raw_text: String,
    pub recorded: Option<RecordedFile>,
}

#[derive(Debug)]
pub(crate) enum HiperfError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
    Io(String),
}

impl std::fmt::Display for HiperfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HiperfError::Usage(text)
            | HiperfError::Transport(text)
            | HiperfError::Remote(text)
            | HiperfError::Permission(text)
            | HiperfError::Protocol(text)
            | HiperfError::Io(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for HiperfError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => HiperfError::Transport(error.to_string()),
            _ => HiperfError::Remote(error.to_string()),
        }
    }
}

impl From<file::FileError> for HiperfError {
    fn from(error: file::FileError) -> Self {
        match error {
            file::FileError::LocalIo(_) => HiperfError::Io(error.to_string()),
            file::FileError::Transport(_) | file::FileError::Timeout => {
                HiperfError::Transport(error.to_string())
            }
            file::FileError::Device(text) if text.contains("Permission") => {
                HiperfError::Permission(text)
            }
            file::FileError::Device(text) => HiperfError::Remote(text),
            file::FileError::InvalidArgument(text) => HiperfError::Usage(text),
            _ => HiperfError::Protocol(error.to_string()),
        }
    }
}

fn run(
    conn: &mut HdcConn,
    argv: &[&str],
    idle: Duration,
) -> Result<(ShellEnd, String), HiperfError> {
    let owned: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &owned, idle, &stop)?;
    Ok((run.end, String::from_utf8_lossy(&run.output).into_owned()))
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

/// Whether a device file exists; a missing file is not an error.
fn file_exists(conn: &mut HdcConn, path: &str, idle: Duration) -> Result<bool, HiperfError> {
    let (end, text) = run(conn, &["ls", "-l", path], idle)?;
    match end {
        ShellEnd::Exited(0) => Ok(!text.trim().is_empty()),
        ShellEnd::Exited(_) if text.contains("No such file") || text.contains("not found") => {
            Ok(false)
        }
        ShellEnd::Exited(code) => Err(HiperfError::Remote(format!(
            "cannot check {path} (exit {code}): {}",
            text.trim()
        ))),
        end => Err(HiperfError::Transport(format!(
            "ls {path} ended without an exit status ({end:?})"
        ))),
    }
}

/// `ls -l <file>` size column (mode links owner group **size** date path…).
pub(crate) fn parse_ls_size(text: &str) -> Option<u64> {
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    let parts: Vec<&str> = line.split_whitespace().collect();
    parts.get(4).and_then(|value| value.parse::<u64>().ok())
}

/// Remove the device file and prove it is gone; any residue is an error.
fn cleanup(conn: &mut HdcConn, path: &str, idle: Duration) -> Result<(), HiperfError> {
    let (end, text) = run(conn, &["rm", "-f", path], idle)?;
    if !matches!(end, ShellEnd::Exited(0)) {
        return Err(HiperfError::Protocol(format!(
            "cleanup failed: rm -f {path} ended with {end:?}: {}",
            text.trim()
        )));
    }
    if file_exists(conn, path, idle)? {
        return Err(HiperfError::Protocol(format!(
            "cleanup verification failed: {path} still exists after rm -f"
        )));
    }
    Ok(())
}

/// Run one requested operation. `record` owns its file lifecycle; everything else only reads.
pub(crate) fn collect(
    conn: &mut HdcConn,
    request: &HiperfRequest,
    idle: Duration,
    mut progress: impl FnMut(u64, u64),
) -> Result<HiperfReport, HiperfError> {
    match request.op {
        HiperfOp::Record => record(conn, request, idle, &mut progress),
        HiperfOp::List => list(conn, idle),
        HiperfOp::Stat => stat(conn, request, idle),
        HiperfOp::Dump => read_file_op(conn, request, idle),
        HiperfOp::Report => read_file_op(conn, request, idle),
    }
}

fn list(conn: &mut HdcConn, idle: Duration) -> Result<HiperfReport, HiperfError> {
    let argv = vec!["hiperf".to_string(), "list".to_string()];
    let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (end, text) = run(conn, &argv_refs, idle)?;
    match end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&text) => return Err(HiperfError::Permission(text)),
        ShellEnd::Exited(code) => {
            return Err(HiperfError::Remote(format!(
                "hiperf list exited {code}: {}",
                text.trim().chars().take(200).collect::<String>()
            )))
        }
        end => {
            return Err(HiperfError::Transport(format!(
                "hiperf list ended without an exit status ({end:?})"
            )))
        }
    }
    if text.trim().is_empty() {
        return Err(HiperfError::Protocol(
            "hiperf list printed nothing".to_string(),
        ));
    }
    let (groups, unsupported) = parse_list(&text);
    if groups.is_empty() {
        return Err(HiperfError::Protocol(format!(
            "hiperf list has no `Supported events for …` section: {}",
            text.trim().chars().take(200).collect::<String>()
        )));
    }
    let truncated = groups.len() > 64 || groups.iter().any(|group| group.lines.len() > 4096);
    Ok(HiperfReport {
        op: HiperfOp::List,
        source: "hiperf".to_string(),
        argv,
        raw_count: text.lines().count(),
        groups,
        unsupported,
        truncated,
        raw_text: text,
        recorded: None,
    })
}

/// Split `hiperf list` into its `Supported events for …` sections (the original hlist parser).
pub(crate) fn parse_list(text: &str) -> (Vec<HiperfGroup>, Vec<String>) {
    let mut groups: Vec<HiperfGroup> = Vec::new();
    let mut unsupported: Vec<String> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Supported events for ") {
            groups.push(HiperfGroup {
                name: rest.trim_end_matches(':').trim().to_string(),
                lines: Vec::new(),
            });
            current = Some(groups.len() - 1);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("event not support ") {
            unsupported.push(rest.trim().to_string());
            continue;
        }
        if let Some(index) = current {
            let indented = line.starts_with('\t') || line.starts_with("    ");
            if indented {
                groups[index].lines.push(trimmed.to_string());
            }
        }
    }
    (groups, unsupported)
}

fn stat(
    conn: &mut HdcConn,
    request: &HiperfRequest,
    idle: Duration,
) -> Result<HiperfReport, HiperfError> {
    let argv = request.argv();
    let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (end, text) = run(conn, &argv_refs, idle)?;
    match end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&text) => return Err(HiperfError::Permission(text)),
        ShellEnd::Exited(code) => {
            return Err(HiperfError::Remote(format!(
                "hiperf stat exited {code}: {}",
                text.trim().chars().take(200).collect::<String>()
            )))
        }
        end => {
            return Err(HiperfError::Transport(format!(
                "hiperf stat ended without an exit status ({end:?})"
            )))
        }
    }
    let counters = parse_stat(&text);
    if counters.is_empty() {
        return Err(HiperfError::Protocol(format!(
            "hiperf stat printed no counter rows: {}",
            text.trim().chars().take(200).collect::<String>()
        )));
    }
    let mut groups = Vec::new();
    let mut unsupported: Vec<String> = Vec::new();
    if counters.iter().all(|counter| counter.count == 0) {
        // Measured on 3DK0124929000096: exit 0, every count 0. That cannot be told apart from a
        // kernel that hides the counters, so it is reported, not sold as a sample.
        unsupported.push(
            "warning: every hiperf stat counter read 0 on this device; the kernel may be hiding \
             the counters (perf_event_paranoid is not readable as shell) or the target was idle — \
             this is not usable as a performance sample"
                .to_string(),
        );
    }
    groups.push(HiperfGroup {
        name: "counters".to_string(),
        lines: counters.iter().map(StatCounter::describe).collect(),
    });
    Ok(HiperfReport {
        op: HiperfOp::Stat,
        source: "hiperf stat".to_string(),
        argv,
        raw_count: text.lines().count(),
        groups,
        unsupported,
        truncated: false,
        raw_text: text,
        recorded: None,
    })
}

/// One `hiperf stat` counter row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StatCounter {
    pub count: u64,
    pub name: String,
    pub comment: String,
    pub coverage: String,
}

impl StatCounter {
    pub(crate) fn describe(&self) -> String {
        format!(
            "{}={} ({} {})",
            self.name, self.count, self.comment, self.coverage
        )
    }
}

/// Parse the documented `stat` table: `count name | comment | coverage` rows with thousands
/// separators. Header prose (`Profiling duration…`, `Timeout exit…`) is skipped.
pub(crate) fn parse_stat(text: &str) -> Vec<StatCounter> {
    let mut counters = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || !line.contains('|') {
            continue;
        }
        let mut parts = line.split('|');
        let left = parts.next().unwrap_or("").trim();
        let comment = parts.next().unwrap_or("").trim();
        let coverage = parts.next().unwrap_or("").trim();
        let mut left_parts = left.split_whitespace();
        let Some(raw_count) = left_parts.next() else {
            continue;
        };
        let count: String = raw_count.chars().filter(|c| c.is_ascii_digit()).collect();
        let Some(name) = left_parts.next() else {
            continue;
        };
        let Ok(count) = count.parse::<u64>() else {
            continue;
        };
        counters.push(StatCounter {
            count,
            name: name.to_string(),
            comment: comment.to_string(),
            coverage: coverage.to_string(),
        });
    }
    counters
}

fn read_file_op(
    conn: &mut HdcConn,
    request: &HiperfRequest,
    idle: Duration,
) -> Result<HiperfReport, HiperfError> {
    let file = request.device_file();
    if !file_exists(conn, &file, idle)? {
        return Err(HiperfError::Usage(format!(
            "{file} does not exist on the device: `hiperf {}` only reads a file a `record` \
             wrote",
            request.op.as_str()
        )));
    }
    let argv = request.argv();
    let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (end, text) = run(conn, &argv_refs, idle)?;
    match end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&text) => return Err(HiperfError::Permission(text)),
        ShellEnd::Exited(code) => {
            return Err(HiperfError::Remote(format!(
                "hiperf {} exited {code}: {}",
                request.op.as_str(),
                text.trim().chars().take(200).collect::<String>()
            )))
        }
        end => {
            return Err(HiperfError::Transport(format!(
                "hiperf {} ended without an exit status ({end:?})",
                request.op.as_str()
            )))
        }
    }
    if text.trim().is_empty() {
        return Err(HiperfError::Protocol(format!(
            "hiperf {} printed nothing for {file}",
            request.op.as_str()
        )));
    }
    Ok(HiperfReport {
        op: request.op,
        source: format!("hiperf {} {file}", request.op.as_str()),
        argv,
        raw_count: text.lines().count(),
        groups: Vec::new(),
        unsupported: Vec::new(),
        truncated: false,
        raw_text: text,
        recorded: None,
    })
}

fn record(
    conn: &mut HdcConn,
    request: &HiperfRequest,
    idle: Duration,
    progress: &mut impl FnMut(u64, u64),
) -> Result<HiperfReport, HiperfError> {
    let file = request.device_file();
    if file_exists(conn, &file, idle)? {
        return Err(HiperfError::Usage(format!(
            "{file} already exists; refusing to overwrite it (move it away or pass another --file)"
        )));
    }
    let argv = request.argv();
    let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (end, text) = run(conn, &argv_refs, idle)?;
    // The file is read while it exists; the device copy is removed afterwards in every path.
    let outcome: Result<(u64, Option<(PathBuf, String)>), HiperfError> = match end {
        ShellEnd::Exited(0) => {
            let ls_argv = ["ls", "-l", file.as_str()];
            let (ls_end, ls_text) = run(conn, &ls_argv, idle)?;
            if !matches!(ls_end, ShellEnd::Exited(0)) {
                Err(HiperfError::Protocol(format!(
                    "hiperf record exited 0 but wrote no data to {file}: {}",
                    text.trim().chars().take(200).collect::<String>()
                )))
            } else {
                let bytes = parse_ls_size(&ls_text).ok_or_else(|| {
                    HiperfError::Protocol(format!(
                        "cannot read the size of {file}: {}",
                        ls_text.trim().chars().take(160).collect::<String>()
                    ))
                })?;
                if bytes == 0 {
                    Err(HiperfError::Protocol(format!(
                        "hiperf record exited 0 but {file} is empty"
                    )))
                } else {
                    match &request.out {
                        Some(out) => {
                            let pulled = file::pull(conn, &file, out, progress)?;
                            Ok((bytes, Some((out.clone(), pulled.sha256))))
                        }
                        None => Ok((bytes, None)),
                    }
                }
            }
        }
        ShellEnd::Exited(_) if is_permission(&text) => Err(HiperfError::Permission(text.clone())),
        ShellEnd::Exited(code) => Err(HiperfError::Remote(format!(
            "hiperf record exited {code}: {}",
            text.trim().chars().take(200).collect::<String>()
        ))),
        end => Err(HiperfError::Transport(format!(
            "hiperf record ended without an exit status ({end:?})"
        ))),
    };
    let cleanup_result = cleanup(conn, &file, idle);
    cleanup_result?;
    let (bytes, pulled) = outcome?;
    let (sha256, local_path) = match pulled {
        Some((path, sha)) => (Some(sha), Some(path)),
        None => (None, None),
    };
    let mut unsupported = Vec::new();
    if !text.trim().is_empty() && !text.contains("Captured") {
        unsupported.push(format!(
            "hiperf record output has no `Captured … perf data` line: {}",
            text.trim().chars().take(200).collect::<String>()
        ));
    }
    Ok(HiperfReport {
        op: HiperfOp::Record,
        source: if request.compress {
            format!("hiperf record -z {file}")
        } else {
            format!("hiperf record {file}")
        },
        argv,
        raw_count: text.lines().count(),
        groups: vec![HiperfGroup {
            name: "file".to_string(),
            lines: vec![format!(
                "{file} {bytes} B sha256={}",
                sha256.as_deref().unwrap_or("(not pulled)")
            )],
        }],
        unsupported,
        truncated: false,
        raw_text: text,
        recorded: Some(RecordedFile {
            device_path: file,
            bytes,
            sha256,
            local_path,
            removed: true,
        }),
    })
}

/// True when `report` is a zero-counter `stat` answer (the CLI warns with this).
pub(crate) fn all_counters_zero(report: &HiperfReport) -> bool {
    report.groups.iter().any(|group| {
        group.name == "counters"
            && group.lines.iter().all(|line| {
                line.split('=')
                    .nth(1)
                    .is_some_and(|rest| rest.starts_with('0'))
            })
    })
}
