//! `jdwp` tests: the wire frames hdc uses, and the list/track parsers.

use std::time::Duration;

use super::fake_daemon::FakeDaemon;
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO};
use super::jdwp::{self, JdwpEnd, JdwpError, TrackMode};

const IDLE: Duration = Duration::from_secs(5);

fn echo(level: u8, text: &str) -> Vec<u8> {
    let mut payload = vec![level];
    payload.extend_from_slice(text.as_bytes());
    payload
}

#[test]
fn jpid_sends_cmd_1008_and_parses_the_pid_list() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, jdwp::CMD_JDWP_LIST);
        assert!(payload.is_empty(), "jpid carries no payload: {payload:?}");
        let channel = protect.channel_id;
        io.send(channel, CMD_KERNEL_ECHO, &echo(2, "1234\n1080\n"));
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let list = jdwp::list(&mut conn, IDLE).expect("jpid");
    assert_eq!(list.pids, vec![1234, 1080]);
    assert_eq!(list.entries.len(), 2);
    assert_eq!(list.raw, "1234\n1080\n");
}

#[test]
fn jpid_empty_sentinel_is_an_empty_list_not_an_error() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _payload) = io.recv();
        let channel = protect.channel_id;
        io.send(channel, CMD_KERNEL_ECHO, &echo(2, "[Empty]"));
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let list = jdwp::list(&mut conn, IDLE).expect("jpid");
    assert!(list.pids.is_empty());
}

#[test]
fn a_refused_jdwp_command_surfaces_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, _payload) = io.recv();
        let channel = protect.channel_id;
        io.send(
            channel,
            CMD_KERNEL_ECHO,
            &echo(0, "hdc control shell is disabled"),
        );
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    match jdwp::list(&mut conn, IDLE) {
        Err(JdwpError::Remote(text)) => assert!(text.contains("hdc control shell"), "{text}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn track_jpid_sends_the_mode_payload_and_parses_the_length_prefixed_rows() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        assert_eq!(protect.command_flag, jdwp::CMD_JDWP_TRACK);
        assert_eq!(payload, b"a", "track -a is the payload `a` (translate.cpp)");
        let channel = protect.channel_id;
        // jdwp.cpp: JdwpProcessListMsg prefixes the list with `%04zx\n`.
        io.send(
            channel,
            CMD_KERNEL_ECHO,
            &echo(2, "001f\n1234 com.example.hello debug\n"),
        );
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let mut conn = daemon.connect();
    let report = jdwp::track(&mut conn, TrackMode::AllWithTag, 1, IDLE).expect("track");
    assert_eq!(report.mode, "all-with-tag");
    assert_eq!(report.snapshots.len(), 1);
    let entry = &report.snapshots[0].entries[0];
    assert_eq!(entry.pid, 1234);
    assert_eq!(entry.process, "com.example.hello");
    assert_eq!(entry.tag.as_deref(), Some("debug"));
}

#[test]
fn track_jpid_without_a_tag_has_no_tag_column() {
    let daemon = FakeDaemon::start(|io| {
        let (protect, payload) = io.recv();
        assert_eq!(payload, b"p", "track -p is the payload `p`");
        let channel = protect.channel_id;
        io.send(
            channel,
            CMD_KERNEL_ECHO,
            &echo(2, "000f\n1234 com.example\n"),
        );
    });
    let mut conn = daemon.connect();
    let report = jdwp::track(&mut conn, TrackMode::All, 1, IDLE).expect("track");
    assert_eq!(report.snapshots[0].entries[0].tag, None);
    assert_eq!(report.end, JdwpEnd::ClientClosed);
}

#[test]
fn the_parsers_refuse_rows_that_are_not_pids() {
    assert!(matches!(
        jdwp::parse_list("not-a-pid\n"),
        Err(JdwpError::Protocol(_))
    ));
    assert!(matches!(
        jdwp::parse_tracked("0005\nnope\n"),
        Err(JdwpError::Protocol(_))
    ));
    assert_eq!(jdwp::parse_list("[Empty]").expect("empty").0.len(), 0);
    assert!(jdwp::parse_list("").expect("blank").0.is_empty());
}
