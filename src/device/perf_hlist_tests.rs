//! `device perf hlist` tests: the exact argv, category parsing, and the error split.

use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::perf_hlist::{self, HlistError};

const IDLE: Duration = Duration::from_secs(5);

const LISTING: &str = "\nevent not support hw-ref-cpu-cycles\n\nSupported events for hardware:\n\thw-cpu-cycles\n\thw-instructions\n\thw-cache-misses\nevent not support sw-page-faults-min\n\nSupported events for software:\n\tsw-cpu-clock\n\tsw-task-clock\n\tsw-page-faults\n\nSupported events for tracepoint:\n\tsched:sched_switch\n\tsched:sched_wakeup\n";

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

#[test]
fn collect_runs_hiperf_list_and_groups_the_events() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in ["'hiperf'", "'list'"] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        assert!(
            !command.contains("record") && !command.contains("'--output'"),
            "{command}"
        );
        shell_reply(io, channel, &command, LISTING.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let report = perf_hlist::collect(&mut conn, IDLE).expect("collect");
    assert_eq!(report.source, "hiperf");
    assert_eq!(report.argv, vec!["hiperf", "list"]);
    assert_eq!(report.raw_count, LISTING.lines().count());
    assert_eq!(report.categories.len(), 3);
    assert_eq!(report.categories[0].name, "hardware");
    assert_eq!(
        report.categories[0].events,
        vec!["hw-cpu-cycles", "hw-instructions", "hw-cache-misses"]
    );
    assert_eq!(report.categories[1].name, "software");
    assert_eq!(report.categories[1].events.len(), 3);
    assert_eq!(report.categories[2].name, "tracepoint");
    assert_eq!(report.categories[2].events[0], "sched:sched_switch");
    assert_eq!(
        report.unsupported,
        vec!["hw-ref-cpu-cycles", "sw-page-faults-min"]
    );
    assert!(!report.truncated);
    assert!(report.raw_text.contains("Supported events for hardware:"));
}

#[test]
fn a_nonzero_exit_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"subcommand 'list' failed\n", 7);
    });
    let mut conn = daemon.connect();
    match perf_hlist::collect(&mut conn, IDLE) {
        Err(HlistError::Remote(text)) => assert!(text.contains("exited 7"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_permission_denial_is_its_own_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"sh: hiperf: Permission denied\n", 1);
    });
    let mut conn = daemon.connect();
    match perf_hlist::collect(&mut conn, IDLE) {
        Err(HlistError::Permission(text)) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected a permission error, got {other:?}"),
    }
}

#[test]
fn empty_or_sectionless_output_is_a_protocol_error() {
    for body in [b"".as_slice(), b"nothing useful here\n".as_slice()] {
        let daemon = FakeDaemon::start(move |io| {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, body, 0);
        });
        let mut conn = daemon.connect();
        assert!(
            matches!(
                perf_hlist::collect(&mut conn, IDLE),
                Err(HlistError::Protocol(_))
            ),
            "{:?} should be a protocol error",
            String::from_utf8_lossy(body)
        );
    }
}
