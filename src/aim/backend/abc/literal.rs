//! Literal arrays: the region `scopeNames`, the module record, class buffers and method
//! signatures all land in.
//!
//! There is no `LiteralArrayIndex` in an API 12+ file (the header pair is the `0xFFFFFFFF`
//! sentinel), so a literal array is reachable only through an **absolute file offset**: the
//! two literal-array-valued fields of a record (`scopeNames`, `moduleRecordIdx`) and the
//! `literalarray_id` operand of `defineclasswithbuffer` / `createobjectwithbuffer` /
//! `newlexenvwithname`. Nothing enumerates them.
//!
//! # Two encodings, both measured on the corpus
//!
//! `work/migrate-align/AIM2ABC-RECORD.md` §2 has the readings; 806/806 record classes in
//! `fixtures/*/actual/modules.abc` decode with these two rules, and for every one of them the
//! decoded byte stream ends exactly on the next item in the file (no gap, no overlap).
//!
//! ## Tagged (`LiteralArray`)
//!
//! ```text
//! u32 count          count = 2 × the number of values, i.e. every value costs two "literals"
//! [tag u8][payload]  payload immediately after the tag, no padding:
//!                      0x01 BOOL             1 byte
//!                      0x02 INTEGER          4
//!                      0x05 STRING           4  (a StringItem offset)
//!                      0x06 METHOD           4  (a method item offset)
//!                      0x09 METHODAFFILIATE  2
//! ```
//!
//! The `count = 2 × values` rule is the assembler's own representation (`ark_disasm` prints
//! one tag literal and one value literal per element, and `EnumerateLiteralVals` walks the
//! file two steps at a time). `scopeNames` is a plain array of `STRING` values.
//!
//! ## Module record (the value of `moduleRecordIdx`)
//!
//! **Tagless**: `u32 count` is the number of *values*, and each value's width is fixed by the
//! module-record grammar below -- every count and every id is 4 bytes, every
//! `method_affiliate` is 2. There is no tag byte anywhere in the item. This is the one place
//! where the two encodings disagree, and it is not a mistake in the decoder: interpreting the
//! item as tagged makes the first "value" 0xCE000000 and walks off the item.
//!
//! ```text
//! u32 num_requests          then num_requests × u32 string offset
//! u32 num_regular           then per entry: u32 local, u32 import, u16 request idx
//! u32 num_namespace         then per entry: u32 local, u16 request idx
//! u32 num_local_exports     then per entry: u32 local, u32 export
//! u32 num_indirect_exports  then per entry: u32 export, u32 import, u16 request idx
//! u32 num_star_exports      then per entry: u16 request idx
//! ```
//!
//! The grammar is `es2panda/compiler/core/emitter/moduleRecordEmitter.cpp`'s emission order;
//! the widths are what the bytes show. A record with no imports and no exports is the six
//! zero counts (28 bytes total), which is the most common shape in the corpus.

use super::reader::ParseError;
use super::ID_SIZE;

/// `LiteralTag::BOOL` -- 1-byte payload.
pub(crate) const TAG_BOOL: u8 = 0x01;
/// `LiteralTag::INTEGER` -- 4-byte payload. `INTEGER_8` shares `TAGVALUE` (0x00), 1 byte.
pub(crate) const TAG_INTEGER: u8 = 0x02;
/// `LiteralTag::DOUBLE` -- 8-byte IEEE-754 bit pattern
/// (`runtime_core/libpandafile/literal_data_accessor.h:32`,
/// `literal_data_accessor-inl.h:59-63`).
pub(crate) const TAG_DOUBLE: u8 = 0x04;
/// `LiteralTag::STRING` -- 4-byte `StringItem` offset.
pub(crate) const TAG_STRING: u8 = 0x05;
/// `LiteralTag::METHOD` -- 4-byte method item offset.
pub(crate) const TAG_METHOD: u8 = 0x06;
/// `LiteralTag::METHODAFFILIATE` -- 2-byte payload.
pub(crate) const TAG_METHOD_AFFILIATE: u8 = 0x09;
/// `LiteralTag::LITERALARRAY` -- 4-byte offset of another literal array (class buffers nest).
pub(crate) const TAG_LITERAL_ARRAY: u8 = 0x18;
/// `LiteralTag::TAGVALUE` doubles as `INTEGER_8`: a 1-byte integer.
pub(crate) const TAG_VALUE: u8 = 0x00;

