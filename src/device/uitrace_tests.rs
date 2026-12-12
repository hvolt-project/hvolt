//! `device ui dump` / `device trace record` tests: the daemon is scripted for the shell call and
//! the file pull, and the failure mappings keep the device's own text.

use std::path::PathBuf;
use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{
    put_str, put_uint, CMD_FILE_BEGIN, CMD_FILE_CHECK, CMD_FILE_DATA, CMD_FILE_FINISH,
    CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO, CMD_KERNEL_ECHO_RAW,
    CMD_UNITY_EXECUTE, FILE_PACKAGE_HEAD,
};
use super::trace::{self, TraceError, TraceRequest};
use super::ui::{self, UiError, UiTarget};

const IDLE: Duration = Duration::from_secs(5);
const MSG_FAIL: u8 = 0;

const LAYOUT: &str = r#"{"attributes":{"type":"root","bounds":"[0,0][1080,1920]","text":""},"children":[{"attributes":{"type":"button","bounds":"[10,20][100,60]","text":"OK"},"children":[]},{"attributes":{"type":"column","bounds":"[0,60][1080,400]","text":""},"children":[{"attributes":{"type":"text","bounds":"[20,80][200,110]","text":"hi"},"children":[]}]}]}"#;
const TRACE: &[u8] = b"# tracer: nop\n#  _-----=> irqs-off\n  <idle>-0 [000] d..2 123.456789: sched_switch: prev_comm=swapper/0\n";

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

fn config(size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, size);
    put_str(&mut out, 6, "payload.bin");
    out
}

fn data_frame(index: u64, chunk: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_uint(&mut out, 1, index);
    put_uint(&mut out, 2, 0);
    put_uint(&mut out, 3, chunk.len() as u64);
    put_uint(&mut out, 4, chunk.len() as u64);
    out.resize(FILE_PACKAGE_HEAD, 0);
    out.extend_from_slice(chunk);
    out
}

