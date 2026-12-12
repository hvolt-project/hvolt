//! `hvolt analyze <artifact> --out <report.json>`: the JSON report on disk.
//!
//! The report is one self-describing document (`"schema": "hvolt.analyze.report/v1"`). It
//! carries the input identity, the artifact kind, the `analyze` payload the command already
//! computed (`summary`), and — for a HAP/HSP/APP package — a `package` block with the statistics
//! the official package analysis shows: per-suffix totals, the size distribution, the largest
//! entries, duplicate entry names and duplicate entry *contents* (same CRC-32 and same
//! uncompressed size behind different names).
//!
//! Nothing is extracted or decompressed: every number below comes from the zip central directory
//! (`analyze/package.rs`), which the zip specification defines as the authoritative table
//! (`APPNOTE` 4.3.12: `crc-32`, `compressed size`, `uncompressed size`, `file name`).
//!
//! [`OFFICIAL_FIELDS`] is the field-by-field cross-reference: each row names the official
//! artifact/report field, the JSON pointer in this report that answers it, and the provenance of
//! the mapping. Rows marked `measured` are read from the artifact formats themselves
//! (`module.json`, `pack.info`, the zip central directory — the same bytes the SDK tools read);
//! rows marked `inferred` restate the grouping the IDE's package analysis displays, which this
//! host has no captured report for, so they are a claim about presentation, not about a captured
//! output. `the_official_field_map_resolves` holds every row to a real pointer in a report
//! generated from a package.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use super::{code, package, Report};
use crate::support::result::Error;

/// The report's payload version.
pub(crate) const SCHEMA: &str = "hvolt.analyze.report/v1";

/// The largest number of entries the size distribution's tail lists.
const LARGEST_ENTRIES: usize = 10;

/// Size buckets, in the order the report lists them: the upper bound is inclusive.
const SIZE_BUCKETS: [(&str, u64); 5] = [
    ("<= 1 KiB", 1024),
    ("<= 16 KiB", 16 * 1024),
    ("<= 256 KiB", 256 * 1024),
    ("<= 4 MiB", 4 * 1024 * 1024),
    ("> 4 MiB", u64::MAX),
];

/// One row of the official-field cross-reference.
pub(crate) struct OfficialField {
    /// The official artifact/report field this row answers.
    pub(crate) official: &'static str,
    /// JSON pointer into this report's document.
    pub(crate) hvolt: &'static str,
    /// Where the equivalence comes from: `measured` reads the artifact bytes, `inferred` is a
    /// claim about presentation only.
    pub(crate) provenance: &'static str,
}

/// The official fields a package report answers, row by row.
pub(crate) const OFFICIAL_FIELDS: &[OfficialField] = &[
    OfficialField {
        official: "module.json app.bundleName",
        hvolt: "/summary/package/module/bundle",
        provenance: "measured: module.json inside the package (analyze/package.rs)",
    },
    OfficialField {
        official: "module.json app.versionName",
        hvolt: "/summary/package/module/version",
        provenance: "measured: module.json inside the package",
    },
    OfficialField {
        official: "module.json app.minAPIVersion",
        hvolt: "/summary/package/module/minAPIVersion",
        provenance: "measured: module.json inside the package",
    },
    OfficialField {
        official: "module.json app.targetAPIVersion",
        hvolt: "/summary/package/module/targetAPIVersion",
        provenance: "measured: module.json inside the package",
    },
    OfficialField {
        official: "pack.info summary.app.bundleName",
        hvolt: "/summary/package/pack/package",
        provenance: "measured: pack.info inside the package",
    },
    OfficialField {
        official: "pack.info summary.app.bundleType",
        hvolt: "/summary/package/pack/type",
        provenance: "measured: pack.info inside the package",
    },
    OfficialField {
        official: "zip EOCD total entry count",
        hvolt: "/package/entries",
        provenance: "measured: zip central directory (APPNOTE 4.3.16)",
    },
    OfficialField {
        official: "zip uncompressed size total",
        hvolt: "/package/bytes",
        provenance: "measured: zip central directory (APPNOTE 4.3.12)",
    },
    OfficialField {
        official: "zip compressed size total",
        hvolt: "/package/compressed_bytes",
        provenance: "measured: zip central directory (APPNOTE 4.3.12)",
    },
    OfficialField {
        official: "zip compression ratio (uncompressed / compressed)",
        hvolt: "/package/compression_ratio",
        provenance: "measured: derived from the two size totals",
    },
    OfficialField {
        official: "libs/<abi>/ ABI list",
        hvolt: "/summary/package/abis/0",
        provenance: "measured: entry names in the central directory",
    },
    OfficialField {
        official: "file-type distribution by suffix",
        hvolt: "/package/suffixes/0/suffix",
        provenance: "inferred: the IDE package analysis groups entries by suffix",
    },
    OfficialField {
        official: "file-type distribution size by suffix",
        hvolt: "/package/suffixes/0/bytes",
        provenance: "inferred: the IDE package analysis shows each group's size",
    },
    OfficialField {
        official: "duplicate entries by name",
        hvolt: "/package/duplicate_names",
        provenance: "inferred: the IDE package analysis lists same-name entries",
    },
    OfficialField {
        official: "duplicate entries by content",
        hvolt: "/package/duplicate_content",
        provenance: "inferred: same CRC-32 and size behind different names",
    },
    OfficialField {
        official: "largest entries",
        hvolt: "/package/largest/0/name",
        provenance: "inferred: the IDE package analysis sorts by size",
    },
];

