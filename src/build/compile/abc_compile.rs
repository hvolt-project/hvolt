// abc_compile: drive the arkts es2abc merge from hvolt, standalone.
//
// Pipeline (mirrors `gen_merged_abc.js` in the SDK ets-loader, verified against
// asr-ondevice's reference cache):
//   1. a pre-pass (rollup+arkts-compose, not this module) expands each .ets into
//      a .ts with OHM-URL imports — e.g. `@kit.AbilityKit` becomes
//      `@ohos:app.ability.UIAbility` and `libasrprobe.so` becomes
//      `@normalized:Y&&&libasrprobe.so&`.
//   2. this module writes `filesInfo.txt` (one line per file:
//      `<ts>;&<recordName>&;esm;<src|pkg|ver|rel>;<pkg>;false;<ets|ts>`) and
//      `npmEntries.txt` (the SDK's fixed ohos/system module remap).
//   3. `es2abc --merge-abc "@filesInfo.txt" --npm-module-entry-list <npmEntries>
//      --output modules.abc --file-threads N`.
//
// Verified: re-running the merge from the reference's own cache reproduces a modules.abc
// whose record set is identical (byte diff is only internal literal ids).

use std::path::{Path, PathBuf};
use std::process::Command;

/// The SDK's fixed module remap for the es2abc merge. Sampled from the reference's
/// `npmEntries.txt` on asr-ondevice; these map the legacy `@system.*`/`@ohos.*`
/// virtual modules to their native stubs.
pub const NPM_ENTRIES: &str = "\
@system.app:@native.system.app
@ohos.app:@native.ohos.app
@system.router:@native.system.router
@system.curves:@native.system.curves
@ohos.curves:@native.ohos.curves
@system.matrix4:@native.system.matrix4
@ohos.matrix4:@native.ohos.matrix4
";

/// Inputs for the es2abc merge stage.
///
/// X3: the product path uses the in-tree `aim2abc` writer and resolves no `es2abc` launcher;
/// this merge runs only for a package whose records need the `&<version>` suffix the in-tree
/// writer cannot express yet (`ets_assemble::assemble_packages` prints the fallback line).
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
pub struct MergeInput<'a> {
    /// The pre-pass output directory that holds the expanded `.ts` files.
    pub ts_root: &'a Path,
    /// Absolute path to the SDK es2abc binary.
    pub es2abc: &'a Path,
    /// Output modules.abc path (its parent must exist).
    pub out_abc: &'a Path,
    /// Threads for the `--file-threads` flag.
    pub file_threads: u32,
    /// compatible API version number for `--target-api-version` (26, not "26.0.0").
    pub target_api_version: u32,
    /// Debug build: the reference passes `--debug-info`, which makes the compiler emit the
    /// named lexical environments and debug records a debuggable package carries.
    pub debug: bool,
    /// Package version; records carry it as a `&<version>` suffix.
    pub version: &'a str,
    /// Addressable path of the module entry, whose record carries no version.
    pub entry_record: Option<&'a str>,
    /// Name of the entry module: the device addresses it without a version.
    pub entry_module: &'a str,
    /// Third-party packages compiled into the same abc; their records are `<pkg>.<path>`
    /// and carry the package's own version.
    pub npm: &'a [crate::build::deps::npm::Package],
    /// Byte-code HARs whose prebuilt `ets/modules.abc` is merged into the result.
    pub abc_inputs: &'a [std::path::PathBuf],
    /// `pkgContextInfo.json` for `--compile-context-info`: without it the compiler cannot
    /// place package-internal modules (system modules such as `@ohos:file.fs` then fail to
    /// resolve at load time, because the module has no package context to resolve against).
    pub compile_context_info: Option<&'a Path>,
    /// Staged `.ts` files whose source declared `"use shared"`. The flag is a column of the
    /// filesInfo table (`field 6`), not of the source text the compiler sees.
    pub shared: &'a std::collections::BTreeSet<PathBuf>,
    /// Every module tree staged under `ts_root` (its directory name).
    pub staged_modules: &'a [String],
    /// The module trees this abc is assembled from. `None` = every staged file (the
    /// single-module case, and every caller that has only one module to begin with).
    pub package_modules: Option<&'a [String]>,
}

/// The symbol-table / proto-cache switches of this build: `gen_merged_abc.js`'s
/// `projectConfig.patch`, `enableMap` and `cachePath`.
///
/// Published once per build instead of carried on [`MergeInput`], for the reason the three
/// project-wide tables in this file (`SHARED_MODULES`, `MODULE_ENTRIES`, `PACKAGE_PREFIXES`) are
/// statics: `cli/build.rs` builds a `MergeInput` too and is outside this change's write scope,
/// while the switches are project-wide rather than per-merge.
///
/// Nothing in a hvolt build publishes anything but the default:
///
/// - `patch_symbol_table` (`projectConfig.patch` + `inOldSymbolTablePath`) makes the run a patch
///   generator against a previous build's symbol table. `hvolt.toml` declares neither, and every
///   build stages a fresh `ts_root`, so a second build has no table to patch against. Verifying
///   the branch needs a two-build patch project built by hvigor.
/// - `dump_symbol_table` (`projectConfig.enableMap`) is `false` in the reference's default
///   project too, so an empty value is the same behaviour rather than a fallback.
/// - `cache_file` (`cachePath/modules.cache`): the reference always writes the manifest
///   (`generateAbcCacheFilesInfo`) and passes it unless it dumps a symbol table. hvolt keeps no
///   proto cache between runs, so there is none to point es2abc at.
#[derive(Clone, Default)]
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
pub struct MergeSwitches {
    /// `--input-symbol-table <path> --generate-patch`.
    pub patch_symbol_table: Option<PathBuf>,
    /// `--dump-symbol-table <path>`.
    pub dump_symbol_table: Option<PathBuf>,
    /// `--cache-file "@<path>"`.
    pub cache_file: Option<PathBuf>,
}

