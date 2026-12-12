//! `hvolt analyze <file> --syscap decode|encode|compare`: the SDK `syscap_tool` surface, in
//! process.
//!
//! Upstream basis (`openharmony/developtools_syscap_codec`, the tree the shipped v2.0.1 toolchain
//! binary is built from): `include/context_tool.h` declares the container head as a 16-bit
//! bitfield pair (`apiVersion:15`, `apiVersionType:1`); `src/syscap_tool.c::RPCIDEncode` writes
//! that head, a constant syscap type `2` (app request), the payload byte length, then one slot per
//! requested syscap; `include/codec_config/syscap_define.h` fixes `SINGLE_SYSCAP_LEN` at
//! `256 + 17`, so a slot is 256 bytes after the 17-byte `SystemCapability.` prefix;
//! `src/context_tool.c::CheckRpcidFormat` is the input gate (type bit set, syscap type 2, payload
//! length in range).
//!
//! One detail is load-bearing and was settled by reading that source rather than by probing: the
//! reference assigns the head bitfields on the already byte-swapped buffer, so the 15-bit API value
//! lands byte-reversed in the file. Encoding keeps the low 16 bits of `api_version` and sets bit 7
//! of the second byte (`(api & 0xffff) | 0x0080`, big-endian); decoding reverses it and reports
//! `swap(bytes[0..2] & 0x7fff)`. The shipped `fixtures/rpcid/rpcid.json` (60,000,020) therefore
//! round-trips to 34,580 — the reference's own lossy behaviour, not a hvolt deviation.
//!
//! `compare` is the read-only half of `-C`: `syscap_tool -C <pcid> <rpcid>` splits both string
//! forms, refuses a PCID whose version is below the RPCID's, and lists every RPCID syscap the PCID
//! does not carry. The string form needs the name→id table compiled into the tool
//! (`syscap_define.h`), which the SDK does not ship, so hvolt compares decoded `.sc` images by
//! name set; for `rpcid.sc` that carries the same information (names are stored verbatim) and the
//! version gate is kept. `PCID` images (120-byte OS bitmap plus private names) need that same table
//! to turn bits back into names, so PCID stays out of this slice.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use super::{input_value, sha256_hex, Input};
use crate::support::result::Error;

/// Payload version of the decode answer.
pub(crate) const SCHEMA_DECODE: &str = "hvolt.analyze.syscap/v1";
/// Payload version of the encode answer.
pub(crate) const SCHEMA_ENCODE: &str = "hvolt.analyze.syscap-encode/v1";
/// Payload version of the compare answer.
pub(crate) const SCHEMA_COMPARE: &str = "hvolt.analyze.syscap-compare/v1";

/// Bytes one syscap occupies in the payload (upstream `SINGLE_FEAT_LEN`).
const SLOT_LEN: usize = 256;

/// Head bytes before the first slot: api word, syscap type, payload length.
const HEADER_LEN: usize = 6;

/// The shortest input the upstream gate accepts (`bufferLen < 2 * sizeof(uint32_t)` fails).
const MIN_LEN: usize = 8;

/// Every syscap name's prefix; the slot stores the name without it.
const NAME_PREFIX: &str = "SystemCapability.";

/// Upstream `sysCaptype` for an app request.
const TYPE_APP_REQUEST: u16 = 2;

/// `apiVersionType` lives in bit 15 of the little-endian head word.
const API_TYPE_BIT: u16 = 0x8000;

/// `apiVersion` is the low 15 bits of that word.
const API_VALUE_MASK: u16 = 0x7fff;

/// One answer: the text form the console prints and the JSON payload.
#[derive(Debug)]
pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) data: Value,
}

/// One decoded image.
#[derive(Debug)]
struct Image {
    api_version: u32,
    syscap: Vec<String>,
}

fn syscap_error(message: String) -> Error {
    Error::new(super::code("ANALYZE.SYSCAP"), message)
}

/// Read one file with the syscap error code.
fn read(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path)
        .map_err(|error| syscap_error(format!("cannot read `{}`: {error}", path.display())))
}

fn input_of(path: &Path, bytes: &[u8], format: &str) -> Input {
    Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
        format: format.to_string(),
    }
}

/// `--syscap decode`: project one `rpcid.sc` image into its api version and syscap names.
pub(crate) fn decode(path: &Path) -> Result<Answer, Error> {
    let bytes = read(path)?;
    let image = parse(&bytes, &path.display().to_string())?;
    let input = input_of(path, &bytes, "rpcid-sc");
    Ok(decode_answer(&input, &image, &bytes))
}

