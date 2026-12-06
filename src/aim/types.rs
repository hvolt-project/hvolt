//! Type projection: one type position reduced to what a back end reads.
//!
//! The rule is the one `abc/lower.rs::field_type_code` implemented, written once here so the
//! back end reads one implementation instead of keeping two. AIM no longer stores a type's
//! source text (S9-3), so everything here works from the spelling alone: the producers hand in
//! the type's bytes, and the printer turns a [`crate::aim::node::TypeFacts`] back into the
//! spelling it was computed from.

use crate::aim::node::{FieldKeyword, FieldType, FieldTypeMember, FieldTypeShape};

/// The `TypeId` codes this module can produce.
///
/// Temporary duplicates of `abc/lower.rs`'s private `TYPE_*` constants: that file keeps its
/// own copy until the next batch switches it to reading `FieldType`. The set is exactly what
/// `field_type_code` can return -- `void` (written on a field), the three primitives a source
/// word names, and `any` for everything else. `0x00` (invalid) and `0x0D` (reference) are
/// never produced: the writer rejects both for a field.
const TYPE_VOID: u8 = 0x01;
const TYPE_U1: u8 = 0x02;
const TYPE_I64: u8 = 0x09;
const TYPE_F64: u8 = 0x0C;
const TYPE_ANY: u8 = 0x0E;

impl FieldType {
    /// No annotation at all: `any`, and nothing degraded.
    pub(crate) const fn none() -> Self {
        Self {
            code: TYPE_ANY,
            shape: FieldTypeShape::Absent,
        }
    }
}

/// [`field_type_from_annotation`] over the type's bytes: the same rule, without an
/// `aim::TypeAnnotation` in hand.
///
/// The gate's oxc side calls this with the `TSType`'s own range, so the expected `code:shape`
/// it prints is derived from the type structure, not copied from AIM's field.
pub(crate) fn field_type_from_text(raw: &str) -> FieldType {
    match builtin_type_code(raw.trim()) {
        // A field cannot be `void`; nothing else in the vocabulary is "no type".
        Some(TYPE_VOID) => FieldType {
            code: TYPE_ANY,
            shape: FieldTypeShape::VoidOnField,
        },
        Some(code) => FieldType {
            code,
            shape: FieldTypeShape::Primitive,
        },
        None => FieldType {
            code: TYPE_ANY,
            shape: FieldTypeShape::Reference,
        },
    }
}

// ---------------------------------------------------------------------------
// The S9-0 facts: descriptor and AddFieldType operands
// ---------------------------------------------------------------------------

/// The normalised descriptor of one type position: exactly `abc/lower.rs::type_name` (`:821`).
///
/// That function is the definition, not an illustration: a built-in word answers
/// `type_spelling`'s `pandasm` spelling (`number` -> `f64`, `boolean` -> `u1`, `bigint` ->
/// `i64`, `any` / `unknown` -> `any`, `void` -> `void`), and every other spelling answers
/// `L<the same bytes, whitespace removed>;`. The design's prose says "built-in words answer
/// their source word"; the source says spelling, and the source wins -- `method_signature` and
/// `SkeletonType` are compared byte for byte by S9-2 (`S9-DESIGN.md` section 4, S9-2 item 3).
pub(crate) fn descriptor_from_text(raw: &str) -> String {
    let raw = raw.trim();
    match builtin_type_code(raw) {
        Some(code) => String::from(type_spelling(code)),
        None => format!("L{};", raw.split_whitespace().collect::<String>()),
    }
}

/// The source spelling a [`descriptor_from_text`] descriptor stands for.
///
/// The fallback for a [`crate::aim::node::TypeFacts`] value that kept no source bytes
/// ([`crate::aim::node::TypeFacts::spelling`]):
/// the printer reads the kept spelling first, because the normalisation this undoes is lossy.
/// It removes the whitespace, so the inversion can answer one name where the source wrote two
/// tokens (`valueisstring` for `value is string`) -- and a name is a different program.
///
/// The inverse of that function for every spelling it can produce: a built-in word answers the
/// source word (`f64` -> `number`, `u1` -> `boolean`, `i64` -> `bigint`, `any` -> `any`,
/// `void` -> `void`; `unknown` folded into `any` cannot be told apart, and does not need to be
/// -- both project to the same [fact set](crate::aim::node::TypeFacts)), and every other
/// descriptor answers the bytes between `L` and `;`. A descriptor that is not one of those
/// shapes is returned unchanged so a caller never prints nothing where the source had a type.
pub(crate) fn spelling_from_descriptor(descriptor: &str) -> String {
    match descriptor {
        "void" => String::from("void"),
        "u1" => String::from("boolean"),
        "i64" => String::from("bigint"),
        "any" => String::from("any"),
        "f64" => String::from("number"),
        other => match other
            .strip_prefix('L')
            .and_then(|rest| rest.strip_suffix(';'))
        {
            Some(spelling) => String::from(spelling),
            None => String::from(other),
        },
    }
}

/// `abc/lower.rs::type_spelling`'s table, copied so the descriptor cannot drift from the
/// signature it replaces.
fn type_spelling(code: u8) -> &'static str {
    match code {
        0x01 => "void",
        0x02 => "u1",
        0x03 => "i8",
        0x04 => "u8",
        0x05 => "i16",
        0x06 => "u16",
        0x07 => "i32",
        0x08 => "u32",
        0x09 => "i64",
        0x0A => "u64",
        0x0B => "f32",
        0x0C => "f64",
        // `any` is the fallback for `reference`, the only other code in the vocabulary.
        _ => "any",
    }
}

