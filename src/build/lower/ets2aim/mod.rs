//! ets2aim: the Ets front end -- `.ets` source into AIM.
//!
//! `aim` must not depend on `build` (`ADR-aim.md` §7), so everything Ets-specific lives here:
//! this module reads the source with `read_component_file` -- the one place that knows how to
//! make `.ets` parseable (mask the decorators, `struct` to `class`, rewrite child blocks) --
//! and turns its `ComponentInfo` list into `aim::Component` nodes. Under `--features syntax`
//! the six declaration tables and the five component facts `aim::Component` copies are read
//! off the typed tree (`ets_component::typed_tables`); the prepared text is still what the
//! body emitters parse (`P4-COMPONENT-B2.md` §1). Another source language gets its own front
//! end producing the same nodes; nothing below `aim` changes.
//!
//! This is the first slice. The node carries the platform facts (`is_entry`, `is_dialog`,
//! `is_reusable`, where the declaration stood); its members and `build()` body follow, one
//! pass at a time, in the order `ADR-aim.md` §8 lays out.

pub(super) mod build;
pub(crate) mod frames;
pub(crate) mod frontend;
pub(super) mod lifecycle;
pub(super) mod members;
pub(crate) mod payload;
pub(crate) mod span;

#[cfg(test)]
mod closure_set;

use crate::aim::node as aim;

/// Every `@Component` / `@ComponentV2` struct in `source`, in source order.
///
/// The five identifying fields (`protocol` from `is_v2`, `is_entry`, `is_dialog`,
/// `is_reusable`, `declaration_offset`) are read off the typed tree under
/// `--features syntax` (`ets_component::typed_tables`), and answer what the masked parse
/// answers on all 1759 `.ets` files (`ets_component::component_gate`).
pub(crate) fn lower_components(source: &str) -> Result<Vec<aim::Component>, String> {
    let file = crate::build::lower::ets_component::read_component_file(source, &[])?;
    Ok(file
        .components
        .iter()
        .map(|info| component_of(info, source))
        .collect())
}

fn component_of(info: &crate::build::stage::utils::ComponentInfo, source: &str) -> aim::Component {
    let protocol = if info.is_v2 {
        aim::ComponentProtocol::V2
    } else {
        aim::ComponentProtocol::V1
    };
    aim::Component {
        name: info.name.clone(),
        protocol,
        is_entry: info.is_entry,
        is_dialog: info.is_dialog,
        is_reusable: info.is_reusable,
        declaration_offset: info.declaration_offset,
        // Filled by the passes that follow: the node exists before its body does.
        decorators: Vec::new(),
        // A static member is not state: the reference pushes its declaration through
        // untouched, so it never becomes a backstore or a `_Params` member.
        fields: info
            .fields
            .iter()
            .filter(|field| !field.is_static)
            .map(|field| members::state_field_of(field, source))
            .collect(),
        methods: Vec::new(),
        lifecycle: lifecycle::lifecycle_of(info, protocol, source),
        build: build::build_body(info, source),
        span: span_at(
            anchor(source, info.declaration_offset, &info.name),
            info.name.len(),
        ),
    }
}

/// Where `name` actually starts, given the offset the parser recorded.
///
/// `FieldInfo::offset` and `ComponentInfo::declaration_offset` come from the masked text the
/// component reader builds, and that text can differ from the caller's source by a byte or
/// two. Anchoring on the name the caller also has keeps the span honest without hard-coding
/// the delta: search a small window around the hint, prefer the exact spelling.
pub(super) fn anchor(source: &str, hint: usize, name: &str) -> usize {
    let mut from = hint.saturating_sub(4);
    let mut to = (hint + name.len() + 4).min(source.len());
    // The window is a byte range but the source is not: a hint that lands inside a multi-byte
    // character would make the slice panic (measured: `'框'` at bytes 2331..2334 of a real
    // `.ets`, hint 2333). Walk both edges to a boundary, then search; a window that cannot be
    // made valid falls back to the hint, which is no worse than not anchoring at all.
    while from < to && !source.is_char_boundary(from) {
        from += 1;
    }
    while to > from && !source.is_char_boundary(to) {
        to -= 1;
    }
    if from >= to {
        return hint;
    }
    source[from..to]
        .find(name)
        .map(|i| from + i)
        .unwrap_or(hint)
}

pub(super) fn span_at(offset: usize, len: usize) -> aim::AimSpan {
    aim::AimSpan::new(offset as u32, (offset + len) as u32)
}

