//! `device perf sp`: one bounded SmartPerf collection (`SP_daemon -N <n> [metrics…]`).
//!
//! The metrics this slice exposes are the flags the upstream guide documents for per-second
//! sampling with no extra precondition: `-c` (CPU), `-r` (memory), `-t` (temperature), `-g`
//! (GPU), `-d` (DDR) and `-net` (traffic), with an optional `-PKG <bundle>` for the per-process
//! readings. `-f` (FPS) needs the target on screen, `-fds` needs root, `-threads`/`-ci` and the
//! daemon/socket modes (`-start`, `-server`, `-OUT`, `-snapshot`) are outside this slice.
//!
//! Device file lifecycle (user-authorized): before the run the tool refuses if
//! `/data/local/tmp/data.csv` already exists; after the run it always removes that file and
//! verifies it is gone, and a failed cleanup is an error (no silent residue). Nothing else on the
//! device is written: no `-OUT`, no snapshot, no daemon start/stop, no `-r`, no bare `SP_daemon`.
//!
//! The output contract is `hvolt.perf.sp/v1`: two-decimal strings for fractional values, `NA`
//! becomes `null`, unknown keys are kept in `raw_keys`, and `command exec finished!` is required —
//! without it a truncated run is a protocol error, never an empty success.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};
use crate::device::trace::write_atomic;

pub(crate) const SP_MAX_SAMPLES: u64 = 600;
pub(crate) const SP_IDLE: Duration = Duration::from_secs(120);
/// The tool's own CSV sink; the only device path this command touches.
pub(crate) const SP_CSV: &str = "/data/local/tmp/data.csv";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpMetric {
    /// `-c`: CPU frequency and usage (system, plus the target when a bundle is given).
    Cpu,
    /// `-r`: memory (system totals; process PSS fields when a bundle is given).
    Mem,
    /// `-t`: GPU and SoC temperature.
    Temp,
    /// `-g`: GPU frequency and load (not every device exposes it).
    Gpu,
    /// `-d`: DDR information.
    Ddr,
    /// `-net`: uplink/downlink traffic.
    Net,
}

impl SpMetric {
    pub(crate) fn flag(self) -> &'static str {
        match self {
            SpMetric::Cpu => "-c",
            SpMetric::Mem => "-r",
            SpMetric::Temp => "-t",
            SpMetric::Gpu => "-g",
            SpMetric::Ddr => "-d",
            SpMetric::Net => "-net",
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SpMetric::Cpu => "cpu",
            SpMetric::Mem => "mem",
            SpMetric::Temp => "temp",
            SpMetric::Gpu => "gpu",
            SpMetric::Ddr => "ddr",
            SpMetric::Net => "net",
        }
    }

    /// The metric names this slice accepts (the flags `SP_daemon` documents for per-second
    /// sampling; `-f/-fps` needs the target on screen, `-fds` needs root, `-threads`/`-ci` are
    /// not part of this slice).
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "cpu" => Some(SpMetric::Cpu),
            "mem" => Some(SpMetric::Mem),
            "temp" => Some(SpMetric::Temp),
            "gpu" => Some(SpMetric::Gpu),
            "ddr" => Some(SpMetric::Ddr),
            "net" => Some(SpMetric::Net),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpRequest {
    pub samples: u64,
    pub metrics: Vec<SpMetric>,
    /// `-PKG`: one bundle; without it the device reports system-wide values only.
    pub bundle: Option<String>,
}

impl SpRequest {
    pub(crate) fn new(samples: u64, metrics: &str, bundle: Option<&str>) -> Result<Self, SpError> {
        if !(1..=SP_MAX_SAMPLES).contains(&samples) {
            return Err(SpError::Usage(format!(
                "samples must be 1..={SP_MAX_SAMPLES}, got {samples}"
            )));
        }
        let mut parsed: Vec<SpMetric> = Vec::new();
        for name in metrics.split(',') {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let Some(metric) = SpMetric::parse(name) else {
                return Err(SpError::Usage(format!(
                    "unknown metric {name:?}: this slice supports cpu, mem, temp, gpu, ddr, net"
                )));
            };
            if !parsed.contains(&metric) {
                parsed.push(metric);
            }
        }
        if parsed.is_empty() {
            return Err(SpError::Usage("no metric given".to_string()));
        }
        let bundle = bundle
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                if name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                {
                    Ok(name.to_string())
                } else {
                    Err(SpError::Usage(format!(
                        "invalid bundle name {name:?}: letters, digits, `.`, `_` and `-` only"
                    )))
                }
            })
            .transpose()?;
        Ok(Self {
            samples,
            metrics: parsed,
            bundle,
        })
    }

    /// The exact device argv: `SP_daemon -N <n> [-PKG <bundle>] <metric flags…>`.
    pub(crate) fn argv(&self) -> Vec<String> {
        let mut argv = vec![
            "SP_daemon".to_string(),
            "-N".to_string(),
            self.samples.to_string(),
        ];
        if let Some(bundle) = &self.bundle {
            argv.push("-PKG".to_string());
            argv.push(bundle.clone());
        }
        argv.extend(self.metrics.iter().map(|metric| metric.flag().to_string()));
        argv
    }

    /// The metric names, as the manifest and the series record them.
    pub(crate) fn metric_names(&self) -> Vec<&'static str> {
        self.metrics.iter().map(|metric| metric.as_str()).collect()
    }
}

