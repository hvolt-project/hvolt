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

/// One hilog write task (`-w`): the four documented file parameters belong to `start` only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FlushTask {
    pub control: FlushControl,
    /// `-f/--filename`: base name of the files flushed to disk.
    pub file: Option<String>,
    /// `-l/--length`: size of one flushed file (device takes a `B/KB/MB/GB` suffix).
    pub length: Option<String>,
    /// `-n/--number`: how many rotated files to keep.
    pub number: Option<u32>,
    /// `-m/--stream`: compression of the flushed files.
    pub stream: Option<StreamMode>,
    /// `-j/--jobid`: id of the flushing task.
    pub jobid: Option<u32>,
}

/// The five documented write-task controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlushControl {
    Query,
    Start,
    Stop,
    Refresh,
    Clear,
}

impl FlushControl {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            FlushControl::Query => "query",
            FlushControl::Start => "start",
            FlushControl::Stop => "stop",
            FlushControl::Refresh => "refresh",
            FlushControl::Clear => "clear",
        }
    }
}

/// `-m/--stream`: `none` writes plain text, `zlib` writes `.gz` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamMode {
    None,
    Zlib,
}

impl StreamMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            StreamMode::None => "none",
            StreamMode::Zlib => "zlib",
        }
    }
}

/// What one `device log` invocation is: a dump, or one of the documented management commands.
/// Only one mode may be requested; a management command takes no dump filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogMode {
    Dump,
    ClearBuffer,
    WriteTask,
    SetBaseLevel,
    QueryBuffer,
    SetBufferSize,
    Statistics,
    ClearStatistics,
    SetPrivacy,
    SetKmsg,
    SetFlowControl,
}

/// The `-v/--format` values the device documents. The default (`time`) prints the header hvolt
/// parses; `epoch`/`monotonic`/`msec`/`usec`/`nsec`/`year` replace the date/clock columns, so a
/// process-column filter cannot be judged there and is refused instead of silently dropping text.
pub(crate) const LOG_FORMATS: &[&str] = &[
    "color",
    "colour",
    "time",
    "epoch",
    "monotonic",
    "msec",
    "usec",
    "nsec",
    "year",
    "zone",
    "wrap",
    "long",
];

/// Formats that keep the documented header columns (so the process column stays readable).
pub(crate) const HEADER_PRESERVING_FORMATS: &[&str] = &["color", "colour", "wrap", "long"];

/// `-t/--type` values.
pub(crate) const LOG_TYPES: &[&str] = &["app", "core", "init", "kmsg", "only_prerelease"];

/// The filters one `device log` invocation carries. Every field is optional; the empty filter
/// is a plain `hilog -z <n>` dump.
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
    /// Keyword filters, matched here (not `-e`, which is the device-side regex).
    pub keywords: Vec<String>,
    /// Crash records only: error level, FAULT domain.
    pub crash: bool,
    /// Keep only the last N matching lines.
    pub tail: Option<usize>,
    /// `-t/--type`: app, core, init, kmsg or only_prerelease.
    pub log_type: Option<String>,
    /// `--regex`: matched here against the raw line. The device's `-e` cannot combine with
    /// the `-z` window every dump carries (measured blank output), so the device never sees it.
    pub regex: Option<String>,
    /// `-v/--format`: the display format the device prints.
    pub format: Option<String>,
    /// `-r`: clear the buffer of `log_type` (app and core by default on the device).
    pub clear: bool,
    /// `-b/--baselevel`: the lowest level the device prints; a device setting, not a read filter.
    pub baselevel: Option<char>,
    /// `--persist`: make the base-level setting survive a restart (requires `baselevel`).
    pub persist: bool,
    /// `-w`: one flushing task; the file parameters belong to `start`.
    pub flush: Option<FlushTask>,
    /// `-g`: query the buffer size of `log_type` (read-only).
    pub buffer_query: bool,
    /// `-G`: set the buffer size of `log_type` (a persistent device setting).
    pub set_buffer_size: Option<String>,
    /// `-s`: query the log statistics (read-only; the device enables them separately).
    pub statistics: bool,
    /// `-S`: clear the log statistics.
    pub clear_statistics: bool,
    /// `-p`: turn private-log display on or off.
    pub privacy: Option<String>,
    /// `-k`: turn kmsg persistence on or off (a persistent device setting).
    pub kmsg: Option<String>,
    /// `-Q`: one flow-control switch (pidon/pidoff/domainon/domainoff/domainverifyon/domainverifyoff).
    pub flow_control: Option<String>,
}

