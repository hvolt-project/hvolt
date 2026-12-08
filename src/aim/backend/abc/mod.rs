//! `aim2abc` — the in-tree `.abc` writer that replaces the external `es2abc` binary.
//!
//! Stage 1 is the *file skeleton*: the 14-field header, the 10-field region header, the
//! class/method/field/proto region indexes, the MUTF-8 string region and the Adler-32
//! checksum. Method bodies (the Code region, ISA-level instruction encoding) are stage 2,
//! so a skeleton method is written with an empty `method_data` and no `CODE` tag.
//!
//! The writer is self-contained: `abc` reads nothing from `aim::node`, `frontend` or the rest
//! of `backend` except in `lower`, which is the AIM-to-`SkeletonProgram` mapping and the one
//! place the node set is consumed; everything else here can be built and tested on its own.
//! The authoritative field-level reference is
//! `work/migrate-align/abc-format/file/ABC-FORMAT.md`.
//!
//! Two rules from that document drive the whole design and are easy to get wrong:
//!
//! * `Adler-32` runs over `[12, file_size)` with initial value `1` and lands at offset `8`.
//! * The literalarray header pair is a version branch compared with **`<=`**: version
//!   `<= {12,0,6,0}` writes real values, anything above writes the `0xFFFFFFFF` sentinel.
//!   API 12 and API 13 therefore disagree here even though both are "API 12+".

#![allow(dead_code)] // stage 2's code generator consumes the rest of this vocabulary.

pub(crate) mod body;
pub(crate) mod checksum;
pub(crate) mod code;
#[cfg(test)]
pub(crate) mod corpus;
pub(crate) mod deps;
pub(crate) mod header;
#[cfg(test)]
pub(crate) mod ic_score;
pub(crate) mod ic_slot;
pub(crate) mod id_table;
pub(crate) mod isa;
pub(crate) mod isa_table;
pub(crate) mod item_container;
pub(crate) mod layout;
pub(crate) mod leb128;
pub(crate) mod lexscope;
pub(crate) mod literal;
pub(crate) mod lower;
pub(crate) mod mangle;
pub(crate) mod reader;
pub(crate) mod record;
pub(crate) mod regions;
pub(crate) mod string_table;
pub(crate) mod writer;

/// The eight magic bytes every `.abc` file opens with: `PANDA` and three zero bytes
/// (`libpandafile/file.h:64-79`).
pub(crate) const MAGIC: [u8; 8] = *b"PANDA\0\0\0";
/// The fixed file header's size; the 14-field table in [`header::HEADER_FIELDS`] sums to it.
pub(crate) const HEADER_SIZE: u32 = 60;
/// One region header's size; the 10-field table in [`regions::REGION_FIELDS`] sums to it.
pub(crate) const REGION_HEADER_SIZE: u32 = 40;
/// One entity id's width: the id region arrays hold `u32`s.
pub(crate) const ID_SIZE: u32 = 4;
/// The "no id" sentinel of a 32-bit id slot (the literalarray header pair above the version
/// branch).
pub(crate) const INVALID32: u32 = u32::MAX;
/// The "no id" sentinel of a 16-bit id slot (a foreign method's proto slot, API 12+).
pub(crate) const INVALID16: u16 = u16::MAX;
/// The widest index one region header can hold: `IndexItem::Add` fails at `0xFFFE`
/// (`libpandafile/file_item_container.cpp:577-586`).
pub(crate) const MAX_INDEX_16: u32 = 0xFFFE;

/// One header field's name, byte offset and byte width: the table the writer and the tests
/// both read, so the two can never drift apart.
pub(crate) struct FieldSpec {
    pub(crate) name: &'static str,
    pub(crate) offset: usize,
    pub(crate) width: usize,
}