/// A whole `.ets` file as AIM: the statements the file holds, plus the components only this
/// front end knows about.
///
/// # One reading (P7-A, 2026-12-05)
///
/// The statement half reads through the typed base: the file is parsed by `crate::syntax` **as
/// it is** — no masking — and each top-level item goes through `frontend::lower_statement`, the
/// shared lowering the double-input gate holds to the whole `.ts` corpus. A component
/// declaration is carried verbatim (see `lower_file_typed`).
///
/// Under `--no-default-features` (the retired **mask arm**, kept as the oracle's对照 and X2's
/// baseline) the masked half below is still the production reading; in a default build it is
/// compiled only for the test gate that holds it against the typed path
/// (`typed_gate::the_ets_corpus_reads_through_the_typed_base`). X2 (task-247) retires the
/// production mask reading; the masked arm below stays as the `syntax`-off comparison base (the
/// `nm = 0` identity arm), so it is not deleted here — R4 does that.
///
/// P4's step 1 retired the mask chain for the statement half; P4 steps 2/3 (P4-COMPONENT-B2)
/// retired its **tables** from the component reader -- the six declaration tables and the five
/// component facts come off the typed tree. The mask's **text** stays for the consumers that
/// still read it (`component_index`, `imports`, `ets_transform`, `ets_plain`, the checker);
/// replacing those contracts is their own rewrite, not this front end's. `lower_components` is
/// still the one caller of `read_component_file` here.
pub(crate) fn lower_file(source: &str) -> Result<aim::AimFile, String> {
    let components = lower_components(source)?;
    #[cfg(feature = "syntax")]
    {
        lower_file_typed(source, components)
    }
    #[cfg(not(feature = "syntax"))]
    {
        lower_file_masked(source, components)
    }
}

/// The typed statement half: `crate::syntax` reads the `.ets` file itself, and every top-level
/// item goes through the shared lowering.
///
/// Three decisions are visible here:
///
/// * **A file the grammar had to recover is refused**, not half-lowered: an `ERROR_STATEMENT`
///   region has no semantic reading (`TYPED-AST-DESIGN` §2.4). The corpus has none (measured:
///   1759 of 1759 `.ets` parse with zero error regions), so this only fires on input outside it.
/// * **A component declaration is carried verbatim** ([`aim::Statement::PendingDeclaration`] of
///   the source slice). AIM has no statement node for a `struct`, and the component's content
///   already lives in `AimFile::components`: its five identifying fields and six declaration
///   tables are read off this same typed tree (`ets_component::typed_tables`), its body strings
///   off the prepared text (see [`lower_file`]'s note). The bytes are kept so nothing is dropped
///   from the file: the statement list still has one entry per top-level item.
/// * **Every item the shared lowering refuses falls back to its own bytes**, the same
///   `PendingDeclaration` fallback `aim::frontend::lower_statements` applies (`statement.rs:147`),
///   so `lower_file` stays total: every parsable `.ets` answers an `AimFile`.
#[cfg(feature = "syntax")]
fn lower_file_typed(source: &str, components: Vec<aim::Component>) -> Result<aim::AimFile, String> {
    use crate::syntax::ast::{ItemKind, SyntaxTree};

    let tree = SyntaxTree::parse(source).map_err(|error| format!("`syntax`: {error}"))?;
    if let Some(error) = tree.errors().first() {
        return Err(format!(
            "`syntax` recovered an error region at {}..{}: {}",
            u32::from(error.range().start()),
            u32::from(error.range().end()),
            error.text()
        ));
    }
    let input = frontend::typed_input::TypedInput::new(&tree);
    // The file-level two (directives, comments) come off the same base: the directive prologue
    // from the facade, the comments from the shared reader both bases use.
    use frontend::AstInput as _;
    let directives = input.directives();
    let comments = input.comments();
    let mut statements: Vec<aim::Statement> = Vec::with_capacity(tree.items().count());
    for item in tree.body() {
        let lowered = if matches!(item.kind(), ItemKind::Component | ItemKind::Struct) {
            None
        } else {
            frontend::lower_statement(&input, source, item.clone())
        };
        statements.push(match lowered {
            Some(statement) => statement,
            None => pending_item(source, &item),
        });
    }
    Ok(aim::AimFile {
        directives,
        statements,
        components,
        comments,
    })
}

