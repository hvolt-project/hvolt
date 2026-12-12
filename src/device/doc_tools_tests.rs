//! `doc_tools` tests: exact device argv per subcommand, the parsers, and the refusal texts.

use std::time::Duration;

use super::doc_tools::{
    self, AnmSelectors, AtmDumpRequest, AtmPermAction, AtmPermRequest, HiprofilerQuery,
    MediaQueryMode, ToolError, ToyboxMode,
};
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

#[test]
fn param_list_get_and_wait_lock_the_documented_argv() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "ls", "-r", "const.build.type"]);
        shell_reply(io, channel, &command, b"const.build.type = default\n", 0);
    });
    let mut conn = daemon.connect();
    let output =
        doc_tools::param_list(&mut conn, true, Some("const.build.type"), IDLE).expect("param ls");
    assert_eq!(output.tool, "param");
    assert_eq!(output.argv, vec!["param", "ls", "-r", "const.build.type"]);
    let rows = doc_tools::parse_param_rows(&output.raw);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "const.build.type");
    assert_eq!(rows[0]["value"], "default");

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "get", "ohos.boot.sn"]);
        shell_reply(io, channel, &command, b"ohos.boot.sn = 123456\n", 0);
    });
    let mut conn = daemon.connect();
    let output = doc_tools::param_get(&mut conn, Some("ohos.boot.sn"), IDLE).expect("param get");
    assert_eq!(output.argv, vec!["param", "get", "ohos.boot.sn"]);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "wait", "bootevent", "1", "7"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let output = doc_tools::param_wait(&mut conn, "bootevent", Some("1"), Some(7), IDLE)
        .expect("param wait");
    assert_eq!(output.argv, vec!["param", "wait", "bootevent", "1", "7"]);
}

#[test]
fn param_names_with_spaces_or_controls_are_refused_before_the_device() {
    for bad in ["", "a b", "a\nb", "\u{0}"] {
        assert!(matches!(
            doc_tools::param_get(&mut FakeDaemon::start(|_| {}).connect(), Some(bad), IDLE),
            Err(ToolError::Usage(_))
        ));
    }
}

#[test]
fn param_set_and_save_lock_the_write_argv() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(
            &command,
            &["param", "set", "debug.graphic.cloudpushrestart", "0"],
        );
        // The device tool exits 0 on success; `success` is the success record.
        shell_reply(
            io,
            channel,
            &command,
            b"Set parameter debug.graphic.cloudpushrestart 0 success\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let output = doc_tools::param_set(&mut conn, "debug.graphic.cloudpushrestart", "0", IDLE)
        .expect("param set");
    assert_eq!(
        output.argv,
        vec!["param", "set", "debug.graphic.cloudpushrestart", "0"]
    );
    assert_eq!(output.remote_exit, Some(0));

    // A value with a space stays one argv token: the shell channel quotes it.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "set", "debug.x", "two words"]);
        shell_reply(
            io,
            channel,
            &command,
            b"Set parameter debug.x two words success\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let output = doc_tools::param_set(&mut conn, "debug.x", "two words", IDLE).expect("param set");
    assert_eq!(output.argv, vec!["param", "set", "debug.x", "two words"]);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "save"]);
        shell_reply(
            io,
            channel,
            &command,
            b"Save persist parameters success\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let output = doc_tools::param_save(&mut conn, IDLE).expect("param save");
    assert_eq!(output.argv, vec!["param", "save"]);
}

#[test]
fn a_param_write_answer_decides_success_and_permission() {
    // Measured on the 192.168.3.5 device: `param set` exits 0 even when it refuses, so the
    // answer text is authoritative. errNum 1001 is the service's refusal for a write it will
    // not perform and maps to DEVICE.PERMISSION.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "set", "const.build.type", "x"]);
        shell_reply(
            io,
            channel,
            &command,
            b"Set parameter const.build.type x fail! errNum is:1001!\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match doc_tools::param_set(&mut conn, "const.build.type", "x", IDLE) {
        Err(ToolError::Permission(text)) => {
            assert!(text.contains("errNum is:1001"), "{text}");
            assert!(text.contains("const.build.type"), "{text}");
        }
        other => panic!("expected a permission refusal, got {other:?}"),
    }

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["param", "save"]);
        shell_reply(
            io,
            channel,
            &command,
            b"Save persist parameters fail! errNum is:1009!\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        doc_tools::param_save(&mut conn, IDLE),
        Err(ToolError::Remote(_))
    ));

    // Neither marker: an unrecognised answer is never reported as success.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        doc_tools::param_save(&mut conn, IDLE),
        Err(ToolError::Remote(_))
    ));
}

