//! Protocol tests for `device log` and `device fault`, driven by a scripted fake daemon.
//!
//! The daemon side of every frame is spelled out, so a regression in either the command
//! sequence (which API is asked, in which order) or the parsing fails here, without a device.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::fault::{self, Backend, FaultError, FaultFilter, FaultTarget};
use super::hdc_proto::{
    put_str, put_uint, CMD_FILE_BEGIN, CMD_FILE_CHECK, CMD_FILE_DATA, CMD_FILE_FINISH,
    CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO, CMD_KERNEL_ECHO_RAW,
    CMD_UNITY_EXECUTE, FILE_PACKAGE_HEAD,
};
use super::log::{self, LogError, LogFilter};

const IDLE: Duration = Duration::from_secs(5);
/// The device-failure flag byte in an `ECHO` payload.
const MSG_FAIL: u8 = 0;

// ── helpers ──────────────────────────────────────────────────────────────────────────────────

/// The command a wrapped shell call carries, plus its channel.
fn shell_call(io: &mut FrameIo) -> (u32, String) {
    let (protect, payload) = io.recv();
    assert_eq!(protect.command_flag, CMD_UNITY_EXECUTE);
    assert_eq!(payload.last(), Some(&0), "the command is NUL-terminated");
    let command = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
    (protect.channel_id, command)
}

/// Answer the call on `channel` with `output` and a remote exit status.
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

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A test directory under the build tree (never `/tmp`), removed by [`Scratch::drop`].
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

    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.path)
            .expect("read test directory")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn part_name(path: &Path) -> String {
    format!(
        ".{}.{}.part",
        path.file_name().unwrap().to_string_lossy(),
        std::process::id()
    )
}

// ── log ─────────────────────────────────────────────────────────────────────────────────────

const LOG_TEXT: &[u8] = b"10-10 09:17:51.607  1754 62558 I C04200/demo/WebConsole: hello from app
10-10 09:17:52.100  6348 6348 E A01B01/com.ohos.sceneboard/HOME: appIndex:0, body mentions com.example.demo
noise from the shell wrapper
";

#[test]
fn log_dump_keeps_raw_and_parses_the_documented_header() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("hilog"), "{command}");
        assert!(
            command.contains("'-z' '200'"),
            "a dump asks the device for its tail window: {command}"
        );
        assert!(
            !command.contains("'-x'"),
            "a dump must not drain the whole buffer: {command}"
        );
        shell_reply(io, channel, &command, LOG_TEXT, 0);
    });
    let mut conn = daemon.connect();
    let run = log::run(&mut conn, &LogFilter::default(), IDLE).expect("log run");
    assert_eq!(
        run.raw, LOG_TEXT,
        "the raw stream is preserved byte for byte"
    );
    assert_eq!(run.entries.len(), 3);
    let first = run.entries[0].event.as_ref().expect("first line parses");
    assert_eq!(first.ts, "10-10 09:17:51.607");
    assert_eq!(first.pid, Some(1754));
    assert_eq!(first.tid, Some(62558));
    assert_eq!(first.level, 'I');
    assert_eq!(first.domain, "C04200");
    assert_eq!(first.process, "demo");
    assert_eq!(first.tag, "WebConsole");
    assert_eq!(first.message, "hello from app");
    assert!(
        run.entries[2].event.is_none(),
        "unparsed text keeps its raw line and no event"
    );
}

#[test]
fn log_parses_the_two_segment_header_a_real_device_prints() {
    // Measured on device: `W C02C02/PARAM: …` has no process column, while app lines have
    // `A03f00/com.example.demo/Tag`. Both are log events; the process may legitimately be empty.
    let entry = log::parse_entry("12-08 21:09:54.264 55532 55532 W C02C02/PARAM: body text");
    let event = entry.event.expect("two-segment header parses");
    assert_eq!(event.domain, "C02C02");
    assert_eq!(event.process, "");
    assert_eq!(event.tag, "PARAM");
    assert_eq!(event.level, 'W');
    assert_eq!(event.pid, Some(55532));
    assert_eq!(event.message, "body text");
}

