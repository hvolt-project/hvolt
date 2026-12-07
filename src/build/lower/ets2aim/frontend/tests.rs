//! The typed lowering's own gates.
//!
//! The dual-base gate went away with the `oxc` front end (task-283): there is no second base to
//! compare against. What replaces it is one-sided -- each gate lowers a source through the typed
//! base and asserts the **node** it builds, never a printed spelling (the printer is gone,
//! task-253).
//!
//! Two groups:
//!
//! * the TypeScript-only declarations. `interface` and `type` used to travel as their own source
//!   text (`Statement::PendingDeclaration`); they are `Declaration::Interface` /
//!   `Declaration::TypeAlias` now, and the back end reads the binding name off the node instead
//!   of out of the text, so the gates assert the name and the range;
//! * a corpus walk that holds the line the change draws: no `interface` / `type` declaration is
//!   left outside the slice, and none reaches AIM as text.

use super::lower_statement;
use super::typed_input::TypedInput;
use crate::aim::node as aim;
use crate::syntax::ast::SyntaxTree;

fn lower(source: &str) -> Vec<aim::Statement> {
    let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
    assert!(
        tree.errors().is_empty(),
        "the gate's own sources must parse: {source:?}"
    );
    let input = TypedInput::new(&tree);
    tree.body()
        .map(|item| {
            lower_statement(&input, source, item)
                .unwrap_or_else(|| panic!("the lowering refused a statement of {source:?}"))
        })
        .collect()
}

fn first(source: &str) -> aim::Statement {
    lower(source).into_iter().next().expect("one statement")
}

// ---------------------------------------------------------------------------
// `interface` / `type`: real nodes
// ---------------------------------------------------------------------------

#[test]
fn an_interface_is_a_node_with_its_binding_name_and_range() {
    let source = "interface Probe {\n  ready: boolean;\n}\n";
    let aim::Statement::Declaration(aim::Declaration::Interface(interface)) = first(source) else {
        panic!("expected `Declaration::Interface`");
    };
    assert_eq!(interface.name, "Probe");
    assert_eq!(
        &source[interface.span.start as usize..interface.span.end as usize],
        "interface Probe {\n  ready: boolean;\n}"
    );
}

#[test]
fn a_type_alias_is_a_node_with_its_binding_name_and_range() {
    let source = "type Ready = boolean;\n";
    let aim::Statement::Declaration(aim::Declaration::TypeAlias(alias)) = first(source) else {
        panic!("expected `Declaration::TypeAlias`");
    };
    assert_eq!(alias.name, "Ready");
    // The range covers the statement's terminator: the JS half erases a type declaration whole.
    assert_eq!(
        &source[alias.span.start as usize..alias.span.end as usize],
        "type Ready = boolean;"
    );
}

/// `export interface I {}`: the wrapper is AIM's own slot and the declaration is the node, the
/// same shape `export enum E {}` builds.
#[test]
fn an_exported_interface_keeps_the_export_wrapper() {
    let source = "export interface Shape {\n  width: number;\n}\n";
    let aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) =
        first(source)
    else {
        panic!("expected an export wrapper");
    };
    assert!(
        !export.type_only,
        "`export interface` is a declaration, not a `export type {{…}}` clause"
    );
    assert!(export.specifiers.is_empty());
    assert!(
        export.source.is_none(),
        "a declaration export has no request"
    );
    let Some(aim::Declaration::Interface(interface)) = export.declaration.as_deref() else {
        panic!("expected the interface inside the wrapper");
    };
    assert_eq!(interface.name, "Shape");
}

#[test]
fn an_exported_type_alias_keeps_the_export_wrapper() {
    let source = "export type Sides = number;\n";
    let aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) =
        first(source)
    else {
        panic!("expected an export wrapper");
    };
    let Some(aim::Declaration::TypeAlias(alias)) = export.declaration.as_deref() else {
        panic!("expected the type alias inside the wrapper");
    };
    assert_eq!(alias.name, "Sides");
}

