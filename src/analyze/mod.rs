//! `hvolt analyze`: offline, read-only summaries of artifacts hvolt produces.
//!
//! Three inputs are recognised by content, never by file extension alone:
//!
//! - a `hvolt.trace/v1` manifest next to its `.ftrace`, or the `.ftrace` next to its manifest;
//! - a `hvolt.perf/v1` series (JSON or CSV) or its manifest;
//! - a device diagnostics tar (its embedded `manifest.json` plus a member summary);
//! - a HAP/HSP/APP zip package (its central directory plus `module.json` / `pack.info`);
//! - a PANDA `.abc` container (its record table plus header counts);
//! - an ELF file (header, section names/sizes, symbol table count and names, build-id).
//!
//! The module answers with data and warnings only. It has no pass/fail verdict, opens no device
//! connection, and writes nothing: every fact below is derived from the bytes handed to it.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::support::result::Error;

mod abc;
pub(crate) mod arkts;
mod diag;
pub(crate) mod disasm;
pub(crate) mod dwarf;
mod elf;
/// FileCheck engine. The only production caller is `check --filecheck`, through
/// `cli::project::run_filecheck`; the module is compiled into the production binary.
pub(crate) mod filecheck;
pub(crate) mod idl;
mod package;
mod perf;
pub(crate) mod rawheap;
pub(crate) mod report;
pub(crate) mod syscap;
pub(crate) mod taihe;
mod trace;

#[cfg(test)]
mod tests;

const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TAR_MEMBERS: usize = 4096;
const MAX_TRACE_LINES: u64 = 50_000_000;

/// The input families this build recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Trace,
    Perf,
    Diag,
    Package,
    Abc,
    Elf,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Trace => "trace",
            Kind::Perf => "perf",
            Kind::Diag => "diag",
            Kind::Package => "package",
            Kind::Abc => "abc",
            Kind::Elf => "elf",
        }
    }
}

/// Identity of the file the caller named: the bytes we read, and their digest.
#[derive(Debug, Clone)]
pub(crate) struct Input {
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    pub(crate) format: String,
}

/// One analysis answer: the payload plus the line accounting the human summary prints.
///
/// The shape contract (`analyze.data`) does not carry the skipped-line counters yet; they are
/// reported on the human line only, so `--json` stays inside its declared shape.
#[derive(Debug)]
pub(crate) struct Report {
    pub(crate) data: Value,
    pub(crate) comments: u64,
    pub(crate) blanks: u64,
}

impl Report {
    pub(crate) fn new(data: Value) -> Self {
        Self {
            data,
            comments: 0,
            blanks: 0,
        }
    }
}

pub(crate) fn code(text: &str) -> crate::support::result::Code {
    crate::support::result::Code::new(text)
        .unwrap_or_else(|_| crate::support::result::Code::internal())
}

fn input_error(message: impl Into<String>) -> Error {
    Error::new(code("ANALYZE.INPUT"), message.into())
}

fn schema_error(message: impl Into<String>) -> Error {
    Error::new(code("ANALYZE.SCHEMA"), message.into())
}

pub(crate) fn package_error(message: impl Into<String>) -> Error {
    Error::new(code("ANALYZE.PACKAGE"), message.into())
}

pub(crate) fn abc_error(message: impl Into<String>) -> Error {
    Error::new(code("ANALYZE.ABC"), message.into())
}

pub(crate) fn elf_error(message: impl Into<String>) -> Error {
    Error::new(code("ANALYZE.ELF"), message.into())
}

