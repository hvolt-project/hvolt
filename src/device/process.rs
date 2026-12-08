//! Device processes: a read-only list, parsed from the device's own `ps`.
//!
//! Listing only — hvolt does not signal or kill anything here. Rows come from
//! `ps -A -o pid,ppid,user,stat,rss,vsz,args`, whose columns are named, so the parser does not
//! depend on the default column order; a table with only its header is an honest empty list, and
//! a table that cannot be parsed is a protocol failure rather than a silent zero.

use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for the process listing.
pub(crate) const PROCESS_IDLE: Duration = Duration::from_secs(30);

/// One row of the device process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessEntry {
    pub pid: u32,
    pub ppid: u32,
    pub user: String,
    pub stat: String,
    pub rss_kb: u64,
    pub vsz_kb: u64,
    /// The command line, possibly with arguments (the `ARGS` column).
    pub args: String,
}

#[derive(Debug)]
pub(crate) enum ProcessError {
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProcessError::Transport(text)
            | ProcessError::Remote(text)
            | ProcessError::Permission(text)
            | ProcessError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for ProcessError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => ProcessError::Transport(error.to_string()),
            _ => ProcessError::Remote(error.to_string()),
        }
    }
}

/// The argv the listing uses: named columns, so the parser is not tied to the default order.
pub(crate) fn ps_argv() -> Vec<String> {
    ["ps", "-A", "-o", "pid,ppid,user,stat,rss,vsz,args"]
        .map(String::from)
        .to_vec()
}

/// Read the device process table.
pub(crate) fn list(conn: &mut HdcConn, idle: Duration) -> Result<Vec<ProcessEntry>, ProcessError> {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let argv = ps_argv();
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let text = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => parse_ps(&text),
        ShellEnd::Exited(_) => {
            if text.contains("Permission denied") || text.contains("not permitted") {
                Err(ProcessError::Permission(crate::device::devtools::preview(
                    text.as_bytes(),
                )))
            } else {
                Err(ProcessError::Remote(crate::device::devtools::preview(
                    text.as_bytes(),
                )))
            }
        }
        end => Err(ProcessError::Transport(format!(
            "ps ended without an exit status ({end:?})"
        ))),
    }
}

/// Parse the `PID PPID USER STAT RSS VSZ ARGS` table. The header is recognised by its first
/// column; rows that do not carry the numeric columns are reported as a protocol failure.
pub(crate) fn parse_ps(text: &str) -> Result<Vec<ProcessEntry>, ProcessError> {
    let mut entries = Vec::new();
    let mut saw_header = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if first.eq_ignore_ascii_case("PID") {
            saw_header = true;
            continue;
        }
        let (Some(pid), Some(ppid), Some(user), Some(stat), Some(rss), Some(vsz)) = (
            first.parse::<u32>().ok(),
            parts.next().and_then(|value| value.parse::<u32>().ok()),
            parts.next(),
            parts.next(),
            parts.next().and_then(|value| value.parse::<u64>().ok()),
            parts.next().and_then(|value| value.parse::<u64>().ok()),
        ) else {
            if !saw_header {
                // A ps that refuses `-o` prints its usage instead of a table.
                return Err(ProcessError::Protocol(crate::device::devtools::preview(
                    line.as_bytes(),
                )));
            }
            continue;
        };
        let args = parts.collect::<Vec<&str>>().join(" ");
        entries.push(ProcessEntry {
            pid,
            ppid,
            user: user.to_string(),
            stat: stat.to_string(),
            rss_kb: rss,
            vsz_kb: vsz,
            args,
        });
    }
    if !saw_header && !entries.is_empty() {
        return Err(ProcessError::Protocol(
            "ps output has no PID header".to_string(),
        ));
    }
    entries.sort_by_key(|entry| entry.pid);
    Ok(entries)
}

/// The payload `device process` answers with; the CLI prints it, the diag archive stores it.
pub(crate) fn report_json(entries: &[ProcessEntry]) -> serde_json::Value {
    let processes: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| {
            serde_json::json!({
                "pid": entry.pid,
                "ppid": entry.ppid,
                "user": entry.user,
                "stat": entry.stat,
                "rss_kb": entry.rss_kb,
                "vsz_kb": entry.vsz_kb,
                "args": entry.args,
            })
        })
        .collect();
    serde_json::json!({
        "count": processes.len(),
        "processes": processes,
    })
}

/// Keep the rows whose pid or command line matches `needle` (case-insensitive).
pub(crate) fn filter_entries(entries: Vec<ProcessEntry>, needle: &str) -> Vec<ProcessEntry> {
    let needle = needle.to_lowercase();
    entries
        .into_iter()
        .filter(|entry| {
            entry.args.to_lowercase().contains(&needle) || entry.pid.to_string() == needle
        })
        .collect()
}
