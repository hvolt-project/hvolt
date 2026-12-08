//! The MUTF-8 string region.
//!
//! A `StringItem` is `uleb128((utf16_length << 1) | is_ascii)` followed by the modified
//! UTF-8 bytes and a `0x00` terminator. Two details decide whether a writer produces
//! readable files:
//!
//! * `utf16_length` counts UTF-16 **code units**, not bytes and not characters: a
//!   supplementary-plane code point counts as two.
//! * The terminator is inside the payload, so the byte length of an item is
//!   `uleb + data.len() + 1`. Dropping that `+1` shifts every later item by one byte.
//!
//! Modified UTF-8 differs from UTF-8 in exactly two places: `U+0000` is `C0 80` (a literal
//! `00` would collide with the terminator), and code points above `U+FFFF` are written as
//! two three-byte surrogate halves instead of one four-byte sequence.

use std::collections::HashMap;

use super::leb128::{read_uleb128, uleb128_len, write_uleb128};
use super::reader::ParseError;

/// `MUTF8_1B_MAX`: at or below this byte value a string counts as ASCII.
const ASCII_MAX: u32 = 0x7F;

/// Number of UTF-16 code units in `s`.
pub(crate) fn utf16_code_units(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Whether every byte of the *encoded* string is `<= 0x7F`, which is what the `is_ascii` bit
/// of the length word records.
///
/// This is not `str::is_ascii`: `U+0000` is `C0 80` in MUTF-8, so `"a\0b"` is not an ASCII
/// item even though every character in it is below `U+0080`.
pub(crate) fn is_ascii(encoded: &[u8]) -> bool {
    encoded.iter().all(|&b| u32::from(b) <= ASCII_MAX)
}

/// Encode a `str` as modified UTF-8, without the terminator.
pub(crate) fn encode_mutf8(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if cp == 0 {
            out.extend_from_slice(&[0xC0, 0x80]);
        } else if cp <= 0x7F {
            out.push(cp as u8);
        } else if cp <= 0x7FF {
            out.push(0xC0 | (cp >> 6) as u8);
            out.push(0x80 | (cp & 0x3F) as u8);
        } else if cp <= 0xFFFF {
            push_three(&mut out, cp);
        } else {
            // Surrogate pair, each half encoded as a three-byte sequence.
            let v = cp - 0x1_0000;
            push_three(&mut out, 0xD800 + (v >> 10));
            push_three(&mut out, 0xDC00 + (v & 0x3FF));
        }
    }
    out
}

fn push_three(out: &mut Vec<u8>, cp: u32) {
    out.push(0xE0 | (cp >> 12) as u8);
    out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
    out.push(0x80 | (cp & 0x3F) as u8);
}

/// Decode modified UTF-8 back into a `str` (used by diagnostics and the tests).
pub(crate) fn decode_mutf8(bytes: &[u8]) -> Result<String, ParseError> {
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        let (cp, len) = if b0 <= 0x7F {
            (u32::from(b0), 1)
        } else if b0 & 0xE0 == 0xC0 {
            if i + 1 >= bytes.len() {
                return Err(ParseError::Truncated("mutf8 sequence"));
            }
            let b1 = bytes[i + 1];
            if b0 == 0xC0 && b1 == 0x80 {
                // The two-byte form of U+0000.
                units.push(0);
                i += 2;
                continue;
            }
            ((u32::from(b0 & 0x1F) << 6) | u32::from(b1 & 0x3F), 2)
        } else if b0 & 0xF0 == 0xE0 {
            if i + 2 >= bytes.len() {
                return Err(ParseError::Truncated("mutf8 sequence"));
            }
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            (
                (u32::from(b0 & 0x0F) << 12) | (u32::from(b1 & 0x3F) << 6) | u32::from(b2 & 0x3F),
                3,
            )
        } else {
            return Err(ParseError::Malformed("mutf8 lead byte"));
        };
        i += len;
        if (0xD800..0xDC00).contains(&cp) || (0xDC00..0xE000).contains(&cp) {
            // A surrogate half: keep it as a code unit, the pair joins below.
            units.push(cp as u16);
        } else {
            units.push(cp as u16);
        }
    }
    String::from_utf16(&units).map_err(|_| ParseError::Malformed("mutf8 not valid UTF-16"))
}

