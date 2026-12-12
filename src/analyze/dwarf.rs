//! `hvolt analyze <elf> --dwarf` / `--symbolize <addr>[,<addr>…]`: the read-only DWARF slice the
//! ELF summary leaves out.
//!
//! The reference tools for this row are `llvm-symbolizer` / `llvm-addr2line` / `lldb`, built on
//! LLVM's `lib/DebugInfo/DWARF` (`DWARFDebugLine.cpp`, `DWARFDebugInfoEntry.cpp`,
//! `DWARFUnit.cpp`, `DWARFContext.cpp`). This module reproduces the **DWARF 4** minimum those
//! tools need and nothing more:
//!
//! * `.debug_abbrev` / `.debug_info` — compilation units and one DIE pass, decoding the attribute
//!   forms a DWARF 4 producer writes;
//! * `.debug_line` — the line-number program (header, standard/extended/special opcodes) into
//!   address intervals `[start, end)` with `file:line:column`;
//! * `.debug_ranges` — the range lists a CU, a subprogram and an inlined subroutine carry;
//! * address symbolization — CU lookup → line row → the innermost `DW_TAG_subprogram` and its
//!   `DW_TAG_inlined_subroutine` chain, printed the way `llvm-addr2line -f -i` prints it
//!   (innermost frame first, each outer frame anchored at the inner frame's call site);
//! * the variable picture — `DW_TAG_variable` / `DW_TAG_formal_parameter` with name, declaration
//!   position and a bounded type-name resolution.
//!
//! Boundaries, named so they are not mistaken for coverage: DWARF 5 (`.debug_rnglists`,
//! `DW_FORM_strx*`/`addrx*`, the version-5 line header), DWARF 2/3, `.debug_addr`/
//! `.debug_str_offsets` indirection, compressed debug sections, `.debug_loc*` expansion (a
//! location list is reported by offset, not expanded), cross-CU `DW_FORM_ref_addr` origins, and
//! lexical-block PC ranges. A version this module does not read is refused with the version in the
//! error, never guessed.
//!
//! Nothing is executed, written, or handed to an external symbolizer: the bytes are read once and
//! everything below runs in-process.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{json, Value};

use super::{elf_error, identity, input_error, payload, Kind, Report};
use crate::support::result::Error;

/// The `schema` tag the DWARF summary payload carries under `data.elf`.
pub(crate) const DWARF_SCHEMA: &str = "hvolt.analyze.dwarf/v1";
/// The `schema` tag the symbolization payload carries under `data.elf`.
pub(crate) const SYMBOLIZE_SCHEMA: &str = "hvolt.analyze.symbolize/v1";

const MAX_UNITS_LISTED: usize = 32;
const MAX_SAMPLE_VARIABLES: usize = 32;
const MAX_SAMPLE_INLINES: usize = 32;
const MAX_SYMBOLIZE: usize = 64;
const MAX_TYPE_DEPTH: usize = 8;

/// `hvolt analyze <elf> --dwarf`: one DWARF report over every compilation unit in the file.
pub(crate) fn analyze(path: &Path) -> Result<Report, Error> {
    let bytes = read(path)?;
    let image = ElfImage::parse(&bytes)
        .map_err(|error| elf_error(format!("`{}`: {error}", path.display())))?;
    let mut sections = DwarfSections::new(&image)?;
    let mut warnings = sections.warnings.clone();
    if sections.info.is_empty() {
        return Err(elf_error(format!(
            "`{}` carries no `.debug_info`; `--dwarf` needs the debug sections",
            path.display()
        )));
    }
    let units = sections.units()?;

    let mut unit_rows = Vec::new();
    let mut unit_count = 0usize;
    let mut line_row_count = 0u64;
    let mut variable_count = 0u64;
    let mut inlined_count = 0u64;
    let mut versions: Vec<u16> = Vec::new();
    let mut variable_samples_left = MAX_SAMPLE_VARIABLES;
    let mut inline_samples_left = MAX_SAMPLE_INLINES;
    for unit in &units {
        unit_count += 1;
        if !versions.contains(&unit.version) {
            versions.push(unit.version);
        }
        let abbrevs = sections.abbrevs(unit.abbrev_offset)?;
        let dies = sections.dies(unit, &abbrevs)?;
        let (variables, inlined) = count_dies(&dies);
        variable_count += variables;
        inlined_count += inlined;
        let line = sections.line_table(unit)?;
        let summary = line.as_ref().map(LineTable::summary);
        if let Some(summary) = &summary {
            line_row_count += summary.rows;
        }
        if unit_rows.len() < MAX_UNITS_LISTED
            || variable_samples_left > 0
            || inline_samples_left > 0
        {
            let mut row = json!({
                "offset": format!("0x{:x}", unit.offset),
                "version": unit.version,
                "addr_size": unit.addr_size,
                "name": unit.name,
                "comp_dir": unit.comp_dir,
                "low_pc": unit.low_pc.map(|pc| format!("{pc:#x}")),
                "range_count": unit.ranges.len(),
                "die_count": dies.len(),
                "variables": variables,
                "inlined_subroutines": inlined,
            });
            if let Some(summary) = &summary {
                row["line_rows"] = json!(summary.rows);
                row["line_files"] = json!(summary.files);
                row["line_version"] = json!(summary.version);
            }
            let (variable_samples, inline_samples) = die_samples(
                unit,
                &dies,
                line.as_ref(),
                variable_samples_left,
                inline_samples_left,
            );
            variable_samples_left = variable_samples_left.saturating_sub(variable_samples.len());
            inline_samples_left = inline_samples_left.saturating_sub(inline_samples.len());
            if !variable_samples.is_empty() {
                row["variable_samples"] = Value::Array(variable_samples);
            }
            if !inline_samples.is_empty() {
                row["inline_samples"] = Value::Array(inline_samples);
            }
            if unit_rows.len() < MAX_UNITS_LISTED {
                unit_rows.push(row);
            }
        }
    }
    if unit_count > unit_rows.len() {
        warnings.push(format!(
            "only the first {} of {unit_count} compilation units are listed",
            unit_rows.len()
        ));
    }
    let input = identity(path, "elf")?;
    let mut data = payload(Kind::Elf, &input, None, None, None, warnings);
    data["elf"] = json!({
        "schema": DWARF_SCHEMA,
        "dwarf": {
            "versions": versions,
            "unit_count": unit_count,
            "line_row_count": line_row_count,
            "variable_count": variable_count,
            "inlined_subroutine_count": inlined_count,
            "units": unit_rows,
        },
        "symbolization": null,
    });
    Ok(Report::new(data))
}

/// `hvolt analyze <elf> --symbolize 0x…[,0x…]`: `llvm-addr2line -f -i`'s answer, in-process.
pub(crate) fn symbolize(path: &Path, raw_addresses: &[String]) -> Result<Report, Error> {
    if raw_addresses.is_empty() {
        return Err(input_error(
            "`--symbolize` needs at least one address".to_string(),
        ));
    }
    if raw_addresses.len() > MAX_SYMBOLIZE {
        return Err(input_error(format!(
            "at most {MAX_SYMBOLIZE} addresses are symbolized per invocation"
        )));
    }
    let mut addresses = Vec::with_capacity(raw_addresses.len());
    for raw in raw_addresses {
        addresses.push(parse_address(raw).ok_or_else(|| {
            input_error(format!(
                "`{raw}` is not an address: expected decimal or `0x`-prefixed hexadecimal"
            ))
        })?);
    }
    let bytes = read(path)?;
    let image = ElfImage::parse(&bytes)
        .map_err(|error| elf_error(format!("`{}`: {error}", path.display())))?;
    let mut sections = DwarfSections::new(&image)?;
    if sections.info.is_empty() {
        return Err(elf_error(format!(
            "`{}` carries no `.debug_info`; `--symbolize` needs the debug sections",
            path.display()
        )));
    }
    let units = sections.units()?;
    let mut rows = Vec::with_capacity(addresses.len());
    for address in addresses {
        let unit = units.iter().find(|unit| unit.contains(address));
        let mut frames = Vec::new();
        if let Some(unit) = unit {
            let abbrevs = sections.abbrevs(unit.abbrev_offset)?;
            let dies = sections.dies(unit, &abbrevs)?;
            let line = sections.line_table(unit)?;
            frames = symbolize_in(unit, &dies, line.as_ref(), address);
        }
        if frames.is_empty() {
            if let Some(name) = image.symbol_at(address) {
                frames.push(json!({
                    "function": name,
                    "file": null,
                    "line": null,
                    "column": null,
                    "inlined": false,
                }));
            }
        } else if frames[0]["function"].is_null() {
            if let Some(name) = image.symbol_at(address) {
                frames[0]["function"] = json!(name);
            }
        }
        rows.push(json!({
            "address": format!("{address:#x}"),
            "found": !frames.is_empty(),
            "frames": frames,
        }));
    }
    let warnings = sections.warnings.clone();
    let input = identity(path, "elf")?;
    let mut data = payload(Kind::Elf, &input, None, None, None, warnings);
    data["elf"] = json!({
        "schema": SYMBOLIZE_SCHEMA,
        "symbolization": {
            "unit_count": units.len(),
            "addresses": rows,
        },
        "dwarf": null,
    });
    Ok(Report::new(data))
}

