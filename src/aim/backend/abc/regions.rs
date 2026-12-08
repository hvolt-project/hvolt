//! The region header (10 fields / 40 bytes) and the region index arrays.
//!
//! The file has eight *content* sections — class, method, field, proto, string,
//! literalarray, code, debug — but only four of them get a region index: class, method,
//! field and proto. The other four are reached by 32-bit absolute offset instead, so they
//! have no size/offset pair here. And from API 12 on, the field and proto indexes are not
//! emitted at all: both of their pairs are the `0xFFFFFFFF` sentinel, which is why a real
//! region header has exactly two live index pairs plus two dead ones.
//!
//! The index arrays sit *before* the data they index and still belong to the index section,
//! so `class_idx_off < start_off` is by design, not an error.

use super::header::Header;
use super::reader::ParseError;
use super::{FieldSpec, HEADER_SIZE, ID_SIZE, INVALID32, REGION_HEADER_SIZE};

/// Every region-header field with its offset inside the structure.
pub(crate) const REGION_FIELDS: [FieldSpec; 10] = [
    FieldSpec {
        name: "start_off",
        offset: 0x00,
        width: 4,
    },
    FieldSpec {
        name: "end_off",
        offset: 0x04,
        width: 4,
    },
    FieldSpec {
        name: "class_idx_size",
        offset: 0x08,
        width: 4,
    },
    FieldSpec {
        name: "class_idx_off",
        offset: 0x0C,
        width: 4,
    },
    FieldSpec {
        name: "method_idx_size",
        offset: 0x10,
        width: 4,
    },
    FieldSpec {
        name: "method_idx_off",
        offset: 0x14,
        width: 4,
    },
    FieldSpec {
        name: "field_idx_size",
        offset: 0x18,
        width: 4,
    },
    FieldSpec {
        name: "field_idx_off",
        offset: 0x1C,
        width: 4,
    },
    FieldSpec {
        name: "proto_idx_size",
        offset: 0x20,
        width: 4,
    },
    FieldSpec {
        name: "proto_idx_off",
        offset: 0x24,
        width: 4,
    },
];

/// The four §4.6 identities a writer must satisfy, in order.
pub(crate) const FOUR_IDENTITIES: [&str; 4] = [
    "class_idx_off == index_section_off + 40",
    "method_idx_off == class_idx_off + class_idx_size * 4",
    "start_off == method_idx_off + method_idx_size * 4",
    "end_off == file_size",
];

/// `File::IndexHeader`, field for field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RegionHeader {
    pub(crate) start_off: u32,
    pub(crate) end_off: u32,
    pub(crate) class_idx_size: u32,
    pub(crate) class_idx_off: u32,
    pub(crate) method_idx_size: u32,
    pub(crate) method_idx_off: u32,
    pub(crate) field_idx_size: u32,
    pub(crate) field_idx_off: u32,
    pub(crate) proto_idx_size: u32,
    pub(crate) proto_idx_off: u32,
}