#[test]
fn log_filters_the_process_column_not_the_body() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("pidof"), "{command}");
        shell_reply(io, channel, &command, b"1754\n", 0);
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-P' '1754'"),
            "the pid narrows the device side: {command}"
        );
        shell_reply(io, channel, &command, LOG_TEXT, 0);
    });
    let mut conn = daemon.connect();
    let filter = LogFilter {
        bundle: Some("com.example.demo".to_string()),
        ..LogFilter::default()
    };
    let run = log::run(&mut conn, &filter, IDLE).expect("log run");
    assert_eq!(run.pid, Some(1754));
    assert_eq!(
        run.entries.len(),
        1,
        "the scene line mentions the bundle in its body and must not match"
    );
    assert!(run.entries[0].raw.contains("hello from app"));
}

#[test]
fn log_keyword_and_tail_filter_locally() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-z' '1'"),
            "the tail window is requested on the device: {command}"
        );
        assert!(
            !command.contains("'-e'"),
            "keywords are matched here; hilog -e cannot combine with -z: {command}"
        );
        shell_reply(io, channel, &command, LOG_TEXT, 0);
    });
    let mut conn = daemon.connect();
    let filter = LogFilter {
        keywords: vec!["hello".to_string()],
        tail: Some(1),
        ..LogFilter::default()
    };
    let run = log::run(&mut conn, &filter, IDLE).expect("log run");
    assert_eq!(run.entries.len(), 1);
    assert!(run.entries[0].raw.contains("hello from app"));
    assert_eq!(run.raw, LOG_TEXT, "the tail only trims the structured view");
}

#[test]
fn log_regex_filters_locally_because_the_device_cannot_combine_it_with_the_tail() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            !command.contains("'-e'"),
            "hilog -z N -e <expr> prints nothing on this ROM, so --regex stays local: {command}"
        );
        shell_reply(io, channel, &command, LOG_TEXT, 0);
    });
    let mut conn = daemon.connect();
    let filter = LogFilter {
        regex: Some("hello".to_string()),
        ..LogFilter::default()
    };
    let run = log::run(&mut conn, &filter, IDLE).expect("log run");
    assert_eq!(run.entries.len(), 1);
    assert!(run.entries[0].raw.contains("hello from app"));
    assert_eq!(
        run.raw, LOG_TEXT,
        "the raw stream is untouched by the filter"
    );

    // A malformed expression is a usage error before any device work.
    let filter = LogFilter {
        regex: Some("(unclosed".to_string()),
        ..LogFilter::default()
    };
    let daemon = FakeDaemon::start(|io| io.close());
    let mut conn = daemon.connect();
    match log::run(&mut conn, &filter, IDLE) {
        Err(crate::device::log::LogError::Usage(text)) => {
            assert!(text.contains("not a valid regular expression"), "{text}")
        }
        other => panic!("expected a usage error, got {other:?}"),
    }
}

#[test]
fn a_broken_channel_keeps_the_partial_run() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, _command) = shell_call(io);
        io.send(
            channel,
            CMD_KERNEL_ECHO_RAW,
            b"10-10 09:17:51.607  1754 62558 I C04200/demo/WebLog: kept\n",
        );
        io.close();
    });
    let mut conn = daemon.connect();
    match log::run(&mut conn, &LogFilter::default(), IDLE) {
        Err(crate::device::log::LogError::Truncated { run, message }) => {
            assert_eq!(run.entries.len(), 1);
            assert!(run.entries[0].raw.contains("kept"));
            assert!(!message.is_empty());
        }
        other => panic!("expected a truncated run, got {other:?}"),
    }
}

