//! `devicedebug` tests: the documented kill argv, the pre-session validation, and the exit-status
//! mapping (32 → `DEVICE.NOT_FOUND`, 33/19 → `DEVICE.PERMISSION`, 18/22 → `CLI.USAGE`).

use std::time::Duration;

use super::devicedebug::{
    self, KillRequest, DEFAULT_SIGNAL, EXIT_APP_NOT_DEBUGGABLE, EXIT_APP_NOT_EXIST,
    EXIT_NOT_IN_DEVELOPER_MODE, PID_MAX,
};
use super::doc_tools::{self, ToolError};
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};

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

/// Run one kill against a daemon that answers `output` with exit status `code`.
fn run_kill(pid: u32, signal: u8, output: &'static [u8], code: u8) -> Result<(), ToolError> {
    let daemon = FakeDaemon::start(move |io| {
        let (channel, command) = shell_call(io);
        let tokens = [
            "devicedebug".to_string(),
            "kill".to_string(),
            format!("-{signal}"),
            pid.to_string(),
        ];
        let borrowed: Vec<&str> = tokens.iter().map(String::as_str).collect();
        assert_quoted(&command, &borrowed);
        shell_reply(io, channel, &command, output, code);
    });
    let mut conn = daemon.connect();
    let request = KillRequest { pid, signal };
    devicedebug::kill(&mut conn, &request, IDLE).map(|_| ())
}

#[test]
fn the_read_only_help_face_is_kept() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["devicedebug", "help"]);
        shell_reply(io, channel, &command, b"usage: devicedebug help\r\n", 0);
    });
    let mut conn = daemon.connect();
    let output = doc_tools::devicedebug_help(&mut conn, IDLE).expect("devicedebug help");
    assert_eq!(output.argv, vec!["devicedebug", "help"]);
    assert_eq!(output.raw, "usage: devicedebug help\r\n");
}

#[test]
fn kill_argv_is_the_documented_grammar() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["devicedebug", "kill", "-9", "17538"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let request = KillRequest::check(Some(17538), None).expect("default signal");
    assert_eq!(request.signal, DEFAULT_SIGNAL);
    let output = devicedebug::kill(&mut conn, &request, IDLE).expect("kill answered 0");
    assert_eq!(output.tool, "devicedebug");
    assert_eq!(output.argv, vec!["devicedebug", "kill", "-9", "17538"]);
    assert_eq!(output.remote_exit, Some(0));
    assert_eq!(output.raw, "");
}

#[test]
fn kill_signal_bounds_and_default() {
    let lowest = KillRequest::check(Some(1), Some(1)).expect("signal 1");
    assert_eq!(lowest.argv(), vec!["devicedebug", "kill", "-1", "1"]);
    let highest = KillRequest::check(Some(2), Some(64)).expect("signal 64");
    assert_eq!(highest.argv(), vec!["devicedebug", "kill", "-64", "2"]);
    let defaulted = KillRequest::check(Some(3), None).expect("default signal");
    assert_eq!(defaulted.signal, 9);
    assert_eq!(defaulted.argv(), vec!["devicedebug", "kill", "-9", "3"]);
}

#[test]
fn kill_rejects_bad_numbers_before_the_device() {
    for (pid, signal) in [
        (None, None),
        (None, Some(9)),
        (Some(0), None),
        (Some(PID_MAX + 1), None),
        (Some(1), Some(0)),
        (Some(1), Some(65)),
        (Some(1), Some(255)),
    ] {
        let error = KillRequest::check(pid, signal).expect_err("bad request");
        assert!(matches!(error, ToolError::Usage(_)), "{pid:?} {signal:?}");
    }
}

#[test]
fn kill_maps_no_such_app_process_to_not_found() {
    let error = run_kill(5403, 9, b"", EXIT_APP_NOT_EXIST).expect_err("32 is a failure");
    let text = error.to_string();
    assert!(matches!(error, ToolError::NotFound(_)), "{text}");
    assert!(
        text.contains("5403") && text.contains("No such app process"),
        "{text}"
    );
}

#[test]
fn kill_maps_not_debuggable_to_permission() {
    let error = run_kill(17538, 9, b"", EXIT_APP_NOT_DEBUGGABLE).expect_err("33 is a failure");
    let text = error.to_string();
    assert!(matches!(error, ToolError::Permission(_)), "{text}");
    assert!(
        text.contains("17538") && text.contains("not debuggable"),
        "{text}"
    );
}

#[test]
fn kill_maps_developer_mode_off_to_permission() {
    let error = run_kill(17538, 9, b"", EXIT_NOT_IN_DEVELOPER_MODE).expect_err("19 is a failure");
    assert!(matches!(error, ToolError::Permission(_)), "{error}");
}

#[test]
fn kill_maps_a_rejected_argv_to_usage() {
    for code in [0x11u8, 0x12, 0x16] {
        let error = run_kill(17538, 9, b"", code).expect_err("rejected argv");
        assert!(matches!(error, ToolError::Usage(_)), "code {code}: {error}");
    }
}

#[test]
fn kill_maps_a_missing_tool_and_an_unknown_status() {
    let missing = run_kill(1, 9, b"", 127).expect_err("127 is a failure");
    assert!(matches!(missing, ToolError::NotFound(_)), "{missing}");
    let refused = run_kill(1, 9, b"", 126).expect_err("126 is a failure");
    assert!(matches!(refused, ToolError::Permission(_)), "{refused}");
    let unknown = run_kill(1, 9, b"", 7).expect_err("7 is a failure");
    assert!(matches!(unknown, ToolError::Remote(_)), "{unknown}");
}

#[test]
fn kill_keeps_the_device_text_when_the_build_prints_it() {
    let error = run_kill(
        42,
        9,
        b"devicedebug: kill: 42: No such app process\r\n",
        EXIT_APP_NOT_EXIST,
    )
    .expect_err("32 is a failure");
    let text = error.to_string();
    assert!(
        text.contains("devicedebug: kill: 42: No such app process"),
        "{text}"
    );
}

#[test]
fn kill_reports_a_broken_transport() {
    let daemon = FakeDaemon::start(|io| {
        let _ = shell_call(io);
        io.close();
    });
    let mut conn = daemon.connect();
    let request = KillRequest { pid: 42, signal: 9 };
    let error = devicedebug::kill(&mut conn, &request, IDLE).expect_err("closed channel");
    assert!(matches!(error, ToolError::Transport(_)), "{error}");
}
