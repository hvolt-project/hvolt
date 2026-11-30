//! The AIM round-trip gate: a source file, lowered to AIM and printed back, must produce
//! byte-identical output to lowering nothing at all.
//!
//! **Input scope.** `.ets` files carry ArkTS syntax (`struct`, `@Builder`, decorators) that
//! `oxc_parser` cannot parse, so they cannot be the input here — AIM's `ets2aim` sits
//! *after* `ets_transpile`, whose output is TypeScript. This gate therefore runs on the
//! `.ts` corpus under `fixtures/*/src/`; once `ets2aim` is wired into the pipeline the same
//! comparison runs on the transpiled output of every fixture instead (see `ADR-aim.md` §8).

#![cfg(test)]

use crate::aim::backend;
use crate::aim::frontend;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::build::lower::ets_output;
use std::fs;
use std::path::{Path, PathBuf};

/// The fixture a path belongs to: `fixtures/<name>/...` -> `<name>`.
fn fixture_of(path: &Path) -> String {
    path.components()
        .nth(1)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Every `.ts` under `fixtures/`, paired with the fixture it came from.
///
/// This walks `actual.ts`, `actual/`, `golden.ts` and `golden/` alike: the reference
/// outputs are ordinary TypeScript and round-trip just as well, and including them means
/// no input is silently skipped. One fixture can therefore contribute several files, so
/// the report counts *fixtures* with a difference, not files.
fn ts_corpus() -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "ts") {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|path| (fixture_of(&path), path))
        .collect()
}

/// Report every difference in one run instead of panicking on the first one.
///
/// A single failing assert names one fixture per run, which is the wrong shape for fixing
/// a whole node family at a time. This collects all of them, collapses repetition down to
/// one line per fixture, and shows the first differing line of each.
#[test]
fn aim_roundtrip_ts_corpus() {
    let corpus = ts_corpus();
    assert!(!corpus.is_empty(), "no .ts input under fixtures/");

    let mut checked = 0usize;
    let mut skipped = 0usize;
    let mut failures: Vec<(String, String, String)> = Vec::new();

    for (fixture, path) in &corpus {
        let source = fs::read_to_string(path).expect("read .ts");

        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, &source, SourceType::ts()).parse();
        if parsed.panicked || !parsed.errors.is_empty() {
            skipped += 1;
            continue;
        }

        let before = ets_output::without_new_type_arguments(&ets_output::print_for_comparison(
            &parsed.program,
        ));

        let ctx = frontend::LowerCtx::new(&source);
        let aim_file = frontend::lower_program(&ctx, &parsed.program);

        let out_alloc = Allocator::default();
        let printed = backend::print_program(&out_alloc, &aim_file);
        let after =
            ets_output::without_new_type_arguments(&ets_output::print_for_comparison(&printed));

        if before != after {
            let first_diff = before
                .lines()
                .zip(after.lines())
                .find(|(a, b)| a != b)
                .map(|(a, b)| format!("  want {a:?}\n  got  {b:?}"))
                .unwrap_or_else(|| "  (same prefix, different length)".to_string());
            failures.push((fixture.clone(), path.display().to_string(), first_diff));
        }
        checked += 1;
    }

    let mut seen = std::collections::BTreeSet::new();
    let mut unique: Vec<&(String, String, String)> = Vec::new();
    for failure in &failures {
        if seen.insert(failure.0.clone()) {
            unique.push(failure);
        }
    }

    println!(
        "checked {checked} .ts files from {} fixtures, skipped {skipped} (parse errors)",
        corpus.len()
    );
    println!(
        "{} file(s) differ, across {} fixture(s)",
        failures.len(),
        unique.len()
    );
    for (fixture, file, diff) in &unique {
        println!("\n--- {fixture}\n  {file}\n{diff}");
    }

    assert!(checked > 0, "no .ts file was checked");
    assert!(
        failures.is_empty(),
        "{} fixture(s) do not round-trip through AIM",
        unique.len()
    );
}