fn read(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path)
        .map_err(|error| elf_error(format!("cannot read `{}`: {error}", path.display())))
}

fn parse_address(raw: &str) -> Option<u64> {
    let text = raw.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u64>().ok()
    }
}

// ── ELF container ─────────────────────────────────────────────────────────────────────────────

struct ElfImage<'a> {
    little: bool,
    class: u8,
    sections: Vec<ElfSection<'a>>,
}

struct ElfSection<'a> {
    name: String,
    data: &'a [u8],
    link: u32,
}

struct ElfSectionHeader {
    name_offset: u32,
    kind: u32,
    offset: u64,
    size: u64,
    link: u32,
}

impl<'a> ElfImage<'a> {
    fn parse(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 16 || &data[0..4] != b"\x7fELF" {
            return Err("does not open with ELF magic".into());
        }
        let class = data[4];
        if class != 1 && class != 2 {
            return Err(format!("invalid ELF class {class}"));
        }
        let encoding = data[5];
        if encoding != 1 && encoding != 2 {
            return Err(format!("invalid ELF data encoding {encoding}"));
        }
        let little = encoding == 1;
        let reader = Bytes { data, little };
        let (shoff, shentsize, mut shnum, shstrndx) = if class == 2 {
            (
                reader.u64(40)?,
                reader.u16(58)? as u64,
                reader.u16(60)? as u64,
                reader.u16(62)? as u64,
            )
        } else {
            (
                u64::from(reader.u32(32)?),
                u64::from(reader.u16(46)?),
                u64::from(reader.u16(48)?),
                u64::from(reader.u16(50)?),
            )
        };
        let minimum: usize = if class == 2 { 64 } else { 40 };
        let entry_size = if shentsize == 0 {
            minimum
        } else {
            shentsize as usize
        };
        if entry_size < minimum {
            return Err(format!(
                "e_shentsize {entry_size} is smaller than the {minimum}-byte section header"
            ));
        }
        let mut headers = Vec::new();
        if shnum == 0 && shoff != 0 {
            headers.push(section_header(&reader, class, shoff as usize)?);
            shnum = headers[0].size;
        }
        for index in 0..shnum {
            let at = shoff.saturating_add(index.saturating_mul(entry_size as u64));
            headers.push(section_header(&reader, class, at as usize)?);
        }
        let names = headers
            .get(shstrndx as usize)
            .map(|header| header.offset..header.offset + header.size)
            .filter(|range| range.end <= data.len() as u64)
            .map(|range| &data[range.start as usize..range.end as usize]);
        let mut sections = Vec::with_capacity(headers.len());
        for header in headers.iter().skip(1) {
            if header.kind == 8 {
                sections.push(ElfSection {
                    name: String::new(),
                    data: &[],
                    link: header.link,
                });
                continue;
            }
            let end = header.offset.saturating_add(header.size);
            if end > data.len() as u64 {
                return Err(format!(
                    "section at {:#x} runs past the end of the file",
                    header.offset
                ));
            }
            let name = names
                .and_then(|table| cstr_at(table, header.name_offset as usize))
                .unwrap_or_default()
                .to_string();
            sections.push(ElfSection {
                name,
                data: &data[header.offset as usize..end as usize],
                link: header.link,
            });
        }
        Ok(Self {
            little,
            class,
            sections,
        })
    }

    fn section(&self, name: &str) -> Option<&'a [u8]> {
        self.sections
            .iter()
            .find(|section| section.name == name)
            .map(|section| section.data)
    }

    /// The defined function symbol whose range covers `address` — `llvm-addr2line`'s fallback
    /// when no DWARF unit covers the address. `st_size == 0` is not a range (`llvm-addr2line`
    /// prints `??` for addresses the symbol table cannot place), so only sized symbols answer.
    /// `None` when the file has no `.symtab` (stripped) or the address falls in a gap.
    fn symbol_at(&self, address: u64) -> Option<String> {
        let table = self
            .sections
            .iter()
            .find(|section| section.name == ".symtab")?;
        // `sh_link` is an index into the whole section table; `sections` skipped section 0.
        let strings = self
            .sections
            .get((table.link as usize).saturating_sub(1))
            .map(|section| section.data)?;
        let reader = Bytes {
            data: table.data,
            little: self.little,
        };
        let entry_size = if self.class == 2 { 24 } else { 16 };
        let mut best: Option<(u64, String)> = None;
        for index in 1..table.data.len() / entry_size {
            let at = index * entry_size;
            let (info_at, value_at, size_at) = if self.class == 2 {
                (at + 4, at + 8, at + 16)
            } else {
                (at + 12, at + 4, at + 8)
            };
            let Ok(kind) = reader.u8(info_at).map(|info| info & 0x0f) else {
                continue;
            };
            if kind != 2 && kind != 0 {
                continue;
            }
            let value = if self.class == 2 {
                reader.u64(value_at).ok()?
            } else {
                u64::from(reader.u32(value_at).ok()?)
            };
            let size = if self.class == 2 {
                reader.u64(size_at).ok()?
            } else {
                u64::from(reader.u32(size_at).ok()?)
            };
            if value == 0 || value > address {
                continue;
            }
            if size == 0 || address >= value.saturating_add(size) {
                continue;
            }
            let Ok(name_offset) = reader.u32(at).map(|offset| offset as usize) else {
                continue;
            };
            let Some(name) = cstr_at(strings, name_offset) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            if best
                .as_ref()
                .map(|(found, _)| value >= *found)
                .unwrap_or(true)
            {
                best = Some((value, name.to_string()));
            }
        }
        best.map(|(_, name)| name)
    }
}

fn section_header(reader: &Bytes<'_>, class: u8, at: usize) -> Result<ElfSectionHeader, String> {
    let (name_offset, kind, offset, size, link) = if class == 2 {
        (
            reader.u32(at)?,
            reader.u32(at + 4)?,
            reader.u64(at + 24)?,
            reader.u64(at + 32)?,
            reader.u32(at + 40)?,
        )
    } else {
        (
            reader.u32(at)?,
            reader.u32(at + 4)?,
            u64::from(reader.u32(at + 16)?),
            u64::from(reader.u32(at + 20)?),
            reader.u32(at + 24)?,
        )
    };
    Ok(ElfSectionHeader {
        name_offset,
        kind,
        offset,
        size,
        link,
    })
}

// ── byte cursor ───────────────────────────────────────────────────────────────────────────────

struct Bytes<'a> {
    data: &'a [u8],
    little: bool,
}

impl<'a> Bytes<'a> {
    fn u8(&self, at: usize) -> Result<u8, String> {
        self.data
            .get(at)
            .copied()
            .ok_or_else(|| format!("u8 at {at:#x} is truncated"))
    }

    fn u16(&self, at: usize) -> Result<u16, String> {
        let bytes = self
            .data
            .get(at..at + 2)
            .ok_or_else(|| format!("u16 at {at:#x} is truncated"))?;
        let mut word = [0u8; 2];
        word.copy_from_slice(bytes);
        Ok(if self.little {
            u16::from_le_bytes(word)
        } else {
            u16::from_be_bytes(word)
        })
    }

    fn u32(&self, at: usize) -> Result<u32, String> {
        let bytes = self
            .data
            .get(at..at + 4)
            .ok_or_else(|| format!("u32 at {at:#x} is truncated"))?;
        let mut word = [0u8; 4];
        word.copy_from_slice(bytes);
        Ok(if self.little {
            u32::from_le_bytes(word)
        } else {
            u32::from_be_bytes(word)
        })
    }

