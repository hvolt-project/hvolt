//! `devicedebug`: signal a debuggable app process on the device.
//!
//! Upstream: OpenHarmony `startup_appspawn` — `service/devicedebug/devicedebug_main.c` and
//! `service/devicedebug/kill/src/devicedebug_kill.c` — plus the SDK tool doc
//! `tools/devicedebug-tool.md`. The tool has two documented faces:
//!
//! - `devicedebug help` prints the command list (read-only; `doc_tools::devicedebug_help`).
//! - `devicedebug kill -<signal> <pid>` asks appspawn (`MSG_DEVICE_DEBUG`, JSON
//!   `{"app":<pid>,"op":"kill","args":{"signal":<n>}}`) to signal a pid that appspawn spawned
//!   and marked debuggable.
//!
//! The device answers through the exit status, not the text: `0` signalled, `32` no such app
//! process (the pid is not one appspawn spawned), `33` not a debuggable app, `19` developer mode
//! is off, `18`/`22` the tool rejected the argv. The 2026-12-11 device reading
//! (HarmonyOS 7.0.0.111) printed nothing and answered only with those statuses, so the status is
//! the contract this module maps — the device's own text, when a build does print it, is kept in
//! the error message.
//!
//! The CLI refuses a kill whose signal is outside `1..=64` or whose pid is not a positive `pid_t`
//! before any session is opened ([`KillRequest::check`]), so a typo is `CLI.USAGE` and never a
//! device round trip.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::device::doc_tools::{ToolError, ToolOutput};
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd};

/// `devicedebug kill` accepts signal `1..=SIGRTMAX`; SIGRTMAX is 64 on the device
/// (`devicedebug_kill.c`: `signal > SIGRTMAX || signal <= 0` → `ERRNO_PARAM_INVALID`).
pub(crate) const SIGNAL_MIN: u8 = 1;
pub(crate) const SIGNAL_MAX: u8 = 64;

/// `kill` means terminate and the documented example is `-9`, so the flag's default is SIGKILL.
pub(crate) const DEFAULT_SIGNAL: u8 = 9;

/// `pid_t` is a signed 32-bit int on the device; a larger token would wrap in the tool's `atoi`.
pub(crate) const PID_MAX: u32 = i32::MAX as u32;

/// The appspawn verdicts the device answers a kill request with
/// (`devicedebug_base.h` plus appspawn's two `AppSpawnErrorCode` values).
pub(crate) const EXIT_APP_NOT_EXIST: u8 = 32;
pub(crate) const EXIT_APP_NOT_DEBUGGABLE: u8 = 33;
/// `DEVICEDEBUG_ERRNO_NOT_IN_DEVELOPER_MODE` (`devicedebug_base.h: 0x13`).
pub(crate) const EXIT_NOT_IN_DEVELOPER_MODE: u8 = 0x13;
/// `DEVICEDEBUG_ERRNO_OPERATOR_TYPE_INVALID` (`0x11`), `ARGV_MISS` (`0x12`), `PARAM_INVALID` (`0x16`).
pub(crate) const EXIT_OPERATOR_TYPE_INVALID: u8 = 0x11;
pub(crate) const EXIT_OPERATOR_ARGV_MISS: u8 = 0x12;
pub(crate) const EXIT_PARAM_INVALID: u8 = 0x16;

/// One validated `devicedebug kill` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KillRequest {
    pub pid: u32,
    pub signal: u8,
}