static MERGE_SWITCHES: std::sync::OnceLock<MergeSwitches> = std::sync::OnceLock::new();

/// Publish this build's merge switches (first publish wins, like the tables above).
#[allow(dead_code)] // 无 hvolt 构建形态发布非默认值；见 [`MergeSwitches`]
pub fn set_merge_switches(switches: MergeSwitches) {
    let _ = MERGE_SWITCHES.set(switches);
}

/// The published switches, or the reference's default project (`patch = false`,
/// `enableMap = false`, no cache manifest).
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
fn merge_switches() -> MergeSwitches {
    MERGE_SWITCHES.get().cloned().unwrap_or_default()
}

/// One fileInfo line, split out for the tests.
#[allow(dead_code)] // 单测的形状，构建走 `write_files_info`
pub fn files_info_line(
    ts_path: &Path,
    record_name: &str,
    source_file: &str,
    package_name: &str,
    origin_source_lang: &str,
    shared: bool,
) -> String {
    files_info_line_v(
        ts_path,
        record_name,
        crate::build::stage::gen_abc_plugin::ModuleKind::Esm,
        source_file,
        package_name,
        shared,
        origin_source_lang,
    )
}

/// As [`files_info_line`], with the module kind spelled out.
///
/// The columns are the live module-mode ones
/// (`module_mode.js::generateCompileFilesInfo`): a single package-relative `sourceFile` path in
/// column 4 and the package name in column 5. (An earlier hvolt wrote the carrier/package/
/// version triple into column 4 as a `|`-joined string; the reference has no such column, and
/// es2abc groups a shared module by the record name, which already carries the module.)
///
/// Field 6 is the shared-module flag: the reference writes `true` for a file whose source
/// declares `"use shared"` and `false` otherwise (measured: `fixtures/use-shared`, where the
/// page line carries `true` while the ability and resource-table lines carry `false`).
pub fn files_info_line_v(
    ts_path: &Path,
    record_name: &str,
    kind: crate::build::stage::gen_abc_plugin::ModuleKind,
    source_file: &str,
    package_name: &str,
    shared: bool,
    origin_source_lang: &str,
) -> String {
    crate::build::stage::gen_abc_plugin::render_files_info(&[
        crate::build::stage::gen_abc_plugin::ModuleInfo {
            cache_file_path: ts_path.to_path_buf(),
            record_name: record_name.to_string(),
            kind,
            source_file: source_file.to_string(),
            package_name: package_name.to_string(),
            shared,
            origin_source_lang: origin_source_lang.to_string(),
        },
    ])
}

/// A proto-shard row has five columns: `tmp;recordName;(commonjs|esm);sourceFile;packageName`
/// (`gen_module_abc.js::js2abcByWorkers`).
#[allow(dead_code)] // 单测的形状，构建走 `merge()`
pub const PROTO_SHARD_COLUMNS: usize = 5;

/// `_pre_define.FILESINFO`: the stem of a shard's file name.
const PROTO_SHARD_STEM: &str = "filesInfo";

/// The proto pass's worker split (`getSplittedModulesByNumber`).
///
/// Fewer modules than workers puts every module in its own shard; otherwise the modules are
/// dealt round-robin (`t[e % workerNumber].push(e)`), so shard sizes differ by at most one and
/// the earlier shards carry the extra row.
#[allow(dead_code)] // 见 [`proto_pass`]：hvolt 的 merge 不需要中间产物
pub fn proto_shards(count: usize, workers: usize) -> Vec<Vec<usize>> {
    let workers = workers.max(1);
    if count < workers {
        return (0..count).map(|index| vec![index]).collect();
    }
    let mut shards: Vec<Vec<usize>> = (0..workers).map(|_| Vec::new()).collect();
    for index in 0..count {
        shards[index % workers].push(index);
    }
    shards
}

/// One shard's table text (`js2abcByWorkers`).
///
/// Five columns, rows joined by a single newline and **no** trailing newline
/// (`e < t.length - 1 && (o += "\n")`).
#[allow(dead_code)] // 见 [`proto_pass`]
pub fn render_proto_shard(
    records: &[crate::build::stage::gen_abc_plugin::ModuleInfo],
    indices: &[usize],
) -> String {
    let mut text = String::new();
    for (position, index) in indices.iter().enumerate() {
        let record = &records[*index];
        if position > 0 {
            text.push('\n');
        }
        text.push_str(&format!(
            "{};{};{};{};{}",
            record.cache_file_path.display(),
            record.record_name,
            record.kind.as_str(),
            record.source_file,
            record.package_name
        ));
    }
    text
}

/// The worker's shard file name: `filesInfo_<n>.txt`, counted from 1
/// (`FILESINFO + "_" + (worker + 1) + EXTNAME_TXT`).
#[allow(dead_code)] // 见 [`proto_pass`]
pub fn proto_shard_name(worker: usize) -> String {
    format!("{PROTO_SHARD_STEM}_{}.txt", worker + 1)
}

/// A shard's argv tail: `--input-file "<cachePath>/filesInfo_<n>.txt" --output-proto
/// --merge-abc` (`js2abcByWorkers`).
#[allow(dead_code)] // 见 [`proto_pass`]
pub fn proto_args(shard: &Path) -> Vec<String> {
    vec![
        "--input-file".to_string(),
        shard.display().to_string(),
        "--output-proto".to_string(),
        "--merge-abc".to_string(),
    ]
}

