//! `device jpid` / `device jpid --track`: the JDWP process list and its tracked updates.
//!
//! These are hdc wire commands, not device shell tools. `CMD_JDWP_LIST = 1008` and
//! `CMD_JDWP_TRACK = 1009` are the enum values in the referenced upstream source
//! (`developtools_hdc @ master`, `src/common/define_enum.h`: the unity command block —
//! EXECUTE=1001, REMOUNT=1002, REBOOT=1003, RUNMODE=1004, HILOG=1005, ROOTRUN=1007,
//! **JDWP_LIST=1008**, **JDWP_TRACK=1009**; `CMD_UNITY_JPID` is an alias of JDWP_LIST).
//!
//! The answers arrive as `CMD_KERNEL_ECHO` frames (`session.cpp: LogMsg` prepends one
//! `MessageLevel` byte: FAIL=0, INFO=1, OK=2), and the task closes the channel when it is done:
//!
//! - `jpid` (`daemon_unity.cpp: ListJdwpProcess`) sends one `MSG_OK` line list of pids and
//!   finishes the task; an empty list is the device's `[Empty]` sentinel.
//! - `track-jpid` (`daemon_unity.cpp: TrackJdwpProcess`) registers a tracker and pushes the list
//!   immediately, then on every app start/exit. Each tracked list is prefixed with its length
//!   as four hex digits plus `\n` (`jdwp.cpp: JdwpProcessListMsg`), and rows are
//!   `pid package [debug|release]` (`jdwp.cpp: GetProcessListExtendPkgName`).
//!
//! hdc's `track-jpid` runs until interrupted; hvolt bounds it (`--updates`, `--timeout`) and
//! closes the task channel itself, because a command that can never return is not a CLI leaf.

use std::time::{Duration, Instant};

use crate::device::hdc_proto::{
    new_channel_id, HdcConn, PayloadProtect, RecvError, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO,
    V_CODE,
};

/// Idle budget for one JDWP exchange.
pub(crate) const JDWP_IDLE: Duration = Duration::from_secs(15);

/// `define_enum.h`: `CMD_JDWP_LIST` in the unity block.
pub(crate) const CMD_JDWP_LIST: u16 = 1008;
/// `define_enum.h`: `CMD_JDWP_TRACK` in the unity block.
pub(crate) const CMD_JDWP_TRACK: u16 = 1009;

/// `MessageLevel::MSG_FAIL` (`define_enum.h`).
const MSG_FAIL: u8 = 0;
/// `MessageLevel::MSG_OK`.
const MSG_OK: u8 = 2;

/// The sentinel the daemon sends for an empty process list (`define.h: EMPTY_ECHO`).
const EMPTY_ECHO: &str = "[Empty]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JpidEntry {
    pub pid: u32,
    /// Package/process name when the device build carries the extended list (empty otherwise).
    pub process: String,
    /// `debug` / `release` when the tracked list asks for the tag (`-a`).
    pub tag: Option<String>,
}

#[derive(Debug)]
pub(crate) struct JpidList {
    pub pids: Vec<u32>,
    pub entries: Vec<JpidEntry>,
    pub raw: String,
}

#[derive(Debug)]
pub(crate) enum JdwpError {
    Transport(String),
    Remote(String),
    Protocol(String),
}

impl std::fmt::Display for JdwpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JdwpError::Transport(text) | JdwpError::Remote(text) | JdwpError::Protocol(text) => {
                f.write_str(text)
            }
        }
    }
}

/// What `track-jpid` asks the device for (`translate.cpp`: no flag → debug only, `-p` → all,
/// `-a` → all with the debug/release tag).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrackMode {
    DebugOnly,
    All,
    AllWithTag,
}

