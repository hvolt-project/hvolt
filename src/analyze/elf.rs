//! `hvolt analyze <elf>`: the read-only header/section/symbol/build-id summary of an ELF file.
//!
//! DWARF line tables, variables, inlining and crash symbolization are deliberately out of
//! scope. Nothing is executed, written, or handed to an external symbolizer.

use std::path::Path;

use serde_json::json;

use super::{elf_error, identity, payload, Kind, Report};
use crate::support::result::Error;

const MAX_SECTIONS: usize = 4096;
const MAX_SECTION_LIST: usize = 512;
const MAX_SYMBOLS: usize = 20;

struct Reader<'a> {
    data: &'a [u8],
    little: bool,
}

impl<'a> Reader<'a> {
    fn u16(&self, offset: usize) -> Result<u16, String> {
        let bytes = self
            .data
            .get(offset..offset + 2)
            .ok_or_else(|| format!("u16 at {offset:#x} is truncated"))?;
        let mut word = [0u8; 2];
        word.copy_from_slice(bytes);
        Ok(if self.little {
            u16::from_le_bytes(word)
        } else {
            u16::from_be_bytes(word)
        })
    }

    fn u32(&self, offset: usize) -> Result<u32, String> {
        let bytes = self
            .data
            .get(offset..offset + 4)
            .ok_or_else(|| format!("u32 at {offset:#x} is truncated"))?;
        let mut word = [0u8; 4];
        word.copy_from_slice(bytes);
        Ok(if self.little {
            u32::from_le_bytes(word)
        } else {
            u32::from_be_bytes(word)
        })
    }

    fn u64(&self, offset: usize) -> Result<u64, String> {
        let bytes = self
            .data
            .get(offset..offset + 8)
            .ok_or_else(|| format!("u64 at {offset:#x} is truncated"))?;
        let mut word = [0u8; 8];
        word.copy_from_slice(bytes);
        Ok(if self.little {
            u64::from_le_bytes(word)
        } else {
            u64::from_be_bytes(word)
        })
    }
}

struct Section {
    name_offset: u32,
    kind: u32,
    offset: u64,
    size: u64,
    link: u32,
    entry_size: u64,
}