#[test]
fn invalid_param_set_arguments_never_reach_the_device() {
    let mut conn = FakeDaemon::start(|_| {}).connect();
    for (name, value) in [
        ("", "1"),
        ("a b", "1"),
        ("a\nb", "1"),
        ("debug.x", ""),
        ("debug.x", "a\nb"),
        ("debug.x", "\u{0}"),
    ] {
        assert!(
            matches!(
                doc_tools::param_set(&mut conn, name, value, IDLE),
                Err(ToolError::Usage(_))
            ),
            "{name:?}={value:?}"
        );
    }
    let long = "v".repeat(1025);
    assert!(matches!(
        doc_tools::param_set(&mut conn, "debug.x", &long, IDLE),
        Err(ToolError::Usage(_))
    ));
    // The CLI's pre-session gate answers the same verdicts without a connection.
    assert!(doc_tools::check_param_write("debug.x", "1").is_ok());
    assert!(matches!(
        doc_tools::check_param_write("debug.x", ""),
        Err(ToolError::Usage(_))
    ));
}

#[test]
fn the_write_faces_name_the_read_only_alternative_and_are_refused() {
    for (tool, action, read_only) in [
        ("power-shell", "setmode", "power-shell help"),
        ("anm", "setting", "anm help/dump"),
        (
            "uinput",
            "-M/-m/--trace",
            "uinput --help (hvolt never injects input)",
        ),
    ] {
        let error = doc_tools::refused_write(tool, action, read_only);
        let text = error.to_string();
        assert!(
            text.contains(tool) && text.contains(action) && text.contains(read_only),
            "{text}"
        );
        assert!(matches!(error, ToolError::Permission(_)));
    }
}

#[test]
fn toybox_modes_run_the_documented_argv() {
    let cases: Vec<(ToyboxMode, Vec<&str>)> = vec![
        (ToyboxMode::List, vec!["toybox"]),
        (ToyboxMode::Long, vec!["toybox", "--long"]),
        (ToyboxMode::Version, vec!["toybox", "--version"]),
        (ToyboxMode::Help, vec!["toybox", "--help"]),
    ];
    for (mode, tokens) in cases {
        let expected: Vec<&str> = tokens.clone();
        let daemon = FakeDaemon::start(move |io| {
            let (channel, command) = shell_call(io);
            assert_quoted(&command, &expected);
            shell_reply(
                io,
                channel,
                &command,
                b"acpi        cp\ndate        grep\n",
                0,
            );
        });
        let mut conn = daemon.connect();
        let output = doc_tools::toybox(&mut conn, mode, IDLE).expect("toybox");
        assert_eq!(
            output.argv,
            tokens
                .iter()
                .map(|t| t.to_string())
                .collect::<Vec<String>>()
        );
    }
    let names = doc_tools::parse_toybox_names("acpi  cp\ndate\tgrep  ls\n");
    assert_eq!(names, vec!["acpi", "cp", "date", "grep", "ls"]);
    assert!(doc_tools::parse_toybox_names("Supported commands:\n").is_empty());
}

