//! Reading a `.abc` file back: header, region header, indexes, class items, name strings.
//!
//! Stage 1 needs a reader for two reasons: it is how the writer proves it laid the file out
//! correctly, and it is how the real sample corpus is reconciled (read a product, rewrite
//! its header with *this* writer, confirm the bytes and the Adler-32 still agree).
//!
//! The class item is parsed the way the products actually lay it out: the descriptor is an
//! **inline `StringItem`** at the start of the item, followed by `super_class` as an
//! absolute offset. See [`super::writer`] for why the item writer follows that shape.

use core::fmt;

use super::checksum::file_checksum;
use super::code::{
    CodeItem, ParsedCodeItem, METHOD_TAG_ANNOTATION, METHOD_TAG_CODE, METHOD_TAG_DEBUG_INFO,
    METHOD_TAG_NOTHING, METHOD_TAG_SOURCE_LANG,
};
use super::header::Header;
use super::leb128::{read_sleb128, read_uleb128};
use super::literal::{decode_module_record, decode_tagged, LiteralArray, ModuleRecord};
use super::regions::{encode_index, parse_index, RegionHeader};
use super::string_table::{decode_mutf8, StringItem};
use super::{HEADER_SIZE, ID_SIZE, INVALID32, MAGIC};

/// `TypeId::REFERENCE`: the only class-region-index entry that is an offset, not a type code.
pub(crate) const TYPE_REFERENCE: u32 = 0x0D;

/// A parse failure. Both variants name the structure that did not fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    Truncated(&'static str),
    Malformed(&'static str),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Truncated(what) => write!(f, "truncated {what}"),
            ParseError::Malformed(what) => write!(f, "malformed {what}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// A field item's initial value, as the tag list stores it.
///
/// A record's four flags are `Int(0)`; `scopeNames` and `moduleRecordIdx` carry an `Id` whose
/// offset points at a literal array. The tag byte is kept because the producer writes a
/// literal array offset in the `STRING_VALUE` (`0x02`) slot, and a reader that renamed it
/// would be guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawFieldValue {
    /// `FieldTag::INT_VALUE`: a signed LEB128.
    Int(i64),
    /// A 4-byte id tag and its payload.
    Id { tag: u8, offset: u32 },
}

/// One field item: the fixed header plus the initial-value tags behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldItem {
    pub(crate) name_off: u32,
    pub(crate) class_idx: u16,
    pub(crate) type_idx: u16,
    pub(crate) access_flags: u32,
    pub(crate) value: Option<RawFieldValue>,
    /// Offset just past the item.
    pub(crate) end: usize,
}

/// A record class (`L&…&;`) together with the two literal arrays its fields point at.
///
/// This is the shape `es2abc` produces: one record per source file, six fixed fields, and
/// every module-scope name and import/export in the literal array region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordInfo {
    pub(crate) name: String,
    /// The six fields, names resolved, in item order.
    pub(crate) fields: Vec<(String, FieldItem)>,
    /// `scopeNames`: a tagged array of `STRING` values.
    pub(crate) scope_names: Option<LiteralArray>,
    /// `moduleRecordIdx`: the tagless module record.
    pub(crate) module_record: Option<ModuleRecord>,
    /// Offset just past the module record, for the "no gap, no overlap" reading.
    pub(crate) module_record_end: Option<usize>,
}

impl FieldItem {
    /// The field's value, when it has one.
    pub(crate) fn value(&self) -> Option<RawFieldValue> {
        self.value
    }
}

impl RecordInfo {
    /// The `scopeNames` strings, in order.
    /// Field names, in item order. This is the axis the record shape is judged on.
    pub(crate) fn field_names(&self) -> Vec<String> {
        self.fields.iter().map(|(name, _)| name.clone()).collect()
    }

    /// The integer value of a flag field, or `None`.
    pub(crate) fn int_value(&self, name: &str) -> Option<i64> {
        match self.fields.iter().find(|(field, _)| field == name) {
            Some((_, item)) => match item.value {
                Some(RawFieldValue::Int(v)) => Some(v),
                _ => None,
            },
            None => None,
        }
    }