    fn u64(&self, at: usize) -> Result<u64, String> {
        let bytes = self
            .data
            .get(at..at + 8)
            .ok_or_else(|| format!("u64 at {at:#x} is truncated"))?;
        let mut word = [0u8; 8];
        word.copy_from_slice(bytes);
        Ok(if self.little {
            u64::from_le_bytes(word)
        } else {
            u64::from_be_bytes(word)
        })
    }

    fn address(&self, at: usize, size: u8) -> Result<u64, String> {
        match size {
            4 => Ok(u64::from(self.u32(at)?)),
            8 => self.u64(at),
            other => Err(format!("address size {other} is not 4 or 8")),
        }
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
    little: bool,
    address_size: u8,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8], at: usize, little: bool, address_size: u8) -> Self {
        Self {
            data,
            at,
            little,
            address_size,
        }
    }

    fn bytes(&self) -> Bytes<'_> {
        Bytes {
            data: self.data,
            little: self.little,
        }
    }

    fn u8(&mut self) -> Result<u8, String> {
        let value = self.bytes().u8(self.at)?;
        self.at += 1;
        Ok(value)
    }

    fn u16(&mut self) -> Result<u16, String> {
        let value = self.bytes().u16(self.at)?;
        self.at += 2;
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let value = self.bytes().u32(self.at)?;
        self.at += 4;
        Ok(value)
    }

    fn u64(&mut self) -> Result<u64, String> {
        let value = self.bytes().u64(self.at)?;
        self.at += 8;
        Ok(value)
    }

    fn address(&mut self) -> Result<u64, String> {
        let value = self.bytes().address(self.at, self.address_size)?;
        self.at += self.address_size as usize;
        Ok(value)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(length)
            .ok_or_else(|| "offset overflow".to_string())?;
        let slice = self
            .data
            .get(self.at..end)
            .ok_or_else(|| format!("{length} bytes at {:#x} are truncated", self.at))?;
        self.at = end;
        Ok(slice)
    }

    fn uleb(&mut self) -> Result<u64, String> {
        let mut result = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            result |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 64 {
                return Err("ULEB128 is longer than 64 bits".into());
            }
        }
    }

    fn sleb(&mut self) -> Result<i64, String> {
        let mut result = 0i64;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            result |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    result |= -1i64 << shift;
                }
                return Ok(result);
            }
            if shift >= 64 {
                return Err("SLEB128 is longer than 64 bits".into());
            }
        }
    }

    fn cstr(&mut self) -> Result<&'a [u8], String> {
        let rest = self
            .data
            .get(self.at..)
            .ok_or_else(|| format!("string at {:#x} is truncated", self.at))?;
        let length = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(|| format!("string at {:#x} is not NUL-terminated", self.at))?;
        let slice = &rest[..length];
        self.at += length + 1;
        Ok(slice)
    }
}

fn cstr_at(data: &[u8], at: usize) -> Option<&str> {
    let rest = data.get(at..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    std::str::from_utf8(&rest[..end]).ok()
}

fn section_at(data: &[u8], offset: u64, what: &str) -> Result<usize, String> {
    let offset = usize::try_from(offset).map_err(|_| format!("{what} offset is too large"))?;
    if offset > data.len() {
        return Err(format!(
            "{what} offset {offset:#x} is outside the {} section",
            data.len()
        ));
    }
    Ok(offset)
}

// ── DWARF sections ────────────────────────────────────────────────────────────────────────────

struct DwarfSections<'a> {
    info: &'a [u8],
    abbrev: &'a [u8],
    strings: &'a [u8],
    line: &'a [u8],
    ranges: &'a [u8],
    little: bool,
    warnings: Vec<String>,
    abbrev_cache: HashMap<u64, AbbrevTable>,
}

impl<'a> DwarfSections<'a> {
    fn new(image: &ElfImage<'a>) -> Result<Self, Error> {
        let mut warnings = Vec::new();
        let compressed: Vec<String> = image
            .sections
            .iter()
            .filter(|section| section.name.starts_with(".zdebug_"))
            .map(|section| section.name.clone())
            .collect();
        if !compressed.is_empty() {
            warnings.push(format!(
                "compressed debug sections are not decoded: {}",
                compressed.join(", ")
            ));
        }
        let info = image.section(".debug_info").unwrap_or(&[]);
        let abbrev = image.section(".debug_abbrev").unwrap_or(&[]);
        let line = image.section(".debug_line").unwrap_or(&[]);
        let strings = image.section(".debug_str").unwrap_or(&[]);
        let ranges = image.section(".debug_ranges").unwrap_or(&[]);
        Ok(Self {
            info,
            abbrev,
            strings,
            line,
            ranges,
            little: image.little,
            warnings,
            abbrev_cache: HashMap::new(),
        })
    }

    fn abbrevs(&mut self, offset: u64) -> Result<AbbrevTable, Error> {
        if let Some(table) = self.abbrev_cache.get(&offset) {
            return Ok(table.clone());
        }
        let table = parse_abbrev(self.abbrev, offset, self.little)
            .map_err(|error| elf_error(format!("`.debug_abbrev` at {offset:#x}: {error}")))?;
        self.abbrev_cache.insert(offset, table.clone());
        Ok(table)
    }

    fn units(&self) -> Result<Vec<Unit>, Error> {
        let mut units = Vec::new();
        let mut at = 0usize;
        while at < self.info.len() {
            let (header, next) = parse_unit_header(self.info, at, self.little)
                .map_err(|error| elf_error(format!("`.debug_info` at {at:#x}: {error}")))?;
            let unit = self.finish_unit(header)?;
            units.push(unit);
            at = next;
        }
        Ok(units)
    }

    fn finish_unit(&self, header: UnitHeader) -> Result<Unit, Error> {
        let abbrevs = parse_abbrev(self.abbrev, header.abbrev_offset, self.little)
            .map_err(|error| elf_error(format!("`.debug_abbrev`: {error}")))?;
        let mut unit = Unit {
            offset: header.offset,
            end: header.end,
            die_offset: header.die_offset,
            version: header.version,
            addr_size: header.addr_size,
            abbrev_offset: header.abbrev_offset,
            low_pc: None,
            high_pc: 0,
            high_pc_is_offset: false,
            stmt_list: None,
            name: None,
            comp_dir: None,
            ranges: Vec::new(),
        };
        let mut ranges_offset = None;
        let mut cursor = Cursor::new(
            &self.info[..header.end],
            header.die_offset,
            self.little,
            header.addr_size,
        );
        let code = cursor
            .uleb()
            .map_err(|error| elf_error(format!("`.debug_info`: {error}")))?;
        if code != 0 {
            let abbrev = abbrevs.get(&(code as u32)).ok_or_else(|| {
                elf_error(format!(
                    "`.debug_info` at {:#x}: unit root uses unknown abbrev {code}",
                    header.offset
                ))
            })?;
            if abbrev.tag != DW_TAG_COMPILE_UNIT {
                return Err(elf_error(format!(
                    "`.debug_info` at {:#x}: unit root tag {:#x} is not DW_TAG_compile_unit",
                    header.offset, abbrev.tag
                )));
            }
            read_attributes(
                &mut cursor,
                &abbrev.attrs,
                self.strings,
                header.offset,
                &mut |name, value| match name {
                    DW_AT_NAME => unit.name = value.string(),
                    DW_AT_COMP_DIR => unit.comp_dir = value.string(),
                    DW_AT_LOW_PC => unit.low_pc = value.address(),
                    DW_AT_HIGH_PC => match value {
                        AttrValue::Address(pc) => unit.high_pc = pc,
                        AttrValue::Uint(offset) => {
                            unit.high_pc_is_offset = true;
                            unit.high_pc = offset;
                        }
                        _ => {}
                    },
                    DW_AT_STMT_LIST => unit.stmt_list = value.section_offset(),
                    DW_AT_RANGES => ranges_offset = value.section_offset(),
                    _ => {}
                },
            )
            .map_err(|error| elf_error(format!("`.debug_info`: {error}")))?;
        }
        if let Some(offset) = ranges_offset {
            unit.ranges = ranges_list(
                self.ranges,
                offset,
                unit.low_pc.unwrap_or(0),
                header.addr_size,
                self.little,
            )
            .map_err(|error| elf_error(format!("`.debug_ranges` at {offset:#x}: {error}")))?;
        }
        if unit.ranges.is_empty() {
            if let Some(low) = unit.low_pc {
                let high = if unit.high_pc_is_offset {
                    low.saturating_add(unit.high_pc)
                } else {
                    unit.high_pc
                };
                if high > low {
                    unit.ranges.push((low, high));
                }
            }
        }
        Ok(unit)
    }

