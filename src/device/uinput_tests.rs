//! `uinput` tests: documented argv construction, pre-device refusal of illegal parameters, the
//! shell frame the fake daemon receives, and the exit-status mapping.

use std::time::Duration;

use super::doc_tools::ToolError;
use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::uinput::{
    self, ButtonAction, KeyAction, UinputAction, UinputOptions, MAX_BUTTON, MAX_COORD,
    MAX_INTERVAL_MS, MAX_KEEP_MS, MAX_KEYCODE, MAX_SMOOTH_MS, MAX_TEXT,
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

fn argv_of(action: &UinputAction) -> Vec<String> {
    uinput::argv(action).expect("a valid action must build an argv")
}

#[test]
fn argv_matches_the_documented_grammar() {
    let cases = vec![
        (
            UinputAction::MouseMove {
                points: vec![(100, 100)],
                smooth_ms: None,
                trace: false,
            },
            vec!["uinput", "-M", "-m", "100", "100"],
        ),
        (
            UinputAction::MouseMove {
                points: vec![(100, 100), (200, 200)],
                smooth_ms: Some(1500),
                trace: true,
            },
            vec![
                "uinput", "-M", "-m", "100", "100", "200", "200", "1500", "--trace",
            ],
        ),
        (
            UinputAction::MouseButton {
                button: 0,
                action: ButtonAction::Click,
            },
            vec!["uinput", "-M", "-c", "0"],
        ),
        (
            UinputAction::MouseButton {
                button: 1,
                action: ButtonAction::Down,
            },
            vec!["uinput", "-M", "-d", "1"],
        ),
        (
            UinputAction::MouseButton {
                button: 1,
                action: ButtonAction::Up,
            },
            vec!["uinput", "-M", "-u", "1"],
        ),
        (
            UinputAction::Key {
                keycode: 2017,
                action: KeyAction::Down,
            },
            vec!["uinput", "-K", "-d", "2017"],
        ),
        (
            UinputAction::Key {
                keycode: 2017,
                action: KeyAction::Up,
            },
            vec!["uinput", "-K", "-u", "2017"],
        ),
        (
            UinputAction::KeyText {
                text: "Hello, World!".to_string(),
            },
            vec!["uinput", "-K", "-t", "Hello, World!"],
        ),
        (
            UinputAction::TouchTap {
                x: 100,
                y: 100,
                interval_ms: None,
            },
            vec!["uinput", "-T", "-c", "100", "100"],
        ),
        (
            UinputAction::TouchTap {
                x: 100,
                y: 100,
                interval_ms: Some(200),
            },
            vec!["uinput", "-T", "-c", "100", "100", "200"],
        ),
        (
            UinputAction::TouchSwipe {
                from: (100, 1000),
                to: (100, 2000),
                keep_ms: None,
                smooth_ms: None,
            },
            vec!["uinput", "-T", "-m", "100", "1000", "100", "2000"],
        ),
        (
            UinputAction::TouchSwipe {
                from: (100, 1000),
                to: (100, 2000),
                keep_ms: Some(1000),
                smooth_ms: Some(1000),
            },
            vec![
                "uinput", "-T", "-m", "100", "1000", "100", "2000", "-k", "1000", "1000",
            ],
        ),
    ];
    for (action, expected) in cases {
        let built = argv_of(&action);
        let actual: Vec<&str> = built.iter().map(String::as_str).collect();
        assert_eq!(actual, expected, "{action:?}");
    }
}

#[test]
fn illegal_parameters_are_refused_before_the_device() {
    let long_text = "a".repeat(MAX_TEXT + 1);
    let bad = vec![
        UinputAction::MouseMove {
            points: vec![(1, 2), (3, 4), (5, 6)],
            smooth_ms: None,
            trace: true,
        },
        UinputAction::MouseMove {
            points: vec![(MAX_COORD + 1, 0)],
            smooth_ms: None,
            trace: false,
        },
        UinputAction::MouseMove {
            points: vec![(1, 2), (3, 4)],
            smooth_ms: Some(MAX_SMOOTH_MS + 1),
            trace: true,
        },
        UinputAction::MouseButton {
            button: MAX_BUTTON + 1,
            action: ButtonAction::Click,
        },
        UinputAction::Key {
            keycode: MAX_KEYCODE + 1,
            action: KeyAction::Down,
        },
        UinputAction::KeyText {
            text: String::new(),
        },
        UinputAction::KeyText {
            text: "a\nb".to_string(),
        },
        UinputAction::KeyText {
            text: "中文".to_string(),
        },
        UinputAction::KeyText { text: long_text },
        UinputAction::TouchTap {
            x: 0,
            y: 0,
            interval_ms: Some(0),
        },
        UinputAction::TouchTap {
            x: 0,
            y: 0,
            interval_ms: Some(MAX_INTERVAL_MS + 1),
        },
        UinputAction::TouchSwipe {
            from: (0, 0),
            to: (1, 1),
            keep_ms: Some(MAX_KEEP_MS + 1),
            smooth_ms: None,
        },
        UinputAction::TouchSwipe {
            from: (0, 0),
            to: (1, 1),
            keep_ms: None,
            smooth_ms: Some(0),
        },
    ];
    for action in bad {
        assert!(
            matches!(uinput::argv(&action), Err(ToolError::Usage(_))),
            "{action:?} was not refused"
        );
    }
}

#[test]
fn one_action_per_invocation_and_modifiers_belong_to_their_action() {
    let empty = UinputOptions::default();
    assert!(empty.is_empty());
    assert!(matches!(
        uinput::action(&empty),
        Err(ToolError::Usage(ref text)) if text.contains("needs one action")
    ));

    let two = UinputOptions {
        mouse_click: Some(0),
        key_down: Some(2017),
        ..UinputOptions::default()
    };
    assert!(matches!(
        uinput::action(&two),
        Err(ToolError::Usage(ref text)) if text.contains("one event per invocation")
    ));

    let stray = vec![
        UinputOptions {
            key_down: Some(2017),
            trace: true,
            ..UinputOptions::default()
        },
        UinputOptions {
            key_text: Some("hi".to_string()),
            smooth_time: Some(100),
            ..UinputOptions::default()
        },
        UinputOptions {
            touch_tap: Some(vec![1, 2]),
            keep_time: Some(1),
            ..UinputOptions::default()
        },
        UinputOptions {
            touch_swipe: Some(vec![1, 2, 3, 4]),
            interval: Some(10),
            ..UinputOptions::default()
        },
        UinputOptions {
            mouse_down: Some(0),
            trace: true,
            ..UinputOptions::default()
        },
    ];
    for options in stray {
        assert!(
            matches!(uinput::action(&options), Err(ToolError::Usage(_))),
            "{options:?} was not refused"
        );
    }
}

#[test]
fn action_maps_the_raw_flags_onto_one_typed_event() {
    let cases = vec![
        (
            UinputOptions {
                mouse_move: Some(vec![100, 100, 200, 200]),
                trace: true,
                smooth_time: Some(1500),
                ..UinputOptions::default()
            },
            UinputAction::MouseMove {
                points: vec![(100, 100), (200, 200)],
                smooth_ms: Some(1500),
                trace: true,
            },
        ),
        (
            UinputOptions {
                mouse_up: Some(2),
                ..UinputOptions::default()
            },
            UinputAction::MouseButton {
                button: 2,
                action: ButtonAction::Up,
            },
        ),
        (
            UinputOptions {
                key_up: Some(2017),
                ..UinputOptions::default()
            },
            UinputAction::Key {
                keycode: 2017,
                action: KeyAction::Up,
            },
        ),
        (
            UinputOptions {
                touch_tap: Some(vec![100, 100]),
                interval: Some(200),
                ..UinputOptions::default()
            },
            UinputAction::TouchTap {
                x: 100,
                y: 100,
                interval_ms: Some(200),
            },
        ),
        (
            UinputOptions {
                touch_swipe: Some(vec![100, 1000, 100, 2000]),
                keep_time: Some(1000),
                smooth_time: Some(200),
                ..UinputOptions::default()
            },
            UinputAction::TouchSwipe {
                from: (100, 1000),
                to: (100, 2000),
                keep_ms: Some(1000),
                smooth_ms: Some(200),
            },
        ),
    ];
    for (options, expected) in cases {
        assert_eq!(uinput::action(&options).expect("action"), expected);
    }
}

#[test]
fn mouse_keyboard_and_touch_frames_carry_their_documented_argv() {
    // One fake daemon per event: the exact shell line is asserted on the wire.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["uinput", "-M", "-m", "100", "100"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let output = uinput::run(
        &mut conn,
        &UinputAction::MouseMove {
            points: vec![(100, 100)],
            smooth_ms: None,
            trace: false,
        },
        IDLE,
    )
    .expect("mouse move");
    assert_eq!(output.argv, vec!["uinput", "-M", "-m", "100", "100"]);
    assert_eq!(output.remote_exit, Some(0));

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["uinput", "-K", "-d", "2017"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let output = uinput::run(
        &mut conn,
        &UinputAction::Key {
            keycode: 2017,
            action: KeyAction::Down,
        },
        IDLE,
    )
    .expect("key down");
    assert_eq!(output.argv, vec!["uinput", "-K", "-d", "2017"]);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["uinput", "-T", "-c", "100", "100"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let output = uinput::run(
        &mut conn,
        &UinputAction::TouchTap {
            x: 100,
            y: 100,
            interval_ms: None,
        },
        IDLE,
    )
    .expect("touch tap");
    assert_eq!(output.argv, vec!["uinput", "-T", "-c", "100", "100"]);
}

#[test]
fn keyboard_text_keeps_its_boundaries_on_the_wire() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["uinput", "-K", "-t", "Hello, World!"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let output = uinput::run(
        &mut conn,
        &UinputAction::KeyText {
            text: "Hello, World!".to_string(),
        },
        IDLE,
    )
    .expect("key text");
    assert_eq!(output.argv, vec!["uinput", "-K", "-t", "Hello, World!"]);
}

#[test]
fn device_exit_codes_map_onto_the_cli_families() {
    assert!(uinput::map_exit(0, "").is_none());
    assert!(matches!(
        uinput::map_exit(127, ""),
        Some(ToolError::NotFound(_))
    ));
    assert!(matches!(
        uinput::map_exit(1, "uinput: Permission denied"),
        Some(ToolError::Permission(_))
    ));
    assert!(matches!(
        uinput::map_exit(2, "Usage: uinput <option> <command> <arg>..."),
        Some(ToolError::Usage(_))
    ));
    match uinput::map_exit(9, "boom") {
        Some(ToolError::Remote(text)) => {
            assert!(text.contains('9') && text.contains("boom"), "{text}")
        }
        other => panic!("expected a remote failure, got {other:?}"),
    }
}

#[test]
fn a_refused_event_reports_the_device_words() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["uinput", "-T", "-c", "100", "100"]);
        shell_reply(io, channel, &command, b"uinput: Permission denied", 1);
    });
    let mut conn = daemon.connect();
    match uinput::run(
        &mut conn,
        &UinputAction::TouchTap {
            x: 100,
            y: 100,
            interval_ms: None,
        },
        IDLE,
    ) {
        Err(ToolError::Permission(text)) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected a permission failure, got {other:?}"),
    }
}

#[test]
fn the_idle_budget_covers_the_documented_holds() {
    let plain = uinput::idle_for(&UinputAction::TouchTap {
        x: 0,
        y: 0,
        interval_ms: None,
    });
    assert_eq!(plain, uinput::UINPUT_IDLE);

    let long = uinput::idle_for(&UinputAction::TouchSwipe {
        from: (0, 0),
        to: (1, 1),
        keep_ms: Some(MAX_KEEP_MS),
        smooth_ms: Some(MAX_SMOOTH_MS),
    });
    assert!(
        long >= uinput::UINPUT_IDLE + Duration::from_secs(75),
        "{long:?}"
    );
}
