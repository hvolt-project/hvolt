// app_pack: the package *containers* that sit above a single HAP/HSP — the App package
// (`.app`), the multi-project App package (`--mode multiApp`), and the unpacking side of
// `app_unpacking_tool.jar`.
//
// Upstream sources (`developtools_packing_tool` master `a3cffb04`, read-only tree):
//   * `adapter/ohos/Compressor.java:1552-1730` `compressAppMode`, `:1729`
//     `compressAppModeForMultiProject`, `:2181` `compressPackinfoIntoHap`, `:3963`/`:3971`
//     `packEncryptJsonFile`/`packPacJsonFile`,
//   * `adapter/ohos/CompressVerify.java:678-760` app-mode argument checks,
//   * `adapter/ohos/HapVerify.java:63-600` the cross-package validation app mode runs,
//   * `adapter/ohos/Uncompress.java:93-240, 536-760, 1618-1790` the unpacking modes (plain,
//     rpcid, per-ABI split) and `:1821` appqf extraction,
//   * `adapter/ohos/UncompressVerify.java:42-250` unpack argument checks.
//
// # `--mode app`
//
// The container is a zip. In the jar's own order (the Java `CompressEntrance` is the tool that
// ships; the C++ `ohos_packing_tool` is an alternative entry point with the same container):
//
//   * `--certificate-path`'s file, then `--signature-path`'s file, at the root, stored;
//   * one entry per HAP and then per HSP, named after the input file (`AddFileOrDirectoryToZip`
//     with `fs::path(hapPath).filename()`), a debug package stored and a release package
//     deflated at `--compress-level` (default 1);
//   * `--pack-res-path` (`pack.res`) at the root, stored;
//   * the app-level `pack.info` at the root, stored;
//   * `--encrypt-path` (`encrypt.json`) and `--pac-json-path` (`pac.json`) at the root, stored.
//
// Every package is staged through a copy whose embedded `pack.info` is replaced by the app-level
// one (`compressPackinfoIntoHap`): the source entry methods are preserved (a stored entry stays
// stored, a deflated entry is re-deflated at `--compress-level`) and the new `pack.info` is
// appended stored. Upstream has no `--replace-pack-info` switch: replacement is unconditional in
// master and in `OpenHarmony-6.0-Release` (grepped both trees; the parameter does not exist).
//
// `--hap-path`/`--hsp-path` accept a comma-separated list, and each item may be a directory whose
// entries with the matching suffix are taken (`CompatibleProcess`). `--mode multiApp` takes the
// same lists plus `--app-list` of already-built `.app` files: every `.hap`/`.hsp` entry is
// extracted from each nested app (duplicate file names are refused), the embedded `pack.info`
// files are merged, all packages are re-written with that merged `pack.info`, and the container
// is stored (multiApp never deflates package entries). The nested apps' own `pac.json` is not
// carried over: only `--pac-json-path` lands in the result (README §1.4.2).
//
// # validation
//
// App mode is the first place the packages are considered together, so the cross-package checks
// live here: bundleName/bundleType/versionCode/releaseType/targetBundleName/targetPriority must
// agree, module names must be unique, `debug` must agree across HAPs (a release app forbids a
// debug HSP), the HAPs must agree on minCompatibleVersionCode/targetAPIVersion/minAPIVersion and
// each must not be lower than the largest value among the HSPs, and a `shared` bundleType holds
// exactly one HSP. `--atomic-service-entry-size-limit`/`--atomic-service-non-entry-size-limit`
// (KB, default 2048) and `--atomic-service-total-size-limit` (KB, default 4194304) bound the
// compressed size of each packed HAP/HSP and of a module plus its dependencies when the bundle
// type is `atomicService`.
//
// Not here: content encryption itself (the packers only *place* `encrypt.json`), SO
// deduplication, entry cards (`EntryCard/` snapshots are PKG-05's `pack.res`), fastApp, and the
// deeper module.json cross-checks that belong to `module_check` (dependency graph, ability
// names, targetModuleName, compileSdkType, proxyData URIs, continueType).
//
// # unpack
//
// `app_unpacking_tool.jar` is a second command with five container modes. hap/hsp/har/app/appqf
// simply extract every entry under `--out-path`; `--mode hap --rpcid true` extracts only the
// root `rpcid.sc`; `--libs true [--cpu-abis arm64-v8a,x86_64]` splits a HAP/HSP by ABI: for each
// ABI present (or named) it emits `<out>/<abi>/<package name>`, a zip holding every non-`libs/`
// entry plus `libs/<abi>/`. `--force true` may replace an existing `--out-path`, otherwise an
// existing output is refused. `.so` members are stored in the rebuilt archives and everything
// else keeps the tool's stored method, which is what its own `compressFile` writes.

// The app/multiApp/unpack surface is a library API: `hvolt pack` consumes only `pack`,
// `package_facts`, `merge_pack_info`, `write_pack_info` and `entry_name`, and the unpack entry
// points are wired by the CLI slice that owns `src/cli/pack.rs` (see the section note below and
// `work-reports/PKG-EXT.md`). Until that wiring lands, dead-code analysis cannot see the rest of
// the surface; this file's unit tests exercise all of it.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PACK_INFO: &str = "pack.info";
const PACK_RES: &str = "pack.res";
const PAC_JSON: &str = "pac.json";
const ENCRYPT_JSON: &str = "encrypt.json";
const RPCID_SC: &str = "rpcid.sc";
const ATOMIC_SERVICE: &str = "atomicService";
const SHARED: &str = "shared";
const MAX_CPU_ABIS: usize = 128;
const ATOMIC_SIZE_LIMIT_MAX: u32 = 4_194_304;

/// One built package that goes into the app.
pub struct AppPackage {
    /// The built `*-unsigned.hap` / `*.hsp` the build wrote.
    pub path: PathBuf,
    /// The zip entry name inside the app (the file name without the unsigned/signed mark).
    pub entry: String,
    /// `app.debug` from the package's manifest: debug packages carry no compression.
    pub debug: bool,
}

/// The fields the app container checks across its inputs, read from one package's `module.json`
/// (the same fields `HapVerifyInfo` collects).
#[derive(Debug, Clone, Default)]
pub struct PackageFacts {
    pub bundle_name: String,
    pub bundle_type: String,
    pub version_code: u64,
    pub version_name: String,
    pub release_type: String,
    pub min_compatible_version_code: u64,
    pub target_api_version: u64,
    pub min_api_version: u64,
    pub target_bundle_name: String,
    pub target_priority: u64,
    pub debug: bool,
    pub module_name: String,
    pub module_type: String,
    /// `module.dependencies[].moduleName`: what an atomic-service size check counts along.
    pub dependencies: Vec<String>,
}

impl PackageFacts {
    /// A shared package is an HSP whose `module.type` is `shared`.
    fn is_shared_package(&self) -> bool {
        self.module_type == SHARED
    }

    /// A `.hsp` file is the shared package; every `.hap` is a HAP.
    fn is_hap(path: &Path) -> bool {
        !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("hsp"))
    }
}

/// The entry name inside the app: the file name with `-unsigned`/`-signed` removed.
pub fn entry_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return name;
    };
    let stem = stem
        .strip_suffix("-unsigned")
        .or_else(|| stem.strip_suffix("-signed"))
        .unwrap_or(stem);
    format!("{stem}.{extension}")
}

/// Read the bundle/module facts one package declares in its `module.json`.
pub fn package_facts(path: &Path) -> Result<PackageFacts, String> {
    let text = read_zip_entry(path, "module.json")?;
    let manifest: Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: module.json is not JSON: {e}", path.display()))?;
    let app = manifest
        .get("app")
        .ok_or_else(|| format!("{}: module.json has no app block", path.display()))?;
    let module = manifest
        .get("module")
        .ok_or_else(|| format!("{}: module.json has no module block", path.display()))?;
    Ok(PackageFacts {
        bundle_name: text_field(app, "bundleName"),
        bundle_type: text_field(app, "bundleType"),
        version_code: number_field(app, "versionCode"),
        version_name: app
            .get("versionName")
            .and_then(Value::as_str)
            .or_else(|| {
                app.get("version")
                    .and_then(|version| version.get("name"))
                    .and_then(Value::as_str)
            })
            .unwrap_or_default()
            .to_string(),
        release_type: text_field(app, "apiReleaseType"),
        min_compatible_version_code: number_field(app, "minCompatibleVersionCode"),
        target_api_version: number_field(app, "targetAPIVersion"),
        min_api_version: number_field(app, "minAPIVersion"),
        target_bundle_name: text_field(app, "targetBundleName"),
        target_priority: number_field(app, "targetPriority"),
        debug: app.get("debug").and_then(Value::as_bool).unwrap_or(false),
        module_name: text_field(module, "name"),
        module_type: text_field(module, "type"),
        dependencies: dependency_names(module),
    })
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn number_field(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// `module.dependencies` is `[{"moduleName": "x"}]` in the stage model; a bare string list is
/// accepted too because that is what older manifests carry.
fn dependency_names(module: &Value) -> Vec<String> {
    let Some(list) = module.get("dependencies").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            item.get("moduleName")
                .and_then(Value::as_str)
                .or_else(|| item.as_str())
        })
        .map(str::to_string)
        .collect()
}

/// Merge the packages' `pack.info` files into the app-level one.
///
/// The first file names the app block; every distinct module contributes its
/// `summary.modules` entry; the `packages` arrays concatenate in input order, which is the
/// order the packages were declared in.
pub fn merge_pack_info(infos: &[PathBuf]) -> Result<Value, String> {
    if infos.is_empty() {
        return Err("an app needs at least one package's pack.info".to_string());
    }
    let mut app: Option<Value> = None;
    let mut modules: Vec<Value> = Vec::new();
    let mut packages: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for path in infos {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let info: Value = serde_json::from_str(&text)
            .map_err(|e| format!("{}: pack.info is not JSON: {e}", path.display()))?;
        merge_one_pack_info(&info, &mut app, &mut modules, &mut packages, &mut seen)
            .map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(json!({
        "summary": {
            "app": app.unwrap_or_else(|| json!({})),
            "modules": modules,
        },
        "packages": packages,
    }))
}

fn merge_one_pack_info(
    info: &Value,
    app: &mut Option<Value>,
    modules: &mut Vec<Value>,
    packages: &mut Vec<Value>,
    seen: &mut BTreeSet<String>,
) -> Result<(), String> {
    let summary = info
        .get("summary")
        .ok_or_else(|| "pack.info has no summary block".to_string())?;
    if app.is_none() {
        *app = summary.get("app").cloned();
    }
    let module = summary
        .get("modules")
        .and_then(|modules| modules.get(0))
        .cloned()
        .ok_or_else(|| "pack.info has no summary.modules[0]".to_string())?;
    let module_name = module
        .get("distro")
        .and_then(|distro| distro.get("moduleName"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // One module contributes one digest even when the product list repeats it; the package
    // array still concatenates every entry, as the reference merge does.
    if module_name.is_empty() || seen.insert(module_name) {
        modules.push(module);
    }
    let list = info
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| "pack.info has no packages array".to_string())?;
    packages.extend(list.iter().cloned());
    Ok(())
}

/// Write the merged app-level `pack.info`.
pub fn write_pack_info(value: &Value, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| format!("render pack.info: {e}"))?;
    std::fs::write(out, text).map_err(|e| format!("write {}: {e}", out.display()))
}

/// Check that the packages form one bundle, the way the reference validates an app.
pub fn validate(packages: &[AppPackage]) -> Result<(), String> {
    let facts = facts_for(packages)?;
    validate_facts(&facts)
}

fn facts_for(packages: &[AppPackage]) -> Result<Vec<(&AppPackage, PackageFacts)>, String> {
    packages
        .iter()
        .map(|package| Ok((package, package_facts(&package.path)?)))
        .collect()
}

/// The cross-package validation shared by `--mode app`, `--mode multiApp` and `pack`.
fn validate_facts(facts: &[(&AppPackage, PackageFacts)]) -> Result<(), String> {
    let Some((first_package, first)) = facts.first() else {
        return Err("no package to assemble into an app".to_string());
    };
    // `checkBundleTypeConsistency` runs before the rest of the app-mode checks.
    for (package, fact) in facts {
        if fact.bundle_type != first.bundle_type {
            return Err(format!(
                "{} and {} disagree on bundleType: {} vs {} — the bundleType is inconsistent \
                 for different HAP and HSP modules",
                first_package.path.display(),
                package.path.display(),
                fact.bundle_type,
                first.bundle_type
            ));
        }
    }
    // A `shared` bundleType is the "shared App": exactly one HSP, nothing else.
    if first.bundle_type == SHARED {
        if facts.len() > 1 {
            return Err(format!(
                "bundleType 'shared' holds exactly one HSP module, got {} packages — only one \
                 item can be entered in --hsp-path when bundleType is shared",
                facts.len()
            ));
        }
        if !first.is_shared_package() {
            return Err(format!(
                "{}: bundleType 'shared' requires an HSP whose module.type is 'shared', got '{}'",
                first_package.path.display(),
                first.module_type
            ));
        }
    }

    for (package, fact) in facts {
        for (field, mine, theirs) in [
            (
                "bundleName",
                fact.bundle_name.as_str(),
                first.bundle_name.as_str(),
            ),
            (
                "releaseType",
                fact.release_type.as_str(),
                first.release_type.as_str(),
            ),
            (
                "targetBundleName",
                fact.target_bundle_name.as_str(),
                first.target_bundle_name.as_str(),
            ),
        ] {
            if mine != theirs {
                return Err(format!(
                    "{} and {} disagree on {field}: {mine} vs {theirs} — an app holds one bundle",
                    first_package.path.display(),
                    package.path.display()
                ));
            }
        }
        if fact.bundle_name.is_empty() {
            return Err(format!(
                "{}: module.json declares no app.bundleName",
                package.path.display()
            ));
        }
        if fact.version_code != first.version_code {
            return Err(format!(
                "{} and {} disagree on versionCode: {} vs {}",
                first_package.path.display(),
                package.path.display(),
                fact.version_code,
                first.version_code
            ));
        }
        if fact.target_priority != first.target_priority {
            return Err(format!(
                "{} and {} disagree on targetPriority: {} vs {}",
                first_package.path.display(),
                package.path.display(),
                fact.target_priority,
                first.target_priority
            ));
        }
        if fact.debug != first.debug {
            return Err(format!(
                "{} and {} disagree on debug: {} vs {}",
                first_package.path.display(),
                package.path.display(),
                fact.debug,
                first.debug
            ));
        }
    }

    // checkModuleNameIsValid: one module name per package.
    let mut modules: BTreeSet<&str> = BTreeSet::new();
    for (package, fact) in facts {
        if !modules.insert(fact.module_name.as_str()) {
            return Err(format!(
                "{}: module name '{}' is declared by more than one package",
                package.path.display(),
                fact.module_name
            ));
        }
    }

    // moduleDebugValidation: a release app forbids a debug HSP.
    if !first.debug {
        if let Some((package, fact)) = facts
            .iter()
            .find(|(package, fact)| !PackageFacts::is_hap(&package.path) && fact.debug)
        {
            return Err(format!(
                "{}: HSP module '{}' is debug while the HAPs are release — when the debug value \
                 of a HAP is false, the debug value of an HSP must also be false",
                package.path.display(),
                fact.module_name
            ));
        }
    }

    // appFieldsIsValid: the HAPs agree on the three version numbers and each is at least the
    // largest value any HSP declares.
    let haps: Vec<&PackageFacts> = facts
        .iter()
        .filter(|(package, _)| PackageFacts::is_hap(&package.path))
        .map(|(_, fact)| fact)
        .collect();
    let hsps: Vec<&PackageFacts> = facts
        .iter()
        .filter(|(package, _)| !PackageFacts::is_hap(&package.path))
        .map(|(_, fact)| fact)
        .collect();
    let Some(base) = haps.first() else {
        // An HSP-only app has no HAP to bound; the shared-app rule above already applied.
        return Ok(());
    };
    for fact in &haps {
        for (field, mine, theirs) in [
            (
                "minCompatibleVersionCode",
                fact.min_compatible_version_code,
                base.min_compatible_version_code,
            ),
            (
                "targetAPIVersion",
                fact.target_api_version,
                base.target_api_version,
            ),
            ("minAPIVersion", fact.min_api_version, base.min_api_version),
        ] {
            if mine != theirs {
                return Err(format!(
                    "{} and {} disagree on {field}: {mine} vs {theirs} — the {field} of every \
                     HAP must be the same",
                    first_package.path.display(),
                    facts[0].0.path.display()
                ));
            }
        }
    }
    for (field, hap_value, hsp) in [
        (
            "minCompatibleVersionCode",
            base.min_compatible_version_code,
            hsps.iter()
                .max_by_key(|fact| fact.min_compatible_version_code),
        ),
        (
            "targetAPIVersion",
            base.target_api_version,
            hsps.iter().max_by_key(|fact| fact.target_api_version),
        ),
        (
            "minAPIVersion",
            base.min_api_version,
            hsps.iter().max_by_key(|fact| fact.min_api_version),
        ),
    ] {
        let Some(hsp) = hsp else {
            continue;
        };
        let hsp_value = match field {
            "minCompatibleVersionCode" => hsp.min_compatible_version_code,
            "targetAPIVersion" => hsp.target_api_version,
            _ => hsp.min_api_version,
        };
        if hap_value < hsp_value {
            return Err(format!(
                "HAP module '{}': {field} ({hap_value}) is lower than the same field of HSP \
                 module '{}' ({hsp_value}) — a HAP's {field} must not be lower than every HSP's",
                base.module_name, hsp.module_name
            ));
        }
    }
    Ok(())
}

/// `--atomic-service-*-size-limit`: KB bounds, defaults as `Compressor.java` declares them.
#[derive(Debug, Clone, Copy)]
pub struct AtomicServiceLimits {
    pub entry_kb: u32,
    pub non_entry_kb: u32,
    pub total_kb: u32,
}

impl Default for AtomicServiceLimits {
    fn default() -> Self {
        Self {
            entry_kb: 2048,
            non_entry_kb: 2048,
            total_kb: ATOMIC_SIZE_LIMIT_MAX,
        }
    }
}

impl AtomicServiceLimits {
    /// Parse one limit: a KB count in `[0, 4194304]`; `key` names the flag for the error.
    pub fn parse_one(key: &str, value: &str) -> Result<u32, String> {
        let parsed: u32 = value.parse().map_err(|_| {
            format!("input --{key} value invalid: '{value}' is not a number between 0 and 4194304")
        })?;
        if parsed > ATOMIC_SIZE_LIMIT_MAX {
            return Err(format!(
                "input --{key} value out of range [0,4194304]: {parsed}."
            ));
        }
        Ok(parsed)
    }

    /// Parse the three flags; an absent flag keeps its default.
    pub fn parse(
        entry: Option<&str>,
        non_entry: Option<&str>,
        total: Option<&str>,
    ) -> Result<Self, String> {
        let defaults = Self::default();
        Ok(Self {
            entry_kb: match entry {
                Some(value) => Self::parse_one("atomic-service-entry-size-limit", value)?,
                None => defaults.entry_kb,
            },
            non_entry_kb: match non_entry {
                Some(value) => Self::parse_one("atomic-service-non-entry-size-limit", value)?,
                None => defaults.non_entry_kb,
            },
            total_kb: match total {
                Some(value) => Self::parse_one("atomic-service-total-size-limit", value)?,
                None => defaults.total_kb,
            },
        })
    }
}

/// The knobs `--mode app` / `--mode multiApp` take.
#[derive(Debug, Clone, Copy)]
pub struct AppOptions {
    /// `--force`: replace an existing `--out-path`.
    pub force: bool,
    /// `--compress-level` (1-9, default 1): the deflate level of a release package entry and of
    /// a deflated entry inside a re-written package.
    pub compress_level: u8,
    pub limits: AtomicServiceLimits,
    /// `--replace-pack-info` (API 22+, default `true`): replace each package's own `pack.info`
    /// with the app-level one while assembling. `Compressor.compressApp` adds the original
    /// package path unchanged when the flag is `false`; `CompressVerify` accepts only `true` or
    /// `false`.
    pub replace_pack_info: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            force: false,
            compress_level: 1,
            limits: AtomicServiceLimits::default(),
            replace_pack_info: true,
        }
    }
}

