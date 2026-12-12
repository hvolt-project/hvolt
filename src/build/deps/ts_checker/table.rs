//! The two SDK documents the since/syscap rules read, and where they come from.
//!
//! Neither document is hvolt's: `sdkApiVersionMap.json` and `api-white-list.json` ship with the
//! HMS SDK and the reference's linter reads them from the same places
//! (`ts-checker-hooks/since-checker.js` uses `path.join(__dirname, 'sdkApiVersionMap.json')`;
//! `SyscapChecker.js` resolves `api/device-define/api-white-list.json` from its own directory).
//! hvolt reads them from the installed SDK and keeps no second copy: a different SDK changes the
//! answers, as it should.
//!
//! Two things degrade instead of failing a build. An SDK without `sdkApiVersionMap.json` (older
//! than the API-level-to-HarmonyOS table) falls back to [`super::since::VersionMap::embedded`],
//! the table the installed SDK shipped when this port was written. An SDK whose white list is
//! absent or `[]` — which is what the installed one ships — has no syscap rules to apply, so the
//! syscap half stays silent rather than guessing.
//!
//! `HVOLT_TS_CHECKER_DATA` points both lookups at a directory holding the two documents, in the
//! shape `project::fetch` gives `HVOLT_DEP_FETCH_CACHE`: the seam a test or a demo uses to place
//! its own tables without touching the installed SDK.

use std::path::{Path, PathBuf};

use super::since::VersionMap;
use super::syscap::WhiteList;

/// Environment variable naming a directory with `sdkApiVersionMap.json` and
/// `api-white-list.json`.
pub(crate) const DATA_DIR_ENV: &str = "HVOLT_TS_CHECKER_DATA";

/// The documents, loaded once per build.
pub(crate) struct Tables {
    pub(crate) since: VersionMap,
    pub(crate) whitelist: WhiteList,
    /// Where each document came from, for the build's own reporting.
    pub(crate) since_source: PathBuf,
    pub(crate) whitelist_source: PathBuf,
    /// Whether the since table is the embedded snapshot rather than the SDK's document.
    #[allow(dead_code)] // reported once the build prints where its tables came from.
    pub(crate) since_embedded: bool,
    /// Whether the SDK carries no white list (or an empty one).
    pub(crate) whitelist_empty: bool,
}

/// The HMS component tree beside the OpenHarmony platform tree.
///
/// `sdk_facts::platform_root` resolves the platform tree from whichever root a caller holds
/// (`.../default/openharmony`, `.../default`, or the store itself); the HMS tree is the sibling
/// `hms` directory of that platform tree, or a `hms/` directory of the root.
pub(crate) fn hms_root(sdk_root: &Path) -> Option<PathBuf> {
    let platform = super::super::sdk_facts::platform_root(sdk_root);
    let candidates = [
        platform.parent().map(|parent| parent.join("hms")),
        Some(sdk_root.join("hms")),
        Some(sdk_root.join("default/hms")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|candidate| candidate.join("ets").is_dir())
}

/// Load both documents for the SDK at `sdk_root`.
pub(crate) fn load(sdk_root: &Path) -> Tables {
    let override_dir = std::env::var(DATA_DIR_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let hms = hms_root(sdk_root);

    let since_path = override_dir
        .as_ref()
        .map(|dir| dir.join("sdkApiVersionMap.json"))
        .filter(|path| path.is_file())
        .or_else(|| {
            hms.as_ref()
                .map(|hms| hms.join("ets/build-tools/ts-checker-hooks/sdkApiVersionMap.json"))
                .filter(|path| path.is_file())
        });
    let (since, since_source, since_embedded) = match since_path.as_deref() {
        Some(path) => match VersionMap::load(path) {
            Ok(map) => (map, path.to_path_buf(), false),
            Err(_) => (
                VersionMap::embedded(),
                PathBuf::from("<embedded sdkApiVersionMap.json>"),
                true,
            ),
        },
        None => (
            VersionMap::embedded(),
            PathBuf::from("<embedded sdkApiVersionMap.json>"),
            true,
        ),
    };

    let whitelist_path = override_dir
        .as_ref()
        .map(|dir| dir.join("api-white-list.json"))
        .filter(|path| path.is_file())
        .or_else(|| {
            hms.as_ref()
                .map(|hms| hms.join("ets/api/device-define/api-white-list.json"))
                .filter(|path| path.is_file())
        });
    let (whitelist, whitelist_source) = match whitelist_path.as_deref() {
        Some(path) => match WhiteList::load(path) {
            Ok(table) => (table, path.to_path_buf()),
            Err(_) => (WhiteList::default(), path.to_path_buf()),
        },
        None => (
            WhiteList::default(),
            PathBuf::from("<no api-white-list.json in this SDK>"),
        ),
    };
    let whitelist_empty = whitelist.len() == 0;

    Tables {
        since,
        whitelist,
        since_source,
        whitelist_source,
        since_embedded,
        whitelist_empty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hms_tree_is_the_sibling_of_the_platform_tree() {
        let root = std::env::temp_dir().join(format!("hvolt-hms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("default/openharmony/ets")).unwrap();
        std::fs::create_dir_all(root.join("default/hms/ets")).unwrap();
        assert_eq!(hms_root(&root), Some(root.join("default/hms")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Without the documents the tables still answer: the since table falls back to the shipped
    /// snapshot and the white list stays empty (a silent rule, not a failure).
    #[test]
    fn a_missing_sdk_data_dir_degrades_instead_of_failing() {
        let root = std::env::temp_dir().join(format!("hvolt-nosdk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let tables = load(&root);
        assert!(tables.since_embedded);
        assert!(tables.whitelist_empty);
        assert_eq!(tables.since.len(), 14);
        let _ = std::fs::remove_dir_all(&root);
    }
}