#[test]
fn crash_is_a_dump_and_a_follower_has_no_dash_x() {
    let filter = LogFilter {
        crash: true,
        ..LogFilter::default()
    };
    // The device cannot be trusted with `-e` (measured: `-x -e` truncates), so crash mode is a
    // bounded E-level dump and the FAULT marker is matched on this side.
    assert_eq!(
        log::hilog_argv(&filter, None),
        vec!["hilog", "-z", "200", "-L", "E"]
    );
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(!command.contains("'-e'"), "{command}");
        assert!(command.contains("'-L' 'E'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"10-10 09:17:51.607  1754 62558 E C04200/demo/FAULT: crash reason\n\
              10-10 09:17:51.700  1754 62558 E C04200/demo/WebLog: ordinary error\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let run = log::run(
        &mut conn,
        &LogFilter {
            crash: true,
            tail: Some(200),
            ..LogFilter::default()
        },
        IDLE,
    )
    .expect("crash dump");
    assert_eq!(
        run.entries.len(),
        1,
        "only the FAULT line is a crash record"
    );
    assert!(run.entries[0].raw.contains("crash reason"));
    let filter = LogFilter {
        levels: vec!['E'],
        ..LogFilter::default()
    };
    assert!(
        !log::hilog_follow_argv(&filter, Some(7)).contains(&"-x".to_string()),
        "a follower must not dump-and-exit"
    );
    assert!(log::hilog_follow_argv(&filter, Some(7)).contains(&"-P".to_string()));
}

// ── fault ───────────────────────────────────────────────────────────────────────────────────

const MODERN_TABLE: &str =
    "time                 foreground reason        record_id            process_name
2025-09-26 15:45:06  true       ThreadBlock6S 05233453489239878113 com.example.demo
2025-09-26 15:40:02  false      CppCrash      05233453489239878114 com.example.other
";

const LEGACY_LIST: &str = "Fault log list:
cppcrash-com.example.demo-20020022-20250926154006
jscrash-com.example.demo-20020022-20250926153000
";

#[test]
fn fault_probe_prefers_the_modern_api() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("-e") && command.contains("--list"),
            "{command}"
        );
        shell_reply(io, channel, &command, MODERN_TABLE.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        fault::probe(&mut conn, IDLE).expect("probe"),
        Backend::HidumperE
    );
}

#[test]
fn fault_probe_falls_back_to_the_service_when_the_option_is_unknown() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("hidumper"), "{command}");
        shell_reply(io, channel, &command, b"Unknown command.\n", 1);
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-s' '1201'") && command.contains("Faultlogger -l"),
            "{command}"
        );
        shell_reply(io, channel, &command, LEGACY_LIST.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    assert_eq!(
        fault::probe(&mut conn, IDLE).expect("probe"),
        Backend::FaultLoggerSa
    );
}

#[test]
fn fault_list_modern_parses_the_table() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, MODERN_TABLE.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let filter = FaultFilter {
        limit: Some(5),
        ..FaultFilter::default()
    };
    let records = fault::list(&mut conn, Backend::HidumperE, &filter, IDLE).expect("list");
    assert_eq!(records.len(), 2);
    let record = &records[0];
    assert_eq!(record.record_id.as_deref(), Some("05233453489239878113"));
    assert_eq!(record.time.as_deref(), Some("2025-09-26 15:45:06"));
    assert_eq!(record.foreground, Some(true));
    assert_eq!(record.reason.as_deref(), Some("ThreadBlock6S"));
    assert_eq!(record.process.as_deref(), Some("com.example.demo"));
    assert!(
        record.name.is_none() && record.path.is_none(),
        "the table has no file name"
    );
}

#[test]
fn fault_list_legacy_parses_names_from_the_right() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, LEGACY_LIST.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let records = fault::list(
        &mut conn,
        Backend::FaultLoggerSa,
        &FaultFilter::default(),
        IDLE,
    )
    .expect("list");
    assert_eq!(records.len(), 2);
    let record = &records[0];
    assert_eq!(
        record.name.as_deref(),
        Some("cppcrash-com.example.demo-20020022-20250926154006")
    );
    assert_eq!(record.fault_type.as_deref(), Some("cppcrash"));
    assert_eq!(record.process.as_deref(), Some("com.example.demo"));
    assert_eq!(record.time.as_deref(), Some("2025-09-26 15:40:06"));
    assert_eq!(
        record.path.as_deref(),
        Some("/data/log/faultlog/faultlogger/cppcrash-com.example.demo-20020022-20250926154006")
    );
    assert!(record.record_id.is_none() && record.reason.is_none());
}