/// One `StringItem`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StringItem {
    pub(crate) utf16_length: u32,
    pub(crate) is_ascii: bool,
    pub(crate) data: Vec<u8>,
}

impl StringItem {
    /// Build an item from a `str`.
    pub(crate) fn from_str(s: &str) -> StringItem {
        let data = encode_mutf8(s);
        StringItem {
            utf16_length: utf16_code_units(s) as u32,
            is_ascii: is_ascii(&data),
            data,
        }
    }

    /// The length word: `(utf16_length << 1) | is_ascii`.
    pub(crate) fn header_word(&self) -> u32 {
        (self.utf16_length << 1) | u32::from(self.is_ascii)
    }

    /// Encoded size in bytes, terminator included.
    pub(crate) fn size(&self) -> usize {
        uleb128_len(self.header_word()) + self.data.len() + 1
    }

    /// Append the encoded item.
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        write_uleb128(out, self.header_word());
        out.extend_from_slice(&self.data);
        out.push(0x00);
    }

    /// Parse the item at `off`, returning it and the offset just past it.
    pub(crate) fn parse(buf: &[u8], off: usize) -> Result<(StringItem, usize), ParseError> {
        let mut pos = off;
        let word = read_uleb128(buf, &mut pos)?;
        let utf16_length = word >> 1;
        let ascii = word & 1 == 1;
        let start = pos;
        while *buf
            .get(pos)
            .ok_or(ParseError::Truncated("string terminator"))?
            != 0
        {
            pos += 1;
        }
        let data = buf[start..pos].to_vec();
        // A real file's length word must agree with the payload; surface the mismatch
        // instead of silently accepting a shifted item.
        let actual = utf16_code_units(&decode_mutf8(&data)?);
        if actual != utf16_length as usize {
            return Err(ParseError::Malformed("string utf16 length mismatch"));
        }
        if ascii != data.iter().all(|&b| u32::from(b) <= ASCII_MAX) {
            return Err(ParseError::Malformed("string is_ascii flag"));
        }
        Ok((
            StringItem {
                utf16_length,
                is_ascii: ascii,
                data,
            },
            pos + 1,
        ))
    }
}

/// One interned string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct StringRef(pub(crate) u32);

/// Content-deduplicated string pool with a fixed base offset.
///
/// Two `es2abc` facts decide the order of the region, and both come from the producer's own
/// source rather than from `.abc` output:
///
/// * `pandasm::Program::strings` is a `std::set<std::string>` (`assembler/assembly-program.h:38`),
///   i.e. **content-deduplicated and ordered by the text's bytes**;
/// * `AsmEmitter::MakeStringItems` (`assembler/assembly-emitter.cpp:593-601`) walks that set and
///   calls `GetOrCreateStringItem` once per element, and a `StringItem`'s creation stamp is the
///   container's running counter (`IndexedItem::IndexedItem`, `libpandafile/file_items.cpp:193-197`).
///
/// So the string region is ascending by text no matter what order the writer interned in: the
/// sort key is the **UTF-8 spelling** the set compares, not the MUTF-8 payload the region
/// stores (the two disagree for `U+0000` and above the basic plane).
///
/// Offsets are absolute file offsets, so [`StringTable::place`] must run once the layout
/// that decides where the string region starts is known, and before anything that needs to
/// write a `name_off`.
#[derive(Clone, Debug, Default)]
pub(crate) struct StringTable {
    items: Vec<StringItem>,
    /// The exact text of every item, kept because the region order is the *text* order.
    texts: Vec<String>,
    by_content: HashMap<Vec<u8>, u32>,
    /// Item indexes in region order: ascending by [`StringTable::texts`].
    order: Vec<u32>,
    /// Region position of each item, indexed like [`StringTable::items`].
    rank: Vec<u32>,
    offsets: Vec<u32>,
    base: u32,
    placed: bool,
}

