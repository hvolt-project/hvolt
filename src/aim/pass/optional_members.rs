//! P2 `settle_sendable_optional_members`: an optional member of a `@Sendable` class.
//!
//! `process_sendable.js::transformOptionalMemberForSendable` rewrites a class member the source
//! wrote `name?: T` into `name: T | undefined = undefined`, keeps an initializer the source
//! wrote (`init?: string = 'i'` -> `init: string | undefined = 'i'`), and reuses a union that
//! already names `undefined`. The text pass that did this (`sendable::optional_members`) is the
//! oracle now; the decision is here, on AIM nodes, and the staged text production still hands
//! `es2abc` is released from these nodes by `sendable::optional_member_edits`, applied by
//! `aim_stage` together with P3's enum edits.
//!
//! The two halves have different carriers:
//!
//! * the **value half** (`= undefined`) is a field initializer, so it is
//!   [`PropertyDefinition::init`] -- an expression node, with the zero span the design gives a
//!   node no source wrote (D11-DESIGN.md §3.1 clause 2);
//! * the **type half** (`T | undefined`) has no type text in AIM (S9-3 deleted the type
//!   carriers), so it travels as the projection the back end reads: `FieldType` (the field
//!   item's `TypeId`) and `FieldTypeMember` (the `AddFieldType` operand sequence). A union's
//!   operands are ORed (`abc/record.rs::field_type_bits`), and the widened union is
//!   `T`'s operands plus `undefined`; the `TypeFacts::descriptor` (`abc/lower.rs::type_name`'s
//!   input for a reference field) is widened to the same union.
//!
//! The flag half is P1's: this pass only settles classes whose
//! [`DirectiveFlags::sendable`](crate::aim::node::DirectiveFlags) bit is set, which is the
//! `@Sendable` the mask recorded (population A) or the decorator / constructor prologue the
//! front end read (populations B / C). That is why P2 runs after P1 in `aim_stage`'s chain.
//!
//! Upstream: the optional-member rewrite is ets-loader's (`process_sendable.js`, recorded in
//! `D11-DESIGN.md` §3.3 P2); `util/helpers.cpp:806-864` is the directive half P1 implements.

use crate::aim::node::{
    AimFile, AimSpan, ClassElement, Declaration, Expression, FieldKeyword, FieldType,
    FieldTypeMember, FieldTypeShape, Identifier, PropertyDefinition,
};
use crate::aim::pass::{
    enabled, visit_declarations, DeclarationPosition, PassError, PassFacts, PassReport,
};

/// The pass name: the `AIM-PASS` log line and the `HVOLT_PASS_SETTLE_SENDABLE_OPTIONAL_MEMBERS`
/// switch.
pub(crate) const NAME: &str = "settle_sendable_optional_members";

/// `any`'s `TypeId`, the code a union field type degrades to.
///
/// `aim::types::field_type_from_text` answers this for every spelling `builtin_type_code` cannot
/// read, and a union -- which always carries a `|` -- never can. Kept here as one named constant
/// so the projection the pass writes reads as the rule it is, not as a bare byte.
const TYPE_ANY: u8 = 0x0E;