/// Parse one image: the upstream `CheckRpcidFormat` gate plus the slot split.
fn parse(bytes: &[u8], source: &str) -> Result<Image, Error> {
    if bytes.len() < MIN_LEN {
        return Err(syscap_error(format!(
            "`{source}` is {} bytes, below the {MIN_LEN}-byte rpcid header",
            bytes.len()
        )));
    }
    let api_word = u16::from_le_bytes([bytes[0], bytes[1]]);
    if api_word & API_TYPE_BIT == 0 {
        return Err(syscap_error(format!(
            "`{source}` is not an rpcid image: apiVersionType is not 1"
        )));
    }
    let api_version = u32::from((api_word & API_VALUE_MASK).swap_bytes());
    let syscap_type = u16::from_be_bytes([bytes[2], bytes[3]]);
    if syscap_type != TYPE_APP_REQUEST {
        return Err(syscap_error(format!(
            "`{source}` declares syscap type {syscap_type}, expected app request {TYPE_APP_REQUEST}"
        )));
    }
    let payload_bytes = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    let end = HEADER_LEN + payload_bytes;
    if bytes.len() < end {
        return Err(syscap_error(format!(
            "`{source}` declares {payload_bytes} payload bytes but holds {} after the head",
            bytes.len().saturating_sub(HEADER_LEN)
        )));
    }
    if payload_bytes % SLOT_LEN != 0 {
        return Err(syscap_error(format!(
            "`{source}` payload length {payload_bytes} is not a multiple of the {SLOT_LEN}-byte slot"
        )));
    }
    let mut syscap = Vec::with_capacity(payload_bytes / SLOT_LEN);
    for index in 0..payload_bytes / SLOT_LEN {
        let start = HEADER_LEN + index * SLOT_LEN;
        let slot = &bytes[start..start + SLOT_LEN];
        let Some(used) = slot.iter().position(|byte| *byte == 0) else {
            return Err(syscap_error(format!(
                "`{source}` slot {index} is not NUL-terminated inside {SLOT_LEN} bytes"
            )));
        };
        if used == 0 {
            return Err(syscap_error(format!("`{source}` slot {index} is empty")));
        }
        let text = std::str::from_utf8(&slot[..used]).map_err(|error| {
            syscap_error(format!("`{source}` slot {index} is not UTF-8: {error}"))
        })?;
        syscap.push(format!("{NAME_PREFIX}{text}"));
    }
    Ok(Image {
        api_version,
        syscap,
    })
}

fn decode_answer(input: &Input, image: &Image, bytes: &[u8]) -> Answer {
    let count = image.syscap.len();
    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA_DECODE}");
    let _ = writeln!(
        text,
        "# input: {} ({} bytes, sha256 {}, rpcid-sc)",
        input.path.display(),
        bytes.len(),
        input.sha256
    );
    let _ = writeln!(text, "api_version: {}", image.api_version);
    let _ = writeln!(text, "syscap_type: {TYPE_APP_REQUEST} (app request)");
    let _ = writeln!(text, "syscap: {count}");
    for name in &image.syscap {
        let _ = writeln!(text, "  {name}");
    }
    let data = json!({
        "schema": SCHEMA_DECODE,
        "input": input_value(input),
        "api_version": image.api_version,
        "syscap_type": TYPE_APP_REQUEST,
        "payload_bytes": count * SLOT_LEN,
        "count": count,
        "syscap": image.syscap,
    });
    Answer { text, data }
}