/// Write one worker's shard table under `cache_path` (`process.env.cachePath`), returning the
/// path the worker would pass to `--input-file`.
#[allow(dead_code)] // 见 [`proto_pass`]
pub fn write_proto_shard(
    cache_path: &Path,
    worker: usize,
    records: &[crate::build::stage::gen_abc_plugin::ModuleInfo],
    indices: &[usize],
) -> Result<PathBuf, String> {
    let path = cache_path.join(proto_shard_name(worker));
    std::fs::write(&path, render_proto_shard(records, indices))
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Run the proto pass: one `es2abc <base args> --input-file <shard> --output-proto --merge-abc`
/// per shard, which leaves `<tmp>.proto.bin` beside every compiled file.
///
/// **Not reachable from a hvolt build.** The reference needs this intermediate because its
/// module mode splits the work across worker processes and reuses the `.proto.bin` files on an
/// incremental rebuild (`gen_module_abc.js`, driven by `manage_workers.js`). hvolt hands the
/// whole `filesInfo.txt` to a single `es2abc --merge-abc` invocation, which performs the same
/// proto pass in-process, and it stages a fresh `ts_root` per build, so there is no cache to
/// reuse. The shapes above keep the pass expressible (and unit-tested) for a caller that wants
/// the intermediate; `merge()` does not call it.
#[allow(dead_code)]
pub fn proto_pass(
    es2abc: &Path,
    cache_path: &Path,
    base_args: &[String],
    records: &[crate::build::stage::gen_abc_plugin::ModuleInfo],
    workers: usize,
) -> Result<Vec<PathBuf>, String> {
    let mut shards = Vec::new();
    for (worker, indices) in proto_shards(records.len(), workers).iter().enumerate() {
        let shard = write_proto_shard(cache_path, worker, records, indices)?;
        let output = Command::new(es2abc)
            .args(base_args)
            .args(proto_args(&shard))
            .output()
            .map_err(|e| format!("run es2abc on {}: {e}", shard.display()))?;
        if !output.status.success() {
            return Err(format!(
                "es2abc proto shard {} failed: {}{}",
                worker + 1,
                String::from_utf8_lossy(&output.stdout).trim_end(),
                String::from_utf8_lossy(&output.stderr).trim_end()
            ));
        }
        shards.push(shard);
    }
    Ok(shards)
}

/// The source-root segment the device prepends when it addresses a module-internal
/// record (`ability_runtime` composes `<module>/<this>/<srcEntry-relative path>` and
/// `module_path_helper` strips exactly this prefix when normalizing).
///
/// It lives here as the single spelling of that segment in this crate; every other
/// place that needs an addressable path goes through [`module_path`].
pub(crate) const MODULE_SOURCE_ROOT: &str = "src/main/ets";

/// The source root of a shared package (HSP): its sources sit beside `module.json5` under
/// `src/main/` (`scripts/oracle/emit-layout.py::emit_shared`), which is why its records read
/// `&shared.src.main.Index&` rather than `&shared.src.main.ets.Index&`.
pub(crate) const MODULE_SOURCE_ROOT_SHARED: &str = "src/main";

/// The entry name a module carries when its manifest declares no `main`.
///
/// A member module (`import … from '<member>'`) is addressed through its package entry, and
/// that entry is the file the module's own `oh-package.json5` `main` names — the value the
/// build records as `pkgContextInfo.<member>.entryPath`. `getNormalizedOhmUrlByAliasName`
/// (`ark_utils.js:186`) composes the request as `removeSuffix(alias + "/" + entryPath)`. The
/// reference stages that one file at the module root and every other file of the module under
/// the source root, so the two record forms differ:
///
/// ```text
/// proxy_core/Index.ts                  → &proxy_core/Index&1.0.0
/// proxy_core/src/main/ets/fileUtils.ts → &proxy_core/src/main/ets/fileUtils&1.0.0
/// ```
///
/// (both lines are from the reference build's `filesInfo.txt`). This constant is the fallback
/// for a module whose manifest is absent, which is every module of a `hvolt.toml` project.
pub(crate) const DEFAULT_MODULE_ENTRY: &str = "Index";

/// Module name → the entry name its own manifest declares, filled once per build.
///
/// A global rather than a `MergeInput` field: `cli/build.rs` builds a `MergeInput` and is
/// outside this refactor's write scope, and every other project-wide table in this crate
/// (`component_index`, the source page) is filled the same way.
static MODULE_ENTRIES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
    std::sync::OnceLock::new();

/// Publish the module→entry table for this build.
pub(crate) fn set_module_entries(entries: std::collections::BTreeMap<String, String>) {
    let _ = MODULE_ENTRIES.set(entries);
}

/// The entry name one module declares, or [`DEFAULT_MODULE_ENTRY`] when it declares none.
pub(crate) fn module_entry(module: &str) -> &'static str {
    MODULE_ENTRIES
        .get()
        .and_then(|entries| entries.get(module).map(String::as_str))
        .unwrap_or(DEFAULT_MODULE_ENTRY)
}

/// Every shared package (HSP) in the build: module name → its package entry path as the
/// device composes it (`src/main/Index.ets`, relative to the module root).
///
/// A shared package's source root is `src/main/`, not `src/main/ets/`: the reference's shared
/// layout keeps `Index.ets` beside `module.json5`, and both its records and the normalized
/// url its consumer emits are built from that path
/// (`.scratch/multi-module/truth/shared/modules.disasm`: `&shared.src.main.Index&`;
/// `truth/entry/modules.disasm`: `@normalized:N&shared&&shared/src/main/Index&`).
static SHARED_MODULES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
    std::sync::OnceLock::new();

/// Publish the project's shared packages for this build.
pub(crate) fn set_shared_modules(entries: std::collections::BTreeMap<String, String>) {
    let _ = SHARED_MODULES.set(entries);
}