impl RegionHeader {
    /// Serialise to the 40-byte on-disk form.
    pub(crate) fn encode(&self) -> [u8; REGION_HEADER_SIZE as usize] {
        let mut buf = [0u8; REGION_HEADER_SIZE as usize];
        let words = [
            self.start_off,
            self.end_off,
            self.class_idx_size,
            self.class_idx_off,
            self.method_idx_size,
            self.method_idx_off,
            self.field_idx_size,
            self.field_idx_off,
            self.proto_idx_size,
            self.proto_idx_off,
        ];
        for (i, word) in words.into_iter().enumerate() {
            buf[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        buf
    }

    /// Parse the region header at `off`.
    pub(crate) fn parse(buf: &[u8], off: usize) -> Result<RegionHeader, ParseError> {
        if buf.len() < off + REGION_HEADER_SIZE as usize {
            return Err(ParseError::Truncated("region header"));
        }
        let word = |i: usize| -> u32 {
            let at = off + i * 4;
            u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
        };
        Ok(RegionHeader {
            start_off: word(0),
            end_off: word(1),
            class_idx_size: word(2),
            class_idx_off: word(3),
            method_idx_size: word(4),
            method_idx_off: word(5),
            field_idx_size: word(6),
            field_idx_off: word(7),
            proto_idx_size: word(8),
            proto_idx_off: word(9),
        })
    }

    /// The header a writer of this generation emits: two live index pairs, two sentinels.
    pub(crate) fn synthesise(
        start_off: u32,
        end_off: u32,
        class_idx_size: u32,
        class_idx_off: u32,
        method_idx_size: u32,
        method_idx_off: u32,
        api_12_or_later: bool,
    ) -> RegionHeader {
        let (field_idx_size, field_idx_off, proto_idx_size, proto_idx_off) = if api_12_or_later {
            (INVALID32, INVALID32, INVALID32, INVALID32)
        } else {
            // Pre-API-12 files carry two more index pairs after the method one. `aim2abc`
            // only ever writes the API-12 layout, so the pre-12 branch is spelled out for
            // completeness and rejected by the caller.
            (0, 0, 0, 0)
        };
        RegionHeader {
            start_off,
            end_off,
            class_idx_size,
            class_idx_off,
            method_idx_size,
            method_idx_off,
            field_idx_size,
            field_idx_off,
            proto_idx_size,
            proto_idx_off,
        }
    }

    /// Check the four §4.6 identities plus the header-side formula they depend on.
    pub(crate) fn identities(&self, header: &Header) -> [bool; 4] {
        [
            self.class_idx_off == header.index_section_off + REGION_HEADER_SIZE,
            self.method_idx_off == self.class_idx_off + self.class_idx_size * ID_SIZE,
            self.start_off == self.method_idx_off + self.method_idx_size * ID_SIZE,
            self.end_off == header.file_size,
        ]
    }

    /// Names of the identities that do **not** hold.
    pub(crate) fn failed_identities(&self, header: &Header) -> Vec<&'static str> {
        self.identities(header)
            .into_iter()
            .zip(FOUR_IDENTITIES)
            .filter_map(|(ok, name)| if ok { None } else { Some(name) })
            .collect()
    }

    /// Whether the field/proto pairs are the sentinels this generation expects.
    pub(crate) fn field_proto_is_sentinel(&self) -> bool {
        (
            self.field_idx_size,
            self.field_idx_off,
            self.proto_idx_size,
            self.proto_idx_off,
        ) == (INVALID32, INVALID32, INVALID32, INVALID32)
    }
}

/// Where the pieces of a one-region index section land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IndexLayout {
    pub(crate) index_section_off: u32,
    pub(crate) class_idx_off: u32,
    pub(crate) method_idx_off: u32,
    /// First byte after the index arrays: the first *item* of the region.
    pub(crate) start_off: u32,
}

/// Lay out the index section for `num_regions` region headers followed by the class and
/// method index arrays. The arrays are packed with no padding, which is what makes the
/// §4.6 identities hold byte for byte.
pub(crate) fn layout_index_section(
    index_section_off: u32,
    num_regions: u32,
    class_idx_size: u32,
    method_idx_size: u32,
) -> IndexLayout {
    let class_idx_off = index_section_off + num_regions * REGION_HEADER_SIZE;
    let method_idx_off = class_idx_off + class_idx_size * ID_SIZE;
    let start_off = method_idx_off + method_idx_size * ID_SIZE;
    IndexLayout {
        index_section_off,
        class_idx_off,
        method_idx_off,
        start_off,
    }
}

/// `index_section_off` for the active version branch (`file_item_container.cpp:623-647`).
pub(crate) fn index_section_off(header: &Header) -> u32 {
    if header.version.contains_literalarray_in_header() {
        HEADER_SIZE + header.num_classes * ID_SIZE + header.num_literalarrays * ID_SIZE
    } else {
        HEADER_SIZE + header.num_classes * ID_SIZE
    }
}