impl TrackMode {
    /// The payload hdc sends for the mode (`translate.cpp`: an empty payload, `p`, or `a`).
    fn payload(self) -> &'static [u8] {
        match self {
            TrackMode::DebugOnly => b"",
            TrackMode::All => b"p",
            TrackMode::AllWithTag => b"a",
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TrackMode::DebugOnly => "debug",
            TrackMode::All => "all",
            TrackMode::AllWithTag => "all-with-tag",
        }
    }
}

/// How one JDWP exchange ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JdwpEnd {
    /// The daemon finished the task and closed the channel.
    Closed,
    /// The caller's update budget was reached; hvolt closed the channel.
    ClientClosed,
    /// No frame arrived for the idle budget; hvolt closed the channel.
    TimedOut,
}

impl JdwpEnd {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            JdwpEnd::Closed => "closed",
            JdwpEnd::ClientClosed => "client_closed",
            JdwpEnd::TimedOut => "timed_out",
        }
    }
}

/// `jpid`: one snapshot of the JDWP pids.
pub(crate) fn list(conn: &mut HdcConn, idle: Duration) -> Result<JpidList, JdwpError> {
    let (messages, end) = exchange(conn, CMD_JDWP_LIST, b"", idle, usize::MAX)?;
    if matches!(end, JdwpEnd::TimedOut) {
        return Err(JdwpError::Transport(
            "jpid: the device sent no answer before the idle budget".to_string(),
        ));
    }
    if let Some(failure) = messages.iter().find(|text| text.starts_with("Failed")) {
        return Err(JdwpError::Remote(format!("jpid was refused: {failure}")));
    }
    let raw = messages.join("\n");
    let (pids, entries) = parse_list(&raw)?;
    Ok(JpidList { pids, entries, raw })
}

/// One pushed `track-jpid` snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrackSnapshot {
    pub entries: Vec<JpidEntry>,
    pub raw: String,
}

/// The bounded tracked stream: the mode that was asked, how the exchange ended, and the pushed
/// snapshots in arrival order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrackReport {
    pub mode: String,
    pub end: JdwpEnd,
    pub snapshots: Vec<TrackSnapshot>,
}

/// `track-jpid`: up to `updates` pushed snapshots, bounded in wall time by `idle`.
pub(crate) fn track(
    conn: &mut HdcConn,
    mode: TrackMode,
    updates: usize,
    idle: Duration,
) -> Result<TrackReport, JdwpError> {
    if updates == 0 {
        return Err(JdwpError::Protocol(
            "track-jpid needs at least one update".to_string(),
        ));
    }
    let (messages, end) = exchange(conn, CMD_JDWP_TRACK, mode.payload(), idle, updates)?;
    let mut snapshots = Vec::new();
    for text in messages {
        let (entries, raw) = parse_tracked(&text)?;
        snapshots.push(TrackSnapshot { entries, raw });
    }
    if snapshots.is_empty() {
        return Err(JdwpError::Transport(
            "track-jpid: the device sent no snapshot before the idle budget".to_string(),
        ));
    }
    Ok(TrackReport {
        mode: mode.as_str().to_string(),
        end,
        snapshots,
    })
}