    fn dies(&self, unit: &Unit, abbrevs: &AbbrevTable) -> Result<Vec<Die>, Error> {
        let end = unit.end.min(self.info.len());
        let mut cursor = Cursor::new(
            &self.info[..end],
            unit.die_offset,
            self.little,
            unit.addr_size,
        );
        let mut dies = Vec::new();
        let mut parents: Vec<usize> = Vec::new();
        loop {
            let die_offset = cursor.at;
            let code = cursor.uleb().map_err(|error| {
                elf_error(format!("`.debug_info` at {:#x}: {error}", cursor.at))
            })?;
            if code == 0 {
                if parents.is_empty() {
                    break;
                }
                parents.pop();
                if cursor.at >= end {
                    break;
                }
                continue;
            }
            let abbrev = abbrevs.get(&(code as u32)).ok_or_else(|| {
                elf_error(format!(
                    "`.debug_info` at {:#x}: unknown abbrev code {code}",
                    cursor.at
                ))
            })?;
            let mut die = Die {
                tag: abbrev.tag,
                offset: die_offset,
                depth: parents.len(),
                name: None,
                linkage_name: None,
                ranges: Vec::new(),
                decl_file: None,
                decl_line: None,
                call_file: None,
                call_line: None,
                abstract_origin: None,
                specification: None,
                type_ref: None,
                location: None,
            };
            let mut low_pc = None;
            let mut high_pc: Option<HighPc> = None;
            let mut ranges_offset = None;
            read_attributes(
                &mut cursor,
                &abbrev.attrs,
                self.strings,
                unit.offset,
                &mut |name, value| match name {
                    DW_AT_NAME => die.name = value.string(),
                    DW_AT_LINKAGE_NAME => die.linkage_name = value.string(),
                    DW_AT_LOW_PC => low_pc = value.address(),
                    DW_AT_HIGH_PC => {
                        high_pc = match value {
                            AttrValue::Address(pc) => Some(HighPc::Address(pc)),
                            AttrValue::Uint(offset) => Some(HighPc::Offset(offset)),
                            _ => None,
                        };
                    }
                    DW_AT_RANGES => ranges_offset = value.section_offset(),
                    DW_AT_DECL_FILE => die.decl_file = value.uint(),
                    DW_AT_DECL_LINE => die.decl_line = value.uint(),
                    DW_AT_CALL_FILE => die.call_file = value.uint(),
                    DW_AT_CALL_LINE => die.call_line = value.uint(),
                    DW_AT_ABSTRACT_ORIGIN => die.abstract_origin = value.reference(),
                    DW_AT_SPECIFICATION => die.specification = value.reference(),
                    DW_AT_TYPE => die.type_ref = value.reference(),
                    DW_AT_LOCATION => {
                        die.location = Some(match value {
                            AttrValue::Expr(length) => format!("exprloc({length}B)"),
                            AttrValue::SecOffset(offset) => format!("loclist@{offset:#x}"),
                            AttrValue::Uint(offset) => format!("loclist@{offset:#x}"),
                            _ => "location".to_string(),
                        });
                    }
                    _ => {}
                },
            )
            .map_err(|error| elf_error(format!("`.debug_info` at {:#x}: {error}", die.offset)))?;
            if let Some(offset) = ranges_offset {
                let base = unit.low_pc.unwrap_or(0);
                die.ranges = ranges_list(self.ranges, offset, base, unit.addr_size, self.little)
                    .map_err(|error| {
                        elf_error(format!("`.debug_ranges` at {offset:#x}: {error}"))
                    })?;
            } else if let Some(low) = low_pc {
                if let Some(high) = high_pc {
                    let end = match high {
                        HighPc::Address(address) => address,
                        HighPc::Offset(offset) => low.saturating_add(offset),
                    };
                    if end > low {
                        die.ranges.push((low, end));
                    }
                }
            }
            let index = dies.len();
            if abbrev.has_children {
                parents.push(index);
            }
            dies.push(die);
            if cursor.at >= end {
                break;
            }
        }
        Ok(dies)
    }

    fn line_table(&self, unit: &Unit) -> Result<Option<LineTable>, Error> {
        let Some(offset) = unit.stmt_list else {
            return Ok(None);
        };
        let table = parse_line_table(self.line, offset, unit, self.little)
            .map_err(|error| elf_error(format!("`.debug_line` at {offset:#x}: {error}")))?;
        Ok(Some(table))
    }
}

// ── abbreviations, unit headers ──────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Abbrev {
    tag: u16,
    has_children: bool,
    attrs: Vec<(u16, u16)>,
}

type AbbrevTable = HashMap<u32, Abbrev>;

fn parse_abbrev(data: &[u8], offset: u64, little: bool) -> Result<AbbrevTable, String> {
    let mut table = AbbrevTable::new();
    let mut cursor = Cursor::new(data, section_at(data, offset, ".debug_abbrev")?, little, 8);
    loop {
        let code = cursor.uleb()?;
        if code == 0 {
            break;
        }
        let tag = cursor.uleb()? as u16;
        let has_children = cursor.u8()? != 0;
        let mut attrs = Vec::new();
        loop {
            let name = cursor.uleb()? as u16;
            let form = cursor.uleb()? as u16;
            if name == 0 && form == 0 {
                break;
            }
            if form == DW_FORM_IMPLICIT_CONST {
                let _ = cursor.sleb()?;
            }
            attrs.push((name, form));
        }
        table.insert(
            code as u32,
            Abbrev {
                tag,
                has_children,
                attrs,
            },
        );
    }
    Ok(table)
}

struct UnitHeader {
    offset: usize,
    end: usize,
    die_offset: usize,
    version: u16,
    addr_size: u8,
    abbrev_offset: u64,
}

fn parse_unit_header(data: &[u8], at: usize, little: bool) -> Result<(UnitHeader, usize), String> {
    let reader = Bytes { data, little };
    let mut cursor = Cursor::new(data, at, little, 8);
    let length32 = cursor.u32()?;
    let (length, header_size) = if length32 == 0xffff_ffff {
        (cursor.u64()?, 12usize)
    } else {
        (u64::from(length32), 4usize)
    };
    let end = header_size
        .checked_add(at)
        .and_then(|value| value.checked_add(usize::try_from(length).ok()?))
        .ok_or_else(|| "unit length overflows".to_string())?;
    if end > data.len() {
        return Err("unit runs past `.debug_info`".into());
    }
    let version = reader.u16(at + header_size)?;
    if !(2..=4).contains(&version) {
        return Err(format!(
            "DWARF version {version} is not read (this module implements versions 2 to 4)"
        ));
    }
    let abbrev_offset = u64::from(reader.u32(at + header_size + 2)?);
    let addr_size = reader.u8(at + header_size + 6)?;
    Ok((
        UnitHeader {
            offset: at,
            end,
            die_offset: at + header_size + 7,
            version,
            addr_size,
            abbrev_offset,
        },
        end,
    ))
}

// ── attribute forms ───────────────────────────────────────────────────────────────────────────

#[derive(Debug)]
enum AttrValue {
    Address(u64),
    Uint(u64),
    Flag,
    Str(String),
    Reference(u64),
    SecOffset(u64),
    Expr(usize),
    Other,
}

impl AttrValue {
    fn string(&self) -> Option<String> {
        match self {
            AttrValue::Str(value) => Some(value.clone()),
            _ => None,
        }
    }

    fn address(&self) -> Option<u64> {
        match self {
            AttrValue::Address(value) | AttrValue::Uint(value) => Some(*value),
            _ => None,
        }
    }

    fn uint(&self) -> Option<u64> {
        match self {
            AttrValue::Uint(value) | AttrValue::Address(value) => Some(*value),
            _ => None,
        }
    }

    fn reference(&self) -> Option<u64> {
        match self {
            AttrValue::Reference(value) => Some(*value),
            _ => None,
        }
    }

    fn section_offset(&self) -> Option<u64> {
        match self {
            AttrValue::SecOffset(value) | AttrValue::Uint(value) => Some(*value),
            _ => None,
        }
    }
}