/// `--force`: exactly `true` or `false`.
pub fn parse_force(value: &str) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!(
            "If the --force parameter is configured, the value must be either 'true' or \
             'false', not '{other}'"
        )),
    }
}

/// `--compress-level`: 1-9 inclusive.
pub fn parse_compress_level(value: &str) -> Result<u8, String> {
    let level: u8 = value
        .parse()
        .map_err(|_| format!("--compress-level value '{value}' is not a number between 1-9"))?;
    if !(1..=9).contains(&level) {
        return Err(format!(
            "--compress-level value '{value}' is not a number between 1-9"
        ));
    }
    Ok(level)
}

/// One entry of an app container, as written.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    /// Uncompressed bytes.
    pub bytes: u64,
    /// Compressed bytes, the number the atomic-service size limits compare.
    pub compressed: u64,
    /// `stored` or `deflated`.
    pub method: String,
}

/// What an app assembly answered with: the entry list plus the container's digest.
#[derive(Debug, Clone)]
pub struct PackReport {
    pub entries: Vec<AppEntry>,
    /// Uncompressed bytes over every entry.
    pub bytes: u64,
    /// The container file's size.
    pub size: u64,
    pub sha256: String,
}

impl PackReport {
    /// The entry names in container order.
    pub fn names(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }

    /// One entry by name.
    pub fn entry(&self, name: &str) -> Option<&AppEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }
}

/// How a package's entry inside the app is named when the caller does not name it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EntryNaming {
    /// `AddFileOrDirectoryToZip` names the entry after the input file (`entry-unsigned.hap`).
    FileName,
    /// hvolt's build output carries the `-unsigned`/`-signed` mark; the build strips it so the
    /// app holds `entry.hap`, the name the reference app carries for the same module.
    Stripped,
}

/// One package input: its path, the app entry name when the caller already knows it, and the
/// caller's own read of `app.debug` (the build has it; the manifest read is the fallback). The
/// debug flag decides whether the package entry is stored or deflated in the container.
#[derive(Debug, Clone)]
pub struct AppInput {
    pub path: PathBuf,
    pub entry: Option<String>,
    pub debug: Option<bool>,
}

impl AppInput {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            entry: None,
            debug: None,
        }
    }

    fn named(path: impl Into<PathBuf>, entry: impl Into<String>, debug: bool) -> Self {
        Self {
            path: path.into(),
            entry: Some(entry.into()),
            debug: Some(debug),
        }
    }
}

/// One `--hap-path`/`--hsp-path` input set for `--mode app`.
pub struct AppInputs {
    /// HAPs first, then HSPs, in the order the reference packs them.
    pub packages: Vec<AppInput>,
    pub pack_info: PathBuf,
    pub pack_res: Option<PathBuf>,
    pub pac_json: Option<PathBuf>,
    pub encrypt_json: Option<PathBuf>,
    pub signature: Option<PathBuf>,
    pub certificate: Option<PathBuf>,
    pub naming: EntryNaming,
}

/// `--mode multiApp` inputs: the three lists (`--hap-list`, `--hsp-list`, `--app-list`).
pub struct MultiAppInputs {
    pub haps: Vec<PathBuf>,
    pub hsps: Vec<PathBuf>,
    pub apps: Vec<PathBuf>,
    pub pac_json: Option<PathBuf>,
    pub encrypt_json: Option<PathBuf>,
}

/// `CompatibleProcess`: a comma-separated list where each item is a file with the suffix or a
/// directory whose matching entries all join the list.
pub fn expand_inputs(spec: &str, suffix: &str) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for item in spec.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let path = PathBuf::from(item);
        if path.is_dir() {
            let mut entries = std::fs::read_dir(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|entry| has_suffix(entry, suffix))
                .collect::<Vec<_>>();
            entries.sort();
            if entries.is_empty() {
                return Err(format!(
                    "{}: no '{suffix}' file in the declared directory",
                    path.display()
                ));
            }
            out.extend(entries);
        } else if path.is_file() && has_suffix(&path, suffix) {
            out.push(path);
        } else {
            return Err(format!(
                "{}: must be a '{suffix}' file or a directory holding them",
                path.display()
            ));
        }
    }
    Ok(out)
}

fn has_suffix(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_lowercase().ends_with(suffix))
}