#[test]
fn help_and_dump_faces_use_the_documented_argv() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["power-shell", "help"]);
        shell_reply(io, channel, &command, b"usage: power-shell ...", 255);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        doc_tools::power_help(&mut conn, IDLE)
            .expect("power help")
            .remote_exit,
        Some(255)
    );

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["cem", "dump", "-e", "testevent"]);
        shell_reply(io, channel, &command, b"event: testevent\n", 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        doc_tools::cem_dump(&mut conn, false, Some("testevent"), IDLE)
            .expect("cem dump")
            .argv,
        vec!["cem", "dump", "-e", "testevent"]
    );

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(
            &command,
            &["anm", "dump", "-A", "-b", "com.example.demo", "-u", "100"],
        );
        shell_reply(io, channel, &command, b"notification dump\n", 0);
    });
    let mut conn = daemon.connect();
    let selectors = AnmSelectors {
        active: true,
        bundle: Some("com.example.demo".to_string()),
        user_id: Some(100),
        ..AnmSelectors::default()
    };
    assert_eq!(
        doc_tools::anm_dump(&mut conn, &selectors, IDLE)
            .expect("anm dump")
            .argv,
        vec!["anm", "dump", "-A", "-b", "com.example.demo", "-u", "100"]
    );

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["devicedebug", "help"]);
        shell_reply(io, channel, &command, b"usage: devicedebug help", 0);
    });
    let mut conn = daemon.connect();
    doc_tools::devicedebug_help(&mut conn, IDLE).expect("devicedebug help");
}

#[test]
fn atm_dump_locks_its_two_modes_and_refuses_conflicting_filters() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["atm", "dump", "-t", "-i", "672078897"]);
        shell_reply(io, channel, &command, b"{ \"tokenId\": 672078897 }\n", 0);
    });
    let mut conn = daemon.connect();
    let request = AtmDumpRequest {
        tokens: true,
        token_id: Some(672_078_897),
        ..AtmDumpRequest::default()
    };
    assert_eq!(
        doc_tools::atm_dump(&mut conn, &request, IDLE)
            .expect("atm dump")
            .argv,
        vec!["atm", "dump", "-t", "-i", "672078897"]
    );

    let mut idle_conn = FakeDaemon::start(|_| {}).connect();
    for bad in [
        AtmDumpRequest::default(),
        AtmDumpRequest {
            definitions: true,
            tokens: true,
            ..AtmDumpRequest::default()
        },
        AtmDumpRequest {
            tokens: true,
            token_id: Some(1),
            bundle: Some("x".to_string()),
            ..AtmDumpRequest::default()
        },
        AtmDumpRequest {
            definitions: true,
            token_id: Some(1),
            ..AtmDumpRequest::default()
        },
    ] {
        assert!(
            matches!(
                doc_tools::atm_dump(&mut idle_conn, &bad, IDLE),
                Err(ToolError::Usage(_))
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn hiprofiler_queries_are_read_only_and_report_a_stopped_service() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["hiprofiler_cmd", "--list"]);
        shell_reply(io, channel, &command, b"Service not started", 255);
    });
    let mut conn = daemon.connect();
    match doc_tools::hiprofiler(&mut conn, HiprofilerQuery::List, IDLE) {
        Err(ToolError::NotFound(text)) => assert!(text.contains("Service not started"), "{text}"),
        other => panic!("expected a stopped service, got {other:?}"),
    }

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["hiprofiler_cmd", "--getport"]);
        shell_reply(io, channel, &command, b"127.0.0.1:50051\n", 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        doc_tools::hiprofiler(&mut conn, HiprofilerQuery::GetPort, IDLE)
            .expect("hiprofiler getport")
            .raw
            .trim(),
        "127.0.0.1:50051"
    );
}

#[test]
fn uinput_exposes_only_its_help_face() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["uinput", "--help"]);
        for forbidden in ["-M", "-m", "--trace"] {
            assert!(
                !command.contains(forbidden),
                "{forbidden} appeared in {command}"
            );
        }
        shell_reply(io, channel, &command, b"usage: uinput [-M -m dx dy]", 1);
    });
    let mut conn = daemon.connect();
    let output = doc_tools::uinput_help(&mut conn, IDLE).expect("uinput help");
    assert_eq!(output.argv, vec!["uinput", "--help"]);
}

