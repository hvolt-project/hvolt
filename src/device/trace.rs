//! `device trace record`: capture hitrace categories for a bounded time into a local file.
//!
//! The device side is one `hitrace -t <s> -b <kb> -o <tmp> <categories…>` run; hvolt pulls the
//! result through its own file channel and writes a manifest next to it. Both files are committed
//! by rename, and the manifest repeats the exact argv, limits and digest so an archive can be
//! checked without asking the device again. Durations and buffers above the caps are refused up
//! front — a capture is never silently shortened.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::device::file;
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for the capture command (the capture itself is bounded by `seconds`).
pub(crate) fn idle_for(seconds: u64) -> Duration {
    Duration::from_secs(seconds + 60)
}

/// Caps: a capture beyond these is refused instead of truncated.
pub(crate) const TRACE_MAX_SECONDS: u64 = 60;
pub(crate) const TRACE_MAX_BUFFER_KB: u64 = 65536;
pub(crate) const TRACE_MAX_CATEGORIES: usize = 16;

/// Output format: hitrace's `--text` / `--raw`. Nothing means "leave hitrace's default alone".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TraceFormat {
    Text,
    Raw,
}

/// The hitrace switches this CLI passes through. `--trace_level` is deliberately absent from the
/// argv: it writes the system parameter `persist.hitrace.level.threshold` (a system property that
/// needs system permission), so a request for it is refused with that reason instead of being
/// forwarded. `--dump_bgsrv`/`--stop_bgsrv` change the snapshot service state and are explicit
/// opt-in flags, like `--start_bgsrv`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TraceOptions {
    pub format: Option<TraceFormat>,
    pub trace_clock: Option<String>,
    pub file_size_kb: Option<u64>,
    pub total_size_kb: Option<u64>,
    pub overwrite: bool,
    pub record: bool,
    pub start_bgsrv: bool,
    pub dump_bgsrv: bool,
    pub stop_bgsrv: bool,
    /// `-z`: compress the captured trace (hitrace writes the compressed file itself).
    pub compress: bool,
    /// `--trace_level`: refused at validation, never forwarded (see the type doc).
    pub trace_level: Option<String>,
}

impl TraceOptions {
    /// The argv tokens these options contribute, in hitrace's own order.
    pub(crate) fn argv(&self) -> Vec<String> {
        let mut argv = Vec::new();
        match self.format {
            Some(TraceFormat::Text) => argv.push("--text".to_string()),
            Some(TraceFormat::Raw) => argv.push("--raw".to_string()),
            None => {}
        }
        if let Some(clock) = &self.trace_clock {
            argv.push("--trace_clock".to_string());
            argv.push(clock.clone());
        }
        if let Some(size) = self.file_size_kb {
            argv.push("--file_size".to_string());
            argv.push(size.to_string());
        }
        if let Some(size) = self.total_size_kb {
            argv.push("--total_size".to_string());
            argv.push(size.to_string());
        }
        if self.overwrite {
            argv.push("--overwrite".to_string());
        }
        if self.record {
            argv.push("--record".to_string());
        }
        if self.start_bgsrv {
            argv.push("--start_bgsrv".to_string());
        }
        if self.dump_bgsrv {
            argv.push("--dump_bgsrv".to_string());
        }
        if self.stop_bgsrv {
            argv.push("--stop_bgsrv".to_string());
        }
        if self.compress {
            argv.push("-z".to_string());
        }
        argv
    }
}

/// The validated capture request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TraceRequest {
    pub categories: Vec<String>,
    pub seconds: u64,
    pub buffer_kb: u64,
    pub options: TraceOptions,
}

impl TraceRequest {
    /// Parse and validate CLI values; `None` means the documented default.
    /// Categories/duration/buffer only; the extra hitrace switches keep their defaults.
    #[cfg(test)]
    pub(crate) fn new(
        categories: Option<&str>,
        seconds: Option<u64>,
        buffer_kb: Option<u64>,
    ) -> Result<Self, TraceError> {
        Self::new_with_options(categories, seconds, buffer_kb, TraceOptions::default())
    }

