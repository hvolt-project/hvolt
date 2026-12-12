//! `device app clear/enable/disable/dump-dependencies` tests: the exact `bm` argv and how each
//! verdict (success line, refusal, permission denial) is reported, against a loopback daemon.

use std::time::Duration;

use super::app_bm::{self, BmAction, BmError};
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
fn the_argv_of_every_action_is_the_documented_form() {
    assert_eq!(
        app_bm::argv(&BmAction::Clean { data: false }, "com.example.demo", None),
        vec!["bm", "clean", "-c", "-n", "com.example.demo"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Clean { data: true },
            "com.example.demo",
            Some(100)
        ),
        vec!["bm", "clean", "-d", "-n", "com.example.demo", "-u", "100"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Enable {
                ability: Some("EntryAbility".to_string())
            },
            "com.example.demo",
            Some(100)
        ),
        vec![
            "bm",
            "enable",
            "-n",
            "com.example.demo",
            "-a",
            "EntryAbility",
            "-u",
            "100"
        ]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Disable { ability: None },
            "com.example.demo",
            None
        ),
        vec!["bm", "disable", "-n", "com.example.demo"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::DumpDependencies {
                module: Some("entry".to_string())
            },
            "com.example.demo",
            Some(100)
        ),
        vec![
            "bm",
            "dump-dependencies",
            "-n",
            "com.example.demo",
            "-m",
            "entry"
        ]
    );
}

#[test]
fn clear_runs_bm_clean_with_the_cache_switch_and_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'clean'"), "{command}");
        assert!(command.contains("'-c'"), "{command}");
        assert!(command.contains("'-n'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"clean bundle data files successfully.",
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::Clean { data: false },
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("clean succeeds");
    assert_eq!(run.action, "clear");
    assert!(run.output.contains("successfully"));
}

#[test]
fn clear_data_sends_the_d_switch_and_the_user() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'-d'"), "{command}");
        assert!(command.contains("'-u' '100'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"clean bundle data files successfully.",
            0,
        );
    });
    let mut conn = daemon.connect();
    app_bm::run(
        &mut conn,
        &BmAction::Clean { data: true },
        "com.example.demo",
        Some(100),
        IDLE,
    )
    .expect("clean data succeeds");
}

#[test]
fn enable_reports_the_documented_success_line() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'enable'"), "{command}");
        assert!(command.contains("'-a' 'EntryAbility'"), "{command}");
        shell_reply(io, channel, &command, b"enable bundle successfully.", 0);
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::Enable {
            ability: Some("EntryAbility".to_string()),
        },
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("enable succeeds");
    assert_eq!(run.action, "enable");
}

#[test]
fn a_user_build_refusing_disable_is_a_permission_error_with_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"error: only root can disable a bundle.\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::Disable { ability: None },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Permission(text)) => assert!(text.contains("only root"), "{text}"),
        other => panic!("expected a permission error, got {other:?}"),
    }
}