fn read_attributes(
    cursor: &mut Cursor<'_>,
    attrs: &[(u16, u16)],
    strings: &[u8],
    unit_offset: usize,
    sink: &mut dyn FnMut(u16, AttrValue),
) -> Result<(), String> {
    for (name, form) in attrs {
        let value = read_form(cursor, *form, strings, unit_offset)?;
        sink(*name, value);
    }
    Ok(())
}

fn read_form(
    cursor: &mut Cursor<'_>,
    form: u16,
    strings: &[u8],
    unit_offset: usize,
) -> Result<AttrValue, String> {
    let value = match form {
        DW_FORM_ADDR => AttrValue::Address(cursor.address()?),
        DW_FORM_DATA1 => AttrValue::Uint(u64::from(cursor.u8()?)),
        DW_FORM_DATA2 => AttrValue::Uint(u64::from(cursor.u16()?)),
        DW_FORM_DATA4 => AttrValue::Uint(u64::from(cursor.u32()?)),
        DW_FORM_DATA8 => AttrValue::Uint(cursor.u64()?),
        DW_FORM_UDATA => AttrValue::Uint(cursor.uleb()?),
        DW_FORM_SDATA => AttrValue::Uint(cursor.sleb()? as u64),
        DW_FORM_FLAG => {
            let _ = cursor.u8()?;
            AttrValue::Flag
        }
        DW_FORM_FLAG_PRESENT => AttrValue::Flag,
        DW_FORM_STRING => AttrValue::Str(String::from_utf8_lossy(cursor.cstr()?).into_owned()),
        DW_FORM_STRP => {
            let offset = cursor.u32()? as usize;
            AttrValue::Str(
                cstr_at(strings, offset)
                    .ok_or_else(|| format!("string offset {offset:#x} is outside `.debug_str`"))?
                    .to_string(),
            )
        }
        DW_FORM_REF1 => {
            AttrValue::Reference(u64::from(cursor.u8()?).saturating_add(unit_offset as u64))
        }
        DW_FORM_REF2 => {
            AttrValue::Reference(u64::from(cursor.u16()?).saturating_add(unit_offset as u64))
        }
        DW_FORM_REF4 => {
            AttrValue::Reference(u64::from(cursor.u32()?).saturating_add(unit_offset as u64))
        }
        DW_FORM_REF8 => AttrValue::Reference(cursor.u64()?.saturating_add(unit_offset as u64)),
        DW_FORM_REF_UDATA => {
            AttrValue::Reference(cursor.uleb()?.saturating_add(unit_offset as u64))
        }
        DW_FORM_REF_ADDR => AttrValue::Reference(u64::from(cursor.u32()?)),
        DW_FORM_SEC_OFFSET => AttrValue::SecOffset(u64::from(cursor.u32()?)),
        DW_FORM_EXPRLOC => {
            let length = cursor.uleb()? as usize;
            let _ = cursor.take(length)?;
            AttrValue::Expr(length)
        }
        DW_FORM_BLOCK | DW_FORM_BLOCK2 | DW_FORM_BLOCK4 => {
            let length = match form {
                DW_FORM_BLOCK => cursor.uleb()? as usize,
                DW_FORM_BLOCK2 => usize::from(cursor.u16()?),
                _ => cursor.u32()? as usize,
            };
            let _ = cursor.take(length)?;
            AttrValue::Other
        }
        DW_FORM_BLOCK1 => {
            let length = usize::from(cursor.u8()?);
            let _ = cursor.take(length)?;
            AttrValue::Other
        }
        DW_FORM_INDIRECT => {
            let form = cursor.uleb()? as u16;
            read_form(cursor, form, strings, unit_offset)?
        }
        DW_FORM_DATA16 => {
            let _ = cursor.take(16)?;
            AttrValue::Other
        }
        DW_FORM_REF_SIG8 => AttrValue::Uint(cursor.u64()?),
        DW_FORM_IMPLICIT_CONST => AttrValue::Other,
        other => return Err(format!("DWARF form {other:#x} is not read")),
    };
    Ok(value)
}

// ── ranges ────────────────────────────────────────────────────────────────────────────────────

fn ranges_list(
    data: &[u8],
    offset: u64,
    base: u64,
    addr_size: u8,
    little: bool,
) -> Result<Vec<(u64, u64)>, String> {
    let mut ranges = Vec::new();
    let mut cursor = Cursor::new(
        data,
        section_at(data, offset, ".debug_ranges")?,
        little,
        addr_size,
    );
    let max = if addr_size >= 8 {
        u64::MAX
    } else {
        u64::from(u32::MAX)
    };
    let mut base = base;
    loop {
        let start = cursor.address()?;
        let end = cursor.address()?;
        if start == 0 && end == 0 {
            break;
        }
        if start == max {
            base = end;
            continue;
        }
        ranges.push((base.wrapping_add(start), base.wrapping_add(end)));
    }
    Ok(ranges)
}

// ── DIEs ─────────────────────────────────────────────────────────────────────────────────────

struct Unit {
    offset: usize,
    end: usize,
    die_offset: usize,
    version: u16,
    addr_size: u8,
    abbrev_offset: u64,
    low_pc: Option<u64>,
    high_pc: u64,
    high_pc_is_offset: bool,
    stmt_list: Option<u64>,
    name: Option<String>,
    comp_dir: Option<String>,
    ranges: Vec<(u64, u64)>,
}

impl Unit {
    fn contains(&self, address: u64) -> bool {
        self.ranges
            .iter()
            .any(|(start, end)| address >= *start && address < *end)
    }
}

enum HighPc {
    Address(u64),
    Offset(u64),
}

struct Die {
    tag: u16,
    offset: usize,
    depth: usize,
    name: Option<String>,
    linkage_name: Option<String>,
    ranges: Vec<(u64, u64)>,
    decl_file: Option<u64>,
    decl_line: Option<u64>,
    call_file: Option<u64>,
    call_line: Option<u64>,
    abstract_origin: Option<u64>,
    specification: Option<u64>,
    type_ref: Option<u64>,
    location: Option<String>,
}

fn count_dies(dies: &[Die]) -> (u64, u64) {
    let mut variables = 0;
    let mut inlined = 0;
    for die in dies {
        match die.tag {
            DW_TAG_VARIABLE | DW_TAG_FORMAL_PARAMETER => variables += 1,
            DW_TAG_INLINED_SUBROUTINE => inlined += 1,
            _ => {}
        }
    }
    (variables, inlined)
}

fn die_samples(
    unit: &Unit,
    dies: &[Die],
    line: Option<&LineTable>,
    max_variables: usize,
    max_inlines: usize,
) -> (Vec<Value>, Vec<Value>) {
    let mut variables = Vec::new();
    let mut inlines = Vec::new();
    for die in dies {
        match die.tag {
            DW_TAG_VARIABLE | DW_TAG_FORMAL_PARAMETER => {
                if variables.len() >= max_variables {
                    continue;
                }
                let Some(name) = &die.name else {
                    continue;
                };
                variables.push(json!({
                    "name": name,
                    "file": die.decl_file.and_then(|file| line.map(|table| table.path(unit, file))),
                    "line": die.decl_line,
                    "type": die.type_ref.and_then(|type_ref| type_string(dies, type_ref, 0)),
                    "location": die.location,
                }));
            }
            DW_TAG_INLINED_SUBROUTINE => {
                if inlines.len() >= max_inlines {
                    continue;
                }
                let Some(name) = die_function_name(dies, die) else {
                    continue;
                };
                inlines.push(json!({
                    "name": name,
                    "call_file": die.call_file.and_then(|file| line.map(|table| table.path(unit, file))),
                    "call_line": die.call_line,
                    "ranges": die.ranges.len(),
                }));
            }
            _ => {}
        }
    }
    (variables, inlines)
}

fn die_index(dies: &[Die], offset: u64) -> Option<usize> {
    dies.iter().position(|die| die.offset == offset as usize)
}

fn die_function_name(dies: &[Die], die: &Die) -> Option<String> {
    // `llvm-addr2line` without `-C` prints `DW_AT_linkage_name` when the DIE has one (the name
    // the symbol table also carries) and falls back to `DW_AT_name`. An inlined subroutine and a
    // Rust concrete subprogram carry it on the DIE named by `DW_AT_abstract_origin` /
    // `DW_AT_specification` instead, so both links are followed.
    die_name_in(dies, die, 0)
}

