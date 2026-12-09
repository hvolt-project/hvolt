//! Performance analysis: the `hvt.perf/v1` series (JSON or CSV) and its manifest.
//!
//! A series is a table of samples; this module reduces every numeric column to count/min/max/avg
//! and carries the manifest's permission boundaries and truncation facts. There is no verdict.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::{code, Error, Input, Kind};

pub(crate) fn owns(schema: &str) -> bool {
    matches!(schema, "hvolt.perf/v1" | "hvt.perf/v1")
}

const KNOWN: [(&str, &str); 6] = [
    ("cpu_pct", "%"),
    ("load1", ""),
    ("load5", ""),
    ("load15", ""),
    ("mem_total_kb", "kB"),
    ("mem_available_kb", "kB"),
];

pub(crate) fn analyze_series(path: &Path, value: &Value, input: Input) -> Result<Value, Error> {
    let (perf, warnings) = series_report(value)?;
    let mut warnings = warnings;
    if let Some(boundaries) = value.get("permission_boundaries").and_then(Value::as_array) {
        if boundaries.is_empty() {
            warnings.push("the series records no permission boundaries".to_string());
        }
    }
    let _ = path;
    Ok(super::payload(
        Kind::Perf,
        &input,
        None,
        Some(perf),
        None,
        warnings,
    ))
}

pub(crate) fn analyze_manifest(
    manifest_path: &Path,
    manifest: &Value,
    given: &Path,
    input: Input,
) -> Result<Value, Error> {
    let series_path = series_path(manifest_path, manifest, given);
    let series = super::read_json(&series_path).map_err(|error| {
        Error::new(
            code("ANALYZE.PERF"),
            format!(
                "`{}` names a series this analyzer cannot read: {error}",
                series_path.display()
            ),
        )
    })?;
    let (mut perf, mut warnings) = series_report(&series)?;

    if let Some(boundaries) = manifest
        .get("permission_boundaries")
        .and_then(Value::as_array)
    {
        perf["boundaries"] = Value::Array(boundaries.clone());
    }
    if let Some(truncated) = manifest.get("truncated").and_then(Value::as_bool) {
        perf["truncated"] = json!(truncated);
        if truncated {
            let reason = manifest
                .get("truncation_reason")
                .and_then(Value::as_str)
                .unwrap_or("the manifest records a truncation without a reason");
            warnings.push(format!("the run was truncated: {reason}"));
        }
    }
    if let Some(duration) = manifest.get("duration_s").and_then(Value::as_u64) {
        perf["duration_s"] = json!(duration);
    }
    if let Some(interval) = manifest.get("interval_ms").and_then(Value::as_u64) {
        perf["interval_ms"] = json!(interval);
    }
    if let Some(declared) = manifest
        .get("series")
        .and_then(|series| series.get("sha256"))
        .and_then(Value::as_str)
    {
        let actual = super::identity(&series_path, "perf-json")?.sha256;
        if declared != actual {
            warnings.push(format!(
                "manifest series sha256 {declared} does not match {}",
                actual
            ));
        }
    }
    Ok(super::payload(
        Kind::Perf,
        &input,
        None,
        Some(perf),
        None,
        warnings,
    ))
}

pub(crate) fn analyze_csv(path: &Path, input: Input) -> Result<Value, Error> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        Error::new(
            code("ANALYZE.PERF"),
            format!("cannot read `{}`: {error}", path.display()),
        )
    })?;
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header: Vec<String> = lines
        .next()
        .ok_or_else(|| Error::new(code("ANALYZE.PERF"), "the CSV is empty"))?
        .split(',')
        .map(|cell| cell.trim().to_string())
        .collect();
    let mut columns: Vec<Vec<f64>> = vec![Vec::new(); header.len()];
    for line in lines {
        for (index, cell) in line.split(',').enumerate() {
            if index >= columns.len() {
                break;
            }
            if let Ok(number) = cell.trim().parse::<f64>() {
                columns[index].push(number);
            }
        }
    }
    let series = rows_from_columns(&header, &columns);
    let samples = columns.first().map(Vec::len).unwrap_or(0);
    let perf = json!({
        "format": "csv",
        "samples": samples,
        "cores": core_columns(&header),
        "series": series,
        "boundaries": [],
        "truncated": false,
        "duration_s": Value::Null,
        "interval_ms": Value::Null,
    });
    Ok(super::payload(
        Kind::Perf,
        &input,
        None,
        Some(perf),
        None,
        Vec::new(),
    ))
}

