//! P4 `settle_const_enum_uses`: the literal a `const enum` member stands for, at its value uses.
//!
//! A `const enum` has no runtime object. TypeScript erases the declaration and substitutes every
//! constant member's value where the source read it (`fixtures/const-enum-inline`,
//! `fixtures/const-enum-import`: `Text.fontSize(ConstKind.A)` becomes `Text.fontSize(1)`, while a
//! member named in a **type** position stays `ConstMix.A`). The text pass that wrote those
//! literals before this batch (`enum_init::fill_enum_initializers`) is the oracle now; the fact
//! belongs on the node.
//!
//! **Two phases**, because the table is a project fact and one file cannot answer it alone — the
//! same reason `enum_init::collect_const_enums` read every source before any file was lowered:
//!
//! 1. [`collect`] walks every file's settled AIM (after P3 filled `EnumMember::value`) and builds
//!    `name → [(member, literal)]`. A name declared twice with different members is dropped: at a
//!    use site there is no way to tell which declaration is meant, and a wrong literal is worse
//!    than none. That is the rule the retired text pass applied.
//! 2. [`run`] rewrites one file against those tables: a `Name.Member` **value** read becomes the
//!    member's literal.
//!
//! A name this file declares itself wins over the project entry of the same name: module scope is
//! what a use site means. A use in a type position does not exist in AIM (S9-3 removed the type
//! nodes), so there is no type position to skip; the one text carrier the tree keeps
//! (`Statement::Declaration(Declaration::Interface | Declaration::TypeAlias)` is a binding and
//! a range; the transitional `Statement::PendingDeclaration`) is raw source, and the walk does
//! not enter it.
//!
//! The JavaScript half is **not** an exception: a file the reference emits as JavaScript has no
//! runtime object for a `const enum`, so its uses are values exactly like everywhere else, and P5
//! (`js_half_emit`, which runs after this pass) drops the declaration. D11-2/D11-3 skipped that
//! branch because the text emit read the member's **text** — P5 reads P3's settled value instead,
//! which removes the reason (`D11-4-JS-HALF.md` §1: the skip was a regression against the
//! pre-D11 chain, not a pre-existing difference).
//!
//! A substituted literal keeps the **span** of the access it replaces. That is a replacement, not
//! a synthesized node: it stands for a source region, and the text release
//! (`enum_init::const_enum_uses_edits`) reads exactly that position to put the literal back into
//! the staged text the assembler still re-lowers before D11-6 retires that bridge. A node the
//! pass builds from nothing (P2's `= undefined`) still gets a zero span — this one is not built
//! from nothing.
//!
//! Upstream: TypeScript's `const enum` transform
//! (`transformTypeExportImportAndConstEnumInTypeScript` → `visitConstEnum`), which replaces the
//! **whole** access, so `K.A.toString()` becomes `(7).toString()`; the member values themselves
//! are P3's (`ts.getConstantValue(member)`).

use crate::aim::node::{
    AimFile, ConstValue, Declaration, EnumMember, Expression, NumericLiteral, StringLiteral,
};
use crate::aim::pass::{
    enabled, visit_declarations, visit_expressions, DeclarationPosition, PassError, PassFacts,
    PassReport,
};
use crate::aim::span::AimSpan;
use crate::build::lower::enum_init::{canonical_literal, member_literal, ConstEnumTable};

/// The pass name: the `AIM-PASS` log line and the `HVOLT_PASS_SETTLE_CONST_ENUM_USES` switch.
pub(crate) const NAME: &str = "settle_const_enum_uses";

/// Phase 1: the `const enum` tables the given files declare, as the project's table.
///
/// Each file is its settled AIM plus the text it was lowered from: the AIM answers the members
/// and P3's values, the text answers the **spelling** a string member keeps (AIM stores the
/// content, not the quotes, and the reference re-emits the source's spelling at the use site).
pub(crate) fn collect<'a>(
    files: impl IntoIterator<Item = (&'a mut AimFile, &'a str)>,
) -> Vec<ConstEnumTable> {
    let mut table: Vec<ConstEnumTable> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    for (file, source) in files {
        let declared = tables_of(file, &mut |member, value| {
            member_literal(value, member.init.as_ref(), source)
        });
        for (name, members) in declared {
            if ambiguous.contains(&name) {
                continue;
            }
            match table.iter().position(|(known, _)| *known == name) {
                None => table.push((name, members)),
                // The same declaration read twice (a file staged next to its golden) is not a
                // conflict: the members have to agree exactly.
                Some(at) if table[at].1 == members => {}
                Some(_) => {
                    table.retain(|(known, _)| *known != name);
                    ambiguous.push(name);
                }
            }
        }
    }
    table
}

