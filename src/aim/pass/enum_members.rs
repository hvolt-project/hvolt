//! P3 `settle_enum_members`: the value TypeScript gives each `enum` member.
//!
//! `enum Mode { Off, On }` means `Off = 0, On = 1`: a member without an initializer takes the
//! previous member's value plus one, the first taking zero. An explicit initializer is evaluated
//! as the constant expression TypeScript checks it as — literals, references to earlier members
//! of the same enum, the arithmetic and bitwise families, parentheses — and a member whose value
//! is not a compile-time constant keeps no value and ends the implicit run.
//!
//! The text pass that wrote these values into the emitted source before this batch
//! (`enum_init::fill_enum_initializers`) is the oracle now (it is `#[cfg(test)]`); the fact
//! belongs on the node: [`crate::aim::node::EnumMember::value`]. The `init` the source spelled is
//! a different axis and is **not** touched — `B = A * 2` keeps `A * 2` as its initializer and
//! gains `value = 2`.
//!
//! The value's carrier is `ConstValue::{Number, String}`; the string is the **content** without
//! quotes (`aim::node`'s convention), because the quote is a spelling the back end chooses.
//!
//! Upstream: TypeScript's declaration emitter's enum arm (`bin/ark/build-mac/legacy_api8/src/
//! index.js`, the `case 258` visitor calling `updateEnumDeclaration` over `mapDefined(members,
//! …)`), whose value is the checker's `ts.getConstantValue(member)`. The operator table and its
//! JavaScript semantics are the ones `enum_init::apply` and `abc/body/literal.rs::enum_constant`
//! carry; this pass evaluates on AIM nodes, which is why the two other copies could stay
//! untouched (the back end's derivation remains the fallback for one batch of contrast).

use crate::aim::node::{
    AimFile, ConstValue, Declaration, EnumDeclaration, Expression, UnaryExpression,
};
use crate::aim::pass::{
    enabled, visit_declarations, DeclarationPosition, PassError, PassFacts, PassReport,
};

/// The pass name: the `AIM-PASS` log line and the `HVOLT_PASS_SETTLE_ENUM_MEMBERS` switch.
pub(crate) const NAME: &str = "settle_enum_members";

/// Settle every `enum` member's constant value, in place.
///
/// `edits` is the number of members whose `value` the pass filled; a second run over its own
/// output answers `edits == 0`, because a settled member keeps the value it carries.
pub(crate) fn run(file: &mut AimFile, _facts: &PassFacts<'_>) -> Result<PassReport, PassError> {
    if !enabled(NAME) {
        return Ok(PassReport {
            name: NAME,
            edits: 0,
        });
    }
    let mut edits = 0usize;
    visit_declarations(&mut file.statements, &mut |position| {
        // An `enum` is a `Declaration`; the two expression-shaped export-default kinds are the
        // other positions the walk hands out and own no members.
        let DeclarationPosition::Declaration(declaration) = position else {
            return;
        };
        let Declaration::Enum(enumeration) = declaration else {
            return;
        };
        edits += settle_enum(enumeration);
    });
    Ok(PassReport { name: NAME, edits })
}

/// One enum's members: fill `value` where the source left it open, and keep the implicit chain.
///
/// The chain state is the same one the token-side scanner carries (`next`): a number continues
/// at `value + 1`, a string or a member that is not a constant stops it. A member whose value is
/// already settled (a second run) keeps it and still advances the chain, which is what makes the
/// pass idempotent without a second evaluation rule.
fn settle_enum(enumeration: &mut EnumDeclaration) -> usize {
    let mut edits = 0usize;
    // The members declared before the current one, `(name, value)`. Only settled members are
    // here: a reference to a member that is not a constant is not a constant either.
    let mut settled: Vec<(String, ConstValue)> = Vec::with_capacity(enumeration.members.len());
    let mut next: Option<f64> = Some(0.0);
    for member in &mut enumeration.members {
        if member.value.is_none() {
            let value = match &member.init {
                // No initializer: the previous member's value plus one, the first taking zero.
                None => next.map(ConstValue::Number),
                Some(initializer) => constant(initializer, &settled),
            };
            if let Some(value) = value {
                member.value = Some(value);
                edits += 1;
            }
        }
        match &member.value {
            Some(ConstValue::Number(number)) => next = Some(number + 1.0),
            // TypeScript has no `"x" + 1`: a string member ends the implicit run.
            Some(ConstValue::String(_)) => next = None,
            // A member that is not a compile-time constant ends it as well.
            None => next = None,
        }
        if let Some(value) = &member.value {
            settled.push((member.name.clone(), value.clone()));
        }
    }
    edits
}

