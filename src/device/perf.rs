//! `device perf sample`: a bounded, read-only performance time series.
//!
//! The device runs one tiny shell loop that prints timestamped `/proc/stat` and `/proc/meminfo`
//! snapshots (plus `/proc/loadavg` when the shell uid may read it). hvolt computes CPU use from
//! the jiffy deltas, keeps a manifest next to the series, and writes both atomically. A field the
//! device refuses to expose (this device denies `/proc/loadavg` to the shell uid) stays `null`
//! and is named in `permission_boundaries` — it is never replaced by a fabricated zero.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};
use crate::device::trace::write_atomic;

/// Caps: a request outside these is refused, never shortened.
pub(crate) const PERF_MAX_DURATION_S: u64 = 120;
pub(crate) const PERF_MIN_INTERVAL_MS: u64 = 100;
pub(crate) const PERF_MAX_INTERVAL_MS: u64 = 10_000;
pub(crate) const PERF_MAX_SAMPLES: u64 = 600;

/// What the caller asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PerfRequest {
    pub duration_s: u64,
    pub interval_ms: u64,
}

impl PerfRequest {
    pub(crate) fn new(
        duration_s: Option<u64>,
        interval_ms: Option<u64>,
    ) -> Result<Self, PerfError> {
        let duration_s = duration_s.unwrap_or(5);
        if duration_s == 0 || duration_s > PERF_MAX_DURATION_S {
            return Err(PerfError::Usage(format!(
                "duration must be 1..={PERF_MAX_DURATION_S} seconds, got {duration_s}"
            )));
        }
        let interval_ms = interval_ms.unwrap_or(500);
        if !(PERF_MIN_INTERVAL_MS..=PERF_MAX_INTERVAL_MS).contains(&interval_ms) {
            return Err(PerfError::Usage(format!(
                "interval must be {PERF_MIN_INTERVAL_MS}..={PERF_MAX_INTERVAL_MS} ms, got {interval_ms}"
            )));
        }
        let samples = duration_s * 1000 / interval_ms + 1;
        if samples > PERF_MAX_SAMPLES {
            return Err(PerfError::Usage(format!(
                "duration/interval would take {samples} samples, above the {PERF_MAX_SAMPLES} cap"
            )));
        }
        Ok(Self {
            duration_s,
            interval_ms,
        })
    }

    pub(crate) fn samples(&self) -> u64 {
        self.duration_s * 1000 / self.interval_ms + 1
    }

    /// The device script: timestamps in ms, then `/proc/stat`, memory and (best effort) load.
    pub(crate) fn script(&self) -> String {
        let sleep = format!("{:.3}", self.interval_ms as f64 / 1000.0);
        format!(
            "i=0; n={n}; while [ $i -lt $n ]; do printf '__HV_T %s\\n' \"$(date +%s%N)\"; cat /proc/stat; printf '__HV_M\\n'; grep -E 'MemTotal|MemAvailable' /proc/meminfo; printf '__HV_L\\n'; cat /proc/loadavg 2>/dev/null || printf '__HV_LOAD_DENIED\\n'; printf '__HV_END\\n'; i=$((i+1)); if [ $i -lt $n ]; then sleep {sleep}; fi; done",
            n = self.samples(),
            sleep = sleep
        )
    }

    pub(crate) fn idle(&self) -> Duration {
        Duration::from_secs(self.duration_s + 60)
    }
}

/// One sample. CPU percentages of the first sample are `null` (no previous jiffies to subtract).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sample {
    pub t_ms: u64,
    pub cpu_pct: Option<f64>,
    pub cores: Vec<CoreSample>,
    pub load1: Option<f64>,
    pub load5: Option<f64>,
    pub load15: Option<f64>,
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CoreSample {
    pub core: String,
    pub pct: Option<f64>,
}

/// The completed series plus where it was written.
#[derive(Debug, Clone)]
pub(crate) struct PerfSeries {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub csv_path: Option<PathBuf>,
    pub csv_sha256: Option<String>,
    pub manifest_path: PathBuf,
    pub manifest_sha256: String,
    pub request: PerfRequest,
    pub samples: Vec<Sample>,
    pub cores: Vec<String>,
    pub permission_boundaries: Vec<String>,
}

#[derive(Debug)]
pub(crate) enum PerfError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
    Io(String),
}

