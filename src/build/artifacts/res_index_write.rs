// res_index_write: serialise a `ResourceIndex` back into the V1 on-disk layout.
//
// The reader half lives in `res_index.rs`; this is its inverse. It exists so the build can
// stop depending on restool for the index: once ids are assigned in-tree (`res_ids`) and the
// entries are known, the file is just a fixed layout with no compression and no checksum.
//
// V1 layout (measured, `Restool 6.1.0.003`):
//
//   0x000           128-byte version block: "Restool <version>" then zero padding
//   0x080           u32 total file size
//   0x084           u32 config count
//   0x088           config count × KEYS block:
//                     "KEYS", u32 id-block offset, u32 qualifier count,
//                     qualifier count × (u32 kind, u32 value)
//   …               config count × IDSS block, at the offsets the KEYS blocks name:
//                     "IDSS", u32 entry count, entry count × (u32 id, u32 record offset)
//   …               records, each at the offset its IDSS row names:
//                     u32 payload size, u32 type, u32 id,
//                     u16 value size + value bytes, u16 name size + name bytes (NUL included)
//
// `payload size` counts everything after itself, so it is `4 + 4 + 2 + value + 2 + name`.
// Blocks follow each other in that order with no padding, so the offsets are entirely derived
// from the sizes. Every integer is little-endian (the reader's `u32`/`u16` are LE too).

#![allow(dead_code)] // exercised by the round-trip tests; the build still gets its index from
                     // restool until `res_index_build` reproduces the config ordering.

use super::res_index::{ResourceIndex, ResourceType};

/// Serialise one index into V1 bytes.
pub(crate) fn write(index: &ResourceIndex) -> Vec<u8> {
    const HEADER: usize = 0x80;

    let keys_size: usize = index
        .configs
        .iter()
        .map(|config| 12 + 8 * config.qualifiers.len())
        .sum();
    let ids_size: usize = index
        .configs
        .iter()
        .map(|config| 8 + 8 * config.entries.len())
        .sum();

    let keys_start = HEADER + 8;
    let ids_start = keys_start + keys_size;
    let records_start = ids_start + ids_size;

    // Every entry's record size, then the offset it lands at. Records follow the entry order.
    let record_size = |value: usize, name: usize| 4 + 8 + 2 + value + 2 + (name + 1);
    let mut offsets: Vec<Vec<usize>> = Vec::with_capacity(index.configs.len());
    let mut cursor = records_start;
    for config in &index.configs {
        let mut per_config = Vec::with_capacity(config.entries.len());
        for entry in &config.entries {
            per_config.push(cursor);
            cursor += record_size(entry.value.len(), entry.name.len());
        }
        offsets.push(per_config);
    }
    let total = cursor;

    let mut out = vec![0u8; total];
    // `version` already carries the whole block text (`Restool 6.1.0.003`).
    let version = index.version.clone();
    let bytes = version.as_bytes();
    out[..bytes.len().min(HEADER)].copy_from_slice(&bytes[..bytes.len().min(HEADER)]);
    write_u32(&mut out, HEADER, total as u32);
    write_u32(&mut out, HEADER + 4, index.configs.len() as u32);

    let mut at = keys_start;
    for (position, config) in index.configs.iter().enumerate() {
        out[at..at + 4].copy_from_slice(b"KEYS");
        write_u32(
            &mut out,
            at + 4,
            (ids_start + ids_size_of(&index.configs[..position])) as u32,
        );
        write_u32(&mut out, at + 8, config.qualifiers.len() as u32);
        let mut qualifier_at = at + 12;
        for qualifier in &config.qualifiers {
            write_u32(&mut out, qualifier_at, qualifier.kind);
            write_u32(&mut out, qualifier_at + 4, qualifier.value);
            qualifier_at += 8;
        }
        at += 12 + 8 * config.qualifiers.len();
    }

    let mut at = ids_start;
    for (position, config) in index.configs.iter().enumerate() {
        out[at..at + 4].copy_from_slice(b"IDSS");
        write_u32(&mut out, at + 4, config.entries.len() as u32);
        let mut row_at = at + 8;
        for (slot, entry) in config.entries.iter().enumerate() {
            write_u32(&mut out, row_at, entry.id);
            write_u32(&mut out, row_at + 4, offsets[position][slot] as u32);
            row_at += 8;
        }
        at += 8 + 8 * config.entries.len();
    }

    for (position, config) in index.configs.iter().enumerate() {
        for (slot, entry) in config.entries.iter().enumerate() {
            let mut at = offsets[position][slot];
            let payload = 8 + 2 + entry.value.len() + 2 + (entry.name.len() + 1);
            write_u32(&mut out, at, payload as u32);
            at += 4;
            write_u32(&mut out, at, entry.kind.code());
            at += 4;
            write_u32(&mut out, at, entry.id);
            at += 4;
            write_u16(&mut out, at, entry.value.len() as u16);
            at += 2;
            out[at..at + entry.value.len()].copy_from_slice(&entry.value);
            at += entry.value.len();
            write_u16(&mut out, at, (entry.name.len() + 1) as u16);
            at += 2;
            out[at..at + entry.name.len()].copy_from_slice(entry.name.as_bytes());
        }
    }

    out
}