    pub(crate) fn scope_name_strings(&self) -> Vec<String> {
        match &self.scope_names {
            None => Vec::new(),
            Some(array) => array
                .values
                .iter()
                .filter_map(|value| match value {
                    super::literal::LiteralValue::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
        }
    }
}

/// One class item, reduced to what stage 1 needs to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClassItem {
    pub(crate) offset: u32,
    /// Descriptor payload, MUTF-8, without the terminator.
    pub(crate) name: Vec<u8>,
    pub(crate) super_class: u32,
    pub(crate) access_flags: u32,
    pub(crate) num_fields: u32,
    pub(crate) num_methods: u32,
    pub(crate) source_lang: Option<u8>,
    /// The field table, with the initial-value tags a record carries.
    pub(crate) fields: Vec<FieldItem>,
    /// Every field/method `name_off`, in item order.
    pub(crate) name_offsets: Vec<u32>,
    /// The method table, with the tag payloads stage 2 needs (`CODE`, `DEBUG_INFO`, ...).
    pub(crate) methods: Vec<MethodItem>,
    /// Offset just past the item.
    pub(crate) end: usize,
}

impl ClassItem {
    /// The descriptor as a `str`, for diagnostics.
    pub(crate) fn name_str(&self) -> String {
        decode_mutf8(&self.name).unwrap_or_else(|_| String::from("<bad mutf8>"))
    }
}

/// One method item: the fixed header plus the tagged values behind it.
///
/// `proto_idx` is `0xFFFF` for every API 12+ file, because the Proto region is not emitted
/// at all: the signature is rebuilt from `CODE` plus the runtime intrinsic tables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MethodItem {
    /// Absolute offset of the method item (its `class_idx` field).
    pub(crate) offset: u32,
    pub(crate) class_idx: u16,
    pub(crate) proto_idx: u16,
    pub(crate) name_off: u32,
    pub(crate) access_flags: u32,
    /// `MethodTag::CODE` payload: absolute offset of the method body.
    pub(crate) code_off: Option<u32>,
    /// `MethodTag::SOURCE_LANG` payload.
    pub(crate) source_lang: Option<u8>,
    /// `MethodTag::DEBUG_INFO` payload.
    pub(crate) debug_info_off: Option<u32>,
    /// `MethodTag::ANNOTATION` payloads, in write order.
    pub(crate) annotation_offs: Vec<u32>,
    /// Offset just past the item.
    pub(crate) end: usize,
}

impl MethodItem {
    /// First `ANNOTATION` payload. Real products put that item right after the method body,
    /// which is what makes the `code_extent` check possible.
    pub(crate) fn annotation_off(&self) -> Option<u32> {
        self.annotation_offs.first().copied()
    }

    /// True when the method carries a body.
    pub(crate) fn has_code(&self) -> bool {
        self.code_off.is_some()
    }
}

/// One `ForeignMethod` item (`file_format.md:392-405`): `class_idx`, `proto_idx`, `name_off`,
/// `access_flags`, and nothing else -- a foreign method carries no `CODE` tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ForeignMethodItem {
    /// Absolute offset of the item.
    pub(crate) offset: u32,
    /// Index into the class region index; it resolves to a `Class` or a `ForeignClass`.
    pub(crate) class_idx: u16,
    /// `INVALID_INDEX_16` for API 12+, where the Proto region is not emitted
    /// (`libpandafile/file_items.cpp:584-589`).
    pub(crate) proto_idx: u16,
    pub(crate) name_off: u32,
    pub(crate) access_flags: u32,
    /// Offset just past the item.
    pub(crate) end: usize,
}

/// A method body plus the method item that points at it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MethodCode {
    pub(crate) method: MethodItem,
    pub(crate) code: ParsedCodeItem,
}

/// A parsed `.abc` file, borrowing the bytes it came from.
#[derive(Clone, Debug)]
pub(crate) struct AbcFile<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) header: Header,
    pub(crate) region: RegionHeader,
    pub(crate) class_index: Vec<u32>,
    /// Empty for versions newer than `{12,0,6,0}`, where the header carries sentinels.
    pub(crate) literalarray_index: Vec<u32>,
    pub(crate) class_region_index: Vec<u32>,
    pub(crate) method_region_index: Vec<u32>,
}

fn u32_at(buf: &[u8], off: usize) -> Result<u32, ParseError> {
    buf.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or(ParseError::Truncated("u32"))
}

fn u16_at(buf: &[u8], off: usize) -> Result<u16, ParseError> {
    buf.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or(ParseError::Truncated("u16"))
}

