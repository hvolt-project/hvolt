// teekit: inventory of the SDK's TEE-side build tree (NAT-05).
//
// `native/build/teekit` is the kit the reference SDK uses to build a trusted application:
// CMake/Make toolchain files, TA linker scripts, the manifest/signature scripts, config
// profiles and the TA demo. This module only lists what is there — it never invokes
// cmake/mk, never signs a TA and never writes into the SDK.

use std::path::Path;

use serde_json::{json, Value};

/// The subdirectories the matrix names for `native/build/teekit`.
pub(crate) const DIRS: &[&str] = &[
    "cmake",
    "cmake_ide",
    "ld",
    "mk",
    "script",
    "tools",
    "TA_demo",
    "config",
    "thirdparty",
];

/// The toolchain/linker/signature files a TEE build needs; a missing one is the difference
/// between "the kit is there" and "the kit is usable".
pub(crate) const KEY_FILES: &[&str] = &[
    "cmake/aarch64_toolchain.cmake",
    "cmake/arm_toolchain.cmake",
    "cmake/llvm_toolchain.cmake",
    "cmake/common.cmake",
    "cmake/common_flags.cmake",
    "cmake_ide/common.cmake",
    "cmake_ide/common_flags.cmake",
    "mk/common.mk",
    "mk/common_flags.mk",
    "mk/common_llvm.mk",
    "ld/ta_link.ld",
    "ld/ta_link_64.ld",
    "config/config_ta_public.ini",
    "config/ta_sign_algo_config.ini",
    "script/manifest.py",
    "script/headers_check.txt",
    "TA_demo/CMakeLists.txt",
    "TA_demo/build_ta.sh",
    "TA_demo/Makefile",
];

/// One present subdirectory and how many files it carries (recursive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dir {
    pub(crate) name: String,
    pub(crate) files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TeekitInventory {
    pub(crate) root: String,
    pub(crate) dirs: Vec<Dir>,
    pub(crate) missing: Vec<String>,
    pub(crate) key_files: Vec<String>,
}

impl TeekitInventory {
    pub(crate) fn data(&self) -> Value {
        json!({
            "root": self.root,
            "dirs": self.dirs.iter().map(|dir| json!({
                "name": dir.name,
                "files": dir.files,
            })).collect::<Vec<_>>(),
            "missing": self.missing,
            "key_files": self.key_files,
        })
    }
}

/// List `native/build/teekit`; `None` means the SDK does not ship the TEE kit at all.
pub(crate) fn probe(native: &Path) -> Option<TeekitInventory> {
    let root = native.join("build").join("teekit");
    if !root.is_dir() {
        return None;
    }
    let mut dirs = Vec::new();
    let mut missing = Vec::new();
    for name in DIRS {
        let path = root.join(name);
        if path.is_dir() {
            dirs.push(Dir {
                name: (*name).to_string(),
                files: count_files(&path),
            });
        } else {
            missing.push((*name).to_string());
        }
    }
    let key_files: Vec<String> = KEY_FILES
        .iter()
        .filter(|file| root.join(file).is_file())
        .map(|file| (*file).to_string())
        .collect();
    Some(TeekitInventory {
        root: root.display().to_string(),
        dirs,
        missing,
        key_files,
    })
}

fn count_files(dir: &Path) -> usize {
    let mut count = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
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
            count += count_files(&path);
        } else if kind.is_file() {
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(tag: &str) -> PathBuf {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let path = base.join(format!("native-teekit-tests/{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch");
        path
    }

    fn sdk_native() -> Option<PathBuf> {
        let root = crate::sdk::manage::sdk_root()?;
        let native = crate::sdk::manage::component_root(&root, "native");
        native.is_dir().then_some(native)
    }

    #[test]
    fn probe_reports_dirs_missing_and_key_files() {
        let root = scratch("inventory");
        let teekit = root.join("build").join("teekit");
        std::fs::create_dir_all(teekit.join("cmake")).expect("cmake");
        std::fs::create_dir_all(teekit.join("ld")).expect("ld");
        std::fs::write(
            teekit.join("cmake/aarch64_toolchain.cmake"),
            b"# toolchain\n",
        )
        .expect("toolchain");
        std::fs::write(teekit.join("ld/ta_link.ld"), b"/* link */\n").expect("linker script");
        let inventory = probe(&root).expect("teekit present");
        let names: Vec<&str> = inventory.dirs.iter().map(|dir| dir.name.as_str()).collect();
        assert_eq!(names, ["cmake", "ld"]);
        assert_eq!(inventory.dirs[0].files, 1);
        assert!(inventory.missing.contains(&"mk".to_string()));
        assert_eq!(
            inventory.key_files,
            [
                "cmake/aarch64_toolchain.cmake".to_string(),
                "ld/ta_link.ld".to_string()
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn absent_tree_probes_to_none() {
        let root = scratch("absent");
        assert!(probe(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_sdk_ships_the_whole_teekit_tree() {
        let Some(native) = sdk_native() else {
            return;
        };
        let Some(inventory) = probe(&native) else {
            return;
        };
        assert_eq!(inventory.dirs.len(), DIRS.len(), "{:?}", inventory.missing);
        assert!(
            inventory.missing.is_empty(),
            "missing dirs: {:?}",
            inventory.missing
        );
        assert!(
            inventory.key_files.len() >= KEY_FILES.len() - 2,
            "key files: {:?}",
            inventory.key_files
        );
        let total: usize = inventory.dirs.iter().map(|dir| dir.files).sum();
        assert!(total > 20, "teekit tree is nearly empty: {total} files");
    }
}
