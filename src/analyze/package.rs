//! Package introspection: the zip containers hvolt and the HarmonyOS toolchain produce.
//!
//! Only the central directory and the two manifest entries are read. Nothing is extracted,
//! executed, or written, and entries other than `module.json` / `pack.info` are never opened.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{json, Value};

use super::{identity, input_error, package_error, payload, Kind, Report};
use crate::support::result::Error;

const MAX_METADATA_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PackageKind {
    Hap,
    Hsp,
    App,
}

impl PackageKind {
    fn format(self) -> &'static str {
        match self {
            Self::Hap => "hap-zip",
            Self::Hsp => "hsp-zip",
            Self::App => "app-zip",
        }
    }
}

pub(crate) fn analyze(path: &Path) -> Result<Report, Error> {
    let file = File::open(path)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| {
        package_error(format!(
            "`{}` is not a readable zip package: {error}",
            path.display()
        ))
    })?;

    // The zip reader keys its index by name, so a duplicate name would be collapsed before
    // `len()`/`by_index_raw` ever sees it. Read the central directory ourselves for the entry
    // count, sizes and duplicate names; the reader is still used for the two metadata entries.
    let central = central_directory(path)?;
    let mut entries = 0u64;
    let mut bytes = 0u64;
    let mut compressed_bytes = 0u64;
    let mut names: Vec<String> = Vec::with_capacity(central.len());
    let mut abis: BTreeSet<String> = BTreeSet::new();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut resource_index = false;
    for entry in central {
        entries += 1;
        bytes = bytes.saturating_add(entry.bytes);
        compressed_bytes = compressed_bytes.saturating_add(entry.compressed_bytes);
        if let Some(rest) = entry.name.strip_prefix("libs/") {
            if let Some((abi, file)) = rest.split_once('/') {
                if !abi.is_empty() && !file.is_empty() {
                    abis.insert(abi.to_string());
                }
            }
        }
        if entry.name == "resources.index" {
            resource_index = true;
        }
        *counts.entry(entry.name.clone()).or_default() += 1;
        names.push(entry.name);
    }

    let module = if names.iter().any(|name| name == "module.json") {
        Some(read_json_entry(&mut archive, "module.json", path)?)
    } else {
        None
    };
    let pack = if names.iter().any(|name| name == "pack.info") {
        Some(read_json_entry(&mut archive, "pack.info", path)?)
    } else {
        None
    };
    let kind = classify(path, module.as_ref(), pack.as_ref(), &names)?;
    let input = identity(path, kind.format())?;
    let duplicate_entries: Vec<String> = counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name)
        .collect();
    let compression_ratio = if compressed_bytes == 0 {
        "0.00".to_string()
    } else {
        format!("{:.2}", bytes as f64 / compressed_bytes as f64)
    };

    let mut data = payload(Kind::Package, &input, None, None, None, Vec::new());
    data["package"] = json!({
        "entries": entries,
        "bytes": bytes,
        "compressed_bytes": compressed_bytes,
        "compression_ratio": compression_ratio,
        "module": module.as_ref().map(module_summary),
        "pack": pack.as_ref().map(pack_summary),
        "abis": abis.into_iter().collect::<Vec<_>>(),
        "resource_index": resource_index,
        "duplicate_entries": duplicate_entries,
    });
    Ok(Report::new(data))
}

/// One central-directory record, reduced to the fields the report reads
/// (`APPNOTE` 4.3.12: `crc-32`, `compressed size`, `uncompressed size`, `file name`).
pub(crate) struct CentralEntry {
    pub(crate) name: String,
    pub(crate) bytes: u64,
    pub(crate) compressed_bytes: u64,
    pub(crate) crc: u32,
}

const MAX_CENTRAL_BYTES: u64 = 64 * 1024 * 1024;

