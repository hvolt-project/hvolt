//! `device perf hlist` hiperf operations: the argv per operation, validation before any device
//! call, the `record` file lifecycle (refuse an existing file, pull on request, always clean up
//! and verify), and the parsers fed the documented frames.

use std::path::PathBuf;
use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{
    put_str, put_uint, CMD_FILE_BEGIN, CMD_FILE_CHECK, CMD_FILE_DATA, CMD_FILE_FINISH,
    CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE,
    FILE_PACKAGE_HEAD,
};
use super::perf_hiperf::{self, HiperfError, HiperfInputs, HiperfOp, HiperfRequest};

const IDLE: Duration = Duration::from_secs(5);
const PERF_FILE: &str = "/data/local/tmp/hvolt-perf.data";
/// The documented `hiperf stat` table (dev/dfx/hiperf.md §Collecting Performance Statistics).
const STAT_TEXT: &str = "Profiling duration is 3.000 seconds.
Start Profiling...
Timeout exit (total 3000 ms)
                    count  name                           | comment                          | coverage
                  148,450  hw-branch-instructions         | 26.404 M/sec                     | (100%)
                   49,833  hw-branch-misses               | 33.568878 miss rate              | (100%)
                8,986,523  hw-cpu-cycles                  | 1.598409 GHz                     | (100%)
                    5,622  sw-task-clock                  | 0.000562 cpus used               | (100%)
";
const RECORD_TEXT: &str = "[ hiperf record: Captured 3.014 MB perf data. ]
";

fn shell_call(io: &mut FrameIo) -> (u32, String) {
    let (protect, payload) = io.recv();
    assert_eq!(
        protect.command_flag, CMD_UNITY_EXECUTE,
        "shell_call read command flag {} (expected a shell execute)",
        protect.command_flag
    );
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

/// Serve one `file pull` of `bytes` on the fake daemon: the handshake is
/// `INIT → CHECK(config) → BEGIN → DATA → FINISH(1) → FINISH(0)`.
fn serve_pull(io: &mut FrameIo, bytes: &[u8]) {
    let (init, _) = io.recv();
    assert_eq!(init.command_flag, CMD_FILE_INIT);
    let channel = init.channel_id;
    io.send(channel, CMD_FILE_CHECK, &config(bytes.len() as u64));
    let (begin, _) = io.recv();
    assert_eq!(begin.command_flag, CMD_FILE_BEGIN);
    io.send(channel, CMD_FILE_DATA, &data_frame(0, bytes));
    let (finish, payload) = io.recv();
    assert_eq!(finish.command_flag, CMD_FILE_FINISH);
    assert_eq!(payload, vec![1]);
    io.send(channel, CMD_FILE_FINISH, &[0]);
    // The device closes the task after its FINISH(0); the host answers with its own close.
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

fn record_request(out: Option<PathBuf>) -> HiperfRequest {
    HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Record,
        app: Some("com.example.native_demo".to_string()),
        pid: None,
        duration_s: Some(3),
        events: Some("hw-cpu-cycles,hw-instructions".to_string()),
        file: None,
        compress: false,
        out,
    })
    .expect("valid record request")
}

#[test]
fn record_argv_is_the_documented_hiperf_line() {
    let request = record_request(None);
    assert_eq!(
        request.argv(),
        vec![
            "hiperf",
            "record",
            "-d",
            "3",
            "-o",
            PERF_FILE,
            "--app",
            "com.example.native_demo",
            "-e",
            "hw-cpu-cycles,hw-instructions",
        ]
    );
}

#[test]
fn stat_argv_targets_one_pid_and_keeps_the_event_list() {
    let request = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Stat,
        app: None,
        pid: Some(1745),
        duration_s: Some(10),
        events: Some("hw-cpu-cycles".to_string()),
        file: None,
        compress: false,
        out: None,
    })
    .expect("valid stat request");
    assert_eq!(
        request.argv(),
        vec![
            "hiperf",
            "stat",
            "-d",
            "10",
            "-p",
            "1745",
            "-e",
            "hw-cpu-cycles"
        ]
    );
}

#[test]
fn system_wide_collection_is_refused_with_the_capability_reason() {
    // `hiperf record -a` needs CAP_PERFMON / perf_event_paranoid < 1: the shell uid has neither
    // on the measured device, so a request without a target is a usage error naming that reason.
    let error = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Record,
        app: None,
        pid: None,
        duration_s: Some(3),
        events: None,
        file: None,
        compress: false,
        out: None,
    })
    .expect_err("no target");
    match error {
        HiperfError::Usage(text) => {
            assert!(text.contains("CAP_PERFMON"), "{text}");
            assert!(text.contains("--app"), "{text}");
        }
        other => panic!("expected usage, got {other:?}"),
    }
}