#[test]
fn a_clean_exit_without_the_success_line_is_not_an_enable() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::Enable { ability: None },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Remote(text)) => assert!(text.contains("no success line"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn dump_dependencies_is_read_only_and_accepts_its_flat_json_answer() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'dump-dependencies'"), "{command}");
        assert!(command.contains("'-m' 'entry'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            br#"{"entry":{"sharedLibraries":[{"bundleName":"com.ohos.lib"}]}}"#,
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::DumpDependencies {
            module: Some("entry".to_string()),
        },
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("dump-dependencies returns the device text");
    assert_eq!(run.action, "dump-dependencies");
    assert!(run.output.contains("sharedLibraries"));
    assert!(run.argv.iter().any(|token| token == "dump-dependencies"));
    assert!(BmAction::DumpDependencies { module: None }.is_read_only());
}

#[test]
fn a_failed_dump_dependencies_is_a_remote_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"error: bundle not found.", 1);
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::DumpDependencies {
            module: Some("entry".to_string()),
        },
        "com.example.missing",
        None,
        IDLE,
    ) {
        Err(BmError::Remote(text)) => assert!(text.contains("bundle not found"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

/// Measured on the real device: `bm dump-dependencies` prints `error: …` on stdout and still
/// exits 0. That must not be reported as a successful read.
#[test]
fn a_zero_exit_bm_error_text_is_a_remote_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"error: failed to get information and the parameters may be wrong.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::DumpDependencies {
            module: Some("entry".to_string()),
        },
        "com.example.native_demo",
        None,
        IDLE,
    ) {
        Err(BmError::Remote(text)) => {
            assert!(text.contains("failed to get information"), "{text}")
        }
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn names_that_would_be_reparsed_are_refused_before_the_device() {
    // The daemon closes at once: a usage error must not reach it at all.
    let daemon = FakeDaemon::start(|io| io.close());
    let mut conn = daemon.connect();
    for bundle in ["bad bundle", "--force", ""] {
        match app_bm::run(
            &mut conn,
            &BmAction::Clean { data: false },
            bundle,
            None,
            IDLE,
        ) {
            Err(BmError::Usage(_)) => {}
            other => panic!("{bundle:?} should be refused, got {other:?}"),
        }
    }
    match app_bm::run(
        &mut conn,
        &BmAction::Enable {
            ability: Some("-a".to_string()),
        },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Usage(_)) => {}
        other => panic!("a flag-shaped ability should be refused, got {other:?}"),
    }
}

// ── DEV-19: the six upstream leaves added on top of clean/enable/disable/dump-dependencies ──
//
// Grammar source: `bundlemanager_bundle_tool/frameworks/src/bundle_command.cpp` option strings
// and `RunAsQuickFixCommand` (hand-parsed), plus `bundle_command.h` for the answer texts.

#[test]
fn the_argv_of_the_six_upstream_leaves_is_the_documented_form() {
    use super::app_bm::QuickfixAction;
    assert_eq!(
        app_bm::argv(&BmAction::CopyAp { all: true }, "", None),
        vec!["bm", "copy-ap", "-a"]
    );
    assert_eq!(
        app_bm::argv(&BmAction::CopyAp { all: false }, "com.example.demo", None),
        vec!["bm", "copy-ap", "-n", "com.example.demo"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Compile {
                mode: Some("partial".to_string()),
                reset: false,
                all: false
            },
            "com.example.demo",
            None
        ),
        vec!["bm", "compile", "-m", "partial", "com.example.demo"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Compile {
                mode: None,
                reset: true,
                all: false
            },
            "com.example.demo",
            None
        ),
        vec!["bm", "compile", "-r", "com.example.demo"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Compile {
                mode: None,
                reset: true,
                all: true
            },
            "",
            None
        ),
        vec!["bm", "compile", "-r", "-a"]
    );
    // `dump-overlay`/`dump-target-overlay` take `-b`, not the `-n` the other leaves use.
    assert_eq!(
        app_bm::argv(
            &BmAction::DumpOverlay {
                module: Some("entry".to_string()),
                target_module: Some("feature".to_string()),
            },
            "com.example.demo",
            Some(100)
        ),
        vec![
            "bm",
            "dump-overlay",
            "-b",
            "com.example.demo",
            "-m",
            "entry",
            "-t",
            "feature",
            "-u",
            "100"
        ]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::DumpTargetOverlay {
                module: Some("entry".to_string())
            },
            "com.example.demo",
            None
        ),
        vec![
            "bm",
            "dump-target-overlay",
            "-b",
            "com.example.demo",
            "-m",
            "entry"
        ]
    );
    assert_eq!(
        app_bm::argv(&BmAction::DumpShared { all: true }, "", None),
        vec!["bm", "dump-shared", "-a"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Quickfix(QuickfixAction::Query),
            "com.example.demo",
            None
        ),
        vec!["bm", "quickfix", "-q", "-b", "com.example.demo"]
    );
    assert_eq!(
        app_bm::argv(
            &BmAction::Quickfix(QuickfixAction::Remove),
            "com.example.demo",
            None
        ),
        vec!["bm", "quickfix", "-r", "-b", "com.example.demo"]
    );
    // `-a` first, then `-f` (the hand parser checks the key right after `-a`), then the files,
    // then the switches in the order the parser consumes them.
    assert_eq!(
        app_bm::argv(
            &BmAction::Quickfix(QuickfixAction::Apply {
                files: vec![
                    "/data/local/tmp/patch1.hqf".to_string(),
                    "/data/local/tmp/patch2.hqf".to_string()
                ],
                target: Some("/data/local/tmp/target".to_string()),
                debug: false,
                overwrite: true,
            }),
            "",
            None
        ),
        vec![
            "bm",
            "quickfix",
            "-a",
            "-f",
            "/data/local/tmp/patch1.hqf",
            "/data/local/tmp/patch2.hqf",
            "-t",
            "/data/local/tmp/target",
            "-o"
        ]
    );
}

#[test]
fn the_compile_and_quickfix_argument_rules_are_checked_before_the_device() {
    use super::app_bm::QuickfixAction;
    // `-m` and `-r` are different runs; `-a` only rides on `-r`.
    assert!(matches!(
        app_bm::validate(
            &BmAction::Compile {
                mode: Some("partial".to_string()),
                reset: true,
                all: false
            },
            "com.example.demo"
        ),
        Err(BmError::Usage(_))
    ));
    assert!(matches!(
        app_bm::validate(
            &BmAction::Compile {
                mode: None,
                reset: false,
                all: true
            },
            ""
        ),
        Err(BmError::Usage(_))
    ));
    assert!(matches!(
        app_bm::validate(
            &BmAction::Compile {
                mode: None,
                reset: false,
                all: false
            },
            ""
        ),
        Err(BmError::Usage(_))
    ));
    // `dump-dependencies` refuses a bundle without `-m` (upstream checks both).
    assert!(matches!(
        app_bm::validate(
            &BmAction::DumpDependencies { module: None },
            "com.example.demo"
        ),
        Err(BmError::Usage(_))
    ));
    // The `-a` forms name no bundle, so the bundle argument is not required or validated.
    assert!(app_bm::validate(&BmAction::CopyAp { all: true }, "").is_ok());
    assert!(app_bm::validate(&BmAction::DumpShared { all: true }, "").is_ok());
    // A quickfix apply needs files, and a path is not allowed to look like an option.
    assert!(matches!(
        app_bm::validate(
            &BmAction::Quickfix(QuickfixAction::Apply {
                files: Vec::new(),
                target: None,
                debug: false,
                overwrite: false,
            }),
            ""
        ),
        Err(BmError::Usage(_))
    ));
    assert!(matches!(
        app_bm::validate(
            &BmAction::Quickfix(QuickfixAction::Apply {
                files: vec!["-rf".to_string()],
                target: None,
                debug: false,
                overwrite: false,
            }),
            ""
        ),
        Err(BmError::Usage(_))
    ));
    assert!(matches!(
        app_bm::validate(
            &BmAction::Quickfix(QuickfixAction::Apply {
                files: vec!["/data/local/tmp/a b.hqf".to_string()],
                target: None,
                debug: false,
                overwrite: false,
            }),
            ""
        ),
        Err(BmError::Usage(_))
    ));
    // An overlay leaf still validates its bundle because it names one with `-b`.
    assert!(matches!(
        app_bm::validate(
            &BmAction::DumpOverlay {
                module: None,
                target_module: None
            },
            "--all"
        ),
        Err(BmError::Usage(_))
    ));
}

#[test]
fn compile_takes_its_verdict_from_the_aot_success_line() {
    for (reset, text) in [
        (false, b"compile AOT success.\n".as_slice()),
        (true, b"reset AOT success.\n".as_slice()),
    ] {
        let daemon = FakeDaemon::start(move |io| {
            let (channel, command) = shell_call(io);
            assert!(command.contains("'compile'"), "{command}");
            shell_reply(io, channel, &command, text, 0);
        });
        let mut conn = daemon.connect();
        let run = app_bm::run(
            &mut conn,
            &BmAction::Compile {
                mode: if reset {
                    None
                } else {
                    Some("partial".to_string())
                },
                reset,
                all: false,
            },
            "com.example.demo",
            None,
            IDLE,
        )
        .expect("compile reports success");
        assert_eq!(run.action, "compile");
    }
}

#[test]
fn a_failed_compile_is_a_remote_error_even_with_exit_zero() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"error: compile AOT:\n\tcom.example.demo: nope\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::Compile {
            mode: Some("full".to_string()),
            reset: false,
            all: false,
        },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Remote(text)) => assert!(text.contains("compile AOT"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn copy_ap_accepts_the_tab_prefixed_copy_result_and_reports_a_silent_decline() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'copy-ap'"), "{command}");
        assert!(command.contains("'-a'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"\tcom.example.demo\n\tcom.example.two\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(&mut conn, &BmAction::CopyAp { all: true }, "", None, IDLE)
        .expect("copy-ap lists what it copied");
    assert!(run.output.contains("com.example.demo"));
    drop(conn);

    // Measured shape on a user-mode, non-developer device: the tool declines and prints nothing.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::CopyAp { all: false },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Remote(text)) => assert!(text.contains("no success line"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn dump_shared_is_read_only_and_its_bundle_form_sends_minus_n() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'dump-shared'"), "{command}");
        assert!(command.contains("'-n' 'com.example.demo'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            br#"{"name":"com.example.demo","versionCode":1,"sharedLibraries":[]}"#,
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::DumpShared { all: false },
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("dump-shared prints the library record");
    assert!(run.output.contains("sharedLibraries"));
    assert!(BmAction::DumpShared { all: true }.is_read_only());
}

#[test]
fn dump_overlay_reports_the_overlay_block_and_the_unsupported_feature() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'dump-overlay'"), "{command}");
        assert!(command.contains("'-b' 'com.example.demo'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"overlay info is:\n{\"overlayModuleInfos\":[]}\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::DumpOverlay {
            module: None,
            target_module: None,
        },
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("dump-overlay prints the overlay block");
    assert!(run.output.contains("overlayModuleInfos"));
    assert!(BmAction::DumpOverlay {
        module: None,
        target_module: None
    }
    .is_read_only());
    drop(conn);

    // A ROM built without `BUNDLE_FRAMEWORK_OVERLAY_INSTALLATION` answers this sentence.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"feature is not supported.\n", 0);
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::DumpOverlay {
            module: None,
            target_module: None,
        },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Unsupported(text)) => assert!(text.contains("not supported"), "{text}"),
        other => panic!("expected an unsupported error, got {other:?}"),
    }
}

#[test]
fn dump_target_overlay_reports_its_own_marker() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'dump-target-overlay'"), "{command}");
        shell_reply(io, channel, &command, b"target overlay info is:\n{}\n", 0);
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::DumpTargetOverlay {
            module: Some("entry".to_string()),
        },
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("dump-target-overlay prints its block");
    assert!(run.output.contains("target overlay info"));
    assert!(
        BmAction::DumpTargetOverlay { module: None }.is_read_only(),
        "a dump leaf never writes"
    );
}

#[test]
fn quickfix_query_remove_and_apply_each_need_their_own_answer() {
    use super::app_bm::QuickfixAction;
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'quickfix'"), "{command}");
        assert!(
            command.contains("'-q' '-b' 'com.example.demo'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"ApplicationQuickFixInfo:\n  bundleName: com.example.demo\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::Quickfix(QuickfixAction::Query),
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("quickfix -q prints the applied patch");
    assert!(run.output.contains("ApplicationQuickFixInfo"));
    assert!(BmAction::Quickfix(QuickfixAction::Query).is_read_only());
    drop(conn);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-r' '-b' 'com.example.demo'"),
            "{command}"
        );
        shell_reply(io, channel, &command, b"delete quick fix successfully\n", 0);
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::Quickfix(QuickfixAction::Remove),
        "com.example.demo",
        None,
        IDLE,
    )
    .expect("quickfix -r deletes the patch");
    assert!(run.output.contains("successfully"));
    drop(conn);

    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-a' '-f' '/data/local/tmp/a.hqf'"),
            "{command}"
        );
        assert!(command.contains("'-o'"), "{command}");
        shell_reply(io, channel, &command, b"apply quickfix succeed.\n", 0);
    });
    let mut conn = daemon.connect();
    let run = app_bm::run(
        &mut conn,
        &BmAction::Quickfix(QuickfixAction::Apply {
            files: vec!["/data/local/tmp/a.hqf".to_string()],
            target: None,
            debug: false,
            overwrite: true,
        }),
        "",
        None,
        IDLE,
    )
    .expect("quickfix -a applies the patch");
    assert!(run.output.contains("succeed"));
}

