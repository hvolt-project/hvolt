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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::node::{ModuleDeclaration, Statement};
    use crate::build::ets::sendable::SendableFacts;

    /// The pre-pass AIM of one source, lowered the way `aim_stage`'s `oxc` base lowers it: the
    /// tests judge the pass, not the front end. `ets2aim` leaves `value` empty for every member,
    /// which is the state production hands this pass.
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

    fn settle(file: &mut AimFile) -> usize {
        run(file, &PassFacts::none(&SendableFacts::default()))
            .expect("P3 runs")
            .edits
    }

    fn collect_enums<'a>(statements: &'a [Statement], found: &mut Vec<&'a EnumDeclaration>) {
        for statement in statements {
            match statement {
                Statement::Declaration(Declaration::Enum(enumeration)) => found.push(enumeration),
                Statement::Declaration(Declaration::Namespace(namespace)) => {
                    collect_enums(&namespace.body, found)
                }
                Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
                    if let Some(declaration) = &export.declaration {
                        match &**declaration {
                            Declaration::Enum(enumeration) => found.push(enumeration),
                            Declaration::Namespace(namespace) => {
                                collect_enums(&namespace.body, found)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn enumeration<'a>(file: &'a AimFile, name: &str) -> &'a EnumDeclaration {
        let mut found = Vec::new();
        collect_enums(&file.statements, &mut found);
        found
            .into_iter()
            .find(|enumeration| enumeration.name == name)
            .unwrap_or_else(|| panic!("no enum named {name}"))
    }

    fn numbers(enumeration: &EnumDeclaration) -> Vec<f64> {
        enumeration
            .members
            .iter()
            .map(|member| match member.value {
                Some(ConstValue::Number(number)) => number,
                Some(ConstValue::String(_)) => panic!("{} is a string member", member.name),
                None => panic!("{} has no value", member.name),
            })
            .collect()
    }

    fn string_value(enumeration: &EnumDeclaration, member: usize) -> &str {
        match &enumeration.members[member].value {
            Some(ConstValue::String(text)) => text,
            _ => panic!("no string value at member {member}"),
        }
    }

    fn missing(enumeration: &EnumDeclaration, member: usize) -> bool {
        enumeration.members[member].value.is_none()
    }

    #[test]
    fn settles_an_implicit_run_from_zero() {
        let mut file = lower("enum Mode {\n  Off,\n  On\n}\n");
        assert_eq!(settle(&mut file), 2);
        assert_eq!(numbers(enumeration(&file, "Mode")), vec![0.0, 1.0]);
    }

    #[test]
    fn folds_an_explicit_initializer_and_continues_the_run() {
        let mut file = lower("enum Level {\n  Low = 3,\n  Mid = Low * 2,\n  High\n}\n");
        assert_eq!(settle(&mut file), 3);
        assert_eq!(numbers(enumeration(&file, "Level")), vec![3.0, 6.0, 7.0]);
    }

    /// The value is a second field: the initializer the source spelled stays as written.
    #[test]
    fn keeps_the_written_initializer() {
        let mut file = lower("enum E {\n  A = 1,\n  B = A * 2\n}\n");
        settle(&mut file);
        let enumeration = enumeration(&file, "E");
        assert!(
            matches!(enumeration.members[1].init, Some(Expression::Binary(_))),
            "`A * 2` is kept as the initializer"
        );
    }

    #[test]
    fn reads_the_bases_and_separators_typescript_accepts() {
        let mut file = lower("enum E {\n  A = 0x10,\n  B = 0b101,\n  C = 0o17,\n  D = 1_000\n}\n");
        settle(&mut file);
        assert_eq!(
            numbers(enumeration(&file, "E")),
            vec![16.0, 5.0, 15.0, 1000.0]
        );
    }

    #[test]
    fn applies_the_bitwise_family_on_int32() {
        let mut file = lower(
            "enum E {\n  A = 1 << 31,\n  B = -1 >>> 0,\n  C = ~1,\n  D = (7 & 3) | 8 ^ 1\n}\n",
        );
        settle(&mut file);
        assert_eq!(
            numbers(enumeration(&file, "E")),
            vec![-2147483648.0, 4294967295.0, -2.0, ((7 & 3) | 8 ^ 1) as f64,]
        );
    }

    #[test]
    fn evaluates_parentheses_and_unary_minus() {
        let mut file = lower("enum E {\n  A = - (1 + 2),\n  B = +4\n}\n");
        settle(&mut file);
        assert_eq!(numbers(enumeration(&file, "E")), vec![-3.0, 4.0]);
    }

    #[test]
    fn a_string_member_ends_the_implicit_run() {
        let mut file = lower("enum Named {\n  X = 'x',\n  Y = 'y',\n  Z\n}\n");
        assert_eq!(settle(&mut file), 2, "only the string members are settled");
        let enumeration = enumeration(&file, "Named");
        assert_eq!(string_value(enumeration, 0), "x");
        assert_eq!(string_value(enumeration, 1), "y");
        assert!(
            missing(enumeration, 2),
            "an implicit member after a string has no value"
        );
    }

    #[test]
    fn a_non_constant_initializer_ends_the_run() {
        let mut file = lower("enum E {\n  A = call(),\n  B\n}\n");
        assert_eq!(settle(&mut file), 0);
        let enumeration = enumeration(&file, "E");
        assert!(missing(enumeration, 0));
        assert!(missing(enumeration, 1));
    }

    #[test]
    fn settles_exported_and_nested_enums() {
        let mut file =
            lower("export enum Outer { A }\nnamespace N {\n  export enum Inner { B = 2 }\n}\n");
        assert_eq!(settle(&mut file), 2);
        assert_eq!(numbers(enumeration(&file, "Outer")), vec![0.0]);
        assert_eq!(numbers(enumeration(&file, "Inner")), vec![2.0]);
    }

    #[test]
    fn the_second_run_edits_nothing() {
        let mut file = lower("enum Mode {\n  Off,\n  On = 5,\n  Later\n}\n");
        assert_eq!(settle(&mut file), 3);
        assert_eq!(settle(&mut file), 0, "idempotent");
    }

    /// The production lowering path (`aim_stage::aim_file`) runs the pass itself, so an
    /// exported enum arrives settled and a second run edits nothing.
    #[test]
    fn settles_through_the_production_lowering() {
        let source = "export enum EventKey {\n  LoadClashConfig\n}\n";
        let facts = SendableFacts::default();
        let mut file = crate::build::lower::aim_stage::aim_file(source, &facts)
            .expect("the production lowering covers an enum");
        assert_eq!(numbers(enumeration(&file, "EventKey")), vec![0.0]);
        assert_eq!(settle(&mut file), 0, "the lowering already ran the pass");
    }

    #[test]
    fn the_pass_name_is_the_switch_name() {
        assert_eq!(NAME, "settle_enum_members");
    }
}
#[cfg(test)]
mod corpus {
    use super::*;
    use crate::aim::pass::{visit_declarations, DeclarationPosition};
    use crate::build::ets::sendable::SendableFacts;

    fn const_values_equal(left: &ConstValue, right: &ConstValue) -> bool {
        match (left, right) {
            (ConstValue::Number(left), ConstValue::Number(right)) => left == right,
            (ConstValue::String(left), ConstValue::String(right)) => left == right,
            _ => false,
        }
    }

    /// P3's settled value equals the value the back end derives from the initializer alone
    /// (`abc/body/literal.rs::enum_member_values`), per member, over the corpus.
    ///
    /// The back end's derivation is the equivalence baseline `D11-DESIGN.md` §3.3 P3 names; it
    /// runs on a copy of the pre-pass file, so the two answers are computed independently. An
    /// enum the back end refuses (a member that is not a compile-time constant) has no baseline
    /// — it is counted, not compared — and its product behaviour is that same refusal.
    #[test]
    fn every_enum_member_value_equals_the_back_end_fallback() {
        let mut files = 0usize;
        let mut refused = 0usize;
        let mut enums = 0usize;
        let mut members = 0usize;
        let mut compared = 0usize;
        let mut unsettled = 0usize;
        let mut differ = 0usize;
        for path in crate::build::lower::enum_init::enum_corpus_paths() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let lowered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let alloc = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&alloc, &source, oxc_span::SourceType::ts()).parse();
                if parsed.panicked || !parsed.errors.is_empty() {
                    return None;
                }
                let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(&source);
                Some(
                    crate::build::lower::ets2aim::frontend::legacy::lower_program(
                        &ctx,
                        &parsed.program,
                    ),
                )
            }));
            let Some(Some(mut file)) = lowered.ok() else {
                refused += 1;
                continue;
            };
            // The baseline: what the back end would derive before the pass fills anything.
            let mut expected: Vec<Result<Vec<ConstValue>, &'static str>> = Vec::new();
            {
                let mut mirror = file.clone();
                visit_declarations(&mut mirror.statements, &mut |position| {
                    if let DeclarationPosition::Declaration(Declaration::Enum(enumeration)) =
                        position
                    {
                        expected.push(crate::aim::backend::abc::body::enum_member_values(
                            enumeration,
                        ));
                    }
                });
            }
            run(&mut file, &PassFacts::none(&SendableFacts::default())).expect("P3 runs");
            let mut settled: Vec<Vec<Option<ConstValue>>> = Vec::new();
            visit_declarations(&mut file.statements, &mut |position| {
                if let DeclarationPosition::Declaration(Declaration::Enum(enumeration)) = position {
                    settled.push(
                        enumeration
                            .members
                            .iter()
                            .map(|member| member.value.clone())
                            .collect(),
                    );
                }
            });
            assert_eq!(expected.len(), settled.len(), "{}", path.display());
            for (expected, settled) in expected.iter().zip(settled.iter()) {
                enums += 1;
                members += settled.len();
                let Ok(values) = expected else {
                    unsettled += 1;
                    continue;
                };
                compared += 1;
                let same = values.len() == settled.len()
                    && values
                        .iter()
                        .zip(settled.iter())
                        .all(|(expected, settled)| {
                            settled
                                .as_ref()
                                .is_some_and(|settled| const_values_equal(expected, settled))
                        });
                if !same {
                    differ += 1;
                    if differ <= 5 {
                        println!("ENUM-VALUE-DIFF {}", path.display());
                    }
                }
            }
            files += 1;
        }
        println!(
            "ENUM-VALUES files={files} enums={enums} compared={compared} members={members} \
             unsettled={unsettled} refused={refused} differ={differ}"
        );
        assert!(files > 0, "the corpus carries no `.ts` file with an enum");
        assert_eq!(
            differ, 0,
            "the settled value must be the back end's derivation"
        );
    }
}