fn serve_pull(io: &mut FrameIo, bytes: &[u8], refuse: bool) {
    let (init, _) = io.recv();
    assert_eq!(init.command_flag, CMD_FILE_INIT);
    let channel = init.channel_id;
    if refuse {
        let mut failure = vec![MSG_FAIL];
        failure.extend_from_slice(b"Error opening file: Permission denied");
        io.send(channel, CMD_KERNEL_ECHO, &failure);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
        return;
    }
    io.send(channel, CMD_FILE_CHECK, &config(bytes.len() as u64));
    let (begin, _) = io.recv();
    assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
    io.send(channel, CMD_FILE_DATA, &data_frame(0, bytes));
    let (finish, payload) = io.recv();
    assert_eq!(finish.command_flag, CMD_FILE_FINISH);
    assert_eq!(payload, vec![1]);
    io.send(channel, CMD_FILE_FINISH, &[0]);
    io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    let (close, _) = io.recv();
    assert_eq!(close.command_flag, CMD_KERNEL_CHANNEL_CLOSE);
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let path = base.join("device-tests").join(format!(
            "{tag}-{}-{:08x}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&path).expect("create test directory");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn sha_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn ui_dump_writes_the_raw_export_and_summarises_the_same_bytes() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("uitest"), "{command}");
        assert!(command.contains("dumpLayout"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"DumpLayout saved to:/data/local/tmp/hvolt-ui-123.json",
            0,
        );
        serve_pull(io, LAYOUT.as_bytes(), false);
        let (cleanup, command) = shell_call(io);
        assert!(
            command.contains("'rm'") && command.contains("'-f'"),
            "{command}"
        );
        shell_reply(io, cleanup, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("ui-dump");
    let out = scratch.file("layout.json");
    let dump = ui::dump(&mut conn, "/data/local/tmp/hvolt-ui-123.json", &out, IDLE).expect("dump");
    assert_eq!(dump.bytes, LAYOUT.len() as u64);
    assert_eq!(dump.sha256, sha_of(LAYOUT.as_bytes()));
    assert_eq!(dump.summary.node_count, 4);
    assert_eq!(dump.summary.depth, 2);
    assert_eq!(dump.summary.root_type.as_deref(), Some("root"));
    assert_eq!(
        dump.summary.types,
        vec![
            ("button".to_string(), 1),
            ("column".to_string(), 1),
            ("root".to_string(), 1),
            ("text".to_string(), 1),
        ]
    );
    assert_eq!(std::fs::read(&out).expect("raw file"), LAYOUT.as_bytes());
    assert!(!dump.summary.truncated);
}

#[test]
fn ui_dump_permission_failure_keeps_the_device_text_and_writes_nothing() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Permission denied by system\n", 1);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("ui-perm");
    let out = scratch.file("layout.json");
    match ui::dump(&mut conn, "/data/local/tmp/x.json", &out, IDLE) {
        Err(UiError::Permission(text)) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected a permission error, got {other:?}"),
    }
    assert!(!out.exists());
}

#[test]
fn ui_dump_without_the_tool_reports_the_device_message() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"sh: uitest: inaccessible or not found\n",
            127,
        );
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("ui-missing");
    let out = scratch.file("layout.json");
    match ui::dump(&mut conn, "/data/local/tmp/x.json", &out, IDLE) {
        Err(UiError::Remote(text)) => assert!(text.contains("inaccessible"), "{text}"),
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[test]
fn trace_record_writes_the_file_manifest_and_matching_digests() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'hitrace'"), "{command}");
        assert!(
            command.contains("'-t'") && command.contains("'2'"),
            "{command}"
        );
        assert!(
            command.contains("'-b'") && command.contains("'4096'"),
            "{command}"
        );
        assert!(command.contains("'sched'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"capture done, start to read trace.\ntrace read done, output: /data/local/tmp/hvolt.ftrace\nTraceFinish done.\n",
            0,
        );
        serve_pull(io, TRACE, false);
        let (cleanup, command) = shell_call(io);
        assert!(
            command.contains("'rm'") && command.contains("'-f'"),
            "{command}"
        );
        shell_reply(io, cleanup, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("trace-ok");
    let out = scratch.file("t.ftrace");
    let request = TraceRequest::new(Some("sched"), Some(2), Some(4096)).expect("request");
    let record = trace::record(
        &mut conn,
        &request,
        "/data/local/tmp/hvolt.ftrace",
        &out,
        trace::idle_for(2),
    )
    .expect("record");
    assert_eq!(record.bytes, TRACE.len() as u64);
    assert_eq!(record.sha256, sha_of(TRACE));
    assert_eq!(std::fs::read(&out).expect("trace file"), TRACE);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record.manifest_path).expect("manifest"))
            .expect("manifest json");
    assert_eq!(manifest["schema"], "hvolt.trace/v1");
    assert_eq!(manifest["bytes"], TRACE.len());
    assert_eq!(manifest["sha256"], record.sha256);
    assert_eq!(manifest["categories"][0], "sched");
    assert_eq!(manifest["duration_s"], 2);
    assert_eq!(manifest["buffer_kb"], 4096);
    assert_eq!(manifest["truncated"], false);
    assert_eq!(
        manifest["command"],
        serde_json::json!([
            "hitrace",
            "-t",
            "2",
            "-b",
            "4096",
            "-o",
            "/data/local/tmp/hvolt.ftrace",
            "sched"
        ])
    );
    assert_eq!(
        record.manifest_sha256,
        sha_of(&std::fs::read(&record.manifest_path).expect("bytes"))
    );
}

#[test]
fn trace_refuses_categories_and_limits_it_cannot_honour() {
    assert!(matches!(
        TraceRequest::new(Some("sched,no good"), None, None),
        Err(TraceError::Usage(_))
    ));
    assert!(matches!(
        TraceRequest::new(Some(""), None, None),
        Err(TraceError::Usage(_))
    ));
    assert!(matches!(
        TraceRequest::new(Some("sched"), Some(61), None),
        Err(TraceError::Usage(_))
    ));
    assert!(matches!(
        TraceRequest::new(Some("sched"), Some(0), None),
        Err(TraceError::Usage(_))
    ));
    assert!(matches!(
        TraceRequest::new(Some("sched"), None, Some(10)),
        Err(TraceError::Usage(_))
    ));
    let ok = TraceRequest::new(Some("sched, freq"), Some(5), Some(2048)).expect("valid");
    assert_eq!(ok.categories, vec!["sched".to_string(), "freq".to_string()]);
}

#[test]
fn trace_permission_failure_is_not_disguised_as_a_capture() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"hitrace: not permitted\n", 1);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("trace-perm");
    let out = scratch.file("t.ftrace");
    let request = TraceRequest::new(Some("sched"), Some(1), None).expect("request");
    match trace::record(
        &mut conn,
        &request,
        "/data/local/tmp/hvolt.ftrace",
        &out,
        trace::idle_for(1),
    ) {
        Err(TraceError::Permission(text)) => assert!(text.contains("not permitted"), "{text}"),
        other => panic!("expected a permission error, got {other:?}"),
    }
    assert!(!out.exists());
    assert!(!PathBuf::from(format!("{}.manifest.json", out.display())).exists());
}

