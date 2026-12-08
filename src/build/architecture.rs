//! Structural invariants, checked mechanically.
//!
//! The refactor's value is not only that the output matches the reference today, but that the
//! shape that makes it match cannot quietly come apart. From D11-6c-2 on the invariants are the
//! **reversed** ones (`D11-DESIGN.md` §4.2 C6): the write path prints nothing -- the staging
//! keeps the staged tree in memory and the writer takes the nodes. D11-7b then deleted the last
//! printer: the front end lays statements out as text it produced, and no module parses text it
//! just wrote back into a tree of its own.

#![cfg(test)]

use std::path::{Path, PathBuf};

/// Every Rust source file under `src/`.
fn sources() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                out.push(path);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    walk(&root, &mut out);
    out
}

/// The path of a source file relative to `src/`, with forward slashes.
fn relative(path: &Path) -> String {
    path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The source of one file, relative to `src/`.
fn read(rel: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(rel);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// Whether a needle appears on a non-comment line.
///
/// A doc comment may name a retired function to explain it (`aim::gate` does), and naming it in
/// prose is not reaching for it: only code counts.
fn code_contains(text: &str, needle: &str) -> bool {
    code_count(text, needle) > 0
}

/// How many non-comment lines carry `needle`.
fn code_count(text: &str, needle: &str) -> usize {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !(trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*'))
                && line.contains(needle)
        })
        .count()
}

/// The write path prints nothing.
///
/// The assembly stages files into the direct map and the writer (`program_emit`) takes the
/// nodes; no module that stages, writes or lowers into the byte-code writer may reach for a
/// code generator, and the staging/writer/compile modules may not name the retired printer.
///
/// This is `the_printer_is_configured_in_one_place` reversed (`D11-DESIGN.md` §4.2 C6): the old
/// gate required the code generator to be configured in exactly one place; from D11-6c-2 the
/// printer must not be configured anywhere, and D11-7b deleted `ets_output.rs` with the rest of
/// the retired front end.
#[test]
fn the_write_path_has_no_printer() {
    let mut offenders: Vec<String> = Vec::new();
    for path in sources() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rel = relative(&path);
        // Split so this file does not match itself.
        let marker = concat!("ox", "c_codegen");
        if code_contains(&text, marker) {
            offenders.push(format!(
                "{rel}: a code generator is named on the write path"
            ));
        }
        if rel == "build/lower/ets_output.rs" {
            offenders.push(String::from(
                "build/lower/ets_output.rs: the printer module is back",
            ));
        }
        let on_write_path = rel == "build/ets_assemble.rs"
            || rel == "build/lower/program_emit.rs"
            || rel == "build/lower/staged_text.rs"
            || rel.starts_with("build/compile/");
        if on_write_path && code_contains(&text, concat!("ets_output", "::")) {
            offenders.push(format!("{rel}: the write path names the printer"));
        }
    }
    assert!(offenders.is_empty(), "the write path prints: {offenders:?}");
}

/// Both lowering paths hand the writer AIM, and the staging writes no staged text.
///
/// This is `both_lowering_paths_use_the_shared_printer` reversed (C6): the two paths used to be
/// asserted to go through one printer; from D11-6c-2 they hand their AIM to the writer and the
/// staging keeps the staged tree in memory (`staged_text`), so a file written for the writer to
/// re-read would be a path that lays text out by itself again.
#[test]
fn both_lowering_paths_hand_the_writer_aim() {
    for path in ["build/lower/ets_plain.rs", "build/lower/ets_transpile.rs"] {
        let text = read(path);
        assert!(text.contains("Aim"), "{path} does not hand the writer AIM");
    }
    let assemble = read("build/ets_assemble.rs");
    // The two write sites D11-6c-2 removed: the project's staged file and a staged package tree.
    for marker in ["std::fs::write(&dest", "create_dir_all(parent)"] {
        assert!(
            !assemble.contains(marker),
            "the staging writes staged text again: {marker}"
        );
    }
    assert!(
        assemble.contains("direct_aim.insert("),
        "the staging no longer hands the writer the file's nodes"
    );
    assert!(
        assemble.contains("staged_text.insert("),
        "the staging no longer keeps the staged tree in memory"
    );
    let writer = read("build/lower/program_emit.rs");
    assert!(
        writer.contains("DirectFile"),
        "the writer no longer takes the direct map"
    );
}

/// The front end prints nothing: no code generator, no private parser, no statement printer.
///
/// D11-7b retired the last printer. `ets_output.rs` (the code generator's only configuration)
/// is deleted, every lowering hands the writer AIM nodes or the text it produced itself, and the
/// retired parser keeps no spelling anywhere. A reappearing name is the failure this gate
/// reports.
#[test]
fn the_front_end_prints_nothing() {
    // Split so this file does not match itself.
    let needles = [
        concat!("print_", "statements("),
        concat!("print_", "program("),
        concat!("print_", "module("),
        concat!("ox", "c_codegen"),
        concat!("ox", "c_ast"),
        concat!("ox", "c_parser"),
        concat!("ox", "c_span"),
        concat!("ox", "c_allocator"),
        concat!("ox", "c_ast_visit"),
    ];
    let mut offenders: Vec<String> = Vec::new();
    for path in sources() {
        let rel = relative(&path);
        if rel == "build/architecture.rs" {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for needle in needles {
            if code_contains(&text, needle) {
                offenders.push(format!("{rel}: names {needle}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the retired printer is back: {offenders:?}"
    );
    assert!(
        !Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/build/lower/ets_output.rs")
            .exists(),
        "the printer module is back"
    );
}

/// The component path reads through the shared facade: one parse entry, no private parser.
///
/// `read_component_file` is the one place that parses a component file, and it parses with
/// `crate::syntax`'s tree -- the file reader and its table reader ask the same facade for the
/// same text. A second, private parser would let a node span drift from the text it indexes.
#[test]
fn the_component_path_reads_through_the_shared_facade() {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/build/lower/ets_component.rs");
    let text = std::fs::read_to_string(&full).expect("read ets_component");
    let parses = text.matches("SyntaxTree::parse").count();
    assert_eq!(
        parses, 2,
        "the component path asks the shared facade {parses} times; it must be the file reader and its table reader"
    );
    assert_eq!(
        text.matches(concat!("Parser", "::new(")).count(),
        0,
        "the component path parses with a private parser again"
    );
}