/// One core row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpCore {
    pub id: u64,
    pub freq_hz: Option<u64>,
    pub pct: Option<String>,
}

/// One sample block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpSample {
    pub index: u64,
    pub ts_ms: Option<u64>,
    pub total_pct: Option<String>,
    pub cores: Vec<SpCore>,
}

/// The completed series plus where it was written.
#[derive(Debug, Clone)]
pub(crate) struct SpSeries {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub manifest_path: PathBuf,
    pub manifest_sha256: String,
    pub tool_version: String,
    pub argv: Vec<String>,
    pub samples: Vec<SpSample>,
    pub raw_keys: Vec<String>,
    pub boundaries: Vec<String>,
}

#[derive(Debug)]
pub(crate) enum SpError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
    Io(String),
}

impl std::fmt::Display for SpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpError::Usage(text)
            | SpError::Transport(text)
            | SpError::Remote(text)
            | SpError::Permission(text)
            | SpError::Protocol(text)
            | SpError::Io(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for SpError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => SpError::Transport(error.to_string()),
            _ => SpError::Remote(error.to_string()),
        }
    }
}

fn run(conn: &mut HdcConn, argv: &[&str], idle: Duration) -> Result<(ShellEnd, String), SpError> {
    let owned: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &owned, idle, &stop)?;
    Ok((run.end, String::from_utf8_lossy(&run.output).into_owned()))
}

/// Whether the tool's CSV sink exists; a missing file is not an error.
fn csv_exists(conn: &mut HdcConn, idle: Duration) -> Result<bool, SpError> {
    let (end, text) = run(conn, &["ls", "-l", SP_CSV], idle)?;
    match end {
        ShellEnd::Exited(0) => Ok(!text.trim().is_empty()),
        ShellEnd::Exited(_) if text.contains("No such file") || text.contains("not found") => {
            Ok(false)
        }
        ShellEnd::Exited(code) => Err(SpError::Remote(format!(
            "cannot check {SP_CSV} (exit {code}): {}",
            text.trim()
        ))),
        end => Err(SpError::Transport(format!(
            "ls {SP_CSV} ended without an exit status ({end:?})"
        ))),
    }
}

/// Remove the tool's CSV and prove it is gone; any residue is an error.
fn cleanup(conn: &mut HdcConn, idle: Duration) -> Result<(), SpError> {
    let (end, text) = run(conn, &["rm", "-f", SP_CSV], idle)?;
    if !matches!(end, ShellEnd::Exited(0)) {
        return Err(SpError::Protocol(format!(
            "cleanup failed: rm -f {SP_CSV} ended with {end:?}: {}",
            text.trim()
        )));
    }
    if csv_exists(conn, idle)? {
        return Err(SpError::Protocol(format!(
            "cleanup verification failed: {SP_CSV} still exists after rm -f"
        )));
    }
    Ok(())
}

