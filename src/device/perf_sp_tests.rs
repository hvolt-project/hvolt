//! `device perf sp` tests: the guarded file lifecycle (refuse an existing data.csv, always clean
//! up and verify), the exact argv, and the `command exec finished!` gate.

use std::path::PathBuf;
use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::perf_sp::{self, SpError, SpRequest};

const IDLE: Duration = Duration::from_secs(5);

const BLOCKS: &str = "\norder:0 TotalcpuUsage=42.857143
order:1 TotalcpuidleUsage=57.142857
order:2 cpu0Frequency=558000
order:3 cpu0Usage=0.000000
order:4 cpu1Frequency=1210000
order:5 cpu1Usage=50.000000
order:6 timestamp=1796949541603

order:0 TotalcpuUsage=40.299750
order:1 TotalcpuidleUsage=59.700250
order:2 cpu0Frequency=558000
order:3 cpu0Usage=10.000000
order:4 cpu1Frequency=1210000
order:5 cpu1Usage=20.000000
order:6 timestamp=1796949542604
command exec finished!
";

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

/// ls before (absent) → version → collect → rm → ls after (absent).
fn serve_happy(io: &mut FrameIo) {
    let (channel, command) = shell_call(io);
    assert!(
        command.contains("'ls'") && command.contains("data.csv"),
        "{command}"
    );
    shell_reply(
        io,
        channel,
        &command,
        b"ls: /data/local/tmp/data.csv: No such file or directory\n",
        1,
    );
    let (channel, command) = shell_call(io);
    assert!(
        command.contains("'SP_daemon'") && command.contains("'--version'"),
        "{command}"
    );
    shell_reply(
        io,
        channel,
        &command,
        b"Version: 1.1.0\ncommand exec finished!\n",
        0,
    );
    let (channel, command) = shell_call(io);
    assert!(command.contains("'SP_daemon'"), "{command}");
    assert!(
        command.contains("'-N'") && command.contains("'2'"),
        "{command}"
    );
    assert!(command.contains("'-c'"), "{command}");
    assert!(
        !command.contains("'-OUT'") && !command.contains("'-r'"),
        "{command}"
    );
    shell_reply(io, channel, &command, BLOCKS.as_bytes(), 0);
    let (channel, command) = shell_call(io);
    assert!(
        command.contains("'rm'") && command.contains("'-f'"),
        "{command}"
    );
    shell_reply(io, channel, &command, b"", 0);
    let (channel, command) = shell_call(io);
    assert!(command.contains("'ls'"), "{command}");
    shell_reply(
        io,
        channel,
        &command,
        b"ls: /data/local/tmp/data.csv: No such file or directory\n",
        1,
    );
}

#[test]
fn collect_parses_two_samples_and_verifies_the_csv_is_gone() {
    let daemon = FakeDaemon::start(serve_happy);
    let mut conn = daemon.connect();
    let scratch = Scratch::new("sp-ok");
    let out = scratch.file("sp.json");
    let request = SpRequest::new(2, "cpu", None).expect("request");
    let series = perf_sp::collect(&mut conn, &request, &out, IDLE).expect("collect");
    assert_eq!(series.samples.len(), 2);
    assert_eq!(series.samples[0].total_pct.as_deref(), Some("42.86"));
    assert_eq!(series.samples[1].total_pct.as_deref(), Some("40.30"));
    assert_eq!(series.samples[0].cores.len(), 2);
    assert_eq!(series.samples[0].cores[0].freq_hz, Some(558_000));
    assert_eq!(series.samples[0].cores[1].pct.as_deref(), Some("50.00"));
    assert_eq!(series.samples[0].ts_ms, Some(1_796_949_541_603));
    assert!(series.boundaries.is_empty(), "{:?}", series.boundaries);
    assert_eq!(series.tool_version, "Version: 1.1.0");
    assert_eq!(series.argv, vec!["SP_daemon", "-N", "2", "-c"]);
    let body = std::fs::read(&out).expect("series file");
    assert_eq!(series.sha256.len(), 64);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).expect("json")["schema"],
        "hvolt.perf.sp/v1"
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&series.manifest_path).expect("manifest"))
            .expect("manifest json");
    assert_eq!(manifest["cleanup"]["verified_absent"], true);
    assert_eq!(manifest["device_argv"][0], "SP_daemon");
}

#[test]
fn an_existing_csv_is_refused_before_any_collection() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"-rwxrwxrwx 1 shell shell 4017 /data/local/tmp/data.csv\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("sp-exists");
    let out = scratch.file("sp.json");
    let request = SpRequest::new(2, "cpu", None).expect("request");
    match perf_sp::collect(&mut conn, &request, &out, IDLE) {
        Err(SpError::Usage(text)) => assert!(text.contains("already exists"), "{text}"),
        other => panic!("expected a usage error, got {other:?}"),
    }
    assert!(!out.exists());
}