/// Assemble `--mode app`: `<out>` from the inputs, checked the way the reference checks them.
pub fn app_pack(
    inputs: &AppInputs,
    out: &Path,
    options: &AppOptions,
) -> Result<PackReport, String> {
    check_out_path(out, options.force)?;
    check_required_file(&inputs.pack_info, PACK_INFO, "pack-info-path")?;
    check_optional_file(inputs.pack_res.as_deref(), PACK_RES, "pack-res-path")?;
    check_optional_file(inputs.pac_json.as_deref(), PAC_JSON, "pac-json-path")?;
    check_optional_file(inputs.encrypt_json.as_deref(), ENCRYPT_JSON, "encrypt-path")?;
    check_optional_exists(inputs.signature.as_deref(), "signature-path")?;
    check_optional_exists(inputs.certificate.as_deref(), "certificate-path")?;
    if inputs.packages.is_empty() {
        return Err("--hap-path or --hsp-path is empty: an app needs at least one package".into());
    }
    for input in &inputs.packages {
        check_package_file(&input.path)?;
    }
    let staging = staging_dir(out, ".app-staging");
    let result = assemble_app(inputs, out, options, &staging);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn assemble_app(
    inputs: &AppInputs,
    out: &Path,
    options: &AppOptions,
    staging: &Path,
) -> Result<PackReport, String> {
    let packages: Vec<AppPackage> = inputs
        .packages
        .iter()
        .map(|input| {
            let entry = input.entry.clone().unwrap_or_else(|| match inputs.naming {
                EntryNaming::FileName => file_name(&input.path),
                EntryNaming::Stripped => entry_name(&input.path),
            });
            AppPackage {
                path: input.path.clone(),
                entry,
                debug: false,
            }
        })
        .collect();
    let facts = facts_for(&packages)?;
    validate_facts(&facts)?;

    // Every package is staged with the app-level pack.info inside it.
    let mut staged: Vec<(String, PathBuf, bool)> = Vec::with_capacity(facts.len());
    for ((package, fact), input) in facts.iter().zip(&inputs.packages) {
        let target = staging.join("inner").join(&package.entry);
        if options.replace_pack_info {
            rewrite_package(
                &package.path,
                &inputs.pack_info,
                options.compress_level,
                &target,
            )?;
        } else {
            // `--replace-pack-info false`: the package goes into the app unchanged, exactly the
            // original path `compressApp` adds to its file list.
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
            std::fs::copy(&package.path, &target).map_err(|e| {
                format!(
                    "copy {} to {}: {e}",
                    package.path.display(),
                    target.display()
                )
            })?;
        }
        staged.push((
            package.entry.clone(),
            target,
            input.debug.unwrap_or(fact.debug),
        ));
    }

    let mut entries: Vec<OuterEntry> = Vec::new();
    if let Some(certificate) = &inputs.certificate {
        entries.push(OuterEntry::file(certificate)?);
    }
    if let Some(signature) = &inputs.signature {
        entries.push(OuterEntry::file(signature)?);
    }
    for (entry, path, debug) in &staged {
        entries.push(OuterEntry {
            name: entry.clone(),
            path: path.clone(),
            stored: *debug,
        });
    }
    if let Some(pack_res) = &inputs.pack_res {
        entries.push(OuterEntry::file(pack_res)?);
    }
    entries.push(OuterEntry {
        name: PACK_INFO.to_string(),
        path: inputs.pack_info.clone(),
        stored: true,
    });
    if let Some(encrypt) = &inputs.encrypt_json {
        entries.push(OuterEntry::file(encrypt)?);
    }
    if let Some(pac) = &inputs.pac_json {
        entries.push(OuterEntry::file(pac)?);
    }

    write_outer_zip(&entries, out, options)?;
    let report = report_for(out)?;
    check_atomic_service(&report, &facts, options.limits)?;
    Ok(report)
}

/// Assemble `--mode multiApp`: nested apps plus the two lists into one `.app`.
pub fn multi_app_pack(
    inputs: &MultiAppInputs,
    out: &Path,
    options: &AppOptions,
) -> Result<PackReport, String> {
    check_out_path(out, options.force)?;
    check_optional_file(inputs.pac_json.as_deref(), PAC_JSON, "pac-json-path")?;
    check_optional_file(inputs.encrypt_json.as_deref(), ENCRYPT_JSON, "encrypt-path")?;
    if inputs.haps.is_empty() && inputs.hsps.is_empty() && inputs.apps.is_empty() {
        return Err(
            "--hap-list, --hsp-list and --app-list are empty: multiApp needs at least one".into(),
        );
    }
    let staging = staging_dir(out, ".app-multi-staging");
    let result = assemble_multi_app(inputs, out, options, &staging);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn assemble_multi_app(
    inputs: &MultiAppInputs,
    out: &Path,
    options: &AppOptions,
    staging: &Path,
) -> Result<PackReport, String> {
    let selected = staging.join("selected");
    let work = staging.join("work");
    std::fs::create_dir_all(&selected)
        .map_err(|e| format!("create {}: {e}", selected.display()))?;
    std::fs::create_dir_all(&work).map_err(|e| format!("create {}: {e}", work.display()))?;

    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut packages: Vec<PathBuf> = Vec::new();
    let mut infos: Vec<PathBuf> = Vec::new();
    // Nested apps first (Java's `disposeApp`), then the two lists (`disposeHap`).
    for (index, app) in inputs.apps.iter().enumerate() {
        if !has_suffix(app, ".app") {
            return Err(format!(
                "{}: --app-list must name a .app file",
                app.display()
            ));
        }
        let mut archive = open_archive(app)?;
        let mut nested = 0usize;
        for position in 0..archive.len() {
            let mut entry = archive
                .by_index(position)
                .map_err(|e| format!("{}: entry {position}: {e}", app.display()))?;
            let name = entry.name().to_string();
            if !(name.to_lowercase().ends_with(".hap") || name.to_lowercase().ends_with(".hsp")) {
                continue;
            }
            let file_name = base_name(&name);
            if !names.insert(file_name.clone()) {
                return Err(format!(
                    "{}: package '{file_name}' appears more than once across the inputs",
                    app.display()
                ));
            }
            let target = selected.join(&file_name);
            let mut body = Vec::new();
            entry
                .read_to_end(&mut body)
                .map_err(|e| format!("read {}: {e}", name))?;
            std::fs::write(&target, &body)
                .map_err(|e| format!("write {}: {e}", target.display()))?;
            packages.push(target);
            nested += 1;
        }
        if nested == 0 {
            return Err(format!(
                "{}: the app carries no .hap or .hsp entry",
                app.display()
            ));
        }
        let info = work.join(format!("{index}.pack.info"));
        write_zip_entry(app, PACK_INFO, &info)?;
        infos.push(info);
    }
    for path in inputs.haps.iter().chain(inputs.hsps.iter()) {
        check_package_file(path)?;
        let file_name = file_name(path);
        if !names.insert(file_name.clone()) {
            return Err(format!(
                "{}: package '{file_name}' appears more than once across the inputs",
                path.display()
            ));
        }
        let target = selected.join(&file_name);
        std::fs::copy(path, &target).map_err(|e| format!("copy {}: {e}", path.display()))?;
        let info = work.join(format!("{}.pack.info", packages.len()));
        write_zip_entry(path, PACK_INFO, &info)?;
        infos.push(info);
        packages.push(target);
    }

    let merged = merge_pack_info(&infos)?;
    let merged_path = work.join(PACK_INFO);
    write_pack_info(&merged, &merged_path)?;

    // Every selected package is re-written with the merged pack.info and stored in the app
    // (multiApp's `pathToFile(..., false)` never deflates a package entry).
    let mut staged = Vec::with_capacity(packages.len());
    for path in &packages {
        let target = work.join("inner").join(file_name(path));
        rewrite_package(path, &merged_path, options.compress_level, &target)?;
        staged.push((file_name(path), target));
    }

    let app_packages: Vec<AppPackage> = packages
        .iter()
        .map(|path| AppPackage {
            path: path.clone(),
            entry: file_name(path),
            debug: false,
        })
        .collect();
    let facts = facts_for(&app_packages)?;
    validate_facts(&facts)?;

    let mut entries: Vec<OuterEntry> = staged
        .into_iter()
        .map(|(name, path)| OuterEntry {
            name,
            path,
            stored: true,
        })
        .collect();
    entries.push(OuterEntry {
        name: PACK_INFO.to_string(),
        path: merged_path,
        stored: true,
    });
    if let Some(encrypt) = &inputs.encrypt_json {
        entries.push(OuterEntry::file(encrypt)?);
    }
    if let Some(pac) = &inputs.pac_json {
        entries.push(OuterEntry::file(pac)?);
    }
    write_outer_zip(&entries, out, options)?;
    let report = report_for(out)?;
    check_atomic_service(&report, &facts, options.limits)?;
    Ok(report)
}

/// The build-side entry point: assemble an app from packages the build already wrote, with the
/// app-level `pack.info` the build merged. `--force true` because the build names the output and
/// rewrites it on every `hvolt build` / `hvolt pack`.
pub fn pack(
    packages: &[AppPackage],
    pack_info: &Path,
    pack_res: Option<&Path>,
    out: &Path,
) -> Result<(), String> {
    if packages.is_empty() {
        return Err("an app needs at least one HAP or HSP".to_string());
    }
    let inputs = AppInputs {
        packages: packages
            .iter()
            .map(|package| {
                AppInput::named(package.path.clone(), package.entry.clone(), package.debug)
            })
            .collect(),
        pack_info: pack_info.to_path_buf(),
        pack_res: pack_res.map(Path::to_path_buf),
        pac_json: None,
        encrypt_json: None,
        signature: None,
        certificate: None,
        naming: EntryNaming::Stripped,
    };
    let options = AppOptions {
        force: true,
        ..AppOptions::default()
    };
    app_pack(&inputs, out, &options).map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// paths, entries, zip writing
// ---------------------------------------------------------------------------------------------

struct OuterEntry {
    name: String,
    path: PathBuf,
    /// A debug package and every metadata entry are stored; a release package is deflated.
    stored: bool,
}

impl OuterEntry {
    fn file(path: &Path) -> Result<Self, String> {
        let name = file_name(path);
        if name.is_empty() {
            return Err(format!("{}: has no file name", path.display()));
        }
        Ok(Self {
            name,
            path: path.to_path_buf(),
            stored: true,
        })
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn check_out_path(out: &Path, force: bool) -> Result<(), String> {
    if !has_suffix(out, ".app") {
        return Err(format!("{}: --out-path must end with .app", out.display()));
    }
    if out.exists() {
        if !force {
            return Err(format!(
                "{}: --out-path already exists — pass --force true to replace it",
                out.display()
            ));
        }
        std::fs::remove_file(out).map_err(|e| format!("clean {}: {e}", out.display()))?;
    }
    Ok(())
}

fn check_required_file(path: &Path, name: &str, flag: &str) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!(
            "{}: --{flag} is empty or does not name a file",
            path.display()
        ));
    }
    check_file_name(path, name, flag)
}

fn check_optional_file(path: Option<&Path>, name: &str, flag: &str) -> Result<(), String> {
    let Some(path) = path else {
        return Ok(());
    };
    if !path.is_file() {
        return Err(format!("{}: --{flag} is not a file", path.display()));
    }
    check_file_name(path, name, flag)
}

fn check_file_name(path: &Path, name: &str, flag: &str) -> Result<(), String> {
    let found = file_name(path);
    if found != name {
        return Err(format!(
            "{}: --{flag} must be named '{name}', not '{found}'",
            path.display()
        ));
    }
    Ok(())
}

fn check_optional_exists(path: Option<&Path>, flag: &str) -> Result<(), String> {
    let Some(path) = path else {
        return Ok(());
    };
    if !path.is_file() {
        return Err(format!("{}: --{flag} is invalid", path.display()));
    }
    Ok(())
}

fn check_package_file(path: &Path) -> Result<(), String> {
    if !path.is_file() || !(has_suffix(path, ".hap") || has_suffix(path, ".hsp")) {
        return Err(format!("{}: must be a .hap or .hsp file", path.display()));
    }
    Ok(())
}

fn staging_dir(out: &Path, prefix: &str) -> PathBuf {
    out.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{prefix}-{}", std::process::id()))
}

fn method_name(method: zip::CompressionMethod) -> String {
    match method {
        zip::CompressionMethod::Stored => "stored",
        _ => "deflated",
    }
    .to_string()
}

fn file_options(stored: bool, level: u8) -> zip::write::SimpleFileOptions {
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
    if stored {
        options.compression_method(zip::CompressionMethod::Stored)
    } else {
        options
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(i64::from(level)))
    }
}

fn write_outer_zip(entries: &[OuterEntry], out: &Path, options: &AppOptions) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let written = (|| -> Result<(), String> {
        let file =
            std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
        let mut writer = zip::ZipWriter::new(file);
        for entry in entries {
            let entry_options = file_options(entry.stored, options.compress_level);
            writer
                .start_file(entry.name.as_str(), entry_options)
                .map_err(|e| format!("zip entry {}: {e}", entry.name))?;
            let body = std::fs::read(&entry.path)
                .map_err(|e| format!("read {}: {e}", entry.path.display()))?;
            writer
                .write_all(&body)
                .map_err(|e| format!("write {}: {e}", entry.name))?;
        }
        writer
            .finish()
            .map(|_| ())
            .map_err(|e| format!("finish: {e}"))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(out);
    }
    written
}

/// Copy one package into `out`, replacing its embedded `pack.info` with `pack_info`.
///
/// Upstream preserves each entry's method (`ZipEntry.getMethod() == STORED` keeps the stored
/// entry, everything else is re-deflated at the app's compress level) and appends the new
/// `pack.info` stored.
fn rewrite_package(
    package: &Path,
    pack_info: &Path,
    compress_level: u8,
    out: &Path,
) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut archive = open_archive(package)?;
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("{}: entry {index}: {e}", package.display()))?;
        let name = entry.name().to_string();
        if name == PACK_INFO {
            continue;
        }
        let permissions = entry.unix_mode().unwrap_or(0o644);
        if entry.is_dir() || name.ends_with('/') {
            let options = file_options(true, compress_level).unix_permissions(permissions);
            writer
                .add_directory(name.clone(), options)
                .map_err(|e| format!("zip directory {name}: {e}"))?;
            continue;
        }
        let stored = entry.compression() == zip::CompressionMethod::Stored;
        let mut body = Vec::new();
        entry
            .read_to_end(&mut body)
            .map_err(|e| format!("read {name}: {e}"))?;
        let options = file_options(stored, compress_level).unix_permissions(permissions);
        writer
            .start_file(name.clone(), options)
            .map_err(|e| format!("zip entry {name}: {e}"))?;
        writer
            .write_all(&body)
            .map_err(|e| format!("write {name}: {e}"))?;
    }
    let options = file_options(true, compress_level);
    writer
        .start_file(PACK_INFO, options)
        .map_err(|e| format!("zip entry {PACK_INFO}: {e}"))?;
    let body =
        std::fs::read(pack_info).map_err(|e| format!("read {}: {e}", pack_info.display()))?;
    writer
        .write_all(&body)
        .map_err(|e| format!("write {PACK_INFO}: {e}"))?;
    writer
        .finish()
        .map(|_| ())
        .map_err(|e| format!("finish: {e}"))
}

fn open_archive(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    zip::ZipArchive::new(file)
        .map_err(|e| format!("{}: not a package archive: {e}", path.display()))
}

fn read_zip_entry(path: &Path, wanted: &str) -> Result<String, String> {
    let mut archive = open_archive(path)?;
    let mut entry = archive
        .by_name(wanted)
        .map_err(|e| format!("{}: no {wanted}: {e}", path.display()))?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(text)
}

fn write_zip_entry(package: &Path, wanted: &str, out: &Path) -> Result<(), String> {
    let mut archive = open_archive(package)?;
    let mut entry = archive
        .by_name(wanted)
        .map_err(|e| format!("{}: no {wanted}: {e}", package.display()))?;
    let mut body = Vec::new();
    entry
        .read_to_end(&mut body)
        .map_err(|e| format!("read {}: {e}", package.display()))?;
    write_file(out, &body)
}

fn report_for(out: &Path) -> Result<PackReport, String> {
    let mut archive = open_archive(out)?;
    let mut entries = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|e| format!("{}: entry {index}: {e}", out.display()))?;
        entries.push(AppEntry {
            name: entry.name().to_string(),
            bytes: entry.size(),
            compressed: entry.compressed_size(),
            method: method_name(entry.compression()),
        });
    }
    let size = std::fs::metadata(out)
        .map_err(|e| format!("stat {}: {e}", out.display()))?
        .len();
    Ok(PackReport {
        bytes: entries.iter().map(|entry| entry.bytes).sum(),
        entries,
        size,
        sha256: sha256_file(out)?,
    })
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// `checkAppAtomicServiceCompressedSizeValid`: only an `atomicService` bundle is bounded, and
/// only by the compressed size each package has inside the written app.
fn check_atomic_service(
    report: &PackReport,
    facts: &[(&AppPackage, PackageFacts)],
    limits: AtomicServiceLimits,
) -> Result<(), String> {
    let Some((_, first)) = facts.first() else {
        return Ok(());
    };
    if first.bundle_type != ATOMIC_SERVICE {
        return Ok(());
    }
    let by_entry: BTreeMap<&str, &PackageFacts> = facts
        .iter()
        .map(|(package, fact)| (package.entry.as_str(), fact))
        .collect();
    let mut sizes: BTreeMap<&str, u64> = BTreeMap::new();
    let mut types: BTreeMap<&str, &str> = BTreeMap::new();
    let mut deps: BTreeMap<&str, &[String]> = BTreeMap::new();
    for entry in &report.entries {
        let Some(fact) = by_entry.get(entry.name.as_str()) else {
            continue;
        };
        sizes.insert(fact.module_name.as_str(), entry.compressed);
        types.insert(fact.module_name.as_str(), fact.module_type.as_str());
        deps.insert(fact.module_name.as_str(), fact.dependencies.as_slice());
    }
    let limit_kb = |module_type: &str| -> u64 {
        u64::from(if module_type == "entry" {
            limits.entry_kb
        } else {
            limits.non_entry_kb
        })
    };
    let total = u64::from(limits.total_kb) * 1024;
    for (module, size) in &sizes {
        let module_type = types.get(module).copied().unwrap_or_default();
        let limit = limit_kb(module_type) * 1024;
        if limit != 0 && *size >= limit {
            return Err(format!(
                "module '{module}': compressed size {size} B is over the {module_type} limit \
                 ({} KB)",
                limit_kb(module_type)
            ));
        }
    }
    for (module, size) in &sizes {
        let module_type = types.get(module).copied().unwrap_or_default();
        let limit = limit_kb(module_type) * 1024;
        let sum = module_with_dependencies(module, *size, &deps, &sizes);
        if limit != 0 && sum >= limit {
            return Err(format!(
                "module '{module}' and its dependencies: compressed size {sum} B is over the \
                 {module_type} limit ({} KB)",
                limit_kb(module_type)
            ));
        }
        if total != 0 && sum >= total {
            return Err(format!(
                "module '{module}' and its dependencies: compressed size {sum} B is over the \
                 total limit ({} KB)",
                limits.total_kb
            ));
        }
    }
    Ok(())
}

fn module_with_dependencies(
    module: &str,
    own: u64,
    deps: &BTreeMap<&str, &[String]>,
    sizes: &BTreeMap<&str, u64>,
) -> u64 {
    let mut sum = own;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut stack: Vec<&str> = deps
        .get(module)
        .map(|list| list.iter().map(String::as_str).collect())
        .unwrap_or_default();
    while let Some(dependency) = stack.pop() {
        if !seen.insert(dependency) {
            continue;
        }
        if let Some(size) = sizes.get(dependency) {
            sum += size;
        }
        if let Some(child) = deps.get(dependency) {
            stack.extend(child.iter().map(String::as_str));
        }
    }
    sum
}

// ---------------------------------------------------------------------------------------------
// unpacking: `app_unpacking_tool.jar`
// ---------------------------------------------------------------------------------------------

/// The unpacking tool's `--mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnpackMode {
    Hap,
    Har,
    App,
    Hsp,
    Appqf,
}

impl UnpackMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "hap" => Ok(Self::Hap),
            "har" => Ok(Self::Har),
            "app" => Ok(Self::App),
            "hsp" => Ok(Self::Hsp),
            "appqf" => Ok(Self::Appqf),
            other => Err(format!(
                "--mode '{other}' is not one of hap, har, app, hsp, appqf"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hap => "hap",
            Self::Har => "har",
            Self::App => "app",
            Self::Hsp => "hsp",
            Self::Appqf => "appqf",
        }
    }

    /// The input flag and file suffix the mode reads.
    fn input(self) -> (&'static str, &'static str) {
        match self {
            Self::Hap => ("hap-path", ".hap"),
            Self::Har => ("har-path", ".har"),
            Self::App => ("app-path", ".app"),
            Self::Hsp => ("hsp-path", ".hsp"),
            Self::Appqf => ("appqf-path", ".appqf"),
        }
    }
}

/// The unpacking tool's switches. `force` may replace an existing `--out-path`; `rpcid` only
/// applies to a HAP and extracts just the root `rpcid.sc`; `libs` only applies to a HAP/HSP and
/// splits the package by ABI, optionally narrowed by `cpu_abis`.
#[derive(Debug, Clone, Default)]
pub struct UnpackOptions {
    pub force: bool,
    pub rpcid: bool,
    pub libs: bool,
    pub cpu_abis: Vec<String>,
}

/// `--libs`: exactly `true` or `false`.
pub fn parse_libs(value: &str) -> Result<bool, String> {
    parse_force(value).map_err(|_| format!("--libs must be 'true' or 'false', not '{value}'"))
}

/// `--rpcid`: exactly `true` or `false`.
pub fn parse_rpcid(value: &str) -> Result<bool, String> {
    parse_force(value).map_err(|_| format!("--rpcid must be 'true' or 'false', not '{value}'"))
}