impl<'a> AbcFile<'a> {
    /// Parse header, index section and index arrays. Item bodies are parsed on demand.
    pub(crate) fn parse(buf: &'a [u8]) -> Result<AbcFile<'a>, ParseError> {
        let header = Header::parse(buf)?;
        let file_len = buf.len();
        if header.file_size as usize != file_len {
            return Err(ParseError::Malformed("file_size != buffer length"));
        }
        if header.num_indexes != 1 {
            // Stage 1 writes one region; more than one only happens above 65534 indexed
            // items, which is a stage-2 concern.
            return Err(ParseError::Malformed("num_indexes != 1"));
        }
        let class_index = parse_index(buf, header.class_idx_off, header.num_classes)?;
        let literalarray_index = if header.version.contains_literalarray_in_header() {
            parse_index(buf, header.literalarray_idx_off, header.num_literalarrays)?
        } else {
            Vec::new()
        };
        let region = RegionHeader::parse(buf, header.index_section_off as usize)?;
        if !region.field_proto_is_sentinel() {
            return Err(ParseError::Malformed("field/proto index emitted"));
        }
        let class_region_index = parse_index(buf, region.class_idx_off, region.class_idx_size)?;
        let method_region_index = parse_index(buf, region.method_idx_off, region.method_idx_size)?;
        Ok(AbcFile {
            buf,
            header,
            region,
            class_index,
            literalarray_index,
            class_region_index,
            method_region_index,
        })
    }

    /// Re-serialise everything before the first item: header, class index, literalarray
    /// index, region header, class and method index arrays. This is exactly the byte range
    /// stage 1 owns.
    pub(crate) fn replay_prefix(&self) -> Vec<u8> {
        let mut header = self.header;
        header.checksum = 0;
        let mut out = Vec::with_capacity(self.region.start_off as usize);
        out.extend_from_slice(&header.encode());
        out.extend_from_slice(&encode_index(&self.class_index));
        out.extend_from_slice(&encode_index(&self.literalarray_index));
        out.extend_from_slice(&self.region.encode());
        out.extend_from_slice(&encode_index(&self.class_region_index));
        out.extend_from_slice(&encode_index(&self.method_region_index));
        out
    }

    /// Rewrite the header region of a real file with this writer and backfill the checksum.
    /// The item bytes are kept as they are; stage 1 makes no claim about them.
    pub(crate) fn rewrite_header(&self) -> Vec<u8> {
        let prefix = self.replay_prefix();
        let mut out = self.buf.to_vec();
        let take = prefix.len().min(out.len());
        out[..take].copy_from_slice(&prefix[..take]);
        let sum = file_checksum(&out);
        if out.len() >= 12 {
            out[8..12].copy_from_slice(&sum.to_le_bytes());
        }
        out
    }

    /// Adler-32 of `[12, file_size)` equals the stored word.
    pub(crate) fn checksum_matches(&self) -> bool {
        file_checksum(self.buf) == self.header.checksum
    }

    /// `index_section_off` follows the literalarray version branch.
    pub(crate) fn index_section_off_ok(&self) -> bool {
        let expected = if self.header.version.contains_literalarray_in_header() {
            HEADER_SIZE
                + self.header.num_classes * ID_SIZE
                + self.header.num_literalarrays * ID_SIZE
        } else {
            HEADER_SIZE + self.header.num_classes * ID_SIZE
        };
        expected == self.header.index_section_off
    }

    /// The literalarray header pair is either two real offsets or two sentinels.
    pub(crate) fn literalarray_branch_ok(&self) -> bool {
        if self.header.version.contains_literalarray_in_header() {
            self.header.literalarray_idx_off == HEADER_SIZE + self.header.num_classes * ID_SIZE
                && self.header.num_literalarrays != INVALID32
        } else {
            self.header.num_literalarrays == INVALID32
                && self.header.literalarray_idx_off == INVALID32
        }
    }

    /// Every region start is a multiple of four.
    pub(crate) fn alignment_ok(&self) -> bool {
        self.header.index_section_off % 4 == 0
            && self.region.start_off % 4 == 0
            && self.region.class_idx_off % 4 == 0
            && self.region.method_idx_off % 4 == 0
            && self.region.end_off % 4 == 0
            && (self.header.num_lnps == 0 || self.header.lnp_idx_off % 4 == 0)
    }

    /// Whether `off` lies in the foreign region.
    ///
    /// This is exactly how the runtime tells a foreign entity from a local one:
    /// `[foreign_off, foreign_off + foreign_size)` (`libpandafile/file.h:169-175`). A reader
    /// that walks the class index needs it because `ForeignClass` items sit in that index
    /// (`libpandafile/file_item_container.cpp:735-739`) without being `Class` items -- they
    /// carry a name and nothing else (`file_format.md:443-455`).
    pub(crate) fn is_foreign(&self, off: u32) -> bool {
        self.header.foreign_size > 0
            && off >= self.header.foreign_off
            && off < self.header.foreign_off + self.header.foreign_size
    }

    /// A `ForeignClass` item's descriptor, or `None` when `off` is not in the foreign region.
    pub(crate) fn foreign_class_name(&self, off: u32) -> Option<String> {
        if !self.is_foreign(off) {
            return None;
        }
        self.name_at(off)
    }

    /// Parse one `ForeignMethod` item (`file_format.md:392-405`).
    pub(crate) fn parse_foreign_method(&self, off: u32) -> Result<ForeignMethodItem, ParseError> {
        if !self.is_foreign(off) {
            return Err(ParseError::Malformed("offset is not in the foreign region"));
        }
        let mut pos = off as usize;
        let class_idx = u16_at(self.buf, pos)?;
        pos += 2;
        let proto_idx = u16_at(self.buf, pos)?;
        pos += 2;
        let name_off = u32_at(self.buf, pos)?;
        pos += 4;
        let access_flags = read_uleb128(self.buf, &mut pos)?;
        Ok(ForeignMethodItem {
            offset: off,
            class_idx,
            proto_idx,
            name_off,
            access_flags,
            end: pos,
        })
    }

    /// Offsets of the class items, i.e. the class-region-index entries that are references.
    /// Foreign class items are not `Class` items, so they are excluded.
    pub(crate) fn class_item_offsets(&self) -> Vec<u32> {
        self.class_region_index
            .iter()
            .copied()
            .filter(|&entry| entry > TYPE_REFERENCE.max(0x0E))
            .filter(|&entry| !self.is_foreign(entry))
            .collect()
    }

    /// Parse every class item: from the class region index and from the header ClassIndex.
    /// The two sets can differ — the region index only carries classes that are referenced
    /// by a 16-bit index, while the ClassIndex carries all of them.
    pub(crate) fn class_items(&self) -> Result<Vec<ClassItem>, ParseError> {
        let mut offsets = self.class_item_offsets();
        for &off in &self.class_index {
            if !self.is_foreign(off) && !offsets.contains(&off) {
                offsets.push(off);
            }
        }
        offsets.sort_unstable();
        let mut items = Vec::with_capacity(offsets.len());
        for off in offsets {
            items.push(self.parse_class(off)?);
        }
        Ok(items)
    }

    /// Parse one class item at `off`.
    pub(crate) fn parse_class(&self, off: u32) -> Result<ClassItem, ParseError> {
        let buf = self.buf;
        let mut pos = off as usize;
        let (name_item, next) = StringItem::parse(buf, pos)?;
        pos = next;
        let super_class = u32_at(buf, pos)?;
        pos += 4;
        let access_flags = read_uleb128(buf, &mut pos)?;
        let num_fields = read_uleb128(buf, &mut pos)?;
        let num_methods = read_uleb128(buf, &mut pos)?;
        let mut source_lang = None;
        loop {
            let tag = *buf.get(pos).ok_or(ParseError::Truncated("class tag"))?;
            pos += 1;
            match tag {
                0x00 => break,
                0x01 => {
                    let count = read_uleb128(buf, &mut pos)?;
                    pos += count as usize * 2;
                }
                0x02 => {
                    source_lang = buf.get(pos).copied();
                    pos += 1;
                }
                0x03..=0x07 => pos += 4,
                _ => return Err(ParseError::Malformed("class tag")),
            }
        }
        let mut name_offsets = Vec::with_capacity((num_fields + num_methods) as usize);
        let mut fields = Vec::with_capacity(num_fields as usize);
        for _ in 0..num_fields {
            let class_idx = u16_at(buf, pos)?;
            let type_idx = u16_at(buf, pos + 2)?;
            pos += 4;
            let name_off = u32_at(buf, pos)?;
            pos += 4;
            let field_flags = read_uleb128(buf, &mut pos)?;
            if u32::from(class_idx) >= self.region.class_idx_size
                || u32::from(type_idx) >= self.region.class_idx_size
            {
                return Err(ParseError::Malformed("field index out of range"));
            }
            let mut value = None;
            loop {
                let tag = *buf.get(pos).ok_or(ParseError::Truncated("field tag"))?;
                pos += 1;
                match tag {
                    0x00 => break,
                    0x01 => value = Some(RawFieldValue::Int(read_sleb128(buf, &mut pos)?)),
                    0x02..=0x06 => {
                        let offset = u32_at(buf, pos)?;
                        pos += 4;
                        value = Some(RawFieldValue::Id { tag, offset });
                    }
                    _ => return Err(ParseError::Malformed("field tag")),
                }
            }
            fields.push(FieldItem {
                name_off,
                class_idx,
                type_idx,
                access_flags: field_flags,
                value,
                end: pos,
            });
            name_offsets.push(name_off);
        }
        let mut methods = Vec::with_capacity(num_methods as usize);
        for _ in 0..num_methods {
            let method_offset = pos as u32;
            let class_idx = u16_at(buf, pos)?;
            let proto_idx = u16_at(buf, pos + 2)?;
            pos += 4;
            let name_off = u32_at(buf, pos)?;
            pos += 4;
            let method_access_flags = read_uleb128(buf, &mut pos)?;
            if u32::from(class_idx) >= self.region.class_idx_size {
                return Err(ParseError::Malformed("method index out of range"));
            }
            let mut method = MethodItem {
                offset: method_offset,
                class_idx,
                proto_idx,
                name_off,
                access_flags: method_access_flags,
                code_off: None,
                source_lang: None,
                debug_info_off: None,
                annotation_offs: Vec::new(),
                end: 0,
            };
            loop {
                let tag = *buf.get(pos).ok_or(ParseError::Truncated("method tag"))?;
                pos += 1;
                match tag {
                    METHOD_TAG_NOTHING => break,
                    METHOD_TAG_CODE => {
                        method.code_off = Some(u32_at(buf, pos)?);
                        pos += 4;
                    }
                    METHOD_TAG_SOURCE_LANG => {
                        method.source_lang = buf.get(pos).copied();
                        pos += 1;
                    }
                    METHOD_TAG_DEBUG_INFO => {
                        method.debug_info_off = Some(u32_at(buf, pos)?);
                        pos += 4;
                    }
                    METHOD_TAG_ANNOTATION => {
                        method.annotation_offs.push(u32_at(buf, pos)?);
                        pos += 4;
                    }
                    0x03 | 0x04 | 0x07 | 0x08 | 0x09 => pos += 4,
                    _ => return Err(ParseError::Malformed("method tag")),
                }
            }
            method.end = pos;
            name_offsets.push(name_off);
            methods.push(method);
        }
        Ok(ClassItem {
            offset: off,
            name: name_item.data,
            super_class,
            access_flags,
            num_fields,
            num_methods,
            source_lang,
            fields,
            name_offsets,
            methods,
            end: pos,
        })
    }

    /// Resolve a `StringItem` offset to its text.
    pub(crate) fn name_at(&self, off: u32) -> Option<String> {
        if off == 0 {
            return None;
        }
        let (item, _) = StringItem::parse(self.buf, off as usize).ok()?;
        decode_mutf8(&item.data).ok()
    }

    /// Resolve a method item offset (the payload of a `METHOD` literal) to its name.
    pub(crate) fn method_name_at(&self, off: u32) -> Option<String> {
        for class in self.class_items().ok()? {
            for method in class.methods {
                if method.offset == off {
                    return self.name_at(method.name_off);
                }
            }
        }
        None
    }

    /// Every record class (`L&...&;`) with its fields named and the two literal arrays its
    /// fields point at decoded.
    ///
    /// This is the reader half of the record model: `es2abc` produces one record per source
    /// file, `scopeNames` is a tagged array of `STRING` values, and `moduleRecordIdx` is the
    /// tagless module record (see [`super::literal`]).
    pub(crate) fn records(&self) -> Result<Vec<RecordInfo>, ParseError> {
        let mut out = Vec::new();
        for class in self.class_items()? {
            if !class.name.starts_with(b"L&") {
                continue;
            }
            let name = class.name_str();
            let fields: Vec<(String, FieldItem)> = class
                .fields
                .iter()
                .map(|field| {
                    let field_name = self
                        .name_at(field.name_off)
                        .unwrap_or_else(|| format!("#string@{:#x}", field.name_off));
                    (field_name, field.clone())
                })
                .collect();
            let mut scope_names = None;
            let mut module_record = None;
            let mut module_record_end = None;
            for (field_name, field) in &fields {
                let Some(RawFieldValue::Id { offset, .. }) = field.value else {
                    continue;
                };
                match field_name.as_str() {
                    "scopeNames" => {
                        let name_at = |off: u32| self.name_at(off);
                        let method_at = |off: u32| self.method_name_at(off);
                        let (array, _) =
                            decode_tagged(self.buf, offset as usize, &name_at, &method_at)?;
                        scope_names = Some(array);
                    }
                    "moduleRecordIdx" => {
                        let name_at = |off: u32| self.name_at(off);
                        let (record, end) =
                            decode_module_record(self.buf, offset as usize, &name_at)?;
                        module_record = Some(record);
                        module_record_end = Some(end);
                    }
                    _ => {}
                }
            }
            out.push(RecordInfo {
                name,
                fields,
                scope_names,
                module_record,
                module_record_end,
            });
        }
        Ok(out)
    }

    /// Decode every distinct field/method name referenced by a class item.
    pub(crate) fn name_strings(&self) -> Result<Vec<String>, ParseError> {
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for class in self.class_items()? {
            for off in class.name_offsets {
                if off == 0 || seen.contains(&off) {
                    continue;
                }
                seen.push(off);
                let (item, _) = StringItem::parse(self.buf, off as usize)?;
                out.push(decode_mutf8(&item.data)?);
            }
        }
        Ok(out)
    }

    /// Every method item in the file, class by class, in item order.
    pub(crate) fn method_items(&self) -> Result<Vec<MethodItem>, ParseError> {
        let mut out = Vec::new();
        for class in self.class_items()? {
            out.extend(class.methods);
        }
        Ok(out)
    }

    /// Every method body in the file, paired with the method item that points at it.
    /// Methods without a `CODE` tag (declarations, abstract methods) are skipped.
    pub(crate) fn code_items(&self) -> Result<Vec<MethodCode>, ParseError> {
        let mut out = Vec::new();
        for method in self.method_items()? {
            let Some(off) = method.code_off else {
                continue;
            };
            let code = CodeItem::parse(self.buf, off as usize)?;
            out.push(MethodCode { method, code });
        }
        Ok(out)
    }

    /// Every known item boundary in the file, for the code-extent check.
    fn code_item_map(&self) -> Result<ItemMap, ParseError> {
        let mut starts = Vec::new();
        let mut ranges = Vec::new();
        for class in self.class_items()? {
            starts.push(class.offset as usize);
            ranges.push((class.offset as usize, class.end));
            for method in &class.methods {
                starts.push(method.offset as usize);
                starts.extend(method.code_off.map(|off| off as usize));
                starts.extend(method.debug_info_off.map(|off| off as usize));
                starts.extend(method.annotation_offs.iter().map(|off| *off as usize));
            }
            for offset in &class.name_offsets {
                if *offset == 0 {
                    continue;
                }
                if let Ok((_, end)) = StringItem::parse(self.buf, *offset as usize) {
                    starts.push(*offset as usize);
                    ranges.push((*offset as usize, end));
                }
            }
        }
        Ok(ItemMap { starts, ranges })
    }

    /// ClassIndex entries sorted by the MUTF-8 bytes of the descriptor they point at.
    pub(crate) fn class_index_sorted_by_name(&self) -> bool {
        let mut names = Vec::with_capacity(self.class_index.len());
        for &off in &self.class_index {
            match StringItem::parse(self.buf, off as usize) {
                Ok((item, _)) => names.push(item.data),
                Err(_) => return false,
            }
        }
        names.windows(2).all(|w| w[0] <= w[1])
    }

    /// Re-encode every referenced name string and compare it with the bytes on disk.
    /// Returns `(checked, mismatches)`.
    pub(crate) fn name_strings_reencode(&self) -> Result<(usize, usize), ParseError> {
        let mut checked = 0;
        let mut bad = 0;
        for class in self.class_items()? {
            for off in class.name_offsets {
                if off == 0 {
                    continue;
                }
                let (item, end) = StringItem::parse(self.buf, off as usize)?;
                let mut again = Vec::with_capacity(item.size());
                item.write(&mut again);
                if again != self.buf[off as usize..end] {
                    bad += 1;
                }
                checked += 1;
            }
        }
        Ok((checked, bad))
    }

    /// Everything stage 1 asserts about a real file, in one pass.
    pub(crate) fn verify(&self) -> Invariants {
        let mut inv = Invariants {
            magic_ok: self.buf.len() >= 8 && self.buf[..8] == MAGIC,
            file_size_ok: self.header.file_size as usize == self.buf.len(),
            checksum_ok: self.checksum_matches(),
            class_idx_off_ok: self.header.class_idx_off == HEADER_SIZE,
            index_section_off_ok: self.index_section_off_ok(),
            literalarray_branch_ok: self.literalarray_branch_ok(),
            num_indexes_ok: self.header.num_indexes == 1,
            field_proto_sentinel_ok: self.region.field_proto_is_sentinel(),
            four_identities: self.region.identities(&self.header),
            alignment_ok: self.alignment_ok(),
            class_index_sorted: self.class_index_sorted_by_name(),
            prefix_replay_ok: false,
            checksum_after_replay_ok: false,
            strings_reencode_ok: false,
            class_parse_ok: false,
            classes: 0,
            strings: 0,
            num_fields: 0,
            num_methods: 0,
            code_items: 0,
            instructions: 0,
            opcodes: [0; 6],
            opcodes_used: 0,
            try_blocks: 0,
            jumps: 0,
            jumps_on_boundary: 0,
            code_parse_ok: false,
            code_extent_ok: false,
            code_reencode_ok: false,
            instr_decode_ok: false,
            instr_reencode_ok: false,
            code_tries_ok: false,
        };
        let rewritten = self.rewrite_header();
        let start = (self.region.start_off as usize).min(self.buf.len());
        inv.prefix_replay_ok =
            rewritten.len() == self.buf.len() && rewritten[..start] == self.buf[..start];
        inv.checksum_after_replay_ok = file_checksum(&rewritten) == self.header.checksum;
        match self.class_items() {
            Ok(items) => {
                inv.class_parse_ok = true;
                inv.classes = items.len();
                inv.num_fields = items.iter().map(|i| i.num_fields as usize).sum();
                inv.num_methods = items.iter().map(|i| i.num_methods as usize).sum();
            }
            Err(_) => inv.class_parse_ok = false,
        }
        match self.name_strings_reencode() {
            Ok((checked, bad)) => {
                inv.strings = checked;
                inv.strings_reencode_ok = bad == 0 && checked > 0;
            }
            Err(_) => inv.strings_reencode_ok = false,
        }
        match self.code_items() {
            Ok(items) => {
                let mut item_map = self.code_item_map().unwrap_or_default();
                item_map.starts.sort_unstable();
                item_map.ranges.sort_unstable();
                let scan = scan_code(self.buf, &items, &item_map);
                inv.code_parse_ok = true;
                inv.code_items = items.len();
                inv.instructions = scan.instructions;
                inv.opcodes = scan.opcodes;
                inv.opcodes_used = scan.opcodes_used;
                inv.try_blocks = scan.try_blocks;
                inv.jumps = scan.jumps;
                inv.jumps_on_boundary = scan.jumps_on_boundary;
                inv.code_extent_ok = scan.extent_ok;
                inv.code_reencode_ok = scan.reencode_ok;
                inv.instr_decode_ok = scan.decode_ok;
                inv.instr_reencode_ok = scan.reencode_ok && scan.encode_ok;
                inv.code_tries_ok = scan.tries_ok;
            }
            Err(_) => inv.code_parse_ok = false,
        }
        inv
    }
}

/// Known item boundaries: the start of every item the reader can name (class items, method
/// items, name strings, code, debug info, annotations), and the `[start, end)` of the items
/// whose end is known (class items and name strings). A code item must own its bytes: not
/// start inside a range, and not have any known start inside itself.
#[derive(Default)]
struct ItemMap {
    starts: Vec<usize>,
    ranges: Vec<(usize, usize)>,
}

/// What one pass over every method body found. Aggregated, not per item: the corpus
/// reports counts, and any single failure flips the matching flag.
#[derive(Default)]
struct CodeScan {
    instructions: usize,
    opcodes: [u64; 6],
    opcodes_used: usize,
    try_blocks: usize,
    jumps: usize,
    jumps_on_boundary: usize,
    extent_ok: bool,
    reencode_ok: bool,
    decode_ok: bool,
    encode_ok: bool,
    tries_ok: bool,
}

fn scan_code(buf: &[u8], items: &[MethodCode], item_map: &ItemMap) -> CodeScan {
    let starts = &item_map.starts;
    let ranges = &item_map.ranges;
    let mut scan = CodeScan {
        extent_ok: true,
        reencode_ok: true,
        decode_ok: true,
        encode_ok: true,
        tries_ok: true,
        ..CodeScan::default()
    };
    let mut opcodes = std::collections::BTreeSet::new();
    for method_code in items {
        let parsed = &method_code.code;
        // 1. The item must re-encode to exactly the bytes that are on disk.
        if parsed.item.encode() != buf[parsed.offset..parsed.end] {
            scan.reencode_ok = false;
        }
        // 2. The item must own its bytes. It may not start inside another item, and no known
        //    item may start inside it. Note what is deliberately *not* asserted: item order.
        //    673 of 674 samples put the method's AnnotationItem immediately after its body,
        //    one sample (the scrypt SDK module) puts all annotations *before* the bodies, so
        //    adjacency is a producer habit (`AIM2ABC-STAGE2.md` §5.3), not a format rule.
        let starts_inside = ranges
            .partition_point(|(start, _)| *start <= parsed.offset)
            .checked_sub(1)
            .is_some_and(|index| parsed.offset < ranges[index].1);
        let next_known = starts.partition_point(|start| *start <= parsed.offset);
        let swallows = starts
            .get(next_known)
            .is_some_and(|next_start| *next_start < parsed.end);
        if starts_inside || swallows {
            scan.extent_ok = false;
        }
        scan.try_blocks += parsed.item.tries.len();
        // Try ranges and handlers must stay inside the stream and on instruction boundaries;
        // `validate` is the same check the writer refuses to emit without.
        if parsed.item.validate().is_err() {
            scan.tries_ok = false;
        }
        // 3. The instruction stream must decode completely and re-encode bit-exactly.
        let stream = match parsed.item.decode() {
            Ok(stream) => stream,
            Err(_) => {
                scan.decode_ok = false;
                continue;
            }
        };
        let mut boundary = vec![false; parsed.item.instructions.len()];
        for instruction in &stream {
            boundary[instruction.pc] = true;
            opcodes.insert(instruction.opcode);
            match instruction.encode() {
                Ok(bytes) => {
                    if bytes != parsed.item.instructions[instruction.pc..instruction.next_pc()] {
                        scan.encode_ok = false;
                    }
                }
                Err(_) => scan.encode_ok = false,
            }
        }
        for instruction in &stream {
            let Some(target) = instruction.jump_target() else {
                continue;
            };
            scan.jumps += 1;
            if target >= 0 && (target as usize) < boundary.len() && boundary[target as usize] {
                scan.jumps_on_boundary += 1;
            }
        }
        scan.instructions += stream.len();
    }
    scan.opcodes_used = opcodes.len();
    for index in opcodes {
        let word = usize::from(index) / 64;
        let bit = usize::from(index) % 64;
        scan.opcodes[word] |= 1 << bit;
    }
    scan
}

/// The result of reconciling one file.
#[derive(Clone, Debug)]
pub(crate) struct Invariants {
    pub(crate) magic_ok: bool,
    pub(crate) file_size_ok: bool,
    pub(crate) checksum_ok: bool,
    pub(crate) class_idx_off_ok: bool,
    pub(crate) index_section_off_ok: bool,
    pub(crate) literalarray_branch_ok: bool,
    pub(crate) num_indexes_ok: bool,
    pub(crate) field_proto_sentinel_ok: bool,
    pub(crate) four_identities: [bool; 4],
    pub(crate) alignment_ok: bool,
    pub(crate) class_index_sorted: bool,
    pub(crate) prefix_replay_ok: bool,
    pub(crate) checksum_after_replay_ok: bool,
    pub(crate) strings_reencode_ok: bool,
    pub(crate) class_parse_ok: bool,
    pub(crate) classes: usize,
    pub(crate) strings: usize,
    pub(crate) num_fields: usize,
    pub(crate) num_methods: usize,
    /// Methods that carry a `CODE` tag.
    pub(crate) code_items: usize,
    /// Instructions decoded across every body.
    pub(crate) instructions: usize,
    /// Bitmap of the opcode indexes this file uses (326 encodings = 6 words).
    pub(crate) opcodes: [u64; 6],
    /// Distinct opcodes seen.
    pub(crate) opcodes_used: usize,
    pub(crate) try_blocks: usize,
    pub(crate) jumps: usize,
    pub(crate) jumps_on_boundary: usize,
    pub(crate) code_parse_ok: bool,
    pub(crate) code_extent_ok: bool,
    pub(crate) code_reencode_ok: bool,
    pub(crate) instr_decode_ok: bool,
    pub(crate) instr_reencode_ok: bool,
    pub(crate) code_tries_ok: bool,
}

impl Invariants {
    /// Every check, named, in a stable order: the fourteen single checks and then the four
    /// §4.6 identities.
    pub(crate) fn checks(&self) -> Vec<(&'static str, bool)> {
        let mut checks = vec![
            ("magic", self.magic_ok),
            ("file_size", self.file_size_ok),
            ("checksum", self.checksum_ok),
            ("class_idx_off", self.class_idx_off_ok),
            ("index_section_off", self.index_section_off_ok),
            ("literalarray_branch", self.literalarray_branch_ok),
            ("num_indexes", self.num_indexes_ok),
            ("field_proto_sentinel", self.field_proto_sentinel_ok),
            (
                "class_idx_off == index_section_off + 40",
                self.four_identities[0],
            ),
            (
                "method_idx_off == class_idx_off + class_idx_size*4",
                self.four_identities[1],
            ),
            (
                "start_off == method_idx_off + method_idx_size*4",
                self.four_identities[2],
            ),
            ("end_off == file_size", self.four_identities[3]),
            ("alignment", self.alignment_ok),
            ("class_index_sorted", self.class_index_sorted),
            ("prefix_replay", self.prefix_replay_ok),
            ("checksum_after_replay", self.checksum_after_replay_ok),
            ("strings_reencode", self.strings_reencode_ok),
            ("class_parse", self.class_parse_ok),
            ("code_parse", self.code_parse_ok),
            ("code_extent", self.code_extent_ok),
            ("code_reencode", self.code_reencode_ok),
            ("instr_decode", self.instr_decode_ok),
            ("instr_reencode", self.instr_reencode_ok),
            (
                "jump_targets_on_boundary",
                self.jumps == self.jumps_on_boundary,
            ),
            ("try_blocks", self.code_tries_ok),
        ];
        checks.shrink_to_fit();
        checks
    }