#[test]
fn fault_show_latest_reads_the_id_it_just_listed() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("--list"), "{command}");
        shell_reply(io, channel, &command, MODERN_TABLE.as_bytes(), 0);
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'--print' '05233453489239878113'"),
            "{command}"
        );
        shell_reply(io, channel, &command, b"thread blocked for 6s\n", 0);
    });
    let mut conn = daemon.connect();
    let (record, body) = fault::show(
        &mut conn,
        Backend::HidumperE,
        &FaultTarget::Latest,
        &FaultFilter::default(),
        IDLE,
    )
    .expect("show latest");
    assert_eq!(record.record_id.as_deref(), Some("05233453489239878113"));
    assert_eq!(body, "thread blocked for 6s\n");
}

#[test]
fn fault_show_never_asks_the_daemon_for_the_directory() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("Faultlogger -l"), "{command}");
        shell_reply(io, channel, &command, LEGACY_LIST.as_bytes(), 0);
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("cppcrash-com.example.demo-20020022-20250926154006"),
            "the dump names a record it just listed: {command}"
        );
        assert!(
            command.contains("Faultlogger -f"),
            "the dump accepts a record name, not a directory: {command}"
        );
        shell_reply(io, channel, &command, b"crash body\n", 0);
    });
    let mut conn = daemon.connect();
    let (record, body) = fault::show(
        &mut conn,
        Backend::FaultLoggerSa,
        &FaultTarget::Latest,
        &FaultFilter::default(),
        IDLE,
    )
    .expect("show latest");
    assert_eq!(
        record.name.as_deref(),
        Some("cppcrash-com.example.demo-20020022-20250926154006")
    );
    assert_eq!(body, "crash body\n");
}

#[test]
fn fault_export_pulls_the_exact_bytes_of_a_listed_name() {
    let bytes = b"full record body with binary tail \x00\x01\x02";
    let expected = sha256_hex(bytes);
    let daemon = FakeDaemon::start(move |io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, LEGACY_LIST.as_bytes(), 0);
        let (init, payload) = io.recv();
        assert_eq!(init.command_flag, CMD_FILE_INIT);
        let line = String::from_utf8_lossy(&payload[..payload.len() - 1]).into_owned();
        assert!(
            line.contains("cppcrash-com.example.demo-20020022-20250926154006"),
            "export names the listed record: {line}"
        );
        let channel = init.channel_id;
        io.send(channel, CMD_FILE_CHECK, &config(bytes.len() as u64));
        let (begin, _) = io.recv();
        assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
        io.send(channel, CMD_FILE_DATA, &data_frame(0, bytes));
        let (finish, payload) = io.recv();
        assert_eq!(finish.command_flag, CMD_FILE_FINISH);
        assert_eq!(payload, vec![1]);
        io.send(channel, CMD_FILE_FINISH, &[0]);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
    });
    let scratch = Scratch::new("fault-export");
    let local = scratch.file("crash.log");
    let mut conn = daemon.connect();
    let report = fault::export(
        &mut conn,
        Backend::FaultLoggerSa,
        &FaultTarget::Latest,
        &FaultFilter::default(),
        &local,
        IDLE,
    )
    .expect("export");
    assert_eq!(report.bytes_from, "file-pull");
    assert_eq!(report.bytes, bytes.len() as u64);
    assert_eq!(report.sha256, expected);
    assert_eq!(std::fs::read(&local).expect("read export"), bytes);
    assert_eq!(
        scratch.entries(),
        vec!["crash.log".to_string()],
        "no part file is left"
    );
}

#[test]
fn fault_export_falls_back_to_the_dump_text_when_the_pull_is_refused() {
    let body = "record text the service printed\n";
    let daemon = FakeDaemon::start(move |io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, LEGACY_LIST.as_bytes(), 0);
        let (init, _) = io.recv();
        assert_eq!(init.command_flag, CMD_FILE_INIT);
        let channel = init.channel_id;
        let mut failure = vec![MSG_FAIL];
        failure.extend_from_slice(b"Error opening file: Permission denied");
        io.send(channel, CMD_KERNEL_ECHO, &failure);
        io.send(channel, CMD_KERNEL_CHANNEL_CLOSE, &[1]);
        let (channel, command) = shell_call(io);
        assert!(command.contains("Faultlogger -f cppcrash"), "{command}");
        shell_reply(io, channel, &command, body.as_bytes(), 0);
    });
    let scratch = Scratch::new("fault-export-fallback");
    let local = scratch.file("crash.log");
    let mut conn = daemon.connect();
    let report = fault::export(
        &mut conn,
        Backend::FaultLoggerSa,
        &FaultTarget::Latest,
        &FaultFilter::default(),
        &local,
        IDLE,
    )
    .expect("export falls back");
    assert_eq!(report.bytes_from, "hidumper-print");
    assert_eq!(report.sha256, sha256_hex(body.as_bytes()));
    assert_eq!(std::fs::read(&local).expect("read export"), body.as_bytes());
    assert_eq!(
        scratch.entries(),
        vec!["crash.log".to_string()],
        "the refused pull leaves no part file"
    );
}