/// Read the central directory without decompressing or extracting any entry.
pub(crate) fn central_directory(path: &Path) -> Result<Vec<CentralEntry>, Error> {
    let mut file = File::open(path)
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?;
    let file_len = file
        .metadata()
        .map_err(|error| input_error(format!("cannot read `{}`: {error}", path.display())))?
        .len();
    if file_len < 22 {
        return Err(package_error(format!(
            "`{}` is too short to be a zip package",
            path.display()
        )));
    }
    let tail_len = file_len.min(65_557);
    file.seek(SeekFrom::Start(file_len - tail_len))
        .map_err(|error| package_error(format!("`{}`: seek: {error}", path.display())))?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail)
        .map_err(|error| package_error(format!("`{}`: read: {error}", path.display())))?;
    let eocd = tail
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .ok_or_else(|| {
            package_error(format!(
                "`{}` has no zip end-of-central-directory record",
                path.display()
            ))
        })?;
    let eocd_abs = file_len - tail_len + eocd as u64;
    let mut total = u64::from(le_u16(&tail, eocd + 10));
    let mut directory_size = u64::from(le_u32(&tail, eocd + 12));
    let mut directory_offset = u64::from(le_u32(&tail, eocd + 16));

    // ZIP64: the locator sits immediately before the classic record and points at the 64-bit
    // record with the real counts/offsets.
    if total == u64::from(u16::MAX)
        || directory_size == u64::from(u32::MAX)
        || directory_offset == u64::from(u32::MAX)
    {
        let locator = eocd_abs.saturating_sub(20);
        let mut record = [0u8; 56];
        file.seek(SeekFrom::Start(locator))
            .and_then(|_| file.read_exact(&mut record))
            .map_err(|error| {
                package_error(format!("`{}`: zip64 locator: {error}", path.display()))
            })?;
        if &record[0..4] != b"PK\x06\x07" {
            return Err(package_error(format!(
                "`{}`: zip64 locator is missing",
                path.display()
            )));
        }
        let zip64_offset = le_u64(&record, 8);
        let mut zip64 = [0u8; 56];
        file.seek(SeekFrom::Start(zip64_offset))
            .and_then(|_| file.read_exact(&mut zip64))
            .map_err(|error| {
                package_error(format!("`{}`: zip64 record: {error}", path.display()))
            })?;
        if &zip64[0..4] != b"PK\x06\x06" {
            return Err(package_error(format!(
                "`{}`: zip64 end record is missing",
                path.display()
            )));
        }
        total = le_u64(&zip64, 32);
        directory_size = le_u64(&zip64, 40);
        directory_offset = le_u64(&zip64, 48);
    }

    if directory_size > MAX_CENTRAL_BYTES {
        return Err(package_error(format!(
            "`{}`: central directory is {directory_size} bytes, above the {MAX_CENTRAL_BYTES}-byte cap",
            path.display()
        )));
    }
    let mut directory = vec![0u8; directory_size as usize];
    file.seek(SeekFrom::Start(directory_offset))
        .and_then(|_| file.read_exact(&mut directory))
        .map_err(|error| {
            package_error(format!("`{}`: central directory: {error}", path.display()))
        })?;

    let mut entries = Vec::with_capacity(total.min(65_536) as usize);
    let mut offset = 0usize;
    for _ in 0..total {
        if offset + 46 > directory.len() || &directory[offset..offset + 4] != b"PK\x01\x02" {
            return Err(package_error(format!(
                "`{}`: malformed central directory entry",
                path.display()
            )));
        }
        let crc = le_u32(&directory, offset + 16);
        let compressed = u64::from(le_u32(&directory, offset + 20));
        let bytes = u64::from(le_u32(&directory, offset + 24));
        let name_len = usize::from(le_u16(&directory, offset + 28));
        let extra_len = usize::from(le_u16(&directory, offset + 30));
        let comment_len = usize::from(le_u16(&directory, offset + 32));
        let name_start = offset + 46;
        let name_end = name_start + name_len;
        if name_end > directory.len() {
            return Err(package_error(format!(
                "`{}`: central directory name overruns its record",
                path.display()
            )));
        }
        let name = String::from_utf8_lossy(&directory[name_start..name_end]).to_string();
        entries.push(CentralEntry {
            name,
            bytes,
            compressed_bytes: compressed,
            crc,
        });
        offset = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

fn le_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn le_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

fn classify(
    path: &Path,
    module: Option<&Value>,
    pack: Option<&Value>,
    names: &[String],
) -> Result<PackageKind, Error> {
    if let Some(module) = module {
        let module_type = module
            .pointer("/module/type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Ok(if module_type.eq_ignore_ascii_case("shared") {
            PackageKind::Hsp
        } else {
            PackageKind::Hap
        });
    }
    if pack.is_some() {
        let embedded = names
            .iter()
            .any(|name| name.ends_with(".hap") || name.ends_with(".hsp"));
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if embedded || extension == "app" {
            return Ok(PackageKind::App);
        }
    }
    Err(package_error(format!(
        "`{}` has no module.json and no APP package layout",
        path.display()
    )))
}

fn read_json_entry(
    archive: &mut zip::ZipArchive<File>,
    name: &str,
    path: &Path,
) -> Result<Value, Error> {
    let entry = archive.by_name(name).map_err(|error| {
        package_error(format!("`{}`: cannot open {name}: {error}", path.display()))
    })?;
    let mut bytes = Vec::new();
    entry
        .take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            package_error(format!("`{}`: cannot read {name}: {error}", path.display()))
        })?;
    if bytes.len() as u64 > MAX_METADATA_BYTES {
        return Err(package_error(format!(
            "`{}`: {name} is larger than the {MAX_METADATA_BYTES}-byte metadata cap",
            path.display()
        )));
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        package_error(format!("`{}`: {name} is not JSON: {error}", path.display()))
    })
}

fn module_summary(module: &Value) -> Value {
    let app = module.get("app").unwrap_or(&Value::Null);
    json!({
        "bundle": app.get("bundleName").and_then(Value::as_str),
        "version": app.get("versionName").and_then(Value::as_str),
        "minAPIVersion": app.get("minAPIVersion").and_then(Value::as_u64),
        "targetAPIVersion": app.get("targetAPIVersion").and_then(Value::as_u64),
    })
}

fn pack_summary(pack: &Value) -> Value {
    let app = pack.pointer("/summary/app").unwrap_or(&Value::Null);
    json!({
        "package": app.get("bundleName").and_then(Value::as_str),
        "type": app.get("bundleType").and_then(Value::as_str),
    })
}
