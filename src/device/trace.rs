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

/// The validated capture request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TraceRequest {
    pub categories: Vec<String>,
    pub seconds: u64,
    pub buffer_kb: u64,
}

impl TraceRequest {
    /// Parse and validate CLI values; `None` means the documented default.
    pub(crate) fn new(
        categories: Option<&str>,
        seconds: Option<u64>,
        buffer_kb: Option<u64>,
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
        Ok(Self {
            categories: list,
            seconds,
            buffer_kb,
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
            "-o".to_string(),
            remote.to_string(),
        ];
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
}

impl std::fmt::Display for TraceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TraceError::Usage(text)
            | TraceError::Transport(text)
            | TraceError::Remote(text)
            | TraceError::Permission(text)
            | TraceError::Protocol(text)
            | TraceError::Io(text) => f.write_str(text),
        }
    }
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
