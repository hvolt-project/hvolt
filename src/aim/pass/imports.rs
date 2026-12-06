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
