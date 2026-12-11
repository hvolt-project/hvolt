//! `hvolt analyze`: read one artifact and print what it contains. Offline by construction: the
//! command opens no device session, writes no file, and never injects input.

use std::path::Path;

use serde_json::Value;

use crate::support::result::Envelope;
use crate::support::result::Error;

#[path = "../analyze/mod.rs"]
pub(crate) mod kit;

/// Entry point for `hvolt analyze <path> [--json]`.
pub(crate) fn run(path: &str, json: bool) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let report = match kit::analyze(Path::new(path)) {
        Ok(report) => report,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze").fail(error.clone());
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).expect("envelope serialises")
                );
            }
            return Err(error);
        }
    };
    if json {
        let envelope = Envelope::new("analyze")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(report.data);
        println!(
            "{}",
            serde_json::to_string_pretty(&envelope).expect("envelope serialises")
        );
    } else {
        summary(&report);
    }
    Ok(())
}

fn summary(report: &kit::Report) {
    let data = &report.data;
    println!("kind: {}", text(data, "kind"));
    if text(data, "kind") == "trace" {
        println!(
            "skipped: {} comment/legend lines, {} blank lines",
            report.comments, report.blanks
        );
    }
    let input = &data["input"];
    println!(
        "input: {} ({} bytes, sha256 {}, {})",
        text(input, "path"),
        input["bytes"].as_u64().unwrap_or(0),
        text(input, "sha256"),
        text(input, "format")
    );
    if let Some(warnings) = data["warnings"].as_array() {
        for warning in warnings {
            if let Some(line) = warning.as_str() {
                println!("warning: {line}");
            }
        }
    }
    match text(data, "kind").as_str() {
        "trace" => {
            let trace = &data["trace"];
            let range = &trace["time_range"];
            println!(
                "trace: {} events, {} tasks, {} cpus; span {} ms ({} .. {} ms)",
                trace["event_count"].as_u64().unwrap_or(0),
                trace["task_count"].as_u64().unwrap_or(0),
                trace["cpu_count"].as_u64().unwrap_or(0),
                range["span_ms"].as_u64().unwrap_or(0),
                range["start_ms"].as_u64().unwrap_or(0),
                range["end_ms"].as_u64().unwrap_or(0)
            );
            println!("payload: {}", text(trace, "ftrace_path"));
            if let Some(events) = trace["events"].as_array() {
                let top: Vec<String> = events
                    .iter()
                    .take(5)
                    .map(|event| {
                        format!(
                            "{}={}",
                            text(event, "name"),
                            event["count"].as_u64().unwrap_or(0)
                        )
                    })
                    .collect();
                if !top.is_empty() {
                    println!("top events: {}", top.join(", "));
                }
            }
            println!(
                "unparsed lines: {}",
                trace["unparsed_lines"].as_u64().unwrap_or(0)
            );
        }
        "perf" => {
            let perf = &data["perf"];
            let samples = perf["samples"].as_u64().unwrap_or(0);
            match (perf["duration_s"].as_u64(), perf["interval_ms"].as_u64()) {
                (Some(duration), Some(interval)) => println!(
                    "perf: {samples} samples ({interval} ms interval, {duration} s requested)"
                ),
                _ => println!("perf: {samples} samples"),
            }
            if let Some(series) = perf["series"].as_array() {
                for row in series.iter().take(8) {
                    println!(
                        "  {}: min {} / max {} / avg {} {} ({} samples, last {})",
                        text(row, "name"),
                        text(row, "min"),
                        text(row, "max"),
                        text(row, "avg"),
                        text(row, "unit"),
                        row["count"].as_u64().unwrap_or(0),
                        text(row, "last")
                    );
                }
            }
            if perf["truncated"].as_bool().unwrap_or(false) {
                println!("note: the run is marked truncated");
            }
        }
        "diag" => {
            let diag = &data["diag"];
            println!(
                "diag: {} members, {} bytes, {} failed sections",
                diag["members"].as_u64().unwrap_or(0),
                diag["bytes"].as_u64().unwrap_or(0),
                diag["failed_count"].as_u64().unwrap_or(0)
            );
            if let Some(names) = diag["names"].as_array() {
                let listed: Vec<&str> = names.iter().filter_map(Value::as_str).take(8).collect();
                if !listed.is_empty() {
                    println!("members: {}", listed.join(", "));
                }
            }
        }
        "elf" => {
            let elf = &data["elf"];
            println!(
                "elf: {} {} {} ({}) {} ({}), {} sections, {} symbols in {} tables",
                text(elf, "class"),
                text(elf, "endian"),
                text(elf, "machine"),
                number_text(elf, "machine_id"),
                text(elf, "type"),
                number_text(elf, "type_id"),
                number_text(elf, "section_count"),
                number_text(elf, "symbol_count"),
                number_text(elf, "symbol_tables")
            );
            if let Some(build_id) = elf["build_id"].as_str() {
                println!("build-id: {build_id}");
            }
            if let Some(sections) = elf["sections"].as_array() {
                let listed: Vec<String> = sections
                    .iter()
                    .take(8)
                    .map(|section| {
                        format!("{}={}", text(section, "name"), number_text(section, "size"))
                    })
                    .collect();
                if !listed.is_empty() {
                    println!("sections: {}", listed.join(", "));
                }
            }
            if let Some(symbols) = elf["symbols"].as_array() {
                let listed: Vec<&str> = symbols.iter().filter_map(Value::as_str).take(8).collect();
                if !listed.is_empty() {
                    println!("symbols: {}", listed.join(", "));
                }
            }
        }
        "abc" => {
            let abc = &data["abc"];
            println!(
                "abc: version {} records {} classes {} methods {} strings {} bytes {} parseable {}",
                text(abc, "version"),
                number_text(abc, "records"),
                number_text(abc, "classes"),
                number_text(abc, "methods"),
                number_text(abc, "strings"),
                number_text(abc, "bytes"),
                abc["parseable"].as_bool().unwrap_or(false)
            );
            let conflicts = [
                ("record", number_text(abc, "record_conflicts")),
                ("class", number_text(abc, "class_conflicts")),
                ("method", number_text(abc, "method_conflicts")),
                ("string", number_text(abc, "string_anomalies")),
            ];
            let nonzero: Vec<String> = conflicts
                .iter()
                .filter(|(_, count)| count != "0")
                .map(|(name, count)| format!("{name} {count}"))
                .collect();
            if !nonzero.is_empty() {
                println!("conflicts: {}", nonzero.join(", "));
            }
        }
        "package" => {
            let package = &data["package"];
            println!(
                "package: {} entries, {} bytes, {} compressed (ratio {})",
                package["entries"].as_u64().unwrap_or(0),
                package["bytes"].as_u64().unwrap_or(0),
                package["compressed_bytes"].as_u64().unwrap_or(0),
                text(package, "compression_ratio")
            );
            if package["module"].is_object() {
                println!(
                    "module: bundle {} version {} minAPI {} targetAPI {}",
                    text(&package["module"], "bundle"),
                    text(&package["module"], "version"),
                    number_text(&package["module"], "minAPIVersion"),
                    number_text(&package["module"], "targetAPIVersion")
                );
            }
            if package["pack"].is_object() {
                println!(
                    "pack: {} ({})",
                    text(&package["pack"], "package"),
                    text(&package["pack"], "type")
                );
            }
            if let Some(abis) = package["abis"].as_array() {
                let listed: Vec<&str> = abis.iter().filter_map(Value::as_str).collect();
                println!(
                    "abis: {}",
                    if listed.is_empty() {
                        "none".to_string()
                    } else {
                        listed.join(", ")
                    }
                );
            }
            println!(
                "resources.index: {}",
                if package["resource_index"].as_bool().unwrap_or(false) {
                    "present"
                } else {
                    "absent"
                }
            );
            if let Some(duplicates) = package["duplicate_entries"].as_array() {
                let listed: Vec<&str> = duplicates.iter().filter_map(Value::as_str).collect();
                if !listed.is_empty() {
                    println!("duplicate entries: {}", listed.join(", "));
                }
            }
        }
        _ => {}
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn number_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_u64)
        .map(|number| number.to_string())
        .unwrap_or_default()
}

/// The skill payload sample: the same producer a real trace report uses, fed with synthetic
/// counts, so the registry gate and the skill document cannot drift from the shape.
#[cfg(test)]
pub(crate) fn sample_data() -> Value {
    kit::sample_payload()
}