/// Collect once. The CSV sink is checked before and cleaned after, in every path.
pub(crate) fn collect(
    conn: &mut HdcConn,
    request: &SpRequest,
    json_path: &Path,
    idle: Duration,
) -> Result<SpSeries, SpError> {
    if csv_exists(conn, idle)? {
        return Err(SpError::Usage(format!(
            "{SP_CSV} already exists; refusing to overwrite it (move it away first)"
        )));
    }
    let version = match run(conn, &["SP_daemon", "--version"], idle) {
        Ok((ShellEnd::Exited(0), text)) => text
            .lines()
            .filter(|line| !line.trim().is_empty() && line.trim() != "command exec finished!")
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n"),
        Ok((_, text)) => {
            return Err(SpError::Remote(format!(
                "SP_daemon --version failed: {}",
                text.trim()
            )))
        }
        Err(SpError::Transport(text)) => return Err(SpError::Transport(text)),
        Err(error) => return Err(error),
    };
    if version.is_empty() {
        return Err(SpError::Protocol(
            "SP_daemon --version printed nothing".to_string(),
        ));
    }

    let argv = request.argv();
    let argv_refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let (end, output) = run(conn, &argv_refs, idle)?;
    // Cleanup runs unconditionally once the collection was attempted.
    let cleanup_result = cleanup(conn, idle);
    match end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&output) => return Err(SpError::Permission(output)),
        ShellEnd::Exited(code) => {
            return Err(SpError::Remote(format!(
                "SP_daemon exited {code}: {}",
                output.trim().chars().take(200).collect::<String>()
            )))
        }
        end => {
            return Err(SpError::Transport(format!(
                "SP_daemon ended without an exit status ({end:?})"
            )))
        }
    }
    cleanup_result?;
    if !output.contains("command exec finished!") {
        return Err(SpError::Protocol(format!(
            "SP_daemon output has no `command exec finished!` marker (truncated?): {}",
            output.trim().chars().take(200).collect::<String>()
        )));
    }
    let ParsedSp {
        samples,
        raw_keys,
        boundaries,
        values,
    } = parse(&output)?;
    if samples.len() as u64 != request.samples {
        return Err(SpError::Protocol(format!(
            "asked for {} samples, parsed {}",
            request.samples,
            samples.len()
        )));
    }

    let series = series_json(
        &request.argv(),
        &version,
        request,
        &samples,
        &values,
        &raw_keys,
        &boundaries,
    );
    let body = serde_json::to_vec_pretty(&series)
        .map_err(|error| SpError::Protocol(format!("series json: {error}")))?;
    write_atomic(json_path, &body).map_err(|error| SpError::Io(error.to_string()))?;
    let sha256 = hex(&Sha256::digest(&body));
    let manifest = serde_json::json!({
        "schema": "hvolt.perf.sp/v1",
        "created_at": crate::device::diag::utc_string(now_epoch()),
        "command": ["device", "perf", "sp"],
        "device_argv": request.argv(),
        "tool": {"name": "SP_daemon", "version": version},
        "request": {
            "samples": request.samples,
            "metrics": request.metric_names(),
            "bundle": request.bundle,
        },
        "series": {"path": json_path.display().to_string(), "bytes": body.len(), "sha256": sha256},
        "cleanup": {"path": SP_CSV, "verified_absent": true},
        "truncated": false,
        "boundaries": boundaries,
    });
    let manifest_body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| SpError::Protocol(format!("manifest json: {error}")))?;
    let manifest_path = PathBuf::from(format!("{}.manifest.json", json_path.display()));
    write_atomic(&manifest_path, &manifest_body).map_err(|error| SpError::Io(error.to_string()))?;
    Ok(SpSeries {
        path: json_path.to_path_buf(),
        bytes: body.len() as u64,
        sha256,
        manifest_path,
        manifest_sha256: hex(&Sha256::digest(&manifest_body)),
        tool_version: version,
        argv,
        samples,
        raw_keys,
        boundaries,
    })
}

pub(crate) fn series_json(
    argv: &[String],
    version: &str,
    request: &SpRequest,
    samples: &[SpSample],
    values: &[std::collections::BTreeMap<String, String>],
    raw_keys: &[String],
    boundaries: &[String],
) -> serde_json::Value {
    let rows: Vec<serde_json::Value> = samples
        .iter()
        .zip(values.iter())
        .map(|(sample, values)| {
            let cores: Vec<serde_json::Value> = sample
                .cores
                .iter()
                .map(|core| {
                    serde_json::json!({
                        "id": core.id,
                        "freq_hz": core.freq_hz,
                        "pct": core.pct,
                    })
                })
                .collect();
            serde_json::json!({
                "index": sample.index,
                "ts_ms": sample.ts_ms,
                "cpu": {"total_pct": sample.total_pct, "cores": cores},
                "mem": metric_fields(values, MEM_KEYS),
                "temp": metric_fields(values, TEMP_KEYS),
                "gpu": metric_fields(values, GPU_KEYS),
                "ddr": metric_fields(values, DDR_KEYS),
                "net": metric_fields(values, NET_KEYS),
                "values": values,
            })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.perf.sp/v1",
        "tool": {"name": "SP_daemon", "version": version, "argv": argv},
        "request": {
            "samples": request.samples,
            "metrics": request.metric_names(),
            "bundle": request.bundle,
        },
        "samples": rows,
        "raw_keys": raw_keys,
        "boundaries": boundaries,
        "truncated": false,
    })
}