/// `--cpu-abis`: a comma-separated ABI list (empty items dropped).
pub fn parse_cpu_abis(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

/// What one unpack answered with.
#[derive(Debug, Clone)]
pub struct UnpackReport {
    pub mode: UnpackMode,
    pub out: PathBuf,
    /// Files written (directories are created but not counted, as the tool counts files).
    pub entries: usize,
    /// Uncompressed bytes written.
    pub bytes: u64,
    /// The ABIs a `--libs` split emitted, sorted; empty for every other mode.
    pub abis: Vec<String>,
}

/// Unpack one package the way `app_unpacking_tool.jar --mode <mode>` does.
pub fn unpack(
    mode: UnpackMode,
    input: &Path,
    out: &Path,
    options: &UnpackOptions,
) -> Result<UnpackReport, String> {
    let (flag, suffix) = mode.input();
    if !input.is_file() || !has_suffix(input, suffix) {
        return Err(format!(
            "{}: --{flag} must be a file whose name ends with {suffix}",
            input.display()
        ));
    }
    if options.libs && !matches!(mode, UnpackMode::Hap | UnpackMode::Hsp) {
        return Err(format!(
            "--libs is only valid in hap/hsp mode, not in {} mode",
            mode.as_str()
        ));
    }
    let mut archive = open_archive(input)?;
    // `libsCommandVerify` disables rpcid when `--libs true` is set.
    if mode == UnpackMode::Hap && options.rpcid && !options.libs {
        return unpack_rpcid(&mut archive, out, options);
    }
    prepare_out(out, options.force)?;
    if options.libs {
        return unpack_by_abi(&mut archive, input, out, mode, &options.cpu_abis);
    }
    let (entries, bytes) = extract_all(&mut archive, out)?;
    Ok(UnpackReport {
        mode,
        out: out.to_path_buf(),
        entries,
        bytes,
        abis: Vec::new(),
    })
}

/// `unpackageProcess`'s output handling: an existing `--out-path` needs `--force true`, and a
/// forced run starts from an empty directory. An `rpcid` extraction only guards its one file.
fn prepare_out(out: &Path, force: bool) -> Result<(), String> {
    if out.exists() {
        if !force {
            return Err(format!(
                "{}: the output already exists — pass --force true to replace it",
                out.display()
            ));
        }
        if out.is_dir() {
            std::fs::remove_dir_all(out).map_err(|e| format!("clean {}: {e}", out.display()))?;
        } else {
            std::fs::remove_file(out).map_err(|e| format!("clean {}: {e}", out.display()))?;
        }
    }
    std::fs::create_dir_all(out).map_err(|e| format!("create {}: {e}", out.display()))
}

fn extract_all<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    out: &Path,
) -> Result<(usize, u64), String> {
    let mut entries = 0usize;
    let mut bytes = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("entry {index}: {e}"))?;
        let name = entry.name().to_string();
        if name.is_empty() {
            continue;
        }
        let target = join_safe(out, &name)?;
        if entry.is_dir() || name.ends_with('/') {
            std::fs::create_dir_all(&target)
                .map_err(|e| format!("create {}: {e}", target.display()))?;
            continue;
        }
        let mut body = Vec::new();
        entry
            .read_to_end(&mut body)
            .map_err(|e| format!("read {name}: {e}"))?;
        write_file(&target, &body)?;
        entries += 1;
        bytes += body.len() as u64;
    }
    Ok((entries, bytes))
}

/// `--rpcid true`: only `rpcid.sc` leaves the HAP, and a HAP without one is an error.
fn unpack_rpcid<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    out: &Path,
    options: &UnpackOptions,
) -> Result<UnpackReport, String> {
    let target = out.join(RPCID_SC);
    if target.exists() && !options.force {
        return Err(format!(
            "{}: rpcid.sc already exists — pass --force true to replace it",
            target.display()
        ));
    }
    let mut entry = archive
        .by_name(RPCID_SC)
        .map_err(|_| format!("the package carries no {RPCID_SC}"))?;
    let mut body = Vec::new();
    entry
        .read_to_end(&mut body)
        .map_err(|e| format!("read {RPCID_SC}: {e}"))?;
    write_file(&target, &body)?;
    Ok(UnpackReport {
        mode: UnpackMode::Hap,
        out: out.to_path_buf(),
        entries: 1,
        bytes: body.len() as u64,
        abis: Vec::new(),
    })
}

/// `--libs true [--cpu-abis ...]`: one `<out>/<abi>/<package name>` archive per ABI.
fn unpack_by_abi<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    input: &Path,
    out: &Path,
    mode: UnpackMode,
    cpu_abis: &[String],
) -> Result<UnpackReport, String> {
    let temp = out.join("temp");
    let packagefile = temp.join("packagefile");
    let mut abis: BTreeSet<String> = BTreeSet::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("entry {index}: {e}"))?;
        let name = entry.name().to_string();
        if name.is_empty() || entry.is_dir() || name.ends_with('/') {
            continue;
        }
        if let Some(rest) = name.strip_prefix("libs/") {
            let abi = rest.split('/').next().unwrap_or_default().to_string();
            if abi.is_empty() {
                return Err(format!("{name}: the libs entry names no ABI"));
            }
            if !cpu_abis.is_empty() && !cpu_abis.iter().any(|wanted| wanted == &abi) {
                continue;
            }
            abis.insert(abi);
            let mut body = Vec::new();
            entry
                .read_to_end(&mut body)
                .map_err(|e| format!("read {name}: {e}"))?;
            write_file(&join_safe(&temp, rest)?, &body)?;
        } else {
            let mut body = Vec::new();
            entry
                .read_to_end(&mut body)
                .map_err(|e| format!("read {name}: {e}"))?;
            write_file(&join_safe(&packagefile, &name)?, &body)?;
        }
    }
    if !cpu_abis.is_empty() {
        let missing: Vec<&str> = cpu_abis
            .iter()
            .filter(|wanted| !abis.contains(*wanted))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "the specified ABI does not exist: {}",
                missing.join(", ")
            ));
        }
    }
    if abis.is_empty() {
        return Err("libs has no CPU ABI: the package carries no libs/<abi>/ entry".to_string());
    }
    if cpu_abis.is_empty() && abis.len() > MAX_CPU_ABIS {
        return Err(format!(
            "the architecture type exceeds the limit: {} > {MAX_CPU_ABIS}",
            abis.len()
        ));
    }
    let package_name = file_name(input);
    let mut entries = 0usize;
    let mut bytes = 0u64;
    for abi in &abis {
        let abi_dir = out.join(abi);
        std::fs::create_dir_all(&abi_dir)
            .map_err(|e| format!("create {}: {e}", abi_dir.display()))?;
        let target = abi_dir.join(&package_name);
        let file = std::fs::File::create(&target)
            .map_err(|e| format!("create {}: {e}", target.display()))?;
        let mut writer = zip::ZipWriter::new(file);
        // Every non-libs entry is stored, exactly as the tool's `compressFile(..., false)` does.
        let (count, size) = write_tree_into_zip(&packagefile, "", &mut writer, |_| true)?;
        entries += count;
        bytes += size;
        // `libs/<abi>/`: the tool deflates a non-`.so` member and stores every `.so`.
        let (count, size) = write_tree_into_zip(
            &temp.join(abi),
            &format!("libs/{abi}"),
            &mut writer,
            |name| name.to_lowercase().ends_with(".so"),
        )?;
        entries += count;
        bytes += size;
        writer
            .finish()
            .map_err(|e| format!("finish {}: {e}", target.display()))?;
    }
    let _ = std::fs::remove_dir_all(&temp);
    Ok(UnpackReport {
        mode,
        out: out.to_path_buf(),
        entries,
        bytes,
        abis: abis.into_iter().collect(),
    })
}

fn write_tree_into_zip<T: Write + std::io::Seek>(
    root: &Path,
    prefix: &str,
    writer: &mut zip::ZipWriter<T>,
    stored: impl Fn(&str) -> bool,
) -> Result<(usize, u64), String> {
    if !root.is_dir() {
        return Ok((0, 0));
    }
    let mut files = Vec::new();
    collect_files(root, &mut files)?;
    files.sort();
    let mut entries = 0usize;
    let mut bytes = 0u64;
    for file in files {
        let relative = file
            .strip_prefix(root)
            .map_err(|e| format!("{}: {e}", file.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        let name = if prefix.is_empty() {
            relative
        } else {
            format!("{prefix}/{relative}")
        };
        let options = file_options(stored(&name), 1);
        writer
            .start_file(name.clone(), options)
            .map_err(|e| format!("zip entry {name}: {e}"))?;
        let body = std::fs::read(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        writer
            .write_all(&body)
            .map_err(|e| format!("write {name}: {e}"))?;
        entries += 1;
        bytes += body.len() as u64;
    }
    Ok((entries, bytes))
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in std::fs::read_dir(root).map_err(|e| format!("read {}: {e}", root.display()))? {
        let entry = entry.map_err(|e| format!("read {}: {e}", root.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn write_file(path: &Path, body: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, body).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Join an archive entry name under `root`, refusing absolute names and `..` components.
fn join_safe(root: &Path, name: &str) -> Result<PathBuf, String> {
    let mut path = root.to_path_buf();
    for component in name.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            return Err(format!("{name}: '..' is refused in an archive entry name"));
        }
        if component.contains('\\') {
            return Err(format!("{name}: '\\' is refused in an archive entry name"));
        }
        path.push(component);
    }
    Ok(path)
}

fn base_name(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_string()
}

// ---------------------------------------------------------------------------------------------
// normalizing: `app_packing_tool --mode versionNormalize|packageNormalize|generalNormalize`
// ---------------------------------------------------------------------------------------------
//
// The three modes share one shape (`Compressor.versionNormalize`/`generalNormalize` and
// `PackageNormalize.normalize`): unpack one package, rewrite its root `module.json` (and its
// `pack.info`), then write the package back under the same file name in the output directory.
//
// * `versionNormalize` (`Compressor.versionNormalize`) rewrites `app.versionCode` and
//   `app.versionName` of every input HAP/HSP, refuses a requested code below any package's own
//   (`verifyModuleVersion`: "Input version code less than module … version code"), and writes
//   `version_record.json` with each package's originals.
// * `packageNormalize` (`PackageNormalize`) rewrites an HSP's `app.bundleName` and
//   `app.versionCode` in both `module.json` and `pack.info`; it takes HSP inputs only.
// * `generalNormalize` (API 20+) rewrites only the fields the caller names and writes
//   `general_record.json`; a `--bundle-type` on a package whose `module.installationFree` is
//   true but whose `app.bundleType` is absent is the upstream mismatch error.
//
// Upstream re-packs through its own packer, so its version/general outputs take the packer's
// entry order; hvolt keeps the input's entry order and only replaces the two metadata bodies.
// The rewritten JSON is serde_json's canonical form (sorted keys, no insignificant
// whitespace), while fastjson keeps insertion order — a byte-level difference that cannot be
// closed without running the reference tool (it needs a JRE this environment does not have).

/// The metadata-normalizing `app_packing_tool` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalizeMode {
    Version,
    Package,
    General,
}

impl NormalizeMode {
    /// Parse `--mode`, rejecting every other spelling the tool does not accept.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "versionNormalize" => Ok(Self::Version),
            "packageNormalize" => Ok(Self::Package),
            "generalNormalize" => Ok(Self::General),
            other => Err(format!(
                "--mode '{other}' is not one of versionNormalize, packageNormalize, \
                 generalNormalize"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Version => "versionNormalize",
            Self::Package => "packageNormalize",
            Self::General => "generalNormalize",
        }
    }

    /// The `PACKING_TOOL_ERR` code and description the mode answers a bad argument list with.
    fn args_error(self) -> (&'static str, &'static str) {
        match self {
            Self::Version => (
                "10011009",
                "Parse and check args invalid in versionNormalize mode.",
            ),
            Self::Package => (
                "10011008",
                "Parse and check args invalid in packageNormalize mode.",
            ),
            Self::General => (
                "10011021",
                "Parse and check args invalid in generalNormalize mode.",
            ),
        }
    }
}

/// The values a normalize run writes. Every field is optional because `generalNormalize`
/// rewrites only what the caller names; the other two modes require theirs (`normalize`
/// rejects a missing one with the mode's argument code).
#[derive(Debug, Clone, Default)]
pub struct NormalizeOptions {
    pub version_code: Option<u32>,
    pub version_name: Option<String>,
    pub bundle_name: Option<String>,
    pub min_compatible_version_code: Option<u32>,
    pub min_api_version: Option<u32>,
    pub target_api_version: Option<u32>,
    pub api_release_type: Option<String>,
    pub bundle_type: Option<String>,
    pub installation_free: Option<bool>,
    pub delivery_with_install: Option<bool>,
    pub device_types: Vec<String>,
    pub build_version: Option<String>,
}

/// One package a normalize run rewrote.
#[derive(Debug, Clone)]
pub struct NormalizedPackage {
    /// The output file name (the input's own file name).
    pub name: String,
    /// `module.name` of the rewritten manifest.
    pub module_name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// Archive entries in the rewritten package.
    pub entries: usize,
}

/// What one normalize run answered with.
#[derive(Debug, Clone)]
pub struct NormalizeReport {
    pub mode: NormalizeMode,
    pub out: PathBuf,
    pub packages: Vec<NormalizedPackage>,
    /// `version_record.json` / `general_record.json`; `None` for `packageNormalize`, which
    /// keeps no record.
    pub record: Option<PathBuf>,
}

/// One upstream `PackingToolErrMsg` line: the code, its description and this run's cause.
fn normalize_error(code: &str, description: &str, detail: impl std::fmt::Display) -> String {
    format!("{code} {description}\nError Message: {detail}")
}

/// Normalize every input package into `out`, the way `app_packing_tool --mode <mode>` does.
pub fn normalize(
    mode: NormalizeMode,
    inputs: &[PathBuf],
    out: &Path,
    options: &NormalizeOptions,
) -> Result<NormalizeReport, String> {
    let (args_code, args_desc) = mode.args_error();
    if inputs.is_empty() {
        return Err(normalize_error(
            args_code,
            args_desc,
            "the input list is empty",
        ));
    }
    match mode {
        NormalizeMode::Version => {
            if options.version_code.is_none()
                || options.version_name.as_deref().unwrap_or("").is_empty()
            {
                return Err(normalize_error(
                    args_code,
                    args_desc,
                    "--version-code and --version-name are required",
                ));
            }
        }
        NormalizeMode::Package => {
            if options.bundle_name.as_deref().unwrap_or("").is_empty() {
                return Err(normalize_error(
                    args_code,
                    args_desc,
                    "--bundle-name is required",
                ));
            }
            if !matches!(options.version_code, Some(code) if code > 0) {
                return Err(normalize_error(
                    args_code,
                    args_desc,
                    "--version-code must be a positive integer",
                ));
            }
        }
        NormalizeMode::General => {}
    }
    if out.exists() && !out.is_dir() {
        return Err(normalize_error(
            args_code,
            args_desc,
            format!("{}: --out-path must be a directory", out.display()),
        ));
    }
    std::fs::create_dir_all(out).map_err(|e| format!("create {}: {e}", out.display()))?;

    let mut packages = Vec::with_capacity(inputs.len());
    let mut record = Vec::new();
    for input in inputs {
        let (package, origin) = normalize_one(mode, input, out, options)?;
        if let Some(origin) = origin {
            record.push(origin);
        }
        packages.push(package);
    }
    let record = match mode {
        NormalizeMode::Version => Some(write_record(&record, out, "version_record.json")?),
        NormalizeMode::General => Some(write_record(&record, out, "general_record.json")?),
        NormalizeMode::Package => None,
    };
    Ok(NormalizeReport {
        mode,
        out: out.to_path_buf(),
        packages,
        record,
    })
}

fn write_record(record: &[Value], out: &Path, name: &str) -> Result<PathBuf, String> {
    let path = out.join(name);
    // fastjson writes the array compact (`JSON.toJSONString`/`toString`), which is also
    // serde_json's `to_vec` shape.
    let body =
        serde_json::to_vec(&Value::Array(record.to_vec())).map_err(|e| format!("{name}: {e}"))?;
    std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Normalize one package; the second element is its record entry, when the mode keeps one.
fn normalize_one(
    mode: NormalizeMode,
    input: &Path,
    out: &Path,
    options: &NormalizeOptions,
) -> Result<(NormalizedPackage, Option<Value>), String> {
    let (args_code, args_desc) = mode.args_error();
    let file_name = input
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let lower = file_name.to_ascii_lowercase();
    let wanted = match mode {
        NormalizeMode::Package => "a .hsp file",
        _ => "a .hap or .hsp file",
    };
    let allowed = match mode {
        NormalizeMode::Package => lower.ends_with(".hsp"),
        _ => lower.ends_with(".hap") || lower.ends_with(".hsp"),
    };
    if !input.is_file() || !allowed {
        return Err(normalize_error(
            args_code,
            args_desc,
            format!("{}: --input-list must name {wanted}", input.display()),
        ));
    }

    let mut entries = read_package_entries(input)?;
    let Some(module_index) = entry_position(&entries, "module.json") else {
        return Err(normalize_error(
            args_code,
            args_desc,
            format!(
                "{}: invalid hap structure (no root module.json; the FA config.json arm is \
                 outside hvolt's Stage build)",
                input.display()
            ),
        ));
    };
    let mut manifest: Value = serde_json::from_slice(&entries[module_index].body).map_err(|e| {
        normalize_error(
            "10012047",
            "Parse and modify module.json failed.",
            format!("{}: {e}", input.display()),
        )
    })?;
    let (module_name, record) = match mode {
        NormalizeMode::Version => version_normalize(&mut manifest, &mut entries, options)?,
        NormalizeMode::Package => package_normalize(&mut manifest, &mut entries, options)?,
        NormalizeMode::General => general_normalize(&mut manifest, &mut entries, options)?,
    };
    entries[module_index].body =
        serde_json::to_vec(&manifest).map_err(|e| format!("{}: {e}", input.display()))?;
    entries[module_index].stored = true;

    let path = out.join(&file_name);
    write_package(&entries, &path)?;
    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    Ok((
        NormalizedPackage {
            name: file_name,
            module_name,
            path,
            bytes,
            entries: entries.len(),
        },
        record,
    ))
}

fn version_normalize(
    manifest: &mut Value,
    entries: &mut [PackageEntry],
    options: &NormalizeOptions,
) -> Result<(String, Option<Value>), String> {
    let module_name = module_name(manifest).ok_or_else(|| {
        normalize_error(
            "10012047",
            "Parse and modify module.json failed.",
            "The module object of module.json file does not contain 'name'.",
        )
    })?;
    let app = manifest
        .get_mut("app")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            normalize_error(
                "10012047",
                "Parse and modify module.json failed.",
                "The module.json file does not contain 'app'.",
            )
        })?;
    let origin_code = app
        .get("versionCode")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            normalize_error(
                "10012047",
                "Parse and modify module.json failed.",
                "The app object of module.json file does not contain 'versionCode'.",
            )
        })?;
    let origin_name = app
        .get("versionName")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            normalize_error(
                "10012047",
                "Parse and modify module.json failed.",
                "The app object of module.json file does not contain 'versionName'.",
            )
        })?
        .to_string();
    let target_code = options.version_code.expect("required flag validated");
    if origin_code > u64::from(target_code) {
        return Err(normalize_error(
            "10012040",
            "Verify module version failed.",
            format!("Input version code less than module {module_name} version code."),
        ));
    }
    let version_name = options
        .version_name
        .as_deref()
        .unwrap_or_default()
        .to_string();
    app.insert("versionCode".into(), json!(target_code));
    app.insert("versionName".into(), json!(version_name));
    update_pack_info(entries, |info| {
        if let Some(version) = info
            .pointer_mut("/summary/app/version")
            .and_then(Value::as_object_mut)
        {
            version.insert("code".into(), json!(target_code));
            version.insert("name".into(), json!(version_name));
        }
    })?;
    Ok((
        module_name.clone(),
        Some(json!({
            "originVersionCode": origin_code,
            "originVersionName": origin_name,
            "moduleName": module_name,
        })),
    ))
}

