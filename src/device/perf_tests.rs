//! `device perf sample` tests: a scripted loop for the two snapshot blocks, then the JSON/CSV and
//! the manifest are checked against each other. The device's refusal of `/proc/loadavg` is a data
//! point, not a zero.

use std::path::PathBuf;
use std::time::Duration;

use super::fake_daemon::{exit_record, nonce_of, FakeDaemon, FrameIo};
use super::hdc_proto::{CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO_RAW, CMD_UNITY_EXECUTE};
use super::perf::{self, PerfError, PerfRequest};

const IDLE: Duration = Duration::from_secs(5);

const BLOCK_ONE: &str = "__HV_T 1797000000000000000
cpu  100 0 100 800 0 0 0 0 0 0
cpu0 25 0 25 200 0 0 0 0 0 0
cpu1 25 0 25 200 0 0 0 0 0 0
cpu2 25 0 25 200 0 0 0 0 0 0
cpu3 25 0 25 200 0 0 0 0 0 0
__HV_M
MemTotal:       15838256 kB
MemAvailable:    6023168 kB
__HV_L
12.82 11.40 10.10 2/1200 12345
__HV_END
";

const BLOCK_TWO: &str = "__HV_T 1797000000500000000
cpu  150 0 150 900 0 0 0 0 0 0
cpu0 40 0 40 220 0 0 0 0 0 0
cpu1 40 0 40 220 0 0 0 0 0 0
cpu2 40 0 40 220 0 0 0 0 0 0
cpu3 30 0 30 240 0 0 0 0 0 0
__HV_M
MemTotal:       15838256 kB
MemAvailable:    6020000 kB
__HV_L
12.90 11.50 10.20 2/1200 12345
__HV_END
";

fn served(load_denied: bool) -> String {
    let mut text = String::from(BLOCK_ONE);
    if load_denied {
        text = text.replace("12.82 11.40 10.10 2/1200 12345", "__HV_LOAD_DENIED");
    }
    text.push_str(BLOCK_TWO);
    if load_denied {
        text = text.replace("12.90 11.50 10.20 2/1200 12345", "__HV_LOAD_DENIED");
    }
    text
}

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

fn sha_of(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn two_samples_compute_cpu_percentages_and_write_json_csv_and_manifest() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        assert!(command.contains("/proc/stat"), "{command}");
        assert!(command.contains("while"), "{command}");
        shell_reply(io, channel, &command, served(false).as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("perf-ok");
    let json = scratch.file("p.json");
    let csv = scratch.file("p.csv");
    let request = PerfRequest::new(Some(1), Some(1000)).expect("request");
    let series = perf::run(&mut conn, &request, &json, Some(&csv), IDLE).expect("run");
    assert_eq!(series.samples.len(), 2);
    assert_eq!(series.cores.len(), 4);
    assert_eq!(series.samples[0].cpu_pct, None);
    assert_eq!(series.samples[1].cpu_pct, Some(50.0));
    assert_eq!(series.samples[1].cores[0].pct, Some(60.0));
    assert_eq!(series.samples[0].load1, Some(12.82));
    assert_eq!(series.samples[1].mem_available_kb, 6_020_000);
    assert!(series.permission_boundaries.is_empty());

    let body = std::fs::read(&json).expect("json");
    assert_eq!(body.len() as u64, series.bytes);
    assert_eq!(series.sha256, sha_of(&body));
    let parsed: serde_json::Value = serde_json::from_slice(&body).expect("series json");
    assert_eq!(parsed["count"], 2);
    assert_eq!(parsed["samples"][0]["cpu_pct"], serde_json::Value::Null);
    assert_eq!(parsed["samples"][1]["cpu_pct"], "50.00");
    assert_eq!(parsed["samples"][1]["cores"][0]["core"], "core0");
    assert_eq!(parsed["samples"][1]["cores"][0]["pct"], "60.00");

    let csv_body = std::fs::read(&csv).expect("csv");
    assert_eq!(
        series.csv_sha256.as_deref(),
        Some(sha_of(&csv_body).as_str())
    );
    let text = String::from_utf8(csv_body).expect("csv utf8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(
        lines[0],
        "t_ms,cpu_pct,load1,load5,load15,mem_total_kb,mem_available_kb,core0,core1,core2,core3"
    );
    assert!(lines[1].starts_with("1797000000000,"), "{}", lines[1]);
    assert!(lines[2].contains(",50.00,"), "{}", lines[2]);

    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&series.manifest_path).expect("manifest"))
            .expect("manifest json");
    assert_eq!(manifest["schema"], "hvolt.perf/v1");
    assert_eq!(manifest["samples"], 2);
    assert_eq!(manifest["duration_s"], 1);
    assert_eq!(manifest["interval_ms"], 1000);
    assert_eq!(manifest["series"]["sha256"], series.sha256);
    assert_eq!(
        manifest["csv"]["sha256"],
        serde_json::json!(series.csv_sha256)
    );
    assert_eq!(manifest["truncated"], false);
}