#[test]
fn media_query_parses_hits_misses_and_refusals() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["mediatool", "query", "IMG_1.heic", "-u"]);
        shell_reply(
            io,
            channel,
            &command,
            b"find 1 result\nuri\n\"file://media/Photo/2/IMG_1.heic\"\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let result = doc_tools::media_query(&mut conn, "IMG_1.heic", MediaQueryMode::Uri, IDLE)
        .expect("media query");
    assert_eq!(result.found, 1);
    assert_eq!(result.uris, vec!["file://media/Photo/2/IMG_1.heic"]);
    assert_eq!(result.argv, vec!["mediatool", "query", "IMG_1.heic", "-u"]);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["mediatool", "query", "__none__", "-p"]);
        shell_reply(io, channel, &command, b"find 0 result\n", 255);
    });
    let mut conn = daemon.connect();
    match doc_tools::media_query(&mut conn, "__none__", MediaQueryMode::Path, IDLE) {
        Err(ToolError::NotFound(text)) => assert!(text.contains("find 0 result"), "{text}"),
        other => panic!("expected a miss, got {other:?}"),
    }

    assert!(
        doc_tools::parse_media_query("find 2 result\npath: /a\npath: /b\n")
            .map(|(found, paths, _)| (found, paths))
            .is_some()
    );
    assert!(doc_tools::parse_media_query("The displayName format is not correct!\n").is_some());
    assert!(doc_tools::parse_media_query("garbage\n").is_none());

    // The device's real answer shape (measured 2026-12-11): header without the colon, a bare
    // `path`/`uri` label line, then the value — quoted for the uri.
    assert_eq!(
        doc_tools::parse_media_query(
            "find 1 result\npath\n/storage/cloud/100/files/Photo/8/IMG_1.png\n"
        ),
        Some((
            1,
            vec!["/storage/cloud/100/files/Photo/8/IMG_1.png".to_string()],
            Vec::new()
        ))
    );
    assert_eq!(
        doc_tools::parse_media_query(
            "find 1 result:\nuri\n\"file://media/Photo/5537/IMG_1/x.png\"\n"
        ),
        Some((
            1,
            Vec::new(),
            vec!["file://media/Photo/5537/IMG_1/x.png".to_string()]
        ))
    );
    assert_eq!(
        doc_tools::parse_media_query(
            "find 2 result\nuri\n\"file://media/Photo/1/A/1.png\"\n\"file://media/Photo/1/A/2.png\"\n"
        )
        .map(|(found, _, uris)| (found, uris)),
        Some((
            2,
            vec![
                "file://media/Photo/1/A/1.png".to_string(),
                "file://media/Photo/1/A/2.png".to_string()
            ]
        ))
    );
}

#[test]
fn a_hit_without_a_row_is_a_protocol_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["mediatool", "query", "IMG_1.heic", "-u"]);
        shell_reply(io, channel, &command, b"find 1 result\n", 0);
    });
    let mut conn = daemon.connect();
    match doc_tools::media_query(&mut conn, "IMG_1.heic", MediaQueryMode::Uri, IDLE) {
        Err(ToolError::Protocol(text)) => assert!(text.contains("no path/uri row"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[test]
fn a_refused_tool_is_a_permission_error_and_a_missing_tool_is_not_found() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"ls: Permission denied\n", 1);
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        doc_tools::param_list(&mut conn, false, None, IDLE),
        Err(ToolError::Permission(_))
    ));

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"/bin/sh: param: inaccessible or not found\n",
            127,
        );
    });
    let mut conn = daemon.connect();
    assert!(matches!(
        doc_tools::param_list(&mut conn, false, None, IDLE),
        Err(ToolError::NotFound(_))
    ));
}

