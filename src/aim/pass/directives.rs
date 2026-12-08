//! P1 `settle_directive_flags`: the `@Sendable` / `@Concurrent` facts become `DirectiveFlags`.
//!
//! This is the AIM-side half of what `build/ets/sendable.rs`'s `inject_sendable` /
//! `inject_concurrent` do on the text: the decorator cannot reach a TypeScript parser, so the
//! mask takes it out of the source and records the declaration's name; the flag is the fact,
//! and the back end writes the prose the byte-code compiler reads.
//!
//! The upstream anchor (`~/work/upstream70`, read for `D11-DESIGN.md` §3.3): `util/helpers.cpp`
//! `ScanDirectives` (`:806-835`, a run of string-literal statements at a body's head) and
//! `SetFuncFlagsForDirectives` (`:837-864`: `"use sendable"` sets `ClassDefinition::SetSendable`
//! on a constructor and `ScriptFunctionFlags::SENDABLE` on a function; `"use concurrent"` sets
//! `Concurrent::SetConcurrent`).
//!
//! Three rules this pass has that the text pass did not:
//!
//! * **Flag-only, no text.** It never writes `"use sendable"` into a `Block.directives` and
//!   never touches `AimFile.directives`; the flag is the fact and the text writer owns the
//!   spelling (`aim_stage::text_directive_facts` is the read-only projection the text currency
//!   still needs).
//! * **OR, not assign.** Populations B (the typed front end's decorators) and C (`aim/frontend`'s
//!   prologue promotion) already filled the flags when the declaration carried the decorator in
//!   the source; the mask is population A, for the transpile path where the decorator was
//!   erased before parsing. So a name match only ever sets a bit that is still clear.
//! * **`edits` is the flip count.** `false → true` is one edit; a bit already set is none. That
//!   is what makes a second run report `edits == 0`.
//!
//! A class has no `@Concurrent`: the source language has no class-level concurrent directive, so
//! only `sendable` is settled on `ClassDeclaration`. This is the same asymmetry the old
//! `aim_stage::class_directives` had.

use crate::aim::node::{AimFile, ClassDeclaration, Declaration, FunctionDeclaration};
use crate::aim::pass::{
    enabled, visit_declarations, DeclarationPosition, PassError, PassFacts, PassReport,
};
use crate::build::ets::sendable::SendableFacts;

/// The pass name: the log line and the `HVOLT_PASS_SETTLE_DIRECTIVE_FLAGS` switch.
pub(crate) const NAME: &str = "settle_directive_flags";

