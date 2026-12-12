//! DEV-22 publish face: the documented `cem publish` argv, the event-name whitelist, the answer
//! mapping, and the CLI's pre-session argument gate.

use std::time::Duration;

use super::doc_tools::{self, PublishAck, ToolError};
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use crate::cli::device::{event_face, EventFace};

const IDLE: Duration = Duration::from_secs(5);
const PROBE: &str = "com.example.hvolt.probe.1765432100";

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
fn cem_publish_locks_the_documented_argv_and_reads_the_success_line() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(
            &command,
            &["cem", "publish", "-e", PROBE, "-d", "hvolt probe"],
        );
        shell_reply(
            io,
            channel,
            &command,
            b"publish the common event successfully.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let report =
        doc_tools::cem_publish(&mut conn, PROBE, Some("hvolt probe"), IDLE).expect("cem publish");
    assert_eq!(report.output.tool, "cem");
    assert_eq!(
        report.output.argv,
        vec!["cem", "publish", "-e", PROBE, "-d", "hvolt probe"]
    );
    assert_eq!(report.ack, PublishAck::Acknowledged);
    assert_eq!(
        report.output.raw,
        "publish the common event successfully.\n"
    );
}

#[test]
fn cem_publish_without_data_omits_the_data_flag() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["cem", "publish", "-e", PROBE]);
        assert!(!command.contains("'-d'"), "no -d without --data: {command}");
        shell_reply(
            io,
            channel,
            &command,
            b"publish the common event successfully.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let report = doc_tools::cem_publish(&mut conn, PROBE, None, IDLE).expect("cem publish");
    assert_eq!(report.output.argv, vec!["cem", "publish", "-e", PROBE]);
    assert_eq!(report.ack, PublishAck::Acknowledged);
}

#[test]
fn cem_publish_refuses_system_events_and_non_whitelisted_roots_before_the_device() {
    let daemon = FakeDaemon::start(|_| {});
    let mut conn = daemon.connect();
    for name in [
        "usual.event.SCREEN_ON",
        "Usual.event.SCREEN_ON",
        "ohos.example.EVENT",
        "ace.example.EVENT",
        "my.event.thing",
    ] {
        let error = doc_tools::cem_publish(&mut conn, name, None, IDLE)
            .expect_err("non-whitelisted name should be refused");
        assert!(
            matches!(error, ToolError::Permission(_)),
            "{name}: {error:?}"
        );
        assert!(
            error.to_string().contains(name) || error.to_string().contains("whitelist"),
            "{name}: {error}"
        );
    }
}

#[test]
fn cem_publish_refuses_malformed_names_and_data_before_the_device() {
    let daemon = FakeDaemon::start(|_| {});
    let mut conn = daemon.connect();
    for name in [
        "",
        " com.example.app.EVENT",
        "com.example",
        "com..EVENT",
        "com.example.EVENT NAME",
        "com.example.EV\u{0}ENT",
        "my.event.thing",
    ] {
        let error = doc_tools::cem_publish(&mut conn, name, None, IDLE)
            .expect_err("malformed name should be refused");
        assert!(
            matches!(error, ToolError::Usage(_) | ToolError::Permission(_)),
            "{name:?}: {error:?}"
        );
    }
    let long_name = format!("com.example.{}", "a".repeat(doc_tools::EVENT_NAME_MAX));
    assert!(matches!(
        doc_tools::cem_publish(&mut conn, &long_name, None, IDLE),
        Err(ToolError::Usage(_))
    ));
    let long_data = "x".repeat(doc_tools::EVENT_DATA_MAX + 1);
    assert!(matches!(
        doc_tools::cem_publish(&mut conn, PROBE, Some(&long_data), IDLE),
        Err(ToolError::Usage(_))
    ));
    assert!(matches!(
        doc_tools::cem_publish(&mut conn, PROBE, Some("a\u{0}b"), IDLE),
        Err(ToolError::Usage(_))
    ));
}