/// `--syscap encode`: read a `{"api_version", "syscap": [...]}` document and write the image.
pub(crate) fn encode(path: &Path, out: Option<&Path>) -> Result<Answer, Error> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| syscap_error(format!("cannot read `{}`: {error}", path.display())))?;
    let document: Value = serde_json::from_str(&text)
        .map_err(|error| syscap_error(format!("`{}` is not JSON: {error}", path.display())))?;
    let image = encode_document(&document).map_err(|detail| {
        syscap_error(format!("`{}` cannot be encoded: {detail}", path.display()))
    })?;
    let out = out.ok_or_else(|| {
        syscap_error("`--syscap encode` needs `--out <FILE>` to name the image".to_string())
    })?;
    std::fs::write(out, &image)
        .map_err(|error| syscap_error(format!("cannot write `{}`: {error}", out.display())))?;
    let bytes = std::fs::read(path)
        .map_err(|error| syscap_error(format!("cannot read `{}`: {error}", path.display())))?;
    let input = input_of(path, &bytes, "syscap-json");
    let api_version = document
        .get("api_version")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let count = (image.len() - HEADER_LEN) / SLOT_LEN;
    let word = u16::from_le_bytes([image[0], image[1]]);
    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA_ENCODE}");
    let _ = writeln!(
        text,
        "# input: {} ({} bytes, sha256 {})",
        input.path.display(),
        input.bytes,
        input.sha256
    );
    let _ = writeln!(text, "encoded: {} ({} bytes)", out.display(), image.len());
    let _ = writeln!(text, "api_version: {api_version} (head word 0x{word:04x})");
    let _ = writeln!(text, "syscap: {count}");
    let data = json!({
        "schema": SCHEMA_ENCODE,
        "input": input_value(&input),
        "out": out.display().to_string(),
        "api_version": api_version,
        "head_word": format!("0x{word:04x}"),
        "count": count,
        "bytes": image.len() as u64,
    });
    Ok(Answer { text, data })
}

