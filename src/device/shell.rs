//! Non-interactive device shell over one authenticated hdc connection.
//!
//! The hdc wire protocol carries no exit-status channel: the daemon relays the command's
//! merged stdout/stderr (`CMD_KERNEL_ECHO_RAW`) and then closes the task channel
//! (`CMD_KERNEL_CHANNEL_CLOSE`) with a one-byte close count. A command is therefore wrapped so
//! the device shell prints a nonce-tagged exit record as its last output; [`SentinelParser`]
//! removes that record and [`ShellRun::end`] reports what the four observable end states mean.
//!
//! stdout and stderr are merged by the daemon itself (`dup2` of both onto one pipe), so this
//! module never pretends to separate them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::hdc_proto::{
    new_channel_id, HdcConn, PayloadProtect, RecvError, CMD_KERNEL_CHANNEL_CLOSE,
    CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE, V_CODE,
};

/// Bytes of the exit record kept back until the stream ends. The record is at most 45 bytes
/// (`\x1eHV.` + 32 hex + `.` + 3 digits + `\x1f`); the window covers it plus margin.
const TAIL_WINDOW: usize = 64;
/// Marker that opens the exit record. RS (0x1e) cannot appear in ordinary text output.
const SENTINEL_OPEN: &[u8] = b"\x1eHV.";
/// Marker that closes the exit record. US (0x1f).
const SENTINEL_CLOSE: u8 = 0x1f;

/// How a shell command ended. These are the only states the protocol can distinguish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellEnd {
    /// The task channel closed and the exit record was the last output: real remote status.
    Exited(u8),
    /// The task channel closed without an exit record — the command replaced the wrapper shell
    /// (`exec`), the wrapper failed to parse, or the daemon dropped the task. Not a success.
    ExitUnknown,
    /// No frame for the whole idle budget; the task was asked to close.
    TimedOut,
    /// The transport failed (EOF, reset, USB error) before the task channel closed.
    TransportBroken,
}

/// One completed shell invocation.
#[derive(Debug)]
pub(crate) struct ShellRun {
    pub end: ShellEnd,
    /// Command output with the exit record removed. Bytes, because the daemon relays the
    /// command's raw output and callers decide whether it is text.
    pub output: Vec<u8>,
    /// Output arrived after the exit record (a background child still held the pipe).
    pub trailing_after_exit: bool,
}

/// Failures that happen before the device can report an end state.
#[derive(Debug)]
pub(crate) enum ShellError {
    /// The caller asked to stop; the task channel was closed.
    Interrupted,
    EmptyArgv,
    /// A `NUL` cannot travel through a C string on the device.
    NulInArg,
    Transport(String),
}

impl std::fmt::Display for ShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Interrupted => write!(f, "shell interrupted"),
            Self::EmptyArgv => write!(f, "no command given"),
            Self::NulInArg => write!(f, "argument contains a NUL byte"),
            Self::Transport(e) => write!(f, "shell transport: {e}"),
        }
    }
}

impl From<ShellError> for String {
    fn from(e: ShellError) -> Self {
        e.to_string()
    }
}

/// Quote one argument for the device's `sh`: single quotes keep every byte literal, and an
/// embedded single quote becomes `'\''`.
fn quote_arg(arg: &str, out: &mut String) {
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
}

/// Build the `sh` command line for an argv, preserving argument boundaries.
pub(crate) fn quote_argv(argv: &[String]) -> Result<String, ShellError> {
    if argv.is_empty() {
        return Err(ShellError::EmptyArgv);
    }
    let mut out = String::new();
    for (index, arg) in argv.iter().enumerate() {
        if arg.contains('\0') {
            return Err(ShellError::NulInArg);
        }
        if index > 0 {
            out.push(' ');
        }
        quote_arg(arg, &mut out);
    }
    Ok(out)
}

/// Wrap a command so the exit status is the last thing the device shell prints.
///
/// The subshell keeps the wrapper alive when the command calls `exit` or `exec`; if it still
/// disappears, the exit record is missing and the caller learns "unknown", never "success".
fn wrap_command(command: &str, nonce: &str) -> String {
    format!(
        "__hvolt_n='{nonce}';( {command}\n);__hvolt_rc=$?;printf '\\036HV.%s.%d\\037' \"$__hvolt_n\" \"$__hvolt_rc\""
    )
}

fn new_nonce() -> String {
    format!(
        "{:016x}{:016x}",
        rand::random::<u64>(),
        rand::random::<u64>()
    )
}

