//! Non-interactive device shell over one authenticated hdc connection.
//!
//! The hdc wire protocol carries no exit-status channel: the daemon relays the command's
//! merged stdout/stderr (`CMD_KERNEL_ECHO_RAW`) and then closes the task channel
//! (`CMD_KERNEL_CHANNEL_CLOSE`) with a one-byte close count. A command is therefore wrapped so
//! the device shell prints a nonce-tagged exit record as its last output; [`SentinelParser`]
//! removes that record and [`ShellRun::end`] reports what the four observable end states mean.
//!
//! stdout and stderr are merged by the daemon itself (`dup2` of both onto one pipe). [`run_with`]
//! can ask the wrapper to keep stderr in a device-side file and relay it after an error marker,
//! which is the only way this protocol can carry the two streams apart; the split loses the
//! interleaving order but keeps every byte on the side it was written to. That is what
//! `device shell` now does, and `ShellRun::stderr` carries the separated bytes.
//!
//! `-b <bundle>` runs the command from the bundle's data directory. The real daemon enters the
//! app's namespace because it is a system service; hvolt is a plain client, so it refuses
//! explicitly (exit 125 + [`ShellRun::sandbox_failed`]) when that directory is not reachable
//! instead of pretending the command ran inside the sandbox.
//!
//! # The two command forms of `device shell`
//!
//! One element is a shell command line: it is sent verbatim and the device's `/bin/sh -c` runs
//! it, so pipelines, `&&` and redirections mean what they mean in a shell (`shell "echo hi"`).
//! Two or more elements are an argv: every element is quoted, so an argument containing a space
//! stays one argument (`shell echo "a b"` prints `a b`). Real hdc only carries the first form;
//! the argv form is the boundary-preserving extension. [`command_for`] is the one place that
//! decides, and [`run_cli_with`] is the entry point `device shell` uses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::hdc_proto::{
    new_channel_id, HdcConn, PayloadProtect, RecvError, CMD_KERNEL_CHANNEL_CLOSE,
    CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE, V_CODE,
};

/// Bytes of the exit record kept back until the stream ends. The record is at most 45 bytes
/// (`\x1eHV.` + 32 hex + `.` + 3 digits + `\x1f`); the window covers it plus margin.
const TAIL_WINDOW: usize = 64;
/// Marker that opens every control record. RS (0x1e) cannot appear in ordinary text output.
const SENTINEL_OPEN: &[u8] = b"\x1eHV.";
/// Marker that closes every control record. US (0x1f).
const SENTINEL_CLOSE: u8 = 0x1f;
/// The record that separates stdout from stderr in split mode (`\x1eHV.<nonce>.E\x1f`).
const STDERR_MARK: &[u8] = b".E";
/// The record that says the bundle sandbox could not be entered (`\x1eHV.<nonce>.S0\x1f`).
const SANDBOX_MARK: &[u8] = b".S0";
/// Exit status the wrapper uses when `-b`'s directory is not reachable (shell convention: 125
/// is "the shell itself failed", never a command's own status).
pub(crate) const SANDBOX_FAILED_EXIT: u8 = 125;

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

/// What one invocation should do beyond running its argv.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ShellOptions<'a> {
    /// Enter this bundle's debug sandbox first (hdc `shell -b <bundlename>`).
    pub bundle: Option<&'a str>,
    /// Ask the device shell to keep stderr in its own stream.
    pub split_stderr: bool,
}

