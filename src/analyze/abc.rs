//! `hvolt analyze <file.abc>`: the read-only summary of a PANDA bytecode container.
//!
//! It reuses the in-tree ABC record reader for the `.record` set and the AIM reader's
//! stage-1 invariants for class/method/name-string counts. It does not disassemble code,
//! resolve instructions, execute anything, or write a file.

use std::path::Path;

use serde_json::json;

use super::{abc_error, identity, payload, Kind, Report};
use crate::aim::backend::abc::reader::AbcFile;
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
    });
    Ok(Report::new(data))
}