impl std::fmt::Display for PerfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PerfError::Usage(text)
            | PerfError::Transport(text)
            | PerfError::Remote(text)
            | PerfError::Permission(text)
            | PerfError::Protocol(text)
            | PerfError::Io(text) => f.write_str(text),
        }
    }
}

impl From<crate::device::trace::TraceError> for PerfError {
    fn from(error: crate::device::trace::TraceError) -> Self {
        match error {
            crate::device::trace::TraceError::Io(text) => PerfError::Io(text),
            crate::device::trace::TraceError::Usage(text) => PerfError::Usage(text),
            other => PerfError::Protocol(other.to_string()),
        }
    }
}

impl From<ShellError> for PerfError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => PerfError::Transport(error.to_string()),
            _ => PerfError::Remote(error.to_string()),
        }
    }
}

/// Sample the device, then write JSON (and optionally CSV) plus the manifest.
pub(crate) fn run(
    conn: &mut HdcConn,
    request: &PerfRequest,
    json_path: &Path,
    csv_path: Option<&Path>,
    idle: Duration,
) -> Result<PerfSeries, PerfError> {
    let script = request.script();
    let argv = vec!["sh".to_string(), "-c".to_string(), script];
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).trim().to_string();
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&output) => return Err(PerfError::Permission(output)),
        ShellEnd::Exited(_) => return Err(PerfError::Remote(output)),
        end => {
            return Err(PerfError::Transport(format!(
                "sampling loop ended without an exit status ({end:?})"
            )))
        }
    }
    let (samples, boundaries) = parse(&output)?;
    if samples.is_empty() {
        return Err(PerfError::Protocol(
            "the device printed no complete sample block".to_string(),
        ));
    }
    if samples.len() as u64 != request.samples() {
        return Err(PerfError::Protocol(format!(
            "asked for {} samples, parsed {}",
            request.samples(),
            samples.len()
        )));
    }

    let cores: Vec<String> = samples
        .first()
        .map(|sample| sample.cores.iter().map(|core| core.core.clone()).collect())
        .unwrap_or_default();
    let body = series_json(None, request, &samples, &cores, &boundaries);
    let body = serde_json::to_vec_pretty(&body)
        .map_err(|error| PerfError::Protocol(format!("series json: {error}")))?;
    // The series is public data (no credentials); write there atomically, then CSV, then manifest.
    write_atomic(json_path, &body)?;
    let sha256 = hex(&Sha256::digest(&body));

    let mut csv_sha256 = None;
    if let Some(csv_path) = csv_path {
        let csv = series_csv(&samples, &cores);
        write_atomic(csv_path, csv.as_bytes())?;
        csv_sha256 = Some(hex(&Sha256::digest(csv.as_bytes())));
    }

    let manifest = serde_json::json!({
        "schema": "hvolt.perf/v1",
        "created_at": now_epoch(),
        "created_at_utc": crate::device::diag::utc_string(now_epoch()),
        "command": ["device", "perf", "sample", "-d", request.duration_s.to_string(), "-i", request.interval_ms.to_string()],
        "device_script": request.script(),
        "duration_s": request.duration_s,
        "interval_ms": request.interval_ms,
        "samples": samples.len(),
        "cores": cores,
        "units": {
            "t_ms": "unix epoch milliseconds (device clock)",
            "cpu_pct": "percent with two decimals, as a decimal string (100 * busy_delta / total_delta)",
            "load1/5/15": "run-queue averages from /proc/loadavg, two-decimal strings",
            "mem_total_kb/mem_available_kb": "kilobytes from /proc/meminfo",
        },
        "series": {
            "path": json_path.display().to_string(),
            "bytes": body.len(),
            "sha256": sha256,
        },
        "csv": csv_path.map(|path| serde_json::json!({
            "path": path.display().to_string(),
            "bytes": std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0),
            "sha256": csv_sha256,
        })),
        "truncated": false,
        "truncation_reason": null,
        "boundaries": {
            "max_duration_s": PERF_MAX_DURATION_S,
            "min_interval_ms": PERF_MIN_INTERVAL_MS,
            "max_interval_ms": PERF_MAX_INTERVAL_MS,
            "max_samples": PERF_MAX_SAMPLES,
            "note": "requests outside the caps are refused, never shortened",
        },
        "permission_boundaries": boundaries,
        "device_output_preview": preview(&output),
    });
    let manifest_body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| PerfError::Protocol(format!("manifest json: {error}")))?;
    let manifest_path = PathBuf::from(format!("{}.manifest.json", json_path.display()));
    write_atomic(&manifest_path, &manifest_body)?;

    Ok(PerfSeries {
        path: json_path.to_path_buf(),
        bytes: body.len() as u64,
        sha256,
        csv_path: csv_path.map(Path::to_path_buf),
        csv_sha256,
        manifest_path,
        manifest_sha256: hex(&Sha256::digest(&manifest_body)),
        request: *request,
        cores,
        samples,
        permission_boundaries: boundaries,
    })
}