/// Recognise and summarise one artifact. Never touches a device or writes a file.
pub(crate) fn analyze(path: &Path) -> Result<Report, Error> {
    let meta = std::fs::metadata(path)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    if !meta.is_file() {
        return Err(input_error(format!(
            "`{}` is not a regular file",
            path.display()
        )));
    }

    // A manifest next to its payload is the strongest signal: the payload itself may be a large
    // text or binary blob that we would rather label from the manifest than sniff.
    if let Some(manifest_path) = sibling_manifest(path) {
        let manifest = read_json(&manifest_path)?;
        let schema = schema_of(&manifest)?;
        if trace::owns(&schema) {
            let format = if path.to_string_lossy().ends_with(".manifest.json") {
                "trace-manifest"
            } else {
                "trace-ftrace"
            };
            let input = identity(path, format)?;
            return trace::analyze(&manifest_path, &manifest, path, input);
        }
        if perf::owns(&schema) {
            let input = identity(path, "perf-manifest")?;
            return perf::analyze_manifest(&manifest_path, &manifest, path, input).map(Report::new);
        }
        return Err(schema_error(format!(
            "`{}` declares schema `{schema}`, which this build does not analyze",
            manifest_path.display()
        )));
    }

    if is_tar(path)? {
        let input = identity(path, "diag-tar")?;
        return diag::analyze(path, input).map(Report::new);
    }

    if is_abc(path)? {
        return abc::analyze(path);
    }

    if is_elf(path)? {
        return elf::analyze(path);
    }

    if is_zip(path)? {
        return package::analyze(path);
    }

    if looks_json(path)? {
        let value = read_json(path)?;
        let schema = schema_of(&value)?;
        if trace::owns(&schema) {
            let input = identity(path, "trace-manifest")?;
            return trace::analyze(path, &value, path, input);
        }
        if perf::owns(&schema) {
            if value.get("samples").map(Value::is_array).unwrap_or(false) {
                let input = identity(path, "perf-json")?;
                return perf::analyze_series(path, &value, input).map(Report::new);
            }
            let input = identity(path, "perf-manifest")?;
            return perf::analyze_manifest(path, &value, path, input).map(Report::new);
        }
        return Err(schema_error(format!(
            "`{}` declares schema `{schema}`, which this build does not analyze",
            path.display()
        )));
    }

    if looks_csv(path)? {
        let input = identity(path, "perf-csv")?;
        return perf::analyze_csv(path, input).map(Report::new);
    }

    if has_package_extension(path) {
        return Err(package_error(format!(
            "`{}` is named like a package but is not a zip archive",
            path.display()
        )));
    }

    if has_abc_extension(path) {
        return Err(abc_error(format!(
            "`{}` is named like an ABC file but does not open with PANDA magic",
            path.display()
        )));
    }

    if has_elf_extension(path) {
        return Err(elf_error(format!(
            "`{}` is named like an ELF file but does not open with ELF magic",
            path.display()
        )));
    }

    Err(input_error(format!(
        "`{}` is not a recognised artifact: expected a trace manifest/`.ftrace`, a perf JSON/CSV \
         series or manifest, a diagnostics tar, or a HAP/HSP/APP zip package",
        path.display()
    )))
}

/// The manifest that describes `path`: `path` itself, or `<path>.manifest.json`.
fn sibling_manifest(path: &Path) -> Option<PathBuf> {
    if path
        .extension()
        .map(|extension| extension == "json")
        .unwrap_or(false)
        && path.to_string_lossy().ends_with(".manifest.json")
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }
    let candidate = PathBuf::from(format!("{}.manifest.json", path.display()));
    candidate.is_file().then_some(candidate)
}

fn schema_of(value: &Value) -> Result<String, Error> {
    value
        .get("schema")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| schema_error("the JSON has no `schema` string"))
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let bytes = read_capped(path, MAX_JSON_BYTES)?;
    serde_json::from_slice(&bytes)
        .map_err(|error| schema_error(format!("`{}`: {error}", path.display())))
}

fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, Error> {
    let meta = std::fs::metadata(path)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    if meta.len() > cap {
        return Err(input_error(format!(
            "`{}` is {} bytes, above the {cap}-byte cap for this analyzer",
            path.display(),
            meta.len()
        )));
    }
    std::fs::read(path)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))
}

fn looks_json(path: &Path) -> Result<bool, Error> {
    let mut head = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(64).read_to_end(&mut head))
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(head
        .iter()
        .find(|byte| !byte.is_ascii_whitespace())
        .map(|byte| *byte == b'{')
        .unwrap_or(false))
}

