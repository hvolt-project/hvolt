
/// Verification entry for the es2abc retirement batch: build one whole `modules.abc` per
/// fixture from the fixture's own project sources through the same staging the codegen
/// reading uses, write it under `HVOLT_RETIRE_OUT`, and reconcile it with the reference
/// whole file. This is a temporary measurement entry; it changes no lowering logic.
///
/// The input is the product's own build: each reference-set fixture is copied to a private
/// directory and built there with `<HVOLT_BIN> build`, and the whole `modules.abc` it writes is
/// compared with the harvested reference. Since task-278 (6c-2) the build writes no staged tree
/// beside a fixture, and since D11-6c-1b the writer takes AIM from the staging instead of staged
/// text, so a text-level reproduction of production would not be the current path: running the
/// product is.
mod retire_verify {
    use super::*;
    use crate::aim::backend::abc::code::CodeItem;
    use crate::aim::backend::abc::header::Header;
    use crate::aim::backend::abc::reader::{ClassItem, RawFieldValue, RecordInfo};
    use crate::aim::backend::abc::id_table::IdKind;
    use crate::aim::backend::abc::literal::{
        decode_module_record, TAG_BOOL, TAG_DOUBLE, TAG_INTEGER, TAG_LITERAL_ARRAY, TAG_METHOD,
        TAG_METHOD_AFFILIATE, TAG_NULL_VALUE, TAG_STRING, TAG_VALUE,
    };
    use crate::aim::backend::abc::leb128::read_uleb128;
    use crate::aim::backend::abc::string_table::{decode_mutf8, StringItem};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn esc(text: &str) -> String {
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    }

    fn jlist(items: &[String]) -> String {
        let body: Vec<String> = items.iter().map(|s| format!("\"{}\"", esc(s))).collect();
        format!("[{}]", body.join(","))
    }

    /// One line describing where two ordered lists first differ.
    fn first_diff_detail(ours: &[String], theirs: &[String]) -> String {
        for (index, (a, b)) in ours.iter().zip(theirs.iter()).enumerate() {
            if a != b {
                return format!("@{index} ours={a} ref={b}");
            }
        }
        format!("len ours={} ref={}", ours.len(), theirs.len())
    }

    fn header_pairs(header: &Header) -> Vec<(&'static str, u32)> {
        vec![
            ("version", u32::from_le_bytes(header.version.0)),
            ("file_size", header.file_size),
            ("foreign_off", header.foreign_off),
            ("foreign_size", header.foreign_size),
            ("num_classes", header.num_classes),
            ("class_idx_off", header.class_idx_off),
            ("num_lnps", header.num_lnps),
            ("lnp_idx_off", header.lnp_idx_off),
            ("num_literalarrays", header.num_literalarrays),
            ("literalarray_idx_off", header.literalarray_idx_off),
            ("num_indexes", header.num_indexes),
            ("index_section_off", header.index_section_off),
        ]
    }

    fn region_pairs(file: &AbcFile<'_>) -> Vec<(&'static str, u32)> {
        vec![
            ("start_off", file.region.start_off),
            ("end_off", file.region.end_off),
            ("class_idx_size", file.region.class_idx_size),
            ("class_idx_off", file.region.class_idx_off),
            ("method_idx_size", file.region.method_idx_size),
            ("method_idx_off", file.region.method_idx_off),
            ("field_idx_size", file.region.field_idx_size),
            ("field_idx_off", file.region.field_idx_off),
            ("proto_idx_size", file.region.proto_idx_size),
            ("proto_idx_off", file.region.proto_idx_off),
        ]
    }

    fn diff_pairs(a: &[(&'static str, u32)], b: &[(&'static str, u32)]) -> Vec<String> {
        let mut out = Vec::new();
        for ((name, ours), (_, theirs)) in a.iter().zip(b.iter()) {
            if ours != theirs {
                out.push(format!("{name}:{ours}!={theirs}"));
            }
        }
        out
    }

    fn field_sig(file: &AbcFile<'_>, item: &ClassItem) -> Vec<String> {
        item.fields
            .iter()
            .map(|field| {
                let value = match field.value() {
                    Some(RawFieldValue::Int(v)) => format!("i{v}"),
                    Some(RawFieldValue::Id { tag, .. }) => format!("id{tag}"),
                    None => String::from("none"),
                };
                format!(
                    "{}:{}:{}:{}",
                    file.name_at(field.name_off).unwrap_or_default(),
                    field.type_idx,
                    field.access_flags,
                    value
                )
            })
            .collect()
    }

    fn method_sig(file: &AbcFile<'_>, item: &ClassItem) -> Vec<String> {
        item.methods
            .iter()
            .map(|method| {
                format!(
                    "{}:{}:{}",
                    file.name_at(method.name_off).unwrap_or_default(),
                    method.access_flags,
                    method.has_code()
                )
            })
            .collect()
    }

    fn bodies(file: &AbcFile<'_>, item: &ClassItem) -> BTreeMap<String, CodeItem> {
        let mut out = BTreeMap::new();
        for method in &item.methods {
            let Some(off) = method.code_off else { continue };
            let Some(name) = file.name_at(method.name_off) else {
                continue;
            };
            if let Ok(parsed) = CodeItem::parse(file.buf, off as usize) {
                out.insert(name, parsed.item);
            }
        }
        out
    }

    fn record_map(file: &AbcFile<'_>) -> BTreeMap<String, RecordInfo> {
        file.records()
            .unwrap_or_default()
            .into_iter()
            .map(|record| (record.name.clone(), record))
            .collect()
    }

    fn record_flags(record: &RecordInfo) -> Vec<Option<i64>> {
        ["pkgName", "isCommonjs", "hasTopLevelAwait", "isSharedModule"]
            .iter()
            .map(|name| record.int_value(name))
            .collect()
    }

    fn bucket_ranges(file: &AbcFile<'_>) -> Vec<(usize, usize, &'static str)> {
        let mut ranges = Vec::new();
        for item in file.class_items().unwrap_or_default() {
            let start = item.offset as usize;
            ranges.push((start, item.end.max(start), "class-item"));
            for method in &item.methods {
                if let Some(off) = method.code_off {
                    if let Ok(parsed) = CodeItem::parse(file.buf, off as usize) {
                        ranges.push((parsed.offset, parsed.end.max(parsed.offset), "method-body"));
                    }
                }
            }
        }
        for record in file.records().unwrap_or_default() {
            let Some(end) = record.module_record_end else {
                continue;
            };
            let start = record
                .fields
                .iter()
                .find(|(name, _)| name == "moduleRecordIdx")
                .and_then(|(_, field)| match field.value() {
                    Some(RawFieldValue::Id { offset, .. }) => Some(offset as usize),
                    _ => None,
                });
            if let Some(start) = start {
                ranges.push((start, end.max(start), "module-record"));
            }
        }
        ranges.sort();
        ranges
    }

