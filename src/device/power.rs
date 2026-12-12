//! `power-shell` write faces (DEV-21): `setmode`, `wakeup`, `suspend`, `timeout`.
//!
//! The grammar is the upstream tool's (`powermgr_power_manager/utils/shell/src/
//! power_shell_command.cpp`): `setmode <600|601|602|603>`, `wakeup`, `suspend`,
//! `timeout [-o <ms> | -r]`; `help` is the read-only face kept in [`crate::device::doc_tools`].
//!
//! Two upstream facts shape this module:
//!
//! * `main()` returns 0 for every command, including a refusal, so the exit status cannot tell
//!   success from failure. The verdict is the printed text (`Set Mode Success!`,
//!   `WakeupDevice is called`, `SuspendDevice is called`, `Override screen off time to N`,
//!   `Restore screen off time`, each with an optional ` failed` suffix).
//! * The developer-mode gate (`IsDeveloperMode`) returns `ERR_PERMISSION_DENIED` **before** the
//!   handler prints anything, and the shared `ShellCommand::OnCommand` calls the handler for its
//!   text and drops its `ErrCode`; `main()` then exits 0. A refusal therefore leaves the output
//!   empty, and the only way to keep it from looking like success is to require the face's own
//!   acknowledgement line. A zero-exit answer without that line is reported as
//!   `DEVICE.PERMISSION`, never as an applied change.
//! * `StrToInt` parses `timeout -o` into an `int32_t`, so the accepted range is
//!   1..=2147483647 ms; anything else is refused before a frame is sent.

use std::time::Duration;

use crate::device::doc_tools::{run, ToolError, ToolOutput};
use crate::device::hdc_proto::HdcConn;

/// The four power modes `power-shell setmode` documents (`SETMODE_HELP_MSG` upstream).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerMode {
    /// `600`: normal mode.
    Normal,
    /// `601`: power save mode.
    PowerSave,
    /// `602`: performance mode.
    Performance,
    /// `603`: extreme power save mode.
    ExtremePowerSave,
}

impl PowerMode {
    /// The documented mode for a numeric value; anything else is not a mode this surface sets.
    pub(crate) fn from_number(value: u16) -> Option<Self> {
        match value {
            600 => Some(Self::Normal),
            601 => Some(Self::PowerSave),
            602 => Some(Self::Performance),
            603 => Some(Self::ExtremePowerSave),
            _ => None,
        }
    }

    pub(crate) fn number(self) -> u16 {
        match self {
            Self::Normal => 600,
            Self::PowerSave => 601,
            Self::Performance => 602,
            Self::ExtremePowerSave => 603,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::PowerSave => "power save",
            Self::Performance => "performance",
            Self::ExtremePowerSave => "extreme power save",
        }
    }
}

/// The documented `setmode` values, for error text that names the alternatives.
pub(crate) const POWER_MODE_RANGE: &str =
    "600 (normal), 601 (power save), 602 (performance), 603 (extreme power save)";

/// Largest value `timeout -o` can carry: the tool parses it into an `int32_t`.
pub(crate) const MAX_TIMEOUT_MS: u32 = i32::MAX as u32;

/// One `power-shell` state change. Argument validation happens in [`PowerAction::argv`], before
/// any frame is sent, so a malformed request never reaches the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PowerAction {
    /// `power-shell setmode <600|601|602|603>`.
    SetMode(u16),
    /// `power-shell wakeup`.
    Wakeup,
    /// `power-shell suspend`.
    Suspend,
    /// `power-shell timeout -o <ms>`.
    TimeoutOverride(String),
    /// `power-shell timeout -r`.
    TimeoutRestore,
}

