//! P6 `settle_imports`: which import bindings the running program can see.
//!
//! An `import` clause names two different things at once: bindings the file **runs** with, and
//! bindings it only mentions in a type. The reference decides that per binding when it builds the
//! program: `AddImportDecl(isType)` builds a `TypeAliasDecl` for a type-only clause and a
//! `ConstDecl` otherwise (`parser/statementParser.cpp:2945-2954`), and a type alias never reaches
//! the module record — `AssignIndexToModuleVariable` only numbers a `ModuleVariable`
//! (`parser/module/sourceTextModuleRecord.cpp:175-201`), so a type-only binding is absent from the
//! record's `regular` table and takes no index.
//!
//! The text pass that decided this before the AIM chain (`ets_transform::settle_system_imports`
//! at the end of the transpile, and the assembly pass `ets_transform::rewrite_imports`) said it by
//! **splitting the statement** into a value clause and an `import type` clause. AIM says it on the
//! binding ([`crate::aim::node::ImportSpecifier::value_used`]), so the back end can build the same
//! table without reading the printed text (`D11-DESIGN.md` §3.3 P6).
//!
//! ## The rule, and the two halves of it
//!
//! * **The front end fills the source spelling.** `value_used` is `false` for every binding of an
//!   `import type` statement and for a `{ type X }` specifier, `true` for a binding the source
//!   spells as a value. That is the ceiling: a binding written type-only stays type-only, because
//!   a value read of it is a compile error the reference reports and elides.
//! * **This pass lowers the ceiling where the final code does not need the binding.** A binding
//!   the other passes left no value read for is type-only. That is why it runs last
//!   (`D11-DESIGN.md` §3.2): P4 replaces `const enum` uses with literals, P5 deletes the
//!   JavaScript half's type-only statements, and P2 inserts `= undefined` initialisers — any of
//!   them can take a name's last value read with it, and judging before them would keep a binding
//!   the program no longer runs.
//!
//! It never turns a binding **on**: a read in a value position cannot make an `import type` binding
//! a value, and the source spelling is a fact the tree does not carry anywhere else. So the pass
//! only lowers, and it is idempotent by construction (`edits == 0` the second time).
//!
//! ## The value-position judgement
//!
//! An occurrence of the local name in an AIM **expression** is a value read. AIM keeps no type
//! nodes (S9-3), so there is no type position to skip, and the one text carrier the tree keeps
//! (`Statement::PendingDeclaration`, an `interface`/`type` statement's raw source) is not entered
//! by the walk.
//!
//! ## The scope the walk does not have
//!
//! AIM's walk has no scope resolution, so on its own it counts a name an inner scope rebinds (a
//! parameter named `window`) as a read of the import. That is a **false positive** — it keeps a
//! value import the reference would make type-only (`D11-5-IMPORTS.md` §5). It could not change a
//! byte of the product while the staged text came from the text pass and the second lowering ran
//! no pass chain, but D11-6a hands the first lowering's AIM to the writer, so the judgement has to
//! be the reference's.
//!
//! The binding-resolved answer is already the one the retired text pass used
//! (`imports::value_bindings` reads `get_resolved_references(symbol).any(flags().is_value())`), and
//! its re-implementation lives in `syntax::query::names::import_bindings_as_values`: every
//! value-position reference is asked which declaration answers it, and only one answered by an
//! `import` counts. `aim_stage::lower_with_facts` computes that set once per file, on the same
//! source text the lowering reads, and hands it over as [`PassFacts::import_values`]. Both bases'
//! answers are held equal file by file (`build/imports.rs`'s `typed_parity_gate`), so the pass
//! stays base-independent.
//!
//! The two readings compose, and that is why **both** are kept:
//!
//! * the source's set says *which* imported names the program reads as values — the shadowing;
//! * the final AIM says whether the name is still there at all — P4 replaces a `const enum` use
//!   with a literal, which can take a binding's last read with it while the source still names it
//!   (`the_two_passes_compose`).
//!
//! A name the source reads and the settled AIM no longer holds is therefore type-only, and a name
//! the source only mentions in a shadowed position never was a read. When the fact is absent — the
//! lowering refused the file, or the `syntax`-off build, whose base the resolver is not compiled
//! for — the walk alone decides, which is the pre-D11-6a answer (`D11-6A-DIRECT-AIM.md` carve-out).

use std::collections::HashSet;

