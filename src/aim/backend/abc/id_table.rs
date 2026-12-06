//! The unified **entity-id table** — `RegionHeader::method_idx_*`.
//!
//! `IndexType::METHOD_STRING_LITERAL` serves Method, StringItem and LiteralArrayItem alike.
//! Only items referenced by bytecode enter the table (`AddBytecodeIndexDependencies`,
//! `assembly-emitter.cpp:541-591`). The target order is the shared `ReferenceLayout`: after
//! deduplication, entries are sorted by absolute item offset and their position is the id.
//! This directly implements the measured invariant that increasing ids have strictly
//! increasing offsets; it does not use the stock creation-global-stamp comparator.
//!
//! The writer sizes the index from distinct references before layout, then fills fixed-width
//! `u16` operands after offsets are known. Ids do not change instruction sizes.

use super::MAX_INDEX_16;

/// Which kind of item an id operand points at.
///
/// The file does not store the kind: all three share `IndexType::METHOD_STRING_LITERAL`
/// (`libpandafile/file_items.h:154-157`), and the operand's declared type decides how the
/// target is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum IdKind {
    /// A `Method` / `ForeignMethod` item: named by `InstFlags::METHOD_ID`
    /// (`definefunc`, `definemethod`, `defineclasswithbuffer`).
    Method,
    /// A `StringItem`: named by `InstFlags::STRING_ID` (`lda.str`, `ldobjbyname`,
    /// `call*withname`, …).
    String,
    /// A `LiteralArrayItem`: named by `InstFlags::LITERALARRAY_ID`
    /// (`createarraywithbuffer`, `newlexenvwithname`, …).
    LiteralArray,
}

/// One table entry. The target layout ranks by absolute item offset; the same offset is
/// also the value written by `IndexItem::Write` (`file_item_container.cpp:964-978`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IdTarget {
    pub(crate) offset: u32,
    pub(crate) kind: IdKind,
}

impl IdTarget {
    pub(crate) fn new(offset: u32, kind: IdKind) -> IdTarget {
        IdTarget { offset, kind }
    }
}

/// A symbolic reference to the item an id operand points at.
///
/// A body is planned before the layout exists, so it names its target the way the writer
/// names items — by text for strings and methods, by index for the literal array region.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum IdRef {
    /// A string item, by its text. Identical text is one item, so identical text is one id.
    Text(String),
    /// A method item, by the (already mangled) name it is filed under.
    Method(String),
    /// A literal array, by its index in [`super::writer::SkeletonProgram::literals`].
    LiteralArray(usize),
}

/// One `u16` operand inside one method body that must be filled in with a table id.
///
/// `at` is the byte offset of the operand inside `SkeletonCode::instructions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdPatch {
    pub(crate) at: usize,
    pub(crate) reference: IdRef,
}

impl IdPatch {
    pub(crate) fn new(at: usize, reference: IdRef) -> IdPatch {
        IdPatch { at, reference }
    }

    /// Write the resolved id into `instructions` little-endian.
    ///
    /// Refuses a site that does not fit: a patch that landed outside its body would silently
    /// rewrite the next instruction instead of failing.
    pub(crate) fn apply(&self, id: u16, instructions: &mut [u8]) -> Result<(), TableError> {
        let end = self.at + 2;
        if end > instructions.len() {
            return Err(TableError::PatchOutOfRange {
                at: self.at,
                len: instructions.len(),
            });
        }
        instructions[self.at..end].copy_from_slice(&id.to_le_bytes());
        Ok(())
    }
}

/// Why an entity-id table could not be built or applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableError {
    /// Two *different* kinds claimed one layout offset: a writer bug, because one item is
    /// one item.
    KindClash { offset: u32 },
    /// More referenced items than one region can index (`MAX_INDEX_16`, the `max_index` the
    /// container passes to `IndexItem`, `file_item_container.cpp:1020-1025`).
    TooManyEntries(usize),
    /// A patch site does not leave room for the two bytes it owns.
    PatchOutOfRange { at: usize, len: usize },
}

impl core::fmt::Display for TableError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            TableError::KindClash { offset } => {
                write!(f, "two item kinds share layout offset {offset}")
            }
            TableError::TooManyEntries(count) => write!(
                f,
                "{count} referenced items exceed MAX_INDEX_16 ({MAX_INDEX_16}), split the region"
            ),
            TableError::PatchOutOfRange { at, len } => write!(
                f,
                "id patch at {at} needs two bytes but the body is {len} bytes"
            ),
        }
    }
}

/// The entity-id table: referenced items in layout-offset order, index = id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EntityIdTable {
    entries: Vec<IdTarget>,
}

