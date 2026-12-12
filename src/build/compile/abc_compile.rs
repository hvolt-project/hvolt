// abc_compile: module addressing, record naming, and filesInfo emission for the in-tree
// AIM->abc build. The product path lowers each staged file into AIM and write_program writes
// one modules.abc per package (X3 retired the external es2abc merge argv/shard/cache family).
// What remains is the live core: source-root constants, the per-build module/entry/shared/
// package tables, record-name/version helpers, the npm module remap, and write_files_info.

use std::path::Path;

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
/// A global rather than a lowering parameter: every other project-wide table in this crate
/// (`component_index`, the source page) is filled the same way, and the emitter sits several
/// stages below the one place that knows the build's module/entry tables.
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