impl StringTable {
    pub(crate) fn new() -> StringTable {
        StringTable::default()
    }

    /// Intern `s`, returning a stable handle. Identical payloads share one item.
    pub(crate) fn intern(&mut self, s: &str) -> StringRef {
        let item = StringItem::from_str(s);
        if let Some(&id) = self.by_content.get(&item.data) {
            return StringRef(id);
        }
        let id = self.items.len() as u32;
        self.by_content.insert(item.data.clone(), id);
        self.items.push(item);
        self.texts.push(s.to_string());
        StringRef(id)
    }

    /// Look up an already interned string without changing placement order.
    pub(crate) fn get(&self, text: &str) -> Option<StringRef> {
        let item = StringItem::from_str(text);
        self.by_content.get(&item.data).copied().map(StringRef)
    }

    /// Number of distinct items.
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// Total encoded size of the region.
    pub(crate) fn total_size(&self) -> usize {
        self.items.iter().map(StringItem::size).sum()
    }

    /// Fix the region base offset, sort the region by text and compute every item offset.
    ///
    /// The sort mirrors `std::set<std::string>` (`assembler/assembly-program.h:38`): ascending
    /// over the plain UTF-8 bytes, which is also the order `MakeStringItems`
    /// (`assembler/assembly-emitter.cpp:596`) creates the items in.
    pub(crate) fn place(&mut self, base: u32) {
        self.base = base;
        self.order.clear();
        self.order.extend(0..self.items.len() as u32);
        let texts = &self.texts;
        self.order.sort_by(|&a, &b| {
            texts[a as usize]
                .as_bytes()
                .cmp(texts[b as usize].as_bytes())
        });
        self.offsets.clear();
        self.offsets.resize(self.items.len(), 0);
        self.rank.clear();
        self.rank.resize(self.items.len(), 0);
        let mut cursor = base;
        for (position, &index) in self.order.iter().enumerate() {
            self.offsets[index as usize] = cursor;
            self.rank[index as usize] = position as u32;
            cursor += self.items[index as usize].size() as u32;
        }
        self.placed = true;
    }

    /// Place one string at its `ReferenceLayout` offset. Unlike `place`, this does not sort
    /// by text: the target layout owns placement and this table only stores the result.
    pub(crate) fn place_item(&mut self, r: StringRef, offset: u32) {
        if self.offsets.len() != self.items.len() {
            self.offsets.resize(self.items.len(), 0);
            self.rank.resize(self.items.len(), 0);
        }
        if self.order.is_empty() {
            self.base = offset;
        }
        self.offsets[r.0 as usize] = offset;
        self.rank[r.0 as usize] = self.order.len() as u32;
        self.order.push(r.0);
        self.placed = true;
    }

    /// Write one previously placed string.
    pub(crate) fn write_item(&self, r: StringRef, out: &mut Vec<u8>) {
        debug_assert!(
            self.placed,
            "StringTable::place_item must run before writing"
        );
        self.items[r.0 as usize].write(out);
    }

    /// The item's position in the region, i.e. its creation stamp among the strings
    /// (`IndexedItem::IndexedItem`, `libpandafile/file_items.cpp:193-197`).
    ///
    /// Panics if [`StringTable::place`] has not run: the rank *is* the region order, so it does
    /// not exist before the sort.
    pub(crate) fn rank_of(&self, r: StringRef) -> u32 {
        assert!(
            self.placed,
            "StringTable::place must run before a rank is read"
        );
        self.rank[r.0 as usize]
    }

