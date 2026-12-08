// process stage: `declaration_merger.js` — the merged `.d.ets` declaration output.
//
// **Judged NOT APPLICABLE to hvolt (2026-11-27): the stage is unreachable, so nothing here is
// wired.** The reference merges only behind the gate in `ets_checker.js`, right after
// `processBuildHap`:
//
//     projectConfig?.projectArkOption?.bundle?.bundledDeclare && (
//       (byteCodeHar || compileShared) && declaredFilesPath
//         ? performDeclarationMerging(declaredFilesPath, true)
//         : cachePath && moduleName
//           ? performDeclarationMerging(join(cachePath, moduleName), false)
//           : logger.debug('Missing required paths, skip declaration merging'))
//
// The outer conjunct is `buildOption.arkOptions.bundle.bundledDeclare`: `projectArkOption` is
// that same `arkOptions` object (`hvigor-ohos-plugin/src/tasks/abstract/abstract-compile-node.js`
// sets `projectArkOption: this.targetService.getBuildOption()?.arkOptions`). Three measurements
// each close the path on their own:
//
// 1. The shipped hvigor rejects the key, so the gate cannot be opened at all. A plain entry (HAP)
//    project — `scripts/oracle/emit-layout.py fixtures/_hvolt-template`, the ordinary non-HAR
//    shape — built with
//        hvigorw --mode module -p module=entry@default -p product=default assembleHap --no-daemon
//    ends `[hvigor exit: 0]` and leaves
//        find entry/build \( -name '*.d.ets' -o -name '*.d.ts' -o -name '*declarations*' \)
//    at 0 files: no `-declarations.d.ets` / `-declarations.d.ts` companion exists anywhere under
//    `entry/build` (cache, intermediates, loader_out and outputs are all empty of them).
//    `declaration_merger.js` is not even `require`d — under `NODE_V8_COVERAGE` it is absent from
//    the profile while `ets_checker.js` is fully covered (145 functions, 145 covered ranges).
//    Adding `"buildOption": {"arkOptions": {"bundle": {"bundledDeclare": true}}}` to that same
//    module makes hvigor `exit: 255`:
//        ERROR: 00303038 Configuration Error — Schema validate failed,
//        at file: .../entry/build-profile.json5
//        buildOption.arkOptions / enum / allowedValues: [apPath, hostPGO, types, obfuscation,
//          buildProfileFields, runtimeOnly, integratedHsp, branchElimination, transformLib,
//          autoLazyImport, autoLazyFilter, skipOhModulesLint, reExportCheckMode, expandImportPath]
//        buildOption.arkOptions / propertyNames / propertyName: 'bundle'
//    The HAR schema (`res/schemas/ohos-har-module-build-profile-schema.json`) has no `bundle` key
//    either: its `arkOptions` names 13 keys (`byteCodeHar`, `bundledDependencies`, …). No module
//    shape this toolchain accepts can set `bundledDeclare`, so neither merger branch opens.
// 2. Even an open gate would find no entry file on the non-HAR branch. That branch reads `main`
//    from `<modulePath>/oh-package.json5` and skips with "main field not found in
//    oh-package.json5, skip declaration merging"; a HAP entry module ships `"main": ""` (measured
//    in the probe layout's `entry/oh-package.json5`), which is falsy. `entry_declaration_file`
//    below is that branch; `entry_file_comes_from_the_package_main_which_a_hap_leaves_empty`
//    pins it.
// 3. hvolt would have no input for the stage even on its HAR path: it emits `.ts` and
//    `modules.abc` and writes no `.d.ets` (every `.d.ets` under `src/` is a *read* of an SDK or
//    dependency declaration), and `cli/build.rs` passes `compile_har: false` unconditionally.
//
// What remains below is the executable form of that judgement rather than a stage: the gate
// arithmetic and the companion-file naming rule transcribed from
// `DeclarationMerger.getCompanionFileName` / `getCompanionFilePath`, each pinned by a test. If
// hvolt ever grows a `.d.ets` declaration cache, this file is where the wiring starts.
#![allow(dead_code)] // no call site by design: the stage is unreachable, see the judgement above

use std::path::{Path, PathBuf};

/// The reference's outer gate: `None` whenever it would skip, else the root handed to the
/// merger together with the `isByteCodeHar` flag it is handed with.
///
/// Both "skip" exits answer `None` on purpose — a closed gate and a missing path need the same
/// behaviour from hvolt (do nothing), so a caller never has to tell them apart.
pub(crate) fn merge_root(
    bundled_declare: bool,
    byte_code_har: bool,
    compile_shared: bool,
    declared_files_path: Option<&Path>,
    cache_path: Option<&Path>,
    module_name: Option<&str>,
) -> Option<(PathBuf, bool)> {
    if !bundled_declare {
        return None;
    }
    if (byte_code_har || compile_shared) && declared_files_path.is_some() {
        return declared_files_path.map(|path| (path.to_path_buf(), true));
    }
    match (cache_path, module_name) {
        (Some(cache), Some(module)) => Some((cache.join(module), false)),
        _ => None,
    }
}

/// The reference's `/\.(ets|ts)$/` -> `".d.$1"` rewrite, shared by both entry-file branches.
pub(crate) fn declaration_path(source: &str) -> String {
    for suffix in [".ets", ".ts"] {
        if let Some(stem) = source.strip_suffix(suffix) {
            return format!("{stem}.d{suffix}");
        }
    }
    source.to_string()
}

/// `performDeclarationMerging`'s non-`ohExports` entry resolution: `<mergeRoot>/<main>.d.<ext>`.
///
/// `None` is the reference's "main field not found in oh-package.json5, skip declaration
/// merging": an absent `main` and an empty one are the same skip.
pub(crate) fn entry_declaration_file(
    merge_root: &Path,
    package_main: Option<&str>,
) -> Option<PathBuf> {
    let main = package_main.filter(|main| !main.is_empty())?;
    Some(merge_root.join(declaration_path(main)))
}