/// Settle `DirectiveFlags` from the mask's name lists, in place.
///
/// Returns the number of `false → true` flag flips. A file with no `@Sendable` / `@Concurrent`
/// declaration (the common case) answers `edits == 0` and is left untouched.
pub(crate) fn run(file: &mut AimFile, facts: &PassFacts<'_>) -> Result<PassReport, PassError> {
    if !enabled(NAME) {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    let mut edits = 0usize;
    visit_declarations(&mut file.statements, &mut |position| match position {
        DeclarationPosition::Declaration(Declaration::Function(function))
        | DeclarationPosition::ExportDefaultFunction(function) => {
            edits += settle_function(function, facts.sendable);
        }
        DeclarationPosition::Declaration(Declaration::Class(class))
        | DeclarationPosition::ExportDefaultClass(class) => {
            edits += settle_class(class, facts.sendable);
        }
        // A declaration of another kind carries no directive flag: its `DeclarationPosition`
        // exists only so the walk owns the recursion, not because this pass reads it.
        _ => {}
    });
    Ok(PassReport { name: NAME, edits })
}

/// Set the function's flags from the mask names; answer how many bits flipped.
fn settle_function(function: &mut FunctionDeclaration, facts: &SendableFacts) -> usize {
    let mut edits = 0usize;
    if facts.functions.iter().any(|name| name == &function.name) && !function.directives.sendable {
        function.directives.sendable = true;
        edits += 1;
    }
    if facts.concurrent.iter().any(|name| name == &function.name) && !function.directives.concurrent
    {
        function.directives.concurrent = true;
        edits += 1;
    }
    edits
}

/// Set the class's `sendable` flag from the mask names; answer whether the bit flipped.
fn settle_class(class: &mut ClassDeclaration, facts: &SendableFacts) -> usize {
    if facts.classes.iter().any(|name| name == &class.name) && !class.directives.sendable {
        class.directives.sendable = true;
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::node::{
        AimFile, AimSpan, Block, ClassDeclaration, Declaration, FunctionDeclaration, Statement,
        TypeFacts,
    };

    fn function(name: &str) -> FunctionDeclaration {
        FunctionDeclaration {
            name: name.to_string(),
            is_declare: false,
            params: Vec::new(),
            return_type_facts: TypeFacts::none(),
            body: Some(Block {
                directives: Vec::new(),
                statements: Vec::new(),
                span: AimSpan::default(),
            }),
            is_async: false,
            is_generator: false,
            decorators: Vec::new(),
            directives: Default::default(),
            span: AimSpan::default(),
        }
    }

    fn class(name: &str) -> ClassDeclaration {
        ClassDeclaration {
            name: name.to_string(),
            extends: None,
            type_facts: TypeFacts::none(),
            members: Vec::new(),
            decorators: Vec::new(),
            is_abstract: false,
            is_declare: false,
            directives: Default::default(),
            span: AimSpan::default(),
        }
    }

    fn file(statements: Vec<Statement>) -> AimFile {
        AimFile {
            directives: Vec::new(),
            statements,
            components: Vec::new(),
            comments: Vec::new(),
        }
    }

    fn facts<'a>(
        classes: &'a [String],
        functions: &'a [String],
        concurrent: &'a [String],
    ) -> SendableFacts {
        SendableFacts {
            classes: classes.to_vec(),
            functions: functions.to_vec(),
            concurrent: concurrent.to_vec(),
        }
    }

    /// The pass sets the bits the mask named and answers one edit per bit; the same file twice
    /// is idempotent because the second run flips nothing.
    #[test]
    fn settle_directive_flags_edits_once() {
        let mut file = file(vec![
            Statement::Declaration(Declaration::Function(function("tick"))),
            Statement::Declaration(Declaration::Class(class("Box"))),
        ]);
        let sendable = facts(
            &["Box".to_string()],
            &["tick".to_string()],
            &["tick".to_string()],
        );
        let pass = PassFacts {
            const_enums: &[],
            emits_js: false,
            sendable: &sendable,
            import_values: None,
        };
        let first = run(&mut file, &pass).expect("nothing to refuse");
        assert_eq!(first.name, NAME);
        assert_eq!(
            first.edits, 3,
            "tick.sendable, tick.concurrent, Box.sendable"
        );
        let Declaration::Function(tick) = declaration_at(&file.statements, 0) else {
            panic!("first statement is a function");
        };
        assert!(tick.directives.sendable && tick.directives.concurrent);
        let Declaration::Class(class) = declaration_at(&file.statements, 1) else {
            panic!("second statement is a class");
        };
        assert!(class.directives.sendable && !class.directives.concurrent);

        let second = run(&mut file, &pass).expect("nothing to refuse");
        assert_eq!(second.edits, 0, "a second run flips no bit");
    }

    /// A flag another producer already set is not an edit: the pass ORs into the bits, it does
    /// not own them.
    #[test]
    fn a_preset_flag_is_not_an_edit() {
        let mut file = file(vec![Statement::Declaration(Declaration::Class(class(
            "Box",
        )))]);
        let Declaration::Class(preset) = declaration_at_mut(&mut file.statements, 0) else {
            panic!("a class");
        };
        preset.directives.sendable = true;
        let sendable = facts(&["Box".to_string()], &[], &[]);
        let pass = PassFacts {
            const_enums: &[],
            emits_js: false,
            sendable: &sendable,
            import_values: None,
        };
        assert_eq!(run(&mut file, &pass).expect("nothing to refuse").edits, 0);
    }

    /// A declaration the mask did not name is left alone.
    #[test]
    fn an_unnamed_declaration_is_not_edited() {
        let mut file = file(vec![Statement::Declaration(Declaration::Function(
            function("other"),
        ))]);
        let sendable = facts(&[], &["tick".to_string()], &[]);
        let pass = PassFacts {
            const_enums: &[],
            emits_js: false,
            sendable: &sendable,
            import_values: None,
        };
        assert_eq!(run(&mut file, &pass).expect("nothing to refuse").edits, 0);
        let Declaration::Function(other) = declaration_at(&file.statements, 0) else {
            panic!("a function");
        };
        assert!(!other.directives.sendable && !other.directives.concurrent);
    }

    /// The switch rule: unset, `=on`, `=1` are on; `=off` and `=0` are off. Split from `enabled`
    /// so this reading does not mutate the process environment other tests run in.
    #[test]
    fn the_switch_rule_reads_off_and_zero_as_off() {
        assert!(crate::aim::pass::enabled_from(None));
        assert!(crate::aim::pass::enabled_from(Some("on")));
        assert!(crate::aim::pass::enabled_from(Some("1")));
        assert!(!crate::aim::pass::enabled_from(Some("off")));
        assert!(!crate::aim::pass::enabled_from(Some("0")));
    }

    fn declaration_at(statements: &[Statement], index: usize) -> &Declaration {
        let Statement::Declaration(declaration) = &statements[index] else {
            panic!("statement {index} is a declaration");
        };
        declaration
    }

    fn declaration_at_mut(statements: &mut [Statement], index: usize) -> &mut Declaration {
        let Statement::Declaration(declaration) = &mut statements[index] else {
            panic!("statement {index} is a declaration");
        };
        declaration
    }
}