    pub(crate) fn new_with_options(
        categories: Option<&str>,
        seconds: Option<u64>,
        buffer_kb: Option<u64>,
        options: TraceOptions,
    ) -> Result<Self, TraceError> {
        let text = categories.unwrap_or("sched");
        let mut list = Vec::new();
        for part in text.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(TraceError::Usage(format!(
                    "invalid category {part:?}: letters, digits and _ only"
                )));
            }
            list.push(part.to_string());
        }
        if list.is_empty() {
            return Err(TraceError::Usage("no trace category given".to_string()));
        }
        if list.len() > TRACE_MAX_CATEGORIES {
            return Err(TraceError::Usage(format!(
                "at most {TRACE_MAX_CATEGORIES} categories per capture"
            )));
        }
        let seconds = seconds.unwrap_or(5);
        if seconds == 0 || seconds > TRACE_MAX_SECONDS {
            return Err(TraceError::Usage(format!(
                "duration must be 1..={TRACE_MAX_SECONDS} seconds, got {seconds}"
            )));
        }
        let buffer_kb = buffer_kb.unwrap_or(4096);
        if !(64..=TRACE_MAX_BUFFER_KB).contains(&buffer_kb) {
            return Err(TraceError::Usage(format!(
                "buffer must be 64..={TRACE_MAX_BUFFER_KB} KB, got {buffer_kb}"
            )));
        }
        if let Some(clock) = &options.trace_clock {
            const CLOCKS: &[&str] = &["boot", "global", "mono", "uptime", "perf"];
            if !CLOCKS.contains(&clock.as_str()) {
                return Err(TraceError::Usage(format!(
                    "trace clock must be one of {}, got {clock:?}",
                    CLOCKS.join("/")
                )));
            }
        }
        // `--trace_level` writes the system parameter `persist.hitrace.level.threshold`: it is a
        // documented device setting, not a capture option, and it needs system permission. Refuse
        // it explicitly (the caller gets the reason and the read-only alternative) instead of
        // forwarding it and letting a privileged device decide.
        if let Some(level) = &options.trace_level {
            const LEVELS: &[&str] = &[
                "D",
                "Debug",
                "I",
                "Info",
                "C",
                "Critical",
                "M",
                "Commercial",
            ];
            if !LEVELS.contains(&level.as_str()) {
                return Err(TraceError::Usage(format!(
                    "--trace-level must be one of D/Debug, I/Info, C/Critical, M/Commercial, got {level:?}"
                )));
            }
            return Err(TraceError::Refused(format!(
                "refused: `hitrace --trace_level {level}` writes the system parameter \
                 persist.hitrace.level.threshold, which needs system permission; hvolt does not \
                 change device tracing policy. The current threshold is readable with \
                 `hvolt device trace list` (hitrace --get_level)"
            )));
        }
        let bgsrv = [options.start_bgsrv, options.dump_bgsrv, options.stop_bgsrv]
            .iter()
            .filter(|flag| **flag)
            .count();
        if bgsrv > 1 {
            return Err(TraceError::Usage(
                "--start-bgsrv, --dump-bgsrv and --stop-bgsrv are different service transitions; \
                 pass one"
                    .to_string(),
            ));
        }
        for (name, value) in [
            ("file_size", options.file_size_kb),
            ("total_size", options.total_size_kb),
        ] {
            if let Some(size) = value {
                if !(1..=10_485_760).contains(&size) {
                    return Err(TraceError::Usage(format!(
                        "{name} must be 1..=10485760 KB, got {size}"
                    )));
                }
            }
        }
        Ok(Self {
            categories: list,
            seconds,
            buffer_kb,
            options,
        })
    }

    /// The argv the device runs (also recorded verbatim in the manifest).
    pub(crate) fn argv(&self, remote: &str) -> Vec<String> {
        let mut argv = vec![
            "hitrace".to_string(),
            "-t".to_string(),
            self.seconds.to_string(),
            "-b".to_string(),
            self.buffer_kb.to_string(),
        ];
        argv.extend(self.options.argv());
        argv.push("-o".to_string());
        argv.push(remote.to_string());
        argv.extend(self.categories.iter().cloned());
        argv
    }
}

