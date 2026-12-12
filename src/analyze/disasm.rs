//! `hvolt analyze <file.abc> --disasm`: a PANDA container disassembled to text.
//!
//! This is hvolt's own disassembler, not a wrapper around the SDK's `ark_disasm`: the ISA table
//! (`src/aim/backend/abc/isa_table.rs`, 332 encodings generated from `isa.yaml` 24.0.0.0) decides
//! each instruction's width and operand layout, [`AbcFile::class_items`] walks the class and
//! method tables, and `CodeItem::parse` reaches one body per `MethodTag::CODE`. No SDK process is
//! spawned and no file is written.
//!
//! `hvolt analyze <path> --disasm` prints one section per level, two spaces of indentation per
//! level:
//!
//! ```text
//! # hvolt.analyze.disasm/v1
//! # input: modules.abc (1234 bytes, sha256 ...)
//! # panda: 13.0.1.0  records 3  classes 12  methods 456  instructions 12000
//! .record &entry/src/main/ets/pages/Index&
//! .class Lentry/src/main/ets/pages/Index;  super=L...;  fields=2  methods=3
//!   .method constructor  vregs=4 args=3 code=9
//!     0000: mov v0, v6
//! ```
//!
//! Operand notation: registers `v<n>`; immediates as signed decimals; a jump appends
//! `-> 0x<target>`. An id operand resolves through the container's method/string/literal id
//! table ([`AbcFile::method_region_index`]): `string_id` becomes the quoted literal text,
//! `method_id` becomes `method:<Class>::<name>`, `literalarray_id` becomes `literal:[...]`. An id
//! that does not resolve is printed as `#string:<id>` / `method:#<id>` / `literal:#<id>` rather
//! than dropped.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use super::{abc_error, input_value, sha256_hex, Input};
use crate::aim::backend::abc::code::CodeItem;
use crate::aim::backend::abc::isa::Instruction;
use crate::aim::backend::abc::literal::{decode_tagged, LiteralValue};
use crate::aim::backend::abc::reader::AbcFile;
use crate::aim::backend::abc::string_table::{decode_mutf8, StringItem};
use crate::support::result::Error;

/// The payload version the JSON form carries in `data.schema`.
pub(crate) const SCHEMA: &str = "hvolt.analyze.disasm/v1";

/// How many values of one literal array the text form shows before `...`.
const MAX_LITERAL_ITEMS: usize = 8;

/// One disassembly: the text the summary prints and the same facts as a JSON payload.
#[derive(Debug)]
pub(crate) struct Disassembly {
    pub(crate) text: String,
    pub(crate) data: Value,
}