    /// Names of the checks that failed.
    pub(crate) fn failures(&self) -> Vec<String> {
        self.checks()
            .into_iter()
            .filter_map(|(name, ok)| if ok { None } else { Some(name.to_string()) })
            .collect()
    }

    pub(crate) fn ok(&self) -> bool {
        self.checks().iter().all(|(_, ok)| *ok)
    }

    /// How many checks hold.
    pub(crate) fn pass_count(&self) -> usize {
        self.checks().iter().filter(|(_, ok)| *ok).count()
    }

    /// How many checks there are.
    pub(crate) fn total_checks(&self) -> usize {
        self.checks().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::backend::abc::writer::{
        write_program, SkeletonClass, SkeletonField, SkeletonMethod, SkeletonProgram,
    };

    fn tiny() -> Vec<u8> {
        let mut class = SkeletonClass::new("La/b/C;");
        class.push_field(SkeletonField::new("v", 0x07, 0));
        class.push_method(SkeletonMethod::new("run", 1));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        write_program(&program).unwrap()
    }

    #[test]
    fn round_trips_a_written_file() {
        let bytes = tiny();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.header.num_classes, 1);
        assert_eq!(file.class_region_index.len(), 2);
        // No body names a string, method or literal array, so the entity-id table is empty:
        // it indexes *referenced* items only, which is what real files do.
        assert!(file.method_region_index.is_empty());
        let classes = file.class_items().unwrap();
        assert_eq!(classes.len(), 1);
        assert_eq!(classes[0].name_str(), "La/b/C;");
        assert_eq!(classes[0].num_fields, 1);
        assert_eq!(classes[0].num_methods, 1);
        assert_eq!(
            file.name_strings().unwrap(),
            vec!["v".to_string(), "run".to_string()]
        );
    }