/// One completed shell invocation.
#[derive(Debug)]
pub(crate) struct ShellRun {
    pub end: ShellEnd,
    /// Command output with the control records removed. Bytes, because the daemon relays the
    /// command's raw output and callers decide whether it is text. In split mode this is stdout.
    pub output: Vec<u8>,
    /// stderr bytes when the split wrapper ran; empty in merged mode.
    pub stderr: Vec<u8>,
    /// Output arrived after the exit record (a background child still held the pipe).
    pub trailing_after_exit: bool,
    /// True when the device shell was asked to keep stderr apart from stdout.
    pub split: bool,
    /// The bundle whose debug sandbox the wrapper tried to enter (`-b`).
    pub sandbox: Option<String>,
    /// The wrapper could not enter the sandbox; the command never ran (exit 125).
    pub sandbox_failed: bool,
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

/// Resolve what the CLI handed us into the command line the device runs.
///
/// A single element is a shell line, returned verbatim so the device shell applies its own
/// syntax to it. Two or more elements are an argv, quoted so every boundary survives. Empty
/// input and NUL bytes are refused here, before a connection is opened.
pub(crate) fn command_for(argv: &[String]) -> Result<String, ShellError> {
    match argv {
        [] => Err(ShellError::EmptyArgv),
        [line] => {
            if line.is_empty() {
                return Err(ShellError::EmptyArgv);
            }
            if line.contains('\0') {
                return Err(ShellError::NulInArg);
            }
            Ok(line.clone())
        }
        argv => quote_argv(argv),
    }
}

/// The sandbox directory a bundle's debug shell runs in.
///
/// The daemon's own `-b` enters the app's namespace; hvolt has no privileged daemon, so it runs
/// the command from the bundle's data directory instead and refuses when that directory is not
/// reachable, rather than silently running the command outside the sandbox.
pub(crate) fn sandbox_dir(bundle: &str) -> String {
    format!("/data/app/el2/100/base/{bundle}")
}

/// `cd` into the bundle sandbox, or print the failure marker and exit 125.
fn sandbox_prefix(bundle: &str) -> String {
    let dir = sandbox_dir(bundle);
    format!(
        "__hvolt_s='{dir}';cd \"$__hvolt_s\" 2>/dev/null||{{ printf '\\036HV.%s.S0\\037' \"$__hvolt_n\";printf '\\036HV.%s.%d\\037' \"$__hvolt_n\" {SANDBOX_FAILED_EXIT};exit {SANDBOX_FAILED_EXIT}; }};"
    )
}

/// Build the device command line for one invocation.
///
/// Merged mode prints the exit record as the last output (the shape every existing caller sees).
/// Split mode additionally redirects the command's stderr to a device-side temp file, then prints
/// `STDERR_MARK`, the file, and the exit record last; the parser takes everything between the
/// marker and the record as stderr. The wrapper removes the temp file on exit.
fn wrap_command(command: &str, nonce: &str, options: ShellOptions<'_>) -> String {
    let mut out = format!("__hvolt_n='{nonce}';");
    if let Some(bundle) = options.bundle {
        out.push_str(&sandbox_prefix(bundle));
    }
    if options.split_stderr {
        out.push_str(
            "__hvolt_e=/data/local/tmp/.hvolt.$__hvolt_n.err;trap 'rm -f \"$__hvolt_e\"' EXIT;",
        );
        out.push_str(&format!(
            "( {command}\n) 2>\"$__hvolt_e\";__hvolt_rc=$?;printf '\\036HV.%s.E\\037' \"$__hvolt_n\";cat \"$__hvolt_e\";printf '\\036HV.%s.%d\\037' \"$__hvolt_n\" \"$__hvolt_rc\""
        ));
    } else {
        out.push_str(&format!(
            "( {command}\n);__hvolt_rc=$?;printf '\\036HV.%s.%d\\037' \"$__hvolt_n\" \"$__hvolt_rc\""
        ));
    }
    out
}

fn new_nonce() -> String {
    format!(
        "{:016x}{:016x}",
        rand::random::<u64>(),
        rand::random::<u64>()
    )
}

/// Streaming parser for the control records. Keeps a bounded tail so a record may be split
/// across frames; everything before the tail is released immediately.
#[derive(Debug)]
pub(crate) struct SentinelParser {
    nonce: String,
    tail: Vec<u8>,
    exit: Option<u8>,
    trailing: bool,
    split: bool,
    in_stderr: bool,
    stderr: Vec<u8>,
    sandbox_failed: bool,
}

impl SentinelParser {
    /// Merged-mode parser: the constructor the parser tests exercise directly.
    #[cfg(test)]
    pub(crate) fn new(nonce: &str) -> Self {
        Self::with_mode(nonce, false)
    }