pub(crate) fn series_json(
    serial: Option<String>,
    request: &PerfRequest,
    samples: &[Sample],
    cores: &[String],
    boundaries: &[String],
) -> serde_json::Value {
    let rows: Vec<serde_json::Value> = samples
        .iter()
        .map(|sample| {
            serde_json::json!({
                "t_ms": sample.t_ms,
                "cpu_pct": sample.cpu_pct.map(|value| format!("{value:.2}")),
                "load1": sample.load1.map(|value| format!("{value:.2}")),
                "load5": sample.load5.map(|value| format!("{value:.2}")),
                "load15": sample.load15.map(|value| format!("{value:.2}")),
                "mem_total_kb": sample.mem_total_kb,
                "mem_available_kb": sample.mem_available_kb,
                "cores": sample.cores.iter().map(|core| serde_json::json!({
                    "core": core.core,
                    "pct": core.pct.map(|value| format!("{value:.2}")),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.perf/v1",
        "serial": serial,
        "duration_s": request.duration_s,
        "interval_ms": request.interval_ms,
        "samples": rows,
        "count": samples.len(),
        "cores": cores,
        "permission_boundaries": boundaries,
    })
}

pub(crate) fn series_csv(samples: &[Sample], cores: &[String]) -> String {
    let mut out = String::from("t_ms,cpu_pct,load1,load5,load15,mem_total_kb,mem_available_kb");
    for core in cores {
        out.push(',');
        out.push_str(core);
    }
    out.push('\n');
    for sample in samples {
        out.push_str(&sample.t_ms.to_string());
        out.push(',');
        out.push_str(&opt_num(sample.cpu_pct));
        out.push(',');
        out.push_str(&opt_num(sample.load1));
        out.push(',');
        out.push_str(&opt_num(sample.load5));
        out.push(',');
        out.push_str(&opt_num(sample.load15));
        out.push(',');
        out.push_str(&sample.mem_total_kb.to_string());
        out.push(',');
        out.push_str(&sample.mem_available_kb.to_string());
        for core in cores {
            out.push(',');
            let pct = sample
                .cores
                .iter()
                .find(|row| &row.core == core)
                .and_then(|row| row.pct);
            out.push_str(&opt_num(pct));
        }
        out.push('\n');
    }
    out
}

fn opt_num(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.2}"),
        None => String::new(),
    }
}

/// Split the loop's output into blocks and build samples from consecutive jiffy snapshots.
pub(crate) fn parse(output: &str) -> Result<(Vec<Sample>, Vec<String>), PerfError> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("__HV_T ") {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            current.push_str("T ");
            current.push_str(rest);
            current.push('\n');
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    let mut raw: Vec<RawSample> = Vec::new();
    let mut boundaries: Vec<String> = Vec::new();
    let mut load_denied = false;
    for block in &blocks {
        let Some(sample) = parse_block(block, &mut load_denied)? else {
            continue;
        };
        raw.push(sample);
    }
    if load_denied {
        boundaries
            .push("load1/5/15: /proc/loadavg is not readable by the device shell uid".to_string());
    }
    if raw.is_empty() {
        return Ok((Vec::new(), boundaries));
    }

    let mut samples = Vec::with_capacity(raw.len());
    for index in 0..raw.len() {
        let mut cores = Vec::new();
        for (name, cpu) in &raw[index].cpus {
            let pct = if index == 0 {
                None
            } else {
                let previous = raw[index - 1]
                    .cpus
                    .iter()
                    .find(|(previous_name, _)| previous_name == name)
                    .map(|(_, cpu)| *cpu);
                previous.map(|previous| delta_pct(previous, *cpu))
            };
            cores.push(CoreSample {
                core: name.clone(),
                pct,
            });
        }
        let cpu_pct = if index == 0 {
            None
        } else {
            Some(delta_pct(raw[index - 1].total, raw[index].total))
        };
        samples.push(Sample {
            t_ms: raw[index].t_ms,
            cpu_pct,
            cores,
            load1: raw[index].load.map(|load| load.0),
            load5: raw[index].load.map(|load| load.1),
            load15: raw[index].load.map(|load| load.2),
            mem_total_kb: raw[index].mem_total_kb,
            mem_available_kb: raw[index].mem_available_kb,
        });
    }
    Ok((samples, boundaries))
}

#[derive(Debug, Clone, Copy)]
struct CpuTimes {
    total: u64,
    idle: u64,
}

#[derive(Debug)]
struct RawSample {
    t_ms: u64,
    total: CpuTimes,
    cpus: Vec<(String, CpuTimes)>,
    load: Option<(f64, f64, f64)>,
    mem_total_kb: u64,
    mem_available_kb: u64,
}

fn delta_pct(previous: CpuTimes, current: CpuTimes) -> f64 {
    let total = current.total.saturating_sub(previous.total);
    let idle = current.idle.saturating_sub(previous.idle);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(idle);
    (busy as f64) * 100.0 / (total as f64)
}

fn parse_block(block: &str, load_denied: &mut bool) -> Result<Option<RawSample>, PerfError> {
    let mut lines = block.lines();
    let first = lines.next().unwrap_or_default();
    let Some(stamp) = first.strip_prefix("T ") else {
        return Ok(None);
    };
    let t_ms = stamp.parse::<u64>().map_err(|_| {
        PerfError::Protocol(format!("sample timestamp is not an integer: {stamp:?}"))
    })?;
    let t_ms = t_ms / 1_000_000; // the device prints nanoseconds
    let mut total = None;
    let mut cpus = Vec::new();
    let mut mem_total_kb = None;
    let mut mem_available_kb = None;
    let mut load = None;
    let mut phase = "stat";
    for line in lines {
        match line {
            "__HV_M" => {
                phase = "mem";
                continue;
            }
            "__HV_L" => {
                phase = "load";
                continue;
            }
            "__HV_END" | "" => continue,
            _ => {}
        }
        match phase {
            "stat" => {
                if let Some(rest) = line.strip_prefix("cpu") {
                    // `cpu ` is the aggregate line; `cpuN ` is one core.
                    let aggregate = rest.starts_with(char::is_whitespace);
                    let mut fields = rest.split_whitespace();
                    let name = if aggregate {
                        String::new()
                    } else {
                        fields.next().unwrap_or_default().to_string()
                    };
                    let numbers: Vec<u64> = fields
                        .filter_map(|field| field.parse::<u64>().ok())
                        .collect();
                    if numbers.len() < 4 {
                        continue;
                    }
                    let cpu = CpuTimes {
                        total: numbers.iter().sum(),
                        idle: numbers[3] + numbers.get(4).copied().unwrap_or(0),
                    };
                    if aggregate {
                        total = Some(cpu);
                    } else {
                        cpus.push((format!("core{name}"), cpu));
                    }
                }
            }
            "mem" => {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    mem_total_kb = rest.trim().trim_end_matches(" kB").trim().parse().ok();
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    mem_available_kb = rest.trim().trim_end_matches(" kB").trim().parse().ok();
                }
            }
            "load" => {
                if line.contains("__HV_LOAD_DENIED") {
                    *load_denied = true;
                } else {
                    let numbers: Vec<f64> = line
                        .split_whitespace()
                        .take(3)
                        .filter_map(|field| field.parse::<f64>().ok())
                        .collect();
                    if numbers.len() == 3 {
                        load = Some((numbers[0], numbers[1], numbers[2]));
                    }
                }
            }
            _ => {}
        }
    }
    let Some(total) = total else {
        return Ok(None);
    };
    let (Some(mem_total_kb), Some(mem_available_kb)) = (mem_total_kb, mem_available_kb) else {
        return Ok(None);
    };
    Ok(Some(RawSample {
        t_ms,
        total,
        cpus,
        load,
        mem_total_kb,
        mem_available_kb,
    }))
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

fn preview(text: &str) -> String {
    text.chars().take(600).collect()
}