/// `DeclarationMerger.getCompanionFileName(file, ext)`:
/// `basename(file).replace(/\.d\.(ts|ets)$/, "") + "-declarations" + ext`.
pub(crate) fn companion_file_name(file: &Path, ext: &str) -> String {
    let base = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let stem = base
        .strip_suffix(".d.ts")
        .or_else(|| base.strip_suffix(".d.ets"))
        .unwrap_or(base);
    format!("{stem}-declarations{ext}")
}

/// `DeclarationMerger.getCompanionFilePath(file)`: the same directory, the other declaration
/// dialect (`.d.ets` <-> `.d.ts`) — the file the merger writes for an entity whose own source
/// file used the other dialect.
pub(crate) fn companion_file_path(file: &Path) -> PathBuf {
    let ext = if file.to_string_lossy().ends_with(".d.ets") {
        ".d.ts"
    } else {
        ".d.ets"
    };
    file.parent()
        .unwrap_or(Path::new(""))
        .join(companion_file_name(file, ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gate's outer conjunct is `arkOptions.bundle.bundledDeclare`, which neither build-
    /// profile schema accepts (see the module doc); with it off the reference merges nothing,
    /// whatever else is set. hvolt's CLI passes `compile_har: false`, and a non-HAR module also
    /// has `compileShared` false, so this is the shape every hvolt build has.
    #[test]
    fn gate_stays_closed_without_bundled_declare() {
        let cache = Path::new("/build/cache");
        let declared = Path::new("/build/declared");
        for (byte_code_har, compile_shared) in [(false, false), (true, false), (false, true)] {
            assert_eq!(
                merge_root(
                    false,
                    byte_code_har,
                    compile_shared,
                    Some(declared),
                    Some(cache),
                    Some("entry")
                ),
                None
            );
        }
    }

    /// The branches an open gate could take, and the "Missing required paths, skip declaration
    /// merging" exit between them. `cachePath + moduleName` is the branch a non-HAR project
    /// would land on; it is transcribed so the condition that keeps it shut is checkable.
    #[test]
    fn open_gate_picks_the_branch_the_reference_picks() {
        let cache = Path::new("/build/cache");
        let declared = Path::new("/build/declared");
        assert_eq!(
            merge_root(
                true,
                true,
                false,
                Some(declared),
                Some(cache),
                Some("entry")
            ),
            Some((PathBuf::from("/build/declared"), true))
        );
        assert_eq!(
            merge_root(true, false, true, Some(declared), Some(cache), Some("lib")),
            Some((PathBuf::from("/build/declared"), true))
        );
        assert_eq!(
            merge_root(true, false, false, None, Some(cache), Some("entry")),
            Some((PathBuf::from("/build/cache/entry"), false))
        );
        assert_eq!(
            merge_root(true, false, false, None, Some(cache), None),
            None
        );
        assert_eq!(
            merge_root(true, false, false, None, None, Some("entry")),
            None
        );
    }

    /// `"main": ""` is what a HAP entry module's `oh-package.json5` carries, and the reference
    /// skips there before it reads a single source. This is the second, independent reason the
    /// non-HAR path is shut.
    #[test]
    fn entry_file_comes_from_the_package_main_which_a_hap_leaves_empty() {
        let root = Path::new("/build/cache/entry");
        assert_eq!(entry_declaration_file(root, None), None);
        assert_eq!(entry_declaration_file(root, Some("")), None);
        assert_eq!(
            entry_declaration_file(root, Some("src/main/Index.ets")),
            Some(PathBuf::from("/build/cache/entry/src/main/Index.d.ets"))
        );
        assert_eq!(
            entry_declaration_file(root, Some("src/main/Index.ts")),
            Some(PathBuf::from("/build/cache/entry/src/main/Index.d.ts"))
        );
    }

    /// The companion file keeps the entry's directory and flips the declaration dialect;
    /// `getCompanionFileName` drops a `.d.ts`/`.d.ets` suffix before appending
    /// `-declarations`.
    #[test]
    fn companion_file_flips_the_declaration_dialect() {
        assert_eq!(
            companion_file_name(Path::new("/a/Index.d.ets"), ".d.ts"),
            "Index-declarations.d.ts"
        );
        assert_eq!(
            companion_file_name(Path::new("/a/Index.d.ts"), ".d.ets"),
            "Index-declarations.d.ets"
        );
        // A name that is not a declaration file keeps its whole basename: the reference's
        // `/\.d\.(ts|ets)$/` does not match it.
        assert_eq!(
            companion_file_name(Path::new("a/Index.ets"), ".d.ts"),
            "Index.ets-declarations.d.ts"
        );
        assert_eq!(
            companion_file_path(Path::new("/a/Index.d.ets")),
            PathBuf::from("/a/Index-declarations.d.ts")
        );
        assert_eq!(
            companion_file_path(Path::new("/a/Index.d.ts")),
            PathBuf::from("/a/Index-declarations.d.ets")
        );
    }

    /// `/\.(ets|ts)$/` anchors at the end, so it rewrites a source suffix and nothing else —
    /// including the `.d.ts` case, which the reference also rewrites to `.d.d.ts`.
    #[test]
    fn declaration_suffix_replaces_only_a_source_suffix() {
        assert_eq!(declaration_path("Index.ets"), "Index.d.ets");
        assert_eq!(declaration_path("Index.ts"), "Index.d.ts");
        assert_eq!(declaration_path("Index.d.ts"), "Index.d.d.ts");
        assert_eq!(declaration_path("Index"), "Index");
    }
}
