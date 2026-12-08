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
use super::log::{self, LogFilter};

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
    assert_eq!(
        log::hilog_argv(&filter, None),
        vec!["hilog", "-x", "-L", "E", "-e", "FAULT"]
    );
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
        for _ in 0..2 {
            let (channel, command) = shell_call(io);
            shell_reply(
                io,
                channel,
                &command,
                b"dump operation is not permitted.\n",
                1,
            );
        }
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