/// One member initializer as a constant, over the members declared before it.
///
/// The shape is the source-language rule, not the back end's projection: a value is a number or
/// a string literal, a reference to an earlier member of this enum, a parenthesized expression,
/// or one of the unary/binary operators below. Anything else is "not a compile-time constant"
/// and answers `None`.
fn constant(expression: &Expression, prior: &[(String, ConstValue)]) -> Option<ConstValue> {
    match expression {
        Expression::Numeric(literal) => parse_number(&literal.raw).map(ConstValue::Number),
        Expression::String(literal) => Some(ConstValue::String(literal.value.clone())),
        Expression::Identifier(identifier) => prior
            .iter()
            .find(|(name, _)| *name == identifier.name)
            .map(|(_, value)| value.clone()),
        Expression::Parenthesized(parenthesized) => constant(&parenthesized.expression, prior),
        Expression::Unary(unary) => constant_unary(unary, prior),
        Expression::Binary(binary) => {
            let left = constant(&binary.left, prior)?;
            let right = constant(&binary.right, prior)?;
            constant_binary(&binary.operator, left, right)
        }
        // `1 as number`, a call, a member read, a template: the reference leaves the member
        // without a value (and ends the run).
        _ => None,
    }
}

/// One unary operator, with the semantics `enum_init::unary` carries (`+ - ~`).
///
/// `+` answers its operand unchanged, including a string — the token-side rule this pass was
/// held to; the back end's own derivation refuses a non-number there, a difference the
/// equivalence gate only judges where the back end answers a value at all.
fn constant_unary(unary: &UnaryExpression, prior: &[(String, ConstValue)]) -> Option<ConstValue> {
    match unary.operator.as_str() {
        "+" => constant(&unary.argument, prior),
        "-" => match constant(&unary.argument, prior)? {
            ConstValue::Number(number) => Some(ConstValue::Number(-number)),
            ConstValue::String(_) => None,
        },
        "~" => match constant(&unary.argument, prior)? {
            // JavaScript's bitwise operators work on 32-bit integers: `~1` is `-2`.
            ConstValue::Number(number) => Some(ConstValue::Number(!(number as i32) as f64)),
            ConstValue::String(_) => None,
        },
        _ => None,
    }
}

/// One binary operator over two constants, with the JavaScript semantics of `enum_init::apply`.
fn constant_binary(operator: &str, left: ConstValue, right: ConstValue) -> Option<ConstValue> {
    let (ConstValue::Number(left), ConstValue::Number(right)) = (left, right) else {
        // TypeScript allows no arithmetic on strings, and `+` there is not a constant either.
        return None;
    };
    let value = match operator {
        "+" => left + right,
        "-" => left - right,
        "*" => left * right,
        "/" => {
            if right == 0.0 {
                return None;
            }
            left / right
        }
        "%" => {
            if right == 0.0 {
                return None;
            }
            left % right
        }
        "**" => left.powf(right),
        // The bitwise family is int32 in JavaScript, shift counts included.
        "<<" => ((left as i32) << (right as u32 & 31)) as f64,
        ">>" => ((left as i32) >> (right as u32 & 31)) as f64,
        ">>>" => ((left as i32) as u32 >> (right as u32 & 31)) as f64,
        "&" => ((left as i32) & (right as i32)) as f64,
        "|" => ((left as i32) | (right as i32)) as f64,
        "^" => ((left as i32) ^ (right as i32)) as f64,
        _ => return None,
    };
    // `10 ** 400` is `Infinity`, which is not a literal the reference writes.
    value.is_finite().then_some(ConstValue::Number(value))
}

/// A numeric literal, including the bases and the `_` separator TypeScript accepts.
///
/// The same reading `enum_init::parse_number` makes: `0x`/`0b`/`0o`, `_` separators, and a
/// `BigInt` (`10n`) is not a number literal this pass may settle.
fn parse_number(text: &str) -> Option<f64> {
    let digits = text.replace('_', "");
    let radix = |prefix: &str, base: u32| {
        digits
            .strip_prefix(prefix)
            .and_then(|rest| i64::from_str_radix(rest, base).ok())
            .map(|value| value as f64)
    };
    if let Some(value) = radix("0x", 16).or_else(|| radix("0X", 16)) {
        return Some(value);
    }
    if let Some(value) = radix("0b", 2).or_else(|| radix("0B", 2)) {
        return Some(value);
    }
    if let Some(value) = radix("0o", 8).or_else(|| radix("0O", 8)) {
        return Some(value);
    }
    if digits.ends_with('n') {
        return None;
    }
    digits.parse::<f64>().ok()
}