/// Whether `module` is a shared package (HSP) of this build.
pub(crate) fn is_shared_module(module: &str) -> bool {
    SHARED_MODULES
        .get()
        .is_some_and(|entries| entries.contains_key(module))
}

/// A shared package's package entry path (`src/main/Index.ets`), when it is one.
pub(crate) fn shared_entry_path(module: &str) -> Option<&'static str> {
    SHARED_MODULES
        .get()
        .and_then(|entries| entries.get(module).map(String::as_str))
}

/// The addressable name of a member module's package entry (`proxy_core/Index`).
pub(crate) fn module_entry_path(module: &str) -> String {
    format!("{module}/{}", module_entry(module))
}

/// The module this build assembles — the reference's `projectConfig.moduleName`.
///
/// Every route registration the task writes records it, including one for a file that belongs
/// to a sibling module: measured on clashbox, `xb_components`' pages register under `entry`
/// (`{ moduleName: "entry", pagePath: "xb_components/src/main/ets/view/Xb_Studio" }`).
///
/// A global rather than a lowering parameter, for the same reason as [`MODULE_ENTRIES`]: the
/// emitter sits several stages below `ets_assemble::assemble`, the one place that knows which
/// module the task packs.
static ASSEMBLE_MODULE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Publish the module this build assembles.
pub(crate) fn set_assemble_module(name: &str) {
    // An assemble with no modules has nothing to name; publishing `""` would make a route
    // registration record an empty `moduleName` instead of the page's own module.
    if name.is_empty() {
        return;
    }
    let _ = ASSEMBLE_MODULE.set(name.to_string());
}

/// The assembled module, or `None` when the caller lowers a single file instead of assembling
/// a project (the CLI's `compile-ets`), in which case the page's own module stands.
pub(crate) fn assemble_module() -> Option<&'static str> {
    ASSEMBLE_MODULE.get().map(String::as_str)
}

/// The module root above an ETS directory: `<root>/src/main/ets` → `<root>`.
pub(crate) fn module_root(ets_dir: &Path) -> &Path {
    let mut root = ets_dir;
    for segment in [MODULE_SOURCE_ROOT]
        .iter()
        .flat_map(|path| path.split('/').collect::<Vec<_>>().into_iter().rev())
    {
        match root.file_name().and_then(|name| name.to_str()) {
            Some(name) if name == segment => root = root.parent().unwrap_or(root),
            _ => return ets_dir,
        }
    }
    root
}

/// Version a dependency module's records carry.  The entry module is the exception: it
/// carries none, because the device addresses it without one (measured against a reference
/// package, where every `entry.*` record reads `&entry.…&` while `proxy_core.*` reads
/// `&proxy_core.…&1.0.0`).
pub(crate) const MODULE_VERSION: &str = "1.0.0";

/// Version of a module's records and import urls: empty for the entry module, which the
/// device addresses without a version, and the module's own version otherwise.
pub(crate) fn record_version(module: &str, entry_module: &str) -> &'static str {
    if module == entry_module {
        ""
    } else {
        MODULE_VERSION
    }
}

/// Addressable path of a file inside a module: `<module>/<root>/<relative path>`.
///
/// The root is the module's source root: `src/main/ets` for an entry (or feature) module and
/// `src/main` for a shared package (HSP). The reference's shared layout keeps its sources
/// beside `module.json5` under `src/main/` (`scripts/oracle/emit-layout.py::emit_shared`), and
/// the packaged record is that path: `truth/shared/modules.disasm` carries
/// `&shared.src.main.Index&`, while `truth/entry/modules.disasm` carries
/// `&entry.src.main.ets.pages.Index&`.
/// Record prefix per package alias (`@tencentcloud/cos` → `@tencentcloud.cos`), as the package
/// itself declares it. A package whose sources sit at its own root has no `src/main/ets` layer,
/// and naming one anyway emits records the device never asks for: it requests
/// `&@tencentcloud/foundation/Index&1.0.0`, not `&@tencentcloud.foundation.src.main.ets.Index&`.
static PACKAGE_PREFIXES: std::sync::OnceLock<std::collections::BTreeMap<String, String>> =
    std::sync::OnceLock::new();

/// Publish each package's record prefix for this build.
pub(crate) fn set_package_prefixes(prefixes: std::collections::BTreeMap<String, String>) {
    let _ = PACKAGE_PREFIXES.set(prefixes);
}

pub fn module_path(module: &str, rel: &str) -> String {
    // Build-generated modules (`build/...`) sit beside the source root, not inside it.
    if rel.starts_with("build/") {
        return format!("{module}/{rel}");
    }
    if is_shared_module(module) {
        return format!("{module}/{MODULE_SOURCE_ROOT_SHARED}/{rel}");
    }
    // A package's own layout decides its record prefix: flat packages carry none.
    if std::env::var("HVOLT_TRACE_PREFIX").is_ok() {
        eprintln!(
            "prefix? module={module} table={:?}",
            PACKAGE_PREFIXES
                .get()
                .map(|map| map.keys().cloned().collect::<Vec<_>>())
        );
    }
    if let Some(prefix) = PACKAGE_PREFIXES.get().and_then(|map| map.get(module)) {
        return format!("{prefix}/{rel}");
    }
    format!("{module}/{MODULE_SOURCE_ROOT}/{rel}")
}

/// Derive the record name from an expanded .ts path like the reference does:
/// `<module>/src/main/ets/<file>` minus the extension becomes
/// `src/src/main/ets/<file>` … in the reference's translated layout the module root
/// itself is `<module>/` so the record keeps `<module>/<root-relative>`.
/// For the flat hvolt layout we accept `<module>/<rel>` and normalize the
/// `src/main/ets/` segment away.
/// `getOhmUrlByFilepath`, kept here as the name the merge already uses.
pub fn record_name_from_ts(ts_root: &Path, ts_path: &Path, entry_module: &str) -> String {
    crate::build::stage::ark_utils::get_ohm_url_by_filepath(ts_root, ts_path, entry_module)
}