/// The documented key names per metric (`smartperf-guidelines.md` §Basic Collection output).
pub(crate) const MEM_KEYS: &[&str] = &[
    "memTotal",
    "memFree",
    "memAvailable",
    "pss",
    "childPss",
    "arktsHeapPss",
    "childArktsHeapPss",
    "gpuPss",
    "graphicPss",
    "nativeHeapPss",
    "heapAlloc",
    "heapFree",
    "heapSize",
    "privateClean",
    "privateDirty",
    "sharedClean",
    "sharedDirty",
    "swap",
    "swapPss",
];
pub(crate) const TEMP_KEYS: &[&str] = &["gpu-thermal", "soc-thermal", "batteryTemperature"];
pub(crate) const GPU_KEYS: &[&str] = &["gpuFrequency", "gpuLoad", "gpuFreq", "gpuUsage"];
pub(crate) const DDR_KEYS: &[&str] = &["ddrFrequency", "ddrUsage", "ddrFreq"];
pub(crate) const NET_KEYS: &[&str] = &["netUp", "netDown", "networkUp", "networkDown"];

/// The sample's values for one metric's documented keys, as strings (`NA` stays visible as `NA`,
/// exactly like the device printed it; the series never turns a missing reading into a zero).
fn metric_fields(
    values: &std::collections::BTreeMap<String, String>,
    keys: &[&str],
) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for key in keys {
        if let Some(value) = values.get(*key) {
            out.insert((*key).to_string(), serde_json::Value::String(value.clone()));
        }
    }
    serde_json::Value::Object(out)
}

/// One parsed capture: samples plus the raw key list and boundary notes.
pub(crate) struct ParsedSp {
    pub samples: Vec<SpSample>,
    pub raw_keys: Vec<String>,
    pub boundaries: Vec<String>,
    /// Every `key=value` of each block, in sample order. The series file records these per metric;
    /// the envelope keeps the frozen `device.perf.sp.data` shape.
    pub values: Vec<std::collections::BTreeMap<String, String>>,
}

/// Parse `order:<n> <key>=<value>` lines into sample blocks.
///
/// A block starts at `timestamp`, the first key every modern `SP_daemon` sample carries; older
/// ROMs that print no timestamp are split on a repeated `TotalcpuUsage` instead (the rule this
/// slice shipped with). Keys the slice does not model stay in `SpSample::values`.
pub(crate) fn parse(output: &str) -> Result<ParsedSp, SpError> {
    let mut blocks: Vec<Vec<(String, String)>> = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut boundaries: Vec<String> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() || line == "command exec finished!" {
            continue;
        }
        let Some(rest) = line.strip_prefix("order:") else {
            continue;
        };
        let Some((_, pair)) = rest.split_once(' ') else {
            continue;
        };
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if !keys.iter().any(|known| known == key) {
            keys.push(key.to_string());
        }
        // A block-leading key that the current block already carries opens the next sample. This
        // holds whether the ROM prints `timestamp` first or last, and whether CPU keys come with
        // it (a legacy block with no timestamp is split on its second `TotalcpuUsage`).
        let starts_block = (key == "timestamp" || key == "TotalcpuUsage")
            && current.iter().any(|(known, _)| known == key);
        if starts_block {
            blocks.push(std::mem::take(&mut current));
        }
        current.push((key.to_string(), value.to_string()));
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    let mut samples = Vec::new();
    let mut block_values: Vec<std::collections::BTreeMap<String, String>> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let mut total = None;
        let mut ts_ms = None;
        let mut cores: std::collections::BTreeMap<u64, SpCore> = Default::default();
        let mut values: std::collections::BTreeMap<String, String> = Default::default();
        for (key, value) in block {
            values.insert(key.clone(), value.clone());
            if key == "TotalcpuUsage" {
                total = value.parse::<f64>().ok().map(|value| format!("{value:.2}"));
            } else if key == "timestamp" {
                ts_ms = value.parse::<u64>().ok();
            } else if let Some(rest) = key.strip_prefix("cpu") {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.is_empty() {
                    continue;
                }
                let Ok(id) = digits.parse::<u64>() else {
                    continue;
                };
                let suffix = &rest[digits.len()..];
                let row = cores.entry(id).or_insert(SpCore {
                    id,
                    freq_hz: None,
                    pct: None,
                });
                match suffix {
                    "Usage" => {
                        row.pct = value.parse::<f64>().ok().map(|value| format!("{value:.2}"));
                    }
                    "Frequency" => row.freq_hz = value.parse::<u64>().ok(),
                    _ => {}
                }
            }
        }
        if ts_ms.is_none() {
            boundaries.push(format!(
                "sp-daemon: sample {index} carried no timestamp field for this flag set"
            ));
        }
        samples.push(SpSample {
            index: index as u64,
            ts_ms,
            total_pct: total,
            cores: cores.into_values().collect(),
        });
        block_values.push(values);
    }
    Ok(ParsedSp {
        samples,
        raw_keys: keys,
        boundaries,
        values: block_values,
    })
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
