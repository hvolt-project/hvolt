//! The corpus: the same `.ts` walk as `aim::roundtrip`, plus the narrowing switch that makes
//! one failing fixture cheap to work on.

use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::only;
use super::record::Walked;
use super::walk_aim::AimWalk;
use super::walk_src::SrcWalk;
use crate::build::lower::ets2aim::frontend::legacy as frontend;

// ---------------------------------------------------------------------------
// The corpus and one fixture's two walks
// ---------------------------------------------------------------------------

/// The fixture a path belongs to: `fixtures/<name>/...` -> `<name>`.
pub(super) fn fixture_of(path: &Path) -> String {
    path.components()
        .nth(1)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Every `.ts` under `fixtures/`, paired with the fixture it came from.
///
/// Identical to `aim::roundtrip`'s walk so both gates read the same corpus; `roundtrip` keeps
/// its copy private, and a gate that read a different set of files would silently stop
/// covering what the old one covered.
pub(super) fn ts_corpus() -> Vec<(String, PathBuf)> {
    pub(super) fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
            // self-referential `project/project` / `golden/golden` links, and following one
            // walks the same files again until the path limit (1541 entries for 1381 files).
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "ts") {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    let only = only();
    paths
        .into_iter()
        .filter(|path| match &only {
            Some(needle) => path.to_string_lossy().contains(needle.as_str()),
            None => true,
        })
        .map(|path| (fixture_of(&path), path))
        .collect()
}

/// One fixture, lowered and walked both ways.
pub(super) struct Case {
    pub(super) fixture: String,
    pub(super) file: String,
    /// The file's text, kept so a report can point at the spelling a record came from.
    pub(super) source: String,
    pub(super) aim: Walked,
    pub(super) src: Walked,
}

/// Lower one source and walk it both ways; `None` when `oxc_parser` rejects it.
///
/// A rejected file is not a fact about AIM: `aim::roundtrip` skips the same set, and the
/// corpus has none today (the `skipped` count every report prints is 0).
pub(super) fn case_of(fixture: &str, file: &str, source: &str) -> Option<Case> {
    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return None;
    }
    let ctx = frontend::LowerCtx::new(source);
    let aim_file = frontend::lower_program(&ctx, &parsed.program);
    Some(Case {
        fixture: fixture.to_string(),
        file: file.to_string(),
        aim: AimWalk::new(source).walk(&aim_file),
        src: SrcWalk::new(source).walk(&parsed.program),
        source: source.to_string(),
    })
}

/// Lower every parseable fixture, then walk AIM and the oxc AST.
pub(super) fn collect() -> (Vec<Case>, usize) {
    let corpus = ts_corpus();
    let mut cases = Vec::new();
    let mut skipped = 0usize;
    for (fixture, path) in &corpus {
        let source = fs::read_to_string(path).expect("read .ts");
        match case_of(fixture, &path.display().to_string(), &source) {
            Some(case) => cases.push(case),
            None => skipped += 1,
        }
    }
    (cases, skipped)
}