/// Turn one `{"api_version", "syscap"}` document into the image bytes.
fn encode_document(document: &Value) -> Result<Vec<u8>, String> {
    let api_version = document
        .get("api_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| String::from("`api_version` is missing or not a number"))?;
    let caps = document
        .get("syscap")
        .and_then(Value::as_array)
        .ok_or_else(|| String::from("`syscap` is missing or not an array"))?;
    let mut payloads: Vec<&[u8]> = Vec::with_capacity(caps.len());
    for (index, cap) in caps.iter().enumerate() {
        let name = cap
            .as_str()
            .ok_or_else(|| format!("`syscap[{index}]` is not a string"))?;
        let payload = name
            .strip_prefix(NAME_PREFIX)
            .ok_or_else(|| format!("syscap `{name}` does not start with `{NAME_PREFIX}`"))?;
        if payload.len() > SLOT_LEN {
            return Err(format!(
                "syscap `{name}` needs {} bytes after the prefix, the slot holds {SLOT_LEN}",
                payload.len()
            ));
        }
        payloads.push(payload.as_bytes());
    }
    let payload_bytes = payloads
        .len()
        .checked_mul(SLOT_LEN)
        .filter(|len| *len <= u16::MAX as usize)
        .ok_or_else(|| {
            format!(
                "the payload length is a u16, so at most {} syscaps fit",
                u16::MAX as usize / SLOT_LEN
            )
        })?;
    let word = ((api_version as u16).swap_bytes() & API_VALUE_MASK) | API_TYPE_BIT;
    let mut image = Vec::with_capacity(HEADER_LEN + payload_bytes);
    image.extend_from_slice(&word.to_le_bytes());
    image.extend_from_slice(&TYPE_APP_REQUEST.to_be_bytes());
    image.extend_from_slice(&(payload_bytes as u16).to_be_bytes());
    for payload in payloads {
        image.extend_from_slice(payload);
        image.resize(image.len() + SLOT_LEN - payload.len(), 0);
    }
    Ok(image)
}

/// `--syscap compare <left> --compare-with <right>`: `left` is the device PCID, `right` the app
/// RPCID. Reports every RPCID syscap the PCID does not carry, and whether the version gate holds.
pub(crate) fn compare(left: &Path, right: &Path) -> Result<Answer, Error> {
    let left_bytes = read(left)?;
    let right_bytes = read(right)?;
    compare_bodies(
        &left_bytes,
        &right_bytes,
        &left.display().to_string(),
        &right.display().to_string(),
        left,
        right,
    )
}

fn compare_bodies(
    left_bytes: &[u8],
    right_bytes: &[u8],
    left_name: &str,
    right_name: &str,
    left_path: &Path,
    right_path: &Path,
) -> Result<Answer, Error> {
    let left = parse(left_bytes, left_name)?;
    let right = parse(right_bytes, right_name)?;
    let carried: BTreeSet<&str> = left.syscap.iter().map(String::as_str).collect();
    let missing: Vec<&String> = right
        .syscap
        .iter()
        .filter(|name| !carried.contains(name.as_str()))
        .collect();
    let version_ok = left.api_version >= right.api_version;
    let satisfied = version_ok && missing.is_empty();
    let left_input = input_of(left_path, left_bytes, "rpcid-sc");
    let right_input = input_of(right_path, right_bytes, "rpcid-sc");
    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA_COMPARE}");
    let _ = writeln!(
        text,
        "pcid: {} (api_version {}, {} syscaps)",
        left_path.display(),
        left.api_version,
        left.syscap.len()
    );
    let _ = writeln!(
        text,
        "rpcid: {} (api_version {}, {} syscaps)",
        right_path.display(),
        right.api_version,
        right.syscap.len()
    );
    if version_ok {
        let _ = writeln!(
            text,
            "version: pcid {} >= rpcid {} (ok)",
            left.api_version, right.api_version
        );
    } else {
        let _ = writeln!(
            text,
            "version: pcid {} < rpcid {} (ERROR)",
            left.api_version, right.api_version
        );
    }
    let _ = writeln!(text, "satisfied: {}", yes_no(satisfied));
    let _ = writeln!(text, "missing: {}", missing.len());
    for name in &missing {
        let _ = writeln!(text, "  {name}");
    }
    let data = json!({
        "schema": SCHEMA_COMPARE,
        "pcid": {
            "input": input_value(&left_input),
            "api_version": left.api_version,
            "count": left.syscap.len(),
        },
        "rpcid": {
            "input": input_value(&right_input),
            "api_version": right.api_version,
            "count": right.syscap.len(),
        },
        "version_ok": version_ok,
        "satisfied": satisfied,
        "missing_count": missing.len(),
        "missing": missing,
    });
    Ok(Answer { text, data })
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The committed fixture pair: `rpcid.json` is the input, `rpcid.sc` the SDK encoder's output.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/rpcid")
            .join(name)
    }

    /// Hand-assembled image in the upstream layout, for the synthetic cases.
    fn image(api: u32, caps: &[&str]) -> Vec<u8> {
        let word = ((api as u16).swap_bytes() & API_VALUE_MASK) | API_TYPE_BIT;
        let mut out = Vec::new();
        out.extend_from_slice(&word.to_le_bytes());
        out.extend_from_slice(&TYPE_APP_REQUEST.to_be_bytes());
        out.extend_from_slice(&((caps.len() * SLOT_LEN) as u16).to_be_bytes());
        for cap in caps {
            let payload = cap.trim_start_matches(NAME_PREFIX).as_bytes();
            out.extend_from_slice(payload);
            out.resize(out.len() + SLOT_LEN - payload.len(), 0);
        }
        out
    }

    fn fixture_document() -> Value {
        let text = std::fs::read_to_string(fixture("rpcid.json")).expect("read fixture json");
        serde_json::from_str(&text).expect("parse fixture json")
    }

    #[test]
    fn the_stored_image_decodes_to_the_fixture_names() {
        let bytes = std::fs::read(fixture("rpcid.sc")).expect("read fixture image");
        let parsed = parse(&bytes, "fixtures/rpcid/rpcid.sc").expect("parse fixture image");
        let document = fixture_document();
        let expected: Vec<String> = document["syscap"]
            .as_array()
            .expect("syscap array")
            .iter()
            .map(|value| value.as_str().expect("name").to_string())
            .collect();
        assert_eq!(parsed.syscap, expected);
        // 60,000,020 truncates to its low 16 bits through the reference's byte-swapped head.
        assert_eq!(parsed.api_version, 34_580);
        assert_eq!(bytes.len(), HEADER_LEN + 206 * SLOT_LEN);
    }

    #[test]
    fn encoding_the_fixture_json_reproduces_the_stored_image() {
        let document = fixture_document();
        let got = encode_document(&document).expect("encode fixture");
        let want = std::fs::read(fixture("rpcid.sc")).expect("read fixture image");
        assert_eq!(
            got, want,
            "encoded image differs from the stored SDK output"
        );
    }

    #[test]
    fn a_short_head_is_refused() {
        let error = parse(&[0u8; 4], "short").expect_err("short image");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.SYSCAP");
        assert!(error.to_string().contains("below the"), "{error}");
    }

    #[test]
    fn a_missing_type_bit_is_refused() {
        let mut bytes = image(12, &["SystemCapability.Base"]);
        bytes[1] &= 0x7f; // clear apiVersionType (bit 15 of the little-endian head word)
        let error = parse(&bytes, "no-type").expect_err("type bit");
        assert!(error.to_string().contains("apiVersionType"), "{error}");
    }

    #[test]
    fn a_foreign_syscap_type_is_refused() {
        let mut bytes = image(12, &["SystemCapability.Base"]);
        bytes[2] = 0;
        bytes[3] = 9;
        let error = parse(&bytes, "bad-type").expect_err("syscap type");
        assert!(error.to_string().contains("syscap type 9"), "{error}");
    }

    #[test]
    fn a_truncated_payload_is_refused() {
        let mut bytes = image(12, &["SystemCapability.Base"]);
        bytes.truncate(HEADER_LEN + SLOT_LEN - 1);
        let error = parse(&bytes, "truncated").expect_err("truncated");
        assert!(error.to_string().contains("declares"), "{error}");
    }

    #[test]
    fn an_empty_slot_is_refused() {
        let mut bytes = image(12, &["SystemCapability.Base"]);
        bytes[HEADER_LEN] = 0;
        let error = parse(&bytes, "empty-slot").expect_err("empty slot");
        assert!(error.to_string().contains("slot 0 is empty"), "{error}");
    }

    #[test]
    fn an_unterminated_slot_is_refused() {
        let mut bytes = image(12, &["SystemCapability.Base"]);
        for byte in &mut bytes[HEADER_LEN..] {
            *byte = b'A';
        }
        let error = parse(&bytes, "full-slot").expect_err("unterminated");
        assert!(error.to_string().contains("NUL-terminated"), "{error}");
    }

    #[test]
    fn encode_refuses_a_name_without_the_prefix() {
        let document = json!({"api_version": 12, "syscap": ["ArkUI.Full"]});
        let error = encode_document(&document).expect_err("prefix");
        assert!(error.contains("SystemCapability."), "{error}");
    }

    #[test]
    fn encode_refuses_too_many_syscaps() {
        let names: Vec<String> = (0..=SLOT_LEN)
            .map(|index| format!("SystemCapability.X{index}"))
            .collect();
        let document = json!({"api_version": 12, "syscap": names});
        let error = encode_document(&document).expect_err("payload overflow");
        assert!(error.contains("u16"), "{error}");
    }

    #[test]
    fn compare_reports_a_missing_syscap_and_keeps_the_version_gate() {
        let pcid = image(20, &["SystemCapability.Base"]);
        let rpcid = image(
            12,
            &["SystemCapability.Base", "SystemCapability.ArkUI.Full"],
        );
        let answer = compare_bodies(
            &pcid,
            &rpcid,
            "pcid.sc",
            "rpcid.sc",
            Path::new("pcid.sc"),
            Path::new("rpcid.sc"),
        )
        .expect("compare");
        assert_eq!(answer.data["version_ok"], true);
        assert_eq!(answer.data["satisfied"], false);
        assert_eq!(answer.data["missing_count"], 1);
        assert_eq!(answer.data["missing"][0], "SystemCapability.ArkUI.Full");
        assert!(
            answer.text.contains("missing: 1"),
            "text form: {}",
            answer.text
        );
    }

    #[test]
    fn compare_refuses_a_pcid_below_the_rpcid_version() {
        let pcid = image(11, &["SystemCapability.Base"]);
        let rpcid = image(12, &["SystemCapability.Base"]);
        let answer = compare_bodies(
            &pcid,
            &rpcid,
            "pcid.sc",
            "rpcid.sc",
            Path::new("pcid.sc"),
            Path::new("rpcid.sc"),
        )
        .expect("compare");
        assert_eq!(answer.data["version_ok"], false);
        assert_eq!(answer.data["satisfied"], false);
        assert_eq!(answer.data["missing_count"], 0);
        assert!(answer.text.contains("(ERROR)"), "{}", answer.text);
    }

    #[test]
    fn a_satisfied_compare_says_so() {
        let pcid = image(12, &["SystemCapability.Base", "SystemCapability.X.Y"]);
        let rpcid = image(12, &["SystemCapability.Base"]);
        let answer = compare_bodies(
            &pcid,
            &rpcid,
            "pcid.sc",
            "rpcid.sc",
            Path::new("pcid.sc"),
            Path::new("rpcid.sc"),
        )
        .expect("compare");
        assert_eq!(answer.data["satisfied"], true);
        assert_eq!(answer.data["missing_count"], 0);
    }
}