fn package_normalize(
    manifest: &mut Value,
    entries: &mut [PackageEntry],
    options: &NormalizeOptions,
) -> Result<(String, Option<Value>), String> {
    let module_name = module_name(manifest).unwrap_or_default();
    let bundle = options
        .bundle_name
        .as_deref()
        .unwrap_or_default()
        .to_string();
    let code = options.version_code.unwrap_or_default();
    let app = manifest
        .get_mut("app")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            normalize_error(
                "10017002",
                "Update module.json failed.",
                "The module.json file does not contain 'app'.",
            )
        })?;
    app.insert("bundleName".into(), json!(bundle));
    app.insert("versionCode".into(), json!(code));

    let mut info = read_pack_info(entries).ok_or_else(|| {
        normalize_error(
            "10017003",
            "Update pack.info failed.",
            "the package carries no readable pack.info",
        )
    })?;
    let summary_app = info
        .pointer_mut("/summary/app")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            normalize_error(
                "10017003",
                "Update pack.info failed.",
                "The pack.info file does not contain 'summary.app'.",
            )
        })?;
    summary_app.insert("bundleName".into(), json!(bundle));
    let version = summary_app
        .get_mut("version")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            normalize_error(
                "10017003",
                "Update pack.info failed.",
                "The pack.info file does not contain 'summary.app.version'.",
            )
        })?;
    version.insert("code".into(), json!(code));
    set_pack_info(entries, &info)?;
    Ok((module_name, None))
}

fn general_normalize(
    manifest: &mut Value,
    entries: &mut [PackageEntry],
    options: &NormalizeOptions,
) -> Result<(String, Option<Value>), String> {
    let module_name = module_name(manifest).ok_or_else(|| {
        normalize_error(
            "10012047",
            "Parse and modify module.json failed.",
            "The module object of module.json file does not contain 'name'.",
        )
    })?;
    let installation_free = manifest
        .get("module")
        .and_then(Value::as_object)
        .and_then(|module| module.get("installationFree"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut record = serde_json::Map::new();
    record.insert("moduleName".into(), json!(module_name));
    {
        let app = manifest
            .get_mut("app")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                normalize_error(
                    "10012047",
                    "Parse and modify module.json failed.",
                    "The module.json file does not contain 'app'.",
                )
            })?;
        if !app.contains_key("bundleName") {
            return Err(normalize_error(
                "10012047",
                "Parse and modify module.json failed.",
                "The app object of module.json file does not contain 'bundleName'.",
            ));
        }
        if let Some(bundle) = &options.bundle_name {
            record_origin(
                &mut record,
                "bundleName",
                app.get("bundleName").and_then(Value::as_str),
            );
            app.insert("bundleName".into(), json!(bundle));
        }
        if let Some(code) = options.version_code {
            record.insert(
                "versionCode".into(),
                json!(app.get("versionCode").and_then(Value::as_u64).unwrap_or(0)),
            );
            app.insert("versionCode".into(), json!(code));
        }
        if let Some(build) = &options.build_version {
            record_origin(
                &mut record,
                "buildVersion",
                app.get("buildVersion").and_then(Value::as_str),
            );
            app.insert("buildVersion".into(), json!(build));
        }
        if let Some(name) = &options.version_name {
            record_origin(
                &mut record,
                "versionName",
                app.get("versionName").and_then(Value::as_str),
            );
            app.insert("versionName".into(), json!(name));
        }
        if let Some(code) = options.min_compatible_version_code {
            let origin = app
                .get("minCompatibleVersionCode")
                .and_then(Value::as_u64)
                .or_else(|| app.get("versionCode").and_then(Value::as_u64))
                .unwrap_or(0);
            record.insert("minCompatibleVersionCode".into(), json!(origin));
            app.insert("minCompatibleVersionCode".into(), json!(code));
        }
        if let Some(code) = options.min_api_version {
            record.insert(
                "minAPIVersion".into(),
                json!(app
                    .get("minAPIVersion")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)),
            );
            app.insert("minAPIVersion".into(), json!(code));
        }
        if let Some(code) = options.target_api_version {
            record.insert(
                "targetAPIVersion".into(),
                json!(app
                    .get("targetAPIVersion")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)),
            );
            app.insert("targetAPIVersion".into(), json!(code));
        }
        if let Some(release) = &options.api_release_type {
            record_origin(
                &mut record,
                "apiReleaseType",
                app.get("apiReleaseType").and_then(Value::as_str),
            );
            app.insert("apiReleaseType".into(), json!(release));
        }
        if let Some(bundle_type) = &options.bundle_type {
            match app.get("bundleType").and_then(Value::as_str) {
                Some(origin) => {
                    record_origin(&mut record, "bundleType", Some(origin));
                }
                None => {
                    if installation_free {
                        return Err(normalize_error(
                            "10013005",
                            "Failed to parse module.json and bundleType.",
                            "app.json5 file configuration does not match the 'installationFree' \
                             setting of true. Add the bundleType field to the app.json5 file or \
                             set it atomicService.",
                        ));
                    }
                    record.insert("bundleType".into(), json!("app"));
                }
            }
            app.insert("bundleType".into(), json!(bundle_type));
        }
    }
    {
        let module = manifest
            .get_mut("module")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| {
                normalize_error(
                    "10012047",
                    "Parse and modify module.json failed.",
                    "The module.json file does not contain 'module'.",
                )
            })?;
        if !options.device_types.is_empty() {
            // `getJsonString` returns "" for an absent key, and the record skips an empty one.
            if let Some(origin) = module.get("deviceTypes") {
                let present = origin
                    .as_array()
                    .map(|items| !items.is_empty())
                    .unwrap_or(true);
                if present {
                    record.insert("deviceTypes".into(), origin.clone());
                }
            }
            module.insert("deviceTypes".into(), json!(options.device_types));
        }
        if let Some(free) = options.installation_free {
            record.insert(
                "installationFree".into(),
                json!(module
                    .get("installationFree")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)),
            );
            module.insert("installationFree".into(), json!(free));
        }
        if let Some(delivery) = options.delivery_with_install {
            record.insert(
                "deliveryWithInstall".into(),
                json!(module
                    .get("deliveryWithInstall")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)),
            );
            module.insert("deliveryWithInstall".into(), json!(delivery));
        }
    }
    update_pack_info(entries, |info| general_pack_info(info, options))?;
    Ok((module_name, Some(Value::Object(record))))
}

/// `parseAndModifyGeneralPackInfo`: the pack.info fields a `generalNormalize` run mirrors.
fn general_pack_info(info: &mut Value, options: &NormalizeOptions) {
    let summary = info.get_mut("summary").and_then(Value::as_object_mut);
    let Some(summary) = summary else {
        return;
    };
    if let Some(modules) = summary.get_mut("modules").and_then(Value::as_array_mut) {
        for module in modules.iter_mut() {
            let Some(module) = module.as_object_mut() else {
                continue;
            };
            if !options.device_types.is_empty() {
                module.insert("deviceType".into(), json!(options.device_types));
            }
            if let Some(code) = options.min_api_version {
                api_version_object(module).insert("compatible".into(), json!(code));
            }
            if let Some(code) = options.target_api_version {
                api_version_object(module).insert("target".into(), json!(code));
            }
            if let Some(release) = &options.api_release_type {
                api_version_object(module).insert("releaseType".into(), json!(release));
            }
            if let Some(distro) = module.get_mut("distro").and_then(Value::as_object_mut) {
                if let Some(free) = options.installation_free {
                    distro.insert("installationFree".into(), json!(free));
                }
                if let Some(delivery) = options.delivery_with_install {
                    distro.insert("deliveryWithInstall".into(), json!(delivery));
                }
            }
        }
    }
    if let Some(app) = summary.get_mut("app").and_then(Value::as_object_mut) {
        if let Some(bundle) = &options.bundle_name {
            app.insert("bundleName".into(), json!(bundle));
        }
        if let Some(bundle_type) = &options.bundle_type {
            app.insert("bundleType".into(), json!(bundle_type));
        }
        if let Some(version) = app.get_mut("version").and_then(Value::as_object_mut) {
            if let Some(code) = options.version_code {
                version.insert("code".into(), json!(code));
            }
            if let Some(name) = &options.version_name {
                version.insert("name".into(), json!(name));
            }
            if let Some(build) = &options.build_version {
                version.insert("build".into(), json!(build));
            }
            if let Some(code) = options.min_compatible_version_code {
                version.insert("minCompatibleVersionCode".into(), json!(code));
            }
        }
    }
    if let Some(packages) = info.get_mut("packages").and_then(Value::as_array_mut) {
        for package in packages.iter_mut() {
            let Some(package) = package.as_object_mut() else {
                continue;
            };
            if !options.device_types.is_empty() {
                package.insert("deviceType".into(), json!(options.device_types));
            }
            if let Some(delivery) = options.delivery_with_install {
                package.insert("deliveryWithInstall".into(), json!(delivery));
            }
        }
    }
}

/// The `apiVersion` block of one `summary.modules` entry, created when absent
/// (`setApiVersion` does the same before it writes the field).
fn api_version_object(
    module: &mut serde_json::Map<String, Value>,
) -> &mut serde_json::Map<String, Value> {
    let block = module.entry("apiVersion").or_insert_with(|| json!({}));
    if !block.is_object() {
        *block = json!({});
    }
    block.as_object_mut().expect("apiVersion object")
}

/// `writeGeneralRecord` keeps a string original only when it is non-empty.
fn record_origin(record: &mut serde_json::Map<String, Value>, key: &str, origin: Option<&str>) {
    if let Some(origin) = origin {
        if !origin.is_empty() {
            record.insert(key.to_string(), json!(origin));
        }
    }
}

fn module_name(manifest: &Value) -> Option<String> {
    manifest
        .get("module")
        .and_then(Value::as_object)
        .and_then(|module| module.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// `--input-list` / `--hsp-list`: a comma-separated package list where an item may be a
/// directory, which contributes every file whose name ends with one of `suffixes`.
///
/// `CompressVerify` reads the same list (`getFormattedHapList`: `.hap`/`.hsp` files; the
/// package-normalize list is `.hsp` only), so a directory argument keeps the mode's own filter.
pub fn expand_package_list(spec: &str, suffixes: &[&str]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for item in spec.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let path = PathBuf::from(item);
        if path.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|entry| {
                    entry.is_file() && suffixes.iter().any(|suffix| has_suffix(entry, suffix))
                })
                .collect();
            entries.sort();
            if entries.is_empty() {
                return Err(format!(
                    "{}: no file ending with '{}' in the declared directory",
                    path.display(),
                    suffixes.join("' or '")
                ));
            }
            out.extend(entries);
        } else if path.is_file() && suffixes.iter().any(|suffix| has_suffix(&path, suffix)) {
            out.push(path);
        } else {
            return Err(format!(
                "{}: must be a file ending with '{}' or a directory holding them",
                path.display(),
                suffixes.join("' or '")
            ));
        }
    }
    if out.is_empty() {
        return Err("the package list is empty".to_string());
    }
    Ok(out)
}

/// One archive entry of a package being normalized.
#[derive(Debug, Clone)]
struct PackageEntry {
    name: String,
    stored: bool,
    dir: bool,
    permissions: Option<u32>,
    body: Vec<u8>,
}

fn read_package_entries(path: &Path) -> Result<Vec<PackageEntry>, String> {
    let mut archive = open_archive(path)?;
    let mut entries = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("{}: entry {index}: {e}", path.display()))?;
        let name = entry.name().to_string();
        let dir = entry.is_dir();
        let stored = entry.compression() == zip::CompressionMethod::Stored;
        let permissions = entry.unix_mode();
        let mut body = Vec::new();
        if !dir {
            entry
                .read_to_end(&mut body)
                .map_err(|e| format!("read {name}: {e}"))?;
        }
        entries.push(PackageEntry {
            name,
            stored,
            dir,
            permissions,
            body,
        });
    }
    Ok(entries)
}

fn entry_position(entries: &[PackageEntry], name: &str) -> Option<usize> {
    entries.iter().position(|entry| entry.name == name)
}