impl EntityIdTable {
    /// Build the table from every item a body refers to.
    ///
    /// Deduplicates by item offset and sorts in target layout order. The id of an item is its
    /// position afterwards. Two different kinds at one offset are rejected as a writer bug.
    pub(crate) fn build<I: IntoIterator<Item = IdTarget>>(
        targets: I,
    ) -> Result<EntityIdTable, TableError> {
        let mut sorted: Vec<IdTarget> = targets.into_iter().collect();
        sorted.sort_by_key(|target| (target.offset, target.kind as u8));
        let mut entries: Vec<IdTarget> = Vec::with_capacity(sorted.len());
        for target in sorted {
            match entries.last() {
                // Same item reached from several operands: one entry, the way `std::set`
                // keeps it. Two kinds for one stamp cannot be one item.
                Some(previous) if previous.offset == target.offset => {
                    if previous.kind != target.kind {
                        return Err(TableError::KindClash {
                            offset: target.offset,
                        });
                    }
                }
                _ => entries.push(target),
            }
        }
        if entries.len() > MAX_INDEX_16 as usize {
            return Err(TableError::TooManyEntries(entries.len()));
        }
        Ok(EntityIdTable { entries })
    }

    /// Number of indexed items (`RegionHeader::method_idx_size`, `libpandafile/file.h:87`).
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The offsets, already in table order: exactly what the index array holds.
    pub(crate) fn offsets(&self) -> Vec<u32> {
        self.entries.iter().map(|entry| entry.offset).collect()
    }

    /// The entry an id operand resolves to.
    pub(crate) fn resolve(&self, id: u16) -> Option<IdTarget> {
        self.entries.get(id as usize).copied()
    }

    /// The id of an item, or `None` when no operand refers to it.
    ///
    /// A linear scan while writing a file; the table is at most `MAX_INDEX_16` entries.
    pub(crate) fn id_of(&self, offset: u32) -> Option<u16> {
        self.entries
            .iter()
            .position(|entry| entry.offset == offset)
            .map(|index| index as u16)
    }

    /// The kind an id operand must expect. `None` if the id is out of range.
    pub(crate) fn kind_of(&self, id: u16) -> Option<IdKind> {
        self.resolve(id).map(|entry| entry.kind)
    }

    pub(crate) fn entries(&self) -> &[IdTarget] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_follow_layout_offset_order() {
        let table = EntityIdTable::build([
            IdTarget::new(0x900, IdKind::String),
            IdTarget::new(0x120, IdKind::Method),
            IdTarget::new(0x900, IdKind::String),
            IdTarget::new(0x640, IdKind::LiteralArray),
            IdTarget::new(0x700, IdKind::String),
        ])
        .expect("build");
        assert_eq!(table.len(), 4);
        assert_eq!(table.offsets(), vec![0x120, 0x640, 0x700, 0x900]);
        assert_eq!(table.resolve(0).map(|entry| entry.offset), Some(0x120));
        assert_eq!(table.id_of(0x120), Some(0));
        assert_eq!(table.id_of(0x700), Some(2));
        assert_eq!(table.id_of(0x640), Some(1));
        assert_eq!(table.id_of(0x900), Some(3));
        assert_eq!(table.id_of(0x800), None);
        assert_eq!(table.kind_of(1), Some(IdKind::LiteralArray));
        assert_eq!(table.resolve(4), None);
    }

    #[test]
    fn one_creation_stamp_belongs_to_one_kind() {
        let error = EntityIdTable::build([
            IdTarget::new(0x400, IdKind::String),
            IdTarget::new(0x400, IdKind::Method),
        ])
        .unwrap_err();
        assert_eq!(error, TableError::KindClash { offset: 0x400 });
    }

    #[test]
    fn the_region_cap_is_enforced() {
        let targets: Vec<IdTarget> = (0..=MAX_INDEX_16)
            .map(|i| IdTarget::new(i * 4, IdKind::String))
            .collect();
        assert_eq!(
            EntityIdTable::build(targets).unwrap_err(),
            TableError::TooManyEntries((MAX_INDEX_16 + 1) as usize)
        );
    }

    #[test]
    fn an_empty_program_writes_an_empty_table() {
        let table = EntityIdTable::build([]).unwrap();
        assert!(table.is_empty());
        assert!(table.offsets().is_empty());
        assert_eq!(table.resolve(0), None);
    }

    #[test]
    fn a_patch_writes_its_id_little_endian() {
        let mut instructions = vec![0x3E, 0x00, 0x00, 0x64];
        IdPatch::new(1, IdRef::Text(String::from("x")))
            .apply(0x0201, &mut instructions)
            .expect("apply");
        assert_eq!(instructions, vec![0x3E, 0x01, 0x02, 0x64]);
    }

    #[test]
    fn a_patch_off_the_end_is_refused() {
        let mut instructions = vec![0x3E, 0x00, 0x00];
        let error = IdPatch::new(2, IdRef::Text(String::from("x")))
            .apply(1, &mut instructions)
            .unwrap_err();
        assert_eq!(error, TableError::PatchOutOfRange { at: 2, len: 3 });
    }
}
