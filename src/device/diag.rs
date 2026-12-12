//! `device diag`: one read-only diagnostic archive, reproducible and atomically written.
//!
//! The archive is a plain (uncompressed) tar so identical inputs produce identical bytes apart
//! from the manifest's timestamp: fixed member order, mtime 0, uid/gid 0, mode 0644. It carries
//! only what the other device modules already read through their typed APIs — `info::collect`,
//! `process::list`, `log::run`, `fault::list` — never an arbitrary shell command and never a
//! credential: the parameter section is a fixed allowlist (`const.product.*`, API/ABI/build),
//! with no tokens, keys or environment dumps.
//!
//! A section that fails is recorded in the manifest's `failed` list; the successful sections are
//! still written. Size limits are enforced per section before the archive exists, and every
//! truncation says why in the manifest.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::device::fault::{self, Backend, FaultFilter};
use crate::device::hdc_proto::HdcConn;
use crate::device::info::{self, InfoReport};
use crate::device::log::{self, LogFilter};
use crate::device::process;

/// Idle budget for one diagnostic run (each step has its own smaller budget inside).
pub(crate) const DIAG_IDLE: Duration = Duration::from_secs(60);

/// The fixed parameter allowlist. Nothing outside this list is queried, so a credential that
/// happens to live in `param` can never end up in an archive.
pub(crate) const PARAM_ALLOWLIST: &[&str] = &[
    "const.product.model",
    "const.product.brand",
    "const.product.name",
    "const.product.software.version",
    "const.ohos.apiversion",
    "const.product.cpu.abilist",
    "const.product.build.type",
    "const.product.build.date",
];

/// Per-section caps; reaching one is recorded as a truncation, not as a silent cut.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DiagLimits {
    pub max_log_bytes: usize,
    pub max_log_lines: usize,
    pub max_processes: usize,
    pub max_fault_records: usize,
    pub max_archive_bytes: u64,
}

impl Default for DiagLimits {
    fn default() -> Self {
        Self {
            max_log_bytes: 256 * 1024,
            max_log_lines: 500,
            max_processes: 2_000,
            max_fault_records: 50,
            max_archive_bytes: 4 * 1024 * 1024,
        }
    }
}

/// One archive member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagSection {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    pub truncated: bool,
    pub reason: Option<String>,
}

/// One section that could not be produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagFailure {
    pub section: String,
    pub reason: String,
}

/// What one diagnostic run produced.
#[derive(Debug, Clone)]
pub(crate) struct DiagReport {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub serial: Option<String>,
    pub created_at: u64,
    pub created_at_utc: String,
    pub sections: Vec<DiagSection>,
    pub failed: Vec<DiagFailure>,
    pub limits: DiagLimits,
}

#[derive(Debug)]
pub(crate) enum DiagError {
    Io(String),
    Usage(String),
    Archive(String),
}

impl std::fmt::Display for DiagError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiagError::Io(text) | DiagError::Usage(text) | DiagError::Archive(text) => {
                f.write_str(text)
            }
        }
    }
}