/// The `AddFieldType` operand sequence of one annotation:
/// `abc/record.rs::field_type_bits`'s split, moved to the producer (S9-0).
///
/// `abc/record.rs::union_members` + `single_field_type` are the definition: the top-level `|`
/// operands of the spelling, in source order, each classified keyword-first and
/// reference-second. A spelling either of them refuses becomes
/// [`FieldTypeMember::Unsupported`], which makes the consumer refuse the buffer exactly as
/// `field_type_bits` answering `None` does today.
pub(crate) fn field_type_members_from_text(raw: &str) -> Vec<FieldTypeMember> {
    let Some(members) = union_members(raw.trim()) else {
        return vec![FieldTypeMember::Unsupported];
    };
    members
        .into_iter()
        .map(|member| match member {
            "number" => FieldTypeMember::Keyword(FieldKeyword::Number),
            "string" => FieldTypeMember::Keyword(FieldKeyword::String),
            "boolean" => FieldTypeMember::Keyword(FieldKeyword::Boolean),
            "bigint" => FieldTypeMember::Keyword(FieldKeyword::BigInt),
            "null" => FieldTypeMember::Keyword(FieldKeyword::Null),
            "undefined" => FieldTypeMember::Keyword(FieldKeyword::Undefined),
            other => match reference_name(other) {
                Some(name) => FieldTypeMember::Reference {
                    qualified: name.contains('.'),
                    name: String::from(name),
                },
                None => FieldTypeMember::Unsupported,
            },
        })
        .collect()
}

/// `abc/record.rs::union_members`: the top-level `|` operands, trimmed; `None` when the
/// spelling is not a type expression this walk can read (unbalanced bracket / quote, empty
/// operand).
fn union_members(raw: &str) -> Option<Vec<&str>> {
    let mut members: Vec<&str> = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    for (index, character) in raw.char_indices() {
        match quote {
            Some(open) => {
                if character == open {
                    quote = None;
                }
            }
            None => match character {
                '\'' | '"' | '`' => quote = Some(character),
                '<' | '(' | '[' | '{' => depth += 1,
                '>' | ')' | ']' | '}' => depth = depth.checked_sub(1)?,
                '|' if depth == 0 => {
                    members.push(raw[start..index].trim());
                    start = index + 1;
                }
                _ => {}
            },
        }
    }
    if quote.is_some() || depth != 0 {
        return None;
    }
    members.push(raw[start..].trim());
    members
        .iter()
        .all(|member| !member.is_empty())
        .then_some(members)
}

/// `abc/record.rs::reference_name`: the name of a `TSTypeReference` with a **trailing** type
/// argument list removed, or `None` when the spelling is not a reference at all.
fn reference_name(member: &str) -> Option<&str> {
    let trimmed = member.trim();
    let end = match trimmed.find('<') {
        Some(open) => {
            if !trimmed.ends_with('>') {
                return None;
            }
            open
        }
        None => trimmed.len(),
    };
    let name = trimmed[..end].trim();
    if name.is_empty() {
        return None;
    }
    let plain = name
        .chars()
        .all(|c| c == '_' || c == '$' || c == '.' || c.is_alphanumeric());
    plain.then_some(name)
}

/// The `TypeId` code of a source type word, or `None` when the type is a reference.
///
/// The same five words `abc/lower.rs::builtin_type_code` accepts, and no others: `string` is
/// not a primitive here (it is a reference, `Lstring;`), and neither is any array or union.
fn builtin_type_code(raw: &str) -> Option<u8> {
    match raw {
        "number" => Some(TYPE_F64),
        "boolean" => Some(TYPE_U1),
        "bigint" => Some(TYPE_I64),
        "any" | "unknown" => Some(TYPE_ANY),
        "void" => Some(TYPE_VOID),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_descriptor_is_abc_lowers_type_name() {
        // `abc/lower.rs::type_name` on the same spellings.
        assert_eq!(descriptor_from_text("number"), "f64");
        assert_eq!(descriptor_from_text(" boolean "), "u1");
        assert_eq!(descriptor_from_text("bigint"), "i64");
        assert_eq!(descriptor_from_text("unknown"), "any");
        assert_eq!(descriptor_from_text("void"), "void");
        assert_eq!(descriptor_from_text("string"), "Lstring;");
        assert_eq!(descriptor_from_text("ConstMix.A"), "LConstMix.A;");
        assert_eq!(
            descriptor_from_text("Map<string, number>"),
            "LMap<string,number>;"
        );
        assert_eq!(descriptor_from_text("string | number"), "Lstring|number;");
    }

    #[test]
    fn the_members_are_abc_records_operands() {
        use crate::aim::node::FieldKeyword as K;
        assert_eq!(
            field_type_members_from_text("number"),
            vec![FieldTypeMember::Keyword(K::Number)]
        );
        assert_eq!(
            field_type_members_from_text("string | number"),
            vec![
                FieldTypeMember::Keyword(K::String),
                FieldTypeMember::Keyword(K::Number)
            ]
        );
        assert_eq!(
            field_type_members_from_text("ConstMix.A"),
            vec![FieldTypeMember::Reference {
                qualified: true,
                name: String::from("ConstMix.A"),
            }]
        );
        assert_eq!(
            field_type_members_from_text("Foo<Bar>"),
            vec![FieldTypeMember::Reference {
                qualified: false,
                name: String::from("Foo"),
            }]
        );
        // An unbalanced bracket is refused, as `field_type_bits` refuses it.
        assert_eq!(
            field_type_members_from_text("Foo<"),
            vec![FieldTypeMember::Unsupported]
        );
    }
}