/// `LiteralTag::NULLVALUE` (`runtime_core/libpandafile/literal_data_accessor.h:65`, `0xff`),
/// whose payload is one byte read as `uint8_t`
/// (`libpandafile/literal_data_accessor-inl.h:88-92`, `assembler/assembly-literals.h:45-56`).
///
/// Two different things are written with it, and the bytes cannot tell them apart:
/// `CreateLiteral` returns the value's own `NullLiteral` for a constant `null`
/// (`util/helpers.cpp:399-410`), and it returns a fresh `NullLiteral` placeholder for a
/// property value it does not compile into the buffer
/// (`ir/expressions/objectExpression.cpp:262`). Which one it is, is carried by the producer's
/// `compiled` bitset, not by the literal array.
pub(crate) const TAG_NULL_VALUE: u8 = 0xff;

/// One element of a tagged literal array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiteralValue {
    /// An `INTEGER`: counts, slot numbers, small flags.
    Integer(u32),
    /// A `STRING`: a name, kept as text and interned by whoever writes the file.
    Str(String),
    /// A `METHOD`: a method item, by name (`ark_disasm` prints it as `method:…#name`).
    Method(String),
    /// A `METHODAFFILIATE`: a 16-bit index, typically into the module record's requests.
    MethodAffiliate(u16),
    /// A `BOOL`.
    Bool(bool),
    /// A `DOUBLE`: the 64-bit IEEE-754 pattern of a number literal whose value is not an
    /// `INTEGER` (`NumberLiteral::Tag()`, `ir/expressions/literals/numberLiteral.h`). The bits
    /// are kept rather than the `f64` so the value compares and writes exactly.
    Double(u64),
    /// A `NULLVALUE`: a constant `null`, or the placeholder the object-literal buffer leaves
    /// for a property value that is compiled after the buffer is already in the accumulator.
    Null,
    /// A `LITERALARRAY`: a **reference to another literal array** of the same record, held as
    /// the position of that literal in `SkeletonProgram::literals`.
    ///
    /// `ClassDefinition::CreateClassPublicBuffer` appends one to every **sendable** class
    /// buffer -- `TaggedLiteral(LiteralTag::LITERALARRAY, "<record>_<fieldTypeBufIdx>")`
    /// (`ir/base/classDefinition.cpp:206-214`) -- so the buffer names the field-type array
    /// `CreateFieldTypeBuffer` created just before it (`:679-681`). The file stores the
    /// referenced array's absolute offset, which only the writer's layout knows; the producer
    /// spells it as a frontend `litId`, so the source-level fact kept here is the target index
    /// and [`LiteralArray::write`] resolves it.
    LiteralArrayRef(usize),
}

impl LiteralValue {
    /// Tag byte plus payload width, as they are written.
    pub(crate) fn tagged_len(&self) -> usize {
        1 + match self {
            LiteralValue::Bool(_) | LiteralValue::Null => 1,
            LiteralValue::Double(_) => 8,
            LiteralValue::MethodAffiliate(_) => 2,
            LiteralValue::Integer(_)
            | LiteralValue::Str(_)
            | LiteralValue::Method(_)
            | LiteralValue::LiteralArrayRef(_) => 4,
        }
    }
}

/// A tagged literal array (`LiteralArray` in the file format).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LiteralArray {
    pub(crate) values: Vec<LiteralValue>,
}

impl LiteralArray {
    pub(crate) fn new(values: Vec<LiteralValue>) -> LiteralArray {
        LiteralArray { values }
    }

    /// An array of strings, the shape `scopeNames` has.
    pub(crate) fn of_names<S: AsRef<str>>(names: &[S]) -> LiteralArray {
        LiteralArray {
            values: names
                .iter()
                .map(|name| LiteralValue::Str(String::from(name.as_ref())))
                .collect(),
        }
    }

    /// The `count` word: two literals per value.
    pub(crate) fn count(&self) -> u32 {
        2 * self.values.len() as u32
    }

    /// Encoded size: the count word plus every tagged value.
    pub(crate) fn size(&self) -> usize {
        ID_SIZE as usize
            + self
                .values
                .iter()
                .map(LiteralValue::tagged_len)
                .sum::<usize>()
    }