#[test]
fn invalid_requests_are_refused_before_any_device_call() {
    // One target only.
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Record,
        app: Some("com.example.demo".to_string()),
        pid: Some(7),
        duration_s: Some(2),
        events: None,
        file: None,
        compress: false,
        out: None,
    })
    .is_err());
    // Duration is required and bounded.
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Record,
        app: Some("com.example.demo".to_string()),
        pid: None,
        duration_s: None,
        events: None,
        file: None,
        compress: false,
        out: None,
    })
    .is_err());
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Record,
        app: Some("com.example.demo".to_string()),
        pid: None,
        duration_s: Some(61),
        events: None,
        file: None,
        compress: false,
        out: None,
    })
    .is_err());
    // An event name has the shape `hiperf list` prints.
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Stat,
        app: None,
        pid: Some(1),
        duration_s: Some(1),
        events: Some("hw cpu cycles".to_string()),
        file: None,
        compress: false,
        out: None,
    })
    .is_err());
    // dump/report read an existing file and take nothing else.
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Report,
        app: None,
        pid: None,
        duration_s: None,
        events: None,
        file: Some(PERF_FILE.to_string()),
        compress: false,
        out: None,
    })
    .is_ok());
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Report,
        app: None,
        pid: None,
        duration_s: Some(1),
        events: None,
        file: Some(PERF_FILE.to_string()),
        compress: false,
        out: None,
    })
    .is_err());
    // A relative device path is refused.
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Dump,
        app: None,
        pid: None,
        duration_s: None,
        events: None,
        file: Some("perf.data".to_string()),
        compress: false,
        out: None,
    })
    .is_err());
    // `list` takes no operation flags at all.
    assert!(HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::List,
        app: None,
        pid: None,
        duration_s: Some(1),
        events: None,
        file: None,
        compress: false,
        out: None,
    })
    .is_err());
}

#[test]
fn dump_and_report_argv_read_the_named_file() {
    let dump = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Dump,
        app: None,
        pid: None,
        duration_s: None,
        events: None,
        file: Some(PERF_FILE.to_string()),
        compress: false,
        out: None,
    })
    .expect("dump");
    assert_eq!(dump.argv(), vec!["hiperf", "dump", "-i", PERF_FILE]);
    let report = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Report,
        app: None,
        pid: None,
        duration_s: None,
        events: None,
        file: Some(PERF_FILE.to_string()),
        compress: false,
        out: None,
    })
    .expect("report");
    assert_eq!(
        report.argv(),
        vec!["hiperf", "report", "-i", PERF_FILE, "--json"]
    );
}

#[test]
fn stat_parses_the_documented_table_and_warns_when_every_counter_is_zero() {
    let counters = perf_hiperf::parse_stat(STAT_TEXT);
    assert_eq!(counters.len(), 4);
    assert_eq!(counters[2].name, "hw-cpu-cycles");
    assert_eq!(
        counters[2].count, 8_986_523,
        "thousands separators are read"
    );
    assert_eq!(counters[2].comment, "1.598409 GHz");
    assert_eq!(
        counters[0].describe(),
        "hw-branch-instructions=148450 (26.404 M/sec (100%))"
    );

    let zero = perf_hiperf::parse_stat(
        "                        count  name                           | comment                          | coverage
                      0  hw-cpu-cycles                  |                                  | (100%)
                      0  sw-task-clock                  | 0.000000 cpus used               | (100%)
",
    );
    assert_eq!(zero.len(), 2);
    assert!(
        zero.iter().all(|counter| counter.count == 0),
        "the measured all-zero case"
    );
}

#[test]
fn a_zero_counter_stat_run_carries_the_measured_warning() {
    // Measured on 3DK0124929000096: `hiperf stat -p <pid> -d 1` exits 0 with every count 0. The
    // answer must say so rather than sell zeros as a sample.
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'hiperf'") && command.contains("'stat'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"Profiling duration is 1.000 seconds.\n                        count  name | comment | coverage\n                      0  hw-cpu-cycles |  | (100%)\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let request = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Stat,
        app: None,
        pid: Some(22515),
        duration_s: Some(1),
        events: None,
        file: None,
        compress: false,
        out: None,
    })
    .expect("stat request");
    let report = perf_hiperf::collect(&mut conn, &request, IDLE, |_, _| {}).expect("stat run");
    assert_eq!(report.groups.len(), 1);
    assert!(
        report
            .unsupported
            .iter()
            .any(|line| line.contains("read 0")),
        "{:?}",
        report.unsupported
    );
    assert!(perf_hiperf::all_counters_zero(&report));
}