/// What a completed capture reports.
#[derive(Debug, Clone)]
pub(crate) struct TraceRecord {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub manifest_path: PathBuf,
    pub manifest_sha256: String,
    pub command: Vec<String>,
    pub categories: Vec<String>,
    pub seconds: u64,
    pub buffer_kb: u64,
    pub created_at_utc: String,
}

#[derive(Debug)]
pub(crate) enum TraceError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
    Io(String),
    /// A documented device setting hvolt refuses to change (e.g. `--trace_level` writes a system
    /// parameter): the caller gets the reason and the read-only alternative.
    Refused(String),
}

impl std::fmt::Display for TraceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TraceError::Usage(text)
            | TraceError::Transport(text)
            | TraceError::Remote(text)
            | TraceError::Permission(text)
            | TraceError::Protocol(text)
            | TraceError::Io(text)
            | TraceError::Refused(text) => f.write_str(text),
        }
    }
}

/// One hitrace category (`hitrace -l` prints `tag - description`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TraceCategory {
    pub tag: String,
    pub description: String,
}

/// The read-only catalogue: categories plus the current level threshold (`--get_level`).
#[derive(Debug, Clone)]
pub(crate) struct TraceCatalog {
    pub categories: Vec<TraceCategory>,
    pub level: Option<String>,
}

impl From<ShellError> for TraceError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => TraceError::Transport(error.to_string()),
            _ => TraceError::Remote(error.to_string()),
        }
    }
}

impl From<file::FileError> for TraceError {
    fn from(error: file::FileError) -> Self {
        match error {
            file::FileError::LocalIo(_) => TraceError::Io(error.to_string()),
            file::FileError::Transport(_) | file::FileError::Timeout => {
                TraceError::Transport(error.to_string())
            }
            file::FileError::Device(text) if text.contains("Permission") => {
                TraceError::Permission(text)
            }
            file::FileError::Device(text) => TraceError::Remote(text),
            file::FileError::InvalidArgument(text) => TraceError::Usage(text),
            _ => TraceError::Protocol(error.to_string()),
        }
    }
}

/// `hitrace -l` and `hitrace --get_level`: read-only, no capture starts.
pub(crate) fn list_categories(
    conn: &mut HdcConn,
    idle: Duration,
) -> Result<TraceCatalog, TraceError> {
    let mut run = |argv: &[&str]| -> Result<(ShellEnd, String), TraceError> {
        let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let run = shell::run_argv(conn, &argv, idle, &stop)?;
        Ok((run.end, String::from_utf8_lossy(&run.output).into_owned()))
    };
    let (end, list_text) = run(&["hitrace", "-l"])?;
    match end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&list_text) => {
            return Err(TraceError::Permission(list_text))
        }
        ShellEnd::Exited(_) => return Err(TraceError::Remote(list_text)),
        end => {
            return Err(TraceError::Transport(format!(
                "hitrace -l ended without an exit status ({end:?})"
            )))
        }
    }
    let categories = parse_categories(&list_text);
    if categories.is_empty() {
        return Err(TraceError::Protocol(
            "hitrace -l printed no category rows".to_string(),
        ));
    }
    let (level, level_text) = match run(&["hitrace", "--get_level"]) {
        Ok((ShellEnd::Exited(0), text)) => (parse_level(&text), text),
        Ok((_, text)) => (None, text),
        Err(error) => return Err(error),
    };
    let _ = level_text;
    Ok(TraceCatalog { categories, level })
}

/// Parse `hitrace -l`: header and log lines are skipped, `tag - description` rows kept.
pub(crate) fn parse_categories(text: &str) -> Vec<TraceCategory> {
    let mut categories = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with("tagName")
            || line.contains("hitrace enter")
            || line.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            continue;
        }
        if let Some((tag, description)) = line.split_once(" - ") {
            let tag = tag.trim();
            if !tag.is_empty() {
                categories.push(TraceCategory {
                    tag: tag.to_string(),
                    description: description.trim().to_string(),
                });
            }
        }
    }
    categories
}

