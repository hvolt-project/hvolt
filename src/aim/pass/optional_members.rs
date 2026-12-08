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
