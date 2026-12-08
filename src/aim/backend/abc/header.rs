//! The 14-field, 60-byte `.abc` header.
//!
//! Layout comes from `File::Header` (`libpandafile/file.h:64-79`) and is confirmed against
//! every sample in the corpus: `class_idx_off` is 60 in all of them, and the byte table
//! below decodes each of them without a single extra byte.
//!
//! Two traps:
//!
//! * `version` is four bytes and must be written as a byte array. Writing it as a `u32`
//!   happens to give the same bytes on little-endian hosts, but it makes the intent
//!   unclear and invites an endianness bug later.
//! * `num_literalarrays` / `literalarray_idx_off` are a *version branch*, not free fields.
//!   See [`Version::contains_literalarray_in_header`].

use super::leb128::uleb128_len;
use super::reader::ParseError;
use super::{FieldSpec, HEADER_SIZE, ID_SIZE, INVALID32, MAGIC};

/// Offset of the checksum word (magic occupies `[0, 8)`).
pub(crate) const OFF_CHECKSUM: usize = 0x08;
/// Offset of the version bytes.
pub(crate) const OFF_VERSION: usize = 0x0C;
/// Offset of `file_size`; also the first byte covered by the Adler-32.
pub(crate) const OFF_FILE_SIZE: usize = 0x10;
/// Offset of `num_classes`.
pub(crate) const OFF_NUM_CLASSES: usize = 0x1C;
/// Offset of `class_idx_off`, which is always [`HEADER_SIZE`].
pub(crate) const OFF_CLASS_IDX_OFF: usize = 0x20;
/// Offset of `num_indexes`.
pub(crate) const OFF_NUM_INDEXES: usize = 0x34;
/// Offset of `index_section_off`.
pub(crate) const OFF_INDEX_SECTION_OFF: usize = 0x38;

/// Every header field with its byte offset and width — the table the writer and the tests
/// both read, so the two can never drift apart.
pub(crate) const HEADER_FIELDS: [FieldSpec; 14] = [
    FieldSpec {
        name: "magic",
        offset: 0x00,
        width: 8,
    },
    FieldSpec {
        name: "checksum",
        offset: 0x08,
        width: 4,
    },
    FieldSpec {
        name: "version",
        offset: 0x0C,
        width: 4,
    },
    FieldSpec {
        name: "file_size",
        offset: 0x10,
        width: 4,
    },
    FieldSpec {
        name: "foreign_off",
        offset: 0x14,
        width: 4,
    },
    FieldSpec {
        name: "foreign_size",
        offset: 0x18,
        width: 4,
    },
    FieldSpec {
        name: "num_classes",
        offset: 0x1C,
        width: 4,
    },
    FieldSpec {
        name: "class_idx_off",
        offset: 0x20,
        width: 4,
    },
    FieldSpec {
        name: "num_lnps",
        offset: 0x24,
        width: 4,
    },
    FieldSpec {
        name: "lnp_idx_off",
        offset: 0x28,
        width: 4,
    },
    FieldSpec {
        name: "num_literalarrays",
        offset: 0x2C,
        width: 4,
    },
    FieldSpec {
        name: "literalarray_idx_off",
        offset: 0x30,
        width: 4,
    },
    FieldSpec {
        name: "num_indexes",
        offset: 0x34,
        width: 4,
    },
    FieldSpec {
        name: "index_section_off",
        offset: 0x38,
        width: 4,
    },
];

/// `{major, minor, feature, build}` — compared byte-wise, which is exactly the semantics of
/// the runtime's `IsVersionLessOrEqual` (it walks the four bytes in order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Version(pub(crate) [u8; 4]);

impl Version {
    /// What `aim2abc` writes: the generation every `actual/` product in the corpus uses and
    /// the one that has been run on a device.
    pub(crate) const TARGET: Version = Version([13, 0, 1, 0]);

    /// `LAST_CONTAINS_LITERAL_IN_HEADER_VERSION` (`file.h:545`).
    pub(crate) const LAST_CONTAINS_LITERAL_IN_HEADER: Version = Version([12, 0, 6, 0]);

    /// The third generation found in real products; structurally identical to
    /// [`Version::TARGET`] and only distinguishable by these four bytes.
    pub(crate) const V24: Version = Version([24, 0, 0, 0]);

    /// `ContainsLiteralArrayInHeader` (`file.cpp:792-795`): true for
    /// `version <= {12,0,6,0}`. The comparison is `<=`, so `{12,0,6,0}` itself still keeps
    /// the literalarray index inside the header.
    pub(crate) fn contains_literalarray_in_header(self) -> bool {
        self <= Self::LAST_CONTAINS_LITERAL_IN_HEADER
    }

