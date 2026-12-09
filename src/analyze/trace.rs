//! Trace analysis: read a `hvt.trace/v1` manifest, parse the adjacent ftrace text, and count
//! events, tasks, CPUs and the time range. Nothing here decides pass or fail.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::{json, Value};

use super::{code, sha256_hex, Error, Input, Kind, MAX_TRACE_LINES};

/// The schemas this analyzer accepts (the device writer spells it `hvolt`, the design notes use
/// the shorter `hvt`; both name the same contract).
pub(crate) fn owns(schema: &str) -> bool {
    matches!(schema, "hvolt.trace/v1" | "hvt.trace/v1")
}

static LINE: LazyLock<Regex> = LazyLock::new(|| {
    // Real hitrace lines carry an optional `(tgid)` between `comm-pid` and `[cpu]`:
    //    hilogd.output-23724   (    538) [001] .... 883257.283718: sched_switch: ...
    // The tgid is either a number or a dash run (`(-----)` for a task without one).
    Regex::new(
        r"^(.+)-(\d+)\s+(?:\(\s*[\d-]+\s*\)\s+)?\[(\d+)\]\s+\S+\s+(\d+\.\d+):\s+([A-Za-z0-9_.]+):",
    )
    .expect("the ftrace line pattern is valid")
});

const MAX_LISTED_EVENTS: usize = 50;
const MAX_LISTED_TASKS: usize = 50;
const MAX_TRACE_BYTES: u64 = 512 * 1024 * 1024;

pub(crate) fn analyze(
    manifest_path: &Path,
    manifest: &Value,
    given: &Path,
    input: Input,
) -> Result<super::Report, Error> {
    let ftrace = ftrace_path(given);
    if !ftrace.is_file() {
        return Err(Error::new(
            code("ANALYZE.TRACE"),
            format!(
                "`{}` declares a trace but the payload `{}` is missing",
                manifest_path.display(),
                ftrace.display()
            ),
        ));
    }
    let parsed = parse(&ftrace)?;

    let mut warnings = Vec::new();
    if let Some(declared) = manifest.get("sha256").and_then(Value::as_str) {
        if declared != parsed.sha256 {
            warnings.push(format!(
                "manifest sha256 {declared} does not match the payload {}",
                parsed.sha256
            ));
        }
    }
    if let Some(declared) = manifest.get("bytes").and_then(Value::as_u64) {
        if declared != parsed.bytes {
            warnings.push(format!(
                "manifest bytes {declared} does not match the payload {}",
                parsed.bytes
            ));
        }
    }

    let categories = string_list(manifest.get("categories"));
    let duration_s = manifest
        .get("duration_s")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let buffer_kb = manifest
        .get("buffer_kb")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let truncated = manifest
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let events: Vec<Value> = top(&parsed.events, MAX_LISTED_EVENTS)
        .into_iter()
        .map(|(name, count)| json!({"name": name, "count": count}))
        .collect();
    let mut task_rows: Vec<((String, u32), u64)> = parsed
        .tasks
        .iter()
        .map(|(key, count)| (key.clone(), *count))
        .collect();
    task_rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let tasks: Vec<Value> = task_rows
        .iter()
        .take(MAX_LISTED_TASKS)
        .map(|((task, pid), count)| json!({"task": task, "pid": pid, "count": count}))
        .collect();
    let cpus: Vec<Value> = parsed
        .cpus
        .iter()
        .map(|(cpu, count)| json!({"cpu": cpu, "count": count}))
        .collect();

    let (start_ms, end_ms) = match (parsed.start_ms, parsed.end_ms) {
        (Some(start), Some(end)) => (start, end),
        _ => (0, 0),
    };
    let span_ms = end_ms.saturating_sub(start_ms);

    let trace = json!({
        "manifest_path": manifest_path.display().to_string(),
        "ftrace_path": ftrace.display().to_string(),
        "bytes": parsed.bytes,
        "sha256": parsed.sha256,
        "categories": categories,
        "duration_s": duration_s,
        "buffer_kb": buffer_kb,
        "truncated": truncated,
        "event_count": events.len() as u64,
        "task_count": parsed.tasks.len() as u64,
        "cpu_count": parsed.cpus.len() as u64,
        "time_range": {"start_ms": start_ms, "end_ms": end_ms, "span_ms": span_ms},
        "events": events,
        "tasks": tasks,
        "cpus": cpus,
        "unparsed_lines": parsed.unparsed,
    });
    Ok(super::Report {
        data: super::payload(Kind::Trace, &input, Some(trace), None, None, warnings),
        comments: parsed.comments,
        blanks: parsed.blanks,
    })
}