/// Build the archive for one device: read every section, write the tar, commit it by rename.
pub(crate) fn run(
    conn: &mut HdcConn,
    serial: Option<&str>,
    out: &Path,
    limits: DiagLimits,
    idle: Duration,
) -> Result<DiagReport, DiagError> {
    let mut members: Vec<(String, Vec<u8>)> = Vec::new();
    let mut failed: Vec<DiagFailure> = Vec::new();
    let mut sections: Vec<DiagSection> = Vec::new();

    // ── device info ────────────────────────────────────────────────────────────
    let info_report = match info::collect(conn, serial, idle) {
        Ok(report) => {
            let body = serde_json::to_vec_pretty(&info::report_json(&report))
                .map_err(|error| DiagError::Archive(format!("info json: {error}")))?;
            members.push(("device-info.json".to_string(), body));
            Some(report)
        }
        Err(error) => {
            failed.push(DiagFailure {
                section: "device-info".to_string(),
                reason: error.to_string(),
            });
            None
        }
    };

    // ── process snapshot ───────────────────────────────────────────────────────
    match process::list(conn, idle) {
        Ok(entries) => {
            let mut entries = entries;
            let truncated = entries.len() > limits.max_processes;
            if truncated {
                entries.truncate(limits.max_processes);
            }
            let payload = serde_json::json!({
                "count": entries.len(),
                "truncated": truncated,
                "truncation_reason": truncated.then_some(format!(
                    "process table capped at {} rows (limit)",
                    limits.max_processes
                )),
                "processes": process::report_json(&entries)["processes"].clone(),
            });
            let body = serde_json::to_vec_pretty(&payload)
                .map_err(|error| DiagError::Archive(format!("process json: {error}")))?;
            members.push(("processes.json".to_string(), body));
            if truncated {
                push_truncation_flag(
                    &mut sections,
                    "processes",
                    Some(format!(
                        "process table capped at {} rows (limit)",
                        limits.max_processes
                    )),
                );
            }
        }
        Err(error) => failed.push(DiagFailure {
            section: "processes".to_string(),
            reason: error.to_string(),
        }),
    }

    // ── log snapshot (the log module already asks the device for a bounded tail) ──
    let log_filter = LogFilter {
        tail: Some(limits.max_log_lines),
        ..LogFilter::default()
    };
    match log::run(conn, &log_filter, idle) {
        Ok(run) => {
            let mut body = run.raw;
            let mut truncated = false;
            let mut reason = None;
            if body.len() > limits.max_log_bytes {
                let mut cut = limits.max_log_bytes;
                while cut > 0 && (body[cut] & 0xC0) == 0x80 {
                    cut -= 1;
                }
                body.truncate(cut);
                truncated = true;
                reason = Some(format!(
                    "log snapshot limited to {} bytes (device tail of {} lines)",
                    limits.max_log_bytes, limits.max_log_lines
                ));
            }
            let member = ("log.txt".to_string(), body);
            members.push(member);
            if truncated {
                push_truncation_flag(&mut sections, "log", reason);
            }
        }
        Err(error) => failed.push(DiagFailure {
            section: "log".to_string(),
            reason: error.to_string(),
        }),
    }

    // ── key parameters (allowlist only) ───────────────────────────────────────
    let params = params_section(info_report.as_ref());
    members.push((
        "params.json".to_string(),
        serde_json::to_vec_pretty(&params)
            .map_err(|error| DiagError::Archive(format!("params json: {error}")))?,
    ));

    // ── fault record metadata (a listing, never the bodies) ───────────────────
    match fault_section(conn, &limits, idle) {
        Ok(body) => members.push(("files.json".to_string(), body)),
        Err(reason) => failed.push(DiagFailure {
            section: "files".to_string(),
            reason,
        }),
    }

    // ── manifest + deterministic tar ──────────────────────────────────────────
    let created_at = now_epoch();
    let created_at_utc = utc_string(created_at);
    let mut section_rows: Vec<serde_json::Value> = Vec::new();
    for (name, body) in &members {
        let truncated = sections
            .iter()
            .find(|section| name.starts_with(&section.name))
            .map(|section| section.truncated)
            .unwrap_or(false);
        let reason = sections
            .iter()
            .find(|section| name.starts_with(&section.name))
            .and_then(|section| section.reason.clone());
        section_rows.push(serde_json::json!({
            "name": name,
            "bytes": body.len(),
            "sha256": hex(&Sha256::digest(body)),
            "truncated": truncated,
            "reason": reason,
        }));
    }
    let failed_rows: Vec<serde_json::Value> = failed
        .iter()
        .map(|failure| serde_json::json!({"section": failure.section, "reason": failure.reason}))
        .collect();
    let manifest = serde_json::json!({
        "schema": "hvolt.diag/v1",
        "created_at": created_at,
        "created_at_utc": created_at_utc,
        "serial": serial,
        "tool_version": env!("CARGO_PKG_VERSION"),
        "reproducible": "members are fixed-order with mtime 0, uid/gid 0, mode 0644; content is identical for identical device answers (only created_at differs)",
        "limits": {
            "max_log_bytes": limits.max_log_bytes,
            "max_log_lines": limits.max_log_lines,
            "max_processes": limits.max_processes,
            "max_fault_records": limits.max_fault_records,
            "max_archive_bytes": limits.max_archive_bytes,
        },
        "self_note": "sections lists the content members; manifest.json itself is not listed",
        "sections": section_rows,
        "failed": failed_rows,
        "redaction": "no credentials, tokens, environment or arbitrary shell; parameters come from a fixed allowlist",
    });
    let manifest_body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| DiagError::Archive(format!("manifest json: {error}")))?;

    let archive = build_tar(&manifest_body, &members)?;
    if archive.len() as u64 > limits.max_archive_bytes {
        return Err(DiagError::Archive(format!(
            "archive is {} bytes, above the {} byte limit; lower --max-log-bytes",
            archive.len(),
            limits.max_archive_bytes
        )));
    }
    let sha256 = hex(&Sha256::digest(&archive));
    write_atomic(out, &archive)?;

    // Section rows are recomputed from what was actually written (manifest first).
    let mut final_sections = Vec::new();
    let manifest_entry = DiagSection {
        name: "manifest.json".to_string(),
        bytes: manifest_body.len() as u64,
        sha256: hex(&Sha256::digest(&manifest_body)),
        truncated: false,
        reason: None,
    };
    final_sections.push(manifest_entry);
    for (name, body) in &members {
        let truncation = sections
            .iter()
            .find(|section| name.starts_with(&section.name))
            .cloned();
        final_sections.push(DiagSection {
            name: name.clone(),
            bytes: body.len() as u64,
            sha256: hex(&Sha256::digest(body)),
            truncated: truncation.as_ref().is_some_and(|section| section.truncated),
            reason: truncation.and_then(|section| section.reason),
        });
    }

    Ok(DiagReport {
        path: out.to_path_buf(),
        bytes: archive.len() as u64,
        sha256,
        serial: serial.map(str::to_string),
        created_at,
        created_at_utc,
        sections: final_sections,
        failed,
        limits,
    })
}