/// Settle the optional members of every `@Sendable` class, in place.
///
/// `edits` is the number of members the pass rewrote; a second run over its own output answers
/// `edits == 0`, because a settled member is no longer `optional`.
pub(crate) fn run(file: &mut AimFile, _facts: &PassFacts<'_>) -> Result<PassReport, PassError> {
    if !enabled(NAME) {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    let mut edits = 0usize;
    visit_declarations(&mut file.statements, &mut |position| {
        let class = match position {
            DeclarationPosition::Declaration(Declaration::Class(class))
            | DeclarationPosition::ExportDefaultClass(class) => class,
            // Another declaration kind owns no class body: its position exists so the walk owns
            // the recursion, not because this pass reads it.
            _ => return,
        };
        if !class.directives.sendable {
            return;
        }
        for member in &mut class.members {
            let ClassElement::Property(property) = member else {
                continue;
            };
            edits += usize::from(settle_property(property));
        }
    });
    Ok(PassReport { name: NAME, edits })
}

/// `transformOptionalMemberForSendable` on one member; answer whether it was rewritten.
fn settle_property(property: &mut PropertyDefinition) -> bool {
    // The question token is the source fact this pass consumes: a member without one is not an
    // optional member, and the projection below is not widened for it.
    if !property.optional {
        return false;
    }
    property.optional = false;
    if property.init.is_none() {
        property.init = Some(Expression::Identifier(Identifier {
            name: "undefined".to_string(),
            span: AimSpan::default(),
        }));
    }
    if property.field_type_members.is_empty() {
        // `x?;` writes no annotation at all. The reference's `CreateFieldTypeBuffer` refuses
        // such a class (`Field in sendable class must have type annotation`), so there is no
        // projection to widen; the value half above is still settled.
        return true;
    }
    // A type that already names `undefined` at the union's own level is reused as written
    // (the reference looks for an `UndefinedKeyword` member and builds no second union).
    let already = property
        .field_type_members
        .iter()
        .any(|member| matches!(member, FieldTypeMember::Keyword(FieldKeyword::Undefined)));
    if !already {
        // The descriptor is the `abc/lower.rs::type_name` answer for this position. It can be
        // widened exactly only when the type has one readable operand: the inversion
        // (`aim::types::spelling_from_descriptor`) cannot reproduce the parentheses a function
        // type needs inside a union, and `FieldTypeMember::Unsupported` is exactly that shape.
        // A union also keeps its descriptor (it already names `undefined`).
        if property.field_type_members.len() == 1
            && !matches!(property.field_type_members[0], FieldTypeMember::Unsupported)
        {
            if let Some(descriptor) = &property.type_facts.descriptor {
                property.type_facts.descriptor = Some(union_descriptor(descriptor));
            }
        }
        property
            .field_type_members
            .push(FieldTypeMember::Keyword(FieldKeyword::Undefined));
    }
    // A union is a reference type for the field item: the built-in word cannot survive `|`, so
    // the code is `any` and the field is counted as degraded, which is what
    // `field_type_from_text` answers for the same widened spelling.
    property.field_type = FieldType {
        code: TYPE_ANY,
        shape: FieldTypeShape::Reference,
    };
    true
}

/// `abc/lower.rs::type_name`'s answer for `T | undefined`, from its answer for `T`.
///
/// A single built-in word answers its `pandasm` spelling (`f64`, `u1`, `i64`, `any`, `void`),
/// which [`crate::aim::types::spelling_from_descriptor`] inverts; every other single type is
/// already the `L<bytes>;` form. Feeding the recovered spelling back through
/// [`crate::aim::types::descriptor_from_text`] writes the union the way the reference's
/// `type_name` would read it (whitespace removed, `undefined` kept).
fn union_descriptor(descriptor: &str) -> String {
    let spelling = crate::aim::types::spelling_from_descriptor(descriptor);
    crate::aim::types::descriptor_from_text(&format!("{spelling} | undefined"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::ets::sendable::SendableFacts;

    /// The pre-pass AIM of one source, lowered exactly the way `aim_stage`'s `oxc` base does:
    /// the tests judge the pass, not the front end.
    fn lower(source: &str) -> AimFile {
        let alloc = oxc_allocator::Allocator::default();
        let parsed = oxc_parser::Parser::new(&alloc, source, oxc_span::SourceType::ts()).parse();
        assert!(
            !parsed.panicked && parsed.errors.is_empty(),
            "parse: {:?}",
            parsed.errors
        );
        let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(source);
        crate::build::lower::ets2aim::frontend::legacy::lower_program(&ctx, &parsed.program)
    }

    fn facts(classes: &[&str]) -> SendableFacts {
        SendableFacts {
            classes: classes.iter().map(|name| name.to_string()).collect(),
            functions: Vec::new(),
            concurrent: Vec::new(),
        }
    }

    /// A file P1 has already run on: the class flag is the fact P2 reads.
    fn after_p1(source: &str, classes: &[&str]) -> AimFile {
        let facts = facts(classes);
        let mut file = lower(source);
        crate::aim::pass::directives::run(&mut file, &PassFacts::none(&facts)).expect("P1 runs");
        file
    }

    fn settle(file: &mut AimFile) -> usize {
        run(file, &PassFacts::none(&SendableFacts::default()))
            .expect("P2 runs")
            .edits
    }

    fn class<'a>(file: &'a AimFile, name: &str) -> &'a crate::aim::node::ClassDeclaration {
        for statement in &file.statements {
            let crate::aim::node::Statement::Declaration(Declaration::Class(class)) = statement
            else {
                continue;
            };
            if class.name == name {
                return class;
            }
        }
        panic!("no class named {name}");
    }

    fn property<'a>(file: &'a AimFile, class_name: &str, key: &str) -> &'a PropertyDefinition {
        for member in &class(file, class_name).members {
            let ClassElement::Property(property) = member else {
                continue;
            };
            if property.key == key {
                return property;
            }
        }
        panic!("no property {key} in {class_name}");
    }

    fn init_name(property: &PropertyDefinition) -> Option<&str> {
        match property.init.as_ref()? {
            Expression::Identifier(identifier) => Some(identifier.name.as_str()),
            _ => None,
        }
    }

    #[test]
    fn settles_an_optional_member_of_a_sendable_class() {
        let mut file = after_p1("class Box {\n  value?: number;\n}\n", &["Box"]);
        assert_eq!(settle(&mut file), 1);
        let value = property(&file, "Box", "value");
        assert!(!value.optional, "the question token is gone");
        assert_eq!(init_name(value), Some("undefined"));
        assert_eq!(
            value.field_type_members,
            vec![
                FieldTypeMember::Keyword(FieldKeyword::Number),
                FieldTypeMember::Keyword(FieldKeyword::Undefined),
            ],
            "the union's operands are ORed, `undefined` included"
        );
        assert!(value.field_type.shape == FieldTypeShape::Reference);
        assert_eq!(value.field_type.code, TYPE_ANY);
        assert_eq!(
            value.type_facts.descriptor.as_deref(),
            Some("Lnumber|undefined;"),
            "the reference field's type name is the widened union"
        );
    }

    /// `= undefined` is a synthesized node: it has no source range (D11-DESIGN.md §3.1
    /// clause 2), so a debug carrier can never point it at bytes nobody wrote.
    #[test]
    fn the_synthesized_initializer_carries_no_span() {
        let mut file = after_p1("class Box {\n  value?: number;\n}\n", &["Box"]);
        settle(&mut file);
        let Some(Expression::Identifier(identifier)) =
            property(&file, "Box", "value").init.as_ref()
        else {
            panic!("the initializer is the synthesized identifier");
        };
        assert_eq!(identifier.name, "undefined");
        assert_eq!(identifier.span, AimSpan::default());
    }

    #[test]
    fn keeps_an_initializer_the_source_wrote() {
        let mut file = after_p1("class Box {\n  init?: string = 'i';\n}\n", &["Box"]);
        assert_eq!(settle(&mut file), 1);
        let init = property(&file, "Box", "init");
        assert!(!init.optional);
        assert!(
            matches!(init.init, Some(Expression::String(_))),
            "a written initializer is kept as written"
        );
        assert_eq!(
            init.field_type_members,
            vec![
                FieldTypeMember::Keyword(FieldKeyword::String),
                FieldTypeMember::Keyword(FieldKeyword::Undefined),
            ]
        );
        assert_eq!(
            init.type_facts.descriptor.as_deref(),
            Some("Lstring|undefined;")
        );
    }

    #[test]
    fn reuses_a_union_that_already_names_undefined() {
        let mut file = after_p1("class Box {\n  value?: number | undefined;\n}\n", &["Box"]);
        assert_eq!(settle(&mut file), 1);
        let value = property(&file, "Box", "value");
        assert_eq!(
            value.field_type_members,
            vec![
                FieldTypeMember::Keyword(FieldKeyword::Number),
                FieldTypeMember::Keyword(FieldKeyword::Undefined),
            ],
            "no second `undefined` operand"
        );
        assert_eq!(
            value.type_facts.descriptor.as_deref(),
            Some("Lnumber|undefined;"),
            "the descriptor the source lowered with is kept"
        );
        assert_eq!(init_name(value), Some("undefined"));
    }

    #[test]
    fn leaves_a_member_without_the_question_token_alone() {
        let mut file = after_p1("class Box {\n  plain: boolean = false;\n}\n", &["Box"]);
        assert_eq!(settle(&mut file), 0);
        let plain = property(&file, "Box", "plain");
        assert!(!plain.optional);
        assert!(matches!(plain.init, Some(Expression::Boolean(_))));
        assert_eq!(
            plain.field_type_members,
            vec![FieldTypeMember::Keyword(FieldKeyword::Boolean)]
        );
    }

    #[test]
    fn leaves_a_non_sendable_class_alone() {
        let mut file = after_p1("class Box {\n  value?: number;\n}\n", &[]);
        assert_eq!(settle(&mut file), 0);
        assert!(property(&file, "Box", "value").optional);
    }

    #[test]
    fn the_second_run_edits_nothing() {
        let mut file = after_p1(
            "class Box {\n  a?: number;\n  b?: string = 'x';\n}\n",
            &["Box"],
        );
        assert_eq!(settle(&mut file), 2);
        assert_eq!(settle(&mut file), 0, "idempotent");
    }

    #[test]
    fn settles_an_export_default_class_too() {
        let mut file = after_p1(
            "export default class Box {\n  value?: number;\n}\n",
            &["Box"],
        );
        assert_eq!(settle(&mut file), 1);
        let crate::aim::node::Statement::ModuleDeclaration(
            crate::aim::node::ModuleDeclaration::ExportDefault(export),
        ) = &file.statements[0]
        else {
            panic!("one export-default statement");
        };
        let crate::aim::node::ExportDefaultDeclarationKind::Class(class) = &export.declaration
        else {
            panic!("a class");
        };
        let ClassElement::Property(property) = &class.members[0] else {
            panic!("a property");
        };
        assert!(!property.optional);
        assert_eq!(init_name(property), Some("undefined"));
    }

    /// A function type projects to `FieldTypeMember::Unsupported`, and its descriptor cannot be
    /// widened exactly (the inversion drops the parentheses a union member needs). The value
    /// half is still settled; the operand sequence records the union as far as it can.
    #[test]
    fn an_unreadable_type_keeps_its_descriptor() {
        let mut file = after_p1("class Box {\n  cb?: () => void;\n}\n", &["Box"]);
        assert_eq!(settle(&mut file), 1);
        let cb = property(&file, "Box", "cb");
        assert!(!cb.optional);
        assert_eq!(init_name(cb), Some("undefined"));
        assert_eq!(
            cb.type_facts.descriptor.as_deref(),
            Some("L()=>void;"),
            "the parentheses the union would need are not recoverable"
        );
        assert!(cb
            .field_type_members
            .iter()
            .any(|member| matches!(member, FieldTypeMember::Keyword(FieldKeyword::Undefined))));
    }

    #[test]
    fn the_pass_name_is_the_switch_name() {
        assert_eq!(NAME, "settle_sendable_optional_members");
    }
}