/// One `IDSS` row of the V2 layout: the id, its name, and every config that carries the id.
struct V2Row {
    kind: ResourceType,
    id: u32,
    name: String,
    /// `(config index, value bytes)`, one pair per config that carries the id.
    values: Vec<(usize, Vec<u8>)>,
}

/// The value bytes V2 stores for an entry: V1's payload without the trailing NUL.
fn v2_value(value: &[u8]) -> &[u8] {
    value.strip_suffix(&[0u8]).unwrap_or(value)
}

/// Serialise one index into the V2 container — the type-grouped layout restool writes once the
/// compatible SDK names API level 20 or later.
///
/// V2 layout (measured on real indexes; the reader half is `res_index::parse_v2`):
///
///   0x000           128-byte version block: "RestoolV2 <version>" then zero padding
///   0x080           u32 total file size
///   0x084           u32 config count
///   0x088           u32 offset of the DATA block
///   0x08c           config count × KEYS block:
///                     "KEYS", u32 config index, u32 qualifier count,
///                     qualifier count × (u32 kind, u32 value)
///   …               one IDSS block: "IDSS", u32 block size (tag and size included),
///                     u32 type-group count, u32 id count,
///                     per type group: u32 type code, u32 group size (its 12-byte header
///                     included), u32 id count,
///                     per id: u32 id, u32 record offset, u32 name size + name bytes
///   …               the DATA block: "DATA", u32 block size (tag and size included),
///                     u32 record count,
///                     per record: u32 id, u32 record size (12 + 8 × value count), u32 value
///                     count, value count × (u32 config index, u32 value offset)
///   …               the string pool: every value offset names a u16 size and that many bytes
///
/// Two things differ from V1 beyond the container: there is one row and one record per *id*
/// (V1 repeats the whole id table per config), and a value carries no trailing NUL — measured
/// against `fixtures/probe-memopt-members/golden/resources.index`, where `app_name` is 4 bytes
/// where V1 writes 5.
pub(crate) fn write_v2(index: &ResourceIndex) -> Vec<u8> {
    const HEADER: usize = 0x80;

    // One row per id, in the order the first config mentions it.
    let mut rows: Vec<V2Row> = Vec::new();
    let mut slot: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for (config_index, config) in index.configs.iter().enumerate() {
        for entry in &config.entries {
            let at = *slot.entry(entry.id).or_insert_with(|| {
                rows.push(V2Row {
                    kind: entry.kind,
                    id: entry.id,
                    name: entry.name.clone(),
                    values: Vec::new(),
                });
                rows.len() - 1
            });
            rows[at]
                .values
                .push((config_index, v2_value(&entry.value).to_vec()));
        }
    }
    // `IDSS` groups by type code, and `parse_v2` hands a config its entries in that order.
    rows.sort_by_key(|row| (row.kind.code(), row.id));

    let keys_size: usize = index
        .configs
        .iter()
        .map(|config| 12 + 8 * config.qualifiers.len())
        .sum();
    // Rows share one group while their type code does, and the rows are sorted by it.
    let mut groups: Vec<(u32, Vec<usize>)> = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        match groups.last_mut() {
            Some((code, members)) if *code == row.kind.code() => members.push(at),
            _ => groups.push((row.kind.code(), vec![at])),
        }
    }
    let group_size = |members: &[usize]| {
        12 + members
            .iter()
            .map(|&at| 12 + rows[at].name.len())
            .sum::<usize>()
    };
    let record_size = |values: usize| 12 + 8 * values;
    let idss_size = 16
        + groups
            .iter()
            .map(|(_, members)| group_size(members))
            .sum::<usize>();
    let data_size = 12
        + rows
            .iter()
            .map(|row| record_size(row.values.len()))
            .sum::<usize>();

    let keys_start = HEADER + 12;
    let idss_start = keys_start + keys_size;
    let data_start = idss_start + idss_size;
    let pool_start = data_start + data_size;

    // Every offset derives from the sizes, so they are placed before anything is written.
    let mut record_offsets = Vec::with_capacity(rows.len());
    let mut value_offsets: Vec<Vec<usize>> = Vec::with_capacity(rows.len());
    let mut cursor = data_start + 12;
    let mut pool = pool_start;
    for row in &rows {
        record_offsets.push(cursor);
        cursor += record_size(row.values.len());
        let mut per_row = Vec::with_capacity(row.values.len());
        for (_, value) in &row.values {
            per_row.push(pool);
            pool += 2 + value.len();
        }
        value_offsets.push(per_row);
    }
    let total = pool;
    debug_assert_eq!(cursor, data_start + data_size);

    let mut out = vec![0u8; total];
    // `version` already carries the whole block text (`RestoolV2 6.1.0.003`).
    let version = index.version.as_bytes();
    out[..version.len().min(HEADER)].copy_from_slice(&version[..version.len().min(HEADER)]);
    write_u32(&mut out, HEADER, total as u32);
    write_u32(&mut out, HEADER + 4, index.configs.len() as u32);
    write_u32(&mut out, HEADER + 8, data_start as u32);

    let mut at = keys_start;
    for (position, config) in index.configs.iter().enumerate() {
        out[at..at + 4].copy_from_slice(b"KEYS");
        write_u32(&mut out, at + 4, position as u32);
        write_u32(&mut out, at + 8, config.qualifiers.len() as u32);
        at += 12;
        for qualifier in &config.qualifiers {
            write_u32(&mut out, at, qualifier.kind);
            write_u32(&mut out, at + 4, qualifier.value);
            at += 8;
        }
    }

    let mut at = idss_start;
    out[at..at + 4].copy_from_slice(b"IDSS");
    write_u32(&mut out, at + 4, idss_size as u32);
    write_u32(&mut out, at + 8, groups.len() as u32);
    write_u32(&mut out, at + 12, rows.len() as u32);
    at += 16;
    for (code, members) in &groups {
        write_u32(&mut out, at, *code);
        write_u32(&mut out, at + 4, group_size(members) as u32);
        write_u32(&mut out, at + 8, members.len() as u32);
        at += 12;
        for &member in members {
            let row = &rows[member];
            write_u32(&mut out, at, row.id);
            write_u32(&mut out, at + 4, record_offsets[member] as u32);
            write_u32(&mut out, at + 8, row.name.len() as u32);
            out[at + 12..at + 12 + row.name.len()].copy_from_slice(row.name.as_bytes());
            at += 12 + row.name.len();
        }
    }

    let mut at = data_start;
    out[at..at + 4].copy_from_slice(b"DATA");
    write_u32(&mut out, at + 4, data_size as u32);
    write_u32(&mut out, at + 8, rows.len() as u32);
    at += 12;
    for (member, row) in rows.iter().enumerate() {
        write_u32(&mut out, at, row.id);
        write_u32(&mut out, at + 4, record_size(row.values.len()) as u32);
        write_u32(&mut out, at + 8, row.values.len() as u32);
        at += 12;
        for (position, (config_index, _)) in row.values.iter().enumerate() {
            write_u32(&mut out, at, *config_index as u32);
            write_u32(&mut out, at + 4, value_offsets[member][position] as u32);
            at += 8;
        }
    }

    for (member, row) in rows.iter().enumerate() {
        for (position, (_, value)) in row.values.iter().enumerate() {
            let at = value_offsets[member][position];
            write_u16(&mut out, at, value.len() as u16);
            out[at + 2..at + 2 + value.len()].copy_from_slice(value);
        }
    }

    out
}

