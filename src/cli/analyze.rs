//! `hvolt analyze`: read one artifact and print what it contains. Offline by construction: the
//! command opens no device session, writes no file, and never injects input.

use std::path::Path;

use serde_json::Value;

use crate::sign::elf_sign::inspect_elf_signature;
use crate::sign::elf_sign::ElfSignatureInfo;
use crate::support::result::Envelope;
use crate::support::result::Error;

#[path = "../analyze/mod.rs"]
pub(crate) mod kit;

/// The version tag the `--elf-sign` payload carries in `data.schema`.
const ELF_SIGN_SCHEMA_V1: &str = "hvolt.analyze.elf-sign/v1";

/// Entry point for `hvolt analyze <path> [--elf-sign] [--json]`.
pub(crate) fn run(path: &str, elf_sign: bool, json: bool) -> Result<(), Error> {
    if elf_sign {
        return elf_sign_run(path, json);
    }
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

/// `hvolt analyze <file> --elf-sign`: verify the trailing ELF sign block and report it.
///
/// Read-only: the bytes are read once, `hapsigner` verifies them in-process, and no process is
/// spawned (the SDK `verify-app` binary is not an oracle here). An unsigned or non-ELF input is
/// a contract error, never a panic and never a partial payload.
fn elf_sign_run(path: &str, json: bool) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let data = match elf_sign_data(Path::new(path)) {
        Ok(data) => data,
        Err(error) => {
            if json {
                let envelope = Envelope::new("analyze.elf-sign")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).expect("envelope serialises")
                );
            }
            return Err(error);
        }
    };
    if json {
        let envelope = Envelope::new("analyze.elf-sign")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(data);
        println!(
            "{}",
            serde_json::to_string_pretty(&envelope).expect("envelope serialises")
        );
    } else {
        elf_sign_summary(&data);
    }
    Ok(())
}

/// Read `path` once, verify its sign block, and project the facts into the payload.
fn elf_sign_data(path: &Path) -> Result<Value, Error> {
    let bytes = std::fs::read(path).map_err(|error| {
        Error::new(
            kit::code("ANALYZE.INPUT"),
            format!("cannot read `{}`: {error}", path.display()),
        )
    })?;
    let info = inspect_elf_signature(&bytes)
        .map_err(|detail| Error::new(kit::code("ANALYZE.ELF"), detail))?;
    let input = kit::Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: kit::sha256_hex(&bytes),
        format: "elf".to_string(),
    };
    Ok(elf_sign_payload(&input, &info))
}

/// One `hvolt.analyze.elf-sign/v1` payload: the input identity plus what the block proves.
fn elf_sign_payload(input: &kit::Input, info: &ElfSignatureInfo) -> Value {
    serde_json::json!({
        "schema": ELF_SIGN_SCHEMA_V1,
        "input": kit::input_value(input),
        "signed": info.signed,
        "format": info.format,
        "algorithm": info.algorithm,
        "certificate_count": info.certificate_count as u64,
        "has_profile": info.has_profile,
        "signing_block_version": info.signing_block_version,
        "property_count": info.property_count as u64,
    })
}

fn elf_sign_summary(data: &Value) {
    let input = &data["input"];
    println!(
        "input: {} ({} bytes, sha256 {})",
        text(input, "path"),
        input["bytes"].as_u64().unwrap_or(0),
        text(input, "sha256")
    );
    println!(
        "signed: yes ({} format, {} certificate(s), profile {}, {} property block(s))",
        text(data, "format"),
        data["certificate_count"].as_u64().unwrap_or(0),
        if data["has_profile"].as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        },
        data["property_count"].as_u64().unwrap_or(0)
    );
    println!(
        "algorithm: {}",
        data["algorithm"]
            .as_str()
            .unwrap_or("not reported by the profile")
    );
    println!(
        "signing block version: {}",
        data["signing_block_version"]
            .as_u64()
            .map(|version| version.to_string())
            .unwrap_or_else(|| "not reported for ELF".to_string())
    );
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

/// The skill payload sample for `analyze --elf-sign`: one profile-signed ELF, reported through
/// the same projection a real invocation uses.
#[cfg(test)]
pub(crate) fn sample_elf_sign_data() -> Value {
    let input = kit::Input {
        path: std::path::PathBuf::from("libs/arm64-v8a/libentry.so"),
        bytes: 4_821_333,
        sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9".to_string(),
        format: "elf".to_string(),
    };
    elf_sign_payload(
        &input,
        &ElfSignatureInfo {
            signed: true,
            format: "Elf".to_string(),
            algorithm: Some("SHA256withECDSA".to_string()),
            certificate_count: 1,
            has_profile: true,
            signing_block_version: None,
            property_count: 0,
        },
    )
}

#[cfg(test)]
mod elf_sign_tests {
    use super::*;
    use std::path::PathBuf;

    /// ELF magic followed by bytes that are not a sign head: the verifier refuses it as unsigned.
    const UNSIGNED_ELF: &[u8] =
        b"\x7fELF\x02\x01\x01\0hvolt cli elf fixture padded to thirty-two bytes";

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("cli-analyze-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn file(&self, name: &str, body: &[u8]) -> PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, body).expect("fixture");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn the_payload_satisfies_its_registered_shape() {
        let data = sample_elf_sign_data();
        assert_eq!(data["schema"], ELF_SIGN_SCHEMA_V1);
        assert_eq!(data["signed"], true);
        assert_eq!(data["format"], "Elf");
        assert_eq!(data["certificate_count"], 1);
        assert_eq!(data["has_profile"], true);
        assert!(data["signing_block_version"].is_null());
        let shape = crate::support::shapes::shape("analyze.elf-sign.data").expect("shape row");
        let schema = crate::support::registry_schema::render(shape);
        crate::support::registry_schema::validate(&data, &schema)
            .unwrap_or_else(|problems| panic!("payload violates its shape: {problems:?}"));
    }

    #[test]
    fn an_unsigned_elf_is_a_contract_error() {
        let scratch = Scratch::new("unsigned");
        let path = scratch.file("unsigned.elf", UNSIGNED_ELF);
        let error = elf_sign_data(&path).expect_err("unsigned ELF must fail");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
        assert!(error.to_string().contains("not signed"), "{error}");
        assert_eq!(error.exit_code(), 5);
    }

    #[test]
    fn a_non_elf_file_is_a_contract_error() {
        let scratch = Scratch::new("non-elf");
        let path = scratch.file("pkg.hap", b"PK\x03\x04not-an-elf");
        let error = elf_sign_data(&path).expect_err("non-ELF must fail");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
        assert!(error.to_string().contains("not an ELF image"), "{error}");
    }

    #[test]
    fn a_missing_file_is_an_input_error() {
        let scratch = Scratch::new("missing");
        let error = elf_sign_data(&scratch.path.join("absent.so")).expect_err("missing file");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");
        assert_eq!(error.exit_code(), 2);
    }
}