/// The `hilog` management/display options a `device log` call carries beyond its read filters.
/// One mode at most: clear the buffer (`-r`), manage a flushing task (`-w`), or set the persisted
/// base level (`-b [--persist]`); otherwise the call is a dump.
#[derive(Debug, Clone, Default)]
pub(crate) struct LogExtra {
    pub log_type: Option<String>,
    pub regex: Option<String>,
    pub format: Option<String>,
    pub clear: bool,
    pub baselevel: Option<String>,
    pub persist: bool,
    pub flush: Option<FlushControl>,
    pub file: Option<String>,
    pub length: Option<String>,
    pub number: Option<u32>,
    pub stream: Option<StreamMode>,
    pub jobid: Option<u32>,
    pub buffer_query: bool,
    pub set_buffer_size: Option<String>,
    pub statistics: bool,
    pub clear_statistics: bool,
    pub privacy: Option<String>,
    pub kmsg: Option<String>,
    pub flow_control: Option<String>,
}

impl LogFilter {
    /// Build a filter from CLI-shaped values, validating the level letters and the documented
    /// `hilog` argument combinations before anything reaches the device.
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
        extra: LogExtra,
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
        // One management mode at most: they do different things to different device state.
        let is_dump = !(extra.clear
            || extra.flush.is_some()
            || extra.baselevel.is_some()
            || extra.buffer_query
            || extra.set_buffer_size.is_some()
            || extra.statistics
            || extra.clear_statistics
            || extra.privacy.is_some()
            || extra.kmsg.is_some()
            || extra.flow_control.is_some());
        let modes = [
            extra.clear,
            extra.flush.is_some(),
            extra.baselevel.is_some(),
            extra.buffer_query,
            extra.set_buffer_size.is_some(),
            extra.statistics,
            extra.clear_statistics,
            extra.privacy.is_some(),
            extra.kmsg.is_some(),
            extra.flow_control.is_some(),
        ]
        .iter()
        .filter(|flag| **flag)
        .count();
        if modes > 1 {
            return Err(
                "hilog management options are different device operations; pass one (--clear/--flush/--baselevel/--buffer-size/--set-buffer-size/--statistics/--clear-statistics/--privacy/--kmsg/--flow-control)"
                    .to_string(),
            );
        }
        let read_filter = level.is_some()
            || !filter.tags.is_empty()
            || !filter.domains.is_empty()
            || filter.bundle.is_some()
            || pid.is_some()
            || !filter.keywords.is_empty()
            || crash
            || extra.regex.is_some()
            || extra.format.is_some()
            || tail.is_some();
        if extra.clear {
            filter.clear = true;
            // Clearing a buffer is not reading one: the read filters would be silently ignored.
            if read_filter {
                return Err(
                    "--clear takes only --type: it clears the device buffer instead of reading it"
                        .to_string(),
                );
            }
        }
        if extra.flush.is_some() && read_filter {
            return Err(
                "--flush manages the device's flushing task; it takes no read filters".to_string(),
            );
        }
        if read_filter
            && (extra.buffer_query
                || extra.set_buffer_size.is_some()
                || extra.statistics
                || extra.clear_statistics
                || extra.privacy.is_some()
                || extra.kmsg.is_some()
                || extra.flow_control.is_some())
        {
            return Err(
                "--buffer-size/--set-buffer-size/--statistics/--clear-statistics/--privacy/--kmsg/--flow-control manage the device log service; they take no read filters"
                    .to_string(),
            );
        }
        if crash && extra.regex.is_some() {
            return Err(
                "--crash already carries `-e FAULT`; hilog takes one regular expression"
                    .to_string(),
            );
        }
        let type_allowed = is_dump
            || extra.clear
            || extra.buffer_query
            || extra.set_buffer_size.is_some()
            || matches!(extra.flush, Some(FlushControl::Start));
        if extra.log_type.is_some() && !type_allowed {
            return Err(
                "--type applies to a dump, --clear, or --buffer-size/--set-buffer-size only"
                    .to_string(),
            );
        }
        if let Some(log_type) = &extra.log_type {
            if !LOG_TYPES.contains(&log_type.as_str()) {
                return Err(format!(
                    "log type must be one of {}, got {log_type:?}",
                    LOG_TYPES.join("/")
                ));
            }
            filter.log_type = Some(log_type.clone());
        }
        if let Some(regex) = &extra.regex {
            let regex = regex.trim();
            if regex.is_empty() {
                return Err("--regex needs a non-empty expression".to_string());
            }
            filter.regex = Some(regex.to_string());
        }
        if let Some(format) = &extra.format {
            if !LOG_FORMATS.contains(&format.as_str()) {
                return Err(format!(
                    "format must be one of {}, got {format:?}",
                    LOG_FORMATS.join("/")
                ));
            }
            if (filter.bundle.is_some() || pid.is_some())
                && !HEADER_PRESERVING_FORMATS.contains(&format.as_str())
            {
                return Err(format!(
                    "--format {format} rewrites the header columns; --bundle/--pid cannot read the \
                     process column then (use --format wrap/long, or drop the pid filter)"
                ));
            }
            filter.format = Some(format.clone());
        }
        if let Some(level) = &extra.baselevel {
            let letter = level.trim().chars().next();
            match letter {
                Some(letter) if "DIWEF".contains(letter.to_ascii_uppercase()) => {
                    filter.baselevel = Some(letter.to_ascii_uppercase());
                }
                _ => return Err(format!("invalid base level {level:?} (use D|I|W|E|F)")),
            }
        }
        if extra.persist {
            if filter.baselevel.is_none() {
                return Err(
                    "--persist needs --baselevel D|I|W|E|F: it persists that setting".to_string(),
                );
            }
            filter.persist = true;
        }
        if extra.buffer_query {
            filter.buffer_query = true;
        }
        if let Some(size) = &extra.set_buffer_size {
            let bytes = parse_size_flag(size, "--set-buffer-size")?;
            // The device documents 64 KB .. 16 MB for both the buffer size and a flush file.
            if !(64 * 1024..=16 * 1024 * 1024).contains(&bytes) {
                return Err(format!(
                    "--set-buffer-size must be 64 KB..16 MB (the device's documented range), got {size:?}"
                ));
            }
            filter.set_buffer_size = Some(size.trim().to_string());
        }
        if extra.statistics {
            filter.statistics = true;
        }
        if extra.clear_statistics {
            filter.clear_statistics = true;
        }
        if let Some(value) = &extra.privacy {
            let value = value.trim().to_ascii_lowercase();
            if value != "on" && value != "off" {
                return Err(format!("--privacy takes on|off, got {value:?}"));
            }
            filter.privacy = Some(value);
        }
        if let Some(value) = &extra.kmsg {
            let value = value.trim().to_ascii_lowercase();
            if value != "on" && value != "off" {
                return Err(format!("--kmsg takes on|off, got {value:?}"));
            }
            filter.kmsg = Some(value);
        }
        if let Some(value) = &extra.flow_control {
            let value = value.trim().to_ascii_lowercase();
            const FLOW: &[&str] = &[
                "pidon",
                "pidoff",
                "domainon",
                "domainoff",
                "domainverifyon",
                "domainverifyoff",
            ];
            if !FLOW.contains(&value.as_str()) {
                return Err(format!(
                    "--flow-control must be one of {}, got {value:?}",
                    FLOW.join("|")
                ));
            }
            filter.flow_control = Some(value);
        }
        if let Some(control) = extra.flush {
            let start_only = extra.file.is_some()
                || extra.length.is_some()
                || extra.number.is_some()
                || extra.stream.is_some()
                || extra.jobid.is_some();
            if control != FlushControl::Start && start_only {
                return Err(format!(
                    "-f/-l/-n/-m/-j belong to `--flush start`, not {:?}",
                    control.as_str()
                ));
            }
            if let Some(length) = &extra.length {
                parse_hilog_size(length)?;
            }
            if extra
                .file
                .as_deref()
                .is_some_and(|name| name.trim().is_empty())
            {
                return Err("--file needs a non-empty file name".to_string());
            }
            if extra.number == Some(0) {
                return Err("--number must be at least 1".to_string());
            }
            filter.flush = Some(FlushTask {
                control,
                file: extra.file.map(|name| name.trim().to_string()),
                length: extra.length.map(|length| length.trim().to_string()),
                number: extra.number,
                stream: extra.stream,
                jobid: extra.jobid,
            });
        }
        match filter.mode() {
            LogMode::Dump => match tail {
                Some(0) => return Err("tail must be at least 1 line".to_string()),
                Some(tail) if tail > MAX_LOG_TAIL => {
                    return Err(format!(
                        "tail {tail} exceeds {MAX_LOG_TAIL} lines; the device caps one shell task near 300 KB"
                    ))
                }
                Some(tail) => filter.tail = Some(tail),
                None => filter.tail = Some(DEFAULT_LOG_TAIL),
            },
            // A management command has no window and no tail.
            LogMode::ClearBuffer
            | LogMode::WriteTask
            | LogMode::SetBaseLevel
            | LogMode::QueryBuffer
            | LogMode::SetBufferSize
            | LogMode::Statistics
            | LogMode::ClearStatistics
            | LogMode::SetPrivacy
            | LogMode::SetKmsg
            | LogMode::SetFlowControl => {}
        }
        Ok(filter)
    }

    /// What this invocation does: a dump, or one documented management command.
    pub(crate) fn mode(&self) -> LogMode {
        if self.flush.is_some() {
            LogMode::WriteTask
        } else if self.clear {
            LogMode::ClearBuffer
        } else if self.baselevel.is_some() {
            LogMode::SetBaseLevel
        } else if self.buffer_query {
            LogMode::QueryBuffer
        } else if self.set_buffer_size.is_some() {
            LogMode::SetBufferSize
        } else if self.statistics {
            LogMode::Statistics
        } else if self.clear_statistics {
            LogMode::ClearStatistics
        } else if self.privacy.is_some() {
            LogMode::SetPrivacy
        } else if self.kmsg.is_some() {
            LogMode::SetKmsg
        } else if self.flow_control.is_some() {
            LogMode::SetFlowControl
        } else {
            LogMode::Dump
        }
    }

    /// The argv of a management command, or `None` for a dump/follower.
    ///
    /// The device's own order is kept: `hilog -w start -f <name> -l <size> -n <n> -m <mode> -j <id>`
    /// (the doc's `hilog -w start -t kmsg -f kmsglog -l 2M -n 100 -m zlib`).
    pub(crate) fn control_argv(&self) -> Option<Vec<String>> {
        let type_args = |argv: &mut Vec<String>| {
            if let Some(log_type) = &self.log_type {
                argv.push("-t".to_string());
                argv.push(log_type.clone());
            }
        };
        match self.mode() {
            LogMode::Dump => None,
            LogMode::ClearBuffer => {
                let mut argv = vec!["hilog".to_string(), "-r".to_string()];
                type_args(&mut argv);
                Some(argv)
            }
            LogMode::SetBaseLevel => {
                let level = self.baselevel?;
                let mut argv = vec!["hilog".to_string(), "-b".to_string(), level.to_string()];
                if self.persist {
                    argv.push("--persist".to_string());
                }
                Some(argv)
            }
            LogMode::QueryBuffer => {
                let mut argv = vec!["hilog".to_string(), "-g".to_string()];
                type_args(&mut argv);
                Some(argv)
            }
            LogMode::SetBufferSize => {
                let size = self.set_buffer_size.clone()?;
                let mut argv = vec!["hilog".to_string(), "-G".to_string(), size];
                type_args(&mut argv);
                Some(argv)
            }
            LogMode::Statistics => Some(vec!["hilog".to_string(), "-s".to_string()]),
            LogMode::ClearStatistics => Some(vec!["hilog".to_string(), "-S".to_string()]),
            LogMode::SetPrivacy => Some(vec![
                "hilog".to_string(),
                "-p".to_string(),
                self.privacy.clone()?,
            ]),
            LogMode::SetKmsg => Some(vec![
                "hilog".to_string(),
                "-k".to_string(),
                self.kmsg.clone()?,
            ]),
            LogMode::SetFlowControl => Some(vec![
                "hilog".to_string(),
                "-Q".to_string(),
                self.flow_control.clone()?,
            ]),
            LogMode::WriteTask => {
                let task = self.flush.as_ref()?;
                let mut argv = vec![
                    "hilog".to_string(),
                    "-w".to_string(),
                    task.control.as_str().to_string(),
                ];
                if task.control == FlushControl::Start {
                    if let Some(file) = &task.file {
                        argv.push("-f".to_string());
                        argv.push(file.clone());
                    }
                    if let Some(length) = &task.length {
                        argv.push("-l".to_string());
                        argv.push(length.clone());
                    }
                    if let Some(number) = task.number {
                        argv.push("-n".to_string());
                        argv.push(number.to_string());
                    }
                    if let Some(stream) = task.stream {
                        argv.push("-m".to_string());
                        argv.push(stream.as_str().to_string());
                    }
                    if let Some(jobid) = task.jobid {
                        argv.push("-j".to_string());
                        argv.push(jobid.to_string());
                    }
                }
                type_args(&mut argv);
                Some(argv)
            }
        }
    }
}

