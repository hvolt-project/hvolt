//! Where a package keeps its sources, in one place.
//!
//! Three layouts are in use in this ecosystem and a project may contain all three at once:
//!
//! · **flat** — the sources sit at the package root (`Index.ets` beside `core/`), which is what
//!   `hvolt.toml [module] entry` describes on its own;
//! · **`ets/`** — one layer below the root, the shape an older SDK export used;
//! · **`src/main/ets/`** — the HarmonyOS module layout, what a `.har` built by DevEco holds.
//!
//! The rule that maps a source file to the record name the device resolves was written out by
//! hand at every call site (91 occurrences of `src/main/ets`, 25 of an `ets/` prefix, spread over
//! eight modules). Each site could spell its own answer correctly and still disagree with the
//! next, which is how a build reports success while the device fails with
//! `cannot find record '&@xmax/sdk/ets/…'`. This module is the only place that answers the
//! question; call sites ask it instead of spelling a path.
//!
//! Two things stay separate on purpose:
//!
//! · the **source side** — where the files are on disk, and how an `entry` is written in
//!   `hvolt.toml` (relative to the package root, with the layout layer allowed as a prefix);
//! · the **device side** — the record name (`<module>/<root>/<path>`) and the `srcEntry` the
//!   module manifest carries (`./ets/<path>`). The device resolves `srcEntry` against the `ets/`
//!   directory of the packed abc, whatever the source layout was, so this layer is fixed.
//!
//! Keeping them apart means a future device-side change touches `src_entry` and nothing else.

use std::path::{Path, PathBuf};

/// The HarmonyOS module source root, as the device reconstructs it.
pub(crate) const SRC_MAIN_ETS: &str = "src/main/ets";

/// A shared package (HSP) keeps its sources one level up from a module's.
pub(crate) const SRC_MAIN: &str = "src/main";

/// The single `ets/` layer an older SDK export used.
pub(crate) const ETS: &str = "ets";

/// Where one package keeps its sources, relative to the package root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    /// Sources at the package root: `oracle entrance` for a flat `hvolt` project.
    Flat,
    /// One `ets/` layer.
    Ets,
    /// `src/main/ets/`, the HarmonyOS module layout.
    SrcMainEts,
}

impl Layout {
    /// The layout a package uses, from its entry declaration and then from its directories.
    ///
    /// The declared entry wins because it is the only unambiguous statement: a package may keep
    /// `Index.ets` at its root *and* own an empty `src/main/ets` (the shape that made this
    /// function necessary — the directory exists, the sources are beside it). A directory only
    /// counts when it actually holds a source file.
    pub(crate) fn detect(pkg_root: &Path, entry: Option<&str>) -> Layout {
        if let Some(entry) = entry {
            let entry = entry.trim_start_matches("./");
            if entry.starts_with(SRC_MAIN_ETS) {
                return Layout::SrcMainEts;
            }
            if let Some(rest) = entry.strip_prefix(SRC_MAIN) {
                // `src/main/Index.ets` is a shared package's root; anything below it is a module's.
                if rest.starts_with("/ets/") || rest == "/ets" {
                    return Layout::SrcMainEts;
                }
                return Layout::SrcMainEts;
            }
            if let Some(rest) = entry.strip_prefix(ETS) {
                if rest.is_empty() || rest.starts_with('/') {
                    return Layout::Ets;
                }
            }
            // A declared entry with no layer prefix names the package root: the declaration
            // settles the question, and a populated `src/main/ets` below it is just one of the
            // package's directories, not the root.
            return Layout::Flat;
        }
        // No declared entry. An entry file at the package root settles it: a package may keep
        // `Index.ets` there while its internals live under `src/main/ets` (`@tencentcloud/
        // foundation` does exactly this), and rooting at `src/main/ets` then loses the entry the
        // device requests (`&@tencentcloud.foundation/Index&`).
        if has_root_entry(pkg_root) {
            return Layout::Flat;
        }
        for (layout, dir) in [(Layout::SrcMainEts, SRC_MAIN_ETS), (Layout::Ets, ETS)] {
            if holds_sources(&pkg_root.join(dir)) {
                return layout;
            }
        }
        Layout::Flat
    }