#[test]
fn fault_permission_is_its_own_verdict() {
    let daemon = FakeDaemon::start(|io| {
        // One call: a permission refusal is a verdict, not evidence that the legacy API exists.
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"dump operation is not permitted.\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    match fault::probe(&mut conn, IDLE) {
        Err(FaultError::Permission(text)) => assert!(text.contains("not permitted"), "{text}"),
        other => panic!("expected a permission verdict, got {other:?}"),
    }
}

#[test]
fn fault_empty_device_is_an_empty_list_not_an_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"no records found.\n", 0);
    });
    let mut conn = daemon.connect();
    let records =
        fault::list(&mut conn, Backend::HidumperE, &FaultFilter::default(), IDLE).expect("list");
    assert!(records.is_empty());
}

#[test]
fn fault_record_name_requires_the_documented_shape() {
    assert!(
        fault::parse_record_name("cppcrash-com.example.demo-20020022-20250926154006").is_some()
    );
    assert!(fault::parse_record_name("not-a-record").is_none());
    assert!(fault::parse_record_name("cppcrash-com.example.demo-abc-20250926154006").is_none());
    assert!(fault::parse_record_name("cppcrash-com.example.demo-20020022-2025092615400").is_none());
}

#[test]
fn fault_modern_row_reads_the_capitalised_flag_a_real_device_prints() {
    // Measured on device: the table spells the flag `True`/`False`, not `true`/`false`.
    let text = "time                       foreground        reason               record_id                   process_name
2026-12-05 16:03:13        True              CppCrash             00854818552471460253        com.example.mot_demo
2026-12-04 18:08:26        False             CppCrash             13886954496934419016        com.example.mot_demo
";
    let records = fault::parse_modern_list(text);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].foreground, Some(true));
    assert_eq!(records[1].foreground, Some(false));
    assert_eq!(
        records[0].record_id.as_deref(),
        Some("00854818552471460253")
    );
    assert_eq!(records[0].process.as_deref(), Some("com.example.mot_demo"));
}

#[test]
fn fault_modern_row_needs_a_numeric_id_and_a_clock() {
    let text = "time foreground reason record_id process_name
2025-09-26 15:45:06 true ThreadBlock6S abc com.example.demo
2025-09-26 15:45:06 true ThreadBlock6S 52 com.example.demo
";
    assert_eq!(fault::parse_modern_list(text).len(), 1);
}

#[test]
fn part_file_naming_is_hidden_and_per_process() {
    // The atomic writer stages under a hidden sibling; nothing about the target name leaks into
    // a shared fixed name (the old `hvolt-faultlog` bug).
    let name = part_name(Path::new("/x/y/crash.log"));
    assert!(name.starts_with(".crash.log."), "{name}");
    assert!(name.ends_with(".part"), "{name}");
}

// ── DEV-06/12: the documented hilog switch surface ───────────────────────────────────────────

use super::log::{FlushControl, LogExtra, LogMode, StreamMode};

fn extended_filter() -> Result<LogFilter, String> {
    LogFilter::from_cli(
        Some("I"),
        None,
        Some("WebLog"),
        Some("C04200"),
        Some(7),
        &[],
        false,
        Some(5),
        LogExtra {
            log_type: Some("app".to_string()),
            regex: Some("hello|world".to_string()),
            format: Some("wrap".to_string()),
            ..LogExtra::default()
        },
    )
}