/// Disassemble every record, class and method body of `path`.
pub(crate) fn disassemble(path: &Path) -> Result<Disassembly, Error> {
    let bytes = std::fs::read(path)
        .map_err(|error| abc_error(format!("cannot read `{}`: {error}", path.display())))?;
    let file = AbcFile::parse(&bytes).map_err(|error| {
        abc_error(format!(
            "`{}` is not a readable ABC file: {error}",
            path.display()
        ))
    })?;
    let input = Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        format: "abc".to_string(),
    };
    let version = format!(
        "{}.{}.{}.{}",
        file.header.version.0[0],
        file.header.version.0[1],
        file.header.version.0[2],
        file.header.version.0[3]
    );

    let mut warnings = Vec::new();
    let classes = file.class_items().map_err(|error| {
        abc_error(format!(
            "`{}`: the class table cannot be parsed: {error}",
            path.display()
        ))
    })?;
    let records: Vec<String> = match file.records() {
        Ok(records) => records.into_iter().map(|record| record.name).collect(),
        Err(error) => {
            warnings.push(format!("the record table cannot be parsed: {error}"));
            Vec::new()
        }
    };

    // Every method item offset, so a `method_id` operand can name the item it points at.
    let mut method_at: BTreeMap<u32, (String, String)> = BTreeMap::new();
    for class in &classes {
        let class_name = class.name_str();
        for method in &class.methods {
            let name = file
                .name_at(method.name_off)
                .unwrap_or_else(|| format!("<method@{:#x}>", method.offset));
            method_at.insert(method.offset, (class_name.clone(), name));
        }
    }

    let mut body = String::new();
    let mut classes_json: Vec<Value> = Vec::with_capacity(classes.len());
    let mut methods = 0usize;
    let mut instructions = 0usize;
    let mut undecodable: Vec<String> = Vec::new();
    for class in &classes {
        let class_name = class.name_str();
        let super_name = file.name_at(class.super_class);
        let _ = writeln!(
            body,
            ".class {class_name}  super={}  fields={}  methods={}",
            super_name.as_deref().unwrap_or("-"),
            class.fields.len(),
            class.methods.len()
        );
        let mut methods_json: Vec<Value> = Vec::with_capacity(class.methods.len());
        for method in &class.methods {
            let (_, method_name) = method_at
                .get(&method.offset)
                .cloned()
                .unwrap_or_else(|| (class_name.clone(), String::from("<unnamed>")));
            let Some(code_off) = method.code_off else {
                // A declaration or abstract method carries no body: named, not disassembled.
                let _ = writeln!(body, "  .method {method_name}  (no code)");
                methods_json.push(json!({
                    "name": method_name,
                    "offset": method.offset,
                    "code_offset": Value::Null,
                    "code_size": Value::Null,
                    "vregs": Value::Null,
                    "args": Value::Null,
                    "instruction_count": 0,
                    "instructions": Vec::<String>::new(),
                }));
                continue;
            };
            methods += 1;
            match CodeItem::parse(file.buf, code_off as usize) {
                Ok(parsed) => {
                    let code_size = parsed.item.code_size();
                    match parsed.item.decode() {
                        Ok(decoded) => {
                            instructions += decoded.len();
                            let lines: Vec<String> = decoded
                                .iter()
                                .map(|instruction| {
                                    render_instruction(&file, &method_at, instruction)
                                })
                                .collect();
                            let _ = writeln!(
                                body,
                                "  .method {method_name}  vregs={} args={} code={code_size}",
                                parsed.item.num_vregs, parsed.item.num_args
                            );
                            for (index, decoded_instruction) in decoded.iter().enumerate() {
                                let offset = decoded_instruction.pc;
                                let _ = writeln!(
                                    body,
                                    "    {offset:04x}: {}",
                                    lines.get(index).map(String::as_str).unwrap_or("")
                                );
                            }
                            methods_json.push(json!({
                                "name": method_name,
                                "offset": method.offset,
                                "code_offset": code_off,
                                "code_size": code_size,
                                "vregs": parsed.item.num_vregs,
                                "args": parsed.item.num_args,
                                "instruction_count": lines.len(),
                                "instructions": lines,
                            }));
                        }
                        Err(error) => {
                            let detail = format!("{class_name}::{method_name}: {error}");
                            undecodable.push(detail);
                            let _ =
                                writeln!(body, "  .method {method_name}  (undecodable: {error})");
                            methods_json.push(json!({
                                "name": method_name,
                                "offset": method.offset,
                                "code_offset": code_off,
                                "code_size": code_size,
                                "vregs": parsed.item.num_vregs,
                                "args": parsed.item.num_args,
                                "instruction_count": 0,
                                "instructions": Vec::<String>::new(),
                                "undecodable": error.to_string(),
                            }));
                        }
                    }
                }
                Err(error) => {
                    let detail = format!("{class_name}::{method_name}: {error}");
                    undecodable.push(detail);
                    let _ = writeln!(body, "  .method {method_name}  (unreadable code item)");
                    methods_json.push(json!({
                        "name": method_name,
                        "offset": method.offset,
                        "code_offset": code_off,
                        "code_size": Value::Null,
                        "vregs": Value::Null,
                        "args": Value::Null,
                        "instruction_count": 0,
                        "instructions": Vec::<String>::new(),
                        "unreadable": true,
                    }));
                }
            }
        }
        classes_json.push(json!({
            "name": class_name,
            "offset": class.offset,
            "super": super_name,
            "access_flags": class.access_flags,
            "fields": class.fields.len(),
            "methods": methods_json,
        }));
    }

    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA}");
    let _ = writeln!(
        text,
        "# input: {} ({} bytes, sha256 {})",
        input.path.display(),
        input.bytes,
        input.sha256
    );
    let _ = writeln!(
        text,
        "# panda: {version}  records {}  classes {}  methods {methods}  instructions {instructions}",
        records.len(),
        classes.len()
    );
    for warning in &warnings {
        let _ = writeln!(text, "# warning: {warning}");
    }
    for record in &records {
        let _ = writeln!(text, ".record {record}");
    }
    text.push_str(&body);

    let data = json!({
        "schema": SCHEMA,
        "input": input_value(&input),
        "panda": {
            "version": version,
            "records": records.len(),
            "classes": classes.len(),
            "methods": methods,
            "instructions": instructions,
        },
        "records": records,
        "classes": classes_json,
        "undecodable": undecodable,
        "warnings": warnings,
    });
    Ok(Disassembly { text, data })
}