/// Streaming parser for the exit record. Keeps a bounded tail so the record may be split
/// across frames; everything before the tail is released immediately.
#[derive(Debug)]
pub(crate) struct SentinelParser {
    nonce: String,
    tail: Vec<u8>,
    exit: Option<u8>,
    trailing: bool,
}

impl SentinelParser {
    pub(crate) fn new(nonce: &str) -> Self {
        Self {
            nonce: nonce.to_string(),
            tail: Vec::new(),
            exit: None,
            trailing: false,
        }
    }

    /// Look for `\x1eHV.<nonce>.<rc>\x1f` inside the tail; returns `(start, end, rc)`.
    fn find(&self) -> Option<(usize, usize, u8)> {
        let needle = SENTINEL_OPEN;
        let mut from = 0usize;
        while let Some(offset) = self.tail[from..]
            .windows(needle.len())
            .position(|w| w == needle)
        {
            let start = from + offset;
            let mut pos = start + needle.len();
            if self.tail.len() < pos + self.nonce.len() + 3 {
                return None;
            }
            if &self.tail[pos..pos + self.nonce.len()] != self.nonce.as_bytes() {
                from = start + 1;
                continue;
            }
            pos += self.nonce.len();
            if self.tail[pos] != b'.' {
                from = start + 1;
                continue;
            }
            pos += 1;
            let digits_start = pos;
            while pos < self.tail.len() && self.tail[pos].is_ascii_digit() {
                pos += 1;
            }
            let digits = &self.tail[digits_start..pos];
            if digits.is_empty() || digits.len() > 3 || pos >= self.tail.len() {
                from = start + 1;
                continue;
            }
            if self.tail[pos] != SENTINEL_CLOSE {
                from = start + 1;
                continue;
            }
            let text = std::str::from_utf8(digits).ok()?;
            let code: u16 = text.parse().ok()?;
            return Some((start, pos + 1, (code & 0xff) as u8));
        }
        None
    }

    /// Release `chunk` minus the held tail; when the exit record is complete it is consumed and
    /// nothing after it is held back.
    pub(crate) fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        if self.exit.is_some() {
            self.trailing |= !chunk.is_empty();
            out.extend_from_slice(chunk);
            return;
        }
        self.tail.extend_from_slice(chunk);
        if let Some((start, end, code)) = self.find() {
            out.extend_from_slice(&self.tail[..start]);
            if end < self.tail.len() {
                self.trailing = true;
                out.extend_from_slice(&self.tail[end..]);
            }
            self.exit = Some(code);
            self.tail.clear();
            return;
        }
        if self.tail.len() > TAIL_WINDOW {
            let flush = self.tail.len() - TAIL_WINDOW;
            out.extend_from_slice(&self.tail[..flush]);
            self.tail.drain(..flush);
        }
    }

    /// Flush whatever is still held. Returns the exit code, if the record was seen.
    pub(crate) fn finish(&mut self, out: &mut Vec<u8>) -> Option<u8> {
        if self.exit.is_none() && !self.tail.is_empty() {
            out.extend_from_slice(&self.tail);
        }
        self.tail.clear();
        self.exit
    }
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

/// Run `command` (already `sh` syntax) on an authenticated connection.
///
/// `idle` bounds the silence allowed on the task channel; heartbeats on channel 0 do not
/// extend it. `stop` is polled between frames so an embedder can cancel without waiting for
/// the device.
pub(crate) fn run(
    conn: &mut HdcConn,
    command: &str,
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    let nonce = new_nonce();
    let wrapped = wrap_command(command, &nonce);
    let channel = new_channel_id();
    let protect = |cmd: u16| PayloadProtect {
        channel_id: channel,
        command_flag: cmd,
        check_sum: 0,
        v_code: V_CODE,
    };

    let mut payload = wrapped.into_bytes();
    payload.push(0);
    conn.send_packet(protect(CMD_UNITY_EXECUTE), &payload)
        .map_err(ShellError::Transport)?;

    let mut parser = SentinelParser::new(&nonce);
    let mut output = Vec::new();
    let mut last_frame = Instant::now();
    loop {
        if stop.load(Ordering::Relaxed) {
            close_channel(conn, channel);
            return Err(ShellError::Interrupted);
        }
        let remaining = idle.saturating_sub(last_frame.elapsed());
        if remaining.is_zero() {
            close_channel(conn, channel);
            parser.finish(&mut output);
            return Ok(ShellRun {
                end: ShellEnd::TimedOut,
                output,
                trailing_after_exit: parser.trailing,
            });
        }
        let slice = conn
            .poll_slice()
            .map(|s| s.min(remaining))
            .unwrap_or(remaining);
        conn.set_read_timeout(slice)
            .map_err(ShellError::Transport)?;
        match conn.recv_packet() {
            Ok((frame, chunk)) => {
                if frame.channel_id != channel {
                    continue;
                }
                match frame.command_flag {
                    CMD_KERNEL_ECHO_RAW => {
                        last_frame = Instant::now();
                        parser.feed(&chunk, &mut output);
                    }
                    CMD_KERNEL_CHANNEL_CLOSE => break,
                    _ => {}
                }
            }
            Err(RecvError::Timeout) => continue,
            Err(_error) => {
                parser.finish(&mut output);
                return Ok(ShellRun {
                    end: ShellEnd::TransportBroken,
                    output,
                    trailing_after_exit: parser.trailing,
                });
            }
        }
    }

    let exit = parser.finish(&mut output);
    let trailing = parser.trailing;
    Ok(ShellRun {
        end: match exit {
            Some(code) => ShellEnd::Exited(code),
            None => ShellEnd::ExitUnknown,
        },
        output,
        trailing_after_exit: trailing,
    })
}