    #[test]
    fn rejects_a_bad_magic() {
        let mut bytes = tiny();
        bytes[0] = b'X';
        assert_eq!(
            AbcFile::parse(&bytes).unwrap_err(),
            ParseError::Malformed("magic")
        );
    }

    #[test]
    fn rejects_a_truncated_header() {
        assert!(AbcFile::parse(&[0u8; 20]).is_err());
    }

    #[test]
    fn rejects_a_wrong_file_size() {
        let mut bytes = tiny();
        let wrong = (bytes.len() as u32) + 4;
        bytes[0x10..0x14].copy_from_slice(&wrong.to_le_bytes());
        assert_eq!(
            AbcFile::parse(&bytes).unwrap_err(),
            ParseError::Malformed("file_size != buffer length")
        );
    }

    #[test]
    fn replay_prefix_has_the_start_offset_length() {
        let bytes = tiny();
        let file = AbcFile::parse(&bytes).unwrap();
        assert_eq!(file.replay_prefix().len(), file.region.start_off as usize);
    }

    #[test]
    fn verify_is_clean_for_a_written_file() {
        let bytes = tiny();
        let file = AbcFile::parse(&bytes).unwrap();
        let inv = file.verify();
        assert!(inv.ok(), "failures: {:?}", inv.failures());
        assert_eq!(inv.classes, 1);
        assert_eq!(inv.strings, 2);
        assert_eq!(inv.pass_count(), inv.total_checks());
    }
}
