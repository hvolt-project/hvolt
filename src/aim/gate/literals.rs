//! The literal spellings AIM keeps, with `frontend/expression.rs`'s exact fallbacks — the
//! comparison has to compute the same string the lowering stores, or a literal would differ
//! for the wrong reason.

use oxc_ast::ast as ox;

/// The literal spellings AIM keeps, with `frontend/expression.rs`'s exact fallbacks.
pub(super) fn numeric_raw(literal: &ox::NumericLiteral) -> String {
    literal
        .raw
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| literal.value.to_string())
}

pub(super) fn bigint_raw(literal: &ox::BigIntLiteral) -> String {
    literal
        .raw
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{}n", literal.value))
}

pub(super) fn regexp_raw(literal: &ox::RegExpLiteral) -> String {
    literal
        .raw
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("/{}/{}", literal.regex.pattern.text, literal.regex.flags))
}

/// `++x` and `x++` are different operators to a printer, and AIM keeps the flag, so the key
/// carries it.
pub(super) fn update_key(operator: &str, prefix: bool) -> String {
    format!("{}{operator}", if prefix { "pre " } else { "post " })
}