#[test]
fn cem_publish_maps_a_user_version_refusal_to_permission() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        // The user-build guard prints its line and still reports exit 0 (main always quick_exit(0)).
        shell_reply(
            io,
            channel,
            &command,
            b"error: user version cannot publish common events.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let error = doc_tools::cem_publish(&mut conn, PROBE, None, IDLE)
        .expect_err("user build refusal is an error");
    assert!(matches!(error, ToolError::Permission(_)), "{error:?}");
    assert!(
        error.to_string().contains("user version cannot publish"),
        "{error}"
    );
}

#[test]
fn cem_publish_maps_device_failures_to_remote() {
    for answer in [
        "error: failed to publish the common event.\n",
        "error: unknown option.\n",
        "error: option 'e' requires a value.\n",
    ] {
        let daemon = FakeDaemon::start(move |io| {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, answer.as_bytes(), 0);
        });
        let mut conn = daemon.connect();
        let error =
            doc_tools::cem_publish(&mut conn, PROBE, None, IDLE).expect_err("device failure");
        assert!(matches!(error, ToolError::Remote(_)), "{answer}: {error:?}");
    }
}

#[test]
fn cem_publish_maps_undocumented_output_to_protocol() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"something new\n", 0);
    });
    let mut conn = daemon.connect();
    let error =
        doc_tools::cem_publish(&mut conn, PROBE, None, IDLE).expect_err("undocumented answer");
    assert!(matches!(error, ToolError::Protocol(_)), "{error:?}");
}

#[test]
fn cem_publish_reports_an_unreported_outcome_when_the_tool_prints_nothing() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let report = doc_tools::cem_publish(&mut conn, PROBE, None, IDLE).expect("dispatched");
    assert_eq!(report.ack, PublishAck::Unreported);
    assert_eq!(report.ack.label(), "unreported");
    assert!(report.output.raw.is_empty());
}

#[test]
fn event_face_requires_exactly_one_action() {
    assert!(matches!(
        event_face(false, false, false, None, false, None),
        Err(ToolError::Usage(_))
    ));
    assert!(matches!(
        event_face(true, true, false, None, false, None),
        Err(ToolError::Usage(_))
    ));
    assert!(matches!(
        event_face(false, false, false, None, true, None),
        Err(ToolError::Usage(_))
    ));
}

#[test]
fn event_face_rejects_stray_options() {
    let name = Some(PROBE.to_string());
    assert!(matches!(
        event_face(true, false, true, None, false, None),
        Err(ToolError::Usage(_))
    ));
    assert!(matches!(
        event_face(true, false, false, name.clone(), false, None),
        Err(ToolError::Usage(_))
    ));
    assert!(matches!(
        event_face(false, true, false, None, false, Some("payload".to_string())),
        Err(ToolError::Usage(_))
    ));
    assert!(matches!(
        event_face(false, false, true, name, true, None),
        Err(ToolError::Usage(_))
    ));
}

#[test]
fn event_face_accepts_a_whitelisted_publish_and_refuses_a_system_event() {
    let face = event_face(
        false,
        false,
        false,
        Some(PROBE.to_string()),
        true,
        Some("payload".to_string()),
    )
    .expect("whitelisted publish");
    assert_eq!(
        face,
        EventFace::Publish {
            event: PROBE.to_string(),
            data: Some("payload".to_string()),
        }
    );
    let refused = event_face(
        false,
        false,
        false,
        Some("usual.event.SCREEN_ON".to_string()),
        true,
        None,
    );
    assert!(
        matches!(refused, Err(ToolError::Permission(_))),
        "{refused:?}"
    );
    let malformed = event_face(
        false,
        false,
        false,
        Some("testevent".to_string()),
        true,
        None,
    );
    assert!(
        matches!(malformed, Err(ToolError::Usage(_))),
        "{malformed:?}"
    );
}
