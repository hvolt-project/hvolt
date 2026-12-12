//! `hvolt analyze <file.abc>`: the read-only summary of a PANDA bytecode container.
//!
//! It reuses the in-tree ABC record reader for the `.record` set and the AIM reader's
//! stage-1 invariants for class/method/name-string counts. It does not disassemble code,
//! resolve instructions, execute anything, or write a file.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

use super::{abc_error, identity, payload, Kind, Report};
use crate::aim::backend::abc::reader::AbcFile;
use crate::aim::backend::abc::string_table::{decode_mutf8, StringItem};
use crate::support::result::Error;

pub(crate) fn analyze(path: &Path) -> Result<Report, Error> {
    let bytes = std::fs::read(path)
        .map_err(|error| abc_error(format!("cannot read `{}`: {error}", path.display())))?;
    let file = AbcFile::parse(&bytes).map_err(|error| {
        abc_error(format!(
            "`{}` is not a readable ABC file: {error}",
            path.display()
        ))
    })?;
    let records = crate::build::compile::abc_records::read(path)
        .map_err(|error| abc_error(format!("`{}`: {error}", path.display())))?;
    let invariants = file.verify();
    let version = format!(
        "{}.{}.{}.{}",
        file.header.version.0[0],
        file.header.version.0[1],
        file.header.version.0[2],
        file.header.version.0[3]
    );
    let mut warnings = Vec::new();

    let mut record_counts: BTreeMap<String, usize> = BTreeMap::new();
    for record in &records {
        *record_counts.entry(record.name.clone()).or_default() += 1;
    }
    let (record_conflicts, record_conflict_names) = conflict_summary(&record_counts);

    let mut class_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut method_conflicts = 0usize;
    let mut method_conflict_names: Vec<String> = Vec::new();
    let mut string_anomalies = 0usize;
    let mut string_anomaly_details: Vec<String> = Vec::new();
    let mut seen_strings: BTreeMap<String, u32> = BTreeMap::new();
    match file.class_items() {
        Ok(classes) => {
            for class in &classes {
                let class_name = class.name_str();
                *class_counts.entry(class_name.clone()).or_default() += 1;
                let mut per_class: BTreeMap<String, usize> = BTreeMap::new();
                for method in &class.methods {
                    let name = match method_name(file.buf, method.name_off) {
                        Ok(name) => name,
                        Err(detail) => {
                            string_anomalies += 1;
                            if string_anomaly_details.len() < 5 {
                                string_anomaly_details.push(detail);
                            }
                            continue;
                        }
                    };
                    *per_class.entry(name).or_default() += 1;
                }
                for (name, count) in per_class {
                    if count > 1 {
                        method_conflicts += count - 1;
                        let detail = format!("{class_name}::{name}");
                        if method_conflict_names.len() < 5
                            && !method_conflict_names.contains(&detail)
                        {
                            method_conflict_names.push(detail);
                        }
                    }
                }
                for &offset in &class.name_offsets {
                    if offset == 0 {
                        continue;
                    }
                    let name = match string_at(file.buf, offset) {
                        Ok(name) => name,
                        Err(detail) => {
                            string_anomalies += 1;
                            if string_anomaly_details.len() < 5 {
                                string_anomaly_details.push(detail);
                            }
                            continue;
                        }
                    };
                    if let Some(previous) = seen_strings.get(&name) {
                        if *previous != offset {
                            string_anomalies += 1;
                            if string_anomaly_details.len() < 5 {
                                string_anomaly_details.push(format!(
                                    "string `{name}` appears at offsets {previous:#x} and {offset:#x}"
                                ));
                            }
                        }
                    } else {
                        seen_strings.insert(name, offset);
                    }
                }
            }
        }
        Err(error) => warnings.push(format!(
            "class table could not be parsed for conflict checks: {error}"
        )),
    }
    let (class_conflicts, class_conflict_names) = conflict_summary(&class_counts);
    if record_conflicts > 0 {
        warnings.push(format!(
            "duplicate record names: {}",
            record_conflict_names.join(", ")
        ));
    }
    if class_conflicts > 0 {
        warnings.push(format!(
            "duplicate class names: {}",
            class_conflict_names.join(", ")
        ));
    }
    if method_conflicts > 0 {
        warnings.push(format!(
            "duplicate method names within a class: {}",
            method_conflict_names.join(", ")
        ));
    }
    if string_anomalies > 0 {
        warnings.push(format!(
            "string-table anomalies: {}",
            string_anomaly_details.join("; ")
        ));
    }
    if !invariants.checksum_ok {
        warnings.push("header checksum does not match the file contents".to_string());
    }
    if !invariants.class_parse_ok {
        warnings.push(
            "class table could not be parsed; class/method counts are incomplete".to_string(),
        );
    }
    if !invariants.strings_reencode_ok {
        warnings.push("field/method name strings could not be re-encoded".to_string());
    }
    if !invariants.code_parse_ok {
        warnings.push(
            "method code could not be parsed; no instruction summary is produced".to_string(),
        );
    }

    let input = identity(path, "abc")?;
    let mut data = payload(Kind::Abc, &input, None, None, None, warnings);
    data["abc"] = json!({
        "version": version,
        "records": records.len(),
        "classes": invariants.classes,
        "methods": invariants.num_methods,
        "strings": invariants.strings,
        "bytes": input.bytes,
        "parseable": invariants.class_parse_ok && invariants.strings_reencode_ok,
        "record_conflicts": record_conflicts,
        "record_conflict_names": record_conflict_names,
        "class_conflicts": class_conflicts,
        "class_conflict_names": class_conflict_names,
        "method_conflicts": method_conflicts,
        "method_conflict_names": method_conflict_names,
        "string_anomalies": string_anomalies,
        "string_anomaly_details": string_anomaly_details,
    });
    Ok(Report::new(data))
}

fn conflict_summary(counts: &BTreeMap<String, usize>) -> (usize, Vec<String>) {
    let mut conflicts = 0usize;
    let mut names = Vec::new();
    for (name, count) in counts {
        if *count > 1 {
            conflicts += count - 1;
            if names.len() < 5 {
                names.push(name.clone());
            }
        }
    }
    (conflicts, names)
}

fn method_name(buffer: &[u8], offset: u32) -> Result<String, String> {
    if offset == 0 {
        return Err("method has no name offset".to_string());
    }
    string_at(buffer, offset)
}

fn string_at(buffer: &[u8], offset: u32) -> Result<String, String> {
    let (item, _) = StringItem::parse(buffer, offset as usize)
        .map_err(|error| format!("string at {offset:#x}: {error}"))?;
    decode_mutf8(&item.data).map_err(|error| format!("string at {offset:#x}: {error}"))
}