    fn diff_buckets(
        ours: &[u8],
        theirs: &[u8],
        index_start: usize,
        data_start: usize,
        ranges: &[(usize, usize, &'static str)],
    ) -> BTreeMap<&'static str, usize> {
        let mut buckets: BTreeMap<&'static str, usize> = BTreeMap::new();
        let len = ours.len().max(theirs.len());
        let mut at = 0;
        while at < len {
            if ours.get(at).copied() == theirs.get(at).copied() {
                at += 1;
                continue;
            }
            let start = at;
            while at < len && ours.get(at).copied() != theirs.get(at).copied() {
                at += 1;
            }
            let key = if start < 8 {
                "header-magic"
            } else if start < 12 {
                "header-checksum"
            } else if start < index_start {
                "header"
            } else if start < data_start {
                "index-table"
            } else {
                ranges
                    .iter()
                    .rev()
                    .find(|(from, to, _)| start >= *from && start < *to)
                    .map(|(_, _, label)| *label)
                    .unwrap_or("data-other")
            };
            *buckets.entry(key).or_default() += 1;
        }
        buckets
    }

    fn abbreviate(items: &[String]) -> String {
        let sample: Vec<String> = items.iter().take(4).cloned().collect();
        let mut text = sample.join(" | ");
        if text.len() > 240 {
            text.truncate(240);
        }
        if items.len() > 4 {
            text.push_str(&format!(" …(+{})", items.len() - 4));
        }
        text
    }

    // ---- runtime-critical projection (debug-exempt whole-identical criterion) ----
    //
    // GOAL.md §3 design ruling ② (2026-12-04 user grill-me): the es2abc retirement verdict
    // compares only runtime-critical bytes = record name (addressing) / instructions (Code
    // region execution) / structure (class layout, method table, record loading) / SOURCE_LANG
    // (module language). Debug carriers are exempt in full: the class SOURCE_FILE tag 0x07,
    // the method DEBUG_INFO tag 0x05, the LNPS region (header num_lnps/lnp_idx_off plus the
    // LineNumberProgram bytes), and local-variable debug names (strings reachable only through
    // those carriers). The bc version header is reported separately (version_equal /
    // strict_identical): per the task-211 user ruling it is runtime-critical and non-exemptible,
    // but its alignment fix lives in task-211 (config.rs target_api), so this gauge surfaces it
    // as its own residual and never silently folds it into the four-item runtime verdict.
    //
    // Forward: each file is parsed independently per abc-format/file/ABC-FORMAT.md (§2 header,
    // §4 indexes, §5 class/field/method tags, §6 strings, §7 code) and projected to canonical
    // content bytes. Every absolute offset is resolved to the content it names, so the layout
    // shifts caused by debug carriers cannot pollute the comparison. No rule is inferred from
    // the reference; the reference is only the other side of the acceptance comparison.

    fn put_u8(out: &mut Vec<u8>, v: u8) {
        out.push(v);
    }
    fn put_u16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn put_u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn put_u64(out: &mut Vec<u8>, v: u64) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn put_i64(out: &mut Vec<u8>, v: i64) {
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn put_str(out: &mut Vec<u8>, s: &str) {
        put_u32(out, s.len() as u32);
        out.extend_from_slice(s.as_bytes());
    }
    fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
        put_u32(out, b.len() as u32);
        out.extend_from_slice(b);
    }

    fn p_u16_at(buf: &[u8], off: usize) -> Result<u16, String> {
        buf.get(off..off + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or_else(|| format!("truncated u16 @{off}"))
    }
    fn p_u32_at(buf: &[u8], off: usize) -> Result<u32, String> {
        buf.get(off..off + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| format!("truncated u32 @{off}"))
    }

    /// A ClassRegionIndex entry resolved to content: a primitive type code, or the descriptor
    /// of the class/foreign-class the offset names (ABC-FORMAT.md §4.3).
    fn class_entry_name(file: &AbcFile<'_>, entry: u32) -> Result<String, String> {
        if entry <= 0x0E {
            Ok(format!("prim:{entry}"))
        } else {
            file.name_at(entry)
                .ok_or_else(|| format!("class name unresolved @{entry}"))
        }
    }
    fn type_idx_name(file: &AbcFile<'_>, idx: u16) -> Result<String, String> {
        let entry = *file
            .class_region_index
            .get(idx as usize)
            .ok_or_else(|| format!("class region index {idx} out of range"))?;
        class_entry_name(file, entry)
    }
    /// A Method/ForeignMethod item resolved to (declaring class descriptor, method name).
    fn method_identity(file: &AbcFile<'_>, off: u32) -> Result<(String, String), String> {
        let buf = file.buf;
        let pos = off as usize;
        let class_idx = p_u16_at(buf, pos)?;
        let name_off = p_u32_at(buf, pos + 4)?;
        let class_name = type_idx_name(file, class_idx)?;
        let method_name = file
            .name_at(name_off)
            .ok_or_else(|| format!("method name unresolved @{name_off}"))?;
        Ok((class_name, method_name))
    }

    /// A tagged LiteralArray projected to canonical content, nested arrays resolved
    /// (ABC-FORMAT.md §6, literal.rs tag set). Debug strings never enter: only the strings a
    /// runtime carrier names are resolved.
    fn proj_literal(file: &AbcFile<'_>, off: u32, depth: u32) -> Result<Vec<u8>, String> {
        if depth > 32 {
            return Err(format!("literal nesting too deep @{off}"));
        }
        let buf = file.buf;
        let count = p_u32_at(buf, off as usize)?;
        if count % 2 != 0 {
            return Err(format!("literal count odd @{off}"));
        }
        let n = count / 2;
        let mut out = Vec::new();
        put_u32(&mut out, n);
        let mut pos = off as usize + 4;
        for _ in 0..n {
            let tag = *buf
                .get(pos)
                .ok_or_else(|| format!("truncated literal tag @{pos}"))?;
            pos += 1;
            put_u8(&mut out, tag);
            match tag {
                TAG_VALUE | TAG_BOOL | TAG_NULL_VALUE => {
                    let v = *buf
                        .get(pos)
                        .ok_or_else(|| format!("truncated literal byte @{pos}"))?;
                    pos += 1;
                    put_u8(&mut out, v);
                }
                TAG_INTEGER => {
                    let v = p_u32_at(buf, pos)?;
                    pos += 4;
                    put_u32(&mut out, v);
                }
                TAG_DOUBLE => {
                    let v = buf
                        .get(pos..pos + 8)
                        .map(|s| u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
                        .ok_or_else(|| format!("truncated double @{pos}"))?;
                    pos += 8;
                    put_u64(&mut out, v);
                }
                TAG_STRING => {
                    let o = p_u32_at(buf, pos)?;
                    pos += 4;
                    let s = file
                        .name_at(o)
                        .ok_or_else(|| format!("literal string unresolved @{o}"))?;
                    put_str(&mut out, &s);
                }
                TAG_METHOD => {
                    let o = p_u32_at(buf, pos)?;
                    pos += 4;
                    let (c, m) = method_identity(file, o)?;
                    put_str(&mut out, &c);
                    put_str(&mut out, &m);
                }
                TAG_METHOD_AFFILIATE => {
                    let v = p_u16_at(buf, pos)?;
                    pos += 2;
                    put_u16(&mut out, v);
                }
                TAG_LITERAL_ARRAY => {
                    let o = p_u32_at(buf, pos)?;
                    pos += 4;
                    let nested = proj_literal(file, o, depth + 1)?;
                    put_bytes(&mut out, &nested);
                }
                _ => return Err(format!("unknown literal tag {tag:#x} @{pos}")),
            }
        }
        Ok(out)
    }

    /// The tagless module record projected to canonical content (record loading).
    fn proj_module_record(file: &AbcFile<'_>, off: u32) -> Result<Vec<u8>, String> {
        let name_at = |o: u32| file.name_at(o);
        let (rec, _end) = decode_module_record(file.buf, off as usize, &name_at)
            .map_err(|e| format!("module record @{off}: {e:?}"))?;
        let mut out = Vec::new();
        put_u32(&mut out, rec.requests.len() as u32);
        for r in &rec.requests {
            put_str(&mut out, r);
        }
        put_u32(&mut out, rec.regular.len() as u32);
        for (a, b, c) in &rec.regular {
            put_str(&mut out, a);
            put_str(&mut out, b);
            put_u16(&mut out, *c);
        }
        put_u32(&mut out, rec.namespace.len() as u32);
        for (a, b) in &rec.namespace {
            put_str(&mut out, a);
            put_u16(&mut out, *b);
        }
        put_u32(&mut out, rec.local_exports.len() as u32);
        for (a, b) in &rec.local_exports {
            put_str(&mut out, a);
            put_str(&mut out, b);
        }
        put_u32(&mut out, rec.indirect_exports.len() as u32);
        for (a, b, c) in &rec.indirect_exports {
            put_str(&mut out, a);
            put_str(&mut out, b);
            put_u16(&mut out, *c);
        }
        put_u32(&mut out, rec.star_exports.len() as u32);
        for a in &rec.star_exports {
            put_u16(&mut out, *a);
        }
        Ok(out)
    }

    /// An Annotation item projected to canonical content (file_format.md Annotation /
    /// AnnotationElement / Value). 32-bit element values are inline; every other type resolves
    /// the Value item it names. A type this gauge has not implemented fails the projection
    /// honestly rather than silently exempting content.
    fn proj_annotation(file: &AbcFile<'_>, off: u32, depth: u32, normalize_slot: bool) -> Result<Vec<u8>, String> {
        if depth > 16 {
            return Err(format!("annotation nesting too deep @{off}"));
        }
        let buf = file.buf;
        let mut pos = off as usize;
        let class_idx = p_u16_at(buf, pos)?;
        pos += 2;
        let count = p_u16_at(buf, pos)?;
        pos += 2;
        let mut elements = Vec::new();
        for _ in 0..count {
            let name_off = p_u32_at(buf, pos)?;
            let value = p_u32_at(buf, pos + 4)?;
            pos += 8;
            elements.push((name_off, value));
        }
        let mut types = Vec::new();
        for _ in 0..count {
            let t = *buf
                .get(pos)
                .ok_or_else(|| format!("truncated annotation type @{pos}"))?;
            pos += 1;
            types.push(t);
        }
        let mut out = Vec::new();
        let ann_class = type_idx_name(file, class_idx)?;
        put_str(&mut out, &ann_class);
        put_u16(&mut out, count);
        for (i, (name_off, value)) in elements.iter().enumerate() {
            let name = file
                .name_at(*name_off)
                .ok_or_else(|| format!("annotation element name unresolved @{name_off}"))?;
            put_str(&mut out, &name);
            let t = types[i];
            put_u8(&mut out, t);
            let vo = *value as usize;
            match t {
                b'6' | b'7' | b'A' => {
                    if normalize_slot && ann_class == "L_ESSlotNumberAnnotation;" && name == "SlotNumber" {
                        put_u32(&mut out, 0);
                    } else {
                        put_u32(&mut out, *value);
                    }
                }
                b'1' | b'2' | b'3' => {
                    let b = *buf.get(vo).ok_or_else(|| format!("truncated byte value @{vo}"))?;
                    put_u8(&mut out, b);
                }
                b'4' | b'5' => {
                    let v = p_u16_at(buf, vo)?;
                    put_u16(&mut out, v);
                }
                b'8' | b'9' | b'B' => {
                    let b = buf
                        .get(vo..vo + 8)
                        .ok_or_else(|| format!("truncated 64-bit value @{vo}"))?;
                    put_bytes(&mut out, b);
                }
                b'C' => {
                    let so = p_u32_at(buf, vo)?;
                    let s = file
                        .name_at(so)
                        .ok_or_else(|| format!("annotation string unresolved @{so}"))?;
                    put_str(&mut out, &s);
                }
                b'D' => {
                    let co = p_u32_at(buf, vo)?;
                    let s = file
                        .name_at(co)
                        .ok_or_else(|| format!("annotation class unresolved @{co}"))?;
                    put_str(&mut out, &s);
                }
                b'E' => {
                    let mo = p_u32_at(buf, vo)?;
                    let (c, m) = method_identity(file, mo)?;
                    put_str(&mut out, &c);
                    put_str(&mut out, &m);
                }
                b'F' => {
                    let no = p_u32_at(buf, vo + 4)?;
                    let s = file
                        .name_at(no)
                        .ok_or_else(|| format!("annotation enum field unresolved @{no}"))?;
                    put_str(&mut out, &s);
                }
                b'G' => {
                    let ao = p_u32_at(buf, vo)?;
                    let n = proj_annotation(file, ao, depth + 1, false)?;
                    put_bytes(&mut out, &n);
                }
                b'K'..=b'Z' => {
                    let n = proj_literal(file, *value, depth + 1)?;
                    put_bytes(&mut out, &n);
                }
                b'*' => put_u32(&mut out, 0),
                _ => {
                    return Err(format!(
                        "annotation element type {t:#x} not implemented @{off}"
                    ))
                }
            }
        }
        Ok(out)
    }

    /// ParamAnnotations (method tags 0x04/0x07): count, then per-parameter AnnotationArray.
    fn proj_param_annotations(file: &AbcFile<'_>, off: u32) -> Result<Vec<u8>, String> {
        let buf = file.buf;
        let mut pos = off as usize;
        let count = p_u32_at(buf, pos)?;
        pos += 4;
        let mut out = Vec::new();
        put_u32(&mut out, count);
        for _ in 0..count {
            let n = p_u32_at(buf, pos)?;
            pos += 4;
            put_u32(&mut out, n);
            for _ in 0..n {
                let o = p_u32_at(buf, pos)?;
                pos += 4;
                let a = proj_annotation(file, o, 0, false)?;
                put_bytes(&mut out, &a);
            }
        }
        Ok(out)
    }

    /// The entity-id table (RegionHeader method_idx_*) carries Method/String/LiteralArray items
    /// referenced by bytecode; the file does not store the kind, the operand's declared type
    /// decides it (id_table.rs). Collect index -> kind from every decoded body so the table can
    /// be resolved to content.
    fn collect_id_kinds(file: &AbcFile<'_>) -> Result<BTreeMap<usize, IdKind>, String> {
        let mut kinds: BTreeMap<usize, IdKind> = BTreeMap::new();
        for class in file.class_items().map_err(|e| format!("{e:?}"))? {
            for method in &class.methods {
                let Some(off) = method.code_off else { continue };
                let parsed = CodeItem::parse(file.buf, off as usize)
                    .map_err(|e| format!("code @{off}: {e:?}"))?;
                let stream = parsed
                    .item
                    .decode()
                    .map_err(|e| format!("decode @{off}: {e:?}"))?;
                for insn in &stream {
                    let spec = insn.spec();
                    for (op, val) in spec.operands.iter().zip(insn.operands.iter()) {
                        let kind = match op.name {
                            "string_id" => IdKind::String,
                            "method_id" => IdKind::Method,
                            "literalarray_id" => IdKind::LiteralArray,
                            _ => continue,
                        };
                        let idx = *val as usize;
                        if let Some(prev) = kinds.get(&idx) {
                            if *prev != kind {
                                return Err(format!("entity {idx} kind clash {prev:?} vs {kind:?}"));
                            }
                        } else {
                            kinds.insert(idx, kind);
                        }
                    }
                }
            }
        }
        Ok(kinds)
    }

    struct Projection {
        segments: Vec<(String, Vec<u8>)>,
        error: Option<String>,
        source_file_tags: usize,
        debug_info_tags: usize,
        unreferenced_entities: usize,
    }

    /// Forward structural classification of an entity-id-table entry whose kind no bytecode
    /// operand witnesses (an unreferenced entry is itself a runtime-critical anomaly). Each
    /// candidate is parsed per ABC-FORMAT.md; the kind is taken only when exactly one parse is
    /// structurally valid, so nothing is guessed. `None` when zero or several fit.
    fn classify_item(file: &AbcFile<'_>, off: u32) -> Option<IdKind> {
        let buf = file.buf;
        let o = off as usize;
        let method_ok = (|| {
            let cidx = p_u16_at(buf, o).ok()?;
            if cidx as usize >= file.class_region_index.len() {
                return None;
            }
            if p_u16_at(buf, o + 2).ok()? != 0xFFFF {
                return None;
            }
            let noff = p_u32_at(buf, o + 4).ok()?;
            file.name_at(noff)
        })()
        .is_some();
        let string_ok = StringItem::parse(buf, o)
            .ok()
            .and_then(|(item, _end)| decode_mutf8(&item.data).ok())
            .is_some();
        let literal_ok = proj_literal(file, off, 0).is_ok();
        match (method_ok, string_ok, literal_ok) {
            (true, false, false) => Some(IdKind::Method),
            (false, true, false) => Some(IdKind::String),
            (false, false, true) => Some(IdKind::LiteralArray),
            _ => None,
        }
    }

    fn build_projection(file: &AbcFile<'_>) -> Projection {
        match build_projection_inner(file) {
            Ok((segments, sf, di, unref)) => Projection {
                segments,
                error: None,
                source_file_tags: sf,
                debug_info_tags: di,
                unreferenced_entities: unref,
            },
            Err(e) => Projection {
                segments: Vec::new(),
                error: Some(e),
                source_file_tags: 0,
                debug_info_tags: 0,
                unreferenced_entities: 0,
            },
        }
    }

    fn build_projection_inner(
        file: &AbcFile<'_>,
    ) -> Result<(Vec<(String, Vec<u8>)>, usize, usize, usize), String> {
        let buf = file.buf;
        let mut segs: Vec<(String, Vec<u8>)> = Vec::new();
        let mut sf = 0usize;
        let mut di = 0usize;
        let mut unref = 0usize;

        // Header runtime counts. version is excluded (pending ruling); file_size, num_lnps,
        // lnp_idx_off and every *_off are layout/debug consequences, not runtime content.
        let mut h = Vec::new();
        h.extend_from_slice(&buf[..8.min(buf.len())]);
        put_u32(&mut h, file.header.num_classes);
        put_u32(&mut h, file.header.num_indexes);
        put_u32(&mut h, file.header.foreign_size);
        segs.push(("header".to_string(), h));

        // ClassIndex: the name-sorted addressing order the runtime GetClassId walks.
        let mut ci = Vec::new();
        for &off in &file.class_index {
            put_u8(&mut ci, u8::from(file.is_foreign(off)));
            let name = file
                .name_at(off)
                .ok_or_else(|| format!("class index name @{off}"))?;
            put_str(&mut ci, &name);
        }
        segs.push(("class-index".to_string(), ci));

        // ClassRegionIndex resolved: the 16-bit class ids instructions and tables use.
        let mut cr = Vec::new();
        for &entry in &file.class_region_index {
            put_str(&mut cr, &class_entry_name(file, entry)?);
        }
        segs.push(("class-region-index".to_string(), cr));

        // Entity-id table resolved: the 16-bit string/method/literalarray ids bodies use.
        let kinds = collect_id_kinds(file)?;
        let mut et = Vec::new();
        for (i, &off) in file.method_region_index.iter().enumerate() {
            let kind = kinds.get(&i).copied().or_else(|| classify_item(file, off));
            let Some(kind) = kind else {
                // An entry no operand witnesses and no unique structural parse fits: a
                // runtime-critical anomaly. Mark it so the table differs from a well-formed
                // reference instead of failing the whole projection.
                unref += 1;
                put_u8(&mut et, 0xFF);
                put_u32(&mut et, off);
                continue;
            };
            put_u8(
                &mut et,
                match kind {
                    IdKind::String => 0,
                    IdKind::Method => 1,
                    IdKind::LiteralArray => 2,
                },
            );
            match kind {
                IdKind::String => {
                    let s = file
                        .name_at(off)
                        .ok_or_else(|| format!("entity string @{off}"))?;
                    put_str(&mut et, &s);
                }
                IdKind::Method => {
                    let (c, m) = method_identity(file, off)?;
                    put_str(&mut et, &c);
                    put_str(&mut et, &m);
                }
                IdKind::LiteralArray => {
                    let l = proj_literal(file, off, 0)?;
                    put_bytes(&mut et, &l);
                }
            }
        }
        segs.push(("entity-id-table".to_string(), et));

        // Per-class structure in ClassIndex (addressing) order. Foreign classes carry a name
        // only and are already covered by the class-index segment.
        for &off in &file.class_index {
            if file.is_foreign(off) {
                continue;
            }
            let item = file
                .parse_class(off)
                .map_err(|e| format!("class @{off}: {e:?}"))?;
            let cname = item.name_str();

            let mut lay = Vec::new();
            put_str(&mut lay, &cname);
            if item.super_class == 0 {
                put_u8(&mut lay, 0);
            } else {
                put_u8(&mut lay, 1);
                let s = file
                    .name_at(item.super_class)
                    .ok_or_else(|| format!("super @{:#x}", item.super_class))?;
                put_str(&mut lay, &s);
            }
            put_u32(&mut lay, item.access_flags);
            put_u32(&mut lay, item.num_fields);
            put_u32(&mut lay, item.num_methods);
            // Re-walk the class tag list from the raw bytes to keep every payload the reader
            // drops (INTERFACES, annotations); SOURCE_FILE 0x07 is exempt.
            let mut pos = {
                let (_s, next) =
                    StringItem::parse(buf, off as usize).map_err(|e| format!("{e:?}"))?;
                let mut p = next + 4;
                for _ in 0..3 {
                    read_uleb128(buf, &mut p).map_err(|e| format!("{e:?}"))?;
                }
                p
            };
            loop {
                let tag = *buf
                    .get(pos)
                    .ok_or_else(|| format!("class tag @{pos}"))?;
                pos += 1;
                match tag {
                    0x00 => break,
                    0x01 => {
                        let count = read_uleb128(buf, &mut pos).map_err(|e| format!("{e:?}"))?;
                        put_u8(&mut lay, 0x01);
                        put_u32(&mut lay, count);
                        for _ in 0..count {
                            let idx = p_u16_at(buf, pos)?;
                            pos += 2;
                            put_str(&mut lay, &type_idx_name(file, idx)?);
                        }
                    }
                    0x02 => {
                        let lang = *buf
                            .get(pos)
                            .ok_or_else(|| format!("class lang @{pos}"))?;
                        pos += 1;
                        put_u8(&mut lay, 0x02);
                        put_u8(&mut lay, lang);
                    }
                    0x03 | 0x04 | 0x05 | 0x06 => {
                        let o = p_u32_at(buf, pos)?;
                        pos += 4;
                        let a = proj_annotation(file, o, 0, false)?;
                        put_u8(&mut lay, tag);
                        put_bytes(&mut lay, &a);
                    }
                    0x07 => {
                        let _o = p_u32_at(buf, pos)?;
                        pos += 4;
                        sf += 1;
                    }
                    _ => return Err(format!("unknown class tag {tag:#x} @{pos}")),
                }
            }
            segs.push((format!("class:{cname}:layout"), lay));

            let mut fs = Vec::new();
            for field in &item.fields {
                let fname = file
                    .name_at(field.name_off)
                    .ok_or_else(|| format!("field name @{:#x}", field.name_off))?;
                put_str(&mut fs, &fname);
                put_str(&mut fs, &type_idx_name(file, field.class_idx)?);
                put_str(&mut fs, &type_idx_name(file, field.type_idx)?);
                put_u32(&mut fs, field.access_flags);
                match field.value {
                    None => put_u8(&mut fs, 0),
                    Some(RawFieldValue::Int(v)) => {
                        put_u8(&mut fs, 1);
                        put_i64(&mut fs, v);
                    }
                    Some(RawFieldValue::Id { tag, offset }) => {
                        put_u8(&mut fs, 2);
                        put_u8(&mut fs, tag);
                        if fname == "moduleRecordIdx" {
                            let m = proj_module_record(file, offset)?;
                            put_bytes(&mut fs, &m);
                        } else {
                            let tentry = *file
                                .class_region_index
                                .get(field.type_idx as usize)
                                .ok_or_else(|| format!("field type idx {}", field.type_idx))?;
                            if tentry == 0x0A || tentry == 0x0B || tentry == 0x0C {
                                let o = offset as usize;
                                let b = buf
                                    .get(o..o + 8)
                                    .ok_or_else(|| format!("truncated 64-bit field value @{o}"))?;
                                put_bytes(&mut fs, b);
                            } else if tentry == 0x07 || tentry == 0x08 || tentry == 0x09 {
                                put_u32(&mut fs, offset);
                            } else if tentry == 0x05 || tentry == 0x06 {
                                let v = p_u16_at(buf, offset as usize)?;
                                put_u16(&mut fs, v);
                            } else if tentry >= 0x02 && tentry <= 0x04 {
                                let v = *buf
                                    .get(offset as usize)
                                    .ok_or_else(|| format!("truncated byte field value @{offset}"))?;
                                put_u8(&mut fs, v);
                            } else {
                                let l = proj_literal(file, offset, 0)?;
                                put_bytes(&mut fs, &l);
                            }
                        }
                    }
                }
            }
            segs.push((format!("class:{cname}:fields"), fs));

            for method in &item.methods {
                let mname = file
                    .name_at(method.name_off)
                    .ok_or_else(|| format!("method name @{:#x}", method.name_off))?;
                let mut mt = Vec::new();
                put_str(&mut mt, &mname);
                put_str(&mut mt, &type_idx_name(file, method.class_idx)?);
                put_u16(&mut mt, method.proto_idx);
                put_u32(&mut mt, method.access_flags);
                let mut pos = method.offset as usize + 8;
                read_uleb128(buf, &mut pos).map_err(|e| format!("{e:?}"))?;
                let mut code_bytes: Option<Vec<u8>> = None;
                loop {
                    let tag = *buf
                        .get(pos)
                        .ok_or_else(|| format!("method tag @{pos}"))?;
                    pos += 1;
                    match tag {
                        0x00 => break,
                        0x01 => {
                            let o = p_u32_at(buf, pos)?;
                            pos += 4;
                            let parsed = CodeItem::parse(buf, o as usize)
                                .map_err(|e| format!("code @{o}: {e:?}"))?;
                            code_bytes = Some(parsed.item.encode());
                        }
                        0x02 => {
                            let lang = *buf
                                .get(pos)
                                .ok_or_else(|| format!("method lang @{pos}"))?;
                            pos += 1;
                            put_u8(&mut mt, 0x02);
                            put_u8(&mut mt, lang);
                        }
                        0x05 => {
                            let _o = p_u32_at(buf, pos)?;
                            pos += 4;
                            di += 1;
                        }
                        0x03 | 0x06 | 0x08 | 0x09 => {
                            let o = p_u32_at(buf, pos)?;
                            pos += 4;
                            // The generated constructor's SlotNumber carries the api-dependent
                            // super-call form (supercallforwardallargs vs SuperCallSpread,
                            // callExpression.cpp:62-87); the code projection canonicalizes that
                            // choice, so the slot count it reserves is normalized here too.
                            let a = proj_annotation(file, o, 0, mname.starts_with("#~@0="))?;
                            put_u8(&mut mt, tag);
                            put_bytes(&mut mt, &a);
                        }
                        0x04 | 0x07 => {
                            let o = p_u32_at(buf, pos)?;
                            pos += 4;
                            let a = proj_param_annotations(file, o)?;
                            put_u8(&mut mt, tag);
                            put_bytes(&mut mt, &a);
                        }
                        _ => return Err(format!("unknown method tag {tag:#x} @{pos}")),
                    }
                }
                segs.push((format!("class:{cname}:method:{mname}:table"), mt));
                let mut cb = Vec::new();
                match code_bytes {
                    None => put_u8(&mut cb, 0),
                    Some(b) => {
                        put_u8(&mut cb, 1);
                        put_bytes(&mut cb, &b);
                    }
                }
                segs.push((format!("class:{cname}:method:{mname}:code"), cb));
            }
        }
        Ok((segs, sf, di, unref))
    }

    fn compare_projections(a: &Projection, b: &Projection) -> (bool, Vec<String>) {
        let mut parts: Vec<String> = Vec::new();
        if let Some(e) = &a.error {
            parts.push(format!("projection-error-ours:{e}"));
        }
        if let Some(e) = &b.error {
            parts.push(format!("projection-error-ref:{e}"));
        }
        if !parts.is_empty() {
            return (false, parts);
        }
        if a.segments.len() != b.segments.len() {
            parts.push(format!(
                "segment-count:{}!={}",
                a.segments.len(),
                b.segments.len()
            ));
        }
        for (i, (la, ba)) in a.segments.iter().enumerate() {
            let Some((lb, bb)) = b.segments.get(i) else { break };
            if la != lb {
                if parts.len() < 24 {
                    parts.push(format!("label:{la}!={lb}"));
                }
            } else if ba != bb && parts.len() < 24 {
                parts.push(la.clone());
            }
        }
        (parts.is_empty(), parts)
    }


    /// Build one reference-set fixture through the product's own build in a private copy, the
    /// way `run-hvolt.sh` hands it to the binary: a previous `build/` directory and the
    /// harvest's self-referential `project/project` link are inputs of neither side, and `TMPDIR`
    /// points into the copy so no concurrent build shares a staging tree.
    fn build_case(binary: &str, work: &Path, case: &Path) -> Result<(Vec<u8>, PathBuf), String> {
        let name = case
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = work.join(&name);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("{name}: rm work copy: {e}"))?;
        }
        copy_project(&case.join("project"), &dir.join("project"))
            .map_err(|e| format!("{name}: copy: {e}"))?;
        let tmp = dir.join("tmp");
        fs::create_dir_all(&tmp).map_err(|e| format!("{name}: mkdir tmp: {e}"))?;
        let output = Command::new(binary)
            .arg("build")
            .current_dir(dir.join("project"))
            .env("TMPDIR", &tmp)
            .output()
            .map_err(|e| format!("{name}: spawn {binary}: {e}"))?;
        let mut log = output.stdout;
        log.extend_from_slice(&output.stderr);
        let _ = fs::write(dir.join("hvolt.log"), &log);
        if !output.status.success() {
            return Err(format!("{name}: build failed ({})", output.status));
        }
        let out = dir.join("project/build/hvolt-out");
        let abc = if out.join("ets/modules.abc").is_file() {
            out.join("ets/modules.abc")
        } else {
            first_abc(&dir.join("project/build"))
                .ok_or_else(|| format!("{name}: build wrote no modules.abc"))?
        };
        let bytes =
            fs::read(&abc).map_err(|e| format!("{name}: read {}: {e}", abc.display()))?;
        Ok((bytes, case.join("actual/modules.abc")))
    }

    /// Copy a project tree, skipping symlinks (the only one a fixture carries is the harvest's
    /// self-referential `project/project`) and a previous build's output.
    fn copy_project(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)?.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let dest = to.join(&name);
            if file_type.is_dir() {
                if name == "build" {
                    continue;
                }
                copy_project(&entry.path(), &dest)?;
            } else if file_type.is_file() {
                fs::copy(entry.path(), &dest)?;
            }
        }
        Ok(())
    }

    /// The whole file a build wrote when the entry package's `ets/modules.abc` is not the one the
    /// fixture's layout produces. The walk does not follow links and sorts, so the answer is the
    /// same on every file system.
    fn first_abc(root: &Path) -> Option<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if file_type.is_dir() {
                    walk(&path, out);
                } else if path.file_name().is_some_and(|value| value == "modules.abc") {
                    out.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(root, &mut found);
        found.sort();
        found.into_iter().next()
    }

    /// The whole-file comparison of one produced `modules.abc` against its reference: the
    /// debug-exempt runtime-critical criterion (GOAL.md §3 ruling ②) and the raw/diagnostic views
    /// the driver folds. One JSON line per fixture.
    fn compare_case(name: &str, bytes: &[u8], reference: &Path) -> String {
            let mut row = format!(
                "{{\"fixture\":\"{}\",\"mode\":\"ref\",\"bytes\":{}",
                esc(name),
                bytes.len()
            );
            let mine = AbcFile::parse(bytes);
            match &mine {
                Ok(file) => {
                    let invariants = file.verify();
                    let failures = invariants.failures();
                    row.push_str(&format!(
                        ",\"parse_ok\":true,\"inv_ok\":{},\"inv_pass\":{},\"inv_total\":{},\"inv_fail\":{}",
                        invariants.ok(),
                        invariants.pass_count(),
                        invariants.total_checks(),
                        jlist(&failures)
                    ));
                }
                Err(error) => {
                    row.push_str(&format!(
                        ",\"parse_ok\":false,\"inv_ok\":false,\"inv_pass\":0,\"inv_total\":0,\"inv_fail\":{}",
                        jlist(&[format!("{error:?}")])
                    ));
                }
            }
            {
                if let Ok(theirs_bytes) = fs::read(reference) {
                    row.push_str(&format!(",\"ref_bytes\":{}", theirs_bytes.len()));
                    let identical = mine
                        .as_ref()
                        .map(|file| file.buf == &theirs_bytes[..])
                        .unwrap_or(false);
                    row.push_str(&format!(",\"identical\":{identical}"));
                    let first_diff = match &mine {
                        Ok(file) => file
                            .buf
                            .iter()
                            .zip(theirs_bytes.iter())
                            .position(|(a, b)| a != b)
                            .or_else(|| {
                                (file.buf.len() != theirs_bytes.len())
                                    .then(|| file.buf.len().min(theirs_bytes.len()))
                            }),
                        Err(_) => Some(0),
                    };
                    row.push_str(&format!(
                        ",\"first_diff\":{}",
                        first_diff
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| String::from("null"))
                    ));
                    match (mine.as_ref(), AbcFile::parse(&theirs_bytes)) {
                        (Ok(ours), Ok(real)) => {
                            let header_diff = diff_pairs(
                                &header_pairs(&ours.header),
                                &header_pairs(&real.header),
                            );
                            row.push_str(&format!(",\"header_diff\":{}", jlist(&header_diff)));
                            let region_diff =
                                diff_pairs(&region_pairs(ours), &region_pairs(&real));
                            row.push_str(&format!(",\"region_diff\":{}", jlist(&region_diff)));
                            row.push_str(&format!(
                                ",\"class_index_equal\":{},\"la_index_equal\":{},\"class_region_index_equal\":{},\"method_region_index_equal\":{}",
                                ours.class_index == real.class_index,
                                ours.literalarray_index == real.literalarray_index,
                                ours.class_region_index == real.class_region_index,
                                ours.method_region_index == real.method_region_index
                            ));
                            let our_items = ours.class_items().unwrap_or_default();
                            let real_items = real.class_items().unwrap_or_default();
                            let our_names: Vec<String> =
                                our_items.iter().map(ClassItem::name_str).collect();
                            let real_names: Vec<String> =
                                real_items.iter().map(ClassItem::name_str).collect();
                            let common: Vec<String> = our_names
                                .iter()
                                .filter(|class| real_names.contains(class))
                                .cloned()
                                .collect();
                            let only_ours: Vec<String> = our_names
                                .iter()
                                .filter(|class| !real_names.contains(class))
                                .cloned()
                                .collect();
                            let only_ref: Vec<String> = real_names
                                .iter()
                                .filter(|class| !our_names.contains(class))
                                .cloned()
                                .collect();
                            row.push_str(&format!(
                                ",\"class_names_equal\":{},\"classes_ours\":{},\"classes_ref\":{},\"class_common\":{},\"class_only_ours\":{},\"class_only_ref\":{},\"class_only_ref_sample\":{},\"class_only_ours_sample\":{}",
                                our_names == real_names,
                                our_names.len(),
                                real_names.len(),
                                common.len(),
                                only_ours.len(),
                                only_ref.len(),
                                jlist(&only_ref.iter().take(8).cloned().collect::<Vec<String>>()),
                                jlist(&only_ours.iter().take(8).cloned().collect::<Vec<String>>())
                            ));
                            let real_by_name: BTreeMap<String, &ClassItem> = real_items
                                .iter()
                                .map(|item| (item.name_str(), item))
                                .collect();
                            let mut field_tables_equal = 0usize;
                            let mut method_tables_equal = 0usize;
                            let mut bodies_same = 0usize;
                            let mut bodies_differ = 0usize;
                            let mut bodies_only_ours = 0usize;
                            let mut bodies_only_ref = 0usize;
                            let mut class_diags: Vec<String> = Vec::new();
                            for item in &our_items {
                                let class_name = item.name_str();
                                let Some(other) = real_by_name.get(&class_name) else {
                                    continue;
                                };
                                let our_fields = field_sig(ours, item);
                                let their_fields = field_sig(&real, other);
                                if our_fields == their_fields {
                                    field_tables_equal += 1;
                                } else if class_diags.len() < 24 {
                                    class_diags.push(format!(
                                        "fields:{class_name}:{}",
                                        first_diff_detail(&our_fields, &their_fields)
                                    ));
                                }
                                let our_methods = method_sig(ours, item);
                                let their_methods = method_sig(&real, other);
                                if our_methods == their_methods {
                                    method_tables_equal += 1;
                                } else if class_diags.len() < 24 {
                                    class_diags.push(format!(
                                        "methods:{class_name}:{}",
                                        first_diff_detail(&our_methods, &their_methods)
                                    ));
                                }
                                let our_bodies = bodies(ours, item);
                                let their_bodies = bodies(&real, other);
                                for (method_name, body) in &our_bodies {
                                    match their_bodies.get(method_name) {
                                        Some(theirs) if theirs == body => bodies_same += 1,
                                        Some(_) => {
                                            bodies_differ += 1;
                                            if class_diags.len() < 24 {
                                                class_diags.push(format!(
                                                    "body:{class_name}:{method_name}"
                                                ));
                                            }
                                        }
                                        None => {
                                            bodies_only_ours += 1;
                                            if class_diags.len() < 24 {
                                                class_diags.push(format!(
                                                    "body-only-ours:{class_name}:{method_name}"
                                                ));
                                            }
                                        }
                                    }
                                }
                                for method_name in their_bodies.keys() {
                                    if !our_bodies.contains_key(method_name) {
                                        bodies_only_ref += 1;
                                        if class_diags.len() < 24 {
                                            class_diags.push(format!(
                                                "body-only-ref:{class_name}:{method_name}"
                                            ));
                                        }
                                    }
                                }
                            }
                            row.push_str(&format!(
                                ",\"field_tables_equal\":{},\"method_tables_equal\":{},\"bodies_same\":{},\"bodies_differ\":{},\"bodies_only_ours\":{},\"bodies_only_ref\":{},\"class_diags\":{}",
                                field_tables_equal,
                                method_tables_equal,
                                bodies_same,
                                bodies_differ,
                                bodies_only_ours,
                                bodies_only_ref,
                                jlist(&class_diags)
                            ));
                            let our_records = record_map(ours);
                            let real_records = record_map(&real);
                            let common_records: Vec<String> = our_records
                                .keys()
                                .filter(|name| real_records.contains_key(*name))
                                .cloned()
                                .collect();
                            let record_only_ours = our_records
                                .keys()
                                .filter(|name| !real_records.contains_key(*name))
                                .count();
                            let record_only_ref = real_records
                                .keys()
                                .filter(|name| !our_records.contains_key(*name))
                                .count();
                            let mut record_fields_equal = 0usize;
                            let mut record_flags_equal = 0usize;
                            let mut scope_names_equal = 0usize;
                            let mut module_record_equal = 0usize;
                            let mut sections = [0usize; 6];
                            let mut record_diags: Vec<String> = Vec::new();
                            for record_name in &common_records {
                                let our_record = &our_records[record_name];
                                let their_record = &real_records[record_name];
                                if our_record.field_names() == their_record.field_names() {
                                    record_fields_equal += 1;
                                }
                                if record_flags(our_record) == record_flags(their_record) {
                                    record_flags_equal += 1;
                                }
                                let our_scope = our_record.scope_name_strings();
                                let their_scope = their_record.scope_name_strings();
                                if our_scope == their_scope {
                                    scope_names_equal += 1;
                                } else if record_diags.len() < 24 {
                                    let missing: Vec<String> = their_scope
                                        .iter()
                                        .filter(|name| !our_scope.contains(name))
                                        .cloned()
                                        .collect();
                                    let extra: Vec<String> = our_scope
                                        .iter()
                                        .filter(|name| !their_scope.contains(name))
                                        .cloned()
                                        .collect();
                                    record_diags.push(format!(
                                        "scope:{record_name}:missing=[{}] extra=[{}]",
                                        abbreviate(&missing),
                                        abbreviate(&extra)
                                    ));
                                }
                                if our_record.module_record == their_record.module_record {
                                    module_record_equal += 1;
                                }
                                if let (Some(ours_mod), Some(theirs_mod)) = (
                                    &our_record.module_record,
                                    &their_record.module_record,
                                ) {
                                    let mut section = |index: usize,
                                                       label: &str,
                                                       equal: bool,
                                                       our_text: String,
                                                       their_text: String| {
                                        if equal {
                                            sections[index] += 1;
                                        } else if record_diags.len() < 24 {
                                            record_diags.push(format!(
                                                "{label}:{record_name}:ours=[{our_text}] ref=[{their_text}]"
                                            ));
                                        }
                                    };
                                    section(
                                        0,
                                        "requests",
                                        ours_mod.requests == theirs_mod.requests,
                                        abbreviate(&ours_mod.requests),
                                        abbreviate(&theirs_mod.requests),
                                    );
                                    let our_regular: Vec<String> = ours_mod
                                        .regular
                                        .iter()
                                        .map(|(a, b, c)| format!("{a}->{b}@{c}"))
                                        .collect();
                                    let their_regular: Vec<String> = theirs_mod
                                        .regular
                                        .iter()
                                        .map(|(a, b, c)| format!("{a}->{b}@{c}"))
                                        .collect();
                                    section(
                                        1,
                                        "regular",
                                        ours_mod.regular == theirs_mod.regular,
                                        abbreviate(&our_regular),
                                        abbreviate(&their_regular),
                                    );
                                    let our_ns: Vec<String> = ours_mod
                                        .namespace
                                        .iter()
                                        .map(|(a, b)| format!("{a}@{b}"))
                                        .collect();
                                    let their_ns: Vec<String> = theirs_mod
                                        .namespace
                                        .iter()
                                        .map(|(a, b)| format!("{a}@{b}"))
                                        .collect();
                                    section(
                                        2,
                                        "namespace",
                                        ours_mod.namespace == theirs_mod.namespace,
                                        abbreviate(&our_ns),
                                        abbreviate(&their_ns),
                                    );
                                    let our_local: Vec<String> = ours_mod
                                        .local_exports
                                        .iter()
                                        .map(|(a, b)| format!("{a}->{b}"))
                                        .collect();
                                    let their_local: Vec<String> = theirs_mod
                                        .local_exports
                                        .iter()
                                        .map(|(a, b)| format!("{a}->{b}"))
                                        .collect();
                                    section(
                                        3,
                                        "local_exports",
                                        ours_mod.local_exports == theirs_mod.local_exports,
                                        abbreviate(&our_local),
                                        abbreviate(&their_local),
                                    );
                                    let our_indirect: Vec<String> = ours_mod
                                        .indirect_exports
                                        .iter()
                                        .map(|(a, b, c)| format!("{a}->{b}@{c}"))
                                        .collect();
                                    let their_indirect: Vec<String> = theirs_mod
                                        .indirect_exports
                                        .iter()
                                        .map(|(a, b, c)| format!("{a}->{b}@{c}"))
                                        .collect();
                                    section(
                                        4,
                                        "indirect_exports",
                                        ours_mod.indirect_exports == theirs_mod.indirect_exports,
                                        abbreviate(&our_indirect),
                                        abbreviate(&their_indirect),
                                    );
                                    let our_star: Vec<String> = ours_mod
                                        .star_exports
                                        .iter()
                                        .map(|value| value.to_string())
                                        .collect();
                                    let their_star: Vec<String> = theirs_mod
                                        .star_exports
                                        .iter()
                                        .map(|value| value.to_string())
                                        .collect();
                                    section(
                                        5,
                                        "star_exports",
                                        ours_mod.star_exports == theirs_mod.star_exports,
                                        abbreviate(&our_star),
                                        abbreviate(&their_star),
                                    );
                                }
                            }
                            row.push_str(&format!(
                                ",\"record_common\":{},\"record_only_ours\":{},\"record_only_ref\":{},\"record_fields_equal\":{},\"record_flags_equal\":{},\"scope_names_equal\":{},\"module_record_equal\":{},\"module_sections\":{{\"requests\":{},\"regular\":{},\"namespace\":{},\"local_exports\":{},\"indirect_exports\":{},\"star_exports\":{}}},\"record_diags\":{}",
                                common_records.len(),
                                record_only_ours,
                                record_only_ref,
                                record_fields_equal,
                                record_flags_equal,
                                scope_names_equal,
                                module_record_equal,
                                sections[0],
                                sections[1],
                                sections[2],
                                sections[3],
                                sections[4],
                                sections[5],
                                jlist(&record_diags)
                            ));
                            let ranges = bucket_ranges(ours);
                            let buckets = diff_buckets(
                                ours.buf,
                                &theirs_bytes,
                                ours.header.index_section_off as usize,
                                ours.region.start_off as usize,
                                &ranges,
                            );
                            let bucket_json: Vec<String> = buckets
                                .iter()
                                .map(|(key, count)| format!("\"{}\":{}", esc(key), count))
                                .collect();
                            row.push_str(&format!(
                                ",\"diff_buckets\":{{{}}}",
                                bucket_json.join(",")
                            ));
                            // SOURCE_LANG attribution (acceptance): record-class and method
                            // language distributions on both sides, plus per-record mismatches.
                            let lang_dist = |items: &[ClassItem], record_only: bool| {
                                let mut dist: BTreeMap<u8, usize> = BTreeMap::new();
                                for item in items {
                                    let name = item.name_str();
                                    if record_only && !name.starts_with("L&") {
                                        continue;
                                    }
                                    if let Some(lang) = item.source_lang {
                                        *dist.entry(lang).or_default() += 1;
                                    }
                                }
                                dist
                            };
                            let method_lang_dist = |items: &[ClassItem]| {
                                let mut dist: BTreeMap<u8, usize> = BTreeMap::new();
                                for item in items {
                                    if !item.name_str().starts_with("L&") {
                                        continue;
                                    }
                                    for method in &item.methods {
                                        if let Some(lang) = method.source_lang {
                                            *dist.entry(lang).or_default() += 1;
                                        }
                                    }
                                }
                                dist
                            };
                            let dist_json = |dist: &BTreeMap<u8, usize>| {
                                let body: Vec<String> = dist
                                    .iter()
                                    .map(|(lang, count)| format!("\"{lang}\":{count}"))
                                    .collect();
                                format!("{{{}}}", body.join(","))
                            };
                            row.push_str(&format!(
                                ",\"srclang_class_ours\":{},\"srclang_class_ref\":{},\"srclang_method_ours\":{},\"srclang_method_ref\":{}",
                                dist_json(&lang_dist(&our_items, true)),
                                dist_json(&lang_dist(&real_items, true)),
                                dist_json(&method_lang_dist(&our_items)),
                                dist_json(&method_lang_dist(&real_items))
                            ));
                            let real_lang_by_name: BTreeMap<String, Option<u8>> = real_items
                                .iter()
                                .map(|item| (item.name_str(), item.source_lang))
                                .collect();
                            let mut lang_mismatches: Vec<String> = Vec::new();
                            for item in &our_items {
                                let name = item.name_str();
                                if !name.starts_with("L&") {
                                    continue;
                                }
                                if let Some(their_lang) = real_lang_by_name.get(&name) {
                                    if item.source_lang != *their_lang {
                                        lang_mismatches.push(format!(
                                            "{name}:{:?}!={:?}",
                                            item.source_lang, their_lang
                                        ));
                                    }
                                }
                            }
                            row.push_str(&format!(
                                ",\"srclang_class_mismatch_count\":{},\"srclang_class_mismatch\":{}",
                                lang_mismatches.len(),
                                jlist(&lang_mismatches.iter().take(12).cloned().collect::<Vec<String>>())
                            ));
                            // Runtime-critical projection comparison: the debug-exempt
                            // whole-identical criterion (GOAL.md §3 ruling ②). version is
                            // reported separately as pending, never folded into the verdict.
                            let ours_proj = build_projection(ours);
                            let ref_proj = build_projection(&real);
                            let (rt_identical, rt_parts) =
                                compare_projections(&ours_proj, &ref_proj);
                            let v_ours = ours.header.version.0;
                            let v_ref = real.header.version.0;
                            let version_equal = v_ours == v_ref;
                            let fmt_ver =
                                |v: [u8; 4]| format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]);
                            let proj_bytes_ours: usize =
                                ours_proj.segments.iter().map(|(_, b)| b.len()).sum();
                            let proj_bytes_ref: usize =
                                ref_proj.segments.iter().map(|(_, b)| b.len()).sum();
                            row.push_str(&format!(
                                ",\"runtime_identical\":{},\"runtime_diff_parts\":{},\"runtime_segments_ours\":{},\"runtime_segments_ref\":{},\"runtime_proj_bytes_ours\":{},\"runtime_proj_bytes_ref\":{},\"version_ours\":\"{}\",\"version_ref\":\"{}\",\"version_equal\":{},\"strict_identical\":{},\"debug_exempt_ours\":{{\"source_file_tags\":{},\"debug_info_tags\":{},\"num_lnps\":{}}},\"debug_exempt_ref\":{{\"source_file_tags\":{},\"debug_info_tags\":{},\"num_lnps\":{}}},\"unreferenced_entities_ours\":{},\"unreferenced_entities_ref\":{}",
                                rt_identical,
                                jlist(&rt_parts),
                                ours_proj.segments.len(),
                                ref_proj.segments.len(),
                                proj_bytes_ours,
                                proj_bytes_ref,
                                fmt_ver(v_ours),
                                fmt_ver(v_ref),
                                version_equal,
                                rt_identical && version_equal,
                                ours_proj.source_file_tags,
                                ours_proj.debug_info_tags,
                                ours.header.num_lnps,
                                ref_proj.source_file_tags,
                                ref_proj.debug_info_tags,
                                real.header.num_lnps,
                                ours_proj.unreferenced_entities,
                                ref_proj.unreferenced_entities
                            ));
                            if let Some(e) = ours_proj.error.clone().or_else(|| ref_proj.error.clone()) {
                                row.push_str(&format!(",\"runtime_error\":\"{}\"", esc(&e)));
                            }
                            row.push_str(",\"ref_parse\":\"ok\"");
                        }
                        (_, Err(error)) => {
                            row.push_str(&format!(
                                ",\"ref_parse\":\"fail\",\"ref_error\":\"{}\"",
                                esc(&format!("{error:?}"))
                            ));
                        }
                        (Err(_), _) => {
                            row.push_str(",\"ref_parse\":\"ours-fail\"");
                        }
                    }
                }
            }
            row.push('}');
            row
    }

    #[test]
    fn es2abc_retire_verify_dump() {
        let out_root = match std::env::var("HVOLT_RETIRE_OUT") {
            Ok(value) => PathBuf::from(value),
            Err(_) => {
                println!("RETIRE no HVOLT_RETIRE_OUT -- skipped");
                return;
            }
        };
        let Ok(binary) = std::env::var("HVOLT_BIN") else {
            panic!("RETIRE HVOLT_BIN is required (the product build under test)");
        };
        let fixtures_root = std::env::var_os("HVOLT_RETIRE_FIXTURES")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("fixtures"));
        let jobs: usize = std::env::var("HVOLT_RETIRE_JOBS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(2)
            .max(1);
        let abc_dir = out_root.join("abc");
        fs::create_dir_all(&abc_dir).expect("create abc dir");
        let work = out_root.join("work");
        fs::create_dir_all(&work).expect("create work dir");
        let mut dirs: Vec<PathBuf> = fs::read_dir(&fixtures_root)
            .expect("fixtures dir")
            .flatten()
            .map(|entry| entry.path())
            .collect();
        dirs.sort();
        // The reference set: the fixture kept both the harvested whole file and the staged page
        // its harvest recorded (the frozen 205). The twin's text is not an input -- the build
        // below stages the fixture's own `project/src` and produces the whole file.
        let cases: Vec<PathBuf> = dirs
            .into_iter()
            .filter(|case| {
                case.join("project/src").is_dir()
                    && case.join("actual/modules.abc").is_file()
                    && page_stem(case).is_some()
            })
            .collect();
        let total = cases.len();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let rows: std::sync::Mutex<Vec<Option<String>>> =
            std::sync::Mutex::new((0..total).map(|_| None).collect());
        let failures: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..jobs.min(total) {
                scope.spawn(|| loop {
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if index >= total {
                        break;
                    }
                    let case = &cases[index];
                    let name = case
                        .file_name()
                        .map(|value| value.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    match build_case(&binary, &work, case) {
                        Err(error) => failures.lock().unwrap().push(error),
                        Ok((bytes, reference)) => {
                            fs::write(abc_dir.join(format!("{name}.abc")), &bytes)
                                .expect("write our abc");
                            let row = compare_case(&name, &bytes, &reference);
                            rows.lock().unwrap()[index] = Some(row);
                        }
                    }
                });
            }
        });
        let mut write_failures = failures.into_inner().unwrap();
        write_failures.sort();
        let rows: Vec<String> = rows.into_inner().unwrap().into_iter().flatten().collect();
        let produced = rows.len();
        fs::write(out_root.join("report.jsonl"), rows.join("\n")).expect("write report");
        println!(
            "RETIRE produced={} rows={} write_failures={:?}",
            produced,
            rows.len(),
            write_failures
        );
    }
}
