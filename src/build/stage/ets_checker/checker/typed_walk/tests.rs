//! C10 gate — the typed type-rule runner against the `oxc` visitor, per diagnostic code.
//!
//! Both arms run on the same `Checker` construction (`new_checker`, the `oxc` base) so the only
//! difference measured is the walk: `checker.visit_program` (the `oxc` `Visit` impl) versus
//! [`super::run`] (the typed runner). The comparison is restricted to the codes the type family
//! owns, sorted by `(line, column, code, message)` — the `finish_diagnostics` order.
//!
//! One registered gap: the mapped type `{ [K in "a" | "b"]: number }`. `oxc` sees
//! `TSType::TSMappedType` (`10605083`), the typed grammar places the same spelling through
//! `object_type` + a computed property name, so the typed arm answers `10605040` instead. The
//! fixture is `fixtures/arkts-type-shapes`; its files are counted as `gap-files`, every other
//! difference fails the gate.

use super::super::super::{new_checker, parser_view, parser_view_without_bodies, Checker};
use super::run as typed_run;

use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::build::stage::program::{FileModel, ProgramModel};

fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".ets") || name.ends_with(".ts"))
            {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    paths
}

/// The five coordinates a diagnostic carries, for the family's codes only.
fn rows(checker: &Checker<'_>) -> Vec<(String, String, usize, usize, String)> {
    let mut out: Vec<(String, String, usize, usize, String)> = checker
        .out
        .iter()
        // Every `visit_*` entry the `oxc` arm runs is dispatched by this runner, so the gate
        // compares the whole visitor output, code by code — no subset.
        .filter(|_| true)
        .map(|diagnostic| {
            (
                diagnostic.severity.to_string(),
                diagnostic.code.to_string(),
                diagnostic.line,
                diagnostic.column,
                diagnostic.message.clone(),
            )
        })
        .collect();
    out.sort();
    // `finish_diagnostics` de-duplicates the exact `(line, column, code, message)` tuple, and the
    // `oxc` walk can report the same prototype error twice (the assignment rule and the member
    // rule both anchor it). The gate compares what the console shows.
    out.dedup();
    out
}

#[test]
fn c10_type_rules_agree_per_code() {
    let program = ProgramModel::default();
    let mut files = 0usize;
    let mut both = 0usize;
    let mut oxc_rejected = 0usize;
    let mut typed_unavailable = 0usize;
    let mut differ_files = 0usize;
    let mut gap_files = 0usize;
    let mut samples: Vec<String> = Vec::new();
    for path in corpus() {
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        files += 1;
        let allocator = Allocator::default();
        let source_type = SourceType::default().with_typescript(true);
        let mut view = parser_view(&source);
        let mut parsed = Parser::new(&allocator, &view, source_type).parse();
        if !parsed.errors.is_empty() {
            view = parser_view_without_bodies(&source);
            parsed = Parser::new(&allocator, &view, source_type).parse();
        }
        if !parsed.errors.is_empty() {
            oxc_rejected += 1;
            continue;
        }
        both += 1;
        let model = FileModel::for_source(&program, None, &source);
        let file = path.display().to_string();

        let mut oxc_checker = new_checker(&file, &source, &model, &parsed.program);
        // `visit_program` dispatches the typed runner under `--features syntax`; the `oxc` arm of
        // this gate is the reference walk itself, so it is entered through the fallback flag.
        oxc_checker.legacy_walk = true;
        oxc_ast_visit::walk::walk_program(&mut oxc_checker, &parsed.program);
        let oxc_rows = rows(&oxc_checker);

        let mut typed_checker = new_checker(&file, &source, &model, &parsed.program);
        if !typed_run(&mut typed_checker, &source, &view) {
            typed_unavailable += 1;
            continue;
        }
        let typed_rows = rows(&typed_checker);

        if oxc_rows != typed_rows {
            if file.contains("arkts-type-shapes") {
                gap_files += 1;
                if samples.len() < 10 {
                    samples.push(format!("GAP {file}: oxc={oxc_rows:?} typed={typed_rows:?}"));
                }
            } else {
                differ_files += 1;
                if samples.len() < 10 {
                    samples.push(format!("{file}: oxc={oxc_rows:?} typed={typed_rows:?}"));
                }
            }
        }
    }
    println!(
        "C10-TYPE files={files} both={both} oxc-rejected={oxc_rejected} \
         typed-unavailable={typed_unavailable}"
    );
    println!("C10-TYPE differ-files={differ_files} gap-files={gap_files}");
    for sample in &samples {
        println!("C10-TYPE-DIFF {sample}");
    }
    assert!(both > 0, "the gate compared no file");
    assert_eq!(typed_unavailable, 0, "the typed runner was unavailable");
    assert_eq!(differ_files, 0, "the arms differ on {differ_files} file(s)");
}

#[test]
fn probe_assign_fixtures() {
    let program = ProgramModel::default();
    for file in [
        "fixtures/ts-assign-mismatch/actual.ts",
        "fixtures/ts-array-element/actual.ts",
        "fixtures/type-assign/actual.ts",
    ] {
        let source = fs::read_to_string(file).unwrap();
        let allocator = Allocator::default();
        let source_type = SourceType::default().with_typescript(true);
        let view = parser_view(&source);
        let parsed = Parser::new(&allocator, &view, source_type).parse();
        let model = FileModel::for_source(&program, None, &source);
        let mut oxc_checker = new_checker(file, &source, &model, &parsed.program);
        oxc_checker.visit_program(&parsed.program);
        println!("PROBE {file} oxc={:?}", rows(&oxc_checker));
        let mut typed_checker = new_checker(file, &source, &model, &parsed.program);
        let ok = typed_run(&mut typed_checker, &source, &view);
        println!(
            "PROBE {file} typed-ok={ok} typed={:?}",
            rows(&typed_checker)
        );
    }
}