    /// API-12-and-later layout switch: no Proto region, `proto_idx = 0xFFFF`, and the
    /// field/proto region indexes are not emitted. Every version in the corpus is in this
    /// family, including `{12,0,2,0}`.
    pub(crate) fn is_api_12_or_later(self) -> bool {
        self.0[0] >= 12
    }
}

/// `File::Header`, field for field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) checksum: u32,
    pub(crate) version: Version,
    pub(crate) file_size: u32,
    pub(crate) foreign_off: u32,
    pub(crate) foreign_size: u32,
    pub(crate) num_classes: u32,
    pub(crate) class_idx_off: u32,
    pub(crate) num_lnps: u32,
    pub(crate) lnp_idx_off: u32,
    pub(crate) num_literalarrays: u32,
    pub(crate) literalarray_idx_off: u32,
    pub(crate) num_indexes: u32,
    pub(crate) index_section_off: u32,
}

impl Header {
    /// Applies the literalarray version branch to a skeleton header: either the sentinel
    /// pair (newer than `{12,0,6,0}`) or real offsets just after the class index.
    pub(crate) fn set_literalarray_layout(&mut self) {
        if self.version.contains_literalarray_in_header() {
            self.literalarray_idx_off = HEADER_SIZE + self.num_classes * ID_SIZE;
            self.index_section_off = self.literalarray_idx_off + self.num_literalarrays * ID_SIZE;
        } else {
            self.num_literalarrays = INVALID32;
            self.literalarray_idx_off = INVALID32;
            self.index_section_off = HEADER_SIZE + self.num_classes * ID_SIZE;
        }
    }

    /// Serialise to the 60-byte on-disk form.
    pub(crate) fn encode(&self) -> [u8; HEADER_SIZE as usize] {
        let mut buf = [0u8; HEADER_SIZE as usize];
        buf[0..8].copy_from_slice(&MAGIC);
        buf[OFF_CHECKSUM..OFF_CHECKSUM + 4].copy_from_slice(&self.checksum.to_le_bytes());
        buf[OFF_VERSION..OFF_VERSION + 4].copy_from_slice(&self.version.0);
        let mut put = |off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(OFF_FILE_SIZE, self.file_size);
        put(0x14, self.foreign_off);
        put(0x18, self.foreign_size);
        put(OFF_NUM_CLASSES, self.num_classes);
        put(OFF_CLASS_IDX_OFF, self.class_idx_off);
        put(0x24, self.num_lnps);
        put(0x28, self.lnp_idx_off);
        put(0x2C, self.num_literalarrays);
        put(0x30, self.literalarray_idx_off);
        put(OFF_NUM_INDEXES, self.num_indexes);
        put(OFF_INDEX_SECTION_OFF, self.index_section_off);
        buf
    }

    /// Parse the 60-byte header.
    pub(crate) fn parse(buf: &[u8]) -> Result<Header, ParseError> {
        if buf.len() < HEADER_SIZE as usize {
            return Err(ParseError::Truncated("header"));
        }
        if buf[0..8] != MAGIC {
            return Err(ParseError::Malformed("magic"));
        }
        let u32_at = |off: usize| -> u32 {
            u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
        };
        Ok(Header {
            checksum: u32_at(OFF_CHECKSUM),
            version: Version([buf[12], buf[13], buf[14], buf[15]]),
            file_size: u32_at(OFF_FILE_SIZE),
            foreign_off: u32_at(0x14),
            foreign_size: u32_at(0x18),
            num_classes: u32_at(OFF_NUM_CLASSES),
            class_idx_off: u32_at(OFF_CLASS_IDX_OFF),
            num_lnps: u32_at(0x24),
            lnp_idx_off: u32_at(0x28),
            num_literalarrays: u32_at(0x2C),
            literalarray_idx_off: u32_at(0x30),
            num_indexes: u32_at(OFF_NUM_INDEXES),
            index_section_off: u32_at(OFF_INDEX_SECTION_OFF),
        })
    }
}