#[test]
fn a_quickfix_errno_answer_is_a_remote_error() {
    use super::app_bm::QuickfixAction;
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"apply quickfix failed with errno: 9568266.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::Quickfix(QuickfixAction::Apply {
            files: vec!["/data/local/tmp/a.hqf".to_string()],
            target: None,
            debug: false,
            overwrite: false,
        }),
        "",
        None,
        IDLE,
    ) {
        Err(BmError::Remote(text)) => assert!(text.contains("9568266"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn a_subcommand_this_rom_lacks_is_reported_as_unsupported_with_the_device_line() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"bm: 'compile' is not a valid bm command. See 'bm help'.\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match app_bm::run(
        &mut conn,
        &BmAction::Compile {
            mode: Some("partial".to_string()),
            reset: false,
            all: false,
        },
        "com.example.demo",
        None,
        IDLE,
    ) {
        Err(BmError::Unsupported(text)) => {
            assert!(text.contains("not a valid bm command"), "{text}")
        }
        other => panic!("expected an unsupported error, got {other:?}"),
    }
}

#[test]
fn the_argv_survives_the_shell_wrapper_token_by_token() {
    // The wrapper quotes each element; the tool must see the arguments the device documents.
    use super::app_bm::QuickfixAction;
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        for token in [
            "'bm'",
            "'quickfix'",
            "'-a'",
            "'-f'",
            "'/data/local/tmp/one.hqf'",
            "'/data/local/tmp/two.hqf'",
            "'-t'",
            "'/data/local/tmp/target'",
        ] {
            assert!(command.contains(token), "{token} missing from {command}");
        }
        shell_reply(io, channel, &command, b"apply quickfix succeed.\n", 0);
    });
    let mut conn = daemon.connect();
    app_bm::run(
        &mut conn,
        &BmAction::Quickfix(QuickfixAction::Apply {
            files: vec![
                "/data/local/tmp/one.hqf".to_string(),
                "/data/local/tmp/two.hqf".to_string(),
            ],
            target: Some("/data/local/tmp/target".to_string()),
            debug: false,
            overwrite: false,
        }),
        "",
        None,
        IDLE,
    )
    .expect("the device sees the documented argv");
}