/// `declare interface I {}`: the `declare` wrapper is peeled and the node stands for the
/// declaration, the same way `declare function` answers `FunctionDeclaration.is_declare`.
#[test]
fn a_declared_interface_is_the_same_node() {
    let source = "declare interface Ambient {\n  value: string;\n}\n";
    let aim::Statement::Declaration(aim::Declaration::Interface(interface)) = first(source) else {
        panic!("expected `Declaration::Interface`");
    };
    assert_eq!(interface.name, "Ambient");
}

// ---------------------------------------------------------------------------
// The corpus gate
// ---------------------------------------------------------------------------

/// Walk the `fixtures/` corpus and hold the two halves of the change together.
///
/// For every file whose text can carry a type declaration, every top-level item is lowered:
///
/// * an `interface` / `type` declaration must come out as the real node (counted, and the
///   reading is printed so a corpus that stops carrying them is visible);
/// * no lowered statement may still be the text passthrough;
/// * an item the lowering **refuses** may not be a type declaration -- that is the one way the
///   change could silently lose a declaration instead of modelling it.
fn corpus_sources(minimum: &str) -> Vec<(std::path::PathBuf, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            // `file_type()`, never `path.is_dir()`: a fixture carries hvigor's self-referential
            // `project/project` links, and following one walks the same files again.
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("ts") | Some("ets")
            ) {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
        &mut files,
    );
    let mut sources = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !text.contains(minimum) {
            continue;
        }
        sources.push((path, text));
    }
    sources
}

/// Does this item's own text start with a type-declaration keyword?
fn is_type_declaration(text: &str) -> bool {
    let text = text.trim_start();
    let text = text
        .strip_prefix("export")
        .map_or(text, |tail| tail.trim_start());
    let text = text
        .strip_prefix("declare")
        .map_or(text, |tail| tail.trim_start());
    text.starts_with("interface")
        && text["interface".len()..].starts_with(|character: char| character.is_whitespace())
        || text.starts_with("type")
            && text["type".len()..].starts_with(|character: char| character.is_whitespace())
}

#[test]
fn no_type_declaration_is_refused_or_carried_as_text() {
    let mut interfaces = 0usize;
    let mut aliases = 0usize;
    let mut carried: Vec<String> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let mut files = 0usize;
    for (path, source) in corpus_sources("interface") {
        let Ok(tree) = SyntaxTree::parse(&source) else {
            continue;
        };
        if !tree.errors().is_empty() {
            continue;
        }
        files += 1;
        let input = TypedInput::new(&tree);
        for item in tree.body() {
            let lowered = lower_statement(&input, &source, item.clone());
            match lowered {
                Some(aim::Statement::Declaration(aim::Declaration::Interface(_))) => {
                    interfaces += 1;
                }
                Some(aim::Statement::Declaration(aim::Declaration::TypeAlias(_))) => aliases += 1,
                // The variant is deprecated on purpose: it enumerates the channel's users at
                // compile time. This gate is one of them, on purpose -- it is the check that
                // nothing reaches AIM through it.
                #[expect(deprecated)]
                Some(aim::Statement::PendingDeclaration(pending)) => carried.push(format!(
                    "{} :: {:?}",
                    path.display(),
                    &pending.raw[..pending.raw.len().min(40)]
                )),
                Some(_) => {}
                None => {
                    if is_type_declaration(&item.text()) {
                        refused.push(format!(
                            "{} :: {:?}",
                            path.display(),
                            &item.text()[..item.text().len().min(40)]
                        ));
                    }
                }
            }
        }
    }
    println!(
        "TS-ONLY nodes: files={files} interfaces={interfaces} aliases={aliases} \
         carried={} refused={}",
        carried.len(),
        refused.len()
    );
    assert!(
        interfaces > 0,
        "the corpus walk found no `interface` declaration at all: the filter is wrong, not the code"
    );
    assert!(
        aliases > 0,
        "the corpus walk found no `type` alias at all: the filter is wrong, not the code"
    );
    assert!(
        carried.is_empty(),
        "a statement still travels as text:\n{}",
        carried.join("\n")
    );
    assert!(
        refused.is_empty(),
        "a type declaration is outside the slice:\n{}",
        refused.join("\n")
    );
}
