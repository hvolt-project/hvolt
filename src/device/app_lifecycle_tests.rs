//! `device app start/force-stop` tests: exact `aa` argv, the success criterion, the device text on
//! refusal, and names that would otherwise be re-parsed by the device shell.

use std::time::Duration;

use super::app_lifecycle::{self, LifecycleAction, LifecycleError};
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
fn start_passes_aa_start_args_as_separate_argv_elements() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in [
            "'aa'",
            "'start'",
            "'-a'",
            "'EntryAbility'",
            "'-b'",
            "'com.example.demo'",
        ] {
            assert!(command.contains(token), "{token} missing: {command}");
        }
        shell_reply(io, channel, &command, b"start ability successfully.\n", 0);
    });
    let mut conn = daemon.connect();
    let run =
        app_lifecycle::start(&mut conn, "com.example.demo", "EntryAbility", IDLE).expect("start");
    assert_eq!(run.action, LifecycleAction::Start);
    assert_eq!(run.bundle, "com.example.demo");
    assert_eq!(run.ability.as_deref(), Some("EntryAbility"));
    assert_eq!(
        run.argv,
        vec![
            "aa",
            "start",
            "-a",
            "EntryAbility",
            "-b",
            "com.example.demo"
        ]
    );
    assert!(run.output.contains("start ability successfully"));
}

#[test]
fn start_accepts_a_custom_ability() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'SettingsAbility'"), "{command}");
        shell_reply(io, channel, &command, b"start ability successfully.\n", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::start(&mut conn, "com.example.demo", "SettingsAbility", IDLE)
        .expect("start");
    assert_eq!(run.ability.as_deref(), Some("SettingsAbility"));
}

#[test]
fn start_without_the_success_line_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"error: failed to start ability.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match app_lifecycle::start(&mut conn, "com.example.demo", "EntryAbility", IDLE) {
        Err(LifecycleError::Remote(text)) => {
            assert!(text.contains("failed to start ability"), "{text}")
        }
        other => panic!("expected the device text, got {other:?}"),
    }
}

#[test]
fn force_stop_passes_the_bundle_as_its_own_argument() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'aa'"), "{command}");
        assert!(command.contains("'force-stop'"), "{command}");
        assert!(command.contains("'com.example.demo'"), "{command}");
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let run = app_lifecycle::force_stop(&mut conn, "com.example.demo", IDLE).expect("force-stop");
    assert_eq!(run.action, LifecycleAction::ForceStop);
    assert_eq!(run.ability, None);
    assert_eq!(run.argv, vec!["aa", "force-stop", "com.example.demo"]);
}

#[test]
fn a_refused_force_stop_is_a_remote_error_with_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"error: bundle not found.\n", 1);
    });
    let mut conn = daemon.connect();
    match app_lifecycle::force_stop(&mut conn, "com.example.missing", IDLE) {
        Err(LifecycleError::Remote(text)) => assert!(text.contains("bundle not found"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn names_with_spaces_or_flags_are_refused_before_the_device() {
    let daemon = FakeDaemon::start(|io| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (channel, command) = shell_call(io);
            shell_reply(io, channel, &command, b"", 0);
        }));
    });
    let mut conn = daemon.connect();
    for (bundle, ability) in [
        ("bad bundle", "EntryAbility"),
        ("--force", "EntryAbility"),
        ("com.example.demo", "-a"),
        ("com.example.demo", "Entry Ability"),
    ] {
        match app_lifecycle::start(&mut conn, bundle, ability, IDLE) {
            Err(LifecycleError::Usage(_)) => {}
            other => panic!("{bundle:?}/{ability:?} should be refused, got {other:?}"),
        }
    }
}

#[test]
fn a_permission_denial_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Permission denied\n", 1);
    });
    let mut conn = daemon.connect();
    match app_lifecycle::force_stop(&mut conn, "com.example.demo", IDLE) {
        Err(LifecycleError::Permission(text)) => {
            assert!(text.contains("Permission denied"), "{text}")
        }
        other => panic!("expected a permission error, got {other:?}"),
    }
}