    /// Append the item. `string_off` / `method_off` / `literal_off` turn a name or a literal
    /// index into the absolute offset the file stores; all three are the caller's business
    /// because only it knows the layout.
    pub(crate) fn write(
        &self,
        out: &mut Vec<u8>,
        string_off: &dyn Fn(&str) -> u32,
        method_off: &dyn Fn(&str) -> u32,
        literal_off: &dyn Fn(usize) -> u32,
    ) {
        out.extend_from_slice(&self.count().to_le_bytes());
        for value in &self.values {
            match value {
                LiteralValue::Integer(v) => {
                    out.push(TAG_INTEGER);
                    out.extend_from_slice(&v.to_le_bytes());
                }
                LiteralValue::Str(s) => {
                    out.push(TAG_STRING);
                    out.extend_from_slice(&string_off(s).to_le_bytes());
                }
                LiteralValue::Method(s) => {
                    out.push(TAG_METHOD);
                    out.extend_from_slice(&method_off(s).to_le_bytes());
                }
                LiteralValue::MethodAffiliate(v) => {
                    out.push(TAG_METHOD_AFFILIATE);
                    out.extend_from_slice(&v.to_le_bytes());
                }
                LiteralValue::Bool(v) => {
                    out.push(TAG_BOOL);
                    out.push(u8::from(*v));
                }
                LiteralValue::Null => {
                    out.push(TAG_NULL_VALUE);
                    out.push(0);
                }
                LiteralValue::LiteralArrayRef(index) => {
                    out.push(TAG_LITERAL_ARRAY);
                    out.extend_from_slice(&literal_off(*index).to_le_bytes());
                }
                LiteralValue::Double(bits) => {
                    out.push(TAG_DOUBLE);
                    out.extend_from_slice(&bits.to_le_bytes());
                }
            }
        }
    }
}

/// The module record: what `moduleRecordIdx` points at.
///
/// Ordering is the emitter's, not ours: requests in source order of first use, then regular
/// imports and local exports **sorted by local name** (the emitter walks a `std::map` keyed
/// on the local name), then the namespace, indirect and star sections.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModuleRecord {
    /// Module request sources, by request index.
    pub(crate) requests: Vec<String>,
    /// `(local_name, import_name, request index)` for `import {a as b} from "…"`.
    pub(crate) regular: Vec<(String, String, u16)>,
    /// `(local_name, request index)` for `import * as ns from "…"`.
    pub(crate) namespace: Vec<(String, u16)>,
    /// `(local_name, export_name)` for a declaration the module exports.
    pub(crate) local_exports: Vec<(String, String)>,
    /// `(export_name, import_name, request index)` for `export {a as b} from "…"`.
    pub(crate) indirect_exports: Vec<(String, String, u16)>,
    /// Request indices of `export * from "…"`.
    pub(crate) star_exports: Vec<u16>,
}

impl ModuleRecord {
    /// Number of values, which is the item's `count` word.
    pub(crate) fn value_count(&self) -> usize {
        6 + self.requests.len()
            + 3 * self.regular.len()
            + 2 * self.namespace.len()
            + 2 * self.local_exports.len()
            + 3 * self.indirect_exports.len()
            + self.star_exports.len()
    }

    /// Values stored as a 2-byte `method_affiliate` rather than a 4-byte id.
    fn affiliate_count(&self) -> usize {
        self.regular.len()
            + self.namespace.len()
            + self.indirect_exports.len()
            + self.star_exports.len()
    }

    /// Encoded size: count word plus a tagless stream whose widths the grammar fixes.
    pub(crate) fn size(&self) -> usize {
        ID_SIZE as usize + 4 * self.value_count() - 2 * self.affiliate_count()
    }

    /// Append the item; `string_off` resolves a request / name to its `StringItem` offset.
    pub(crate) fn write(&self, out: &mut Vec<u8>, string_off: &dyn Fn(&str) -> u32) {
        let put32 = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
        put32(out, self.value_count() as u32);
        put32(out, self.requests.len() as u32);
        for request in &self.requests {
            put32(out, string_off(request));
        }
        put32(out, self.regular.len() as u32);
        for (local, import, request) in &self.regular {
            put32(out, string_off(local));
            put32(out, string_off(import));
            out.extend_from_slice(&request.to_le_bytes());
        }
        put32(out, self.namespace.len() as u32);
        for (local, request) in &self.namespace {
            put32(out, string_off(local));
            out.extend_from_slice(&request.to_le_bytes());
        }
        put32(out, self.local_exports.len() as u32);
        for (local, export) in &self.local_exports {
            put32(out, string_off(local));
            put32(out, string_off(export));
        }
        put32(out, self.indirect_exports.len() as u32);
        for (export, import, request) in &self.indirect_exports {
            put32(out, string_off(export));
            put32(out, string_off(import));
            out.extend_from_slice(&request.to_le_bytes());
        }
        put32(out, self.star_exports.len() as u32);
        for request in &self.star_exports {
            out.extend_from_slice(&request.to_le_bytes());
        }
    }
}