#[test]
fn hilog_extended_switches_land_in_the_documented_order() {
    let filter = extended_filter().expect("valid filter");
    assert_eq!(
        log::hilog_argv(&filter, filter.pid),
        vec![
            "hilog", "-z", "5", "-t", "app", "-L", "I", "-D", "C04200", "-T", "WebLog", "-P", "7",
            // `--regex` is matched here (hilog -e cannot combine with the -z window), so it is
            // deliberately absent from the device argv.
            "-v", "wrap",
        ]
    );
    assert_eq!(filter.mode(), LogMode::Dump);
    assert!(
        filter.control_argv().is_none(),
        "a dump is not a management command"
    );
}

#[test]
fn log_management_modes_validate_their_documented_combinations() {
    let base = || LogExtra::default();
    // Clearing a buffer while asking for a level filter is refused: it would be silently ignored.
    assert!(LogFilter::from_cli(
        Some("I"),
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            clear: true,
            ..base()
        }
    )
    .is_err());
    // One management mode at most.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            clear: true,
            baselevel: Some("E".to_string()),
            ..base()
        }
    )
    .is_err());
    // A write task manages files, not reads.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        Some(10),
        LogExtra {
            flush: Some(FlushControl::Query),
            ..base()
        }
    )
    .is_err());
    // The file switches belong to `start`.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            flush: Some(FlushControl::Query),
            file: Some("x".to_string()),
            ..base()
        }
    )
    .is_err());
    // `--persist` persists a base level, so it needs one.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            persist: true,
            ..base()
        }
    )
    .is_err());
    // A crash dump already carries `-e FAULT`; a second expression would drop one of them.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        true,
        None,
        LogExtra {
            regex: Some("boom".to_string()),
            ..base()
        }
    )
    .is_err());
    // The documented enumerations are enforced, not passed through.
    for extra in [
        LogExtra {
            log_type: Some("system".to_string()),
            ..base()
        },
        LogExtra {
            format: Some("verbose".to_string()),
            ..base()
        },
        LogExtra {
            regex: Some("  ".to_string()),
            ..base()
        },
        LogExtra {
            baselevel: Some("Z".to_string()),
            ..base()
        },
        LogExtra {
            flush: Some(FlushControl::Start),
            length: Some("32KB".to_string()),
            ..base()
        },
    ] {
        assert!(
            LogFilter::from_cli(None, None, None, None, None, &[], false, None, extra).is_err()
        );
    }
    // A pid filter cannot read the process column once the header format is replaced.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        Some(7),
        &[],
        false,
        Some(10),
        LogExtra {
            format: Some("epoch".to_string()),
            ..base()
        }
    )
    .is_err());
    // …but a header-preserving format is allowed with a pid.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        Some(7),
        &[],
        false,
        Some(10),
        LogExtra {
            format: Some("long".to_string()),
            ..base()
        }
    )
    .is_ok());
}

#[test]
fn clear_write_task_and_baselevel_argv_match_the_documented_forms() {
    let clear = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            clear: true,
            log_type: Some("kmsg".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("clear");
    assert_eq!(clear.mode(), LogMode::ClearBuffer);
    assert_eq!(
        clear.control_argv().expect("argv"),
        vec!["hilog", "-r", "-t", "kmsg"]
    );

    // The doc's own example: `hilog -w start -t kmsg -f kmsglog -l 2M -n 100 -m zlib`.
    let start = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            log_type: Some("kmsg".to_string()),
            flush: Some(FlushControl::Start),
            file: Some("kmsglog".to_string()),
            length: Some("2M".to_string()),
            number: Some(100),
            stream: Some(StreamMode::Zlib),
            jobid: Some(3),
            ..LogExtra::default()
        },
    )
    .expect("start");
    assert_eq!(start.mode(), LogMode::WriteTask);
    assert_eq!(
        start.control_argv().expect("argv"),
        vec![
            "hilog", "-w", "start", "-f", "kmsglog", "-l", "2M", "-n", "100", "-m", "zlib", "-j",
            "3", "-t", "kmsg",
        ]
    );

    let query = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            flush: Some(FlushControl::Query),
            ..LogExtra::default()
        },
    )
    .expect("query");
    assert_eq!(
        query.control_argv().expect("argv"),
        vec!["hilog", "-w", "query"]
    );
    // A management command has no window and no tail.
    assert!(query.tail.is_none());

    let persist = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            baselevel: Some("E".to_string()),
            persist: true,
            ..LogExtra::default()
        },
    )
    .expect("persist");
    assert_eq!(persist.mode(), LogMode::SetBaseLevel);
    assert_eq!(
        persist.control_argv().expect("argv"),
        vec!["hilog", "-b", "E", "--persist"]
    );
}