fn ids_size_of(configs: &[super::res_index::ConfigIndex]) -> usize {
    configs
        .iter()
        .map(|config| 8 + 8 * config.entries.len())
        .sum()
}

fn write_u32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::artifacts::res_index::{ConfigIndex, IndexEntry, Qualifier};

    fn entry(id: u32, kind: ResourceType, name: &str, value: &[u8]) -> IndexEntry {
        IndexEntry {
            id,
            kind,
            name: name.to_string(),
            value: value.to_vec(),
        }
    }

    /// One id carried by two configs: the `en` one overrides its value.
    fn index() -> ResourceIndex {
        ResourceIndex {
            version: "RestoolV2 6.1.0.003".into(),
            configs: vec![
                ConfigIndex {
                    qualifiers: Vec::new(),
                    entries: vec![
                        entry(0x0100_0000, ResourceType::String, "app_name", b"demo\0"),
                        entry(
                            0x0100_0001,
                            ResourceType::Media,
                            "startIcon",
                            b"entry/resources/base/media/startIcon.png\0",
                        ),
                    ],
                },
                ConfigIndex {
                    qualifiers: vec![Qualifier {
                        kind: 1,
                        value: 0x0000_656e,
                    }],
                    entries: vec![entry(
                        0x0100_0000,
                        ResourceType::String,
                        "app_name",
                        b"Demo\0",
                    )],
                },
            ],
        }
    }

    /// V2 keeps one `IDSS` row and one `DATA` record per id with a value per config, and drops
    /// V1's trailing NUL on every value: the bytes must parse back to the same entries with that
    /// NUL gone (measured on `fixtures/probe-memopt-members/golden/resources.index`).
    #[test]
    fn writes_a_v2_container_the_reader_takes_back() {
        let bytes = write_v2(&index());
        let parsed = crate::build::artifacts::res_index::parse(&bytes).expect("parse our V2 bytes");
        assert_eq!(parsed.version, "RestoolV2 6.1.0.003");
        assert_eq!(parsed.configs.len(), 2);
        assert!(parsed.configs[0].qualifiers.is_empty());
        assert_eq!(parsed.configs[1].qualifiers[0].text(), "en");
        let base = parsed.configs[0]
            .entries
            .iter()
            .find(|entry| entry.name == "app_name")
            .expect("app_name in the base config");
        assert_eq!(base.value, b"demo", "V2 stores the value without V1's NUL");
        let localized = parsed.configs[1]
            .entries
            .iter()
            .find(|entry| entry.name == "app_name")
            .expect("app_name in the en config");
        assert_eq!(localized.value, b"Demo");
        assert_eq!(
            localized.id, base.id,
            "one row, one record, two config values"
        );
        assert_eq!(parsed.entry_count(), 3);
        assert_eq!(parsed.unique_id_count(), 2);
    }
}
