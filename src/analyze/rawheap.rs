//! `hvolt analyze <file.rawheap> --rawheap|--rawheap-json`: the container half of the ArkTS
//! `rawheap_translator` / `js_rawheap_translator`, in process.
//!
//! Upstream basis: the translators live in `arkcompiler/ets_runtime`
//! (`ecmascript/dfx/hprof/rawheap_translate/`). Their reader (`rawheap_translate.cpp`,
//! `utils.h::FileReader`, `metadata_parse.cpp`) defines the layout this module follows:
//!
//! - bytes 0..8 carry the version; an all-zero word means `1.0.0`;
//! - the last 8 bytes carry `{metadata_offset, metadata_len}` (two little-endian u32);
//! - the metadata is one JSON object at that offset, holding `version`, `type_enum`,
//!   `type_list` and `type_layout` (the model the translator's `MetaParser` consumes);
//! - immediately before the metadata sits an 8-byte `{count, 4}` header, and `count` u32 section
//!   offsets sit before it (`metadata_offset - (count + 2) * 4`); the section payloads
//!   themselves are addressed from that array.
//!
//! Scope. This is the container and metadata model, not the translation: `--rawheap` reports the
//! version, the metadata model and the section table; `--rawheap-json` answers with the embedded
//! metadata JSON (the intermediate the V8 tool's `--translate-json` path works from). Turning nodes
//! and edges into a `.heapsnapshot` needs the node layout walk (`rawheap.cpp`,
//! `metadata_parse.cpp::GetMetaData`, the heapsnapshot serializer) plus a real `.rawheap` dump:
//! no `.rawheap` sample exists on this host and no device is attached to produce one, and the
//! translator's node-level sources are not vendored in the local ark trees. That remainder is
//! recorded as a gap, not claimed.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use super::{input_value, sha256_hex, Input};
use crate::support::result::Error;

/// Payload version of the container report (`--rawheap`).
pub(crate) const SCHEMA: &str = "hvolt.analyze.rawheap/v1";
/// Payload version of the metadata answer (`--rawheap-json`).
pub(crate) const SCHEMA_JSON: &str = "hvolt.analyze.rawheap-json/v1";

/// Bytes of the leading version word.
const VERSION_LEN: usize = 8;
/// Bytes of a trailing `{offset, length}` header.
const TAIL_HEADER_LEN: usize = 8;
/// The trailing section-index header asserts its second field is a u32 count.
const SECTION_ITEM_BYTES: u32 = 4;
/// Versions at or below this use the v1 section layout (v2 above it).
const V2_VERSION: (u32, u32, u32) = (1, 0, 0);

/// One answer: the text form and the JSON payload.
#[derive(Debug)]
pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) data: Value,
}

fn rawheap_error(message: String) -> Error {
    Error::new(super::code("ANALYZE.RAWHEAP"), message)
}

/// The decoded container.
#[derive(Debug)]
struct Container {
    version: String,
    metadata: Value,
    metadata_bytes: u64,
    section_offsets: Vec<u32>,
}

fn read(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path)
        .map_err(|error| rawheap_error(format!("cannot read `{}`: {error}", path.display())))
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Decode the container head, metadata and section table.
fn decode(bytes: &[u8], source: &str) -> Result<Container, Error> {
    let minimum = VERSION_LEN + TAIL_HEADER_LEN;
    if bytes.len() < minimum {
        return Err(rawheap_error(format!(
            "`{source}` is {} bytes, below the {minimum}-byte rawheap frame",
            bytes.len()
        )));
    }
    let version = read_version(bytes);
    let tail = bytes.len() - TAIL_HEADER_LEN;
    let metadata_offset = u32_at(bytes, tail) as usize;
    let metadata_len = u32_at(bytes, tail + 4) as usize;
    let metadata_end = metadata_offset
        .checked_add(metadata_len)
        .ok_or_else(|| rawheap_error(format!("`{source}` metadata range overflows")))?;
    if metadata_offset < VERSION_LEN || metadata_end > tail {
        return Err(rawheap_error(format!(
            "`{source}` metadata range {metadata_offset}..{metadata_end} is outside the data area \
             {VERSION_LEN}..{tail}"
        )));
    }
    if metadata_len == 0 {
        return Err(rawheap_error(format!(
            "`{source}` declares an empty metadata block"
        )));
    }
    let metadata: Value =
        serde_json::from_slice(&bytes[metadata_offset..metadata_end]).map_err(|error| {
            rawheap_error(format!(
                "`{source}` metadata at {metadata_offset} is not JSON: {error}"
            ))
        })?;
    if !metadata.is_object() {
        return Err(rawheap_error(format!(
            "`{source}` metadata is not a JSON object"
        )));
    }

    // `{count, 4}` sits immediately before the metadata; the offset array before that.
    let header = metadata_offset
        .checked_sub(TAIL_HEADER_LEN)
        .ok_or_else(|| {
            rawheap_error(format!(
                "`{source}` has no room for the section header before the metadata"
            ))
        })?;
    let count = u32_at(bytes, header);
    let item = u32_at(bytes, header + 4);
    if item != SECTION_ITEM_BYTES {
        return Err(rawheap_error(format!(
            "`{source}` section header declares {item}-byte entries, expected \
             {SECTION_ITEM_BYTES}"
        )));
    }
    let table_bytes = (count as usize)
        .checked_mul(SECTION_ITEM_BYTES as usize)
        .ok_or_else(|| rawheap_error(format!("`{source}` section count overflows")))?;
    let table_start = header.checked_sub(table_bytes).ok_or_else(|| {
        rawheap_error(format!(
            "`{source}` section table of {count} entries does not fit before the metadata"
        ))
    })?;
    if count == 0 {
        return Err(rawheap_error(format!("`{source}` declares no sections")));
    }
    let mut section_offsets = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        let offset = u32_at(bytes, table_start + index * SECTION_ITEM_BYTES as usize);
        if offset as usize >= metadata_offset {
            return Err(rawheap_error(format!(
                "`{source}` section {index} offset {offset} is not before the metadata at \
                 {metadata_offset}"
            )));
        }
        section_offsets.push(offset);
    }
    Ok(Container {
        version,
        metadata,
        metadata_bytes: metadata_len as u64,
        section_offsets,
    })
}