/// Width of the fixed part of a class item that precedes `class_data`, given the encoded
/// class name: inline `StringItem` + `super_class` + `access_flags` + the two counts.
pub(crate) fn class_fixed_prefix_len(
    name_item_len: usize,
    access_flags: u32,
    num_fields: u32,
    num_methods: u32,
) -> usize {
    name_item_len
        + 4
        + uleb128_len(access_flags)
        + uleb128_len(num_fields)
        + uleb128_len(num_methods)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_fourteen_fields_and_sixty_bytes() {
        assert_eq!(HEADER_FIELDS.len(), 14);
        let mut end = 0;
        for field in HEADER_FIELDS {
            assert_eq!(field.offset, end, "{} is not contiguous", field.name);
            end += field.width;
        }
        assert_eq!(end, 60);
        assert_eq!(HEADER_SIZE, 60);
    }

    #[test]
    fn header_field_offsets_are_the_documented_ones() {
        let expected = [
            ("magic", 0x00, 8),
            ("checksum", 0x08, 4),
            ("version", 0x0C, 4),
            ("file_size", 0x10, 4),
            ("foreign_off", 0x14, 4),
            ("foreign_size", 0x18, 4),
            ("num_classes", 0x1C, 4),
            ("class_idx_off", 0x20, 4),
            ("num_lnps", 0x24, 4),
            ("lnp_idx_off", 0x28, 4),
            ("num_literalarrays", 0x2C, 4),
            ("literalarray_idx_off", 0x30, 4),
            ("num_indexes", 0x34, 4),
            ("index_section_off", 0x38, 4),
        ];
        for (i, (name, offset, width)) in expected.into_iter().enumerate() {
            assert_eq!(HEADER_FIELDS[i].name, name);
            assert_eq!(HEADER_FIELDS[i].offset, offset);
            assert_eq!(HEADER_FIELDS[i].width, width);
        }
    }

    fn sample_header() -> Header {
        Header {
            checksum: 0x7A92_3680,
            version: Version::TARGET,
            file_size: 8420,
            foreign_off: 0,
            foreign_size: 0,
            num_classes: 13,
            class_idx_off: 60,
            num_lnps: 23,
            lnp_idx_off: 0x18AF,
            num_literalarrays: INVALID32,
            literalarray_idx_off: INVALID32,
            num_indexes: 1,
            index_section_off: 0x70,
        }
    }

    #[test]
    fn header_roundtrips_through_its_bytes() {
        let header = sample_header();
        let bytes = header.encode();
        assert_eq!(bytes.len(), 60);
        assert_eq!(Header::parse(&bytes).unwrap(), header);
    }

    #[test]
    fn header_bytes_match_a_real_sample() {
        // The 13.0.1.0 sample documented in ABC-FORMAT.md §10.1.
        let header = sample_header();
        let bytes = header.encode();
        assert_eq!(&bytes[0x00..0x08], b"PANDA\0\0\0");
        assert_eq!(&bytes[0x08..0x0C], &[0x80, 0x36, 0x92, 0x7A]);
        assert_eq!(&bytes[0x0C..0x10], &[0x0D, 0x00, 0x01, 0x00]);
        assert_eq!(&bytes[0x10..0x14], &[0xE4, 0x20, 0x00, 0x00]);
        assert_eq!(&bytes[0x14..0x1C], &[0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&bytes[0x1C..0x24], &[0x0D, 0, 0, 0, 0x3C, 0, 0, 0]);
        assert_eq!(&bytes[0x24..0x2C], &[0x17, 0, 0, 0, 0xAF, 0x18, 0, 0]);
        assert_eq!(
            &bytes[0x2C..0x34],
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
        );
        assert_eq!(&bytes[0x34..0x3C], &[0x01, 0, 0, 0, 0x70, 0, 0, 0]);
    }

    #[test]
    fn version_comparison_is_inclusive() {
        // `<=` matters: 12.0.6.0 itself still carries the literalarray index in the header.
        assert!(Version::LAST_CONTAINS_LITERAL_IN_HEADER.contains_literalarray_in_header());
        assert!(Version([12, 0, 2, 0]).contains_literalarray_in_header());
        assert!(!Version::TARGET.contains_literalarray_in_header());
        assert!(!Version::V24.contains_literalarray_in_header());
        // Byte-wise, not numeric: 12.0.6.0 < 12.0.10.0 because 6 < 10 in the third byte.
        assert!(Version([12, 0, 6, 0]) < Version([12, 0, 10, 0]));
    }

    #[test]
    fn literalarray_layout_follows_the_version_branch() {
        let mut old = sample_header();
        old.version = Version([12, 0, 6, 0]);
        old.num_classes = 12;
        old.num_literalarrays = 11;
        old.set_literalarray_layout();
        assert_eq!(old.literalarray_idx_off, 108);
        assert_eq!(old.index_section_off, 152);

        let mut new = sample_header();
        new.num_classes = 13;
        new.num_literalarrays = 11;
        new.set_literalarray_layout();
        assert_eq!(new.num_literalarrays, INVALID32);
        assert_eq!(new.literalarray_idx_off, INVALID32);
        assert_eq!(new.index_section_off, 112);
    }

    #[test]
    fn class_idx_off_is_the_header_size() {
        let mut header = sample_header();
        header.set_literalarray_layout();
        assert_eq!(header.class_idx_off, HEADER_SIZE);
    }
}