impl PowerAction {
    /// The exact device argv, or the usage error that keeps the request local.
    pub(crate) fn argv(&self) -> Result<Vec<String>, ToolError> {
        match self {
            Self::SetMode(value) => {
                let mode = PowerMode::from_number(*value).ok_or_else(|| {
                    ToolError::Usage(format!(
                        "power-shell setmode takes {POWER_MODE_RANGE}; got {value}"
                    ))
                })?;
                Ok(vec![
                    "power-shell".to_string(),
                    "setmode".to_string(),
                    mode.number().to_string(),
                ])
            }
            Self::Wakeup => Ok(vec!["power-shell".to_string(), "wakeup".to_string()]),
            Self::Suspend => Ok(vec!["power-shell".to_string(), "suspend".to_string()]),
            Self::TimeoutOverride(spec) => {
                let ms = parse_timeout_ms(spec)?;
                Ok(vec![
                    "power-shell".to_string(),
                    "timeout".to_string(),
                    "-o".to_string(),
                    ms.to_string(),
                ])
            }
            Self::TimeoutRestore => Ok(vec![
                "power-shell".to_string(),
                "timeout".to_string(),
                "-r".to_string(),
            ]),
        }
    }

    /// Validate the arguments without touching the device, so the CLI can reject a bad request
    /// before it opens a session.
    pub(crate) fn validate(&self) -> Result<(), ToolError> {
        self.argv().map(|_| ())
    }

    /// Human name of the face, used in error text.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::SetMode(_) => "setmode",
            Self::Wakeup => "wakeup",
            Self::Suspend => "suspend",
            Self::TimeoutOverride(_) => "timeout override",
            Self::TimeoutRestore => "timeout restore",
        }
    }

    /// The acknowledgement the tool prints once the developer-mode gate let the call through.
    ///
    /// Every handler prints one of these after its gate (the gate itself prints nothing), so a
    /// zero-exit answer without it is a refusal, not a change.
    pub(crate) fn ack(&self) -> &'static str {
        match self {
            Self::SetMode(_) => "Set Mode:",
            Self::Wakeup => "WakeupDevice is called",
            Self::Suspend => "SuspendDevice is called",
            Self::TimeoutOverride(_) => "Override screen off time to",
            Self::TimeoutRestore => "Restore screen off time",
        }
    }

    /// Send the action and translate the tool's printed verdict.
    pub(crate) fn execute(
        &self,
        conn: &mut HdcConn,
        idle: Duration,
    ) -> Result<ToolOutput, ToolError> {
        let argv = self.argv()?;
        let output = run(conn, "power-shell", &argv, idle)?;
        verdict(self, &output.raw)?;
        Ok(output)
    }

    /// The `device.power` `parsed` object for this action and its device answer.
    pub(crate) fn payload(&self, output: &ToolOutput) -> serde_json::Value {
        match self {
            Self::SetMode(value) => {
                let report = parse_setmode(&output.raw);
                let mode = PowerMode::from_number(*value);
                serde_json::json!({
                    "action": "setmode",
                    "mode": value,
                    "mode_label": mode.map(PowerMode::label),
                    "applied": report.applied,
                    "current_mode": report.current,
                })
            }
            Self::Wakeup => serde_json::json!({ "action": "wakeup" }),
            Self::Suspend => serde_json::json!({ "action": "suspend" }),
            Self::TimeoutOverride(_) => {
                let report = parse_timeout(&output.raw);
                serde_json::json!({
                    "action": "timeout",
                    "form": "override",
                    "timeout_ms": report.override_ms,
                    "applied": report.override_ms.is_some(),
                })
            }
            Self::TimeoutRestore => {
                let report = parse_timeout(&output.raw);
                serde_json::json!({
                    "action": "timeout",
                    "form": "restore",
                    "restored": report.restored,
                })
            }
        }
    }
}