fn die_name_in(dies: &[Die], die: &Die, depth: usize) -> Option<String> {
    if let Some(name) = &die.linkage_name {
        return Some(name.clone());
    }
    if let Some(name) = &die.name {
        return Some(name.clone());
    }
    if depth >= 4 {
        return None;
    }
    for reference in [die.abstract_origin, die.specification] {
        if let Some(index) = reference.and_then(|reference| die_index(dies, reference)) {
            if let Some(name) = die_name_in(dies, &dies[index], depth + 1) {
                return Some(name);
            }
        }
    }
    None
}

/// The declaration position a DIE names, following `abstract_origin`/`specification` the same way
/// the name resolution does. `llvm-addr2line` uses this when the line table has no row for the
/// address (the first bytes of a function often carry no line entry).
fn die_decl(dies: &[Die], die: &Die, depth: usize) -> Option<(u64, u64)> {
    if let (Some(file), Some(line)) = (die.decl_file, die.decl_line) {
        return Some((file, line));
    }
    if depth >= 4 {
        return None;
    }
    for reference in [die.abstract_origin, die.specification] {
        if let Some(index) = reference.and_then(|reference| die_index(dies, reference)) {
            if let Some(decl) = die_decl(dies, &dies[index], depth + 1) {
                return Some(decl);
            }
        }
    }
    None
}
fn type_string(dies: &[Die], type_ref: u64, depth: usize) -> Option<String> {
    if depth > MAX_TYPE_DEPTH {
        return None;
    }
    let die = &dies[die_index(dies, type_ref)?];
    if let Some(name) = &die.name {
        return Some(name.clone());
    }
    let inner = || {
        die.type_ref
            .and_then(|reference| type_string(dies, reference, depth + 1))
    };
    match die.tag {
        DW_TAG_POINTER_TYPE => Some(format!("*{}", inner()?)),
        DW_TAG_REFERENCE_TYPE => Some(format!("&{}", inner()?)),
        DW_TAG_CONST_TYPE => Some(format!("const {}", inner()?)),
        DW_TAG_VOLATILE_TYPE => Some(format!("volatile {}", inner()?)),
        DW_TAG_RESTRICT_TYPE => Some(format!("restrict {}", inner()?)),
        DW_TAG_TYPEDEF => inner(),
        DW_TAG_ARRAY_TYPE => Some(format!("{}[]", inner()?)),
        _ => inner(),
    }
}

// ── line table ───────────────────────────────────────────────────────────────────────────────

struct FileEntry {
    name: String,
    dir: u64,
}

struct LineRow {
    address: u64,
    file: u64,
    line: u64,
    column: u64,
    end_sequence: bool,
}

struct LineRange {
    start: u64,
    end: u64,
    file: u64,
    line: u64,
    column: u64,
}

struct LineSummary {
    version: u16,
    rows: u64,
    files: u64,
}

struct LineTable {
    version: u16,
    dirs: Vec<String>,
    files: Vec<FileEntry>,
    ranges: Vec<LineRange>,
}

impl LineTable {
    fn summary(&self) -> LineSummary {
        LineSummary {
            version: self.version,
            rows: self.ranges.len() as u64,
            files: self.files.len() as u64,
        }
    }

    fn lookup(&self, address: u64) -> Option<&LineRange> {
        let index = self.ranges.partition_point(|range| range.start <= address);
        if index == 0 {
            return None;
        }
        let range = &self.ranges[index - 1];
        (address < range.end).then_some(range)
    }

    fn path(&self, unit: &Unit, file: u64) -> String {
        // DWARF 4 file/directory registers are 1-based (file 0 does not exist); the version-5
        // header makes them 0-based. Only version 4 is read today, but the arithmetic keeps the
        // boundary explicit instead of baking in an off-by-one.
        let index = if self.version >= 5 {
            file as usize
        } else {
            file.saturating_sub(1) as usize
        };
        let Some(entry) = self.files.get(index) else {
            return format!("<file {file}>");
        };
        if entry.name.starts_with('/') {
            return entry.name.clone();
        }
        let comp_dir = unit.comp_dir.clone().unwrap_or_default();
        let directory = if entry.dir == 0 {
            comp_dir.clone()
        } else {
            let raw = if self.version >= 5 {
                self.dirs.get(entry.dir as usize)
            } else {
                self.dirs.get(entry.dir.saturating_sub(1) as usize)
            };
            raw.map(|raw| join_path(&comp_dir, raw)).unwrap_or_default()
        };
        join_path(&directory, &entry.name)
    }
}

/// Join a (possibly relative) DWARF path component onto a base, leaving absolute paths alone.
fn join_path(base: &str, path: &str) -> String {
    if path.is_empty() {
        return base.to_string();
    }
    if path.starts_with('/') || base.is_empty() {
        return path.to_string();
    }
    format!("{}/{}", base.trim_end_matches('/'), path)
}