/// A literal array item of either encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SkeletonLiteral {
    /// A tagged array: `scopeNames`, a class buffer, an array of strings.
    Tagged(LiteralArray),
    /// The module record.
    Module(ModuleRecord),
}

impl SkeletonLiteral {
    /// Every string this item names, so the writer can intern them in one pass.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self {
            SkeletonLiteral::Tagged(array) => {
                for value in &array.values {
                    if let LiteralValue::Str(name) = value {
                        out.push(name.clone());
                    }
                }
            }
            SkeletonLiteral::Module(record) => {
                out.extend(record.requests.iter().cloned());
                for (local, import, _) in &record.regular {
                    out.push(local.clone());
                    out.push(import.clone());
                }
                out.extend(record.namespace.iter().map(|(local, _)| local.clone()));
                for (local, export) in &record.local_exports {
                    out.push(local.clone());
                    out.push(export.clone());
                }
                for (export, import, _) in &record.indirect_exports {
                    out.push(export.clone());
                    out.push(import.clone());
                }
            }
        }
        out
    }

    /// Every method name a `METHOD` value refers to.
    pub(crate) fn methods(&self) -> Vec<String> {
        match self {
            SkeletonLiteral::Tagged(array) => array
                .values
                .iter()
                .filter_map(|value| match value {
                    LiteralValue::Method(name) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            SkeletonLiteral::Module(_) => Vec::new(),
        }
    }

    pub(crate) fn size(&self) -> usize {
        match self {
            SkeletonLiteral::Tagged(array) => array.size(),
            SkeletonLiteral::Module(record) => record.size(),
        }
    }
}

/// Read a tagged array at `off`, resolving names through `name_at` / `method_at`.
///
/// Returns the array and the offset just past it. The item carries no length, so this walk is
/// the only way to find its end.
pub(crate) fn decode_tagged(
    buf: &[u8],
    off: usize,
    name_at: &dyn Fn(u32) -> Option<String>,
    method_at: &dyn Fn(u32) -> Option<String>,
) -> Result<(LiteralArray, usize), ParseError> {
    let width = |off: usize| -> Result<u32, ParseError> {
        buf.get(off..off + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or(ParseError::Truncated("literal array word"))
    };
    let count = width(off)?;
    let mut pos = off + 4;
    let mut values = Vec::with_capacity((count / 2) as usize);
    // The file's count is two literals per value; the tag literal and the value literal.
    let mut remaining = count / 2;
    while remaining > 0 {
        let tag = *buf.get(pos).ok_or(ParseError::Truncated("literal tag"))?;
        pos += 1;
        let value = match tag {
            TAG_BOOL => {
                let v = *buf.get(pos).ok_or(ParseError::Truncated("literal bool"))?;
                pos += 1;
                LiteralValue::Bool(v != 0)
            }
            TAG_VALUE => {
                let v = *buf.get(pos).ok_or(ParseError::Truncated("literal byte"))?;
                pos += 1;
                LiteralValue::Integer(u32::from(v))
            }
            TAG_INTEGER => {
                let v = width(pos)?;
                pos += 4;
                LiteralValue::Integer(v)
            }
            TAG_STRING => {
                let v = width(pos)?;
                pos += 4;
                LiteralValue::Str(name_at(v).unwrap_or_else(|| format!("#string@{v:#x}")))
            }
            TAG_METHOD => {
                let v = width(pos)?;
                pos += 4;
                LiteralValue::Method(method_at(v).unwrap_or_else(|| format!("#method@{v:#x}")))
            }
            TAG_LITERAL_ARRAY => {
                // A nested array: kept as the raw offset, its text is read on demand.
                let v = width(pos)?;
                pos += 4;
                LiteralValue::Integer(v)
            }
            TAG_NULL_VALUE => {
                buf.get(pos).ok_or(ParseError::Truncated("literal null"))?;
                pos += 1;
                LiteralValue::Null
            }
            TAG_DOUBLE => {
                let v = buf
                    .get(pos..pos + 8)
                    .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
                    .ok_or(ParseError::Truncated("literal double"))?;
                pos += 8;
                LiteralValue::Double(v)
            }
            TAG_METHOD_AFFILIATE => {
                let v = buf
                    .get(pos..pos + 2)
                    .map(|s| u16::from_le_bytes([s[0], s[1]]))
                    .ok_or(ParseError::Truncated("literal affiliate"))?;
                pos += 2;
                LiteralValue::MethodAffiliate(v)
            }
            _ => return Err(ParseError::Malformed("literal array tag")),
        };
        values.push(value);
        remaining -= 1;
    }
    Ok((LiteralArray { values }, pos))
}

/// Read a module record at `off`: a count word, then the tagless grammar above.
pub(crate) fn decode_module_record(
    buf: &[u8],
    off: usize,
    name_at: &dyn Fn(u32) -> Option<String>,
) -> Result<(ModuleRecord, usize), ParseError> {
    let mut pos = off;
    let word = |pos: &mut usize| -> Result<u32, ParseError> {
        let v = buf
            .get(*pos..*pos + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or(ParseError::Truncated("module record word"))?;
        *pos += 4;
        Ok(v)
    };
    let affiliate = |pos: &mut usize| -> Result<u16, ParseError> {
        let v = buf
            .get(*pos..*pos + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or(ParseError::Truncated("module record affiliate"))?;
        *pos += 2;
        Ok(v)
    };
    let string = |v: u32| -> String { name_at(v).unwrap_or_else(|| format!("#string@{v:#x}")) };
    let count_value = word(&mut pos)?;
    let num = word(&mut pos)?;
    let mut requests = Vec::with_capacity(num as usize);
    for _ in 0..num {
        let v = word(&mut pos)?;
        requests.push(string(v));
    }
    let num = word(&mut pos)?;
    let mut regular = Vec::with_capacity(num as usize);
    for _ in 0..num {
        let local = word(&mut pos)?;
        let import = word(&mut pos)?;
        let index = affiliate(&mut pos)?;
        regular.push((string(local), string(import), index));
    }
    let num = word(&mut pos)?;
    let mut namespace = Vec::with_capacity(num as usize);
    for _ in 0..num {
        let local = word(&mut pos)?;
        let index = affiliate(&mut pos)?;
        namespace.push((string(local), index));
    }
    let num = word(&mut pos)?;
    let mut local_exports = Vec::with_capacity(num as usize);
    for _ in 0..num {
        let local = word(&mut pos)?;
        let export = word(&mut pos)?;
        local_exports.push((string(local), string(export)));
    }
    let num = word(&mut pos)?;
    let mut indirect_exports = Vec::with_capacity(num as usize);
    for _ in 0..num {
        let export = word(&mut pos)?;
        let import = word(&mut pos)?;
        let index = affiliate(&mut pos)?;
        indirect_exports.push((string(export), string(import), index));
    }
    let num = word(&mut pos)?;
    let mut star_exports = Vec::with_capacity(num as usize);
    for _ in 0..num {
        star_exports.push(affiliate(&mut pos)?);
    }
    let record = ModuleRecord {
        requests,
        regular,
        namespace,
        local_exports,
        indirect_exports,
        star_exports,
    };
    if record.value_count() as u32 != count_value {
        return Err(ParseError::Malformed("module record count mismatch"));
    }
    Ok((record, pos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn names() -> HashMap<u32, String> {
        // Offsets are arbitrary: the decoder only asks the resolver.
        HashMap::from([
            (0x100, String::from("alpha")),
            (0x200, String::from("beta")),
        ])
    }

    fn resolve_strings(s: &str) -> u32 {
        match s {
            "alpha" => 0x100,
            "beta" => 0x200,
            _ => 0x300,
        }
    }

    fn no_methods(_: &str) -> u32 {
        0
    }

    fn no_literals(_: usize) -> u32 {
        0
    }

    fn dump(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn a_scope_names_array_costs_two_literals_per_value() {
        let array = LiteralArray::of_names(&["alpha", "beta"]);
        assert_eq!(array.count(), 4);
        // 4-byte count + two (tag, 4-byte id) pairs
        assert_eq!(array.size(), 4 + 2 * 5);
        let mut out = Vec::new();
        array.write(&mut out, &resolve_strings, &no_methods, &no_literals);
        assert_eq!(
            dump(&out),
            "0400000005000100000500020000".to_string(),
            "count word, then tag 0x05 + a little-endian offset per value"
        );
    }

    #[test]
    fn a_tagged_array_decodes_back_to_its_values() {
        let array = LiteralArray::new(vec![
            LiteralValue::Integer(2),
            LiteralValue::Str(String::from("alpha")),
            LiteralValue::MethodAffiliate(7),
            LiteralValue::Bool(true),
        ]);
        let mut out = Vec::new();
        array.write(&mut out, &resolve_strings, &no_methods, &no_literals);
        let names = names();
        let name_at = |off: u32| names.get(&off).cloned();
        let method_at = |off: u32| Some(format!("m@{off:#x}"));
        let (back, end) = decode_tagged(&out, 0, &name_at, &method_at).unwrap();
        assert_eq!(back, array);
        assert_eq!(end, array.size());
    }

    #[test]
    fn a_literal_array_reference_writes_tag_18_and_the_target_offset() {
        // `LiteralTag::LITERALARRAY` (`literal_data_accessor.h:40`, `0x18`) carries the
        // referenced array's absolute offset, which is why the model keeps an index instead.
        let array = LiteralArray::new(vec![LiteralValue::LiteralArrayRef(3)]);
        assert_eq!(array.count(), 2);
        assert_eq!(array.size(), 4 + 5);
        let mut out = Vec::new();
        let literal_off = |index: usize| match index {
            3 => 0x4bed,
            _ => 0,
        };
        array.write(&mut out, &resolve_strings, &no_methods, &literal_off);
        assert_eq!(dump(&out), "0200000018ed4b0000".to_string());
    }

    #[test]
    fn an_empty_module_record_is_the_six_zero_counts() {
        let record = ModuleRecord::default();
        assert_eq!(record.value_count(), 6);
        assert_eq!(record.size(), 4 + 6 * 4);
        let mut out = Vec::new();
        record.write(&mut out, &resolve_strings);
        assert_eq!(out.len(), 28);
        assert!(out.iter().any(|&b| b != 0));
        assert_eq!(&out[..4], &6u32.to_le_bytes());
        assert!(out[4..].iter().all(|&b| b == 0), "six zero counts");
    }

    #[test]
    fn a_module_record_with_imports_uses_two_bytes_for_an_affiliate() {
        let record = ModuleRecord {
            requests: vec![String::from("alpha"), String::from("beta")],
            regular: vec![(String::from("alpha"), String::from("beta"), 1)],
            namespace: vec![(String::from("beta"), 0)],
            local_exports: vec![(String::from("alpha"), String::from("beta"))],
            indirect_exports: vec![(String::from("beta"), String::from("alpha"), 1)],
            star_exports: vec![0],
        };
        assert_eq!(record.value_count(), 6 + 2 + 3 + 2 + 2 + 3 + 1);
        assert_eq!(
            record.size(),
            4 + 4 * record.value_count() - 2 * record.affiliate_count()
        );
        let mut out = Vec::new();
        record.write(&mut out, &resolve_strings);
        assert_eq!(out.len(), record.size());
        let names = names();
        let name_at = |off: u32| names.get(&off).cloned();
        let (back, end) = decode_module_record(&out, 0, &name_at).unwrap();
        assert_eq!(back, record);
        assert_eq!(end, out.len());
        assert_eq!(out[0..4], (record.value_count() as u32).to_le_bytes());
    }

    #[test]
    fn a_module_record_that_does_not_match_its_own_count_is_refused() {
        let record = ModuleRecord {
            requests: vec![String::from("alpha")],
            ..ModuleRecord::default()
        };
        let mut out = Vec::new();
        record.write(&mut out, &resolve_strings);
        // Corrupt the count word: the decoder must notice rather than read on.
        out[0..4].copy_from_slice(&99u32.to_le_bytes());
        let names = names();
        let name_at = |off: u32| names.get(&off).cloned();
        assert!(decode_module_record(&out, 0, &name_at).is_err());
    }

    #[test]
    fn an_unknown_tag_stops_the_walk() {
        let mut out = 2u32.to_le_bytes().to_vec();
        out.push(0x7F);
        out.extend_from_slice(&[0, 0, 0, 0]);
        let name_at = |_: u32| None;
        let method_at = |_: u32| None;
        assert!(decode_tagged(&out, 0, &name_at, &method_at).is_err());
    }
}
