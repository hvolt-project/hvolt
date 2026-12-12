// res_pack: assemble the standalone resource package (`.res`) from the project's EntryCard
// tree.
//
// Replaces `java -jar app_packing_tool.jar --mode res` (the reference's `res_packager.cpp`).
// The container is a zip whose entries are the card-snapshot directory itself:
//
//   EntryCard/<module>/base/snapshot/<name>.png
//
// The reference's res mode validates that `--entrycard-path` is a directory named `EntryCard`
// and stores the tree under that same top-level name; its default zip method is STORED, so
// nothing in the package is deflated. What it does not do: consume `--pack-info-path` beyond
// validating the name (the file is never added), and it never deflates.
//
// The trigger is the reference build's own: hvigor's `needPackRes` is
// `existsSync(<project>/EntryCard) && isDirectory` (`base-pack-app-task.js`), and it hands the
// produced `pack.res` to the App packer as `--pack-res-path`. hvolt uses the same directory.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The project-root directory hvigor treats as the card-snapshot input.
pub const ENTRY_CARD_DIR: &str = "EntryCard";

/// The resource package name the App container carries at its root.
pub const PACK_RES: &str = "pack.res";

/// Build the resource package at `out` from `entry_card`.
pub fn pack(entry_card: &Path, out: &Path) -> Result<(), String> {
    if !entry_card.is_dir() {
        return Err(format!(
            "{}: not a directory — the resource package is built from \
             the project's {ENTRY_CARD_DIR}/ tree",
            entry_card.display()
        ));
    }
    let name = entry_card
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    if name != ENTRY_CARD_DIR {
        return Err(format!(
            "{}: the level-1 directory must be named {ENTRY_CARD_DIR}, got {name}",
            entry_card.display()
        ));
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    collect_files(entry_card, ENTRY_CARD_DIR, &mut files)?;

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    // The reference's res mode never changes the wrapper's default: STORED, no deflate.
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o644);
    for (entry, path) in &files {
        let body = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        writer
            .start_file(entry.as_str(), options)
            .map_err(|e| format!("zip entry {entry}: {e}"))?;
        writer
            .write_all(&body)
            .map_err(|e| format!("write {entry}: {e}"))?;
    }
    writer.finish().map_err(|e| format!("finish: {e}"))?;
    Ok(())
}

/// Collect every file under `dir`, depth first in name order, with its zip entry name.
fn collect_files(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let entry = format!("{prefix}/{name}");
        if path.is_dir() {
            collect_files(&path, &entry, out)?;
        } else {
            out.push((entry, path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-res-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    /// The package stores the card tree under its own top-level name, with every entry STORED.
    #[test]
    fn the_resource_package_keeps_the_entry_card_tree_stored() {
        let root = scratch("tree");
        let entry_card = root.join(ENTRY_CARD_DIR);
        std::fs::create_dir_all(entry_card.join("entry2/base/snapshot")).unwrap();
        std::fs::write(
            entry_card.join("entry2/base/snapshot/pic.png"),
            b"png-bytes",
        )
        .unwrap();
        let out = root.join(PACK_RES);
        pack(&entry_card, &out).expect("pack");

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        assert_eq!(archive.len(), 1);
        let entry = archive
            .by_name("EntryCard/entry2/base/snapshot/pic.png")
            .unwrap();
        assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
        drop(entry);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A directory whose name is not `EntryCard` is refused by name, not silently accepted.
    #[test]
    fn a_misnamed_snapshot_directory_is_refused() {
        let root = scratch("name");
        let wrong = root.join("Cards");
        std::fs::create_dir_all(&wrong).unwrap();
        let error = pack(&wrong, &root.join(PACK_RES)).unwrap_err();
        assert!(error.contains("EntryCard"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }
}