/// The report document for one `analyze` answer.
pub(crate) fn build(input: &Path, report: &Report) -> Result<Value, Error> {
    let data = &report.data;
    let kind = data
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut document = document_for(kind, data);
    if kind == "package" {
        document["package"] = package_analysis(input)?;
        document["official_field_map"] = official_field_map();
    }
    Ok(document)
}

/// [`OFFICIAL_FIELDS`] in the shape the report document carries, so a consumer can check the
/// cross-reference without reading this crate's source.
fn official_field_map() -> Value {
    Value::Array(
        OFFICIAL_FIELDS
            .iter()
            .map(|row| {
                json!({
                    "official": row.official,
                    "hvolt": row.hvolt,
                    "provenance": row.provenance,
                })
            })
            .collect(),
    )
}

/// The report skeleton for a payload that is not the `analyze` auto-detection answer
/// (`--disasm`'s `hvolt.analyze.disasm/v1`, `--lint`'s `hvolt.analyze.lint/v1`): the same
/// document shape, with the artifact statistics left `null` because they need a zip package.
pub(crate) fn document_for(kind: &str, data: &Value) -> Value {
    json!({
        "schema": SCHEMA,
        "kind": kind,
        "input": data.get("input").cloned().unwrap_or(Value::Null),
        "summary": data.clone(),
        "package": Value::Null,
    })
}

/// Write `document` to `out`, through a temporary sibling so a partial file is never visible.
pub(crate) fn write(out: &Path, document: &Value) -> Result<u64, Error> {
    let text = serde_json::to_string_pretty(document)
        .map_err(|error| report_error(format!("the report does not serialise: {error}")))?;
    let text = format!("{text}\n");
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                report_error(format!(
                    "cannot create `{}` for the report: {error}",
                    parent.display()
                ))
            })?;
        }
    }
    let file_name = out
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| String::from("report.json"));
    let temporary = out.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    std::fs::write(&temporary, text.as_bytes()).map_err(|error| {
        report_error(format!("cannot write `{}`: {error}", temporary.display()))
    })?;
    std::fs::rename(&temporary, out).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        report_error(format!(
            "cannot move the report to `{}`: {error}",
            out.display()
        ))
    })?;
    Ok(text.len() as u64)
}

fn report_error(message: String) -> Error {
    Error::new(code("ANALYZE.REPORT"), message)
}