/// One instruction, with its id operands resolved to names.
fn render_instruction(
    file: &AbcFile<'_>,
    method_at: &BTreeMap<u32, (String, String)>,
    instruction: &Instruction,
) -> String {
    let spec = instruction.spec();
    let mut text = String::from(spec.mnemonic);
    for (index, operand) in spec.operands.iter().enumerate() {
        let Some(value) = instruction.operands.get(index) else {
            continue;
        };
        text.push_str(if index == 0 { " " } else { ", " });
        match operand.name {
            "v" => {
                let _ = write!(text, "v{value}");
            }
            "string_id" => text.push_str(&string_operand(file, *value)),
            "method_id" => text.push_str(&method_operand(file, method_at, *value)),
            "literalarray_id" => text.push_str(&literal_operand(file, method_at, *value)),
            name if name.starts_with("imm") => {
                let _ = write!(text, "{}", sign_extend(*value, operand.bits));
            }
            name => {
                let _ = write!(text, "{name}={value:#x}");
            }
        }
    }
    if instruction.is_jump() {
        if let Some(target) = instruction.jump_target() {
            let _ = write!(text, " -> {target:#06x}");
        }
    }
    text
}

/// The item offset an id operand names, or `None` when the id is outside the table.
fn entity_offset(file: &AbcFile<'_>, id: u64) -> Option<u32> {
    usize::try_from(id)
        .ok()
        .and_then(|index| file.method_region_index.get(index).copied())
}

fn string_operand(file: &AbcFile<'_>, id: u64) -> String {
    let text = entity_offset(file, id).and_then(|offset| {
        let (item, _) = StringItem::parse(file.buf, offset as usize).ok()?;
        decode_mutf8(&item.data).ok()
    });
    match text {
        Some(text) => quote(&text),
        None => format!("#string:{id}"),
    }
}

fn method_operand(
    file: &AbcFile<'_>,
    method_at: &BTreeMap<u32, (String, String)>,
    id: u64,
) -> String {
    match entity_offset(file, id) {
        Some(offset) => match method_at.get(&offset) {
            Some((class, name)) => format!("method:{class}::{name}"),
            None => format!("method:{offset:#x}"),
        },
        None => format!("method:#{id}"),
    }
}