fn series_report(value: &Value) -> Result<(Value, Vec<String>), Error> {
    let samples = value
        .get("samples")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::new(code("ANALYZE.PERF"), "the series has no `samples` array"))?;
    if samples.is_empty() {
        return Err(Error::new(
            code("ANALYZE.PERF"),
            "the series has no samples to summarize",
        ));
    }
    let mut columns: Vec<Vec<f64>> = vec![Vec::new(); KNOWN.len()];
    let mut core_values: Vec<(String, Vec<f64>)> = Vec::new();
    for sample in samples {
        for (index, (key, _)) in KNOWN.iter().enumerate() {
            if let Some(number) = number_of(sample.get(*key)) {
                columns[index].push(number);
            }
        }
        if let Some(cores) = sample.get("cores").and_then(Value::as_array) {
            for core in cores {
                let Some(name) = core.get("core").and_then(Value::as_str) else {
                    continue;
                };
                let Some(number) = number_of(core.get("pct")) else {
                    continue;
                };
                match core_values
                    .iter_mut()
                    .find(|(existing, _)| existing == name)
                {
                    Some((_, values)) => values.push(number),
                    None => core_values.push((name.to_string(), vec![number])),
                }
            }
        }
    }
    let mut header: Vec<String> = KNOWN.iter().map(|(key, _)| key.to_string()).collect();
    let mut units: Vec<String> = KNOWN.iter().map(|(_, unit)| unit.to_string()).collect();
    let mut all_columns = columns;
    for (name, values) in core_values {
        header.push(name);
        units.push("%".to_string());
        all_columns.push(values);
    }
    let rows = rows_from_columns_units(&header, &units, &all_columns);
    let cores = value
        .get("cores")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let boundaries = value
        .get("permission_boundaries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let perf = json!({
        "format": "json",
        "samples": samples.len(),
        "cores": cores,
        "series": rows,
        "boundaries": boundaries,
        "truncated": false,
        "duration_s": value.get("duration_s").and_then(Value::as_u64).map(Value::from).unwrap_or(Value::Null),
        "interval_ms": value.get("interval_ms").and_then(Value::as_u64).map(Value::from).unwrap_or(Value::Null),
    });
    Ok((perf, Vec::new()))
}

fn rows_from_columns(header: &[String], columns: &[Vec<f64>]) -> Vec<Value> {
    let units: Vec<String> = header
        .iter()
        .map(|name| {
            if name == "cpu_pct" || name.starts_with("cpu") {
                "%"
            } else if name.starts_with("mem_") {
                "kB"
            } else {
                ""
            }
        })
        .map(str::to_string)
        .collect();
    rows_from_columns_units(header, &units, columns)
}

fn rows_from_columns_units(
    header: &[String],
    units: &[String],
    columns: &[Vec<f64>],
) -> Vec<Value> {
    let mut rows = Vec::new();
    for (index, values) in columns.iter().enumerate() {
        if values.is_empty() || header.get(index).map(String::as_str) == Some("t_ms") {
            continue;
        }
        let unit = units.get(index).cloned().unwrap_or_default();
        let (min, max, avg, last) = stats(values);
        rows.push(json!({
            "name": header.get(index).cloned().unwrap_or_default(),
            "unit": unit,
            "count": values.len() as u64,
            "min": format_value(min, &unit),
            "max": format_value(max, &unit),
            "avg": format_value(avg, &unit),
            "last": format_value(last, &unit),
        }));
    }
    rows
}

fn stats(values: &[f64]) -> (f64, f64, f64, f64) {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for value in values {
        min = min.min(*value);
        max = max.max(*value);
        sum += *value;
    }
    let avg = sum / values.len() as f64;
    let last = *values.last().unwrap_or(&0.0);
    (min, max, avg, last)
}

fn format_value(value: f64, unit: &str) -> String {
    if unit == "kB" {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn number_of(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn core_columns(header: &[String]) -> Vec<String> {
    header
        .iter()
        .filter(|name| {
            name.as_str() != "t_ms" && !KNOWN.iter().any(|(key, _)| key == &name.as_str())
        })
        .cloned()
        .collect()
}

fn series_path(manifest_path: &Path, manifest: &Value, given: &Path) -> PathBuf {
    if let Some(path) = manifest
        .get("series")
        .and_then(|series| series.get("path"))
        .and_then(Value::as_str)
    {
        let candidate = PathBuf::from(path);
        if candidate.is_file() {
            return candidate;
        }
        if let Some(parent) = manifest_path.parent() {
            let joined = parent.join(&candidate);
            if joined.is_file() {
                return joined;
            }
        }
    }
    let text = given.to_string_lossy();
    match text.strip_suffix(".manifest.json") {
        Some(stem) => PathBuf::from(stem),
        None => given.to_path_buf(),
    }
}