/// Phase 2: inline every constant member value at its `Name.Member` value use, in place.
///
/// `edits` is the number of uses the pass replaced; a second run over its own output answers
/// `edits == 0`, because a substituted literal is a leaf and no member access is left.
pub(crate) fn run(file: &mut AimFile, facts: &PassFacts<'_>) -> Result<PassReport, PassError> {
    if !enabled(NAME) {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    // A file the reference emits as JavaScript is **in** this pass's slice, and that is the
    // fix D11-4 carries: the emit has no runtime object for a `const enum`, so the use has to be
    // the value before P5 drops the declaration (`D11-DESIGN.md` §3.3 P5). The text half D11-2
    // left in place for that branch inlined the same uses (`fill_enum_initializers`), and the
    // carve-out that skipped them here was a regression the probes caught — `probe-tsnocheck-ts`
    // staged `E.A` against the reference's `7` (`D11-4-JS-HALF.md` §1).
    // The file's own declarations first: a use site resolves in module scope before the project
    // table. `canonical_literal` is enough here — the pass needs the *value* to build the node,
    // and the text release spells the literal from the source.
    let local = tables_of(file, &mut |_, value| canonical_literal(value));
    let mut edits = 0usize;
    visit_expressions(file, &mut |expression| {
        let Some((name, property, span)) = member_read(expression) else {
            return;
        };
        let Some(literal) = decide(&local, facts.const_enums, &name, &property) else {
            return;
        };
        let Some(replacement) = substitution(&literal, span) else {
            return;
        };
        *expression = replacement;
        edits += 1;
    });
    Ok(PassReport { name: NAME, edits })
}

/// The `Name.Member` a value read spells, if the node is one.
///
/// `K?.A` is the reference's conditional access, not a `const enum` read. `K.A.toString()` is two
/// reads: the outer one names a real object, the inner one is the member read, and the reference
/// replaces the inner one (`visitConstEnum` walks up from the base).
fn member_read(expression: &Expression) -> Option<(String, String, AimSpan)> {
    let Expression::StaticMember(member) = expression else {
        return None;
    };
    if member.optional {
        return None;
    }
    let Expression::Identifier(object) = member.object.as_ref() else {
        return None;
    };
    Some((object.name.clone(), member.property.clone(), member.span))
}

/// The `const enum` tables one file declares, spelled by `literal`.
///
/// A declaration goes into the table only when P3 settled **every** member: a member that is not
/// a compile-time constant ends the table, exactly the `complete` flag the retired scanner kept,
/// because such a member is not inlinable and a use of it has to stay as written.
///
/// `enum_init`'s text release reads the same tables off the same nodes, so this is the one walk
/// both sides of the bridge use.
pub(crate) fn tables_of(
    file: &mut AimFile,
    literal: &mut dyn FnMut(&EnumMember, &ConstValue) -> String,
) -> Vec<ConstEnumTable> {
    let mut tables: Vec<ConstEnumTable> = Vec::new();
    visit_declarations(&mut file.statements, &mut |position| {
        let DeclarationPosition::Declaration(Declaration::Enum(enumeration)) = position else {
            return;
        };
        if !enumeration.is_const || enumeration.members.is_empty() {
            return;
        }
        let mut members = Vec::with_capacity(enumeration.members.len());
        for member in &enumeration.members {
            let Some(value) = member.value.as_ref() else {
                return;
            };
            members.push((member.name.clone(), literal(member, value)));
        }
        tables.push((enumeration.name.clone(), members));
    });
    tables
}

/// The literal a `Name.Member` read names, with the file's own table shadowing the project's.
fn decide(
    local: &[ConstEnumTable],
    project: &[ConstEnumTable],
    name: &str,
    property: &str,
) -> Option<String> {
    let table = local
        .iter()
        .find(|(known, _)| known == name)
        .or_else(|| project.iter().find(|(known, _)| known == name))?;
    table
        .1
        .iter()
        .find(|(member, _)| member == property)
        .map(|(_, literal)| literal.clone())
}

/// The node a substituted use becomes, carrying the span of the access it replaces.
///
/// The value's *spelling* is not the node's business: a string member's literal is spelled the
/// way its declaration spelled it, and only the text release needs that (`member_literal`). What
/// the tree carries is the value — a number, or a string's content — so the AIM pass answers the
/// same tree from either base.
fn substitution(literal: &str, span: AimSpan) -> Option<Expression> {
    let quoted = literal
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            literal
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        });
    if let Some(quoted) = quoted {
        return Some(Expression::String(StringLiteral {
            value: quoted.to_string(),
            span,
        }));
    }
    literal.parse::<f64>().ok().map(|_| {
        Expression::Numeric(NumericLiteral {
            raw: literal.to_string(),
            span,
        })
    })
}
