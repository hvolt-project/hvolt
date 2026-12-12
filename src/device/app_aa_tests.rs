//! `device app attach/detach/appdebug/send-memory-level` tests: the documented `aa` argv, the
//! success lines, the parsed `appdebug -g` answer, and the Blocked verdict for a bundle-level
//! `aa stop` (the official command table has no such command).

use std::time::Duration;

use super::app_lifecycle::{self, LifecycleAction, LifecycleError, AA_DOCUMENTED_COMMANDS};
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

#[test]
fn attach_passes_the_bundle_as_its_own_argument() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in ["'aa'", "'attach'", "'-b'", "'com.example.demo'"] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        shell_reply(io, channel, &command, b"attach app debug successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::attach(&mut conn, "com.example.demo", IDLE).expect("attach");
    assert_eq!(run.action, LifecycleAction::Attach);
    assert_eq!(run.argv, vec!["aa", "attach", "-b", "com.example.demo"]);
    assert!(run.output.contains("attach app debug successfully"));
}

#[test]
fn a_refused_attach_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"error: not developer mode.", 0);
    });
    let mut conn = daemon.connect();
    match app_lifecycle::attach(&mut conn, "com.example.demo", IDLE) {
        Err(LifecycleError::Remote(text)) => assert!(text.contains("not developer mode"), "{text}"),
        other => panic!("expected the device text, got {other:?}"),
    }
}

#[test]
fn detach_passes_the_bundle_as_its_own_argument() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in ["'aa'", "'detach'", "'-b'", "'com.example.demo'"] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        shell_reply(io, channel, &command, b"detach app debug successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::detach(&mut conn, "com.example.demo", IDLE).expect("detach");
    assert_eq!(run.action, LifecycleAction::Detach);
    assert!(run.output.contains("detach app debug successfully"));
}

#[test]
fn appdebug_sets_the_waiting_state_with_the_persist_switch() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in ["'aa'", "'appdebug'", "'-b'", "'com.example.demo'", "'-p'"] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        shell_reply(io, channel, &command, b"app debug successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::appdebug(
        &mut conn,
        Some("com.example.demo"),
        true,
        false,
        false,
        IDLE,
    )
    .expect("appdebug set");
    assert_eq!(run.action, LifecycleAction::AppDebug);
    assert_eq!(run.bundle, "com.example.demo");
    assert_eq!(
        run.argv,
        vec!["aa", "appdebug", "-b", "com.example.demo", "-p"]
    );
}

#[test]
fn appdebug_cancel_and_get_are_different_queries() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'appdebug'"), "{command}");
        assert!(!command.contains("'-b'"), "{command}");
        shell_reply(io, channel, &command, b"app debug successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::appdebug(&mut conn, None, false, true, false, IDLE)
        .expect("appdebug cancel");
    assert_eq!(run.argv, vec!["aa", "appdebug", "-c"]);
}

#[test]
fn appdebug_get_parses_the_bundle_and_persist_flag() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'-g'"), "{command}");
        // Measured on the PLR-AL00 / API 26 device: spaces before the colons.
        shell_reply(
            io,
            channel,
            &command,
            b"app debug successfully.\nbundle name : com.example.publishsystem, persist : false\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let run =
        app_lifecycle::appdebug(&mut conn, None, false, false, true, IDLE).expect("appdebug get");
    let state = run.debug_state.expect("parsed state");
    assert_eq!(state.bundle.as_deref(), Some("com.example.publishsystem"));
    assert_eq!(state.persist, Some(false));
}

#[test]
fn appdebug_modes_are_validated_before_the_device() {
    // The daemon closes at once: a usage error must not reach it at all.
    let daemon = FakeDaemon::start(|io| io.close());
    let mut conn = daemon.connect();
    for (bundle, persist, cancel, get) in [
        (None, false, false, false),
        (Some("com.example.demo"), false, true, false),
        (Some("com.example.demo"), false, false, true),
        (None, false, true, true),
        (None, true, false, false),
    ] {
        match app_lifecycle::appdebug(&mut conn, bundle, persist, cancel, get, IDLE) {
            Err(LifecycleError::Usage(_)) => {}
            other => panic!("{bundle:?}/{persist}/{cancel}/{get} should be refused, got {other:?}"),
        }
    }
}

#[test]
fn send_memory_level_passes_pid_and_level_and_reports_success() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in ["'send-memory-level'", "'-p'", "'6066'", "'-l'", "'0'"] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        shell_reply(io, channel, &command, b"send memory level successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::send_memory_level(&mut conn, 6066, 0, IDLE).expect("send");
    assert_eq!(run.action, LifecycleAction::SendMemoryLevel);
    assert_eq!(run.pid, Some(6066));
    assert_eq!(run.level, Some(0));
    assert_eq!(
        run.argv,
        vec!["aa", "send-memory-level", "-p", "6066", "-l", "0"]
    );
}

#[test]
fn an_unknown_memory_level_is_refused_before_the_device() {
    let daemon = FakeDaemon::start(|io| io.close());
    let mut conn = daemon.connect();
    match app_lifecycle::send_memory_level(&mut conn, 6066, 3, IDLE) {
        Err(LifecycleError::Usage(text)) => assert!(text.contains("memory level"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
}

/// The Blocked verdict for `aa stop` is pinned to the tool's documented command table: `stop`
/// is absent, `force-stop` is the app-level stop and `stop-service` is service-scoped.
#[test]
fn aa_documents_no_bundle_level_stop() {
    assert!(!AA_DOCUMENTED_COMMANDS.contains(&"stop"));
    assert!(AA_DOCUMENTED_COMMANDS.contains(&"force-stop"));
    assert!(AA_DOCUMENTED_COMMANDS.contains(&"stop-service"));
    assert!(app_lifecycle::bundle_stop_blocked_reason().contains("force-stop"));
}