/// Build a `ClassRegionIndex`: primitive type codes ascending first, then the class items by
/// their offset in the file. `class_idx` / `type_idx` in method and field items are indexes
/// into *this* array, so the order is load-bearing.
pub(crate) fn class_region_index(primitive_codes: &[u8], class_offsets: &[u32]) -> Vec<u32> {
    let mut primitives: Vec<u32> = primitive_codes.iter().map(|&c| u32::from(c)).collect();
    primitives.sort_unstable();
    primitives.dedup();
    let mut sorted_classes = class_offsets.to_vec();
    sorted_classes.sort_unstable();
    primitives.into_iter().chain(sorted_classes).collect()
}

/// Serialise a `u32` index array.
pub(crate) fn encode_index(entries: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 4);
    for entry in entries {
        out.extend_from_slice(&entry.to_le_bytes());
    }
    out
}

/// Parse `count` `u32` entries starting at `off`.
pub(crate) fn parse_index(buf: &[u8], off: u32, count: u32) -> Result<Vec<u32>, ParseError> {
    let off = off as usize;
    let count = count as usize;
    let end = off
        .checked_add(count * 4)
        .ok_or(ParseError::Malformed("index size overflow"))?;
    if buf.len() < end {
        return Err(ParseError::Truncated("index array"));
    }
    Ok((0..count)
        .map(|i| {
            let at = off + i * 4;
            u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_with(index_section_off: u32, file_size: u32) -> Header {
        Header {
            checksum: 0,
            version: super::super::header::Version::TARGET,
            file_size,
            foreign_off: 0,
            foreign_size: 0,
            num_classes: 13,
            class_idx_off: 60,
            num_lnps: 0,
            lnp_idx_off: file_size,
            num_literalarrays: INVALID32,
            literalarray_idx_off: INVALID32,
            num_indexes: 1,
            index_section_off,
        }
    }

    #[test]
    fn region_header_is_ten_fields_and_forty_bytes() {
        assert_eq!(REGION_FIELDS.len(), 10);
        let mut end = 0;
        for field in REGION_FIELDS {
            assert_eq!(field.offset, end, "{} is not contiguous", field.name);
            end += field.width;
        }
        assert_eq!(end, 40);
        assert_eq!(REGION_HEADER_SIZE, 40);
    }

    #[test]
    fn region_header_offsets_are_the_documented_ones() {
        let expected = [
            ("start_off", 0x00),
            ("end_off", 0x04),
            ("class_idx_size", 0x08),
            ("class_idx_off", 0x0C),
            ("method_idx_size", 0x10),
            ("method_idx_off", 0x14),
            ("field_idx_size", 0x18),
            ("field_idx_off", 0x1C),
            ("proto_idx_size", 0x20),
            ("proto_idx_off", 0x24),
        ];
        for (i, (name, offset)) in expected.into_iter().enumerate() {
            assert_eq!(REGION_FIELDS[i].name, name);
            assert_eq!(REGION_FIELDS[i].offset, offset);
            assert_eq!(REGION_FIELDS[i].width, 4);
        }
    }

    #[test]
    fn region_header_roundtrips_and_matches_a_real_sample() {
        // ABC-FORMAT.md §4.6 / §10.1: the 8420-byte 13.0.1.0 sample.
        let region = RegionHeader {
            start_off: 0x1A8,
            end_off: 0x20E4,
            class_idx_size: 13,
            class_idx_off: 0x98,
            method_idx_size: 55,
            method_idx_off: 0xCC,
            field_idx_size: INVALID32,
            field_idx_off: INVALID32,
            proto_idx_size: INVALID32,
            proto_idx_off: INVALID32,
        };
        let bytes = region.encode();
        assert_eq!(bytes.len(), 40);
        assert_eq!(&bytes[0x08..0x0C], &[13, 0, 0, 0]);
        assert_eq!(&bytes[0x0C..0x10], &[0x98, 0, 0, 0]);
        assert_eq!(&bytes[0x10..0x14], &[55, 0, 0, 0]);
        assert_eq!(&bytes[0x14..0x18], &[0xCC, 0, 0, 0]);
        assert_eq!(&bytes[0x18..0x28], &[0xFF; 16]);
        assert_eq!(RegionHeader::parse(&bytes, 0).unwrap(), region);
    }

    #[test]
    fn four_identities_hold_for_a_consistent_region() {
        // index_section_off = 60 + 13*4 = 112; region header 40 B; 13 + 55 entries.
        let header = header_with(112, 0x20E4);
        let layout = layout_index_section(header.index_section_off, 1, 13, 55);
        assert_eq!(layout.class_idx_off, 152);
        assert_eq!(layout.method_idx_off, 204);
        assert_eq!(layout.start_off, 424);
        let region = RegionHeader::synthesise(
            424,
            0x20E4,
            13,
            layout.class_idx_off,
            55,
            layout.method_idx_off,
            header.version.is_api_12_or_later(),
        );
        assert_eq!(region.identities(&header), [true; 4]);
        assert!(region.failed_identities(&header).is_empty());
        assert!(region.field_proto_is_sentinel());
        // The sample's own numbers, cross-checked against the spec's hexdump.
        assert_eq!(layout.start_off, 0x1A8);
        assert_eq!(layout.class_idx_off, 0x98);
        assert_eq!(layout.method_idx_off, 0xCC);
    }

    #[test]
    fn each_identity_can_fail_on_its_own() {
        let header = header_with(112, 0x1000);
        let good = RegionHeader {
            start_off: 424,
            end_off: 0x1000,
            class_idx_size: 13,
            class_idx_off: 152,
            method_idx_size: 55,
            method_idx_off: 204,
            field_idx_size: INVALID32,
            field_idx_off: INVALID32,
            proto_idx_size: INVALID32,
            proto_idx_off: INVALID32,
        };
        assert_eq!(good.failed_identities(&header).len(), 0);

        // The identities form a chain: each offset is the previous array's end, so moving
        // one reports it and the one that reads it.
        let mut broken = good;
        broken.class_idx_off += 4;
        assert_eq!(
            broken.failed_identities(&header),
            vec![FOUR_IDENTITIES[0], FOUR_IDENTITIES[1]]
        );

        let mut broken = good;
        broken.method_idx_off += 4;
        assert_eq!(
            broken.failed_identities(&header),
            vec![FOUR_IDENTITIES[1], FOUR_IDENTITIES[2]]
        );

        let mut broken = good;
        broken.start_off += 4;
        assert_eq!(broken.failed_identities(&header), vec![FOUR_IDENTITIES[2]]);

        let mut broken = good;
        broken.end_off -= 4;
        assert_eq!(broken.failed_identities(&header), vec![FOUR_IDENTITIES[3]]);
    }

    #[test]
    fn index_section_off_follows_the_literalarray_branch() {
        let mut header = header_with(0, 0);
        header.num_classes = 13;
        header.num_literalarrays = INVALID32;
        assert_eq!(index_section_off(&header), 112);

        let mut old = header_with(0, 0);
        old.version = super::super::header::Version([12, 0, 6, 0]);
        old.num_classes = 12;
        old.num_literalarrays = 11;
        assert_eq!(index_section_off(&old), 152);
    }

    #[test]
    fn class_region_index_puts_primitives_first_and_dedupes() {
        let index = class_region_index(&[0x06, 0x02, 0x06], &[0x800, 0x200, 0x3F7]);
        assert_eq!(index, vec![0x02, 0x06, 0x200, 0x3F7, 0x800]);
    }

    #[test]
    fn index_arrays_roundtrip() {
        let entries = vec![0x02u32, 0x06, 0x200, 0x3F7];
        let bytes = encode_index(&entries);
        assert_eq!(bytes.len(), 16);
        assert_eq!(parse_index(&bytes, 0, 4).unwrap(), entries);
        assert!(parse_index(&bytes, 0, 5).is_err());
    }
}