fn read_pack_info(entries: &[PackageEntry]) -> Option<Value> {
    let index = entry_position(entries, PACK_INFO)?;
    serde_json::from_slice(&entries[index].body).ok()
}

fn set_pack_info(entries: &mut [PackageEntry], value: &Value) -> Result<(), String> {
    let Some(index) = entry_position(entries, PACK_INFO) else {
        return Ok(());
    };
    entries[index].body = serde_json::to_vec(value).map_err(|e| format!("pack.info: {e}"))?;
    entries[index].stored = true;
    Ok(())
}

fn update_pack_info(
    entries: &mut [PackageEntry],
    mutate: impl FnOnce(&mut Value),
) -> Result<(), String> {
    let Some(mut info) = read_pack_info(entries) else {
        // Upstream warns and skips its pack.info pass when the file is missing or unreadable.
        return Ok(());
    };
    mutate(&mut info);
    set_pack_info(entries, &info)
}

fn write_package(entries: &[PackageEntry], out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let written = (|| -> Result<(), String> {
        let file =
            std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
        let mut writer = zip::ZipWriter::new(file);
        for entry in entries {
            let mut options = file_options(entry.stored, 1);
            if let Some(permissions) = entry.permissions {
                options = options.unix_permissions(permissions);
            }
            if entry.dir {
                writer
                    .add_directory(entry.name.clone(), options)
                    .map_err(|e| format!("zip directory {}: {e}", entry.name))?;
            } else {
                writer
                    .start_file(entry.name.clone(), options)
                    .map_err(|e| format!("zip entry {}: {e}", entry.name))?;
                writer
                    .write_all(&entry.body)
                    .map_err(|e| format!("write {}: {e}", entry.name))?;
            }
        }
        writer
            .finish()
            .map(|_| ())
            .map_err(|e| format!("finish: {e}"))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(out);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-app-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    fn module_json(bundle: &str, version: u64, module: &str, debug: bool) -> String {
        json!({
            "app": {
                "bundleName": bundle,
                "bundleType": "app",
                "versionCode": version,
                "debug": debug,
            },
            "module": { "name": module, "type": "entry" },
        })
        .to_string()
    }

    fn pack_info(module: &str, product: &str) -> String {
        json!({
            "summary": {
                "app": {"bundleName": "com.example.demo", "bundleType": "app",
                        "version": {"code": 1000000, "name": "1.0.0"}},
                "modules": [{"distro": {"moduleName": module, "moduleType": "entry",
                                         "deliveryWithInstall": true, "installationFree": false}}],
            },
            "packages": [{"name": format!("{module}-{product}"), "moduleType": "entry"}],
        })
        .to_string()
    }

    /// A synthetic package: `module.json`, a valid `pack.info`, a resource entry and (when asked)
    /// a deflated entry.
    fn package_archive(root: &Path, name: &str, manifest: &str, deflate: bool) -> PathBuf {
        package_archive_padded(root, name, manifest, deflate, 0)
    }

    /// The same package plus a stored payload of `pad` bytes, for the size-limit checks.
    fn package_archive_padded(
        root: &Path,
        name: &str,
        manifest: &str,
        deflate: bool,
        pad: usize,
    ) -> PathBuf {
        let path = root.join(name);
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("module.json", stored).unwrap();
        writer.write_all(manifest.as_bytes()).unwrap();
        let module: Value = serde_json::from_str(manifest).unwrap();
        let module_name = module["module"]["name"].as_str().unwrap_or("entry");
        writer.start_file("pack.info", stored).unwrap();
        writer
            .write_all(pack_info(module_name, "default").as_bytes())
            .unwrap();
        writer.start_file("resources.index", stored).unwrap();
        writer.write_all(b"index").unwrap();
        if pad > 0 {
            writer
                .start_file("resources/rawfile/pad.bin", stored)
                .unwrap();
            writer.write_all(&vec![b'x'; pad]).unwrap();
        }
        if deflate {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(6));
            writer.start_file("ets/modules.abc", options).unwrap();
            writer.write_all(b"compressed-bytecode-payload").unwrap();
        }
        writer.finish().unwrap();
        path
    }

    fn inputs(root: &Path, packages: Vec<PathBuf>) -> AppInputs {
        let info = root.join("pack.info");
        std::fs::write(&info, pack_info("entry", "default")).unwrap();
        AppInputs {
            packages: packages.into_iter().map(AppInput::new).collect(),
            pack_info: info,
            pack_res: None,
            pac_json: None,
            encrypt_json: None,
            signature: None,
            certificate: None,
            naming: EntryNaming::Stripped,
        }
    }

    fn app_options(force: bool) -> AppOptions {
        AppOptions {
            force,
            ..AppOptions::default()
        }
    }

    #[test]
    fn entry_names_drop_the_build_and_sign_marks() {
        assert_eq!(
            entry_name(Path::new("build/entry-unsigned.hap")),
            "entry.hap"
        );
        assert_eq!(
            entry_name(Path::new("output/shared-signed.hsp")),
            "shared.hsp"
        );
        assert_eq!(entry_name(Path::new("build/plain.hsp")), "plain.hsp");
    }

    #[test]
    fn merging_pack_info_keeps_one_digest_per_module_and_all_packages() {
        let one = merge_pack_info(&[PathBuf::from("/dev/null")]);
        assert!(one.is_err(), "an unreadable pack.info must fail");

        let root = scratch("merge");
        let a = root.join("a.pack.info");
        let b = root.join("b.pack.info");
        std::fs::write(&a, pack_info("entry", "default")).unwrap();
        std::fs::write(&b, pack_info("entry2", "default")).unwrap();
        let merged = merge_pack_info(&[a, b]).expect("merge");
        assert_eq!(merged["summary"]["app"]["bundleName"], "com.example.demo");
        assert_eq!(
            merged["summary"]["modules"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(merged["packages"].as_array().map(Vec::len), Some(2));
        assert_eq!(merged["packages"][1]["name"], "entry2-default");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn inconsistent_bundles_are_refused_across_packages() {
        let root = scratch("validate");
        let a = package_archive(
            &root,
            "a-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
            false,
        );
        let b = package_archive(
            &root,
            "b-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
            false,
        );
        let packages = vec![
            AppPackage {
                path: a,
                entry: "entry.hap".to_string(),
                debug: true,
            },
            AppPackage {
                path: b,
                entry: "entry2.hap".to_string(),
                debug: true,
            },
        ];
        let error = validate(&packages).unwrap_err();
        assert!(error.contains("module name 'entry'"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The container keeps the packages under their module names, replaces their embedded
    /// pack.info, and stores the metadata entries at the root.
    #[test]
    fn the_app_carries_the_packages_pack_info_and_pack_res() {
        let root = scratch("container");
        let first = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
            false,
        );
        let second = package_archive(
            &root,
            "entry2-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry2", true),
            false,
        );
        let info = root.join("pack.info");
        std::fs::write(&info, pack_info("entry", "default")).unwrap();
        let res = root.join("pack.res");
        std::fs::write(&res, b"res-bytes").unwrap();
        let out = root.join("demo-default-unsigned.app");
        let packages = vec![
            AppPackage {
                path: first,
                entry: "entry.hap".to_string(),
                debug: true,
            },
            AppPackage {
                path: second,
                entry: "entry2.hap".to_string(),
                debug: true,
            },
        ];
        pack(&packages, &info, Some(&res), &out).expect("pack");

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["entry.hap", "entry2.hap", "pack.info", "pack.res"]
        );

        // The inner package still carries a pack.info, now the app-level one.
        let mut inner = Vec::new();
        archive
            .by_name("entry.hap")
            .unwrap()
            .read_to_end(&mut inner)
            .unwrap();
        let mut inner_zip = zip::ZipArchive::new(std::io::Cursor::new(inner)).expect("inner zip");
        let mut embedded = String::new();
        inner_zip
            .by_name("pack.info")
            .unwrap()
            .read_to_string(&mut embedded)
            .unwrap();
        assert!(embedded.contains("\"entry-default\""), "{embedded}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Upstream order: certificate, signature, packages, pack.res, pack.info, encrypt.json,
    /// pac.json. A release package is deflated at the requested level; a debug one is stored.
    #[test]
    fn app_mode_orders_its_entries_and_compresses_release_packages() {
        let root = scratch("app-mode");
        let release = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", false),
            false,
        );
        let release2 = package_archive(
            &root,
            "entry2-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry2", false),
            false,
        );
        let mut app = inputs(&root, vec![release, release2]);
        let pack_res = root.join("pack.res");
        std::fs::write(&pack_res, b"res").unwrap();
        let pac = root.join("pac.json");
        std::fs::write(&pac, b"{}").unwrap();
        let encrypt = root.join("encrypt.json");
        std::fs::write(&encrypt, b"{}").unwrap();
        app.pack_res = Some(pack_res);
        app.pac_json = Some(pac);
        app.encrypt_json = Some(encrypt);
        let out = root.join("demo.app");
        let report = app_pack(&app, &out, &app_options(false)).expect("app");

        assert_eq!(
            report.names(),
            vec![
                "entry.hap",
                "entry2.hap",
                "pack.res",
                "pack.info",
                "encrypt.json",
                "pac.json"
            ]
        );
        assert_eq!(report.entry("entry.hap").unwrap().method, "deflated");
        assert_eq!(report.entry("pack.info").unwrap().method, "stored");
        assert_eq!(report.sha256.len(), 64);
        assert_eq!(report.size, std::fs::metadata(&out).unwrap().len());
        let _ = std::fs::remove_dir_all(root);
    }

    /// A deflated entry inside a package stays deflated when the pack.info is replaced.
    #[test]
    fn rewriting_a_package_preserves_entry_methods() {
        let root = scratch("methods");
        let package = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
            true,
        );
        let info = root.join("pack.info");
        std::fs::write(&info, pack_info("entry", "default")).unwrap();
        let out = root.join("rewritten.hap");
        rewrite_package(&package, &info, 1, &out).expect("rewrite");
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut methods = BTreeMap::new();
        for index in 0..archive.len() {
            let entry = archive.by_index(index).unwrap();
            methods.insert(
                entry.name().to_string(),
                method_name(entry.compression()).to_string(),
            );
        }
        assert_eq!(methods["module.json"], "stored");
        assert_eq!(methods["ets/modules.abc"], "deflated");
        assert_eq!(methods["pack.info"], "stored");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_pack_info_and_a_wrong_out_suffix_are_refused() {
        let root = scratch("required");
        let hap = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
            false,
        );
        let mut app = inputs(&root, vec![hap.clone()]);
        app.pack_info = root.join("missing.info");
        let error = app_pack(&app, &root.join("demo.app"), &app_options(false)).unwrap_err();
        assert!(error.contains("pack-info-path"), "{error}");
        let error = app_pack(
            &inputs(&root, vec![hap]),
            &root.join("demo.zip"),
            &app_options(false),
        )
        .unwrap_err();
        assert!(error.contains("must end with .app"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `--force false` refuses an existing output; `--force true` replaces it.
    #[test]
    fn force_governs_an_existing_out_path() {
        let root = scratch("force");
        let hap = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
            false,
        );
        let out = root.join("demo.app");
        std::fs::write(&out, b"stale").unwrap();
        let error =
            app_pack(&inputs(&root, vec![hap.clone()]), &out, &app_options(false)).unwrap_err();
        assert!(error.contains("--force true"), "{error}");
        app_pack(&inputs(&root, vec![hap]), &out, &app_options(true)).expect("forced app");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The HAPs must agree on the three version numbers, and a HAP may not be lower than an HSP.
    #[test]
    fn hap_and_hsp_version_numbers_are_checked_across_packages() {
        let root = scratch("versions");
        let hap_json = json!({
            "app": {"bundleName": "com.example.demo", "bundleType": "app", "versionCode": 1,
                    "debug": false, "targetAPIVersion": 20, "minAPIVersion": 17,
                    "minCompatibleVersionCode": 1},
            "module": {"name": "entry", "type": "entry"},
        })
        .to_string();
        let hsp_json = json!({
            "app": {"bundleName": "com.example.demo", "bundleType": "app", "versionCode": 1,
                    "debug": false, "targetAPIVersion": 30, "minAPIVersion": 17,
                    "minCompatibleVersionCode": 1},
            "module": {"name": "shared", "type": "shared"},
        })
        .to_string();
        let hap = package_archive(&root, "entry-unsigned.hap", &hap_json, false);
        let hsp = package_archive(&root, "shared-unsigned.hsp", &hsp_json, false);
        let mut app = inputs(&root, vec![hap.clone(), hsp]);
        let check_dir = root.join("check");
        std::fs::create_dir_all(&check_dir).unwrap();
        let info = check_dir.join("pack.info");
        std::fs::write(&info, pack_info("entry", "default")).unwrap();
        app.pack_info = info.clone();
        let error = app_pack(&app, &root.join("demo.app"), &app_options(false)).unwrap_err();
        assert!(error.contains("targetAPIVersion"), "{error}");

        let hsp_json = hsp_json.replace("\"targetAPIVersion\":30", "\"targetAPIVersion\":20");
        let hsp = package_archive(&root, "shared-unsigned.hsp", &hsp_json, false);
        let mut app = inputs(&root, vec![hap, hsp]);
        app.pack_info = info;
        app_pack(&app, &root.join("demo-ok.app"), &app_options(false)).expect("valid app");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The two HAPs must agree with each other, not just with the HSP.
    #[test]
    fn two_haps_disagreeing_on_the_api_level_are_refused() {
        let root = scratch("hap-versions");
        let one = json!({
            "app": {"bundleName": "com.example.demo", "bundleType": "app", "versionCode": 1,
                    "debug": false, "targetAPIVersion": 20, "minAPIVersion": 17},
            "module": {"name": "entry", "type": "entry"},
        })
        .to_string();
        let two = one
            .replace("\"targetAPIVersion\":20", "\"targetAPIVersion\":19")
            .replace("\"name\":\"entry\"", "\"name\":\"entry2\"");
        let one_package = package_archive(&root, "entry-unsigned.hap", &one, false);
        let two_package = package_archive(&root, "entry2-unsigned.hap", &two, false);
        let app = inputs(&root, vec![one_package, two_package]);
        let error = app_pack(&app, &root.join("demo.app"), &app_options(false)).unwrap_err();
        assert!(error.contains("targetAPIVersion"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_release_app_refuses_a_debug_hsp() {
        let root = scratch("hsp-debug");
        let hap = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1, "entry", false),
            false,
        );
        let hsp_json = json!({
            "app": {"bundleName": "com.example.demo", "bundleType": "app", "versionCode": 1,
                    "debug": true},
            "module": {"name": "shared", "type": "shared"},
        })
        .to_string();
        let hsp = package_archive(&root, "shared-unsigned.hsp", &hsp_json, false);
        let app = inputs(&root, vec![hap, hsp]);
        let error = app_pack(&app, &root.join("demo.app"), &app_options(false)).unwrap_err();
        assert!(error.contains("debug"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A `shared` bundleType is a shared app: exactly one HSP, nothing else.
    #[test]
    fn a_shared_bundle_holds_exactly_one_hsp() {
        let root = scratch("shared-app");
        let hsp_json = json!({
            "app": {"bundleName": "com.example.demo", "bundleType": "shared", "versionCode": 1,
                    "debug": true},
            "module": {"name": "shared", "type": "shared"},
        })
        .to_string();
        let hsp = package_archive(&root, "shared-unsigned.hsp", &hsp_json, false);
        let hap = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1, "entry", true)
                .replace("\"bundleType\":\"app\"", "\"bundleType\":\"shared\""),
            false,
        );
        let app = inputs(&root, vec![hsp.clone(), hap]);
        let error = app_pack(&app, &root.join("demo.app"), &app_options(false)).unwrap_err();
        assert!(error.contains("shared"), "{error}");
        let app = inputs(&root, vec![hsp]);
        let report = app_pack(&app, &root.join("shared.app"), &app_options(false)).expect("app");
        assert_eq!(report.names(), vec!["shared.hsp", "pack.info"]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// An `atomicService` bundle is bounded by its compressed package sizes.
    #[test]
    fn atomic_service_size_limits_are_enforced() {
        let root = scratch("atomic");
        let manifest = json!({
            "app": {"bundleName": "com.example.demo", "bundleType": "atomicService",
                    "versionCode": 1, "debug": true},
            "module": {"name": "entry", "type": "entry"},
        })
        .to_string();
        let hap = package_archive_padded(&root, "entry-unsigned.hap", &manifest, false, 4096);
        let mut app = inputs(&root, vec![hap]);
        let atomic_dir = root.join("atomic");
        std::fs::create_dir_all(&atomic_dir).unwrap();
        app.pack_info = atomic_dir.join("pack.info");
        std::fs::write(&app.pack_info, pack_info("entry", "default")).unwrap();
        let options = AppOptions {
            limits: AtomicServiceLimits {
                entry_kb: 1,
                non_entry_kb: 1,
                total_kb: ATOMIC_SIZE_LIMIT_MAX,
            },
            ..AppOptions::default()
        };
        let error = app_pack(&app, &root.join("demo.app"), &options).unwrap_err();
        assert!(error.contains("limit"), "{error}");
        let report =
            app_pack(&app, &root.join("demo-ok.app"), &app_options(false)).expect("default limits");
        assert!(report.entry("entry.hap").is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn atomic_service_limits_parse_and_check_their_range() {
        let limits = AtomicServiceLimits::parse(Some("1"), Some("2"), Some("3")).expect("limits");
        assert_eq!(
            (limits.entry_kb, limits.non_entry_kb, limits.total_kb),
            (1, 2, 3)
        );
        let defaults = AtomicServiceLimits::parse(None, None, None).expect("defaults");
        assert_eq!(defaults.entry_kb, 2048);
        assert!(AtomicServiceLimits::parse(Some("abc"), None, None).is_err());
        assert!(AtomicServiceLimits::parse(Some("5000000"), None, None).is_err());
    }

    #[test]
    fn force_and_compress_level_parse_like_the_tool() {
        assert!(parse_force("true").unwrap());
        assert!(!parse_force("false").unwrap());
        let error = parse_force("yes").unwrap_err();
        assert!(error.contains("'true' or 'false'"), "{error}");
        assert_eq!(parse_compress_level("1").unwrap(), 1);
        assert_eq!(parse_compress_level("9").unwrap(), 9);
        assert!(parse_compress_level("0").is_err());
        assert!(parse_compress_level("10").is_err());
        assert!(parse_compress_level("x").is_err());
    }

    /// `CompatibleProcess`: comma lists, and a directory contributes its matching entries.
    #[test]
    fn input_lists_expand_from_comma_lists_and_directories() {
        let root = scratch("expand");
        let hap = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1, "entry", true),
            false,
        );
        let other = package_archive(
            &root,
            "entry2-unsigned.hap",
            &module_json("com.example.demo", 1, "entry2", true),
            false,
        );
        std::fs::write(root.join("notes.txt"), b"skip").unwrap();
        let listed =
            expand_inputs(&format!("{},{}", hap.display(), other.display()), ".hap").expect("list");
        assert_eq!(listed.len(), 2);
        let from_dir = expand_inputs(root.to_str().unwrap(), ".hap").expect("dir");
        assert_eq!(from_dir.len(), 2);
        assert!(expand_inputs(&hap.display().to_string(), ".hsp").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    /// multiApp: nested apps are unwrapped, the lists join them, one merged pack.info is written
    /// into every package, and duplicate package names are refused.
    #[test]
    fn multi_app_unwraps_nested_apps_and_merges_pack_info() {
        let root = scratch("multi");
        let first = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1, "entry", true),
            false,
        );
        let second = package_archive(
            &root,
            "entry2-unsigned.hap",
            &module_json("com.example.demo", 1, "entry2", true),
            false,
        );
        // A nested app built through the plain app path.
        let nested_dir = root.join("nested");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let mut nested_inputs = inputs(&root, vec![first.clone()]);
        nested_inputs.pack_info = nested_dir.join("pack.info");
        std::fs::write(&nested_inputs.pack_info, pack_info("entry", "default")).unwrap();
        let nested = root.join("nested.app");
        app_pack(&nested_inputs, &nested, &app_options(false)).expect("nested app");

        let out = root.join("merged.app");
        let report = multi_app_pack(
            &MultiAppInputs {
                haps: vec![second],
                hsps: Vec::new(),
                apps: vec![nested],
                pac_json: None,
                encrypt_json: None,
            },
            &out,
            &app_options(false),
        )
        .expect("multi app");
        assert_eq!(
            report.names(),
            vec!["entry.hap", "entry2-unsigned.hap", "pack.info"]
        );
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut text = String::new();
        archive
            .by_name("pack.info")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let merged: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            merged["summary"]["modules"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(merged["packages"].as_array().map(Vec::len), Some(2));

        // The same package name twice is refused.
        let duplicate = root.join("entry.hap");
        std::fs::copy(&first, &duplicate).unwrap();
        let error = multi_app_pack(
            &MultiAppInputs {
                haps: vec![duplicate],
                hsps: Vec::new(),
                apps: vec![out],
                pac_json: None,
                encrypt_json: None,
            },
            &root.join("dup.app"),
            &app_options(false),
        )
        .unwrap_err();
        assert!(error.contains("appears more than once"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // -----------------------------------------------------------------------------------------
    // unpack
    // -----------------------------------------------------------------------------------------

    const HAP_MODULE_JSON: &str = "{\"module\":{\"name\":\"entry\"}}";
    const HAP_ENTRIES: [(&str, &str); 5] = [
        ("module.json", HAP_MODULE_JSON),
        ("resources.index", "index"),
        ("ets/modules.abc", "bytecode"),
        ("libs/arm64-v8a/libentry.so", "arm64-bytes"),
        ("libs/x86_64/libentry.so", "x86-bytes"),
    ];

    /// A real container to unpack: four entries plus a nested `libs/<abi>/` tree.
    fn unpackable_hap(root: &Path) -> PathBuf {
        zip_file(root, "entry-unsigned.hap", &HAP_ENTRIES)
    }

    fn zip_file(root: &Path, name: &str, entries: &[(&str, &str)]) -> PathBuf {
        let path = root.join(name);
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (entry, body) in entries {
            writer.start_file(*entry, stored).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        path
    }

    #[test]
    fn unpack_a_hap_extracts_every_entry() {
        let root = scratch("unpack-hap");
        let hap = unpackable_hap(&root);
        let out = root.join("unpacked");
        let report =
            unpack(UnpackMode::Hap, &hap, &out, &UnpackOptions::default()).expect("unpack");
        assert_eq!(report.entries, HAP_ENTRIES.len());
        assert_eq!(
            report.bytes,
            HAP_ENTRIES
                .iter()
                .map(|(_, body)| body.len() as u64)
                .sum::<u64>()
        );
        assert!(out.join("ets/modules.abc").is_file());
        assert_eq!(
            std::fs::read(out.join("libs/arm64-v8a/libentry.so")).unwrap(),
            b"arm64-bytes"
        );
        // An existing output needs --force.
        let error = unpack(UnpackMode::Hap, &hap, &out, &UnpackOptions::default()).unwrap_err();
        assert!(error.contains("--force true"), "{error}");
        let forced = UnpackOptions {
            force: true,
            ..UnpackOptions::default()
        };
        unpack(UnpackMode::Hap, &hap, &out, &forced).expect("forced unpack");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unpack_libs_splits_a_package_by_abi() {
        let root = scratch("unpack-libs");
        let hap = unpackable_hap(&root);
        let out = root.join("split");
        let options = UnpackOptions {
            libs: true,
            ..UnpackOptions::default()
        };
        let report = unpack(UnpackMode::Hap, &hap, &out, &options).expect("split");
        assert_eq!(report.abis, vec!["arm64-v8a", "x86_64"]);
        for abi in ["arm64-v8a", "x86_64"] {
            let archive_path = out.join(abi).join("entry-unsigned.hap");
            let mut archive =
                zip::ZipArchive::new(std::fs::File::open(&archive_path).unwrap()).unwrap();
            let mut names: Vec<String> = (0..archive.len())
                .map(|index| archive.by_index(index).unwrap().name().to_string())
                .collect();
            names.sort();
            assert_eq!(
                names,
                vec![
                    "ets/modules.abc".to_string(),
                    format!("libs/{abi}/libentry.so"),
                    "module.json".to_string(),
                    "resources.index".to_string(),
                ]
            );
        }
        // Only the named ABI is emitted, and a missing one is an error.
        let out = root.join("one-abi");
        let options = UnpackOptions {
            libs: true,
            cpu_abis: vec!["arm64-v8a".to_string()],
            ..UnpackOptions::default()
        };
        let report = unpack(UnpackMode::Hap, &hap, &out, &options).expect("one abi");
        assert_eq!(report.abis, vec!["arm64-v8a"]);
        assert!(out.join("arm64-v8a/entry-unsigned.hap").is_file());
        assert!(!out.join("x86_64").exists());
        let options = UnpackOptions {
            libs: true,
            cpu_abis: vec!["armeabi-v7a".to_string()],
            ..UnpackOptions::default()
        };
        let error = unpack(UnpackMode::Hap, &hap, &root.join("missing-abi"), &options).unwrap_err();
        assert!(error.contains("does not exist"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unpack_libs_refuses_a_package_without_libs() {
        let root = scratch("unpack-nolibs");
        let path = zip_file(&root, "plain.hsp", &[("module.json", "{}")]);
        let options = UnpackOptions {
            libs: true,
            ..UnpackOptions::default()
        };
        let error = unpack(UnpackMode::Hsp, &path, &root.join("out"), &options).unwrap_err();
        assert!(error.contains("no CPU ABI"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unpack_rpcid_extracts_only_the_rpcid_file() {
        let root = scratch("unpack-rpcid");
        let path = zip_file(
            &root,
            "entry-unsigned.hap",
            &[("module.json", "{}"), (RPCID_SC, "rpcid-bytes")],
        );
        let out = root.join("rpcid");
        let options = UnpackOptions {
            rpcid: true,
            ..UnpackOptions::default()
        };
        let report = unpack(UnpackMode::Hap, &path, &out, &options).expect("rpcid");
        assert_eq!(report.entries, 1);
        assert_eq!(std::fs::read(out.join(RPCID_SC)).unwrap(), b"rpcid-bytes");
        assert!(!out.join("module.json").exists());
        let _ = std::fs::remove_dir_all(&out);

        // A HAP without rpcid.sc is an explicit failure.
        let plain = zip_file(&root, "plain.hap", &[("module.json", "{}")]);
        let error = unpack(
            UnpackMode::Hap,
            &plain,
            &root.join("rpcid2"),
            &UnpackOptions {
                rpcid: true,
                ..UnpackOptions::default()
            },
        )
        .unwrap_err();
        assert!(error.contains(RPCID_SC), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unpack_hsp_app_appqf_and_har_modes_extract_their_entries() {
        let root = scratch("unpack-modes");
        for (mode, suffix) in [
            (UnpackMode::Hsp, "hsp"),
            (UnpackMode::App, "app"),
            (UnpackMode::Appqf, "appqf"),
            (UnpackMode::Har, "har"),
        ] {
            let input = zip_file(&root, &format!("input.{suffix}"), &[("payload.json", "{}")]);
            let out = root.join(format!("out-{suffix}"));
            let report = unpack(mode, &input, &out, &UnpackOptions::default()).expect("unpack");
            assert_eq!(report.entries, 1);
            assert!(out.join("payload.json").is_file());
        }
        let error = unpack(
            UnpackMode::Hap,
            &root.join("input.hsp"),
            &root.join("wrong"),
            &UnpackOptions::default(),
        )
        .unwrap_err();
        assert!(
            error.contains("must be a file whose name ends with .hap"),
            "{error}"
        );
        assert!(UnpackMode::parse("fast").is_err());
        assert_eq!(UnpackMode::parse("appqf").unwrap(), UnpackMode::Appqf);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unpack_refuses_a_path_outside_the_output_directory() {
        let root = scratch("unpack-escape");
        let path = zip_file(&root, "evil.hap", &[("../escape.txt", "nope")]);
        let error = unpack(
            UnpackMode::Hap,
            &path,
            &root.join("out"),
            &UnpackOptions::default(),
        )
        .unwrap_err();
        assert!(error.contains("'..'"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Reading aid: unpack a real package named by `HVOLT_PKG_UNPACK_SAMPLE` and print the
    /// reading (entry count, bytes, ABIs). Skipped when the variable is unset, which keeps the
    /// ordinary gate hermetic; `work-reports/PKG-EXT.md` records the run that used it against a
    /// build artifact with `--nocapture`.
    #[test]
    fn unpack_reading_for_a_real_package_sample() {
        let Ok(sample) = std::env::var("HVOLT_PKG_UNPACK_SAMPLE") else {
            return;
        };
        let Ok(mode) = UnpackMode::parse(
            &std::env::var("HVOLT_PKG_UNPACK_MODE").unwrap_or_else(|_| "hap".to_string()),
        ) else {
            return;
        };
        let input = PathBuf::from(&sample);
        let stem = input
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "sample".to_string());
        let out = std::env::temp_dir().join(format!("hvolt-unpack-reading-{stem}"));
        let _ = std::fs::remove_dir_all(&out);
        let report = unpack(
            mode,
            &input,
            &out,
            &UnpackOptions {
                force: true,
                ..UnpackOptions::default()
            },
        )
        .expect("unpack the sample");
        println!(
            "READING mode={} input={} bytes={} entries={} abis={:?}",
            mode.as_str(),
            input.display(),
            std::fs::metadata(&input)
                .map(|meta| meta.len())
                .unwrap_or(0),
            report.entries,
            report.abis
        );
        let _ = std::fs::remove_dir_all(&out);
        if let Ok(abis) = std::env::var("HVOLT_PKG_UNPACK_ABIS") {
            let split_out = out.with_file_name(format!("hvolt-unpack-split-{stem}"));
            let _ = std::fs::remove_dir_all(&split_out);
            let split = unpack(
                mode,
                &input,
                &split_out,
                &UnpackOptions {
                    force: true,
                    libs: true,
                    cpu_abis: parse_cpu_abis(&abis),
                    ..UnpackOptions::default()
                },
            )
            .expect("split the sample by ABI");
            println!(
                "READING libs mode={} input={} abis={:?} entries={} bytes={}",
                mode.as_str(),
                input.display(),
                split.abis,
                split.entries,
                split.bytes
            );
            for abi in &split.abis {
                let archive = split_out.join(abi).join(file_name(&input));
                println!(
                    "READING split abi={abi} file={} size={}",
                    archive.display(),
                    std::fs::metadata(&archive)
                        .map(|meta| meta.len())
                        .unwrap_or(0)
                );
            }
            let _ = std::fs::remove_dir_all(&split_out);
        }
        if std::env::var("HVOLT_PKG_UNPACK_RPCID").is_ok() {
            let rpcid_out = out.with_file_name(format!("hvolt-unpack-rpcid-{stem}"));
            let _ = std::fs::remove_dir_all(&rpcid_out);
            match unpack(
                UnpackMode::Hap,
                &input,
                &rpcid_out,
                &UnpackOptions {
                    force: true,
                    rpcid: true,
                    ..UnpackOptions::default()
                },
            ) {
                Ok(report) => println!(
                    "READING rpcid input={} entries={} bytes={}",
                    input.display(),
                    report.entries,
                    report.bytes
                ),
                Err(error) => {
                    println!("READING rpcid input={} refused: {error}", input.display())
                }
            }
            let _ = std::fs::remove_dir_all(&rpcid_out);
        }
    }
    // --- normalizing (`app_packing_tool --mode *Normalize`) -------------------------------

    fn normalize_manifest(version_code: u64, module: &str, shared: bool) -> String {
        json!({
            "app": {
                "bundleName": "com.example.demo",
                "bundleType": "app",
                "versionCode": version_code,
                "versionName": "1.0.0",
            },
            "module": {
                "name": module,
                "type": if shared { "shared" } else { "entry" },
                "deviceTypes": ["default"],
                "installationFree": false,
                "deliveryWithInstall": true,
            },
        })
        .to_string()
    }

    /// `versionNormalize`: both the manifest and the embedded pack.info take the new version,
    /// and `version_record.json` keeps the originals.
    #[test]
    fn version_normalize_rewrites_the_version_and_records_the_origin() {
        let root = scratch("normalize-version");
        let input_dir = root.join("in");
        std::fs::create_dir_all(&input_dir).unwrap();
        let hap = package_archive(
            &input_dir,
            "entry.hap",
            &normalize_manifest(1000000, "entry", false),
            true,
        );
        let out = root.join("out");
        let report = normalize(
            NormalizeMode::Version,
            &[hap],
            &out,
            &NormalizeOptions {
                version_code: Some(1000002),
                version_name: Some("2.0.0".to_string()),
                ..NormalizeOptions::default()
            },
        )
        .expect("normalize");
        assert_eq!(report.mode, NormalizeMode::Version);
        assert_eq!(report.packages.len(), 1);
        assert_eq!(report.packages[0].name, "entry.hap");
        assert_eq!(report.packages[0].module_name, "entry");
        assert!(report.packages[0].bytes > 0);

        let rewritten = out.join("entry.hap");
        let manifest: Value =
            serde_json::from_str(&read_zip_entry(&rewritten, "module.json").unwrap()).unwrap();
        assert_eq!(manifest["app"]["versionCode"].as_u64(), Some(1000002));
        assert_eq!(manifest["app"]["versionName"], "2.0.0");
        // every other field survives the rewrite
        assert_eq!(manifest["app"]["bundleName"], "com.example.demo");
        assert_eq!(manifest["module"]["type"], "entry");

        let info: Value =
            serde_json::from_str(&read_zip_entry(&rewritten, "pack.info").unwrap()).unwrap();
        assert_eq!(
            info["summary"]["app"]["version"]["code"].as_u64(),
            Some(1000002)
        );
        assert_eq!(info["summary"]["app"]["version"]["name"], "2.0.0");

        let record: Value = serde_json::from_slice(
            &std::fs::read(report.record.as_ref().expect("record")).unwrap(),
        )
        .unwrap();
        assert_eq!(record[0]["originVersionCode"].as_u64(), Some(1000000));
        assert_eq!(record[0]["originVersionName"], "1.0.0");
        assert_eq!(record[0]["moduleName"], "entry");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `verifyModuleVersion`: a requested code below a package's own is refused, naming the
    /// module, and nothing is written for it.
    #[test]
    fn version_normalize_refuses_a_lower_version_code() {
        let root = scratch("normalize-version-low");
        let hap = package_archive(
            &root,
            "entry.hap",
            &normalize_manifest(1000001, "entry", false),
            false,
        );
        let out = root.join("out");
        let error = normalize(
            NormalizeMode::Version,
            &[hap],
            &out,
            &NormalizeOptions {
                version_code: Some(1000000),
                version_name: Some("1.0.1".to_string()),
                ..NormalizeOptions::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("10012040"), "{error}");
        assert!(
            error.contains("Input version code less than module entry version code."),
            "{error}"
        );
        assert!(!out.join("entry.hap").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    /// `packageNormalize`: an HSP's bundle name and version code change in module.json and in
    /// pack.info; the mode takes HSP inputs only and keeps no record file.
    #[test]
    fn package_normalize_rewrites_the_hsp_bundle_and_version() {
        let root = scratch("normalize-package");
        let hsp = package_archive(
            &root,
            "shared.hsp",
            &normalize_manifest(1000000, "shared", true),
            false,
        );
        let out = root.join("out");
        let report = normalize(
            NormalizeMode::Package,
            &[hsp],
            &out,
            &NormalizeOptions {
                bundle_name: Some("com.example.renamed".to_string()),
                version_code: Some(7),
                ..NormalizeOptions::default()
            },
        )
        .expect("normalize");
        assert!(report.record.is_none());
        let rewritten = out.join("shared.hsp");
        let manifest: Value =
            serde_json::from_str(&read_zip_entry(&rewritten, "module.json").unwrap()).unwrap();
        assert_eq!(manifest["app"]["bundleName"], "com.example.renamed");
        assert_eq!(manifest["app"]["versionCode"].as_u64(), Some(7));
        let info: Value =
            serde_json::from_str(&read_zip_entry(&rewritten, "pack.info").unwrap()).unwrap();
        assert_eq!(info["summary"]["app"]["bundleName"], "com.example.renamed");
        assert_eq!(info["summary"]["app"]["version"]["code"].as_u64(), Some(7));

        // A HAP is not an input of this mode.
        let hap = package_archive(
            &root,
            "entry.hap",
            &normalize_manifest(1000000, "entry", false),
            false,
        );
        let error = normalize(
            NormalizeMode::Package,
            &[hap],
            &out,
            &NormalizeOptions {
                bundle_name: Some("com.example.renamed".to_string()),
                version_code: Some(7),
                ..NormalizeOptions::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("10011008"), "{error}");
        assert!(error.contains(".hsp"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `generalNormalize`: every named field is rewritten in module.json and mirrored into
    /// pack.info, and `general_record.json` keeps the originals.
    #[test]
    fn general_normalize_rewrites_the_named_fields_and_records_them() {
        let root = scratch("normalize-general");
        let hap = package_archive(
            &root,
            "entry.hap",
            &normalize_manifest(1000000, "entry", false),
            false,
        );
        let out = root.join("out");
        let report = normalize(
            NormalizeMode::General,
            &[hap],
            &out,
            &NormalizeOptions {
                version_code: Some(1000100),
                version_name: Some("3.0.0".to_string()),
                bundle_name: Some("com.example.gen".to_string()),
                min_compatible_version_code: Some(10),
                min_api_version: Some(14),
                target_api_version: Some(14),
                api_release_type: Some("Release2".to_string()),
                bundle_type: Some("atomicService".to_string()),
                installation_free: Some(true),
                delivery_with_install: Some(false),
                device_types: vec!["phone".to_string()],
                build_version: Some("build-7".to_string()),
            },
        )
        .expect("normalize");
        let rewritten = out.join("entry.hap");
        let manifest: Value =
            serde_json::from_str(&read_zip_entry(&rewritten, "module.json").unwrap()).unwrap();
        assert_eq!(manifest["app"]["bundleName"], "com.example.gen");
        assert_eq!(manifest["app"]["versionCode"].as_u64(), Some(1000100));
        assert_eq!(manifest["app"]["versionName"], "3.0.0");
        assert_eq!(
            manifest["app"]["minCompatibleVersionCode"].as_u64(),
            Some(10)
        );
        assert_eq!(manifest["app"]["minAPIVersion"].as_u64(), Some(14));
        assert_eq!(manifest["app"]["targetAPIVersion"].as_u64(), Some(14));
        assert_eq!(manifest["app"]["apiReleaseType"], "Release2");
        assert_eq!(manifest["app"]["bundleType"], "atomicService");
        assert_eq!(manifest["app"]["buildVersion"], "build-7");
        assert_eq!(manifest["module"]["deviceTypes"][0], "phone");
        assert_eq!(manifest["module"]["installationFree"], true);
        assert_eq!(manifest["module"]["deliveryWithInstall"], false);

        let info: Value =
            serde_json::from_str(&read_zip_entry(&rewritten, "pack.info").unwrap()).unwrap();
        assert_eq!(info["summary"]["app"]["bundleName"], "com.example.gen");
        assert_eq!(info["summary"]["app"]["bundleType"], "atomicService");
        assert_eq!(
            info["summary"]["app"]["version"]["code"].as_u64(),
            Some(1000100)
        );
        assert_eq!(info["summary"]["app"]["version"]["name"], "3.0.0");
        assert_eq!(info["summary"]["app"]["version"]["build"], "build-7");
        assert_eq!(
            info["summary"]["app"]["version"]["minCompatibleVersionCode"].as_u64(),
            Some(10)
        );
        let module = &info["summary"]["modules"][0];
        assert_eq!(module["deviceType"][0], "phone");
        assert_eq!(module["apiVersion"]["compatible"].as_u64(), Some(14));
        assert_eq!(module["apiVersion"]["target"].as_u64(), Some(14));
        assert_eq!(module["apiVersion"]["releaseType"], "Release2");
        assert_eq!(module["distro"]["installationFree"], true);
        assert_eq!(module["distro"]["deliveryWithInstall"], false);
        assert_eq!(info["packages"][0]["deviceType"][0], "phone");
        assert_eq!(info["packages"][0]["deliveryWithInstall"], false);

        let record: Value = serde_json::from_slice(
            &std::fs::read(report.record.as_ref().expect("record")).unwrap(),
        )
        .unwrap();
        assert_eq!(record[0]["bundleName"], "com.example.demo");
        assert_eq!(record[0]["versionCode"].as_u64(), Some(1000000));
        assert_eq!(record[0]["versionName"], "1.0.0");
        assert_eq!(record[0]["bundleType"], "app");
        assert_eq!(record[0]["moduleName"], "entry");
        assert_eq!(record[0]["deviceTypes"][0], "default");
        assert_eq!(record[0]["installationFree"], false);
        assert_eq!(record[0]["deliveryWithInstall"], true);
        // `writeGeneralRecord` skips an absent (empty) string original.
        assert!(record[0].get("buildVersion").is_none(), "{record}");
        assert!(record[0].get("apiReleaseType").is_none(), "{record}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `--bundle-type` on an installationFree package without an `app.bundleType` is the
    /// upstream mismatch (`PARSE_STAGE_BUNDLE_TYPE_FAILED`).
    #[test]
    fn general_normalize_refuses_a_bundle_type_mismatch() {
        let root = scratch("normalize-bundle-type");
        let mut manifest: Value =
            serde_json::from_str(&normalize_manifest(1000000, "entry", false)).unwrap();
        let _ = manifest["app"]
            .as_object_mut()
            .unwrap()
            .remove("bundleType");
        manifest["module"]["installationFree"] = json!(true);
        let hap = package_archive(&root, "entry.hap", &manifest.to_string(), false);
        let error = normalize(
            NormalizeMode::General,
            &[hap],
            &root.join("out"),
            &NormalizeOptions {
                bundle_type: Some("atomicService".to_string()),
                ..NormalizeOptions::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("10013005"), "{error}");
        assert!(error.contains("installationFree"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The argument face: a missing required flag, a non-directory output and an empty list
    /// each answer the mode's argument code.
    #[test]
    fn normalize_checks_its_arguments_before_it_writes() {
        let root = scratch("normalize-args");
        let hap = package_archive(
            &root,
            "entry.hap",
            &normalize_manifest(1000000, "entry", false),
            false,
        );
        let out = root.join("out");
        let error = normalize(
            NormalizeMode::Version,
            std::slice::from_ref(&hap),
            &out,
            &NormalizeOptions::default(),
        )
        .unwrap_err();
        assert!(error.contains("10011009"), "{error}");
        assert!(
            error.contains("--version-code and --version-name"),
            "{error}"
        );

        let error = normalize(
            NormalizeMode::Version,
            &[],
            &out,
            &NormalizeOptions::default(),
        )
        .unwrap_err();
        assert!(error.contains("input list is empty"), "{error}");

        let file_out = root.join("not-a-dir");
        std::fs::write(&file_out, b"x").unwrap();
        let error = normalize(
            NormalizeMode::General,
            std::slice::from_ref(&hap),
            &file_out,
            &NormalizeOptions::default(),
        )
        .unwrap_err();
        assert!(error.contains("10011021"), "{error}");
        assert!(error.contains("must be a directory"), "{error}");

        // A package with neither module.json nor config.json is invalid in every mode.
        let empty = root.join("empty.hap");
        let file = std::fs::File::create(&empty).unwrap();
        zip::ZipWriter::new(file).finish().unwrap();
        let error = normalize(
            NormalizeMode::General,
            &[empty],
            &root.join("out2"),
            &NormalizeOptions::default(),
        )
        .unwrap_err();
        assert!(error.contains("no root module.json"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `--replace-pack-info false`: the package goes into the app byte for byte, so its own
    /// pack.info survives instead of the app-level one.
    #[test]
    fn replace_pack_info_false_keeps_the_packages_own_pack_info() {
        let root = scratch("replace-pack-info");
        let hap = package_archive(
            &root,
            "entry-unsigned.hap",
            &normalize_manifest(1000000, "entry", false),
            true,
        );
        let app_info = root.join("pack.info");
        std::fs::write(
            &app_info,
            json!({
                "summary": {
                    "app": {"bundleName": "com.example.demo", "bundleType": "app",
                            "version": {"code": 9999999, "name": "9.9.9"}},
                    "modules": [],
                },
                "packages": [],
            })
            .to_string(),
        )
        .unwrap();
        let app = AppInputs {
            packages: vec![AppInput::new(hap.clone())],
            pack_info: app_info,
            pack_res: None,
            pac_json: None,
            encrypt_json: None,
            signature: None,
            certificate: None,
            naming: EntryNaming::Stripped,
        };
        let out = root.join("demo.app");
        app_pack(
            &app,
            &out,
            &AppOptions {
                force: true,
                replace_pack_info: false,
                ..AppOptions::default()
            },
        )
        .expect("app");

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut inner = Vec::new();
        archive
            .by_name("entry.hap")
            .unwrap()
            .read_to_end(&mut inner)
            .unwrap();
        let mut inner_zip = zip::ZipArchive::new(std::io::Cursor::new(inner)).expect("inner zip");
        let mut embedded = String::new();
        inner_zip
            .by_name("pack.info")
            .unwrap()
            .read_to_string(&mut embedded)
            .unwrap();
        assert!(!embedded.contains("9999999"), "{embedded}");
        assert!(embedded.contains("\"entry-default\""), "{embedded}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `--input-list` items: files with the mode's suffix, or a directory filtered by it.
    #[test]
    fn a_package_list_expands_files_and_directories() {
        let root = scratch("package-list");
        let dir = root.join("packages");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.hap", "b.hsp", "c.har", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let listed = expand_package_list(dir.to_str().unwrap(), &[".hap", ".hsp"]).unwrap();
        let names: Vec<String> = listed
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["a.hap".to_string(), "b.hsp".to_string()]);

        // the package-normalize list takes `.hsp` only
        let hsps = expand_package_list(dir.to_str().unwrap(), &[".hsp"]).unwrap();
        assert_eq!(hsps.len(), 1);
        assert!(hsps[0].ends_with("b.hsp"));

        // a single file and a comma-separated pair both work
        let one =
            expand_package_list(dir.join("a.hap").to_str().unwrap(), &[".hap"]).expect("one file");
        assert_eq!(one.len(), 1);
        let two = expand_package_list(
            format!(
                "{},{}",
                dir.join("a.hap").display(),
                dir.join("b.hsp").display()
            )
            .as_str(),
            &[".hap", ".hsp"],
        )
        .expect("comma list");
        assert_eq!(two.len(), 2);

        // wrong suffixes and empty lists are named
        let error = expand_package_list(dir.to_str().unwrap(), &[".app"]).unwrap_err();
        assert!(error.contains("no file ending with"), "{error}");
        let error = expand_package_list("", &[".hap"]).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        let root = dir.parent().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