#[test]
fn a_truncated_run_is_a_protocol_error_and_still_cleans_up() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"No such file\n", 1);
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Version: 1.1.0\n", 0);
        let (channel, command) = shell_call(io);
        assert!(
            command.contains("'SP_daemon'") && !command.contains("'--version'"),
            "{command}"
        );
        shell_reply(
            io,
            channel,
            &command,
            b"order:0 TotalcpuUsage=12.000000\n",
            0,
        );
        let (channel, command) = shell_call(io);
        assert!(command.contains("'rm'"), "{command}");
        shell_reply(io, channel, &command, b"", 0);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(io, channel, &command, b"No such file\n", 1);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("sp-truncated");
    let out = scratch.file("sp.json");
    let request = SpRequest::new(2, "cpu", None).expect("request");
    match perf_sp::collect(&mut conn, &request, &out, IDLE) {
        Err(SpError::Protocol(text)) => assert!(text.contains("command exec finished!"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
    assert!(!out.exists());
    assert!(!PathBuf::from(format!("{}.manifest.json", out.display())).exists());
}

#[test]
fn a_failed_cleanup_verification_stops_with_the_raw_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"No such file\n", 1);
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"Version: 1.1.0\n", 0);
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, BLOCKS.as_bytes(), 0);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'rm'"), "{command}");
        shell_reply(io, channel, &command, b"", 0);
        let (channel, command) = shell_call(io);
        assert!(command.contains("'ls'"), "{command}");
        shell_reply(
            io,
            channel,
            &command,
            b"-rwxrwxrwx 1 shell shell 3000 /data/local/tmp/data.csv\n",
            0,
        );
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("sp-cleanup");
    let out = scratch.file("sp.json");
    let request = SpRequest::new(2, "cpu", None).expect("request");
    match perf_sp::collect(&mut conn, &request, &out, IDLE) {
        Err(SpError::Protocol(text)) => assert!(text.contains("still exists"), "{text}"),
        other => panic!("expected a cleanup error, got {other:?}"),
    }
    assert!(!out.exists());
}

#[test]
fn metrics_and_bounds_are_enforced_before_the_device() {
    // The flags the guide documents for per-second sampling are accepted…
    for metric in ["cpu", "mem", "temp", "gpu", "ddr", "net"] {
        assert!(SpRequest::new(2, metric, None).is_ok(), "{metric}");
    }
    // …and the ones outside this slice are named, not guessed.
    assert!(matches!(
        SpRequest::new(2, "fps", None),
        Err(SpError::Usage(_))
    ));
    assert!(matches!(
        SpRequest::new(2, "threads", None),
        Err(SpError::Usage(_))
    ));
    assert!(matches!(
        SpRequest::new(0, "cpu", None),
        Err(SpError::Usage(_))
    ));
    assert!(matches!(
        SpRequest::new(601, "cpu", None),
        Err(SpError::Usage(_))
    ));
    assert!(matches!(
        SpRequest::new(2, "", None),
        Err(SpError::Usage(_))
    ));
    let ok = SpRequest::new(2, "cpu", None).expect("valid");
    assert_eq!(ok.argv(), vec!["SP_daemon", "-N", "2", "-c"]);
    assert_eq!(ok.metric_names(), vec!["cpu"]);
}

#[test]
fn mem_and_bundle_add_the_documented_argv() {
    // `SP_daemon -N 2 -PKG ohos.samples.ecg -r` (smartperf-guidelines.md §Basic Collection).
    let request = SpRequest::new(2, "mem", Some("ohos.samples.ecg")).expect("mem");
    assert_eq!(
        request.argv(),
        vec!["SP_daemon", "-N", "2", "-PKG", "ohos.samples.ecg", "-r"]
    );
    assert_eq!(request.metric_names(), vec!["mem"]);
    // Combined metrics keep the caller's order and are deduplicated.
    let combined = SpRequest::new(1, "cpu,mem,cpu,net", None).expect("combined");
    assert_eq!(combined.metric_names(), vec!["cpu", "mem", "net"]);
    assert_eq!(
        combined.argv(),
        vec!["SP_daemon", "-N", "1", "-c", "-r", "-net"]
    );
    // A bundle name is validated, not spliced into the argv unchecked.
    assert!(matches!(
        SpRequest::new(1, "cpu", Some("bad name;rm")),
        Err(SpError::Usage(_))
    ));
}

#[test]
fn a_mem_only_sample_parses_its_timestamp_blocks() {
    // The documented `SP_daemon -N 2 -r` frame (smartperf-guidelines.md §Basic Collection).
    let text = "order:0 timestamp=1705041562521
order:1 memAvailable=7339224
order:2 memFree=7164708
order:3 memTotal=11641840

order:0 timestamp=1705041563527
order:1 memAvailable=7339136
order:2 memFree=7164684
order:3 memTotal=11641840

command exec finished!
";
    let parsed = perf_sp::parse(text).expect("parse");
    assert_eq!(parsed.samples.len(), 2);
    assert_eq!(parsed.samples[0].ts_ms, Some(1_705_041_562_521));
    assert_eq!(
        parsed.values[0].get("memAvailable").map(String::as_str),
        Some("7339224")
    );
    assert!(
        parsed.samples[0].total_pct.is_none(),
        "no cpu fields in a mem run"
    );
    assert!(parsed.values[1].contains_key("memTotal"));
}

#[test]
fn a_combined_cpu_and_mem_block_stays_one_sample() {
    // A trailing `timestamp` (this device's order) closes a sample instead of opening a new one.
    let text = "order:0 TotalcpuUsage=42.857143
order:1 cpu0Frequency=558000
order:2 cpu0Usage=0.000000
order:3 memAvailable=7339224
order:4 timestamp=1796949541603

order:0 TotalcpuUsage=40.299750
order:1 cpu0Frequency=558000
order:2 cpu0Usage=10.000000
order:3 memAvailable=7339136
order:4 timestamp=1796949542604
command exec finished!
";
    let parsed = perf_sp::parse(text).expect("parse");
    assert_eq!(parsed.samples.len(), 2);
    assert_eq!(parsed.samples[0].total_pct.as_deref(), Some("42.86"));
    assert_eq!(
        parsed.values[0].get("memAvailable").map(String::as_str),
        Some("7339224")
    );
}