/// Parse the `--timeout` value: whole milliseconds, 1..=2147483647.
pub(crate) fn parse_timeout_ms(spec: &str) -> Result<u32, ToolError> {
    let text = spec.trim();
    if text.is_empty() {
        return Err(ToolError::Usage(
            "power-shell timeout -o needs a screen-off time in milliseconds".to_string(),
        ));
    }
    let ms: u32 = text.parse().map_err(|_| {
        ToolError::Usage(format!(
            "power-shell timeout -o takes a whole number of milliseconds; got {spec:?}"
        ))
    })?;
    if ms == 0 {
        return Err(ToolError::Usage(
            "power-shell timeout -o needs at least 1 ms".to_string(),
        ));
    }
    if ms > MAX_TIMEOUT_MS {
        return Err(ToolError::Usage(format!(
            "power-shell timeout -o takes at most {MAX_TIMEOUT_MS} ms (the tool parses an int32)"
        )));
    }
    Ok(ms)
}

/// Read the tool's own verdict out of its output.
///
/// The permission text comes from the developer-mode gate (`IsDeveloperMode`), which returns
/// `ERR_PERMISSION_DENIED` before any mode/timeout call; the framework prints the reason and
/// `main()` still exits 0, so that text is the only permission signal there is.
fn verdict(action: &PowerAction, raw: &str) -> Result<(), ToolError> {
    let text = raw.trim();
    let excerpt: String = text.chars().take(400).collect();
    let lowered = text.to_ascii_lowercase();
    let label = action.label();
    if lowered.contains("permission denied") || lowered.contains("errcode: 201") {
        return Err(ToolError::Permission(format!(
            "power-shell {label} was refused (the device requires developer mode): {excerpt}"
        )));
    }
    if lowered.contains("is not a valid power-shell command") {
        return Err(ToolError::Remote(format!(
            "the device's power-shell does not know {label}: {excerpt}"
        )));
    }
    if lowered.contains("please input your mode value") {
        return Err(ToolError::Usage(format!(
            "power-shell setmode needs a mode value: {excerpt}"
        )));
    }
    if lowered.contains("please input your screen off time") {
        return Err(ToolError::Usage(format!(
            "power-shell timeout -o needs a screen-off time: {excerpt}"
        )));
    }
    if lowered.contains(" failed") {
        return Err(ToolError::Remote(format!(
            "power-shell {label} failed: {excerpt}"
        )));
    }
    if !raw.contains(action.ack()) {
        // Empty (or unrelated) text with a zero exit is exactly what the developer-mode gate
        // produces: it returns before the handler prints, and the framework drops the code.
        return Err(ToolError::Permission(format!(
            "power-shell {label} printed no confirmation, so the change was not applied \
             (the device gate requires developer mode): {excerpt}"
        )));
    }
    Ok(())
}

/// What `power-shell setmode` printed back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SetModeReport {
    /// The tool's documented success line (`Set Mode Success!`).
    pub applied: bool,
    /// The mode the tool echoed (`Set Mode: <n>`) or reported as current after a failure.
    pub current: Option<u32>,
}

/// Parse the `setmode` answer. The success line is the tool's own confirmation; the `Set Mode:`
/// echo is the value the device actually parsed, not the value hvolt sent.
pub(crate) fn parse_setmode(text: &str) -> SetModeReport {
    let mut report = SetModeReport::default();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Set Mode:") {
            if let Ok(value) = rest.trim().parse::<u32>() {
                report.current = Some(value);
            }
        }
        if line.starts_with("Set Mode Success") {
            report.applied = true;
        }
        if let Some(rest) = line.strip_prefix("Set Mode Failed, current mode is:") {
            if let Ok(value) = rest.trim().parse::<u32>() {
                report.current = Some(value);
            }
        }
    }
    report
}

/// What `power-shell timeout` printed back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TimeoutReport {
    /// `Override screen off time to <n>` — the value the tool reports it applied.
    pub override_ms: Option<u32>,
    /// `Restore screen off time`.
    pub restored: bool,
}