pub(crate) fn analyze(path: &Path) -> Result<Report, Error> {
    let data = std::fs::read(path)
        .map_err(|error| elf_error(format!("cannot read `{}`: {error}", path.display())))?;
    if data.len() < 16 || &data[0..4] != b"\x7fELF" {
        return Err(elf_error(format!(
            "`{}` does not open with ELF magic",
            path.display()
        )));
    }
    let class = data[4];
    if class != 1 && class != 2 {
        return Err(elf_error(format!(
            "`{}`: invalid ELF class {class}",
            path.display()
        )));
    }
    let encoding = data[5];
    if encoding != 1 && encoding != 2 {
        return Err(elf_error(format!(
            "`{}`: invalid ELF data encoding {encoding}",
            path.display()
        )));
    }
    let header_size = if class == 2 { 64 } else { 52 };
    if data.len() < header_size {
        return Err(elf_error(format!(
            "`{}` is shorter than the ELF{header_size}-byte header",
            path.display()
        )));
    }
    let reader = Reader {
        data: &data,
        little: encoding == 1,
    };
    let header = parse_header(&reader, class, path)?;
    if header.ehsize < header_size as u16 {
        return Err(elf_error(format!(
            "`{}`: e_ehsize {} is smaller than the {header_size}-byte header",
            path.display(),
            header.ehsize
        )));
    }

    let mut warnings = Vec::new();
    let mut section_count = header.shnum as usize;
    if header.shnum > MAX_SECTIONS as u16 {
        return Err(elf_error(format!(
            "`{}`: {} section headers exceeds the {MAX_SECTIONS}-section cap",
            path.display(),
            header.shnum
        )));
    }
    let sections = if header.shnum == 0 && header.shoff != 0 {
        // Extended numbering: section 0's sh_size carries the real count.
        let section_zero = section_at(&reader, class, header.shoff as usize, path)?;
        section_count = section_zero.size as usize;
        if section_count > MAX_SECTIONS {
            return Err(elf_error(format!(
                "`{}`: {section_count} section headers exceeds the {MAX_SECTIONS}-section cap",
                path.display()
            )));
        }
        read_sections(&reader, class, &header, section_count, path)?
    } else {
        read_sections(&reader, class, &header, section_count, path)?
    };

    let shstrndx = if header.shstrndx == 0xffff {
        sections
            .first()
            .map(|section| section.link as usize)
            .unwrap_or(0)
    } else {
        header.shstrndx as usize
    };
    let shstr = if shstrndx != 0 {
        sections
            .get(shstrndx)
            .filter(|section| section.offset.saturating_add(section.size) <= data.len() as u64)
    } else {
        None
    };
    if shstrndx != 0 && shstr.is_none() {
        warnings.push(format!(
            "section name string table index {shstrndx} is unavailable; section names omitted"
        ));
    }

    let mut section_rows = Vec::new();
    for (index, section) in sections.iter().take(MAX_SECTION_LIST).enumerate() {
        let name = shstr
            .and_then(|table| section_name(&reader, table, section))
            .unwrap_or_default();
        section_rows.push(json!({
            "name": name,
            "type": section_type(section.kind),
            "size": section.size,
        }));
        let _ = index;
    }
    if sections.len() > MAX_SECTION_LIST {
        warnings.push(format!(
            "only the first {MAX_SECTION_LIST} of {} sections are listed",
            sections.len()
        ));
    }

    let mut symbol_count = 0u64;
    let mut symbol_tables = 0u64;
    let mut symbols: Vec<String> = Vec::new();
    let mut symbol_names_warned = false;
    for section in &sections {
        if section.kind != 2 && section.kind != 11 {
            continue;
        }
        symbol_tables += 1;
        let entry_size = if section.entry_size != 0 {
            section.entry_size
        } else if class == 2 {
            24
        } else {
            16
        };
        let count = section.size / entry_size;
        symbol_count = symbol_count.saturating_add(count);
        let Some(strtab) = sections.get(section.link as usize) else {
            if !symbol_names_warned {
                warnings.push(format!(
                    "symbol table at section index {} names no string table; symbol names omitted",
                    section.link
                ));
                symbol_names_warned = true;
            }
            continue;
        };
        if symbols.len() >= MAX_SYMBOLS {
            continue;
        }
        for symbol_index in 1..count.min(MAX_SYMBOLS as u64 * 4) {
            if symbols.len() >= MAX_SYMBOLS {
                break;
            }
            let at = section
                .offset
                .saturating_add(symbol_index.saturating_mul(entry_size));
            if at.saturating_add(4) > data.len() as u64 {
                break;
            }
            let name_offset = match reader.u32(at as usize) {
                Ok(value) => value,
                Err(_) => break,
            };
            if name_offset == 0 {
                continue;
            }
            if let Some(name) = string_at(&reader, strtab, name_offset) {
                if !name.is_empty() {
                    symbols.push(name);
                }
            } else if !symbol_names_warned {
                warnings.push("a symbol name is outside its string table; names incomplete".into());
                symbol_names_warned = true;
            }
        }
    }

    let build_id = sections
        .iter()
        .filter(|section| section.kind == 7)
        .filter_map(|section| {
            let name = shstr
                .and_then(|table| section_name(&reader, table, section))
                .unwrap_or_default();
            (name == ".note.gnu.build-id" || name.is_empty())
                .then(|| note_build_id(&reader, section).ok().flatten())
                .flatten()
        })
        .next();

    let input = identity(path, "elf")?;
    let mut data = payload(Kind::Elf, &input, None, None, None, warnings);
    data["elf"] = json!({
        "class": if class == 2 { "ELF64" } else { "ELF32" },
        "endian": if encoding == 1 { "little" } else { "big" },
        "machine": machine_name(header.machine),
        "machine_id": header.machine,
        "type": elf_type(header.kind),
        "type_id": header.kind,
        "bytes": input.bytes,
        "section_count": sections.len(),
        "sections": section_rows,
        "symbol_tables": symbol_tables,
        "symbol_count": symbol_count,
        "symbols": symbols,
        "build_id": build_id,
    });
    Ok(Report::new(data))
}

struct Header {
    kind: u16,
    machine: u16,
    ehsize: u16,
    shoff: u64,
    shentsize: u16,
    shnum: u16,
    shstrndx: u16,
}

fn parse_header(reader: &Reader<'_>, class: u8, path: &Path) -> Result<Header, Error> {
    let header = Header {
        kind: reader
            .u16(16)
            .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        machine: reader
            .u16(18)
            .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        ehsize: reader
            .u16(if class == 2 { 52 } else { 40 })
            .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        shoff: (if class == 2 {
            reader.u64(40)
        } else {
            reader.u32(32).map(u64::from)
        })
        .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        shentsize: reader
            .u16(if class == 2 { 58 } else { 46 })
            .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        shnum: reader
            .u16(if class == 2 { 60 } else { 48 })
            .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        shstrndx: reader
            .u16(if class == 2 { 62 } else { 50 })
            .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
    };
    Ok(header)
}

fn read_sections(
    reader: &Reader<'_>,
    class: u8,
    header: &Header,
    count: usize,
    path: &Path,
) -> Result<Vec<Section>, Error> {
    let entry_size = if header.shentsize != 0 {
        header.shentsize as usize
    } else if class == 2 {
        64
    } else {
        40
    };
    let minimum = if class == 2 { 64 } else { 40 };
    if entry_size < minimum {
        return Err(elf_error(format!(
            "`{}`: e_shentsize {entry_size} is smaller than the {minimum}-byte section header",
            path.display()
        )));
    }
    if header.shoff == 0 && count > 0 {
        return Err(elf_error(format!(
            "`{}`: {count} section headers but e_shoff is zero",
            path.display()
        )));
    }
    let mut sections = Vec::with_capacity(count);
    for index in 0..count {
        let at = header
            .shoff
            .saturating_add((index as u64).saturating_mul(entry_size as u64));
        sections.push(section_at(reader, class, at as usize, path)?);
    }
    Ok(sections)
}