/// Per-suffix totals, the size distribution, the largest entries and the duplicate groups.
fn package_analysis(path: &Path) -> Result<Value, Error> {
    let entries = package::central_directory(path)?;
    let mut suffix_totals: BTreeMap<String, SuffixTotals> = BTreeMap::new();
    let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_content: BTreeMap<(u32, u64), Vec<String>> = BTreeMap::new();
    let mut bucket_totals: Vec<(usize, u64)> = vec![(0, 0); SIZE_BUCKETS.len()];
    let mut zero_entries = 0usize;
    let mut bytes = 0u64;
    let mut compressed_bytes = 0u64;
    let mut largest: Vec<(String, u64, u64)> = Vec::with_capacity(entries.len());
    for entry in &entries {
        bytes = bytes.saturating_add(entry.bytes);
        compressed_bytes = compressed_bytes.saturating_add(entry.compressed_bytes);
        *by_name.entry(entry.name.clone()).or_default() += 1;
        by_content
            .entry((entry.crc, entry.bytes))
            .or_default()
            .push(entry.name.clone());
        largest.push((entry.name.clone(), entry.bytes, entry.compressed_bytes));
        let suffix = suffix_of(&entry.name);
        let totals = suffix_totals.entry(suffix).or_default();
        totals.entries += 1;
        totals.bytes = totals.bytes.saturating_add(entry.bytes);
        totals.compressed_bytes = totals
            .compressed_bytes
            .saturating_add(entry.compressed_bytes);
        if entry.bytes == 0 {
            zero_entries += 1;
        } else if let Some(index) = SIZE_BUCKETS
            .iter()
            .position(|(_, upper)| entry.bytes <= *upper)
        {
            bucket_totals[index].0 += 1;
            bucket_totals[index].1 = bucket_totals[index].1.saturating_add(entry.bytes);
        }
    }
    largest.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
    largest.truncate(LARGEST_ENTRIES);

    let compression_ratio = if compressed_bytes == 0 {
        String::from("0.00")
    } else {
        format!("{:.2}", bytes as f64 / compressed_bytes as f64)
    };
    let suffixes: Vec<Value> = suffix_totals
        .iter()
        .map(|(suffix, totals)| {
            json!({
                "suffix": suffix,
                "entries": totals.entries,
                "bytes": totals.bytes,
                "compressed_bytes": totals.compressed_bytes,
            })
        })
        .collect();
    let mut size_buckets: Vec<Value> = Vec::with_capacity(SIZE_BUCKETS.len() + 1);
    if zero_entries > 0 {
        size_buckets.push(json!({"bucket": "0 B", "entries": zero_entries, "bytes": 0}));
    }
    for (index, (label, _)) in SIZE_BUCKETS.iter().enumerate() {
        let (bucket_entries, bucket_bytes) = bucket_totals[index];
        if bucket_entries > 0 {
            size_buckets.push(json!({
                "bucket": label,
                "entries": bucket_entries,
                "bytes": bucket_bytes,
            }));
        }
    }
    let duplicate_name_groups = by_name.values().filter(|count| **count > 1).count();
    let mut duplicate_names: Vec<String> = by_name
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name)
        .collect();
    duplicate_names.sort();
    let mut duplicate_content: Vec<Value> = by_content
        .into_iter()
        .filter(|(_, names)| names.len() > 1)
        .map(|((crc, entry_bytes), names)| {
            json!({
                "crc32": format!("0x{crc:08x}"),
                "bytes": entry_bytes,
                "names": names,
            })
        })
        .collect();
    duplicate_content.sort_by(|left, right| {
        left["crc32"]
            .as_str()
            .cmp(&right["crc32"].as_str())
            .then(left["names"][0].as_str().cmp(&right["names"][0].as_str()))
    });
    let largest: Vec<Value> = largest
        .into_iter()
        .map(|(name, entry_bytes, entry_compressed)| {
            json!({
                "name": name,
                "bytes": entry_bytes,
                "compressed_bytes": entry_compressed,
            })
        })
        .collect();
    Ok(json!({
        "entries": entries.len(),
        "bytes": bytes,
        "compressed_bytes": compressed_bytes,
        "compression_ratio": compression_ratio,
        "suffixes": suffixes,
        "size_buckets": size_buckets,
        "largest": largest,
        "duplicate_names": duplicate_names,
        "duplicate_content": duplicate_content,
        "counts": {
            "suffixes": suffix_totals.len(),
            "duplicate_name_groups": duplicate_name_groups,
            "duplicate_content_groups": duplicate_content.len(),
        },
    }))
}

#[derive(Default, Clone, Copy)]
struct SuffixTotals {
    entries: u64,
    bytes: u64,
    compressed_bytes: u64,
}