/// Every `atm perm` write face locks its documented argv. The device grammar is upstream's
/// (`security_access_token/tools/accesstoken/src/atm_command.cpp`, `SHORT_OPTIONS_PERM`):
/// `-g`/`-c` take `-i <token-id> -p <permission-name>`, `-r` takes exactly one of `-i`/`-b`.
#[test]
fn atm_perm_grant_cancel_and_reset_lock_the_documented_argv() {
    let grant = AtmPermRequest {
        action: AtmPermAction::Grant,
        token_id: Some(537882381),
        permission: Some("ohos.permission.CAMERA".to_string()),
        bundle: None,
    };
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(
            &command,
            &[
                "atm",
                "perm",
                "-g",
                "-i",
                "537882381",
                "-p",
                "ohos.permission.CAMERA",
            ],
        );
        shell_reply(io, channel, &command, b"Success\n", 0);
    });
    let mut conn = daemon.connect();
    let output = doc_tools::atm_perm(&mut conn, &grant, IDLE).expect("atm perm -g");
    assert_eq!(output.tool, "atm");
    assert_eq!(
        output.argv,
        vec![
            "atm",
            "perm",
            "-g",
            "-i",
            "537882381",
            "-p",
            "ohos.permission.CAMERA",
        ]
    );
    assert_eq!(output.raw, "Success\n");

    let cancel = AtmPermRequest {
        action: AtmPermAction::Cancel,
        token_id: Some(537882381),
        permission: Some("ohos.permission.CAMERA".to_string()),
        bundle: None,
    };
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(
            &command,
            &[
                "atm",
                "perm",
                "-c",
                "-i",
                "537882381",
                "-p",
                "ohos.permission.CAMERA",
            ],
        );
        shell_reply(io, channel, &command, b"Success\n", 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        doc_tools::atm_perm(&mut conn, &cancel, IDLE)
            .expect("atm perm -c")
            .argv,
        vec![
            "atm",
            "perm",
            "-c",
            "-i",
            "537882381",
            "-p",
            "ohos.permission.CAMERA",
        ]
    );

    let reset_token = AtmPermRequest {
        action: AtmPermAction::Reset,
        token_id: Some(537882381),
        permission: None,
        bundle: None,
    };
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["atm", "perm", "-r", "-i", "537882381"]);
        shell_reply(io, channel, &command, b"Success\n", 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        doc_tools::atm_perm(&mut conn, &reset_token, IDLE)
            .expect("atm perm -r -i")
            .argv,
        vec!["atm", "perm", "-r", "-i", "537882381"]
    );

    let reset_bundle = AtmPermRequest {
        action: AtmPermAction::Reset,
        token_id: None,
        permission: None,
        bundle: Some("com.example.demo".to_string()),
    };
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["atm", "perm", "-r", "-b", "com.example.demo"]);
        shell_reply(io, channel, &command, b"Success\n", 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        doc_tools::atm_perm(&mut conn, &reset_bundle, IDLE)
            .expect("atm perm -r -b")
            .argv,
        vec!["atm", "perm", "-r", "-b", "com.example.demo"]
    );
}

/// The same combinations `ValidatePermParams` refuses are refused here, before any session is
/// opened: a malformed write never reaches the device.
#[test]
fn invalid_atm_perm_requests_are_refused_before_the_device() {
    let long_bundle = "a".repeat(129);
    let cases = vec![
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: None,
            permission: Some("ohos.permission.CAMERA".to_string()),
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: Some(0),
            permission: Some("ohos.permission.CAMERA".to_string()),
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: Some(1),
            permission: None,
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: Some(1),
            permission: Some("ohos.permission.CAMERA".to_string()),
            bundle: Some("com.example.demo".to_string()),
        },
        AtmPermRequest {
            action: AtmPermAction::Cancel,
            token_id: Some(1),
            permission: None,
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: None,
            permission: None,
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: Some(1),
            permission: None,
            bundle: Some("com.example.demo".to_string()),
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: Some(1),
            permission: Some("ohos.permission.CAMERA".to_string()),
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: Some(1),
            permission: Some("ohos permission".to_string()),
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: Some(1),
            permission: Some("ohos.permission.\u{0}CAMERA".to_string()),
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Grant,
            token_id: Some(1),
            permission: Some(String::new()),
            bundle: None,
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: None,
            permission: None,
            bundle: Some(String::new()),
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: None,
            permission: None,
            bundle: Some("com example".to_string()),
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: None,
            permission: None,
            bundle: Some("-com.example".to_string()),
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: None,
            permission: None,
            bundle: Some("1com.example".to_string()),
        },
        AtmPermRequest {
            action: AtmPermAction::Reset,
            token_id: None,
            permission: None,
            bundle: Some(long_bundle),
        },
    ];
    for request in &cases {
        let verdict = doc_tools::check_atm_perm(request);
        assert!(
            matches!(verdict, Err(ToolError::Usage(_))),
            "{request:?} -> {verdict:?}"
        );
    }
    let mut conn = FakeDaemon::start(|_| {}).connect();
    for request in &cases {
        assert!(
            matches!(
                doc_tools::atm_perm(&mut conn, request, IDLE),
                Err(ToolError::Usage(_))
            ),
            "{request:?}"
        );
    }
}