fn literal_operand(
    file: &AbcFile<'_>,
    method_at: &BTreeMap<u32, (String, String)>,
    id: u64,
) -> String {
    let Some(offset) = entity_offset(file, id) else {
        return format!("literal:#{id}");
    };
    let name_at = |offset: u32| file.name_at(offset);
    let method_name = |offset: u32| {
        method_at
            .get(&offset)
            .map(|(_, name)| name.clone())
            .or_else(|| file.method_name_at(offset))
    };
    match decode_tagged(file.buf, offset as usize, &name_at, &method_name) {
        Ok((array, _)) => {
            let mut values: Vec<String> = array
                .values
                .iter()
                .take(MAX_LITERAL_ITEMS)
                .map(render_literal)
                .collect();
            if array.values.len() > MAX_LITERAL_ITEMS {
                values.push(String::from("..."));
            }
            format!("literal:[{}]", values.join(", "))
        }
        Err(_) => format!("literal:{offset:#x}"),
    }
}

fn render_literal(value: &LiteralValue) -> String {
    match value {
        LiteralValue::Integer(value) => value.to_string(),
        LiteralValue::Str(text) => quote(text),
        LiteralValue::Method(name) => format!("method:{name}"),
        LiteralValue::MethodAffiliate(value) => format!("#{value}"),
        LiteralValue::Bool(value) => value.to_string(),
        LiteralValue::Double(bits) => format!("f64:{}", f64::from_bits(*bits)),
        LiteralValue::Null => String::from("null"),
        LiteralValue::LiteralArrayRef(index) => format!("lit:{index}"),
    }
}

/// A quoted, escaped literal: the text form of a `STRING` operand.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", character as u32);
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