    /// The layer this layout inserts between the package root and a source file.
    ///
    /// Empty for [`Layout::Flat`], which is what makes a flat package addressable by its own
    /// paths with no prefix to explain.
    pub(crate) fn layer(self) -> &'static str {
        match self {
            Layout::Flat => "",
            Layout::Ets => ETS,
            Layout::SrcMainEts => SRC_MAIN_ETS,
        }
    }

    /// The directory a package's sources live in.
    pub(crate) fn source_root(self, pkg_root: &Path) -> PathBuf {
        let layer = self.layer();
        let joined = if layer.is_empty() {
            pkg_root.to_path_buf()
        } else {
            pkg_root.join(layer)
        };
        normalize(&joined)
    }

    /// A source path relative to the source root, with the layout layer removed.
    ///
    /// `entry` may be written with or without the layer (`Index.ets`, `ets/Index.ets`,
    /// `src/main/ets/Index.ets`); all three answer the same thing, which is what lets a project
    /// migrate between layouts without rewriting its configuration.
    pub(crate) fn relative_source(self, entry: &str) -> String {
        let entry = entry.trim_start_matches("./").replace('\\', "/");
        let layer = self.layer();
        if !layer.is_empty() {
            if let Some(rest) = entry.strip_prefix(layer) {
                return rest.trim_start_matches('/').to_string();
            }
            // The short name of the same layer: under `src/main/ets` an entry written as
            // `ets/Index.ets` names the same file, and a project that migrated layouts keeps
            // writing it that way.
            if layer.ends_with(ETS) {
                if let Some(rest) = entry.strip_prefix(ETS) {
                    if rest.is_empty() || rest.starts_with('/') {
                        return rest.trim_start_matches('/').to_string();
                    }
                }
            }
        }
        // `src/main` names a shared package's root; a module's entry is still below `ets/`.
        if let Some(rest) = entry.strip_prefix(SRC_MAIN) {
            if let Some(rest) = rest.strip_prefix("/ets") {
                return rest.trim_start_matches('/').to_string();
            }
        }
        entry
    }

    /// The `srcEntry` a module manifest carries for its ability.
    ///
    /// The device resolves this against the packed `ets/` directory, so the device-side layer is
    /// always `ets/` and never the source layout. `relative` is what [`Layout::relative_source`]
    /// answered.
    pub(crate) fn src_entry(self, relative: &str) -> String {
        let relative = relative.trim_start_matches("./");
        format!("./{ETS}/{relative}")
    }
}

/// Drops `.` and resolves `..` components so keys and lookups compare equal.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether the package root carries the entry file itself.
///
/// The names a package entry may take at its own root. Declarations (`index.d.ets`) count too:
/// a package that ships types beside an implementation entry still roots at the package root.
fn has_root_entry(pkg_root: &Path) -> bool {
    ["Index.ets", "index.ets", "Index.d.ets", "index.d.ets"]
        .iter()
        .any(|name| pkg_root.join(name).is_file())
}