#[test]
fn trace_pull_failure_leaves_no_manifest() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"TraceFinish done.\n", 0);
        serve_pull(io, TRACE, true);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("trace-pull");
    let out = scratch.file("t.ftrace");
    let request = TraceRequest::new(Some("sched"), Some(1), None).expect("request");
    match trace::record(
        &mut conn,
        &request,
        "/data/local/tmp/hvolt.ftrace",
        &out,
        trace::idle_for(1),
    ) {
        Err(TraceError::Permission(text)) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected the pull failure, got {other:?}"),
    }
    assert!(!out.exists());
    assert!(!PathBuf::from(format!("{}.manifest.json", out.display())).exists());
}

// ── DEV-14: hitrace switches are passed through as argv, defaults stay byte-identical ────────

#[test]
fn default_trace_argv_is_unchanged_and_carries_no_format_switch() {
    let request = TraceRequest::new(Some("sched"), Some(2), Some(4096)).expect("request");
    let argv = request.argv("/data/local/tmp/hvt.ftrace");
    assert_eq!(
        argv,
        vec![
            "hitrace",
            "-t",
            "2",
            "-b",
            "4096",
            "-o",
            "/data/local/tmp/hvt.ftrace",
            "sched"
        ]
    );
    assert!(!argv
        .iter()
        .any(|token| token == "--text" || token == "--raw"));
}

#[test]
fn trace_options_are_passed_through_in_hitrace_order() {
    use super::trace::{TraceFormat, TraceOptions};
    let options = TraceOptions {
        format: Some(TraceFormat::Text),
        trace_clock: Some("boot".to_string()),
        file_size_kb: Some(1024),
        total_size_kb: Some(2048),
        overwrite: true,
        record: true,
        start_bgsrv: true,
        ..TraceOptions::default()
    };
    let request = TraceRequest::new_with_options(Some("sched,freq"), Some(1), Some(512), options)
        .expect("request");
    let argv = request.argv("/data/local/tmp/hvt.ftrace");
    assert_eq!(
        argv,
        vec![
            "hitrace",
            "-t",
            "1",
            "-b",
            "512",
            "--text",
            "--trace_clock",
            "boot",
            "--file_size",
            "1024",
            "--total_size",
            "2048",
            "--overwrite",
            "--record",
            "--start_bgsrv",
            "-o",
            "/data/local/tmp/hvt.ftrace",
            "sched",
            "freq"
        ]
    );
    let raw = TraceRequest::new_with_options(
        Some("sched"),
        Some(1),
        Some(512),
        TraceOptions {
            format: Some(TraceFormat::Raw),
            ..TraceOptions::default()
        },
    )
    .expect("raw request");
    assert!(raw.argv("/x").contains(&"--raw".to_string()));
}

#[test]
fn trace_options_are_validated_before_any_device_call() {
    use super::trace::TraceOptions;
    assert!(matches!(
        TraceRequest::new_with_options(
            Some("sched"),
            Some(1),
            Some(512),
            TraceOptions {
                trace_clock: Some("bogus".to_string()),
                ..TraceOptions::default()
            }
        ),
        Err(TraceError::Usage(_))
    ));
    assert!(matches!(
        TraceRequest::new_with_options(
            Some("sched"),
            Some(1),
            Some(512),
            TraceOptions {
                file_size_kb: Some(0),
                ..TraceOptions::default()
            }
        ),
        Err(TraceError::Usage(_))
    ));
}

#[test]
fn the_category_catalogue_parses_the_device_listing_and_level() {
    use super::trace::{parse_categories, parse_level};
    let listing = "2026/12/10 20:31:09 hitrace enter, running_state is SHOW_LIST_CATEGORY\n\
                   tagName:   description:\n\
                   ability - Ability Manager Service\n\
                   accesscontrol - Access Control Module\n\
                   sched - Scheduling\n";
    let categories = parse_categories(listing);
    assert_eq!(categories.len(), 3);
    assert_eq!(categories[0].tag, "ability");
    assert_eq!(categories[0].description, "Ability Manager Service");
    assert_eq!(categories[2].tag, "sched");
    assert_eq!(
        parse_level("2026/12/10 20:31:10 the current trace level threshold is Info"),
        Some("Info".to_string())
    );
    assert_eq!(parse_level("nothing here"), None);
}