/// Parse the documented `-l/--length` value (`B`, `KB`, `MB`, `GB` suffix; the doc's own example
/// is `2M`). The device accepts 64 KB .. 16 MB, so a value outside that is refused here.
pub(crate) fn parse_hilog_size(text: &str) -> Result<u64, String> {
    parse_size_flag(text, "--length")
}

/// Parse a documented `B/KB/MB/GB` size for one named flag. The device accepts 64 KB .. 16 MB
/// for both a flush file (`-l`) and the buffer size (`-G`); the caller applies the range.
pub(crate) fn parse_size_flag(text: &str, flag: &str) -> Result<u64, String> {
    let text = text.trim();
    let upper = text.to_ascii_uppercase();
    let (number, multiplier) = if let Some(rest) = upper.strip_suffix("KB") {
        (rest, 1024u64)
    } else if let Some(rest) = upper.strip_suffix("MB") {
        (rest, 1024 * 1024)
    } else if let Some(rest) = upper.strip_suffix("GB") {
        (rest, 1024 * 1024 * 1024)
    } else if let Some(rest) = upper.strip_suffix('B') {
        (rest, 1)
    } else if let Some(rest) = upper.strip_suffix('K') {
        (rest, 1024)
    } else if let Some(rest) = upper.strip_suffix('M') {
        (rest, 1024 * 1024)
    } else if let Some(rest) = upper.strip_suffix('G') {
        (rest, 1024 * 1024 * 1024)
    } else {
        (upper.as_str(), 1)
    };
    let bytes = number
        .trim()
        .parse::<u64>()
        .ok()
        .and_then(|value| value.checked_mul(multiplier))
        .ok_or_else(|| format!("invalid {flag} {text:?}: use e.g. 2M, 100KB, 1GB"))?;
    const MIN: u64 = 64 * 1024;
    const MAX: u64 = 16 * 1024 * 1024;
    if !(MIN..=MAX).contains(&bytes) {
        return Err(format!(
            "{flag} must be 64 KB..16 MB (the device's documented range), got {text:?} = {bytes} B"
        ));
    }
    Ok(bytes)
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
/// and the shell channel caps a task near 300 KB.
///
/// `-e` is not usable on this device: measured on the PLR-AL00 / API 26 target, `hilog -z 2 -e
/// PARAM` prints nothing while `hilog -z 2` prints the matching PARAM lines (`-e .` prints them
/// all), and `-x -e <expr>` returns 0 or 1 line where the buffer holds thousands. A device-side
/// expression would therefore silently empty every bounded dump, so keywords, `--regex` and the
/// crash marker (`FAULT`) are all matched here over the raw line; the device only applies the
/// level/type/pid/tag/domain filters it can be trusted with.
pub(crate) fn hilog_argv(filter: &LogFilter, pid: Option<u32>) -> Vec<String> {
    if filter.crash {
        let mut argv = vec![
            "hilog".to_string(),
            "-z".to_string(),
            filter.tail.unwrap_or(DEFAULT_LOG_TAIL).to_string(),
            "-L".to_string(),
            "E".to_string(),
        ];
        if let Some(log_type) = &filter.log_type {
            argv.push("-t".to_string());
            argv.push(log_type.clone());
        }
        if let Some(pid) = pid {
            argv.push("-P".to_string());
            argv.push(pid.to_string());
        }
        if let Some(format) = &filter.format {
            argv.push("-v".to_string());
            argv.push(format.clone());
        }
        return argv;
    }
    let mut argv = vec![
        "hilog".to_string(),
        "-z".to_string(),
        filter.tail.unwrap_or(DEFAULT_LOG_TAIL).to_string(),
    ];
    if let Some(log_type) = &filter.log_type {
        argv.push("-t".to_string());
        argv.push(log_type.clone());
    }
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
    if let Some(format) = &filter.format {
        argv.push("-v".to_string());
        argv.push(format.clone());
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
    // Clear / write-task / base-level are management commands: one argv, no window, no filters.
    if let Some(argv) = filter.control_argv() {
        return run_control(conn, &argv, idle);
    }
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
    let regex = compile_regex(filter)?;
    let mut entries: Vec<LogEntry> = text
        .lines()
        .map(parse_entry)
        .filter(|entry| {
            entry_matches(entry, filter, pid) && regex_matches(regex.as_ref(), &entry.raw)
        })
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

/// Run one management command (`-r`, `-w …`, `-b … [--persist]`). The device's own confirmation
/// text is kept as raw lines; there is no window, no pid and no local filtering.
pub(crate) fn run_control(
    conn: &mut HdcConn,
    argv: &[String],
    idle: Duration,
) -> Result<LogRun, LogError> {
    let stop = AtomicBool::new(false);
    let run = shell::run_argv(conn, argv, idle, &stop).map_err(LogError::from)?;
    let end = run.end;
    let raw = run.output;
    match end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(code) => {
            return Err(LogError::Remote(format!(
                "`{}` exited {code}: {}",
                argv.join(" "),
                crate::device::devtools::preview(&raw)
            )))
        }
        end => {
            return Err(LogError::Transport(format!(
                "`{}` ended without an exit status ({end:?}): {}",
                argv.join(" "),
                crate::device::devtools::preview(&raw)
            )))
        }
    }
    let text = String::from_utf8_lossy(&raw);
    // A ROM can lack a switch its own help lists: measured on PLR-AL00 / API 26, `hilog -p on`
    // exits 0 and prints `hilog: unrecognized option [CODE: -68]`. An exit status of 0 is not a
    // success when the tool says it did not understand the request.
    if let Some(line) = control_failure(&text) {
        return Err(LogError::Remote(format!(
            "`{}` printed an error: {line}",
            argv.join(" ")
        )));
    }
    Ok(LogRun {
        entries: text.lines().map(parse_entry).collect(),
        raw,
        pid: None,
    })
}

/// The device's own words for a management command that was not understood. A plain answer
/// (`Statistic info clear successfully`, `Statistic feature is not enable …`) is not a failure.
fn control_failure(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| {
            line.contains("unrecognized option")
                || line.contains("invalid option")
                || line.contains("Unknown option")
        })
        .map(str::to_string)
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
    if let Some(argv) = filter.control_argv() {
        return Err(LogError::Usage(format!(
            "--follow reads a stream; `{}` is a one-shot management command",
            argv.join(" ")
        )));
    }
    let pid = match &filter.bundle {
        Some(bundle) => {
            let mut conn =
                crate::device::hdc_proto::open_session(addr, "Ver: 3.2.0", identity, idle)
                    .map_err(LogError::Transport)?;
            Some(resolve_pid(&mut conn, bundle, idle)?)
        }
        None => filter.pid,
    };
    let regex = compile_regex(filter)?;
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
                if entry_matches(&parse_entry(line), filter, pid)
                    && regex_matches(regex.as_ref(), line)
                {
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
/// Compile `--regex` once per run. A malformed pattern is the caller's usage error, not a
/// device failure.
fn compile_regex(filter: &LogFilter) -> Result<Option<regex_lite::Regex>, LogError> {
    match &filter.regex {
        Some(pattern) => regex_lite::Regex::new(pattern).map(Some).map_err(|error| {
            LogError::Usage(format!(
                "--regex is not a valid regular expression: {error}"
            ))
        }),
        None => Ok(None),
    }
}

fn regex_matches(regex: Option<&regex_lite::Regex>, line: &str) -> bool {
    match regex {
        Some(regex) => regex.is_match(line),
        None => true,
    }
}

pub(crate) fn entry_matches(entry: &LogEntry, filter: &LogFilter, pid: Option<u32>) -> bool {
    // Crash mode is `-L E` on the device plus this marker here: the device's own `-e` selector
    // is unreliable (see [`hilog_argv`]), and FAULT is the tag HiviewDFX writes crash records
    // under.
    if filter.crash && !entry.raw.contains("FAULT") {
        return false;
    }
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