/// Parse the `--get_level` line: `... the current trace level threshold is Info`.
pub(crate) fn parse_level(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| {
            line.split_once("trace level threshold is ")
                .map(|(_, level)| level.trim().to_string())
        })
        .filter(|level| !level.is_empty())
}

/// Capture one trace: device run → pull → manifest, both committed by rename.
pub(crate) fn record(
    conn: &mut HdcConn,
    request: &TraceRequest,
    remote: &str,
    local: &Path,
    idle: Duration,
) -> Result<TraceRecord, TraceError> {
    let argv = request.argv(remote);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).trim().to_string();
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&output) => {
            return Err(TraceError::Permission(output))
        }
        ShellEnd::Exited(_) => return Err(TraceError::Remote(output)),
        end => {
            return Err(TraceError::Transport(format!(
                "hitrace ended without an exit status ({end:?})"
            )))
        }
    }
    if !output.contains("TraceFinish done") && !output.contains("trace read done") {
        return Err(TraceError::Remote(if output.is_empty() {
            "hitrace produced no completion line".to_string()
        } else {
            output
        }));
    }

    let mut progress = |_sent: u64, _total: u64| {};
    let report = file::pull(conn, remote, local, &mut progress)?;
    let _ = shell::run_argv(
        conn,
        &["rm".to_string(), "-f".to_string(), remote.to_string()],
        idle,
        &std::sync::atomic::AtomicBool::new(false),
    );

    let created_at = now_epoch();
    let created_at_utc = crate::device::diag::utc_string(created_at);
    let manifest = serde_json::json!({
        "schema": "hvolt.trace/v1",
        "created_at": created_at,
        "created_at_utc": created_at_utc,
        "command": argv,
        "remote": remote,
        "local": local.display().to_string(),
        "categories": request.categories,
        "format": request.options.format.map(|format| match format {
            crate::device::trace::TraceFormat::Text => "text",
            crate::device::trace::TraceFormat::Raw => "raw",
        }),
        "trace_clock": request.options.trace_clock,
        "compressed": request.options.compress,
        "bgsrv": if request.options.start_bgsrv {
            Some("start")
        } else if request.options.dump_bgsrv {
            Some("dump")
        } else if request.options.stop_bgsrv {
            Some("stop")
        } else {
            None
        },
        "duration_s": request.seconds,
        "buffer_kb": request.buffer_kb,
        "bytes": report.bytes,
        "sha256": report.sha256,
        "truncated": false,
        "truncation_reason": null,
        "boundaries": {
            "max_duration_s": TRACE_MAX_SECONDS,
            "max_buffer_kb": TRACE_MAX_BUFFER_KB,
            "max_categories": TRACE_MAX_CATEGORIES,
            "note": "captures above the caps are refused, never shortened",
        },
        "device_output": output,
    });
    let manifest_body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| TraceError::Protocol(format!("manifest json: {error}")))?;
    let manifest_path = PathBuf::from(format!("{}.manifest.json", local.display()));
    write_atomic(&manifest_path, &manifest_body)?;

    Ok(TraceRecord {
        path: local.to_path_buf(),
        bytes: report.bytes,
        sha256: report.sha256,
        manifest_path,
        manifest_sha256: hex(&Sha256::digest(&manifest_body)),
        command: argv,
        categories: request.categories.clone(),
        seconds: request.seconds,
        buffer_kb: request.buffer_kb,
        created_at_utc,
    })
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Write a small file atomically (hidden sibling, fsync, rename).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), TraceError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    if !parent.is_dir() {
        return Err(TraceError::Io(format!(
            "output directory does not exist: {}",
            parent.display()
        )));
    }
    let name = path
        .file_name()
        .ok_or_else(|| TraceError::Usage(format!("no file name: {}", path.display())))?;
    let part = parent.join(format!(
        ".{}.{}.part",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&part)?;
        std::io::Write::write_all(&mut file, bytes)?;
        file.sync_all()?;
        std::fs::rename(&part, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.map_err(|error| TraceError::Io(format!("write {}: {error}", path.display())))
}