#[test]
fn hilog_size_arguments_are_bounded_like_the_device() {
    assert_eq!(log::parse_hilog_size("2M"), Ok(2 * 1024 * 1024));
    assert_eq!(log::parse_hilog_size("100KB"), Ok(100 * 1024));
    assert_eq!(log::parse_hilog_size("64KB"), Ok(64 * 1024));
    assert!(log::parse_hilog_size("63KB").is_err());
    assert!(log::parse_hilog_size("17M").is_err());
    assert!(log::parse_hilog_size("big").is_err());
}

#[test]
fn a_flushing_task_runs_one_hilog_call_and_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'hilog'") && command.contains("'-w'") && command.contains("'query'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"the flushing task is not started\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let filter = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            flush: Some(FlushControl::Query),
            ..LogExtra::default()
        },
    )
    .expect("filter");
    let run = log::run(&mut conn, &filter, IDLE).expect("flush query");
    assert_eq!(run.pid, None);
    assert_eq!(run.entries.len(), 1);
    assert_eq!(run.entries[0].raw, "the flushing task is not started");
}

// ── DEV-13F: the official `hidumper -e` bootstrap ────────────────────────────────────────────

#[test]
fn fault_probe_accepts_the_official_path_on_exit_zero_without_matching_a_header() {
    // API 22+ answered exit 0 with no records: that is "no records", not "no such option".
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'hidumper'") && command.contains("'--list'"),
            "{command}"
        );
        shell_reply(io, channel, &command, b"", 0);
    });
    let mut conn = daemon.connect();
    let choice = fault::probe_with_evidence(&mut conn, IDLE).expect("probe");
    assert_eq!(choice.backend, Backend::HidumperE);
    assert!(choice.exit_ok);
    assert!(choice.reason().contains("exited 0"), "{}", choice.reason());
    assert!(choice.probe_argv.iter().any(|arg| arg == "--list"));
}

#[test]
fn fault_probe_reports_an_unrelated_failure_instead_of_switching_apis() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"hidumper: internal error\n", 1);
        // No second call: guessing the legacy API would be a fabricated backend.
    });
    let mut conn = daemon.connect();
    match fault::probe(&mut conn, IDLE) {
        Err(FaultError::Remote(text)) => {
            assert!(text.contains("hidumper -e --list"), "{text}");
            assert!(text.contains("internal error"), "{text}");
        }
        other => panic!("expected a remote failure, got {other:?}"),
    }
}

#[test]
fn fault_missing_option_signals_are_the_documented_ones() {
    for text in [
        "Unknown command.",
        "Unrecognized option",
        "invalid option: -e",
    ] {
        assert!(fault::is_missing_option(text), "{text}");
    }
    for text in ["dump operation is not permitted", "no records found.", ""] {
        assert!(!fault::is_missing_option(text), "{text}");
    }
}

#[test]
fn fault_modern_list_argv_is_the_documented_order() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'-e' '--list' 'sceneboard' '-n' '5' '--since' '2025-09-26 12:42:05' '--until' '2025-09-26 15:45:07'"),
            "{command}"
        );
        shell_reply(io, channel, &command, MODERN_TABLE.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let filter = FaultFilter {
        process: Some("sceneboard".to_string()),
        since: Some("2025-09-26 12:42:05".to_string()),
        until: Some("2025-09-26 15:45:07".to_string()),
        limit: Some(5),
    };
    fault::list(&mut conn, Backend::HidumperE, &filter, IDLE).expect("list");
}