use crate::aim::node::{AimFile, Expression, ModuleDeclaration, Statement};
use crate::aim::pass::{enabled, visit_expressions, PassError, PassFacts, PassReport};

/// The pass name: the `AIM-PASS` log line and the `HVOLT_PASS_SETTLE_IMPORTS` switch.
pub(crate) const NAME: &str = "settle_imports";

pub(crate) fn run(file: &mut AimFile, facts: &PassFacts<'_>) -> Result<PassReport, PassError> {
    if !enabled(NAME) {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    Ok(PassReport {
        name: NAME,
        edits: settle_against(file, facts.import_values),
    })
}

/// Settle against the walk alone: the reading a caller has when the source's binding resolution
/// is not available (see the module docs' last paragraph). The pass itself always has the fact.
///
/// Test-only since D11-6b: the one production caller was D11-6a's fingerprint gate, and its
/// remaining caller is `record.rs`'s consumption gate.
#[cfg(test)]
pub(crate) fn settle(file: &mut AimFile) -> usize {
    settle_against(file, None)
}

/// Lower every import binding whose last value read the other passes removed, and settle each
/// statement's `runtime_referenced` from what is left. Answers how many fields changed.
///
/// `import_values` is the source's answer to "which imported names does this file read in a value
/// position" (`syntax::query::names::import_bindings_as_values`); `None` keeps the walk's answer.
pub(crate) fn settle_against(file: &mut AimFile, import_values: Option<&HashSet<String>>) -> usize {
    let names = value_read_names(file, import_values);
    let mut edits = 0;
    for statement in &mut file.statements {
        let Statement::ModuleDeclaration(ModuleDeclaration::Import(import)) = statement else {
            continue;
        };
        // A statement with no binding (`import './x'`, `import {} from 'x'`) runs code elsewhere:
        // nothing can make it type-only. `record.rs::module_record` has always read a side-effect
        // import that way.
        let mut runtime = import.specifiers.is_empty();
        for specifier in &mut import.specifiers {
            let is_read = names.contains(specifier.local());
            if specifier.settle_value_used(is_read) {
                edits += 1;
            }
            runtime |= specifier.value_used();
        }
        if import.runtime_referenced != runtime {
            import.runtime_referenced = runtime;
            edits += 1;
        }
    }
    edits
}

/// Every local name this file reads in a value position, in no particular order (membership only).
///
/// Two readings, filtered into one: the settled AIM's identifier walk says which names are still
/// named in a value position, and `import_values` — the source's binding-resolved answer — says
/// which of those a nearer declaration does not answer. Without the fact the walk alone decides.
fn value_read_names(
    file: &mut AimFile,
    import_values: Option<&HashSet<String>>,
) -> HashSet<String> {
    let mut names = HashSet::new();
    visit_expressions(file, &mut |expression| {
        if let Expression::Identifier(identifier) = expression {
            names.insert(identifier.name.clone());
        }
    });
    if let Some(imported) = import_values {
        // A name the source never reads as an import's value has no unshadowed read: the walk's
        // occurrence is a local binding's (`window` the parameter), and the reference emits the
        // import as a type. Dropping it here is the whole scope resolution this pass needs.
        names.retain(|name| imported.contains(name));
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::node::NumericLiteral;
    use crate::build::ets::sendable::SendableFacts;

    fn lower(source: &str) -> AimFile {
        let alloc = oxc_allocator::Allocator::default();
        let parsed = oxc_parser::Parser::new(&alloc, source, oxc_span::SourceType::ts()).parse();
        assert!(
            !parsed.panicked && parsed.errors.is_empty(),
            "the test source parses: {source}"
        );
        let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(source);
        crate::build::lower::ets2aim::frontend::legacy::lower_program(&ctx, &parsed.program)
    }

    fn settled(source: &str) -> (AimFile, usize) {
        let mut file = lower(source);
        let edits = settle(&mut file);
        (file, edits)
    }

    /// The first statement, which every test source spells as an `import`.
    fn import(file: &AimFile) -> &crate::aim::node::ImportDeclaration {
        let Statement::ModuleDeclaration(ModuleDeclaration::Import(import)) = &file.statements[0]
        else {
            panic!(
                "the first statement is an import: {:?}",
                file.statements.len()
            );
        };
        import
    }

    /// `(local, value_used)` for each binding of the first import.
    fn bindings(file: &AimFile) -> Vec<(String, bool)> {
        import(file)
            .specifiers
            .iter()
            .map(|specifier| (specifier.local().to_string(), specifier.value_used()))
            .collect()
    }

    #[test]
    fn a_binding_read_in_a_value_position_stays_a_value() {
        let (file, edits) = settled("import { A } from './m';\nA();\n");
        assert_eq!(bindings(&file), vec![(String::from("A"), true)]);
        assert!(import(&file).runtime_referenced);
        // The front end already spelled this one as a value, so the pass edits nothing.
        assert_eq!(edits, 0);
    }

    #[test]
    fn a_binding_no_value_position_names_is_settled_type_only() {
        let (file, edits) = settled("import { A, B } from './m';\nA();\n");
        assert_eq!(
            bindings(&file),
            vec![(String::from("A"), true), (String::from("B"), false)]
        );
        assert!(import(&file).runtime_referenced, "`A` still runs");
        assert_eq!(edits, 1, "one binding changes");
    }

    #[test]
    fn an_import_no_value_position_names_is_not_runtime_referenced() {
        let (file, edits) = settled("import { A } from './m';\nlet x = 1;\n");
        assert_eq!(bindings(&file), vec![(String::from("A"), false)]);
        assert!(!import(&file).runtime_referenced);
        // The binding and the statement both change.
        assert_eq!(edits, 2);
    }

    #[test]
    fn a_side_effect_import_is_runtime_referenced() {
        let (file, edits) = settled("import './m';\n");
        assert!(import(&file).specifiers.is_empty());
        assert!(import(&file).runtime_referenced);
        assert_eq!(edits, 0);
    }

    #[test]
    fn the_source_spelling_is_a_ceiling() {
        // `import type` binds a type alias in the reference whatever the code does with the
        // name (`parser/statementParser.cpp:2945-2954`): a value read is a compile error, not a
        // reason to make the import a value.
        let (file, edits) = settled("import type { A } from './m';\nA();\n");
        assert_eq!(bindings(&file), vec![(String::from("A"), false)]);
        assert!(!import(&file).runtime_referenced);
        assert_eq!(edits, 0);
    }

    #[test]
    fn an_inline_type_specifier_is_a_ceiling_of_its_own() {
        // `{ type A }` is the specifier's spelling, a different fact from the statement's
        // `import type`; the front end fills it and this pass does not turn it on.
        let (file, edits) = settled("import { type A, B } from './m';\nA();\nB();\n");
        assert_eq!(
            bindings(&file),
            vec![(String::from("A"), false), (String::from("B"), true)]
        );
        assert!(import(&file).runtime_referenced, "`B` still runs");
        assert_eq!(edits, 0);
    }

    #[test]
    fn the_pass_only_lowers_and_so_is_idempotent() {
        let mut file = lower("import { A, B } from './m';\nA();\n");
        let first = settle(&mut file);
        assert_eq!(first, 1);
        assert_eq!(settle(&mut file), 0, "a settled file edits nothing");
        assert_eq!(
            bindings(&file),
            vec![(String::from("A"), true), (String::from("B"), false)]
        );
    }

    #[test]
    fn a_use_p4_replaced_no_longer_keeps_the_import() {
        // The reason this pass runs last (`D11-DESIGN.md` §3.2): P4 substitutes a `const enum`
        // member use with a literal, which can take the binding's last value read with it. `K`
        // stays a value only while some value position still names it.
        let source = "import { K } from './m';\nlet x = K.A;\n";
        let mut file = lower(source);
        // What P4 leaves behind: the member access is a literal, and its span is the access's.
        let mut replaced = false;
        crate::aim::pass::visit_expressions(&mut file, &mut |expression| {
            if let Expression::StaticMember(member) = expression {
                let span = member.span;
                *expression = Expression::Numeric(NumericLiteral {
                    raw: String::from("1"),
                    span,
                });
                replaced = true;
            }
        });
        assert!(replaced, "the source read the member");
        assert_eq!(
            settle(&mut file),
            2,
            "the binding and the statement both go"
        );
        assert_eq!(bindings(&file), vec![(String::from("K"), false)]);
        assert!(!import(&file).runtime_referenced);
    }

    #[test]
    fn the_switch_turns_the_pass_off() {
        // `run` reports its name either way; the switch is what makes it a no-op.
        let mut file = lower("import { A } from './m';\nlet x = 1;\n");
        let before = bindings(&file);
        assert!(crate::aim::pass::enabled_from(Some("on")));
        assert!(!crate::aim::pass::enabled_from(Some("off")));
        let report = run(&mut file, &PassFacts::none(&SendableFacts::default())).expect("P6 runs");
        assert_eq!(report.name, NAME);
        assert_eq!(report.edits, 2);
        assert_ne!(bindings(&file), before);
    }

    /// The source's binding-resolved reading of one test source, as `aim_stage` hands it over.
    #[cfg(feature = "syntax")]
    fn import_values(source: &str) -> HashSet<String> {
        let tree = crate::syntax::ast::SyntaxTree::parse(source).expect("the test source parses");
        assert!(tree.errors().is_empty(), "no recovery errors: {source}");
        crate::syntax::query::names::import_bindings_as_values(&tree)
    }

    /// `settle_against` with the source fact, the way the pass runs in production.
    #[cfg(feature = "syntax")]
    fn settled_against(source: &str) -> (AimFile, usize) {
        let fact = import_values(source);
        let mut file = lower(source);
        let edits = settle_against(&mut file, Some(&fact));
        (file, edits)
    }

    /// The false positive D11-5 §5 registered: an inner parameter rebinds the import's name, so
    /// every read the walk sees belongs to the parameter and the import is a type.
    #[cfg(feature = "syntax")]
    #[test]
    fn an_inner_parameter_of_the_same_name_is_not_a_read_of_the_import() {
        // `GlobalContext.ets`'s shape: the import is named `window` and the function takes a
        // parameter of that name, which the symbol table answers for the body's reads.
        let source = "import { window } from './w';\n\
                      function initWindow(window: Window) {\n  window.setBounds();\n}\n";
        assert!(
            !import_values(source).contains("window"),
            "the resolver answers the parameter, not the import"
        );
        let (file, edits) = settled_against(source);
        assert_eq!(bindings(&file), vec![(String::from("window"), false)]);
        assert!(!import(&file).runtime_referenced);
        assert_eq!(edits, 2, "the binding and the statement both go");
    }

    /// A read the parameter does not answer keeps the import a value, even though a shadowed
    /// occurrence exists too: the rule is per binding, not per occurrence.
    #[cfg(feature = "syntax")]
    #[test]
    fn a_read_outside_the_shadow_keeps_the_import() {
        let source = "import { window } from './w';\n\
                      window.setBounds();\n\
                      function f(window: Window) {\n  window.setBounds();\n}\n";
        assert!(import_values(source).contains("window"));
        let (file, edits) = settled_against(source);
        assert_eq!(bindings(&file), vec![(String::from("window"), true)]);
        assert!(import(&file).runtime_referenced);
        assert_eq!(edits, 0, "the final code still reads the import");
    }

    /// Without the fact the walk decides, which is the pre-D11-6a answer: the shadowed read keeps
    /// the import. Named so the carve-out is a test and not a comment.
    #[test]
    fn without_the_binding_resolution_the_walk_keeps_the_shadowed_read() {
        let source = "import { window } from './w';\n\
                      function initWindow(window: Window) {\n  window.setBounds();\n}\n";
        let mut file = lower(source);
        assert_eq!(settle(&mut file), 0);
        assert_eq!(bindings(&file), vec![(String::from("window"), true)]);
    }

    /// Both readings still compose: P4 took the binding's last value read with it, so the source
    /// fact (which still names `K`) cannot keep the import — the settled AIM no longer holds it.
    #[cfg(feature = "syntax")]
    #[test]
    fn a_use_p4_replaced_lowers_the_import_even_though_the_source_reads_it() {
        let source = "import { K } from './m';\nlet x = K.A;\n";
        let fact = import_values(source);
        assert!(fact.contains("K"), "the source reads the import");
        let mut file = lower(source);
        let mut replaced = false;
        crate::aim::pass::visit_expressions(&mut file, &mut |expression| {
            if let Expression::StaticMember(member) = expression {
                let span = member.span;
                *expression = Expression::Numeric(NumericLiteral {
                    raw: String::from("1"),
                    span,
                });
                replaced = true;
            }
        });
        assert!(replaced, "the source read the member");
        assert_eq!(settle_against(&mut file, Some(&fact)), 2);
        assert_eq!(bindings(&file), vec![(String::from("K"), false)]);
    }
}
