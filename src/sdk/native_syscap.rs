// native_syscap: NAT-05 read-only slice over the SDK's native API ↔ SystemCapability mapping.
//
// `native/nativeapi_syscap_config.json` (SDK 26.0.0.38: 111 syscaps, 494 distinct headers;
// `sysroot/usr/include` carries 2045 headers) is queried in both directions: a header path
// answers with its SystemCapability owners, a `SystemCapability.*` name answers with its
// headers, and a sysroot include directory answers with the coverage counts plus the mapping
// entries that have no file on disk. `hvolt check --syscap` only reads — the file paths inside
// the mapping are build-time absolutes (`//out/sdk/.../sysroot/usr/include/...`), so they are
// normalized before they are looked up.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::support::result::{Code, Error};

use super::teekit::{self, TeekitInventory};

const CHECK: &str = "CHECK.FMT";
const TOOL_MISSING: &str = "CHECK.FMT.TOOL_MISSING";
/// Build-time absolute paths carry this marker; everything after it is the sysroot-relative
/// header path.
const INCLUDE_MARKER: &str = "sysroot/usr/include/";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stats {
    pub(crate) syscaps: usize,
    pub(crate) mapped_headers: usize,
    pub(crate) resolved: usize,
    pub(crate) missing: usize,
    pub(crate) sysroot_headers: usize,
    pub(crate) unmapped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyscapReport {
    pub(crate) config: String,
    pub(crate) sdk_version: String,
    pub(crate) query: String,
    pub(crate) syscaps: Vec<String>,
    pub(crate) headers: Vec<String>,
    pub(crate) files: usize,
    pub(crate) stats: Stats,
    pub(crate) missing: Vec<String>,
    pub(crate) teekit: Option<TeekitInventory>,
    pub(crate) exit_code: i32,
}

impl SyscapReport {
    pub(crate) fn data(&self) -> Value {
        let mut syscap = json!({
            "config": self.config,
            "sdk_version": self.sdk_version,
            "query": self.query,
            "syscaps": self.syscaps,
            "headers": self.headers,
            "stats": {
                "syscaps": self.stats.syscaps,
                "mapped_headers": self.stats.mapped_headers,
                "resolved": self.stats.resolved,
                "missing": self.stats.missing,
                "sysroot_headers": self.stats.sysroot_headers,
                "unmapped": self.stats.unmapped,
            },
            "missing": self.missing,
        });
        if let Some(teekit) = &self.teekit {
            // Optional in the shape: the key is absent when the SDK ships no TEE kit.
            if let Some(object) = syscap.as_object_mut() {
                object.insert("teekit".to_string(), teekit.data());
            }
        }
        json!({
            "tool": self.config,
            "tool_version": self.sdk_version,
            "files": self.files,
            "sources": [self.query],
            "diagnostics": [],
            "exit_code": self.exit_code,
            "syscap": syscap,
        })
    }
}

fn code(text: &str) -> Code {
    Code::new(text).unwrap_or_else(|_| Code::internal())
}

fn check_error(message: impl Into<String>) -> Error {
    Error::new(code(CHECK), message.into())
}

fn missing(message: impl Into<String>) -> Error {
    Error::new(code(TOOL_MISSING), message.into())
}

fn native_dir() -> Option<PathBuf> {
    let root = crate::sdk::manage::sdk_root()?;
    let native = crate::sdk::manage::component_root(&root, "native");
    native.is_dir().then_some(native)
}

/// Query the mapping: `HEADER` (a header path or sysroot-relative header), a
/// `SystemCapability.*` name, or a directory holding a sysroot include tree.
pub(crate) fn run(query: &str) -> Result<SyscapReport, Error> {
    let native = native_dir().ok_or_else(|| missing("the SDK has no native/ component"))?;
    let config = native.join("nativeapi_syscap_config.json");
    if !config.is_file() {
        return Err(missing(format!(
            "{} was not found in the SDK",
            config.display()
        )));
    }
    let mapping = read_mapping(&config)?;
    let include_root = native.join("sysroot").join("usr").join("include");
    let sdk_version = native_version(&native);
    let teekit = teekit::probe(&native);
    let query_path = PathBuf::from(query);
    let mut report = SyscapReport {
        config: config.display().to_string(),
        sdk_version,
        query: query.to_string(),
        syscaps: Vec::new(),
        headers: Vec::new(),
        files: 1,
        stats: stats(&mapping, &include_root),
        missing: Vec::new(),
        teekit,
        exit_code: 0,
    };
    if query_path.is_dir() {
        report.query = format!("dir:{}", query_path.display());
        report.stats = stats(&mapping, &query_path);
        report.files = report.stats.sysroot_headers;
        report.missing = dangling(&mapping, &query_path);
        return Ok(report);
    }
    let normalized = normalize(query);
    let by_header = header_index(&mapping);
    if let Some(headers) = mapping.get(query) {
        let headers: Vec<String> = headers.iter().map(|header| normalize(header)).collect();
        report.files = headers.len();
        report.missing = headers
            .iter()
            .filter(|header| !include_root.join(header.as_str()).is_file())
            .cloned()
            .collect();
        report.headers = headers;
        report.syscaps = vec![query.to_string()];
        return Ok(report);
    }
    if let Some(owners) = by_header.get(&normalized) {
        report.files = 1;
        report.syscaps = owners.iter().cloned().collect();
        report.headers = vec![normalized.clone()];
        if !include_root.join(normalized.as_str()).is_file() {
            report.missing.push(normalized);
            report.exit_code = 1;
        }
        return Ok(report);
    }
    Err(check_error(format!(
        "`{query}` is neither a header in nativeapi_syscap_config.json nor a SystemCapability name"
    )))
}

/// Strip the build-time absolute prefix so a mapping entry compares with a sysroot-relative
/// header path.
fn normalize(header: &str) -> String {
    let header = header.replace('\\', "/");
    if let Some(position) = header.find(INCLUDE_MARKER) {
        return header[position + INCLUDE_MARKER.len()..]
            .trim_start_matches('/')
            .to_string();
    }
    header
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn read_mapping(path: &Path) -> Result<BTreeMap<String, Vec<String>>, Error> {
    let bytes = std::fs::read(path)
        .map_err(|error| check_error(format!("read {}: {error}", path.display())))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| check_error(format!("parse {}: {error}", path.display())))?;
    let Some(object) = value.as_object() else {
        return Err(check_error(format!(
            "{} is not a JSON object",
            path.display()
        )));
    };
    let mut mapping = BTreeMap::new();
    for (syscap, headers) in object {
        let Some(list) = headers.as_array() else {
            return Err(check_error(format!(
                "`{syscap}` is not a header list in {}",
                path.display()
            )));
        };
        let mut entries = Vec::new();
        for header in list {
            let Some(header) = header.as_str() else {
                return Err(check_error(format!(
                    "`{syscap}` carries a non-string header"
                )));
            };
            entries.push(header.to_string());
        }
        mapping.insert(syscap.clone(), entries);
    }
    Ok(mapping)
}

fn header_index(mapping: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, BTreeSet<String>> {
    let mut index: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (syscap, headers) in mapping {
        for header in headers {
            index
                .entry(normalize(header))
                .or_default()
                .insert(syscap.clone());
        }
    }
    index
}

fn stats(mapping: &BTreeMap<String, Vec<String>>, root: &Path) -> Stats {
    let mapped: BTreeSet<String> = mapping
        .values()
        .flatten()
        .map(|header| normalize(header))
        .collect();
    let corpus = walk_headers(root);
    let resolved = mapped
        .iter()
        .filter(|header| root.join(header.as_str()).is_file())
        .count();
    Stats {
        syscaps: mapping.len(),
        mapped_headers: mapped.len(),
        resolved,
        missing: mapped.len() - resolved,
        sysroot_headers: corpus.len(),
        unmapped: corpus.difference(&mapped).count(),
    }
}

fn dangling(mapping: &BTreeMap<String, Vec<String>>, root: &Path) -> Vec<String> {
    let mut missing: Vec<String> = mapping
        .values()
        .flatten()
        .map(|header| normalize(header))
        .filter(|header| !root.join(header.as_str()).is_file())
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

fn walk_headers(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    collect_headers(root, root, &mut out);
    out
}

fn collect_headers(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            collect_headers(root, &path, out);
        } else if kind.is_file()
            && path
                .extension()
                .map(|extension| matches!(extension.to_string_lossy().as_ref(), "h" | "hpp"))
                .unwrap_or(false)
        {
            if let Ok(relative) = path.strip_prefix(root) {
                out.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

fn native_version(native: &Path) -> String {
    let file = native.join("oh-uni-package.json");
    let Ok(bytes) = std::fs::read(&file) else {
        return "unknown".to_string();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return "unknown".to_string();
    };
    value
        .get("version")
        .and_then(|version| version.as_str())
        .unwrap_or("unknown")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sdk_include_root() -> Option<PathBuf> {
        let native = native_dir()?;
        let include = native.join("sysroot").join("usr").join("include");
        include.is_dir().then_some(include)
    }

    #[test]
    fn normalize_strips_build_time_prefixes() {
        assert_eq!(
            normalize("//out/sdk/sdk-native/os-irrelevant/sysroot/usr/include/BasicServicesKit/os_account.h"),
            "BasicServicesKit/os_account.h"
        );
        assert_eq!(
            normalize("AbilityKit/ability_runtime/context.h"),
            "AbilityKit/ability_runtime/context.h"
        );
        assert_eq!(normalize("./readability/type.h"), "readability/type.h");
        assert_eq!(normalize("\\windows\\path.h"), "windows/path.h");
    }

    #[test]
    fn header_and_syscap_queries_are_symmetric() {
        let Some(_) = sdk_include_root() else {
            return;
        };
        let by_header = run("AbilityKit/ability_runtime/context.h").expect("header query");
        assert!(
            by_header
                .syscaps
                .contains(&"SystemCapability.Ability.AbilityRuntime.Core".to_string()),
            "{:?}",
            by_header.syscaps
        );
        let by_syscap = run("SystemCapability.Ability.AbilityRuntime.Core").expect("syscap query");
        assert_eq!(by_syscap.syscaps.len(), 1);
        assert!(
            by_syscap
                .headers
                .contains(&"AbilityKit/ability_runtime/context.h".to_string()),
            "{:?}",
            by_syscap.headers
        );
        let shape = crate::support::shapes::shape("check.syscap.data");
        if let Some(shape) = shape {
            crate::support::registry_schema::validate(
                &by_header.data(),
                &crate::support::registry_schema::render(
                    crate::support::shapes::shape("check.fmt.data").expect("data shape"),
                ),
            )
            .expect("check.fmt.data shape");
            crate::support::registry_schema::validate(
                &by_header.data()["syscap"],
                &crate::support::registry_schema::render(shape),
            )
            .expect("check.syscap.data shape");
        }
    }

    #[test]
    fn directory_audit_counts_the_header_corpus() {
        let Some(include) = sdk_include_root() else {
            return;
        };
        let report = run(&include.display().to_string()).expect("directory audit");
        assert!(
            report.stats.sysroot_headers >= 2045,
            "sysroot headers = {}",
            report.stats.sysroot_headers
        );
        assert!(
            report.stats.syscaps >= 111,
            "syscaps = {}",
            report.stats.syscaps
        );
        assert!(
            report.stats.mapped_headers >= 494,
            "mapped headers = {}",
            report.stats.mapped_headers
        );
        assert!(
            report.stats.resolved >= 472,
            "resolved = {}",
            report.stats.resolved
        );
        assert_eq!(
            report.stats.mapped_headers - report.stats.resolved,
            report.stats.missing
        );
        assert_eq!(report.missing.len(), report.stats.missing);
        let teekit = report.teekit.as_ref().expect("SDK ships the TEE kit");
        assert_eq!(
            teekit.dirs.len(),
            teekit::DIRS.len(),
            "{:?}",
            teekit.missing
        );
    }

    #[test]
    fn unknown_query_is_a_check_error() {
        if sdk_include_root().is_none() {
            return;
        }
        let error = run("SystemCapability.Does.Not.Exist").expect_err("unknown query");
        assert_eq!(error.diagnostic().code().as_str(), "CHECK.FMT");
        assert!(error.diagnostic().message().contains("neither a header"));
    }
}