/// `atm` exits 0 for every answer (`main.cpp`), so the verdict text decides the contract family.
#[test]
fn atm_perm_answers_map_to_the_contract_family() {
    let action = AtmPermAction::Grant;
    for ok in ["Success\n", "Success", "  Success  \n"] {
        doc_tools::check_perm_answer(action, ok).expect(ok);
    }
    match doc_tools::check_perm_answer(action, "Error: Only debug hap token can be modified.\n") {
        Err(ToolError::Permission(text)) => {
            assert!(text.contains("Only debug hap token"), "{text}");
            assert!(text.contains("grant"), "{text}");
        }
        other => panic!("expected a permission refusal, got {other:?}"),
    }
    for raw in [
        "Error: TokenID does not exist or is not a valid application TokenID.\n",
        "Error: BundleName does not exist.\n",
        "Error: Permission 'ohos.permission.CAMERA' does not exist.\n",
    ] {
        match doc_tools::check_perm_answer(action, raw) {
            Err(ToolError::NotFound(text)) => assert!(text.contains("does not exist"), "{text}"),
            other => panic!("{raw:?} -> {other:?}"),
        }
    }
    for raw in [
        "Error: Permission 'ohos.permission.CAMERA' is not requested by the application.\n",
        "Failure\n",
        "",
        "Error: Missing required operation: -g, -c or -r\n",
        "unexpected answer\n",
    ] {
        match doc_tools::check_perm_answer(action, raw) {
            Err(ToolError::Remote(text)) => assert!(!text.is_empty()),
            other => panic!("{raw:?} -> {other:?}"),
        }
    }
    match doc_tools::check_perm_answer(AtmPermAction::Reset, "Failure\n") {
        Err(ToolError::Remote(text)) => assert!(text.contains("reset"), "{text}"),
        other => panic!("expected a remote failure, got {other:?}"),
    }
}

/// The two device-side refusals the write face can meet, over a fake-daemon loopback: the frame
/// carries the exact argv and the answer text (exit 0, as the device always does) decides.
#[test]
fn atm_perm_refusals_are_read_from_the_answer_not_the_exit_status() {
    let request = AtmPermRequest {
        action: AtmPermAction::Grant,
        token_id: Some(537882381),
        permission: Some("ohos.permission.CAMERA".to_string()),
        bundle: None,
    };
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(
            &command,
            &[
                "atm",
                "perm",
                "-g",
                "-i",
                "537882381",
                "-p",
                "ohos.permission.CAMERA",
            ],
        );
        shell_reply(
            io,
            channel,
            &command,
            b"Error: Only debug hap token can be modified.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match doc_tools::atm_perm(&mut conn, &request, IDLE) {
        Err(ToolError::Permission(text)) => {
            assert!(text.contains("Only debug hap token"), "{text}");
        }
        other => panic!("expected a permission refusal, got {other:?}"),
    }

    let request = AtmPermRequest {
        action: AtmPermAction::Reset,
        token_id: None,
        permission: None,
        bundle: Some("com.example.demo".to_string()),
    };
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["atm", "perm", "-r", "-b", "com.example.demo"]);
        shell_reply(
            io,
            channel,
            &command,
            b"Error: BundleName does not exist.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match doc_tools::atm_perm(&mut conn, &request, IDLE) {
        Err(ToolError::NotFound(text)) => {
            assert!(text.contains("BundleName does not exist"), "{text}");
        }
        other => panic!("expected a not-found answer, got {other:?}"),
    }
}