/// Run an argv with argument boundaries preserved.
pub(crate) fn run_argv(
    conn: &mut HdcConn,
    argv: &[String],
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    let command = quote_argv(argv)?;
    run(conn, &command, idle, stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_boundaries_survive_quoting() {
        let argv = vec![
            "echo".to_string(),
            "a b".to_string(),
            "c'd".to_string(),
            String::new(),
        ];
        let command = quote_argv(&argv).expect("argv quotes");
        assert_eq!(command, "'echo' 'a b' 'c'\\''d' ''");
    }

    #[test]
    fn nul_argument_is_rejected() {
        let argv = vec!["printf".to_string(), "a\0b".to_string()];
        assert!(matches!(quote_argv(&argv), Err(ShellError::NulInArg)));
    }

    #[test]
    fn empty_argv_is_rejected() {
        assert!(matches!(quote_argv(&[]), Err(ShellError::EmptyArgv)));
    }

    fn parse(chunks: &[&[u8]], nonce: &str) -> (Vec<u8>, Option<u8>) {
        let mut parser = SentinelParser::new(nonce);
        let mut out = Vec::new();
        for chunk in chunks {
            parser.feed(chunk, &mut out);
        }
        let exit = parser.finish(&mut out);
        (out, exit)
    }

    #[test]
    fn exit_record_is_stripped_from_output() {
        let nonce = "00112233445566778899aabbccddeeff";
        let record = format!("\x1eHV.{nonce}.7\x1f");
        let mut bytes = b"hello\n".to_vec();
        bytes.extend_from_slice(record.as_bytes());
        let (out, exit) = parse(&[&bytes], nonce);
        assert_eq!(out, b"hello\n");
        assert_eq!(exit, Some(7));
    }

    #[test]
    fn exit_record_split_across_frames_is_recognized() {
        let nonce = "00112233445566778899aabbccddeeff";
        let record = format!("\x1eHV.{nonce}.130\x1f");
        let bytes = record.as_bytes();
        let (out, exit) = parse(&[b"x", &bytes[..7], &bytes[7..20], &bytes[20..]], nonce);
        assert_eq!(out, b"x");
        assert_eq!(exit, Some(130));
    }

    #[test]
    fn sentinel_with_wrong_nonce_stays_data() {
        let nonce = "00112233445566778899aabbccddeeff";
        let other = "ffeeddccbbaa99887766554433221100";
        let record = format!("\x1eHV.{other}.0\x1f");
        let (out, exit) = parse(&[record.as_bytes()], nonce);
        assert_eq!(out, record.as_bytes());
        assert_eq!(exit, None);
    }

    #[test]
    fn output_after_exit_record_is_kept_and_flagged() {
        let nonce = "00112233445566778899aabbccddeeff";
        let record = format!("\x1eHV.{nonce}.0\x1f");
        let mut parser = SentinelParser::new(nonce);
        let mut out = Vec::new();
        parser.feed(record.as_bytes(), &mut out);
        parser.feed(b"late\n", &mut out);
        assert_eq!(parser.finish(&mut out), Some(0));
        assert_eq!(out, b"late\n");
        assert!(parser.trailing);
    }

    #[test]
    fn missing_exit_record_flushes_the_held_tail() {
        let nonce = "00112233445566778899aabbccddeeff";
        let (out, exit) = parse(&[b"line only\n"], nonce);
        assert_eq!(out, b"line only\n");
        assert_eq!(exit, None);
    }
}