    /// Absolute offset of an interned string. Panics if [`StringTable::place`] has not run,
    /// because writing a `name_off` before the layout exists would bake in a wrong offset.
    pub(crate) fn offset_of(&self, r: StringRef) -> u32 {
        assert!(
            self.placed,
            "StringTable::place must run before offsets are read"
        );
        self.offsets[r.0 as usize]
    }

    /// Base offset of the region (only meaningful after [`StringTable::place`]).
    pub(crate) fn base(&self) -> u32 {
        self.base
    }

    /// Append the whole region, in text order.
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        debug_assert!(
            self.placed || self.items.is_empty(),
            "StringTable::place must run before the region is written"
        );
        for &index in &self.order {
            self.items[index as usize].write(out);
        }
    }

    /// Look at the item behind a handle (diagnostics and tests).
    pub(crate) fn item(&self, r: StringRef) -> &StringItem {
        &self.items[r.0 as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_string_is_one_header_byte_plus_payload_plus_terminator() {
        let item = StringItem::from_str("L@ohos.app;");
        assert_eq!(item.utf16_length, 11);
        assert!(item.is_ascii);
        assert_eq!(item.header_word(), (11 << 1) | 1);
        assert_eq!(item.size(), 1 + 11 + 1);
        let mut out = Vec::new();
        item.write(&mut out);
        assert_eq!(out[0], 23);
        assert_eq!(&out[1..12], b"L@ohos.app;");
        assert_eq!(out[12], 0);
    }

    #[test]
    fn a_forty_one_byte_class_name_matches_the_real_header_word() {
        // Real sample: 41 characters, ASCII, header word 0x53.
        let name = "L&entry/build/generated/r/ResourceTable&;";
        assert_eq!(name.len(), 41);
        let item = StringItem::from_str(name);
        assert_eq!(item.header_word(), 0x53);
        assert_eq!(item.size(), 1 + 41 + 1);
    }

    #[test]
    fn nul_is_encoded_as_two_bytes() {
        let item = StringItem::from_str("a\u{0}b");
        assert_eq!(item.data, vec![b'a', 0xC0, 0x80, b'b']);
        assert_eq!(item.utf16_length, 3);
        assert!(!item.is_ascii);
        assert_eq!(decode_mutf8(&item.data).unwrap(), "a\u{0}b");
    }

    #[test]
    fn supplementary_plane_uses_two_surrogate_halves() {
        // U+1F600 GRINNING FACE: 6 MUTF-8 bytes, 2 UTF-16 code units.
        let item = StringItem::from_str("\u{1F600}");
        assert_eq!(item.data.len(), 6);
        assert_eq!(item.utf16_length, 2);
        assert_eq!(item.data, vec![0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]);
        assert_eq!(decode_mutf8(&item.data).unwrap(), "\u{1F600}");
    }

    #[test]
    fn two_and_three_byte_forms() {
        let two = StringItem::from_str("\u{00E9}"); // é
        assert_eq!(two.data, vec![0xC3, 0xA9]);
        assert_eq!(two.utf16_length, 1);
        let three = StringItem::from_str("\u{4E2D}"); // 中
        assert_eq!(three.data, vec![0xE4, 0xB8, 0xAD]);
        assert_eq!(three.utf16_length, 1);
        assert!(!three.is_ascii);
    }

    #[test]
    fn items_roundtrip_through_their_bytes() {
        for s in ["", "a", "L&x;", "\u{0}", "中文", "emoji \u{1F600} end"] {
            let item = StringItem::from_str(s);
            let mut out = Vec::new();
            item.write(&mut out);
            assert_eq!(out.len(), item.size());
            let (parsed, end) = StringItem::parse(&out, 0).unwrap();
            assert_eq!(end, out.len());
            assert_eq!(parsed, item);
            assert_eq!(decode_mutf8(&parsed.data).unwrap(), s);
        }
    }

    #[test]
    fn parse_rejects_a_wrong_length_word() {
        // Length word claims 5 code units but only "ab" follows.
        let bytes = vec![((5u32 << 1) | 1) as u8, b'a', b'b', 0];
        assert!(StringItem::parse(&bytes, 0).is_err());
    }

    #[test]
    fn table_dedupes_and_places_contiguous_offsets() {
        let mut table = StringTable::new();
        let a = table.intern("func_main_0");
        let b = table.intern("funcObj");
        let a2 = table.intern("func_main_0");
        assert_eq!(a, a2);
        assert_eq!(table.len(), 2);
        table.place(1000);
        // The region is ascending by text (`assembler/assembly-program.h:38`), and
        // `"funcObj"` sorts before `"func_main_0"` (`'O'` < `'_'`), so the second interned
        // text comes first in the file.
        assert_eq!(table.offset_of(b), 1000);
        assert_eq!(table.offset_of(a), 1000 + table.item(b).size() as u32);
        assert_eq!(
            table.total_size(),
            table.item(a).size() + table.item(b).size()
        );

        let mut out = Vec::new();
        table.write(&mut out);
        assert_eq!(out.len(), table.total_size());
        let (first, end) = StringItem::parse(&out, 0).unwrap();
        assert_eq!(decode_mutf8(&first.data).unwrap(), "funcObj");
        let (second, end2) = StringItem::parse(&out, end).unwrap();
        assert_eq!(decode_mutf8(&second.data).unwrap(), "func_main_0");
        assert_eq!(end2, out.len());
    }

    #[test]
    fn items_are_placed_in_text_order_not_in_intern_order() {
        // `program.strings` is a `std::set<std::string>` (`assembler/assembly-program.h:38`) and
        // `MakeStringItems` (`assembler/assembly-emitter.cpp:596`) creates one item per element
        // in that order, so the region is ascending by text whatever order the writer interned.
        let mut table = StringTable::new();
        let world = table.intern("world");
        let hello = table.intern("hello");
        let empty = table.intern("");
        table.place(0x1000);
        assert_eq!(table.rank_of(empty), 0);
        assert_eq!(table.rank_of(hello), 1);
        assert_eq!(table.rank_of(world), 2);
        assert_eq!(table.offset_of(empty), 0x1000);
        assert!(table.offset_of(empty) < table.offset_of(hello));
        assert!(table.offset_of(hello) < table.offset_of(world));
        let mut out = Vec::new();
        table.write(&mut out);
        assert_eq!(out.len(), table.total_size());
        let (first, end) = StringItem::parse(&out, 0).unwrap();
        assert_eq!(decode_mutf8(&first.data).unwrap(), "");
        let (second, _) = StringItem::parse(&out, end).unwrap();
        assert_eq!(decode_mutf8(&second.data).unwrap(), "hello");
    }

    #[test]
    fn a_rank_survives_deduplication() {
        let mut table = StringTable::new();
        let b = table.intern("b");
        let a = table.intern("a");
        assert_eq!(table.intern("a"), a);
        assert_eq!(table.len(), 2);
        table.place(64);
        assert_eq!(table.rank_of(a), 0);
        assert_eq!(table.rank_of(b), 1);
    }

    #[test]
    fn the_order_key_is_the_text_not_the_mutf8_payload() {
        // `std::set<std::string>` compares UTF-8 spellings, so a NUL after "a" sorts before
        // "b" even though its MUTF-8 payload is `61 c0 80` and would sort after `61 62`.
        let mut table = StringTable::new();
        let ab = table.intern("ab");
        let nul = table.intern("a\u{0}");
        table.place(0);
        assert_eq!(table.rank_of(nul), 0);
        assert_eq!(table.rank_of(ab), 1);
    }

    #[test]
    fn empty_table_is_empty_region() {
        let mut table = StringTable::new();
        table.place(0);
        assert_eq!(table.len(), 0);
        assert_eq!(table.total_size(), 0);
        let mut out = Vec::new();
        table.write(&mut out);
        assert!(out.is_empty());
    }
}