#[test]
fn a_denied_loadavg_stays_null_and_is_named_as_a_boundary() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, served(true).as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("perf-load");
    let json = scratch.file("p.json");
    let request = PerfRequest::new(Some(1), Some(1000)).expect("request");
    let series = perf::run(&mut conn, &request, &json, None, IDLE).expect("run");
    assert_eq!(series.samples.len(), 2);
    assert!(series.samples.iter().all(|sample| sample.load1.is_none()));
    assert_eq!(series.permission_boundaries.len(), 1);
    assert!(series.permission_boundaries[0].contains("loadavg"));
    let parsed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&json).expect("json")).expect("series");
    assert_eq!(parsed["permission_boundaries"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["samples"][1]["load1"], serde_json::Value::Null);
}

#[test]
fn a_short_block_count_is_a_protocol_error_not_an_empty_series() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, BLOCK_ONE.as_bytes(), 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("perf-short");
    let json = scratch.file("p.json");
    let request = PerfRequest::new(Some(2), Some(500)).expect("request");
    match perf::run(&mut conn, &request, &json, None, IDLE) {
        Err(PerfError::Protocol(text)) => assert!(text.contains("parsed"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
    assert!(!json.exists());
}

#[test]
fn an_unparsable_loop_output_is_a_protocol_error() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(io, channel, &command, b"no blocks here\n", 0);
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("perf-junk");
    let json = scratch.file("p.json");
    let request = PerfRequest::new(Some(1), Some(500)).expect("request");
    match perf::run(&mut conn, &request, &json, None, IDLE) {
        Err(PerfError::Protocol(text)) => assert!(text.contains("no complete sample"), "{text}"),
        other => panic!("expected a protocol error, got {other:?}"),
    }
    assert!(!json.exists());
}

#[test]
fn a_permission_failure_keeps_the_device_text() {
    let daemon = FakeDaemon::start(|io| {
        let (channel, command) = shell_call(io);
        shell_reply(
            io,
            channel,
            &command,
            b"sh: /proc/stat: Permission denied\n",
            1,
        );
    });
    let mut conn = daemon.connect();
    let scratch = Scratch::new("perf-perm");
    let json = scratch.file("p.json");
    let request = PerfRequest::new(Some(1), Some(500)).expect("request");
    match perf::run(&mut conn, &request, &json, None, IDLE) {
        Err(PerfError::Permission(text)) => assert!(text.contains("Permission denied"), "{text}"),
        other => panic!("expected a permission error, got {other:?}"),
    }
    assert!(!json.exists());
}

#[test]
fn requests_outside_the_caps_are_refused() {
    assert!(matches!(
        PerfRequest::new(Some(0), None),
        Err(PerfError::Usage(_))
    ));
    assert!(matches!(
        PerfRequest::new(Some(121), None),
        Err(PerfError::Usage(_))
    ));
    assert!(matches!(
        PerfRequest::new(None, Some(50)),
        Err(PerfError::Usage(_))
    ));
    assert!(matches!(
        PerfRequest::new(None, Some(10_001)),
        Err(PerfError::Usage(_))
    ));
    // 120 s at 100 ms is 1201 samples, above the 600 sample cap.
    assert!(matches!(
        PerfRequest::new(Some(120), Some(100)),
        Err(PerfError::Usage(_))
    ));
    let ok = PerfRequest::new(Some(2), Some(500)).expect("valid");
    assert_eq!(ok.samples(), 5);
    assert!(ok.script().contains("n=5"));
    assert!(ok.script().contains("sleep 0.500"));
}
