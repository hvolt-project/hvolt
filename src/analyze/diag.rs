//! Diagnostics archive analysis: open the tar, read its embedded `manifest.json`, and list the
//! members. Only the manifest and a member summary are read; no member content is interpreted.

use std::path::Path;

use serde_json::{json, Value};

use super::{code, Error, Input, Kind, MAX_TAR_MEMBERS};

const MAX_LISTED_NAMES: usize = 50;

pub(crate) fn analyze(path: &Path, input: Input) -> Result<Value, Error> {
    let file = std::fs::File::open(path).map_err(|error| {
        Error::new(
            code("ANALYZE.DIAG"),
            format!("cannot open `{}`: {error}", path.display()),
        )
    })?;
    let mut archive = tar::Archive::new(file);
    let mut members: u64 = 0;
    let mut bytes: u64 = 0;
    let mut names: Vec<String> = Vec::new();
    let mut manifest: Option<Value> = None;
    let mut warnings: Vec<String> = Vec::new();

    let entries = archive.entries().map_err(|error| {
        Error::new(
            code("ANALYZE.DIAG"),
            format!("`{}` is not a readable tar: {error}", path.display()),
        )
    })?;
    for entry in entries {
        let mut entry = entry.map_err(|error| {
            Error::new(
                code("ANALYZE.DIAG"),
                format!("`{}` has an unreadable member: {error}", path.display()),
            )
        })?;
        let name = entry
            .path()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default();
        let size = entry.header().size().unwrap_or(0);
        members += 1;
        bytes = bytes.saturating_add(size);
        if names.len() < MAX_LISTED_NAMES {
            names.push(name.clone());
        }
        if name == "manifest.json" {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text).map_err(|error| {
                Error::new(
                    code("ANALYZE.DIAG"),
                    format!("`{}` has an unreadable manifest: {error}", path.display()),
                )
            })?;
            manifest = Some(serde_json::from_str(&text).map_err(|error| {
                Error::new(
                    code("ANALYZE.DIAG"),
                    format!("`{}` manifest is not JSON: {error}", path.display()),
                )
            })?);
        }
        if members as usize > MAX_TAR_MEMBERS {
            warnings.push(format!(
                "the archive has more than {MAX_TAR_MEMBERS} members; the summary stops there"
            ));
            break;
        }
    }

    let manifest = manifest.ok_or_else(|| {
        Error::new(
            code("ANALYZE.DIAG"),
            format!("`{}` has no manifest.json member", path.display()),
        )
    })?;
    let failed_count = manifest
        .get("failed")
        .and_then(Value::as_array)
        .map(|items| items.len() as u64)
        .unwrap_or(0);
    let names_truncated = members > names.len() as u64;
    let diag = json!({
        "manifest": manifest,
        "members": members,
        "bytes": bytes,
        "names": names,
        "names_truncated": names_truncated,
        "failed_count": failed_count,
    });
    Ok(super::payload(
        Kind::Diag,
        &input,
        None,
        None,
        Some(diag),
        warnings,
    ))
}