    pub(crate) fn with_mode(nonce: &str, split: bool) -> Self {
        Self {
            nonce: nonce.to_string(),
            tail: Vec::new(),
            exit: None,
            trailing: false,
            split,
            in_stderr: false,
            stderr: Vec::new(),
            sandbox_failed: false,
        }
    }

    pub(crate) fn sandbox_failed(&self) -> bool {
        self.sandbox_failed
    }

    pub(crate) fn take_stderr(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.stderr)
    }

    /// Search for `\x1eHV.<nonce><suffix>\x1f`; returns the byte range it occupies.
    fn find_suffix(&self, suffix: &[u8]) -> Option<(usize, usize)> {
        let mut from = 0usize;
        while let Some(offset) = self.tail[from..]
            .windows(SENTINEL_OPEN.len())
            .position(|w| w == SENTINEL_OPEN)
        {
            let start = from + offset;
            let mut pos = start + SENTINEL_OPEN.len();
            if self.tail.len() < pos + self.nonce.len() + suffix.len() + 1 {
                return None;
            }
            if &self.tail[pos..pos + self.nonce.len()] != self.nonce.as_bytes() {
                from = start + 1;
                continue;
            }
            pos += self.nonce.len();
            if &self.tail[pos..pos + suffix.len()] != suffix {
                from = start + 1;
                continue;
            }
            pos += suffix.len();
            if self.tail[pos] != SENTINEL_CLOSE {
                from = start + 1;
                continue;
            }
            return Some((start, pos + 1));
        }
        None
    }