/// Parse the `timeout` answer of either form.
pub(crate) fn parse_timeout(text: &str) -> TimeoutReport {
    let mut report = TimeoutReport::default();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Override screen off time to") {
            if let Some(token) = rest.split_whitespace().next() {
                if let Ok(value) = token.parse::<u32>() {
                    report.override_ms = Some(value);
                }
            }
        }
        if line.starts_with("Restore screen off time") {
            report.restored = true;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
    use crate::device::hdc_proto::{
        CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE,
    };

    const IDLE: Duration = Duration::from_secs(5);

    fn shell_call(io: &mut FrameIo) -> (u32, String) {
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, CMD_UNITY_EXECUTE);
        assert_eq!(payload.last(), Some(&0));
        let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
        (protect.channel_id, command)
    }

    fn shell_reply(io: &mut FrameIo, channel: u32, command: &str, output: &[u8], code: u8) {
        io.send(channel, CMD_KERNEL_ECHO_RAW, output);
        io.send(
            channel,
            CMD_KERNEL_ECHO_RAW,
            &exit_record(&nonce_of(command), code),
        );
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    }

    /// Assert every token appears quoted in the wrapped command, in order.
    fn assert_quoted(command: &str, tokens: &[&str]) {
        let mut at = 0;
        for token in tokens {
            let quoted = format!("'{token}'");
            let found = command[at..]
                .find(&quoted)
                .unwrap_or_else(|| panic!("{token:?} missing after byte {at} in {command}"));
            at += found + quoted.len();
        }
    }

    #[test]
    fn argv_is_the_documented_grammar_for_every_write_face() {
        for (value, label) in [
            (600, "normal"),
            (601, "power save"),
            (602, "performance"),
            (603, "extreme power save"),
        ] {
            let argv = PowerAction::SetMode(value).argv().expect("documented mode");
            assert_eq!(
                argv,
                vec!["power-shell", "setmode", &value.to_string()]
                    .into_iter()
                    .map(str::to_string)
                    .collect::<Vec<String>>()
            );
            assert_eq!(PowerMode::from_number(value).expect("mode").label(), label);
        }
        assert_eq!(
            PowerAction::Wakeup.argv().expect("wakeup"),
            vec!["power-shell", "wakeup"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<String>>()
        );
        assert_eq!(
            PowerAction::Suspend.argv().expect("suspend"),
            vec!["power-shell", "suspend"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<String>>()
        );
        assert_eq!(
            PowerAction::TimeoutOverride("60000".to_string())
                .argv()
                .expect("override"),
            vec!["power-shell", "timeout", "-o", "60000"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<String>>()
        );
        assert_eq!(
            PowerAction::TimeoutRestore.argv().expect("restore"),
            vec!["power-shell", "timeout", "-r"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<String>>()
        );
    }

    #[test]
    fn malformed_arguments_are_refused_before_the_device() {
        for value in [0u16, 1, 599, 604, 7000, u16::MAX] {
            let error = PowerAction::SetMode(value)
                .argv()
                .expect_err("undocumented mode");
            assert!(matches!(error, ToolError::Usage(_)), "{value}: {error}");
            assert!(
                error.to_string().contains("600 (normal)"),
                "{value}: {error}"
            );
        }
        for spec in [
            "",
            "   ",
            "abc",
            "0",
            "-5",
            "1.5",
            "60000ms",
            "2147483648",
            "4294967296",
        ] {
            let error = PowerAction::TimeoutOverride(spec.to_string())
                .argv()
                .expect_err("bad timeout");
            assert!(matches!(error, ToolError::Usage(_)), "{spec:?}: {error}");
        }
        assert_eq!(parse_timeout_ms("60000").expect("60 s"), 60000);
        assert_eq!(
            parse_timeout_ms(" 2147483647 ").expect("int32 max"),
            MAX_TIMEOUT_MS
        );
        assert_eq!(MAX_TIMEOUT_MS, 2_147_483_647);
    }

    #[test]
    fn every_write_face_sends_the_documented_argv_and_reads_its_verdict() {
        let cases: Vec<(PowerAction, Vec<&str>, &str)> = vec![
            (
                PowerAction::SetMode(601),
                vec!["power-shell", "setmode", "601"],
                "Set Mode: 601\nSet Mode Success!\n",
            ),
            (
                PowerAction::Wakeup,
                vec!["power-shell", "wakeup"],
                "WakeupDevice is called\n",
            ),
            (
                PowerAction::Suspend,
                vec!["power-shell", "suspend"],
                "SuspendDevice is called\n",
            ),
            (
                PowerAction::TimeoutOverride("60000".to_string()),
                vec!["power-shell", "timeout", "-o", "60000"],
                "Override screen off time to 60000\n",
            ),
            (
                PowerAction::TimeoutRestore,
                vec!["power-shell", "timeout", "-r"],
                "Restore screen off time\n",
            ),
        ];
        for (action, tokens, reply) in cases {
            let expected = tokens.clone();
            let reply = reply.to_string();
            let daemon = FakeDaemon::start(move |io| {
                let (channel, command) = shell_call(io);
                assert_quoted(&command, &expected);
                shell_reply(io, channel, &command, reply.as_bytes(), 0);
            });
            let mut conn = daemon.connect();
            let output = action.execute(&mut conn, IDLE).expect("write face");
            assert_eq!(output.tool, "power-shell");
            assert_eq!(
                output.argv,
                tokens
                    .iter()
                    .map(|token| token.to_string())
                    .collect::<Vec<String>>()
            );
            assert_eq!(output.remote_exit, Some(0));
            let payload = action.payload(&output);
            match action {
                PowerAction::SetMode(value) => {
                    assert_eq!(payload["action"], "setmode");
                    assert_eq!(payload["mode"], value);
                    assert_eq!(payload["mode_label"], "power save");
                    assert_eq!(payload["applied"], true);
                    assert_eq!(payload["current_mode"], 601);
                }
                PowerAction::Wakeup => assert_eq!(payload["action"], "wakeup"),
                PowerAction::Suspend => assert_eq!(payload["action"], "suspend"),
                PowerAction::TimeoutOverride(_) => {
                    assert_eq!(payload["action"], "timeout");
                    assert_eq!(payload["form"], "override");
                    assert_eq!(payload["timeout_ms"], 60000);
                    assert_eq!(payload["applied"], true);
                }
                PowerAction::TimeoutRestore => {
                    assert_eq!(payload["action"], "timeout");
                    assert_eq!(payload["form"], "restore");
                    assert_eq!(payload["restored"], true);
                }
            }
        }
    }

    #[test]
    fn permission_refusals_map_to_device_permission_even_with_exit_zero() {
        for reply in [
            "Permission denied.\n",
            "execute command failed, errCode: 201\n",
            "PERMISSION DENIED\n",
        ] {
            let reply = reply.to_string();
            let daemon = FakeDaemon::start(move |io| {
                let (channel, command) = shell_call(io);
                assert_quoted(&command, &["power-shell", "wakeup"]);
                shell_reply(io, channel, &command, reply.as_bytes(), 0);
            });
            let mut conn = daemon.connect();
            let error = PowerAction::Wakeup
                .execute(&mut conn, IDLE)
                .expect_err("refused");
            assert!(matches!(error, ToolError::Permission(_)), "{error}");
            assert!(error.to_string().contains("developer mode"), "{error}");
        }
        // A shell-level refusal keeps a non-zero exit; the shared classifier maps it too.
        let daemon = FakeDaemon::start(|io| {
            let (channel, command) = shell_call(io);
            shell_reply(
                io,
                channel,
                &command,
                b"/bin/sh: power-shell: Permission denied\n",
                126,
            );
        });
        let mut conn = daemon.connect();
        let error = PowerAction::Suspend
            .execute(&mut conn, IDLE)
            .expect_err("refused");
        assert!(matches!(error, ToolError::Permission(_)), "{error}");
    }

    #[test]
    fn the_tools_own_failures_map_to_device_remote_and_keep_the_text() {
        let daemon = FakeDaemon::start(|io| {
            let (channel, command) = shell_call(io);
            shell_reply(
                io,
                channel,
                &command,
                b"Set Mode: 601\nSet Mode Failed, current mode is: 600\n",
                0,
            );
        });
        let mut conn = daemon.connect();
        let error = PowerAction::SetMode(601)
            .execute(&mut conn, IDLE)
            .expect_err("mode not applied");
        assert!(matches!(error, ToolError::Remote(_)), "{error}");
        assert!(
            error.to_string().contains("current mode is: 600"),
            "{error}"
        );
        let report = parse_setmode("Set Mode: 601\nSet Mode Failed, current mode is: 600\n");
        assert_eq!(report.current, Some(600));
        assert!(!report.applied);

        let daemon = FakeDaemon::start(|io| {
            let (channel, command) = shell_call(io);
            shell_reply(
                io,
                channel,
                &command,
                b"Override screen off time to 60000 failed\n",
                0,
            );
        });
        let mut conn = daemon.connect();
        let error = PowerAction::TimeoutOverride("60000".to_string())
            .execute(&mut conn, IDLE)
            .expect_err("override failed");
        assert!(matches!(error, ToolError::Remote(_)), "{error}");
        assert!(error.to_string().contains("failed"), "{error}");

        let daemon = FakeDaemon::start(|io| {
            let (channel, command) = shell_call(io);
            shell_reply(
                io,
                channel,
                &command,
                b"Restore screen off time failed\n",
                0,
            );
        });
        let mut conn = daemon.connect();
        let error = PowerAction::TimeoutRestore
            .execute(&mut conn, IDLE)
            .expect_err("nothing to restore");
        assert!(matches!(error, ToolError::Remote(_)), "{error}");
    }

    #[test]
    fn the_answer_parsers_read_the_documented_lines() {
        let report = parse_setmode("Set Mode: 602\nSet Mode Success!\n");
        assert!(report.applied);
        assert_eq!(report.current, Some(602));
        assert_eq!(parse_setmode("Set Mode Success!\n").current, None);

        let report = parse_timeout("Override screen off time to 15000\n");
        assert_eq!(report.override_ms, Some(15000));
        assert!(!report.restored);
        let report = parse_timeout("Restore screen off time\n");
        assert!(report.restored);
        assert_eq!(report.override_ms, None);
    }

    #[test]
    fn a_zero_exit_answer_without_the_ack_is_a_permission_refusal() {
        // The gate returns before the handler prints and the framework drops the code, so the
        // device answers nothing at all; that must never read as an applied change.
        for action in [
            PowerAction::SetMode(600),
            PowerAction::Wakeup,
            PowerAction::Suspend,
            PowerAction::TimeoutOverride("60000".to_string()),
            PowerAction::TimeoutRestore,
        ] {
            let daemon = FakeDaemon::start(|io| {
                let (channel, command) = shell_call(io);
                shell_reply(io, channel, &command, b"", 0);
            });
            let mut conn = daemon.connect();
            let error = action.execute(&mut conn, IDLE).expect_err("not confirmed");
            assert!(
                matches!(error, ToolError::Permission(_)),
                "{action:?}: {error}"
            );
            assert!(error.to_string().contains("no confirmation"), "{error}");
        }
        // A build whose power-shell does not know the subcommand answers with the framework's
        // invalid-command line and then runs help; that is a version mismatch, not a refusal.
        let daemon = FakeDaemon::start(|io| {
            let (channel, command) = shell_call(io);
            shell_reply(
                io,
                channel,
                &command,
                b"power-shell: 'setmode' is not a valid power-shell command. See 'power-shell help'.\n",
                0,
            );
        });
        let mut conn = daemon.connect();
        let error = PowerAction::SetMode(600)
            .execute(&mut conn, IDLE)
            .expect_err("unknown command");
        assert!(matches!(error, ToolError::Remote(_)), "{error}");
    }
}