#[test]
fn buffer_stats_privacy_kmsg_and_flow_control_argv_match_the_documented_forms() {
    let query = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            buffer_query: true,
            log_type: Some("core".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("buffer query");
    assert_eq!(query.mode(), LogMode::QueryBuffer);
    assert_eq!(
        query.control_argv().expect("argv"),
        vec!["hilog", "-g", "-t", "core"]
    );
    assert!(query.tail.is_none(), "a management call has no window");

    let set = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            set_buffer_size: Some("2M".to_string()),
            log_type: Some("app".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("buffer set");
    assert_eq!(set.mode(), LogMode::SetBufferSize);
    assert_eq!(
        set.control_argv().expect("argv"),
        vec!["hilog", "-G", "2M", "-t", "app"]
    );

    let stats = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            statistics: true,
            ..LogExtra::default()
        },
    )
    .expect("statistics");
    assert_eq!(stats.mode(), LogMode::Statistics);
    assert_eq!(stats.control_argv().expect("argv"), vec!["hilog", "-s"]);

    let clear_stats = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            clear_statistics: true,
            ..LogExtra::default()
        },
    )
    .expect("clear statistics");
    assert_eq!(clear_stats.mode(), LogMode::ClearStatistics);
    assert_eq!(
        clear_stats.control_argv().expect("argv"),
        vec!["hilog", "-S"]
    );

    let privacy = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            privacy: Some("ON".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("privacy");
    assert_eq!(privacy.mode(), LogMode::SetPrivacy);
    assert_eq!(
        privacy.control_argv().expect("argv"),
        vec!["hilog", "-p", "on"]
    );

    let kmsg = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            kmsg: Some("off".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("kmsg");
    assert_eq!(kmsg.mode(), LogMode::SetKmsg);
    assert_eq!(
        kmsg.control_argv().expect("argv"),
        vec!["hilog", "-k", "off"]
    );

    let flow = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            flow_control: Some("pidon".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("flow control");
    assert_eq!(flow.mode(), LogMode::SetFlowControl);
    assert_eq!(
        flow.control_argv().expect("argv"),
        vec!["hilog", "-Q", "pidon"]
    );
}

#[test]
fn log_management_surface_rejects_invalid_values_and_combinations() {
    // `-G` shares the device's 64 KB..16 MB range with `-l`.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            set_buffer_size: Some("63KB".to_string()),
            ..LogExtra::default()
        },
    )
    .is_err());
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            set_buffer_size: Some("17M".to_string()),
            ..LogExtra::default()
        },
    )
    .is_err());
    // The documented value sets are enforced, not passed through.
    for extra in [
        LogExtra {
            privacy: Some("yes".to_string()),
            ..LogExtra::default()
        },
        LogExtra {
            kmsg: Some("maybe".to_string()),
            ..LogExtra::default()
        },
        LogExtra {
            flow_control: Some("pid".to_string()),
            ..LogExtra::default()
        },
    ] {
        assert!(
            LogFilter::from_cli(None, None, None, None, None, &[], false, None, extra).is_err()
        );
    }
    // One management mode at most.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            statistics: true,
            buffer_query: true,
            ..LogExtra::default()
        },
    )
    .is_err());
    // A management call takes no read filters.
    assert!(LogFilter::from_cli(
        Some("E"),
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            statistics: true,
            ..LogExtra::default()
        },
    )
    .is_err());
    // `--type` only applies where the device documents `-t`.
    assert!(LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            statistics: true,
            log_type: Some("app".to_string()),
            ..LogExtra::default()
        },
    )
    .is_err());
}

#[test]
fn a_management_command_the_device_does_not_understand_is_a_failure() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'hilog'") && command.contains("'-p'"),
            "{command}"
        );
        // Measured on PLR-AL00 / API 26: the binary exits 0 and prints this line.
        shell_reply(
            io,
            channel,
            &command,
            b"hilog: unrecognized option [CODE: -68]\n",
            0,
        );
    });
    let filter = LogFilter::from_cli(
        None,
        None,
        None,
        None,
        None,
        &[],
        false,
        None,
        LogExtra {
            privacy: Some("on".to_string()),
            ..LogExtra::default()
        },
    )
    .expect("privacy filter");
    let mut conn = daemon.connect();
    match log::run(&mut conn, &filter, IDLE) {
        Err(LogError::Remote(text)) => {
            assert!(text.contains("unrecognized option"), "{text}");
            assert!(text.contains("-p on"), "{text}");
        }
        other => panic!("expected a remote failure, got {other:?}"),
    }
}