/// Write filesInfo.txt for every .ts under `ts_root`.
///
/// `staged_modules` names the module trees staged under `ts_root`; `package_modules` selects
/// the ones whose files belong in the abc being merged (`None` = every staged file). A
/// multi-module project merges one abc per package, so the entry package's table must not
/// name the shared package's files: `.scratch/multi-module/truth/entry/modules.disasm` has
/// zero `&shared.` records while `truth/shared/modules.disasm` has two `&shared.` ones.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
pub fn write_files_info(
    ts_root: &Path,
    out: &Path,
    entry_module: &str,
    version: &str,
    entry_record: Option<&str>,
    packages: &[crate::build::deps::npm::Package],
    shared: &std::collections::BTreeSet<PathBuf>,
    staged_modules: &[String],
    package_modules: Option<&[String]>,
) -> Result<(), String> {
    let mut records: Vec<crate::build::stage::gen_abc_plugin::ModuleInfo> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    collect_sources(ts_root, &mut files)?;
    files.sort();
    for f in files {
        let rel = f.strip_prefix(ts_root).unwrap_or(&f).to_string_lossy();
        // A staged module tree that this package does not own contributes no record. Only a
        // module name can select it: packages are staged under their own directory, which is
        // never one of `staged_modules`.
        let first = rel.split(['/', '\\']).next().unwrap_or("");
        if staged_modules.iter().any(|module| module == first)
            && package_modules.is_some_and(|wanted| !wanted.iter().any(|module| module == first))
        {
            continue;
        }
        // package name = first path segment under the module root, like the reference's
        // `src|src|1.0.0|…` carrier.
        let pkg = rel.split(['/', '\\']).next().unwrap_or("src").to_string();
        // A third-party package carries its own record prefix and its own version; the
        // module-root convention above does not apply to it.
        //
        // A package's staged path is the ohpm layout, which spans several segments
        // (`oh_modules/.ohpm/@mcui+mccharts@2.8.9/oh_modules/@mcui/mccharts/…`), so it is
        // recognized by a prefix rather than by the first segment.
        let staged_package = packages.iter().find_map(|package| {
            rel.strip_prefix(&format!("{}/", package.staging_dir()))
                .map(|rest| (package, rest))
        });
        if let Some((package, rest)) = staged_package {
            let stem = rest.trim_end_matches(".ts").trim_end_matches(".js");
            let path = if stem.is_empty() {
                package.record_prefix_slash()
            } else {
                format!("{}/{}", package.record_prefix_slash(), stem)
            };
            let record = format!("&{path}&{}", package.version);
            records.push(crate::build::stage::gen_abc_plugin::ModuleInfo {
                cache_file_path: f.clone(),
                record_name: record,
                // A staged package source is expanded like any other; nothing in the
                // pre-pass leaves a CommonJS file behind.
                kind: crate::build::stage::gen_abc_plugin::ModuleKind::Esm,
                package_name: package.name.clone(),
                // Column 4 is one path, package-relative, so it keeps the package's source
                // root (`browser/dist/index.js`), which the staged path also carries.
                source_file: package.package_rel(rest),
                origin_source_lang: if rel.ends_with(".js") { "ts" } else { "ets" }.to_string(),
                shared: false,
            });
            continue;
        }
        // The record field carries an ohm url, not a bare path: that is what makes es2abc
        // keep the slash form and the `&<version>` suffix the device matches against.
        let path = record_name_from_ts(ts_root, &f, entry_module);
        // The entry record carries no version; module-internal records carry `&1.0.0`, and
        // import urls name them with that same suffix.
        // A record name always ends with `&<version>`; the entry module's version is empty,
        // which still leaves the `&` in place (`entry/.../EntryAbility&`).
        // A normalized-url record name is `&<pkg>.<path>&<version>`: the leading `&` is part
        // of the name, and the device looks the module up with it (`&entry/src/...&`).
        // The entry module's records carry no version; a member's own records carry its
        // version.  `version` is only meaningful for the app; a module-level record uses the
        // module convention, which is what the device matches against import urls.
        let module_version = record_version(&pkg, entry_module);
        let record = if Some(path.as_str()) == entry_record {
            format!("&{path}&")
        } else {
            format!("&{path}&{module_version}")
        };
        let _ = version;
        // Source language marker, sampled from the reference's filesInfo: expanded .ts
        // files are `ets` (they came from .ets), generated .js files are `ts`.
        // 代码生成的 `build/generated/…` 源码（`ResourceTable`）参考侧标 `ts`
        // （`fixtures/import-directory-index`：golden 的第 43 行是 `.language TypeScript`，
        // 本构建输出 `.language ArkTS`）。
        let lang = if rel.ends_with(".js") || rel.contains("generated/r/") {
            "ts"
        } else {
            "ets"
        };
        // The source carrier path drops the module-root segment (`src/…` →
        // `…`), while the record name keeps it.
        let source_rel = match rel.split_once('/') {
            Some((_, rest)) => rest.to_string(),
            None => rel.to_string(),
        };
        records.push(crate::build::stage::gen_abc_plugin::ModuleInfo {
            cache_file_path: f.clone(),
            record_name: record,
            kind: crate::build::stage::gen_abc_plugin::ModuleKind::Esm,
            package_name: pkg.to_string(),
            source_file: source_rel.clone(),
            origin_source_lang: lang.to_string(),
            shared: shared.contains(&f),
        });
    }
    let lines = crate::build::stage::gen_abc_plugin::render_files_info(&records);
    std::fs::write(out, lines).map_err(|e| format!("write {}: {e}", out.display()))
}