/// Whether a directory holds at least one source file anywhere below it.
///
/// An empty `src/main/ets` must not be taken for a source root: a package that keeps its sources
/// at the root may still carry that directory from an older export, and rooting there names an
/// entry that does not exist.
fn holds_sources(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if holds_sources(&path) {
                return true;
            }
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.ends_with(".ets") || name.ends_with(".ts") {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hvolt-layout-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn touch(dir: &Path, rel: &str) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, "export {};\n").expect("write");
    }

    /// A flat package: the entry is at the root, and no prefix is involved anywhere.
    #[test]
    fn flat_root_needs_no_layer() {
        let dir = scratch("flat");
        touch(&dir, "Index.ets");
        touch(&dir, "core/XmaxClient.ets");
        assert_eq!(Layout::detect(&dir, None), Layout::Flat);
        assert_eq!(Layout::Flat.layer(), "");
        assert_eq!(Layout::Flat.source_root(&dir), dir);
        assert_eq!(Layout::Flat.relative_source("Index.ets"), "Index.ets");
        assert_eq!(Layout::Flat.src_entry("Index.ets"), "./ets/Index.ets");
    }

    /// An empty `src/main/ets` beside a root-level entry is not a source root.
    #[test]
    fn empty_src_main_ets_is_not_a_root() {
        let dir = scratch("empty-src-main");
        touch(&dir, "Index.ets");
        std::fs::create_dir_all(dir.join("src/main/ets")).expect("empty dir");
        assert_eq!(Layout::detect(&dir, None), Layout::Flat);
        // The declared entry settles it either way.
        assert_eq!(
            Layout::detect(&dir, Some("Index.ets")),
            Layout::Flat,
            "a root-level entry must not be read as living under src/main/ets"
        );
    }

    /// The `ets/` layer an older export used.
    #[test]
    fn ets_layer_is_recognised_from_the_entry_and_from_the_directory() {
        let dir = scratch("ets-layer");
        touch(&dir, "ets/Index.ets");
        assert_eq!(Layout::detect(&dir, None), Layout::Ets);
        assert_eq!(Layout::detect(&dir, Some("ets/Index.ets")), Layout::Ets);
        assert_eq!(Layout::Ets.relative_source("ets/Index.ets"), "Index.ets");
        assert_eq!(Layout::Ets.src_entry("Index.ets"), "./ets/Index.ets");
    }

    /// The HarmonyOS module layout.
    #[test]
    fn src_main_ets_is_recognised_from_the_entry_and_from_the_directory() {
        let dir = scratch("src-main-ets");
        touch(&dir, "src/main/ets/Index.ets");
        assert_eq!(Layout::detect(&dir, None), Layout::SrcMainEts);
        assert_eq!(
            Layout::detect(&dir, Some("src/main/ets/Index.ets")),
            Layout::SrcMainEts
        );
        assert_eq!(
            Layout::SrcMainEts.relative_source("src/main/ets/Index.ets"),
            "Index.ets"
        );
        assert_eq!(
            Layout::SrcMainEts.src_entry("Index.ets"),
            "./ets/Index.ets",
            "the device always reads srcEntry against the packed ets/ directory"
        );
    }

    /// Every way of writing the entry that names this layout answers the same relative path.
    ///
    /// A spelling that names a *different* layout is left alone: in a flat package `ets/` may be
    /// an ordinary directory, so stripping it there would corrupt a real path.
    #[test]
    fn entry_spellings_normalise_to_one_relative_path() {
        for (layout, written) in [
            (Layout::Flat, ["Index.ets", "./Index.ets"].as_slice()),
            (
                Layout::Ets,
                ["Index.ets", "./Index.ets", "ets/Index.ets"].as_slice(),
            ),
            (
                Layout::SrcMainEts,
                [
                    "Index.ets",
                    "./Index.ets",
                    "ets/Index.ets",
                    "src/main/ets/Index.ets",
                ]
                .as_slice(),
            ),
        ] {
            for spelling in written {
                assert_eq!(
                    layout.relative_source(spelling),
                    "Index.ets",
                    "{layout:?} reading {spelling}"
                );
            }
        }
        assert_eq!(
            Layout::Flat.relative_source("ets/Index.ets"),
            "ets/Index.ets",
            "a flat package may own a directory called ets"
        );
    }

    /// A package with its entry at the root and its internals under `src/main/ets`, declared
    /// without an entry: the entry file itself decides the root.
    #[test]
    fn root_entry_file_settles_the_root_without_a_declaration() {
        let dir = scratch("root-entry-no-decl");
        touch(&dir, "Index.ets");
        touch(&dir, "src/main/ets/authentation/CredentialCache.ets");
        assert_eq!(
            Layout::detect(&dir, None),
            Layout::Flat,
            "the device requests `&pkg/Index&`; rooting at src/main/ets loses that entry"
        );
        assert_eq!(Layout::Flat.source_root(&dir), dir);
    }

    /// The HarmonyOS layout with no entry at the root: `src/main/ets` is the root.
    #[test]
    fn src_main_ets_root_when_no_root_entry_exists() {
        let dir = scratch("src-main-no-root-entry");
        touch(&dir, "src/main/ets/Index.ets");
        assert_eq!(Layout::detect(&dir, None), Layout::SrcMainEts);
    }

    /// A package whose entry sits at the root while its sources live under `src/main/ets`.
    #[test]
    fn root_entry_beside_real_sources_keeps_the_declared_root() {
        let dir = scratch("root-entry-real-src");
        touch(&dir, "Index.ets");
        touch(&dir, "src/main/ets/internal/Thing.ets");
        assert_eq!(
            Layout::detect(&dir, Some("Index.ets")),
            Layout::Flat,
            "the declared entry names the root; a populated src/main/ets is one of its directories"
        );
    }
}