/// Sign-extend an operand field from its declared width.
fn sign_extend(value: u64, bits: u8) -> i64 {
    if bits == 0 || bits >= 64 {
        return value as i64;
    }
    let shift = 64 - u32::from(bits);
    ((value << shift) as i64) >> shift
}
#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::aim::backend::abc::id_table::{IdPatch, IdRef};
    use crate::aim::backend::abc::writer::{
        write_program, SkeletonClass, SkeletonCode, SkeletonMethod, SkeletonProgram,
    };

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("analyze-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn file(&self, name: &str, body: &[u8]) -> PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, body).expect("fixture");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// Constructor prologue of a real fixture class: mov v0, v6 / mov v1, v7 / lda v0 /
    /// sta v5 / return (`writer.rs`'s `prologue()` test helper).
    const PROLOGUE: [u8; 9] = [0x44, 0x60, 0x44, 0x71, 0x60, 0x00, 0x61, 0x05, 0x64];

    fn abc_with(instructions: Vec<u8>, patches: Vec<IdPatch>) -> Vec<u8> {
        let code = SkeletonCode::new(4, 3, instructions).with_id_patches(patches);
        let mut class = SkeletonClass::new("Lentry/src/main/ets/pages/Index;");
        class.push_method(SkeletonMethod::new("run", 0).with_code(code));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        write_program(&program).expect("write abc")
    }

    #[test]
    fn a_tiny_abc_disassembles_its_class_and_method() {
        let scratch = Scratch::new("disasm-tiny");
        let path = scratch.file("modules.abc", &abc_with(PROLOGUE.to_vec(), Vec::new()));
        let disassembly = disassemble(&path).expect("disasm");
        let text = &disassembly.text;
        assert!(text.starts_with("# hvolt.analyze.disasm/v1"));
        assert!(text.contains("# input: "), "{text}");
        assert!(
            text.contains(".class Lentry/src/main/ets/pages/Index;"),
            "{text}"
        );
        assert!(
            text.contains(".method run  vregs=4 args=3 code=9"),
            "{text}"
        );
        assert!(text.contains("0000: mov v0, v6"), "{text}");
        assert!(text.contains("0004: lda v0"), "{text}");
        assert!(text.contains("0008: return"), "{text}");
        let panda = &disassembly.data["panda"];
        assert_eq!(disassembly.data["schema"], SCHEMA);
        assert_eq!(panda["classes"], 1);
        assert_eq!(panda["methods"], 1);
        assert_eq!(panda["instructions"], 5);
        let method = &disassembly.data["classes"][0]["methods"][0];
        assert_eq!(method["name"], "run");
        assert_eq!(method["vregs"], 4);
        assert_eq!(method["args"], 3);
        assert_eq!(method["code_size"], 9);
        assert_eq!(method["instruction_count"], 5);
        assert_eq!(method["instructions"][0], "mov v0, v6");
    }

    #[test]
    fn a_string_operand_resolves_to_its_text() {
        let scratch = Scratch::new("disasm-string");
        // `lda.str <u16 string_id>`, `return`: one id operand patched at byte 1.
        let code = vec![0x3E, 0x00, 0x00, 0x64];
        let patches = vec![IdPatch::new(1, IdRef::Text(String::from("hello")))];
        let path = scratch.file("modules.abc", &abc_with(code, patches));
        let disassembly = disassemble(&path).expect("disasm");
        assert!(
            disassembly.text.contains("0000: lda.str \"hello\""),
            "{}",
            disassembly.text
        );
        assert_eq!(
            disassembly.data["classes"][0]["methods"][0]["instructions"][0],
            "lda.str \"hello\""
        );
    }

    #[test]
    fn a_method_operand_resolves_to_the_class_and_name() {
        let scratch = Scratch::new("disasm-method");
        let mut class = SkeletonClass::new("Lcaller;");
        class.push_method(SkeletonMethod::new("callee", 0));
        // `definefunc <imm8>, <method_id u16>, <imm8>` (`0x33`, five bytes: the id sits at
        // bytes 2..4), then `return`: one method-id operand patched at byte 2.
        let code = SkeletonCode::new(4, 3, vec![0x33, 0x00, 0x00, 0x00, 0x00, 0x64])
            .with_id_patches(vec![IdPatch::new(2, IdRef::Method(String::from("callee")))]);
        class.push_method(SkeletonMethod::new("caller", 0).with_code(code));
        let mut program = SkeletonProgram::new();
        program.push_class(class);
        let path = scratch.file("modules.abc", &write_program(&program).expect("write abc"));
        let disassembly = disassemble(&path).expect("disasm");
        assert!(
            disassembly.text.contains("method:Lcaller;::callee"),
            "{}",
            disassembly.text
        );
    }

    #[test]
    fn a_body_with_broken_bytecode_is_reported_not_dropped() {
        let scratch = Scratch::new("disasm-broken");
        // A valid body, then one opcode byte turned into `ldai` (five bytes, two present):
        // the walk cannot end on `code_size`, so the method is undecodable.
        let mut bytes = abc_with(vec![0x60, 0x07, 0x64], Vec::new());
        let needle = [0x60, 0x07, 0x64];
        let at = bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .expect("instruction sequence in the fixture");
        bytes[at] = 0x62;
        let path = scratch.file("modules.abc", &bytes);
        let disassembly = disassemble(&path).expect("disasm");
        assert_eq!(disassembly.data["panda"]["instructions"], 0);
        let undecodable = disassembly.data["undecodable"]
            .as_array()
            .expect("undecodable list");
        assert_eq!(undecodable.len(), 1);
        assert!(
            undecodable[0]
                .as_str()
                .unwrap_or_default()
                .contains("Lentry/src/main/ets/pages/Index;::run"),
            "{undecodable:?}"
        );
        assert!(
            disassembly.text.contains("(undecodable:"),
            "{}",
            disassembly.text
        );
    }

    #[test]
    fn a_non_panda_file_is_an_abc_error() {
        let scratch = Scratch::new("disasm-not-abc");
        let path = scratch.file("modules.abc", b"not a panda container");
        let error = disassemble(&path).expect_err("non-abc");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ABC");
        assert!(
            error.to_string().contains("not a readable ABC file"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_file_is_an_abc_error_too() {
        let scratch = Scratch::new("disasm-missing");
        let error = disassemble(&scratch.path.join("absent.abc")).expect_err("missing");
        assert_eq!(error.diagnostic().code().as_str(), "ANALYZE.ABC");
    }
}