// ── DEV-16 write face: the capture session and the stack stop ──────────────────────────────
//
// Grammar source: `developtools_profiler/device/cmds/src/main.cpp` (`"c:t:o:qhlsk"`).

#[test]
fn a_capture_session_builds_the_upstream_argv_and_accepts_done() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["hiprofiler_cmd"]);
        for token in [
            "'-c'",
            "'trace.json'",
            "'-o'",
            "'/data/local/tmp/trace.htrace'",
            "'-t'",
            "'10'",
        ] {
            assert!(command.contains(token), "{token} missing from {command}");
        }
        shell_reply(io, channel, &command, b"DONE\n", 0);
    });
    let mut conn = daemon.connect();
    let capture = doc_tools::HiprofilerCapture {
        config: "trace.json".to_string(),
        out: Some("/data/local/tmp/trace.htrace".to_string()),
        seconds: Some(10),
    };
    let output = doc_tools::hiprofiler_capture(&mut conn, &capture, IDLE)
        .expect("a completed session prints DONE");
    assert_eq!(output.tool, "hiprofiler_cmd");
    assert!(output.raw.contains("DONE"));
    // A bare config name is read under /data/local/tmp/ on the device.
    assert_eq!(
        doc_tools::hiprofiler_config_path("trace.json"),
        "/data/local/tmp/trace.json"
    );
    assert_eq!(
        doc_tools::hiprofiler_config_path("/data/local/tmp/x.json"),
        "/data/local/tmp/x.json"
    );
}

#[test]
fn a_capture_that_prints_no_done_line_is_a_protocol_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"Read trace.json fail, please place it under /data/local/tmp/.\n",
            255,
        );
    });
    let mut conn = daemon.connect();
    let capture = doc_tools::HiprofilerCapture {
        config: "trace.json".to_string(),
        out: None,
        seconds: None,
    };
    match doc_tools::hiprofiler_capture(&mut conn, &capture, IDLE) {
        // The device exits -1 (255) for that refusal; classify keeps its own text.
        Err(ToolError::Remote(text)) => assert!(text.contains("fail"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_stopped_service_is_not_found_before_the_session_starts() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Service not started\n", 0);
    });
    let mut conn = daemon.connect();
    let capture = doc_tools::HiprofilerCapture {
        config: "trace.json".to_string(),
        out: None,
        seconds: Some(5),
    };
    match doc_tools::hiprofiler_capture(&mut conn, &capture, IDLE) {
        Err(ToolError::NotFound(text)) => assert!(text.contains("Service not started"), "{text}"),
        other => panic!("expected a stopped service, got {other:?}"),
    }
}

#[test]
fn the_capture_arguments_the_device_would_refuse_are_refused_here() {
    for (config, out, seconds) in [
        // The device's ReadFile validPaths only accept /data/local/tmp/.
        ("/data/local/other/x.json", None, None),
        ("-", None, None),
        ("", None, None),
        ("trace.json", Some("relative.htrace"), None),
        ("trace.json", Some("/data/local/tmp/../etc/x"), None),
        ("trace.json", None, Some(0)),
        ("trace.json", None, Some(3601)),
    ] {
        let capture = doc_tools::HiprofilerCapture {
            config: config.to_string(),
            out: out.map(str::to_string),
            seconds,
        };
        assert!(
            matches!(
                doc_tools::validate_capture(&capture),
                Err(ToolError::Usage(_))
            ),
            "{capture:?} must be refused before the session opens"
        );
    }
    assert!(
        doc_tools::validate_capture(&doc_tools::HiprofilerCapture {
            config: "trace.json".to_string(),
            out: Some("/data/local/tmp/t.htrace".to_string()),
            seconds: Some(1),
        })
        .is_ok(),
        "the documented shape passes"
    );
}

#[test]
fn the_kill_face_is_one_flag_and_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert_quoted(&command, &["hiprofiler_cmd", "-k"]);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let output = doc_tools::hiprofiler_kill(&mut conn, IDLE).expect("kill exits 0");
    assert_eq!(
        output.argv,
        vec!["hiprofiler_cmd".to_string(), "-k".to_string()]
    );
}