/// The leading version word: all-zero means `1.0.0`, otherwise a NUL-terminated string.
fn read_version(bytes: &[u8]) -> String {
    let word = &bytes[..VERSION_LEN];
    if word.iter().all(|byte| *byte == 0) {
        return String::from("1.0.0");
    }
    let used = word
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(VERSION_LEN);
    String::from_utf8_lossy(&word[..used]).into_owned()
}

/// Parse a `major.minor.build` version; `None` when it is not three numbers.
fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let build = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, build))
}

fn count_of(metadata: &Value, key: &str) -> usize {
    metadata
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

/// `--rawheap`: report the container, the metadata model and the section table.
pub(crate) fn report(path: &Path) -> Result<Answer, Error> {
    let bytes = read(path)?;
    let source = path.display().to_string();
    let container = decode(&bytes, &source)?;
    let input = Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        format: "rawheap".to_string(),
    };
    let version = parse_version(&container.version);
    let layer = match version {
        Some(version) if version > V2_VERSION => "v2",
        _ => "v1",
    };
    let metadata_version = container
        .metadata
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("-");
    let type_enums = count_of(&container.metadata, "type_enum");
    let type_list = count_of(&container.metadata, "type_list");
    let type_layout = count_of(&container.metadata, "type_layout");
    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA}");
    let _ = writeln!(
        text,
        "# input: {} ({} bytes, sha256 {}, rawheap)",
        input.path.display(),
        input.bytes,
        input.sha256
    );
    let _ = writeln!(
        text,
        "version: {} ({layer} section layout)",
        container.version
    );
    let _ = writeln!(
        text,
        "metadata: {} bytes, model version {metadata_version}",
        container.metadata_bytes
    );
    let _ = writeln!(
        text,
        "model: {type_enums} type enums, {type_list} type list entries, {type_layout} layouts"
    );
    let _ = writeln!(
        text,
        "sections: {} ({})",
        container.section_offsets.len(),
        container
            .section_offsets
            .iter()
            .map(|offset| offset.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let data = json!({
        "schema": SCHEMA,
        "input": input_value(&input),
        "version": container.version,
        "layout": layer,
        "metadata_bytes": container.metadata_bytes,
        "metadata_version": metadata_version,
        "type_enums": type_enums,
        "type_list": type_list,
        "type_layout": type_layout,
        "section_count": container.section_offsets.len(),
        "section_offsets": container.section_offsets,
    });
    Ok(Answer { text, data })
}

/// `--rawheap-json`: answer with the embedded metadata JSON.
pub(crate) fn metadata(path: &Path) -> Result<Answer, Error> {
    let bytes = read(path)?;
    let source = path.display().to_string();
    let container = decode(&bytes, &source)?;
    let input = Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        format: "rawheap".to_string(),
    };
    let type_enums = count_of(&container.metadata, "type_enum");
    let type_list = count_of(&container.metadata, "type_list");
    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA_JSON}");
    let _ = writeln!(
        text,
        "# input: {} ({} bytes, sha256 {})",
        input.path.display(),
        input.bytes,
        input.sha256
    );
    let _ = writeln!(text, "rawheap version: {}", container.version);
    let _ = writeln!(
        text,
        "metadata: {} bytes ({type_enums} type enums, {type_list} type list entries)",
        container.metadata_bytes
    );
    let _ = writeln!(
        text,
        "{}",
        serde_json::to_string_pretty(&container.metadata).unwrap_or_default()
    );
    let data = json!({
        "schema": SCHEMA_JSON,
        "input": input_value(&input),
        "version": container.version,
        "metadata_bytes": container.metadata_bytes,
        "metadata": container.metadata,
    });
    Ok(Answer { text, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a synthetic rawheap in the upstream frame: version word, section payloads, section
    /// offset table, `{count, 4}` header, metadata JSON, trailing `{offset, length}`.
    fn synthetic(version_word: [u8; VERSION_LEN], metadata: &str, sections: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&version_word);
        // Section payloads: one byte each, only their offsets matter to this parser.
        let section_start = bytes.len();
        bytes.resize(section_start + sections, 0);
        let offsets: Vec<u32> = (0..sections)
            .map(|index| (section_start + index) as u32)
            .collect();
        for offset in &offsets {
            bytes.extend_from_slice(&offset.to_le_bytes());
        }
        bytes.extend_from_slice(&(sections as u32).to_le_bytes());
        bytes.extend_from_slice(&SECTION_ITEM_BYTES.to_le_bytes());
        let metadata_offset = bytes.len();
        bytes.extend_from_slice(metadata.as_bytes());
        let metadata_len = metadata.len();
        bytes.extend_from_slice(&(metadata_offset as u32).to_le_bytes());
        bytes.extend_from_slice(&(metadata_len as u32).to_le_bytes());
        bytes
    }

    const METADATA: &str =
        r#"{"version":"1.0.0","type_enum":["A","B"],"type_list":["A","B","C"],"type_layout":[]}"#;

    #[test]
    fn a_synthetic_container_decodes_its_metadata_and_sections() {
        let bytes = synthetic([0u8; VERSION_LEN], METADATA, 4);
        let container = decode(&bytes, "synthetic.rawheap").expect("decode");
        assert_eq!(container.version, "1.0.0");
        assert_eq!(container.metadata_bytes as usize, METADATA.len());
        assert_eq!(container.section_offsets.len(), 4);
        assert_eq!(
            container.metadata.get("version").and_then(Value::as_str),
            Some("1.0.0")
        );
        assert_eq!(count_of(&container.metadata, "type_enum"), 2);
        assert_eq!(count_of(&container.metadata, "type_list"), 3);
    }

    #[test]
    fn a_non_zero_word_is_the_version_string() {
        let mut word = [0u8; VERSION_LEN];
        word[..5].copy_from_slice(b"2.0.0");
        let bytes = synthetic(word, METADATA, 2);
        let container = decode(&bytes, "v2.rawheap").expect("decode");
        assert_eq!(container.version, "2.0.0");
        assert_eq!(parse_version(&container.version), Some((2, 0, 0)));
    }

    #[test]
    fn an_all_zero_version_is_read_as_1_0_0() {
        assert_eq!(read_version(&[0u8; VERSION_LEN]), "1.0.0");
    }

    #[test]
    fn a_short_frame_is_refused() {
        let error = decode(&[0u8; 8], "short.rawheap").expect_err("short frame");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.RAWHEAP");
        assert!(error.to_string().contains("below the"), "{error}");
    }

    #[test]
    fn a_metadata_range_outside_the_file_is_refused() {
        let mut bytes = synthetic([0u8; VERSION_LEN], METADATA, 2);
        let tail = bytes.len() - TAIL_HEADER_LEN;
        // Point the metadata length past the data area.
        let huge = (bytes.len() * 4) as u32;
        bytes[tail + 4..tail + 8].copy_from_slice(&huge.to_le_bytes());
        let error = decode(&bytes, "bad-range.rawheap").expect_err("range");
        assert!(
            error.to_string().contains("outside the data area"),
            "{error}"
        );
    }

    #[test]
    fn a_metadata_block_that_is_not_json_is_refused() {
        let bytes = synthetic([0u8; VERSION_LEN], "not json", 2);
        let error = decode(&bytes, "bad-json.rawheap").expect_err("json");
        assert!(error.to_string().contains("is not JSON"), "{error}");
    }

    #[test]
    fn a_section_header_with_the_wrong_item_size_is_refused() {
        let mut bytes = synthetic([0u8; VERSION_LEN], METADATA, 2);
        let tail = bytes.len() - TAIL_HEADER_LEN;
        let metadata_offset = u32_at(&bytes, tail) as usize;
        let header = metadata_offset - TAIL_HEADER_LEN;
        bytes[header + 4..header + 8].copy_from_slice(&8u32.to_le_bytes());
        let error = decode(&bytes, "bad-item.rawheap").expect_err("item size");
        assert!(error.to_string().contains("8-byte entries"), "{error}");
    }

    #[test]
    fn an_empty_metadata_block_is_refused() {
        let mut bytes = synthetic([0u8; VERSION_LEN], METADATA, 1);
        let tail = bytes.len() - TAIL_HEADER_LEN;
        bytes[tail + 4..tail + 8].copy_from_slice(&0u32.to_le_bytes());
        let error = decode(&bytes, "empty-metadata.rawheap").expect_err("empty metadata");
        assert!(error.to_string().contains("empty metadata"), "{error}");
    }
}