#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
        .flatten()
    {
        let p = entry.path();
        if p.is_dir() {
            collect_sources(&p, out)?;
        } else {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string());
            if name.as_deref().map(|n| n.ends_with(".ts")).unwrap_or(false)
                || name
                    .as_deref()
                    .map(|n| n.ends_with(".ets"))
                    .unwrap_or(false)
                || name.as_deref().map(|n| n.ends_with(".js")).unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    Ok(())
}

/// `_pre_define.EXTNAME_PROTO_BIN`: what `changeFileExtension` appends.
const PROTO_BIN_EXTENSION: &str = "proto.bin";

/// The environment variable `gen_merged_abc.js` writes when the merge fails.
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
pub const ABC_COMPILE_SUCCESS_ENV: &str = "abcCompileSuccess";

/// `_ark_define.MODULES_CACHE`: the proto-cache manifest's file name under `cachePath`.
pub const MODULES_CACHE: &str = "modules.cache";

/// `path.join(cachePath, _pre_define.MODULES_CACHE)`: where the reference keeps the manifest it
/// points es2abc at with `--cache-file "@…"` (`gen_merged_abc.js`).
#[allow(dead_code)] // 见 [`MergeSwitches::cache_file`]
pub fn cache_file_path(cache_path: &Path) -> PathBuf {
    cache_path.join(MODULES_CACHE)
}

/// `generateMergedAbc`'s thread count: `os.cpus().length < 16 ? os.cpus().length : 16`.
#[allow(dead_code)] // 仅单测读；merge 家族随 X3 退休，X5 删除集合
pub fn default_file_threads() -> u32 {
    std::thread::available_parallelism()
        .map(|count| count.get().min(16))
        .unwrap_or(1) as u32
}

/// `changeFileExtension`: replace everything after the file name's last `.`.
#[allow(dead_code)] // `render_abc_cache` 的组成部分，随 cache 分支一起未接线
pub fn change_file_extension(path: &Path, extension: &str) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = path.to_path_buf();
    out.set_file_name(format!("{stem}.{extension}"));
    out
}

/// `generateAbcCacheFilesInfo`: the manifest es2abc reads through `--cache-file "@…"`.
///
/// One `<file>;<file>.proto.bin` row per compiled file, then the npm-entry list's own row; every
/// row ends in a newline.
#[allow(dead_code)] // 见 `MergeInput::cache_file`
pub fn render_abc_cache(
    records: &[crate::build::stage::gen_abc_plugin::ModuleInfo],
    npm_entries: &Path,
) -> String {
    let mut text = String::new();
    for record in records {
        let proto = change_file_extension(&record.cache_file_path, PROTO_BIN_EXTENSION);
        text.push_str(&format!(
            "{};{}\n",
            record.cache_file_path.display(),
            proto.display()
        ));
    }
    let proto = change_file_extension(npm_entries, PROTO_BIN_EXTENSION);
    text.push_str(&format!("{};{}\n", npm_entries.display(), proto.display()));
    text
}

/// The reference's failure marker: `gen_merged_abc.js`'s catch sets
/// `process.env.abcCompileSuccess = "false"`, because hvigor reads that flag instead of the
/// exit code.
///
/// hvolt reports the failure through `Err`; the flag is set as well, so a caller that drives
/// hvolt from a build script can tell an es2abc failure from a hvolt refusal. The merge runs on
/// the calling thread, so nothing forks while the flag is written.
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
fn mark_compile_failure() {
    std::env::set_var(ABC_COMPILE_SUCCESS_ENV, "false");
}

