//! Device logs: one `hilog` run, its raw text, and the event each line encodes.
//!
//! Two facts are kept apart on purpose. The raw stream is the device's own text: it is what
//! `--out` writes and what a human reads, byte for byte. The structured event is a reading of
//! the documented hilog header (`MM-DD HH:MM:SS.mmm PID TID L domain/process/tag: message`) —
//! a line whose header does not match that shape keeps its raw text and carries no event, so a
//! filter never silently drops text it cannot read.
//!
//! Filtering is split the same way: level/tag/domain/crash/keyword go to `hilog` itself
//! (`-L/-T/-D/-e`), because the device knows its own log buffer; the process column and the
//! resolved pid are checked here, because `hilog`'s own process field is the last bundle
//! segment and a substring match on the body would be wrong.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::device::hdc_proto::{HdcConn, HostIdentity};
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for one log run: a one-shot dump is small, but a slow device may stall.
pub(crate) const LOG_IDLE: Duration = Duration::from_secs(60);

/// The device's shell channel caps one task's output near 300 KB (measured: 316,679 B and
/// 2,039 lines before the channel broke, `hilog -z 2000` is 285,173 B and still clean), so a
/// one-shot dump must ask the device for a bounded tail instead of draining the whole buffer.
/// 200 lines is the default window; 2,000 is the measured ceiling.
pub(crate) const DEFAULT_LOG_TAIL: usize = 200;
pub(crate) const MAX_LOG_TAIL: usize = 2000;

/// The filters one `device log` invocation carries. Every field is optional; the empty filter
/// is a plain `hilog -x` dump.
#[derive(Debug, Clone, Default)]
pub(crate) struct LogFilter {
    /// D|I|W|E|F, in the order given (hilog takes a comma list).
    pub levels: Vec<char>,
    /// hilog tag filters (`-T`), comma list on the command line.
    pub tags: Vec<String>,
    /// hilog domain filters (`-D`), comma list on the command line.
    pub domains: Vec<String>,
    /// Bundle whose process column must match; resolved to a pid for `-P` when possible.
    pub bundle: Option<String>,
    /// Explicit pid filter (`-P`), used when no bundle is given.
    pub pid: Option<u32>,
    /// Keyword filters: the first goes to `hilog -e`, the rest are matched here.
    pub keywords: Vec<String>,
    /// Crash records only: error level, FAULT domain.
    pub crash: bool,
    /// Keep only the last N matching lines.
    pub tail: Option<usize>,
}

impl LogFilter {
    /// Build a filter from CLI-shaped values, validating the level letters.
    #[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
    pub(crate) fn from_cli(
        level: Option<&str>,
        bundle: Option<&str>,
        tag: Option<&str>,
        domain: Option<&str>,
        pid: Option<u32>,
        keywords: &[String],
        crash: bool,
        tail: Option<usize>,
    ) -> Result<Self, String> {
        let mut filter = Self::default();
        if let Some(level) = level {
            for part in level.split(',') {
                let part = part.trim();
                let letter = part.chars().next();
                match letter {
                    Some(letter) if "DIWEF".contains(letter.to_ascii_uppercase()) => {
                        filter.levels.push(letter.to_ascii_uppercase());
                    }
                    _ => return Err(format!("invalid level {part:?} (use D|I|W|E|F)")),
                }
            }
        }
        filter.tags = split_list(tag);
        filter.domains = split_list(domain);
        filter.bundle = bundle
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(String::from);
        filter.pid = pid;
        filter.keywords = keywords
            .iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect();
        filter.crash = crash;
        match tail {
            Some(0) => return Err("tail must be at least 1 line".to_string()),
            Some(tail) if tail > MAX_LOG_TAIL => {
                return Err(format!(
                    "tail {tail} exceeds {MAX_LOG_TAIL} lines; the device caps one shell task near 300 KB"
                ))
            }
            Some(tail) => filter.tail = Some(tail),
            None => filter.tail = Some(DEFAULT_LOG_TAIL),
        }
        Ok(filter)
    }
}

fn split_list(value: Option<&str>) -> Vec<String> {
    value
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// One line's structured reading. `ts` is the printed timestamp, not a normalized instant:
/// hilog prints no year, and `--since/--until` is a fault-record filter elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogEvent {
    pub ts: String,
    pub pid: Option<u32>,
    pub tid: Option<u32>,
    pub level: char,
    pub domain: String,
    pub process: String,
    pub tag: String,
    pub message: String,
}

/// A log line: always its raw text, plus the event when the header parses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogEntry {
    pub raw: String,
    pub event: Option<LogEvent>,
}

/// One run's answer: the kept lines, and the exact bytes the device produced.
#[derive(Debug, Clone)]
pub(crate) struct LogRun {
    pub entries: Vec<LogEntry>,
    pub raw: Vec<u8>,
    pub pid: Option<u32>,
}