#[test]
fn report_refuses_a_missing_device_file_before_running_hiperf() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    let request = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Report,
        app: None,
        pid: None,
        duration_s: None,
        events: None,
        file: Some(PERF_FILE.to_string()),
        compress: false,
        out: None,
    })
    .expect("report request");
    match perf_hiperf::collect(&mut conn, &request, IDLE, |_, _| {}) {
        Err(HiperfError::Usage(text)) => {
            assert!(text.contains("does not exist"), "{text}");
            assert!(text.contains(PERF_FILE), "{text}");
        }
        other => panic!("expected usage, got {other:?}"),
    }
}

#[test]
fn report_reads_an_existing_file_and_keeps_the_device_json() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"-rw------- 1 shell shell 3014 2026-12-11 10:00 /data/local/tmp/hvolt-perf.data\n",
            0,
        );
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'report'") && command.contains("'--json'"),
            "{command}"
        );
        shell_reply(io, channel, &command, b"{\"samples\":[]}\n", 0);
    });
    let mut conn = daemon.connect();
    let request = HiperfRequest::validate(HiperfInputs {
        op: HiperfOp::Report,
        app: None,
        pid: None,
        duration_s: None,
        events: None,
        file: Some(PERF_FILE.to_string()),
        compress: false,
        out: None,
    })
    .expect("report request");
    let report = perf_hiperf::collect(&mut conn, &request, IDLE, |_, _| {}).expect("report run");
    assert_eq!(report.op, HiperfOp::Report);
    assert_eq!(report.raw_text, "{\"samples\":[]}\n");
    assert_eq!(
        report.argv,
        vec!["hiperf", "report", "-i", PERF_FILE, "--json"]
    );
}

#[test]
fn record_refuses_to_overwrite_an_existing_device_file() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"-rw------- 1 shell shell 12 2026-12-11 10:00 /data/local/tmp/hvolt-perf.data\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    match perf_hiperf::collect(&mut conn, &record_request(None), IDLE, |_, _| {}) {
        Err(HiperfError::Usage(text)) => assert!(text.contains("already exists"), "{text}"),
        other => panic!("expected usage, got {other:?}"),
    }
}

#[test]
fn record_pulls_the_file_then_removes_and_verifies_it() {
    let scratch = Scratch::new("perf-record");
    let local = scratch.file("perf.data");
    let perf_bytes = b"PERF\x00\x01data".to_vec();
    let expected = perf_bytes.clone();
    let local_clone = local.clone();
    let daemon = FakeDaemon::start(move |io| {
        // The file must not exist before the run.
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
        // The record itself.
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'record'") && command.contains("'-d'"),
            "{command}"
        );
        shell_reply(io, channel, &command, RECORD_TEXT.as_bytes(), 0);
        // Size probe after the run, then the pull, then the cleanup.
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"-rw------- 1 shell shell 9 2026-12-11 10:00 /data/local/tmp/hvolt-perf.data\n",
            0,
        );
        serve_pull(io, &expected);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'rm'"), "{command}");
        shell_reply(io, channel, &command, b"", 0);
        // The verification ls: gone.
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    let request = record_request(Some(local_clone));
    let report = perf_hiperf::collect(&mut conn, &request, IDLE, |_, _| {}).expect("record run");
    let recorded = report.recorded.expect("recorded file report");
    assert_eq!(recorded.bytes, 9);
    assert!(recorded.removed, "the device copy is removed and verified");
    assert_eq!(recorded.local_path.as_deref(), Some(local.as_path()));
    assert_eq!(std::fs::read(&local).expect("pulled copy"), perf_bytes);
    assert!(recorded.sha256.is_some());
}

#[test]
fn a_failed_record_still_cleans_the_device_file() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
        let (channel, command) = shell_call(io);
        assert!(command.contains("'record'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"failed to collect, permission denied by kernel\n",
            1,
        );
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'rm'"),
            "cleanup runs after a failed record: {command}"
        );
        shell_reply(io, channel, &command, b"", 0);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    match perf_hiperf::collect(&mut conn, &record_request(None), IDLE, |_, _| {}) {
        Err(HiperfError::Remote(text)) => assert!(text.contains("exited 1"), "{text}"),
        other => panic!("expected a remote failure, got {other:?}"),
    }
}

#[test]
fn a_record_that_writes_nothing_is_a_protocol_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
        let (channel, command) = shell_call(io);
        assert!(command.contains("'record'"), "{command}");
        shell_reply(io, channel, &command, RECORD_TEXT.as_bytes(), 0);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
        let (channel, command) = shell_call(io);
        assert!(command.contains("'rm'"), "{command}");
        shell_reply(io, channel, &command, b"", 0);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"ls: /data/local/tmp/hvolt-perf.data: No such file or directory\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    match perf_hiperf::collect(&mut conn, &record_request(None), IDLE, |_, _| {}) {
        Err(HiperfError::Protocol(text)) => assert!(text.contains("wrote no data"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}