fn section_at(reader: &Reader<'_>, class: u8, at: usize, path: &Path) -> Result<Section, Error> {
    let (name, kind, offset, size, link, entry_size) = if class == 2 {
        (
            reader
                .u32(at)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            reader
                .u32(at + 4)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            reader
                .u64(at + 24)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            reader
                .u64(at + 32)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            reader
                .u32(at + 40)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            reader
                .u64(at + 56)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
        )
    } else {
        (
            reader
                .u32(at)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            reader
                .u32(at + 4)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            u64::from(
                reader
                    .u32(at + 16)
                    .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            ),
            u64::from(
                reader
                    .u32(at + 20)
                    .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            ),
            reader
                .u32(at + 24)
                .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            u64::from(
                reader
                    .u32(at + 36)
                    .map_err(|e| elf_error(format!("`{}`: {e}", path.display())))?,
            ),
        )
    };
    // SHT_NOBITS has no file payload (`.bss` and friends): its size is the in-memory
    // extent, not bytes present in the container. Only its start has to be in range.
    let has_payload = kind != 8;
    if offset > reader.data.len() as u64
        || (has_payload && offset.saturating_add(size) > reader.data.len() as u64)
    {
        return Err(elf_error(format!(
            "`{}`: section at {at:#x} runs past the end of the file",
            path.display()
        )));
    }
    Ok(Section {
        name_offset: name,
        kind,
        offset,
        size,
        link,
        entry_size,
    })
}

fn section_name(reader: &Reader<'_>, table: &Section, section: &Section) -> Option<String> {
    string_at(reader, table, section.name_offset)
}

fn string_at(reader: &Reader<'_>, table: &Section, offset: u32) -> Option<String> {
    if offset == 0 {
        return None;
    }
    let start = table.offset.checked_add(u64::from(offset))? as usize;
    let end = table
        .offset
        .saturating_add(table.size)
        .min(reader.data.len() as u64) as usize;
    if start >= end {
        return None;
    }
    let bytes = &reader.data[start..end];
    let length = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..length]).to_string())
}

fn note_build_id(reader: &Reader<'_>, section: &Section) -> Result<Option<String>, String> {
    let mut at = section.offset as usize;
    let end = section.offset.saturating_add(section.size) as usize;
    while at + 12 <= end && at + 12 <= reader.data.len() {
        let namesz = reader.u32(at)? as usize;
        let descsz = reader.u32(at + 4)? as usize;
        let kind = reader.u32(at + 8)?;
        let name_start = at + 12;
        let name_end = name_start.saturating_add(namesz);
        // Note fields align relative to the note entry, not to an absolute file offset:
        // a note section may itself start unaligned.
        let desc_start = at + 12 + align4(namesz);
        let desc_end = desc_start.saturating_add(descsz);
        if desc_end > end || desc_end > reader.data.len() {
            return Ok(None);
        }
        let name = &reader.data[name_start..name_end.min(reader.data.len())];
        if kind == 3 && name.starts_with(b"GNU") {
            return Ok(Some(hex(&reader.data[desc_start..desc_end])));
        }
        at = at + 12 + align4(namesz) + align4(descsz);
    }
    Ok(None)
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn machine_name(machine: u16) -> String {
    match machine {
        3 => "i386".to_string(),
        8 => "MIPS".to_string(),
        20 => "PowerPC".to_string(),
        21 => "PowerPC64".to_string(),
        40 => "ARM".to_string(),
        62 => "x86_64".to_string(),
        183 => "AArch64".to_string(),
        243 => "RISC-V".to_string(),
        other => format!("EM_{other}"),
    }
}

fn elf_type(kind: u16) -> String {
    match kind {
        1 => "REL".to_string(),
        2 => "EXEC".to_string(),
        3 => "DYN".to_string(),
        4 => "CORE".to_string(),
        other => format!("ET_{other}"),
    }
}

fn section_type(kind: u32) -> String {
    match kind {
        0 => "NULL".to_string(),
        1 => "PROGBITS".to_string(),
        2 => "SYMTAB".to_string(),
        3 => "STRTAB".to_string(),
        4 => "RELA".to_string(),
        5 => "HASH".to_string(),
        6 => "DYNAMIC".to_string(),
        7 => "NOTE".to_string(),
        8 => "NOBITS".to_string(),
        9 => "REL".to_string(),
        11 => "DYNSYM".to_string(),
        other => format!("SHT_{other}"),
    }
}