/// Send one JDWP command on its own channel and collect the `MSG_*` texts the daemon echoes.
///
/// `max_messages` bounds the tracked stream; `usize::MAX` reads until the daemon closes. On the
/// bound (or on the idle timeout) the task channel is closed explicitly so the device drops the
/// tracker instead of keeping it for a client that went away.
fn exchange(
    conn: &mut HdcConn,
    command: u16,
    payload: &[u8],
    idle: Duration,
    max_messages: usize,
) -> Result<(Vec<String>, JdwpEnd), JdwpError> {
    let channel = new_channel_id();
    let protect = |flag: u16| PayloadProtect {
        channel_id: channel,
        command_flag: flag,
        check_sum: 0,
        v_code: V_CODE,
    };
    conn.send_packet(protect(command), payload)
        .map_err(JdwpError::Transport)?;

    let mut messages = Vec::new();
    let mut last_frame = Instant::now();
    let mut failures: Vec<String> = Vec::new();
    let end;
    loop {
        if messages.len() >= max_messages {
            close_channel(conn, channel);
            end = JdwpEnd::ClientClosed;
            break;
        }
        let remaining = idle.saturating_sub(last_frame.elapsed());
        if remaining.is_zero() {
            close_channel(conn, channel);
            end = JdwpEnd::TimedOut;
            break;
        }
        let slice = conn
            .poll_slice()
            .map(|slice| slice.min(remaining))
            .unwrap_or(remaining);
        conn.set_read_timeout(slice).map_err(JdwpError::Transport)?;
        match conn.recv_packet() {
            Ok((frame, chunk)) => {
                if frame.channel_id != channel {
                    continue;
                }
                match frame.command_flag {
                    CMD_KERNEL_ECHO => {
                        last_frame = Instant::now();
                        if chunk.is_empty() {
                            continue;
                        }
                        let level = chunk[0];
                        let text = String::from_utf8_lossy(&chunk[1..]).into_owned();
                        match level {
                            MSG_OK => messages.push(text),
                            MSG_FAIL => failures.push(text),
                            _ => {}
                        }
                    }
                    CMD_KERNEL_CHANNEL_CLOSE => {
                        end = JdwpEnd::Closed;
                        break;
                    }
                    _ => {}
                }
            }
            Err(RecvError::Timeout) => continue,
            Err(error) => {
                close_channel(conn, channel);
                return Err(JdwpError::Transport(format!("jpid transport: {error:?}")));
            }
        }
    }
    if !failures.is_empty() && messages.is_empty() {
        return Err(JdwpError::Remote(failures.join("; ")));
    }
    Ok((messages, end))
}

fn close_channel(conn: &mut HdcConn, channel: u32) {
    let protect = PayloadProtect {
        channel_id: channel,
        command_flag: CMD_KERNEL_CHANNEL_CLOSE,
        check_sum: 0,
        v_code: V_CODE,
    };
    // Best effort: the task may already be gone.
    let _ = conn.send_packet(protect, &[1]);
}

/// Parse the `jpid` body: `[Empty]`, one pid per line, or (extended builds) `pid package`.
pub(crate) fn parse_list(text: &str) -> Result<(Vec<u32>, Vec<JpidEntry>), JdwpError> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed == EMPTY_ECHO {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut pids = Vec::new();
    let mut entries = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else { continue };
        let Ok(pid) = first.parse::<u32>() else {
            return Err(JdwpError::Protocol(format!(
                "jpid printed a row that is not a pid: {line:?}"
            )));
        };
        let process = parts.next().unwrap_or("").to_string();
        pids.push(pid);
        entries.push(JpidEntry {
            pid,
            process,
            tag: None,
        });
    }
    Ok((pids, entries))
}

/// Parse one tracked snapshot: optional `%04x\n` length prefix, then `pid package [tag]` rows.
pub(crate) fn parse_tracked(text: &str) -> Result<(Vec<JpidEntry>, String), JdwpError> {
    let mut lines = text.lines();
    let first = lines.clone().next().unwrap_or("");
    let body = if is_length_header(first) {
        lines.next();
        lines.collect::<Vec<&str>>().join("\n")
    } else {
        text.to_string()
    };
    let mut entries = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line == EMPTY_ECHO {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else { continue };
        let Ok(pid) = first.parse::<u32>() else {
            return Err(JdwpError::Protocol(format!(
                "track-jpid printed a row that is not a pid: {line:?}"
            )));
        };
        let process = parts.next().unwrap_or("").to_string();
        let tag = parts.next().map(str::to_string);
        entries.push(JpidEntry { pid, process, tag });
    }
    Ok((entries, text.to_string()))
}

/// A tracked message starts with four lowercase hex digits and a newline (`%04zx\n`).
fn is_length_header(line: &str) -> bool {
    line.len() == 4
        && line
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
