//! What the corpus actually spells, counted — the evidence behind "the criterion covers this
//! shape", so a shape with zero occurrences is visible instead of assumed.

use std::collections::BTreeMap;

use super::record::Rec;

/// How the corpus spells the values group 3 compares.
///
/// The criterion handles every spelling because the key *is* the spelling; this census is the
/// evidence for which spellings the 1381 files actually contain, so a shape with zero
/// occurrences is visible instead of assumed. [`SHAPE_SOURCES`] is where the zeros are driven.
#[derive(Default)]
pub(super) struct SpellingCensus {
    pub(super) hex: usize,
    pub(super) binary: usize,
    pub(super) octal: usize,
    pub(super) exponent: usize,
    pub(super) separator: usize,
    pub(super) decimal: usize,
    pub(super) bigint_hex: usize,
    pub(super) bigint_other: usize,
    pub(super) escaped_string: usize,
    pub(super) escaped_template: usize,
    pub(super) regexp: usize,
    /// Operator tokens seen, with counts: `+`, `>>>=`, `typeof`, `in`, …
    pub(super) operators: BTreeMap<String, usize>,
}

impl SpellingCensus {
    pub(super) fn number(&mut self, raw: &str) {
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("0x") {
            self.hex += 1;
        } else if lower.starts_with("0b") {
            self.binary += 1;
        } else if lower.starts_with("0o") {
            self.octal += 1;
        } else if lower.contains('e') {
            self.exponent += 1;
        } else if raw.contains('_') {
            self.separator += 1;
        } else {
            self.decimal += 1;
        }
    }

    pub(super) fn bigint(&mut self, raw: &str) {
        if raw.to_ascii_lowercase().starts_with("0x") {
            self.bigint_hex += 1;
        } else {
            self.bigint_other += 1;
        }
    }

    /// Fold one record's key into the census.
    ///
    /// Escapes are counted from the *source* span, not the key: a string's key is the cooked
    /// value, which is exactly what makes `"\u0041"` and `"A"` compare equal — the case the
    /// comparison is there to catch lives on the source side.
    pub(super) fn see(&mut self, rec: &Rec, source: &str) {
        let Some(key) = &rec.key else {
            return;
        };
        let spelled = rec
            .span
            .and_then(|(start, end)| source.get(start as usize..end as usize))
            .unwrap_or("");
        match rec.kind {
            "Expression::Numeric" => self.number(key),
            "Expression::BigInt" => self.bigint(key),
            "Expression::String" if spelled.contains('\\') => self.escaped_string += 1,
            "Expression::Template" if spelled.contains('\\') => self.escaped_template += 1,
            "Expression::RegExp" => self.regexp += 1,
            "Expression::Unary"
            | "Expression::Binary"
            | "Expression::Logical"
            | "Expression::Assignment"
            | "Expression::Update" => {
                *self.operators.entry(key.clone()).or_default() += 1;
            }
            _ => {}
        }
    }

    pub(super) fn report(&self) -> String {
        let operators = self
            .operators
            .iter()
            .map(|(token, count)| format!("{token} x{count}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "  numeric spellings: 0x {hex}, 0b {binary}, 0o {octal}, exponent {exponent}, \
             separator {separator}, decimal {decimal}\n\
             \x20 bigint: 0x {bigint_hex}, other {bigint_other}\n\
             \x20 escaped: string {escaped_string}, template {escaped_template}; regexp {regexp}\n\
             \x20 operator tokens: {operators}",
            hex = self.hex,
            binary = self.binary,
            octal = self.octal,
            exponent = self.exponent,
            separator = self.separator,
            decimal = self.decimal,
            bigint_hex = self.bigint_hex,
            bigint_other = self.bigint_other,
            escaped_string = self.escaped_string,
            escaped_template = self.escaped_template,
            regexp = self.regexp,
            operators = if operators.is_empty() {
                "none".to_string()
            } else {
                operators
            },
        )
    }
}