fn looks_csv(path: &Path) -> Result<bool, Error> {
    let mut head = String::new();
    std::fs::File::open(path)
        .and_then(|file| {
            use std::io::BufRead;
            std::io::BufReader::new(file)
                .read_line(&mut head)
                .map(|_| ())
        })
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(head.trim_start().starts_with("t_ms,"))
}

fn is_abc(path: &Path) -> Result<bool, Error> {
    let mut head = [0u8; 8];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(read == 8 && head == *b"PANDA\0\0\0")
}

fn has_abc_extension(path: &Path) -> bool {
    path.extension()
        .map(|extension| extension.to_string_lossy().eq_ignore_ascii_case("abc"))
        .unwrap_or(false)
}

fn is_elf(path: &Path) -> Result<bool, Error> {
    let mut head = [0u8; 4];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(read == 4 && head == *b"\x7fELF")
}

fn has_elf_extension(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            let extension = extension.to_string_lossy().to_ascii_lowercase();
            extension == "so" || extension == "elf"
        })
        .unwrap_or(false)
}

fn is_zip(path: &Path) -> Result<bool, Error> {
    let mut head = [0u8; 4];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(read == 4
        && (head.starts_with(b"PK\x03\x04")
            || head.starts_with(b"PK\x05\x06")
            || head.starts_with(b"PK\x07\x08")))
}

fn has_package_extension(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "hap" | "hsp" | "app"
            )
        })
        .unwrap_or(false)
}

fn is_tar(path: &Path) -> Result<bool, Error> {
    let mut head = [0u8; 512];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(read == 512 && &head[257..262] == b"ustar")
}

pub(crate) fn identity(path: &Path, format: &str) -> Result<Input, Error> {
    let bytes = std::fs::read(path)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    Ok(Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        format: format.to_string(),
    })
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn input_value(input: &Input) -> Value {
    serde_json::json!({
        "path": input.path.display().to_string(),
        "bytes": input.bytes,
        "sha256": input.sha256,
        "format": input.format,
    })
}

/// Assemble the one payload every `analyze` answer shares.
pub(crate) fn payload(
    kind: Kind,
    input: &Input,
    trace: Option<Value>,
    perf: Option<Value>,
    diag: Option<Value>,
    warnings: Vec<String>,
) -> Value {
    serde_json::json!({
        "kind": kind.as_str(),
        "input": input_value(input),
        "trace": trace,
        "perf": perf,
        "diag": diag,
        "package": null,
        "abc": null,
        "elf": null,
        "warnings": warnings,
    })
}

/// A payload that satisfies `analyze.data`, used by the skill sample and the shape test.
#[cfg(test)]
pub(crate) fn sample_payload() -> Value {
    let input = Input {
        path: PathBuf::from("t.ftrace"),
        bytes: 2_541_704,
        sha256: "e216b5284119da29a4c1b0f9a5f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1".to_string(),
        format: "trace-ftrace".to_string(),
    };
    let trace = serde_json::json!({
        "manifest_path": "t.ftrace.manifest.json",
        "ftrace_path": "t.ftrace",
        "bytes": 2_541_704u64,
        "sha256": input.sha256,
        "categories": ["sched", "freq"],
        "duration_s": 2u64,
        "buffer_kb": 4096u64,
        "truncated": false,
        "event_count": 812u64,
        "task_count": 64u64,
        "cpu_count": 8u64,
        "time_range": {"start_ms": 123_456u64, "end_ms": 125_100u64, "span_ms": 1_644u64},
        "events": [
            {"name": "sched_switch", "count": 5_000u64},
            {"name": "tracing_mark_write", "count": 120u64}
        ],
        "tasks": [
            {"task": "<idle>", "pid": 0u64, "count": 3_000u64},
            {"task": "sceneboard", "pid": 3773u64, "count": 900u64}
        ],
        "cpus": [{"cpu": 0u64, "count": 1_400u64}, {"cpu": 1u64, "count": 1_100u64}],
        "unparsed_lines": 4u64,
    });
    payload(Kind::Trace, &input, Some(trace), None, None, Vec::new())
}