/// Why a log run failed. `Usage` is hvolt's own argument/state problem, `Transport` is the
/// channel, `Remote` is `hilog` itself answering with a non-zero status.
#[derive(Debug)]
pub(crate) enum LogError {
    Usage(String),
    Transport(String),
    Remote(String),
    /// The device channel broke after some output arrived: the partial run is still useful and
    /// is reported with the error rather than thrown away.
    Truncated {
        message: String,
        run: LogRun,
    },
}

impl std::fmt::Display for LogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogError::Usage(text) | LogError::Transport(text) | LogError::Remote(text) => {
                f.write_str(text)
            }
            LogError::Truncated { message, .. } => f.write_str(message),
        }
    }
}

impl From<ShellError> for LogError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Interrupted => LogError::Usage("interrupted".to_string()),
            ShellError::EmptyArgv | ShellError::NulInArg => LogError::Usage(error.to_string()),
            ShellError::Transport(_) => LogError::Transport(error.to_string()),
        }
    }
}

/// The `hilog` argv for one bounded dump.
///
/// A dump is `-z <tail>` (the device's own tail), never `-x`: the plain dump can be megabytes
/// and the shell channel caps a task near 300 KB. Crash mode is the one exception — `-x`
/// with `-L E -e FAULT` is precise, and `-e` cannot be combined with `-z` on this device
/// (measured: `hilog -z 5 -e PARAM` prints one blank line), so keywords are matched here.
pub(crate) fn hilog_argv(filter: &LogFilter, pid: Option<u32>) -> Vec<String> {
    if filter.crash {
        return ["hilog", "-x", "-L", "E", "-e", "FAULT"]
            .map(String::from)
            .to_vec();
    }
    let mut argv = vec![
        "hilog".to_string(),
        "-z".to_string(),
        filter.tail.unwrap_or(DEFAULT_LOG_TAIL).to_string(),
    ];
    if !filter.levels.is_empty() {
        argv.push("-L".to_string());
        argv.push(
            filter
                .levels
                .iter()
                .map(|letter| letter.to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    if !filter.domains.is_empty() {
        argv.push("-D".to_string());
        argv.push(filter.domains.join(","));
    }
    if !filter.tags.is_empty() {
        argv.push("-T".to_string());
        argv.push(filter.tags.join(","));
    }
    if let Some(pid) = pid {
        argv.push("-P".to_string());
        argv.push(pid.to_string());
    }
    argv
}

/// The `hilog` argv for a follower: same filters, no tail window (it keeps printing).
pub(crate) fn hilog_follow_argv(filter: &LogFilter, pid: Option<u32>) -> Vec<String> {
    let mut unbounded = filter.clone();
    unbounded.tail = None;
    unbounded.crash = false;
    let mut argv = hilog_argv(&unbounded, pid);
    // hilog_argv leads with `-z <n>` for the dump path; a follower must not carry the window.
    if let Some(at) = argv.iter().position(|arg| arg == "-z") {
        argv.drain(at..=at + 1);
    }
    argv
}

/// `pidof <bundle>`: the pid whose process column the bundle filter trusts.
pub(crate) fn resolve_pid(
    conn: &mut HdcConn,
    bundle: &str,
    idle: Duration,
) -> Result<u32, LogError> {
    let argv = vec!["pidof".to_string(), bundle.to_string()];
    let stop = AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop).map_err(LogError::from)?;
    let text = String::from_utf8_lossy(&run.output);
    let pid = text
        .split_whitespace()
        .next()
        .and_then(|pid| pid.parse::<u32>().ok());
    pid.ok_or_else(|| LogError::Usage(format!("{bundle} is not running")))
}

/// Run one `hilog` dump: device-side filters, then the process column, keywords and tail here.
pub(crate) fn run(
    conn: &mut HdcConn,
    filter: &LogFilter,
    idle: Duration,
) -> Result<LogRun, LogError> {
    let pid = match &filter.bundle {
        Some(bundle) => Some(resolve_pid(conn, bundle, idle)?),
        None => filter.pid,
    };
    let argv = hilog_argv(filter, pid);
    let stop = AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop).map_err(LogError::from)?;
    let end = run.end;
    match end {
        ShellEnd::Exited(0) | ShellEnd::TransportBroken => {}
        ShellEnd::Exited(rc) => {
            return Err(LogError::Remote(format!(
                "hilog exited {rc}: {}",
                crate::device::devtools::preview(&run.output)
            )))
        }
        other => {
            return Err(LogError::Transport(format!(
                "hilog ended without an exit status ({other:?}): {}",
                crate::device::devtools::preview(&run.output)
            )))
        }
    }
    let raw = run.output;
    let text = String::from_utf8_lossy(&raw);
    let mut entries: Vec<LogEntry> = text
        .lines()
        .map(parse_entry)
        .filter(|entry| entry_matches(entry, filter, pid))
        .collect();
    if let Some(tail) = filter.tail {
        if entries.len() > tail {
            entries.drain(..entries.len() - tail);
        }
    }
    let run = LogRun { entries, raw, pid };
    if end == ShellEnd::TransportBroken {
        if run.raw.is_empty() {
            return Err(LogError::Transport(
                "hilog stream broke without any output".to_string(),
            ));
        }
        return Err(LogError::Truncated {
            message: format!(
                "the device channel broke after {} bytes ({} lines kept); a shell task is capped near 300 KB — use a smaller --tail",
                run.raw.len(),
                run.entries.len()
            ),
            run,
        });
    }
    Ok(run)
}

/// Follow the log stream: unbuffered device output, line-buffered here so a filter sees whole
/// lines. The stream is not wrapped in a sentinel, so there is no remote exit status to report.
pub(crate) fn follow(
    addr: &str,
    identity: &HostIdentity,
    filter: &LogFilter,
    idle: Duration,
    stop: &AtomicBool,
    mut on_line: impl FnMut(&str),
) -> Result<(), LogError> {
    let pid = match &filter.bundle {
        Some(bundle) => {
            let mut conn =
                crate::device::hdc_proto::open_session(addr, "Ver: 3.2.0", identity, idle)
                    .map_err(LogError::Transport)?;
            Some(resolve_pid(&mut conn, bundle, idle)?)
        }
        None => filter.pid,
    };
    let command = shell::quote_argv(&hilog_follow_argv(filter, pid)).map_err(LogError::from)?;
    let mut buffer = String::new();
    crate::device::hdc_proto::shell_stream(
        addr,
        "Ver: 3.2.0",
        identity,
        &command,
        idle,
        stop,
        |chunk| {
            buffer.push_str(chunk);
            while let Some(at) = buffer.find('\n') {
                let line: String = buffer.drain(..=at).collect();
                let line = line.trim_end_matches('\n');
                if entry_matches(&parse_entry(line), filter, pid) {
                    on_line(line);
                }
            }
        },
    )
    .map_err(LogError::Transport)
}

/// Read one line: raw text always, event only when the header has the documented shape.
pub(crate) fn parse_entry(line: &str) -> LogEntry {
    LogEntry {
        raw: line.to_string(),
        event: parse_event(line),
    }
}

fn parse_event(line: &str) -> Option<LogEvent> {
    let mut at = 0;
    let mut tokens: [&str; 6] = [""; 6];
    for slot in tokens.iter_mut() {
        let (token, next) = next_token(line, at)?;
        *slot = token;
        at = next;
    }
    let [date, clock, pid, tid, level, header] = tokens;
    if !is_date(date) || !is_clock(clock) {
        return None;
    }
    let level = level.chars().next()?;
    if !"DIWEF".contains(level.to_ascii_uppercase()) {
        return None;
    }
    let header = header.strip_suffix(':')?;
    // Two header shapes occur on a real device: `domain/process/tag` when the writer is an
    // app, and `domain/tag` when there is no process column (`C02C02/PARAM` is the latter).
    let mut parts = header.split('/');
    let domain = parts.next()?;
    let second = parts.next()?;
    let (process, tag) = match parts.next() {
        Some(tag) => {
            if parts.next().is_some() {
                return None;
            }
            (second, tag)
        }
        None => ("", second),
    };
    if domain.is_empty() || tag.is_empty() {
        return None;
    }
    Some(LogEvent {
        ts: format!("{date} {clock}"),
        pid: pid.parse().ok(),
        tid: tid.parse().ok(),
        level: level.to_ascii_uppercase(),
        domain: domain.to_string(),
        process: process.to_string(),
        tag: tag.to_string(),
        message: line[at..].trim_start().to_string(),
    })
}

fn next_token(line: &str, mut at: usize) -> Option<(&str, usize)> {
    let bytes = line.as_bytes();
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    let start = at;
    while at < bytes.len() && !bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    if start == at {
        None
    } else {
        Some((&line[start..at], at))
    }
}

fn is_date(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == 5
        && bytes[2] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 2 || b.is_ascii_digit())
}

fn is_clock(token: &str) -> bool {
    token.contains(':')
        && token.contains('.')
        && token
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))
}

/// Whether a line survives the filters that the device cannot apply itself: the process column,
/// the resolved pid, and the keyword terms beyond the first (`hilog -e` carries the first).
pub(crate) fn entry_matches(entry: &LogEntry, filter: &LogFilter, pid: Option<u32>) -> bool {
    if let Some(bundle) = &filter.bundle {
        match &entry.event {
            Some(event)
                if event.process == *bundle || bundle.ends_with(&format!(".{}", event.process)) => {
            }
            _ => return false,
        }
    }
    if let Some(pid) = pid {
        match &entry.event {
            Some(event) if event.pid == Some(pid) => {}
            _ => return false,
        }
    }
    for keyword in &filter.keywords {
        if !entry.raw.to_lowercase().contains(&keyword.to_lowercase()) {
            return false;
        }
    }
    true
}