/// The suffix a file name ends with, lower-cased, with its leading dot (`.so`); `(none)` when
/// the last path segment has no extension (`module.json` has `.json`; `LICENSE` has `(none)`).
fn suffix_of(name: &str) -> String {
    let segment = name.rsplit('/').next().unwrap_or(name);
    match segment.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            format!(".{}", extension.to_ascii_lowercase())
        }
        _ => String::from("(none)"),
    }
}
#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("analyze-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    const HAP_MODULE: &[u8] = br#"{"app":{"bundleName":"com.example.demo","versionName":"1.0.0","minAPIVersion":50005017,"targetAPIVersion":60000020},"module":{"type":"entry"}}"#;
    const PACK_INFO: &[u8] =
        br#"{"summary":{"app":{"bundleName":"com.example.demo","bundleType":"app"}}}"#;
    const SHARED_BYTES: &[u8] = b"the same buffer behind two names";

    fn package_fixture(scratch: &Scratch, name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
        let path = scratch.path.join(name);
        let file = std::fs::File::create(&path).expect("package file");
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (entry, body) in entries {
            zip.start_file(*entry, options).expect("start entry");
            zip.write_all(body).expect("write entry");
        }
        zip.finish().expect("finish package");
        path
    }

    fn hap(scratch: &Scratch) -> PathBuf {
        package_fixture(
            scratch,
            "entry.hap",
            &[
                ("module.json", HAP_MODULE),
                ("pack.info", PACK_INFO),
                ("ets/modules.abc", b"a bytecode buffer"),
                ("libs/arm64-v8a/libone.so", SHARED_BYTES),
                ("libs/arm64-v8a/libtwo.so", SHARED_BYTES),
            ],
        )
    }

    #[test]
    fn a_package_report_groups_suffixes_sizes_and_duplicate_content() {
        let scratch = Scratch::new("report-package");
        let path = hap(&scratch);
        let analyzed = super::super::analyze(&path).expect("analyze");
        let document = build(&path, &analyzed).expect("report");
        assert_eq!(document["schema"], SCHEMA);
        assert_eq!(document["kind"], "package");
        let package = &document["package"];
        assert_eq!(package["entries"], 5);
        assert_eq!(package["bytes"], analyzed.data["package"]["bytes"]);
        assert_eq!(
            package["compressed_bytes"],
            analyzed.data["package"]["compressed_bytes"]
        );
        assert_eq!(
            package["compression_ratio"],
            analyzed.data["package"]["compression_ratio"]
        );
        let suffixes = package["suffixes"].as_array().expect("suffixes");
        let so = suffixes
            .iter()
            .find(|row| row["suffix"] == ".so")
            .expect(".so row");
        assert_eq!(so["entries"], 2);
        assert_eq!(
            suffixes
                .iter()
                .find(|row| row["suffix"] == ".json")
                .expect(".json row")["entries"],
            1
        );
        assert_eq!(package["counts"]["suffixes"], 4);
        let buckets = package["size_buckets"].as_array().expect("buckets");
        assert!(!buckets.is_empty());
        assert_eq!(
            buckets
                .iter()
                .map(|row| row["entries"].as_u64().unwrap_or(0))
                .sum::<u64>(),
            5
        );
        let largest = package["largest"].as_array().expect("largest");
        assert_eq!(largest.len(), 5);
        assert!(largest[0]["bytes"].as_u64() >= largest[1]["bytes"].as_u64());
        let duplicate_content = package["duplicate_content"].as_array().expect("duplicates");
        assert_eq!(duplicate_content.len(), 1);
        let names: Vec<&str> = duplicate_content[0]["names"]
            .as_array()
            .expect("names")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            names,
            vec!["libs/arm64-v8a/libone.so", "libs/arm64-v8a/libtwo.so"]
        );
        assert_eq!(duplicate_content[0]["bytes"], SHARED_BYTES.len());
        assert_eq!(package["counts"]["duplicate_name_groups"], 0);
        assert_eq!(package["counts"]["duplicate_content_groups"], 1);
    }

    #[test]
    fn the_official_field_map_resolves() {
        let scratch = Scratch::new("report-map");
        let path = hap(&scratch);
        let analyzed = super::super::analyze(&path).expect("analyze");
        let document = build(&path, &analyzed).expect("report");
        let carried = document["official_field_map"]
            .as_array()
            .expect("the report carries the field map");
        assert_eq!(carried.len(), OFFICIAL_FIELDS.len());
        for row in OFFICIAL_FIELDS {
            assert!(
                document.pointer(row.hvolt).is_some(),
                "`{}` does not answer `{}` in the report",
                row.hvolt,
                row.official
            );
            assert!(
                row.provenance.starts_with("measured") || row.provenance.starts_with("inferred"),
                "`{}` has no provenance level",
                row.official
            );
        }
    }

    #[test]
    fn the_report_file_is_written_through_a_temporary_sibling() {
        let scratch = Scratch::new("report-write");
        let path = hap(&scratch);
        let analyzed = super::super::analyze(&path).expect("analyze");
        let document = build(&path, &analyzed).expect("report");
        let out = scratch.path.join("nested/dir/report.json");
        let bytes = write(&out, &document).expect("write");
        let written = std::fs::read(&out).expect("report file");
        assert_eq!(bytes, written.len() as u64);
        let parsed: Value = serde_json::from_slice(&written).expect("report parses");
        assert_eq!(parsed["schema"], SCHEMA);
        assert_eq!(parsed["package"]["entries"], 5);
        let leftovers: Vec<PathBuf> = std::fs::read_dir(out.parent().expect("parent"))
            .expect("parent dir")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().starts_with('.'))
                    .unwrap_or(false)
            })
            .collect();
        assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
    }

    #[test]
    fn a_non_package_report_carries_the_summary_only() {
        let scratch = Scratch::new("report-non-package");
        let data = json!({
            "kind": "elf",
            "input": {"path": "libentry.so", "bytes": 12, "sha256": "00", "format": "elf"},
            "warnings": [],
        });
        let report = super::super::Report::new(data);
        let document = build(&scratch.path.join("libentry.so"), &report).expect("report");
        assert_eq!(document["kind"], "elf");
        assert!(document["package"].is_null());
        assert!(document["summary"]["input"].is_object());
    }
}
