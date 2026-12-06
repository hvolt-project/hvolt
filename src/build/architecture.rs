//! Structural invariants, checked mechanically.
//!
//! The refactor's value is not only that the output matches the reference today, but that the
//! shape that makes it match cannot quietly come apart. From D11-6c-2 on the invariants are the
//! **reversed** ones (`D11-DESIGN.md` §4.2 C6): the write path prints nothing -- the staging
//! keeps the staged tree in memory and the writer takes the nodes -- and the one printer left is
//! the transpile front end's statement layout, pinned to its three call sites as the named debt
//! D11-7b / frozen item ② retires.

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
/// nodes; no module that stages, writes or lowers into the byte-code writer may reach for the
/// code generator, and the staging/writer/compile modules may not name the printer at all.
///
/// This is `the_printer_is_configured_in_one_place` reversed (`D11-DESIGN.md` §4.2 C6): the old
/// gate required oxc's code generator to be configured in exactly one place; from D11-6c-2 the
/// printer must not be configured anywhere on this path -- `ets_output.rs` is the transpile front
/// end's statement layout, and D11-7b deletes it once the front end stops needing it.
#[test]
fn the_write_path_has_no_printer() {
    let mut offenders: Vec<String> = Vec::new();
    for path in sources() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rel = relative(&path);
        // Split so this file does not match itself.
        let marker = concat!("oxc_codegen", "::Codegen");
        if text.contains(marker) && rel != "build/lower/ets_output.rs" {
            offenders.push(format!("{rel}: oxc codegen outside the statement layout"));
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

/// The one printer left is the transpile front end's statement layout, at its three call sites.
///
/// `ets_output::print_statements` lays out the generated TypeScript the front end lowers into
/// AIM (`ets_plain`'s plain modules, `ets_component`'s component and helper expansion). D11-6c-2
/// retired the last caller on the write path, so these three are the whole remaining reach of
/// `oxc_codegen` -- the retirement list of D11-7b / frozen item ② (the composition-semantics AIM
/// batch). A new caller would silently restart the text half; a lost one would mean the layout
/// moved somewhere this gate cannot see.
#[test]
fn the_remaining_printer_has_exactly_its_three_front_end_callers() {
    let needle = concat!("ets_output::", "print_statements(");
    let mut callers: Vec<(String, usize)> = Vec::new();
    for path in sources() {
        let rel = relative(&path);
        if rel == "build/lower/ets_output.rs" {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let sites = code_count(&text, needle);
        if sites > 0 {
            callers.push((rel, sites));
        }
    }
    callers.sort();
    let expected = vec![
        ("build/lower/ets_component.rs".to_string(), 2usize),
        ("build/lower/ets_plain.rs".to_string(), 1usize),
    ];
    assert_eq!(
        callers, expected,
        "print_statements call sites moved; D11-7b/② retires exactly {expected:?}"
    );
}

/// The component path reads its statements from a parse, not from a line scanner.
///
/// `read_component_file` is the one place that parses the prepared source; a second parse would
/// let a node span drift from the text it indexes.
#[test]
fn the_component_path_parses_once() {
    let full = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/build/lower/ets_component.rs");
    let text = std::fs::read_to_string(&full).expect("read ets_component");
    let parses = text.matches("Parser::new(").count();
    assert_eq!(
        parses, 1,
        "the component path parses the source {parses} times; it must parse once"
    );
}