#[test]
fn trace_list_asks_for_the_catalogue_and_the_level_in_two_readonly_calls() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'hitrace'") && command.contains("'-l'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"tagName:   description:\nability - Ability Manager Service\nsched - Scheduling\n",
            0,
        );
        let (channel, command) = shell_call(io);
        assert!(command.contains("'--get_level'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"2026/12/10 20:31:10 the current trace level threshold is Info\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let catalog = trace::list_categories(&mut conn, IDLE).expect("catalogue");
    assert_eq!(catalog.categories.len(), 2);
    assert_eq!(catalog.categories[1].tag, "sched");
    assert_eq!(catalog.level.as_deref(), Some("Info"));
}

#[test]
fn compress_and_the_bgsrv_transitions_are_passed_through() {
    use super::trace::TraceOptions;
    let compress = TraceOptions {
        compress: true,
        ..TraceOptions::default()
    };
    let request =
        TraceRequest::new_with_options(Some("sched"), Some(1), Some(512), compress).expect("req");
    let argv = request.argv("/x");
    assert!(argv.contains(&"-z".to_string()), "{argv:?}");
    // `-z` sits with the other switches, before the output path and the categories.
    let z = argv.iter().position(|arg| arg == "-z").expect("-z");
    let o = argv.iter().position(|arg| arg == "-o").expect("-o");
    assert!(z < o, "{argv:?}");

    for (options, flag) in [
        (
            TraceOptions {
                dump_bgsrv: true,
                ..TraceOptions::default()
            },
            "--dump_bgsrv",
        ),
        (
            TraceOptions {
                stop_bgsrv: true,
                ..TraceOptions::default()
            },
            "--stop_bgsrv",
        ),
    ] {
        let request = TraceRequest::new_with_options(Some("sched"), Some(1), Some(512), options)
            .expect("req");
        assert!(
            request.argv("/x").contains(&flag.to_string()),
            "{flag} missing"
        );
    }
    // Two service transitions at once are refused before any device call.
    let error = TraceRequest::new_with_options(
        Some("sched"),
        Some(1),
        Some(512),
        TraceOptions {
            start_bgsrv: true,
            stop_bgsrv: true,
            ..TraceOptions::default()
        },
    );
    assert!(matches!(error, Err(TraceError::Usage(_))), "{error:?}");
}

#[test]
fn trace_level_is_refused_with_the_system_parameter_reason() {
    // hitrace's own help says `--trace_level` sets `persist.hitrace.level.threshold`: a system
    // parameter, not a capture option. hvolt refuses it explicitly instead of forwarding it.
    let error = TraceRequest::new_with_options(
        Some("sched"),
        Some(1),
        Some(512),
        super::trace::TraceOptions {
            trace_level: Some("Info".to_string()),
            ..super::trace::TraceOptions::default()
        },
    )
    .expect_err("refused");
    match error {
        TraceError::Refused(text) => {
            assert!(text.contains("persist.hitrace.level.threshold"), "{text}");
            assert!(
                text.contains("--get_level"),
                "the read-only alternative is named: {text}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // The documented level names are validated before the refusal message.
    let invalid = TraceRequest::new_with_options(
        Some("sched"),
        Some(1),
        Some(512),
        super::trace::TraceOptions {
            trace_level: Some("verbose".to_string()),
            ..super::trace::TraceOptions::default()
        },
    );
    match invalid {
        Err(TraceError::Usage(text)) => assert!(text.contains("--trace-level"), "{text}"),
        other => panic!("expected usage, got {other:?}"),
    }
}

#[test]
fn ui_dump_targets_the_window_it_is_given() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-w'") && command.contains("'1219'"),
            "the window id never reached uitest: {command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"DumpLayout saved to:/data/local/tmp/hvolt-ui-123.json",
            0,
        );
        serve_pull(io, LAYOUT.as_bytes(), false);
        let (cleanup, command) = shell_call(io);
        shell_reply(io, cleanup, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("ui-window");
    let out = scratch.file("layout.json");
    let target = UiTarget {
        bundle: None,
        window: Some("1219".to_string()),
    };
    let dump = ui::dump_targeted(
        &mut conn,
        "/data/local/tmp/hvolt-ui-123.json",
        &out,
        IDLE,
        &target,
    )
    .expect("dump");
    assert_eq!(dump.summary.node_count, 4);
}

#[test]
fn a_dump_target_names_one_window_or_the_focus() {
    let focused = UiTarget::default();
    assert!(focused.is_focused());
    assert!(focused.argv().expect("argv").is_empty());
    let by_window = UiTarget {
        bundle: None,
        window: Some("1219".to_string()),
    };
    assert_eq!(
        by_window.argv().expect("argv"),
        vec!["-w".to_string(), "1219".to_string()]
    );
    let by_bundle = UiTarget {
        bundle: Some("com.example.native_demo".to_string()),
        window: None,
    };
    assert!(!by_bundle.is_focused());
    assert_eq!(
        by_bundle.argv().expect("argv"),
        vec!["-b".to_string(), "com.example.native_demo".to_string()]
    );
    let both = UiTarget {
        bundle: Some("com.example.native_demo".to_string()),
        window: Some("1219".to_string()),
    };
    assert!(both.argv().is_err(), "one dump reads one window");
    let empty = UiTarget {
        bundle: Some(String::new()),
        window: None,
    };
    assert!(empty.argv().is_err());
}