/// Run the es2abc merge. Returns the output path on success.
/// filesInfo/npmEntries land in the system temp dir, not next to the output —
/// the package layout must not contain them.
#[allow(dead_code)] // X3 退休外部 es2abc merge，调用点已删；参考实现保留，X5 删除集合
pub fn merge(input: &MergeInput<'_>) -> Result<PathBuf, String> {
    let work = std::env::temp_dir().join("hvolt-abc");
    std::fs::create_dir_all(&work).map_err(|e| format!("mkdir {}: {e}", work.display()))?;
    let files_info = work.join("filesInfo.txt");
    write_files_info(
        input.ts_root,
        &files_info,
        input.entry_module,
        input.version,
        input.entry_record,
        input.npm,
        input.shared,
        input.staged_modules,
        input.package_modules,
    )?;
    // A byte-code HAR contributes its own abc as a merge input, with the record its package
    // entry is addressed by.
    if !input.abc_inputs.is_empty() {
        let mut extra = String::new();
        for (path, package) in input.abc_inputs.iter().zip(
            input
                .npm
                .iter()
                .filter(|p| p.kind == crate::build::deps::npm::Kind::ByteCode),
        ) {
            // A prebuilt abc is not a source row: the reference writes
            // `<abc>;;;;<package>;` (`generateCompileFilesInfo`), not a seven-column source
            // line. The package name is the `byteCodeHarInfo` key.
            extra.push_str(&crate::build::stage::gen_abc_plugin::render_abc_input_line(
                path,
                &package.alias,
            ));
        }
        let mut text = std::fs::read_to_string(&files_info).map_err(|e| e.to_string())?;
        text.push_str(&extra);
        std::fs::write(&files_info, text).map_err(|e| format!("write filesInfo: {e}"))?;
    }
    let npm_entries = work.join("npmEntries.txt");
    std::fs::write(&npm_entries, NPM_ENTRIES).map_err(|e| format!("write npmEntries: {e}"))?;

    let mut cmd = Command::new(input.es2abc);
    cmd.arg("--merge-abc")
        .arg(format!("@{}", files_info.display()))
        .arg("--npm-module-entry-list")
        .arg(&npm_entries)
        .arg("--output")
        .arg(input.out_abc)
        .arg("--file-threads")
        .arg(input.file_threads.to_string())
        // The remaining flags mirror the reference's fast-build module mode
        // (`module_mode.js generateEs2AbcCmd`). Measured against asr-ondevice
        // on 2026-11-03: `--target-api-version 26 --enable-release-column
        // --enable-callable-name` reproduces the reference's modules.abc with a
        // byte-identical size and a semantically identical program (dump
        // differs only in internal literal ids); adding
        // `--opt-try-catch-func=false` on top breaks that match.
        .arg("--target-api-version")
        .arg(input.target_api_version.to_string())
        .arg("--enable-release-column")
        .arg("--enable-callable-name");
    // `gen_merged_abc.js`: a patch run names the previous symbol table and asks for a patch,
    // `enableMap` asks for a dump, and otherwise the run reuses the proto cache.
    let switches = merge_switches();
    if let Some(table) = &switches.patch_symbol_table {
        cmd.arg("--input-symbol-table").arg(table);
        cmd.arg("--generate-patch");
    }
    match &switches.dump_symbol_table {
        Some(table) => {
            cmd.arg("--dump-symbol-table").arg(table);
        }
        None => {
            if let Some(cache) = &switches.cache_file {
                cmd.arg("--cache-file").arg(format!("@{}", cache.display()));
            }
        }
    }
    if input.debug {
        cmd.arg("--debug-info");
    }
    if !input.abc_inputs.is_empty() {
        // Without this the compiler refuses a prebuilt abc as an input.
        cmd.arg("--enable-abc-input");
    }
    if let Some(ctx) = input.compile_context_info {
        cmd.arg("--compile-context-info").arg(ctx);
    }
    #[cfg(feature = "ohos")]
    {
        // Device-side: there is no process to spawn, the compiler is a shared library
        // loaded into this process (libes2abc.so, resolved via HVOLT_ES2ABC_LIB).
        //
        // The argv mirrors the SDK's ets-loader, which drives the commercial es2abc.
        // The open-source library behind libes2abc.so has a smaller option set, so ask
        // it which names it knows and omit the rest rather than fail the whole merge.
        let supported = crate::build::compile::es2abc_inproc::supported_flags()?;
        let mut args: Vec<String> = Vec::new();
        let mut dropped: Vec<String> = Vec::new();
        for a in cmd.get_args().map(|a| a.to_string_lossy().into_owned()) {
            if a.starts_with("--") {
                let name = a.split('=').next().unwrap_or(&a).to_string();
                if !supported.contains(&name) {
                    dropped.push(name);
                    continue;
                }
            }
            args.push(a);
        }
        if !dropped.is_empty() {
            eprintln!(
                "hvolt: es2abc here does not take {} — omitted from the merge",
                dropped.join(", ")
            );
        }
        let (code, out) = crate::build::compile::es2abc_inproc::run(&args)?;
        if code != 0 {
            mark_compile_failure();
            return Err(format!("es2abc merge failed: {}", out.trim_end()));
        }
        return Ok(input.out_abc.to_path_buf());
    }
    #[cfg(not(feature = "ohos"))]
    {
        let output = cmd.output().map_err(|e| format!("run es2abc: {e}"))?;
        if !output.status.success() {
            mark_compile_failure();
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(format!(
                "es2abc merge failed: {}{}",
                stdout.trim_end(),
                stderr.trim_end()
            ));
        }
        Ok(input.out_abc.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `gen_module_abc.js::js2abcByWorkers` 的分片清单：五列、行间 `\n`、末行无 `\n`、
    /// 分片文件从 `filesInfo_1.txt` 数起。
    #[test]
    fn proto_shard_table_has_the_reference_shape() {
        let records = vec![record("a"), record("b")];
        let shard = render_proto_shard(&records, &[0, 1]);
        assert_eq!(
            shard,
            "/c/a.ts;src/a;esm;src/main/ets/a.ts;src\n/c/b.ts;src/b;esm;src/main/ets/b.ts;src"
        );
        assert_eq!(shard.split('\n').count(), 2, "{shard}");
        // 5 columns per row means 4 separators, so two rows carry 9 pieces, not 10.
        assert_eq!(
            shard.split(';').count(),
            2 * PROTO_SHARD_COLUMNS - 1,
            "{shard}"
        );
        assert!(!shard.ends_with('\n'), "{shard:?}");
        assert_eq!(proto_shard_name(0), "filesInfo_1.txt");
        assert_eq!(proto_shard_name(3), "filesInfo_4.txt");
        let args = proto_args(Path::new("/cache/filesInfo_2.txt"));
        assert_eq!(
            args,
            vec![
                "--input-file".to_string(),
                "/cache/filesInfo_2.txt".to_string(),
                "--output-proto".to_string(),
                "--merge-abc".to_string(),
            ]
        );
    }

    /// `getSplittedModulesByNumber`：模块数少于 worker 数时每个模块独占一 shard，否则按
    /// `index % workers` 轮转。
    #[test]
    fn proto_shards_split_like_the_worker_cluster() {
        assert_eq!(proto_shards(2, 4), vec![vec![0], vec![1]]);
        assert_eq!(proto_shards(0, 4), Vec::<Vec<usize>>::new());
        assert_eq!(proto_shards(4, 4), vec![vec![0], vec![1], vec![2], vec![3]]);
        assert_eq!(proto_shards(5, 2), vec![vec![0, 2, 4], vec![1, 3]]);
        assert_eq!(
            proto_shards(7, 3),
            vec![vec![0, 3, 6], vec![1, 4], vec![2, 5]]
        );
        // 0 个 worker 的下界是 1（`workers.max(1)`）：模块数不少于它，于是全部进唯一那一片，
        // 清单仍能落盘。
        assert_eq!(proto_shards(3, 0), vec![vec![0, 1, 2]]);
    }

    /// 一份记录的形状：filesInfo 的七列，proto 分片取其中五列。
    fn record(name: &str) -> crate::build::stage::gen_abc_plugin::ModuleInfo {
        crate::build::stage::gen_abc_plugin::ModuleInfo {
            cache_file_path: PathBuf::from(format!("/c/{name}.ts")),
            record_name: format!("src/{name}"),
            kind: crate::build::stage::gen_abc_plugin::ModuleKind::Esm,
            source_file: format!("src/main/ets/{name}.ts"),
            package_name: "src".to_string(),
            shared: false,
            origin_source_lang: "ets".to_string(),
        }
    }

    /// The record name is `<module>/<source root>/<relative path>` without the extension,
    /// so a file staged as `<module>/entryability/EntryAbility.ts` is addressable as the
    /// device composes it.
    #[test]
    fn record_name_keeps_the_module_source_root() {
        let root = Path::new("/m");
        let f = Path::new("/m/src/entryability/EntryAbility.ts");
        assert_eq!(
            record_name_from_ts(root, f, "entry"),
            module_path("src", "entryability/EntryAbility")
        );
        assert!(record_name_from_ts(root, f, "entry").ends_with("/entryability/EntryAbility"));
    }

    /// A member module's package entry is staged at the module root, so its record has no
    /// source root — the form the reference's own `filesInfo.txt` carries
    /// (`&proxy_core/Index&1.0.0` next to `&proxy_core/src/main/ets/fileUtils&1.0.0`).
    #[test]
    fn member_module_entry_record_has_no_source_root() {
        let root = Path::new("/m");
        let entry = Path::new("/m/proxy_core/Index.ts");
        assert_eq!(
            record_name_from_ts(root, entry, "entry"),
            "proxy_core/Index"
        );
        let member_file = Path::new("/m/proxy_core/Utils.ts");
        assert_eq!(
            record_name_from_ts(root, member_file, "entry"),
            module_path("proxy_core", "Utils")
        );
        // The entry module has no package entry: a file of its own keeps the source root even
        // when it is named `Index`.
        let own = Path::new("/m/entry/Index.ts");
        assert_eq!(
            record_name_from_ts(root, own, "entry"),
            module_path("entry", "Index")
        );
    }

    /// The generated ResourceTable record drops the build-mode segment
    /// (`build/default/generated/r/default/…` → `build/generated/r/…`).
    #[test]
    fn resource_table_record_drops_build_mode() {
        let root = Path::new("/m/src");
        let f = Path::new("/m/src/src/build/default/generated/r/default/ResourceTable.js");
        assert_eq!(
            record_name_from_ts(root, f, "entry"),
            module_path("src", "build/generated/r/ResourceTable")
        );
    }

    /// filesInfo line shape, live module mode (`module_mode.js::generateCompileFilesInfo`):
    /// `<cacheFilePath>;<recordName>;esm;<sourceFile>;<packageName>;false;<originSourceLang>`.
    ///
    /// Column 4 is one path — not the `carrier|package|version|source` composite hvolt used to
    /// write — and column 5 carries the package name once.
    #[test]
    fn files_info_line_shape() {
        let line = files_info_line(
            Path::new("/m/a.ts"),
            "src/a",
            "src/main/ets/a.ts",
            "src",
            "ts",
            false,
        );
        assert_eq!(line, "/m/a.ts;src/a;esm;src/main/ets/a.ts;src;false;ts\n");
    }

    /// The shared-module flag is field 6 of the same line; the reference writes `true` for a
    /// source that declares `"use shared"` (measured: `fixtures/use-shared`, 2026-11-06).
    #[test]
    fn files_info_line_marks_a_shared_module() {
        let line = files_info_line(
            Path::new("/m/a.ts"),
            "src/a",
            "src/main/ets/a.ts",
            "src",
            "ets",
            true,
        );
        assert_eq!(line, "/m/a.ts;src/a;esm;src/main/ets/a.ts;src;true;ets\n");
    }

    /// `generateMergedAbc`：`file_threads` 是 `min(os.cpus().length, 16)`，不是写死的 8。
    #[test]
    fn the_merge_threads_follow_the_cpu_count() {
        let expected = std::thread::available_parallelism()
            .map(|count| count.get().min(16))
            .unwrap_or(1) as u32;
        assert_eq!(default_file_threads(), expected);
        assert!(
            (1..=16).contains(&default_file_threads()),
            "{}",
            default_file_threads()
        );
    }

    /// `generateAbcCacheFilesInfo`：每个编译产物一行 `<file>;<file>.proto.bin`，末尾再补
    /// npmEntries 自己那一行，每行都以换行结尾。
    #[test]
    fn the_proto_cache_manifest_maps_every_file() {
        let records = vec![record("a"), record("b")];
        let text = render_abc_cache(&records, Path::new("/c/npmEntries.txt"));
        assert_eq!(
            text,
            "/c/a.ts;/c/a.proto.bin\n/c/b.ts;/c/b.proto.bin\n/c/npmEntries.txt;/c/npmEntries.proto.bin\n"
        );
    }

    /// `changeFileExtension` 只截最后一处 `.`：`a.temp.js` → `a.temp.proto.bin`。
    #[test]
    fn a_proto_bin_replaces_the_last_extension() {
        assert_eq!(
            change_file_extension(Path::new("/c/a.temp.js"), PROTO_BIN_EXTENSION),
            PathBuf::from("/c/a.temp.proto.bin")
        );
    }
}