    /// Look for `\x1eHV.<nonce>.<rc>\x1f` inside the tail; returns `(start, end, rc)`.
    fn find_exit(&self) -> Option<(usize, usize, u8)> {
        let mut from = 0usize;
        while let Some(offset) = self.tail[from..]
            .windows(SENTINEL_OPEN.len())
            .position(|w| w == SENTINEL_OPEN)
        {
            let start = from + offset;
            let mut pos = start + SENTINEL_OPEN.len();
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

    /// Release `chunk` minus the held tail; when a record is complete it is consumed and nothing
    /// after it is held back.
    pub(crate) fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        if self.exit.is_some() {
            self.trailing |= !chunk.is_empty();
            out.extend_from_slice(chunk);
            return;
        }
        self.tail.extend_from_slice(chunk);
        loop {
            if !self.in_stderr {
                // The sandbox marker can arrive in either mode: `-b` is orthogonal to whether
                // the caller asked for the streams to be split.
                if let Some((start, end)) = self.find_suffix(SANDBOX_MARK) {
                    out.extend_from_slice(&self.tail[..start]);
                    self.tail.drain(..end);
                    self.sandbox_failed = true;
                    continue;
                }
            }
            if self.split && !self.in_stderr {
                if let Some((start, end)) = self.find_suffix(STDERR_MARK) {
                    out.extend_from_slice(&self.tail[..start]);
                    self.tail.drain(..end);
                    self.in_stderr = true;
                    continue;
                }
            }
            if let Some((start, end, code)) = self.find_exit() {
                if self.split && self.in_stderr {
                    self.stderr.extend_from_slice(&self.tail[..start]);
                } else {
                    out.extend_from_slice(&self.tail[..start]);
                }
                if end < self.tail.len() {
                    self.trailing = true;
                    let rest = self.tail[end..].to_vec();
                    if self.split && self.in_stderr {
                        self.stderr.extend_from_slice(&rest);
                    } else {
                        out.extend_from_slice(&rest);
                    }
                }
                self.exit = Some(code);
                self.tail.clear();
                return;
            }
            break;
        }
        if self.tail.len() > TAIL_WINDOW {
            let flush = self.tail.len() - TAIL_WINDOW;
            let bytes: Vec<u8> = self.tail.drain(..flush).collect();
            if self.split && self.in_stderr {
                self.stderr.extend_from_slice(&bytes);
            } else {
                out.extend_from_slice(&bytes);
            }
        }
    }

    /// Flush whatever is still held. Returns the exit code, if the record was seen.
    pub(crate) fn finish(&mut self, out: &mut Vec<u8>) -> Option<u8> {
        if self.exit.is_none() && !self.tail.is_empty() {
            if self.split && self.in_stderr {
                self.stderr.extend_from_slice(&self.tail);
            } else {
                out.extend_from_slice(&self.tail);
            }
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

/// Run `command` (already `sh` syntax) with the given options on an authenticated connection.
///
/// `idle` bounds the silence allowed on the task channel; heartbeats on channel 0 do not
/// extend it. `stop` is polled between frames so an embedder can cancel without waiting for
/// the device.
pub(crate) fn run_with(
    conn: &mut HdcConn,
    command: &str,
    options: ShellOptions<'_>,
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    let nonce = new_nonce();
    let wrapped = wrap_command(command, &nonce, options);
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

    let mut parser = SentinelParser::with_mode(&nonce, options.split_stderr);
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
            return Ok(collect(parser, ShellEnd::TimedOut, output, options));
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
                return Ok(collect(parser, ShellEnd::TransportBroken, output, options));
            }
        }
    }

    let exit = parser.finish(&mut output);
    let end = match exit {
        Some(code) => ShellEnd::Exited(code),
        None => ShellEnd::ExitUnknown,
    };
    Ok(collect(parser, end, output, options))
}

/// Fold the parser's state and the collected stdout into the public result.
fn collect(
    mut parser: SentinelParser,
    end: ShellEnd,
    output: Vec<u8>,
    options: ShellOptions<'_>,
) -> ShellRun {
    let stderr = parser.take_stderr();
    ShellRun {
        end,
        output,
        stderr,
        trailing_after_exit: parser.trailing,
        split: options.split_stderr,
        sandbox: options.bundle.map(str::to_string),
        sandbox_failed: parser.sandbox_failed(),
    }
}

/// Run a command line in merged mode (the historical behaviour).
pub(crate) fn run(
    conn: &mut HdcConn,
    command: &str,
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    run_with(conn, command, ShellOptions::default(), idle, stop)
}

/// Run an argv with argument boundaries preserved, in merged mode.
pub(crate) fn run_argv(
    conn: &mut HdcConn,
    argv: &[String],
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    run_argv_with(conn, argv, ShellOptions::default(), idle, stop)
}

/// Run an argv with argument boundaries preserved and the given options.
pub(crate) fn run_argv_with(
    conn: &mut HdcConn,
    argv: &[String],
    options: ShellOptions<'_>,
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    let command = quote_argv(argv)?;
    run_with(conn, &command, options, idle, stop)
}

/// Run the command form the CLI accepts: one element is a shell line, more are an argv.
///
/// This is `device shell`'s entry point. The library keeps [`run_argv`] as a pure argv API so
/// internal callers (hidumper, hilog, bm, ...) cannot accidentally turn a one-word argv into
/// shell syntax; only the CLI boundary applies the dual-form rule.
pub(crate) fn run_cli_with(
    conn: &mut HdcConn,
    argv: &[String],
    options: ShellOptions<'_>,
    idle: Duration,
    stop: &AtomicBool,
) -> Result<ShellRun, ShellError> {
    let command = command_for(argv)?;
    run_with(conn, &command, options, idle, stop)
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

    #[test]
    fn one_element_is_a_shell_line_sent_verbatim() {
        let argv = vec!["echo hi | tr a-z A-Z && echo done".to_string()];
        assert_eq!(
            command_for(&argv).expect("shell line"),
            "echo hi | tr a-z A-Z && echo done"
        );
        // A lone word is also a valid shell line: the device shell runs it as a command.
        assert_eq!(command_for(&["ls".to_string()]).expect("word"), "ls");
    }

    #[test]
    fn several_elements_are_quoted_as_an_argv() {
        let argv = vec!["echo".to_string(), "a b".to_string()];
        assert_eq!(command_for(&argv).expect("argv"), "'echo' 'a b'");
    }

    #[test]
    fn an_empty_or_nul_shell_line_is_rejected() {
        assert!(matches!(
            command_for(&[String::new()]),
            Err(ShellError::EmptyArgv)
        ));
        assert!(matches!(
            command_for(&["echo a\0b".to_string()]),
            Err(ShellError::NulInArg)
        ));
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

    #[test]
    fn split_mode_separates_stderr_and_keeps_the_exit_record_out() {
        let nonce = "00112233445566778899aabbccddeeff";
        let script = format!("out\n\x1eHV.{nonce}.E\x1fwarn\n\x1eHV.{nonce}.3\x1f");
        let mut parser = SentinelParser::with_mode(nonce, true);
        let mut out = Vec::new();
        for byte in script.as_bytes() {
            parser.feed(&[*byte], &mut out);
        }
        assert_eq!(parser.finish(&mut out), Some(3));
        assert_eq!(out, b"out\n");
        assert_eq!(parser.take_stderr(), b"warn\n");
        assert!(!parser.sandbox_failed());
    }

    #[test]
    fn split_mode_without_an_error_marker_is_all_stdout() {
        let nonce = "00112233445566778899aabbccddeeff";
        let script = format!("out\n\x1eHV.{nonce}.0\x1f");
        let mut parser = SentinelParser::with_mode(nonce, true);
        let mut out = Vec::new();
        parser.feed(script.as_bytes(), &mut out);
        assert_eq!(parser.finish(&mut out), Some(0));
        assert_eq!(out, b"out\n");
        assert!(parser.take_stderr().is_empty());
    }

    #[test]
    fn sandbox_failure_record_sets_the_flag_and_the_exit_status() {
        let nonce = "00112233445566778899aabbccddeeff";
        let script = format!("\x1eHV.{nonce}.S0\x1f\x1eHV.{nonce}.{SANDBOX_FAILED_EXIT}\x1f");
        let mut parser = SentinelParser::with_mode(nonce, true);
        let mut out = Vec::new();
        parser.feed(script.as_bytes(), &mut out);
        assert_eq!(parser.finish(&mut out), Some(SANDBOX_FAILED_EXIT));
        assert!(parser.sandbox_failed());
        assert!(out.is_empty());
    }

    #[test]
    fn the_sandbox_wrapper_cds_before_running_the_command() {
        let nonce = "00112233445566778899aabbccddeeff";
        let command = wrap_command(
            "ls",
            nonce,
            ShellOptions {
                bundle: Some("com.example.demo"),
                split_stderr: false,
            },
        );
        assert!(command.contains("cd \"$__hvolt_s\""));
        assert!(command.contains("/data/app/el2/100/base/com.example.demo"));
        assert!(command.contains("( ls\n)"));
        assert!(command.contains("\\036HV.%s.%d\\037' \"$__hvolt_n\" \"$__hvolt_rc\""));
    }

    #[test]
    fn the_split_wrapper_redirects_stderr_and_prints_the_marker() {
        let nonce = "00112233445566778899aabbccddeeff";
        let command = wrap_command(
            "ls",
            nonce,
            ShellOptions {
                bundle: None,
                split_stderr: true,
            },
        );
        assert!(command.contains("2>\"$__hvolt_e\""));
        assert!(command.contains("printf '\\036HV.%s.E\\037'"));
        assert!(command.contains("cat \"$__hvolt_e\""));
        assert!(command.contains("trap 'rm -f \"$__hvolt_e\"' EXIT"));
    }

    #[test]
    fn merged_mode_does_not_redirect_anything() {
        let nonce = "00112233445566778899aabbccddeeff";
        let command = wrap_command("ls", nonce, ShellOptions::default());
        assert!(!command.contains("__hvolt_e"));
        assert!(!command.contains("cd \"$__hvolt_s\""));
        assert!(command.contains("( ls\n)"));
    }
}