fn ftrace_path(given: &Path) -> PathBuf {
    let text = given.to_string_lossy();
    match text.strip_suffix(".manifest.json") {
        Some(stem) => PathBuf::from(stem),
        None => given.to_path_buf(),
    }
}

pub(super) struct Parsed {
    pub(super) bytes: u64,
    pub(super) sha256: String,
    pub(super) events: BTreeMap<String, u64>,
    pub(super) tasks: BTreeMap<(String, u32), u64>,
    pub(super) cpus: BTreeMap<u32, u64>,
    pub(super) start_ms: Option<u64>,
    pub(super) end_ms: Option<u64>,
    pub(super) unparsed: u64,
    pub(super) comments: u64,
    pub(super) blanks: u64,
}

pub(super) fn parse(path: &Path) -> Result<Parsed, Error> {
    let meta = std::fs::metadata(path).map_err(|error| {
        Error::new(
            code("ANALYZE.TRACE"),
            format!("cannot read `{}`: {error}", path.display()),
        )
    })?;
    if meta.len() > MAX_TRACE_BYTES {
        return Err(Error::new(
            code("ANALYZE.TRACE"),
            format!(
                "`{}` is {} bytes, above the {MAX_TRACE_BYTES}-byte trace cap",
                path.display(),
                meta.len()
            ),
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        Error::new(
            code("ANALYZE.TRACE"),
            format!("cannot read `{}`: {error}", path.display()),
        )
    })?;
    let sha256 = sha256_hex(&bytes);

    let mut out = Parsed {
        bytes: bytes.len() as u64,
        sha256,
        events: BTreeMap::new(),
        tasks: BTreeMap::new(),
        cpus: BTreeMap::new(),
        start_ms: None,
        end_ms: None,
        unparsed: 0,
        comments: 0,
        blanks: 0,
    };
    let mut lines: u64 = 0;
    for line in BufReader::new(bytes.as_slice()).lines() {
        let line = line.map_err(|error| {
            Error::new(
                code("ANALYZE.TRACE"),
                format!("cannot read `{}`: {error}", path.display()),
            )
        })?;
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            // Blank lines are padding, not unparsed content: count them apart.
            out.blanks += 1;
            continue;
        }
        if trimmed.starts_with('#') {
            // `# tracer: nop` and the flag legend hitrace writes at the head of every capture.
            out.comments += 1;
            continue;
        }
        lines += 1;
        if lines > MAX_TRACE_LINES {
            break;
        }
        let Some(captures) = LINE.captures(&line) else {
            out.unparsed += 1;
            continue;
        };
        let comm = captures
            .get(1)
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();
        let pid: u32 = captures
            .get(2)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        let cpu: u32 = captures
            .get(3)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        let seconds: f64 = captures
            .get(4)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0.0);
        let event = captures
            .get(5)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let ms = (seconds * 1000.0).round().max(0.0) as u64;
        out.start_ms = Some(out.start_ms.map_or(ms, |start| start.min(ms)));
        out.end_ms = Some(out.end_ms.map_or(ms, |end| end.max(ms)));
        *out.events.entry(event).or_insert(0) += 1;
        *out.tasks.entry((comm, pid)).or_insert(0) += 1;
        *out.cpus.entry(cpu).or_insert(0) += 1;
    }
    Ok(out)
}

fn top(map: &BTreeMap<String, u64>, limit: usize) -> Vec<(String, u64)> {
    let mut rows: Vec<(String, u64)> = map.iter().map(|(k, v)| (k.clone(), *v)).collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    rows.truncate(limit);
    rows
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}