impl KillRequest {
    /// Validate the two numbers the CLI carries. `signal` defaults to [`DEFAULT_SIGNAL`]; the pid
    /// has no default — signalling a pid the user never named would be guessing.
    pub(crate) fn check(pid: Option<u32>, signal: Option<u8>) -> Result<Self, ToolError> {
        let pid = pid.ok_or_else(|| {
            ToolError::Usage("devicedebug kill needs a pid (--kill PID)".to_string())
        })?;
        if pid == 0 || pid > PID_MAX {
            return Err(ToolError::Usage(format!(
                "devicedebug kill pid must be 1..={PID_MAX} (got {pid})"
            )));
        }
        let signal = signal.unwrap_or(DEFAULT_SIGNAL);
        if !(SIGNAL_MIN..=SIGNAL_MAX).contains(&signal) {
            return Err(ToolError::Usage(format!(
                "devicedebug kill signal must be {SIGNAL_MIN}..={SIGNAL_MAX} (got {signal})"
            )));
        }
        Ok(Self { pid, signal })
    }

    /// `devicedebug kill -<signal> <pid>` — the documented grammar.
    pub(crate) fn argv(&self) -> Vec<String> {
        vec![
            "devicedebug".to_string(),
            "kill".to_string(),
            format!("-{}", self.signal),
            self.pid.to_string(),
        ]
    }
}

/// Run one `devicedebug kill` and turn the device's exit status into the contract's family.
pub(crate) fn kill(
    conn: &mut HdcConn,
    request: &KillRequest,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let argv = request.argv();
    let stop = AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop).map_err(ToolError::from)?;
    let raw = String::from_utf8_lossy(&run.output).into_owned();
    let remote_exit = match run.end {
        ShellEnd::Exited(code) => Some(code),
        _ => None,
    };
    match run.end {
        ShellEnd::Exited(code) => {
            if let Some(error) = verdict(code, request, &raw) {
                return Err(error);
            }
            Ok(ToolOutput {
                tool: "devicedebug".to_string(),
                argv,
                end: run.end,
                raw,
                remote_exit,
            })
        }
        ShellEnd::TimedOut => Err(ToolError::Transport(format!(
            "devicedebug kill produced no answer for {}s",
            idle.as_secs()
        ))),
        ShellEnd::TransportBroken => Err(ToolError::Transport(
            "devicedebug kill: the device closed the channel before an exit status".to_string(),
        )),
        ShellEnd::ExitUnknown => Err(ToolError::Remote(
            "devicedebug kill: the command ended without the exit record (exec or wrapper replaced)"
                .to_string(),
        )),
    }
}

/// Map one exit status to the contract family, keeping the device's own words when it prints any.
fn verdict(code: u8, request: &KillRequest, raw: &str) -> Option<ToolError> {
    let excerpt: String = raw.trim().chars().take(400).collect();
    let answer = if excerpt.is_empty() {
        String::new()
    } else {
        format!(" (device answer: {excerpt})")
    };
    if raw.to_ascii_lowercase().contains("permission denied") {
        return Some(ToolError::Permission(format!(
            "devicedebug kill was refused: {excerpt}"
        )));
    }
    let error = match code {
        0 => return None,
        EXIT_APP_NOT_EXIST => ToolError::NotFound(format!(
            "devicedebug kill: {}: No such app process — the pid is not an appspawn-tracked debuggable app process{answer}",
            request.pid
        )),
        EXIT_APP_NOT_DEBUGGABLE => ToolError::Permission(format!(
            "devicedebug kill: process {} is not debuggable app{answer}",
            request.pid
        )),
        EXIT_NOT_IN_DEVELOPER_MODE => ToolError::Permission(format!(
            "devicedebug kill needs the device's developer mode (devicedebug exited {code}){answer}"
        )),
        EXIT_OPERATOR_TYPE_INVALID | EXIT_OPERATOR_ARGV_MISS | EXIT_PARAM_INVALID => {
            ToolError::Usage(format!(
                "the device rejected the devicedebug kill argv (devicedebug exited {code}){answer}"
            ))
        }
        126 => ToolError::Permission(format!(
            "the device shell refused to run devicedebug (exit 126){answer}"
        )),
        127 => ToolError::NotFound(format!(
            "devicedebug is not available on this device (the shell exited 127){answer}"
        )),
        _ => ToolError::Remote(format!("devicedebug kill exited {code}{answer}")),
    };
    Some(error)
}