/// One top-level item as the bytes it was written with: the passthrough channel for an item AIM
/// has no node for (`interface`, `type`, a `struct` component, an ArkTS-only declaration).
///
/// `raw` is the **source's** slice, not the masked text's: the typed path never masks, so what a
/// later pass reads here is what the file says.
#[cfg(feature = "syntax")]
fn pending_item(source: &str, item: &crate::syntax::ast::Item) -> aim::Statement {
    let (start, end) = item.span();
    // The variant is `#[deprecated]` on purpose: it makes every use of the temporary channel
    // enumerate at the compiler level (see its doc). This is a deliberate one.
    #[expect(deprecated)]
    let statement = aim::Statement::PendingDeclaration(aim::PendingDeclaration {
        raw: source.get(start..end).unwrap_or_default().to_string(),
        span: span_at(start, end - start),
    });
    statement
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_struct_is_a_v1_component_at_its_declaration() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {}
  }
}
";
        let components = lower_components(source).expect("lower");
        assert_eq!(components.len(), 1, "one component");
        let probe = &components[0];
        assert_eq!(probe.name, "Probe");
        assert!(matches!(probe.protocol, aim::ComponentProtocol::V1));
        assert!(!probe.is_entry);
        assert!(!probe.is_dialog);
        assert!(!probe.is_reusable);
        // The declaration offset is where the decorators start, so the class can stand there.
        assert_eq!(
            &source[probe.declaration_offset..probe.declaration_offset + 5],
            "@Comp"
        );
    }

    #[test]
    fn entry_and_v2_are_reported_apart_from_v1() {
        let source = "\
@Entry
@Component
struct Page {
  build() {
    Column() {}
  }
}

@ComponentV2
struct Quiet {
  build() {
    Column() {}
  }
}
";
        let components = lower_components(source).expect("lower");
        assert_eq!(components.len(), 2, "two components");
        assert_eq!(components[0].name, "Page");
        assert!(components[0].is_entry);
        assert!(matches!(components[0].protocol, aim::ComponentProtocol::V1));
        assert_eq!(components[1].name, "Quiet");
        assert!(!components[1].is_entry);
        assert!(matches!(components[1].protocol, aim::ComponentProtocol::V2));
    }

    #[test]
    fn a_decorated_member_carries_its_name_type_and_decorators() {
        let source = "\
@Entry
@Component
struct Page {
  @State count: number = 0;
  @Prop label: string = '';
  plain: number = 1;
  static shared: number = 2;
  build() {
    Column() {}
  }
}
";
        let components = lower_components(source).expect("lower");
        let page = &components[0];
        let names: Vec<&str> = page.fields.iter().map(|f| f.name.as_str()).collect();
        // Static members are not state, so `shared` is absent.
        assert_eq!(names, vec!["count", "label", "plain"]);

        let count = &page.fields[0];
        assert_eq!(count.name, "count");
        assert_eq!(count.type_name.as_deref(), Some("number"));
        let decorators: Vec<&str> = count.decorators.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(decorators, vec!["State"]);
        // The span points at the member's own name, so a later pass can place an accessor.
        assert_eq!(
            &source[count.span.start as usize..count.span.end as usize],
            "count"
        );

        // A member with no decorator still appears: it becomes a plain field declaration.
        assert!(page.fields[2].decorators.is_empty());
    }

    /// The whole file, not just its components: a `.ets` source becomes an `AimFile` whose
    /// statements went through the same lowering the round-trip gate holds, plus the component
    /// the TS front end cannot see.
    #[test]
    fn a_file_carries_both_its_statements_and_its_component() {
        let source = "\
const helper: number = 1;

@Entry
@Component
struct Page {
  @State count: number = 0;
  build() {
    Column() {}
  }
}
";
        let file = lower_file(source).expect("lower");
        assert_eq!(file.components.len(), 1, "one component");
        assert_eq!(file.components[0].name, "Page");
        assert!(file.components[0].is_entry);
        assert_eq!(file.components[0].fields.len(), 1, "one state member");
        // The statement half survives: a `.ets` file is TypeScript with a struct in it.
        assert!(
            !file.statements.is_empty(),
            "the declaration lowered into statements"
        );
    }

    /// Prints what the existing emitter produces for one fixture, so the target shape of
    /// `print_component` is read from output rather than inferred from its code.
    #[test]
    #[ignore = "diagnostic: prints the emitter's output for one fixture"]
    fn dump_the_emitter_output_for_a_fixture() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/import-reexport");
        let source = std::fs::read_to_string(dir.join("input.ets")).expect("input.ets");
        let opts = crate::build::lower::ets_transpile::TranspileOptions {
            kit_config_dirs: &[],
            project_builders: &[],
            route: None,
        };
        let out = crate::build::lower::ets_component::expand_component_file(&source, &opts)
            .expect("expand");
        println!("=== source ===\n{source}\n=== emitted ===\n{out}");
    }

    #[test]
    fn a_file_without_a_struct_has_no_components() {
        let source = "export function helper(): number { return 1; }\n";
        assert!(lower_components(source).expect("lower").is_empty());
    }
}