/// Mark a truncation that happens inside a member (log) before the manifest is built.
fn push_truncation_flag(sections: &mut Vec<DiagSection>, name: &str, reason: Option<String>) {
    sections.push(DiagSection {
        name: name.to_string(),
        bytes: 0,
        sha256: String::new(),
        truncated: true,
        reason,
    });
}

/// The parameter section: allowlist only, values taken from the info run (same producer).
fn params_section(report: Option<&InfoReport>) -> serde_json::Value {
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut missing: Vec<serde_json::Value> = Vec::new();
    if let Some(report) = report {
        for field in &report.fields {
            if field.source != "param get" {
                continue;
            }
            if let Some(key) = allowlisted_key(&field.key) {
                values.insert(key.to_string(), field.value.clone());
            }
        }
        for entry in &report.missing {
            if let Some(key) = allowlisted_key(&entry.key) {
                missing.push(serde_json::json!({"key": key, "reason": entry.reason}));
            }
        }
    }
    serde_json::json!({
        "source": "param get (fixed allowlist via device info)",
        "allowlist": PARAM_ALLOWLIST,
        "keys": values,
        "missing": missing,
        "note": "no credential, token or environment variable is queried",
    })
}

fn allowlisted_key(key: &str) -> Option<&'static str> {
    PARAM_ALLOWLIST
        .iter()
        .copied()
        .find(|candidate| *candidate == key || short_param_name(candidate) == key)
}

fn short_param_name(key: &str) -> &str {
    match key {
        "const.product.model" => "model",
        "const.product.brand" => "brand",
        "const.product.name" => "name",
        "const.product.software.version" => "os_version",
        "const.ohos.apiversion" => "api_version",
        "const.product.cpu.abilist" => "abi",
        "const.product.build.type" => "build_type",
        other => other,
    }
}

/// Fault record metadata: names/ids/times only, never the record bodies.
fn fault_section(
    conn: &mut HdcConn,
    limits: &DiagLimits,
    idle: Duration,
) -> Result<Vec<u8>, String> {
    let backend: Backend = fault::probe(conn, idle).map_err(|error| error.to_string())?;
    let filter = FaultFilter {
        limit: Some(limits.max_fault_records),
        ..FaultFilter::default()
    };
    let records = fault::list(conn, backend, &filter, idle).map_err(|error| error.to_string())?;
    let truncated = records.len() >= limits.max_fault_records;
    let rows: Vec<serde_json::Value> = records
        .iter()
        .map(|record| {
            serde_json::json!({
                "record_id": record.record_id,
                "name": record.name,
                "time": record.time,
                "reason": record.reason,
                "process": record.process,
                "fault_type": record.fault_type,
            })
        })
        .collect();
    let payload = serde_json::json!({
        "source": "hidumper fault record listing",
        "backend": backend.as_str(),
        "count": rows.len(),
        "truncated": truncated,
        "truncation_reason": truncated.then_some(format!("listing capped at {} records", limits.max_fault_records)),
        "records": rows,
        "note": "metadata only; record bodies are not included",
    });
    serde_json::to_vec_pretty(&payload).map_err(|error| error.to_string())
}

/// Assemble the tar: manifest first, then the fixed member order, all metadata pinned.
fn build_tar(manifest: &[u8], members: &[(String, Vec<u8>)]) -> Result<Vec<u8>, DiagError> {
    let mut builder = tar::Builder::new(Vec::new());
    builder.mode(tar::HeaderMode::Deterministic);
    append_member(&mut builder, "manifest.json", manifest)?;
    for (name, body) in members {
        append_member(&mut builder, name, body)?;
    }
    builder
        .into_inner()
        .map_err(|error| DiagError::Archive(format!("tar finish: {error}")))
}

fn append_member(
    builder: &mut tar::Builder<Vec<u8>>,
    name: &str,
    body: &[u8],
) -> Result<(), DiagError> {
    let mut header = tar::Header::new_gnu();
    header
        .set_path(name)
        .map_err(|error| DiagError::Archive(format!("tar path: {error}")))?;
    header.set_size(body.len() as u64);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    builder
        .append(&header, body)
        .map_err(|error| DiagError::Archive(format!("tar append {name}: {error}")))
}

/// Write the archive atomically: hidden sibling, fsync, rename.
fn write_atomic(out: &Path, bytes: &[u8]) -> Result<(), DiagError> {
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    if !parent.is_dir() {
        return Err(DiagError::Io(format!(
            "output directory does not exist: {}",
            parent.display()
        )));
    }
    let name = out
        .file_name()
        .ok_or_else(|| DiagError::Usage(format!("no file name: {}", out.display())))?;
    let part = parent.join(format!(
        ".{}.{}.part",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&part, out)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.map_err(|error| DiagError::Io(format!("write {}: {error}", out.display())))
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// `YYYY-MM-DDTHH:MM:SSZ` from unix seconds (civil-from-days, no external crate).
pub(crate) fn utc_string(epoch: u64) -> String {
    let days = (epoch / 86_400) as i64;
    let seconds = epoch % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