fn parse_line_table(
    data: &[u8],
    offset: u64,
    unit: &Unit,
    little: bool,
) -> Result<LineTable, String> {
    let start = section_at(data, offset, ".debug_line")?;
    let reader = Bytes { data, little };
    let mut cursor = Cursor::new(data, start, little, unit.addr_size);
    let length32 = cursor.u32()?;
    let (length, version_at) = if length32 == 0xffff_ffff {
        (cursor.u64()?, start + 12)
    } else {
        (u64::from(length32), start + 4)
    };
    let end = version_at
        .checked_add(usize::try_from(length).map_err(|_| "line table is too large".to_string())?)
        .ok_or_else(|| "line table length overflows".to_string())?;
    if end > data.len() {
        return Err("line table runs past `.debug_line`".into());
    }
    let version = reader.u16(version_at)?;
    if !(2..=4).contains(&version) {
        return Err(format!(
            "line table version {version} is not read (this module implements versions 2 to 4)"
        ));
    }
    let header_length = reader.u32(version_at + 2)? as usize;
    let header_end = version_at
        .checked_add(6)
        .and_then(|value| value.checked_add(header_length))
        .ok_or_else(|| "line header length overflows".to_string())?;
    if header_end > end {
        return Err("line header runs past its table".into());
    }
    let mut header = Cursor::new(data, version_at + 6, little, unit.addr_size);
    let minimum_instruction = header.u8()?;
    let _maximum_operations = if version >= 4 { header.u8()? } else { 1 };
    let default_is_stmt = header.u8()? != 0;
    let line_base = i64::from(header.u8()? as i8);
    let line_range = header.u8()?;
    let opcode_base = header.u8()?;
    if opcode_base == 0 || line_range == 0 {
        return Err("line header has a zero opcode base or line range".into());
    }
    let mut standard_lengths = Vec::new();
    for _ in 1..opcode_base {
        standard_lengths.push(header.u8()?);
    }
    let mut dirs = Vec::new();
    loop {
        let name = header.cstr()?;
        if name.is_empty() {
            break;
        }
        dirs.push(String::from_utf8_lossy(name).into_owned());
    }
    let mut files = Vec::new();
    loop {
        let name = header.cstr()?;
        if name.is_empty() {
            break;
        }
        let dir = header.uleb()?;
        let _time = header.uleb()?;
        let _size = header.uleb()?;
        files.push(FileEntry {
            name: String::from_utf8_lossy(name).into_owned(),
            dir,
        });
    }
    let mut rows = Vec::new();
    run_line_program(
        &mut Cursor::new(data, header_end, little, unit.addr_size),
        end,
        &mut rows,
        minimum_instruction,
        default_is_stmt,
        line_base,
        line_range,
        opcode_base,
        &standard_lengths,
    )?;
    let ranges = build_line_ranges(rows);
    Ok(LineTable {
        version,
        dirs,
        files,
        ranges,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_line_program(
    cursor: &mut Cursor<'_>,
    end: usize,
    rows: &mut Vec<LineRow>,
    minimum_instruction: u8,
    _default_is_stmt: bool,
    line_base: i64,
    line_range: u8,
    opcode_base: u8,
    standard_lengths: &[u8],
) -> Result<(), String> {
    let mut address = 0u64;
    let mut file = 1u64;
    let mut line = 1i64;
    let mut column = 0u64;
    while cursor.at < end {
        let opcode = cursor.u8()?;
        if opcode >= opcode_base {
            let adjusted = u64::from(opcode - opcode_base);
            let operation = adjusted / u64::from(line_range);
            let advance = line_base + (adjusted % u64::from(line_range)) as i64;
            address =
                address.saturating_add(operation.saturating_mul(u64::from(minimum_instruction)));
            line = line.saturating_add(advance);
            rows.push(LineRow {
                address,
                file,
                line: line.max(0) as u64,
                column,
                end_sequence: false,
            });
            continue;
        }
        match opcode {
            0 => {
                let length = cursor.uleb()? as usize;
                let next = cursor
                    .at
                    .checked_add(length)
                    .ok_or_else(|| "extended opcode length overflows".to_string())?;
                let sub_opcode = cursor.u8()?;
                match sub_opcode {
                    1 => {
                        rows.push(LineRow {
                            address,
                            file,
                            line: line.max(0) as u64,
                            column,
                            end_sequence: true,
                        });
                        address = 0;
                        file = 1;
                        line = 1;
                        column = 0;
                    }
                    2 => {
                        address = cursor.address()?;
                    }
                    3 => {
                        let _name = cursor.cstr()?;
                        let _dir = cursor.uleb()?;
                        let _time = cursor.uleb()?;
                        let _size = cursor.uleb()?;
                    }
                    4 => {
                        let _ = cursor.uleb()?;
                    }
                    _ => {}
                }
                cursor.at = next.min(end);
            }
            1 => {
                rows.push(LineRow {
                    address,
                    file,
                    line: line.max(0) as u64,
                    column,
                    end_sequence: false,
                });
            }
            2 => {
                let advance = cursor.uleb()?;
                address =
                    address.saturating_add(advance.saturating_mul(u64::from(minimum_instruction)));
            }
            3 => {
                let advance = cursor.sleb()?;
                line = line.saturating_add(advance);
            }
            4 => file = cursor.uleb()?,
            5 => column = cursor.uleb()?,
            6 => {}
            7 => {}
            8 => {
                let operation =
                    u64::from(255u8.saturating_sub(opcode_base)) / u64::from(line_range);
                address = address
                    .saturating_add(operation.saturating_mul(u64::from(minimum_instruction)));
            }
            9 => {
                address = address.saturating_add(u64::from(cursor.u16()?));
            }
            10 | 11 => {}
            12 => {
                let _ = cursor.uleb()?;
            }
            other => {
                let width = standard_lengths
                    .get(usize::from(other).saturating_sub(1))
                    .copied()
                    .unwrap_or(0);
                for _ in 0..width {
                    let _ = cursor.uleb()?;
                }
            }
        }
    }
    Ok(())
}

fn build_line_ranges(rows: Vec<LineRow>) -> Vec<LineRange> {
    let mut ranges = Vec::new();
    let mut pending: Option<LineRow> = None;
    for row in rows {
        if row.end_sequence {
            if let Some(start) = pending.take() {
                if row.address > start.address {
                    ranges.push(LineRange {
                        start: start.address,
                        end: row.address,
                        file: start.file,
                        line: start.line,
                        column: start.column,
                    });
                }
            }
            continue;
        }
        if let Some(previous) = pending.take() {
            if row.address > previous.address {
                ranges.push(LineRange {
                    start: previous.address,
                    end: row.address,
                    file: previous.file,
                    line: previous.line,
                    column: previous.column,
                });
            } else if row.address < previous.address {
                ranges.push(LineRange {
                    start: previous.address,
                    end: previous.address,
                    file: previous.file,
                    line: previous.line,
                    column: previous.column,
                });
            }
        }
        pending = Some(row);
    }
    ranges
}

// ── symbolization ────────────────────────────────────────────────────────────────────────────

fn symbolize_in(unit: &Unit, dies: &[Die], line: Option<&LineTable>, address: u64) -> Vec<Value> {
    let row = line.and_then(|table| table.lookup(address));
    let mut chain: Vec<usize> = Vec::new();
    let mut subprogram: Option<usize> = None;
    for (index, die) in dies.iter().enumerate() {
        if !die_contains(die, address) {
            continue;
        }
        match die.tag {
            DW_TAG_INLINED_SUBROUTINE => chain.push(index),
            DW_TAG_SUBPROGRAM
                if subprogram
                    .map(|current| dies[index].depth > dies[current].depth)
                    .unwrap_or(true) =>
            {
                subprogram = Some(index);
            }
            _ => {}
        }
    }
    chain.sort_by_key(|index| dies[*index].depth);
    let decl = subprogram.and_then(|index| die_decl(dies, &dies[index], 0));
    let location = |row: Option<&LineRange>| -> (Option<String>, Option<u64>, Option<u64>) {
        match row {
            Some(row) => (
                line.map(|table| table.path(unit, row.file)),
                Some(row.line),
                Some(row.column),
            ),
            None => match decl {
                Some((file, line_number)) => (
                    line.map(|table| table.path(unit, file)),
                    Some(line_number),
                    None,
                ),
                None => (None, None, None),
            },
        }
    };
    let deepest = chain.last().copied();
    let Some(subprogram) = subprogram else {
        let (file, line_number, column) = location(row);
        return row
            .map(|_| {
                vec![json!({
                    "function": null,
                    "file": file,
                    "line": line_number,
                    "column": column,
                    "inlined": false,
                })]
            })
            .unwrap_or_default();
    };
    let (file, line_number, column) = location(row);
    let innermost = deepest
        .and_then(|index| die_function_name(dies, &dies[index]))
        .or_else(|| die_function_name(dies, &dies[subprogram]));
    let mut frames = vec![json!({
        "function": innermost,
        "file": file,
        "line": line_number,
        "column": column,
        "inlined": deepest.is_some(),
    })];
    let mut inner = deepest;
    while let Some(index) = inner {
        let die = &dies[index];
        let parent = chain
            .iter()
            .copied()
            .filter(|candidate| *candidate != index && dies[*candidate].depth < die.depth)
            .max_by_key(|candidate| dies[*candidate].depth);
        let (call_file, call_line) = match die.call_file {
            Some(file) => (line.map(|table| table.path(unit, file)), die.call_line),
            None => (None, None),
        };
        let function = parent
            .and_then(|parent| die_function_name(dies, &dies[parent]))
            .or_else(|| die_function_name(dies, &dies[subprogram]));
        frames.push(json!({
            "function": function,
            "file": call_file,
            "line": call_line,
            "column": Value::Null,
            "inlined": parent.is_some(),
        }));
        inner = parent;
    }
    frames
}

fn die_contains(die: &Die, address: u64) -> bool {
    die.ranges
        .iter()
        .any(|(start, end)| address >= *start && address < *end)
}

// ── DWARF constants ─────────────────────────────────────────────────────────────────────────

const DW_TAG_COMPILE_UNIT: u16 = 0x11;
const DW_TAG_INLINED_SUBROUTINE: u16 = 0x1d;
const DW_TAG_SUBPROGRAM: u16 = 0x2e;
const DW_TAG_VARIABLE: u16 = 0x34;
const DW_TAG_FORMAL_PARAMETER: u16 = 0x05;
const DW_TAG_POINTER_TYPE: u16 = 0x0f;
const DW_TAG_REFERENCE_TYPE: u16 = 0x10;
const DW_TAG_CONST_TYPE: u16 = 0x26;
const DW_TAG_VOLATILE_TYPE: u16 = 0x35;
const DW_TAG_RESTRICT_TYPE: u16 = 0x37;
const DW_TAG_TYPEDEF: u16 = 0x16;
const DW_TAG_ARRAY_TYPE: u16 = 0x01;

const DW_AT_LOCATION: u16 = 0x02;
const DW_AT_NAME: u16 = 0x03;
const DW_AT_STMT_LIST: u16 = 0x10;
const DW_AT_LOW_PC: u16 = 0x11;
const DW_AT_HIGH_PC: u16 = 0x12;
const DW_AT_COMP_DIR: u16 = 0x1b;
const DW_AT_ABSTRACT_ORIGIN: u16 = 0x31;
const DW_AT_SPECIFICATION: u16 = 0x47;
const DW_AT_DECL_FILE: u16 = 0x3a;
const DW_AT_DECL_LINE: u16 = 0x3b;
const DW_AT_TYPE: u16 = 0x49;
const DW_AT_RANGES: u16 = 0x55;
const DW_AT_CALL_FILE: u16 = 0x58;
const DW_AT_CALL_LINE: u16 = 0x59;
const DW_AT_LINKAGE_NAME: u16 = 0x6e;

const DW_FORM_ADDR: u16 = 0x01;
const DW_FORM_BLOCK2: u16 = 0x03;
const DW_FORM_BLOCK4: u16 = 0x04;
const DW_FORM_DATA2: u16 = 0x05;
const DW_FORM_DATA4: u16 = 0x06;
const DW_FORM_DATA8: u16 = 0x07;
const DW_FORM_STRING: u16 = 0x08;
const DW_FORM_BLOCK: u16 = 0x09;
const DW_FORM_BLOCK1: u16 = 0x0a;
const DW_FORM_DATA1: u16 = 0x0b;
const DW_FORM_FLAG: u16 = 0x0c;
const DW_FORM_SDATA: u16 = 0x0d;
const DW_FORM_STRP: u16 = 0x0e;
const DW_FORM_UDATA: u16 = 0x0f;
const DW_FORM_REF_ADDR: u16 = 0x10;
const DW_FORM_REF1: u16 = 0x11;
const DW_FORM_REF2: u16 = 0x12;
const DW_FORM_REF4: u16 = 0x13;
const DW_FORM_REF8: u16 = 0x14;
const DW_FORM_REF_UDATA: u16 = 0x15;
const DW_FORM_INDIRECT: u16 = 0x16;
const DW_FORM_SEC_OFFSET: u16 = 0x17;
const DW_FORM_EXPRLOC: u16 = 0x18;
const DW_FORM_FLAG_PRESENT: u16 = 0x19;
const DW_FORM_DATA16: u16 = 0x1e;
const DW_FORM_REF_SIG8: u16 = 0x20;
const DW_FORM_IMPLICIT_CONST: u16 = 0x21;
#[cfg(test)]
mod tests {
    use super::*;

    fn uleb(value: u64, out: &mut Vec<u8>) {
        let mut value = value;
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn cstr(text: &str, out: &mut Vec<u8>) {
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }

    fn unit() -> Unit {
        Unit {
            offset: 0,
            end: 0,
            die_offset: 11,
            version: 4,
            addr_size: 8,
            abbrev_offset: 0,
            low_pc: Some(0x1000),
            high_pc: 0x40,
            high_pc_is_offset: true,
            stmt_list: Some(0),
            name: Some("t.c".into()),
            comp_dir: Some("/src".into()),
            ranges: vec![(0x1000, 0x1040)],
        }
    }

    fn line_section() -> Vec<u8> {
        // minimum_instruction_length, maximum_operations_per_instruction, default_is_stmt,
        // line_base = -5, line_range, opcode_base
        let mut body = vec![1, 1, 1, 0xfb, 14, 13];
        body.extend(std::iter::repeat_n(0, 12)); // standard_opcode_lengths
        body.push(0); // include_directories terminator
        cstr("a.c", &mut body);
        uleb(0, &mut body); // directory index
        uleb(0, &mut body); // mtime
        uleb(0, &mut body); // size
        body.push(0); // file_names terminator
        let mut program = Vec::new();
        program.extend_from_slice(&[0, 9, 2]); // extended DW_LNE_set_address, 9-byte payload
        program.extend_from_slice(&0x1000u64.to_le_bytes());
        program.push(1); // DW_LNS_copy
        program.push(2); // DW_LNS_advance_pc
        uleb(0x10, &mut program);
        program.extend_from_slice(&[0, 1, 1]); // extended DW_LNE_end_sequence
        let mut section = Vec::new();
        let after_length = 2 + 4 + body.len() + program.len();
        section.extend_from_slice(&(after_length as u32).to_le_bytes());
        section.extend_from_slice(&4u16.to_le_bytes());
        section.extend_from_slice(&(body.len() as u32).to_le_bytes());
        section.extend_from_slice(&body);
        section.extend_from_slice(&program);
        section
    }

    #[test]
    fn a_bad_address_is_an_input_error_before_the_file_is_read() {
        let error = symbolize(Path::new("/definitely/missing.elf"), &["nope".to_string()])
            .expect_err("a bad address is refused");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");
    }

    #[test]
    fn an_empty_address_list_is_an_input_error() {
        let error = symbolize(Path::new("/definitely/missing.elf"), &[])
            .expect_err("an empty list is refused");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.INPUT");
    }

    #[test]
    fn a_missing_artifact_is_an_elf_error() {
        let error = analyze(Path::new("/definitely/missing.elf")).expect_err("read fails");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ELF");
    }

    #[test]
    fn addresses_parse_decimal_and_hexadecimal() {
        assert_eq!(parse_address("0x10"), Some(16));
        assert_eq!(parse_address("4096"), Some(4096));
        assert_eq!(parse_address(" 0X2a "), Some(42));
        assert_eq!(parse_address("nope"), None);
    }

    #[test]
    fn the_line_program_builds_one_interval_and_one_file() {
        let section = line_section();
        let table = parse_line_table(&section, 0, &unit(), true).expect("line table parses");
        assert_eq!(table.version, 4);
        assert_eq!(table.files.len(), 1);
        assert_eq!(table.ranges.len(), 1);
        let range = &table.ranges[0];
        assert_eq!((range.start, range.end), (0x1000, 0x1010));
        assert_eq!((range.file, range.line), (1, 1));
        assert_eq!(table.path(&unit(), 1), "/src/a.c");
        assert!(table.lookup(0x1008).is_some());
        assert!(table.lookup(0x1010).is_none());
    }

    #[test]
    fn a_range_list_honours_the_base_address_selection_entry() {
        let mut data = Vec::new();
        for value in [0x10u64, 0x20, u64::MAX, 0x1000, 0x0, 0x8, 0x0, 0x0] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        let ranges = ranges_list(&data, 0, 0, 8, true).expect("ranges parse");
        // The base-selection entry applies to the entries after it, not before it.
        assert_eq!(ranges, vec![(0x10, 0x20), (0x1000, 0x1008)]);
    }

    const DW_TAG_BASE_TYPE: u16 = 0x24;

    fn die(tag: u16, offset: usize) -> Die {
        Die {
            tag,
            offset,
            depth: 0,
            name: None,
            linkage_name: None,
            ranges: Vec::new(),
            decl_file: None,
            decl_line: None,
            call_file: None,
            call_line: None,
            abstract_origin: None,
            specification: None,
            type_ref: None,
            location: None,
        }
    }

    #[test]
    fn a_pointer_type_resolves_its_base_type_name() {
        let mut base = die(DW_TAG_BASE_TYPE, 0x0a);
        base.name = Some("int".into());
        let mut pointer = die(DW_TAG_POINTER_TYPE, 0x20);
        pointer.type_ref = Some(0x0a);
        let dies = vec![base, pointer];
        assert_eq!(type_string(&dies, 0x20, 0), Some("*int".into()));
    }

    #[test]
    fn an_inline_chain_prints_innermost_first_and_each_caller_at_its_call_site() {
        let section = line_section();
        let table = parse_line_table(&section, 0, &unit(), true).expect("line table parses");
        let mut subprogram = die(DW_TAG_SUBPROGRAM, 0x10);
        subprogram.ranges = vec![(0x1000, 0x1040)];
        subprogram.name = Some("outer".into());
        let mut inline = die(DW_TAG_INLINED_SUBROUTINE, 0x30);
        inline.depth = 1;
        inline.ranges = vec![(0x1000, 0x1010)];
        inline.name = Some("inner".into());
        inline.call_file = Some(1);
        inline.call_line = Some(7);
        let dies = vec![subprogram, inline];
        let frames = symbolize_in(&unit(), &dies, Some(&table), 0x1005);
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0]["function"], json!("inner"));
        assert_eq!(frames[0]["file"], json!("/src/a.c"));
        assert_eq!(frames[0]["line"], json!(1));
        assert_eq!(frames[0]["inlined"], json!(true));
        assert_eq!(frames[1]["function"], json!("outer"));
        assert_eq!(frames[1]["file"], json!("/src/a.c"));
        assert_eq!(frames[1]["line"], json!(7));
        assert_eq!(frames[1]["inlined"], json!(false));
    }

    #[test]
    fn an_address_outside_every_range_has_no_frame() {
        let section = line_section();
        let table = parse_line_table(&section, 0, &unit(), true).expect("line table parses");
        let mut subprogram = die(DW_TAG_SUBPROGRAM, 0x10);
        subprogram.ranges = vec![(0x1000, 0x1040)];
        subprogram.name = Some("outer".into());
        assert!(symbolize_in(&unit(), &[subprogram], Some(&table), 0x2000).is_empty());
    }
}
