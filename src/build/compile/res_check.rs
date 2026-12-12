//! `rescheck`: the resource id map judged against the SDK's own `id_defines.json` schema.
//!
//! Upstream basis (DevEco Studio's `hvigor-ohos-plugin`, hvigor 6.26.1):
//!
//! * `src/tasks/abstract/abstract-pre-build.js` reads the id map the HAR de-duplicate task
//!   consumes -- `buildOption.resOptions.idDefinedFilePath`, resolved against the project
//!   directory -- and refuses a path that is not a `.json5` that exists
//!   (`HAR_DEDUPLICATE_ID_DEFINED_FILE_PATH_MUST_SET` / `..._MUST_EXISTS`), then hands the file
//!   to the schema checker with `sdkInfo.getResIdDefinedSchema()` when that schema exists.
//! * `src/tasks/har-deduplicate/process-id-defined-file.js` copies the same document to the file
//!   restool reads (`JsonUtil.getJson5Obj` -> `outputJSONSync`), which is what makes the ids
//!   stable across builds.
//! * The schema is `toolchains/rescheck/id_defines.json`: `record[]` of
//!   `{type (13 names), name (minLength 1), id}` with `additionalProperties: false`, and the id
//!   pattern `^0x(0[1-689a-fA-F][0-9a-fA-F]{6}|[1-9a-fA-F][0-9a-fA-F]{7})$` -- eight hex
//!   digits whose high byte may not be `0x00` and may not be `0x07` (that byte is the system id
//!   region: the SDK's own `toolchains/id_defined.json` starts at `0x07800000`).
//!
//! hvolt writes exactly this document itself (`res_compile` stages the resource tree and
//! `res_ids::render_id_defined` renders `ids_map/id_defined.json`, which restool then reads back
//! through `--defined-ids`). Judging it here means the build validates the id map it hands
//! restool instead of trusting its own renderer.
//!
//! Two rules the schema cannot state are checked beside it, because the feature that owns this
//! document is id de-duplication: two records may not claim one id, and two records may not
//! claim one `(type, name)`. Both are "定义校验" on the same document; the schema only fixes
//! each record's shape.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::super::artifacts::module_check::{self, Document, Findings, SchemaIssue};

/// The `toolchains/` directory the schema lives in.
pub(crate) const SCHEMA_DIR: &str = "rescheck";
/// The schema file name under it.
pub(crate) const SCHEMA: &str = "id_defines.json";
/// The document the schema describes, as a finding names it.
pub(crate) const DOCUMENT: &str = "id_defined.json";
/// Where the build keeps the id map it generated, relative to a module output directory.
pub(crate) const BUILD_PATH: &str = "ids_map/id_defined.json";

/// One record of an id map: the resource's type, its name and the id handed to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Definition {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) id: String,
}

/// Every record of an id map document, in document order.
pub(crate) fn definitions(document: &Value) -> Vec<Definition> {
    document
        .get("record")
        .and_then(Value::as_array)
        .map(|records| {
            records
                .iter()
                .filter_map(|record| {
                    Some(Definition {
                        kind: record.get("type")?.as_str()?.to_string(),
                        name: record.get("name")?.as_str()?.to_string(),
                        id: record.get("id")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Judge one parsed id map: the SDK's schema, then the two uniqueness rules.
pub(crate) fn check(sdk_root: &Path, runtime_os: &str, file: &Path, document: &Value) -> Findings {
    let schema_path = module_check::toolchain_schema(sdk_root, runtime_os, SCHEMA_DIR, SCHEMA);
    let judged = Document {
        schema: SCHEMA,
        document: DOCUMENT,
        file: file.display().to_string(),
        value: document.clone(),
        strip: &[],
    };
    let mut findings = Findings::default();
    if let Err(mut issues) = module_check::validate_file(&schema_path, &judged) {
        findings.issues.append(&mut issues);
    }
    findings.issues.extend(duplicates(file, document));
    findings
}

/// Judge one id map on disk, naming it by this path.
///
/// The reference reads the document with a JSON5 parser (`JsonUtil.getJson5Obj`), so a `.json5`
/// id map is accepted here too: strict JSON first, the same parser's superset second.
pub(crate) fn check_file(sdk_root: &Path, runtime_os: &str, file: &Path) -> Findings {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) => return finding(file, "a readable document", &error.to_string()),
    };
    let document: Value = match serde_json::from_str(&text) {
        Ok(document) => document,
        Err(json_error) => match json5::from_str::<Value>(&text) {
            Ok(document) => document,
            Err(_) => return finding(file, "a JSON or JSON5 document", &json_error.to_string()),
        },
    };
    check(sdk_root, runtime_os, file, &document)
}

/// The block a caller prints for these findings.
// 产品链未接：`cli/build.rs` 把三份文档的 findings 合成一个 `render_against` 块（标题带
// 文档列表），本模块级标题目前只被本模块用例打印。
#[allow(dead_code)]
pub(crate) fn render(issues: &[SchemaIssue]) -> String {
    module_check::render_against(
        issues,
        "resource id map does not satisfy the SDK's rescheck schema and id definitions",
    )
}

/// The id range a value falls outside of, when the schema's own pattern rejects it for that
/// reason. `None` means the value is an 8-digit hex id whose high byte is a user byte.
// 产品链未接：schema 的 pattern 失配统一由 `module_check` 的 expectation 文本说明，这段更细
// 的 id 区间解释尚无产品调用者，目前只被本模块用例使用。
#[allow(dead_code)]
pub(crate) fn range_note(id: &str) -> Option<&'static str> {
    let hex = id.strip_prefix("0x").or_else(|| id.strip_prefix("0X"))?;
    if hex.len() != 8 || !hex.chars().all(|digit| digit.is_ascii_hexdigit()) {
        return Some("an id is `0x` followed by exactly eight hex digits");
    }
    let high = u8::from_str_radix(&hex[..2], 16).ok()?;
    match high {
        0x00 => Some(
            "a 0x00 high byte is not a user id range: the schema's own pattern starts at \
             0x01xxxxxx",
        ),
        0x07 => Some(
            "the 0x07 high byte is the system id range (the SDK's own id map starts at \
             0x07800000), so a user resource id may not use it",
        ),
        _ => None,
    }
}

/// Two records claiming one id, or one `(type, name)`.
fn duplicates(file: &Path, document: &Value) -> Vec<SchemaIssue> {
    let mut out = Vec::new();
    let records = definitions(document);
    let mut by_id: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_name: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for (index, record) in records.iter().enumerate() {
        if let Some(previous) = by_id.insert(record.id.as_str(), index) {
            out.push(uniqueness_issue(
                file,
                index,
                &format!("record/{index}/id"),
                &format!("record[{index}].id"),
                "an id no other record claims",
                &format!(
                    "{} (already handed to record[{previous}] {} \"{}\")",
                    record.id, records[previous].kind, records[previous].name
                ),
            ));
        }
        if let Some(previous) = by_name.insert((record.kind.as_str(), record.name.as_str()), index)
        {
            out.push(uniqueness_issue(
                file,
                index,
                &format!("record/{index}/name"),
                &format!("record[{index}].name"),
                "a (type, name) no other record claims",
                &format!(
                    "{} \"{}\" (already declared by record[{previous}])",
                    record.kind, record.name
                ),
            ));
        }
    }
    out
}

/// One uniqueness finding, in the same shape as a schema finding.
fn uniqueness_issue(
    file: &Path,
    _index: usize,
    path: &str,
    field: &str,
    expected: &str,
    actual: &str,
) -> SchemaIssue {
    SchemaIssue {
        schema: SCHEMA.to_string(),
        schema_path: "record".to_string(),
        file: file.display().to_string(),
        document: DOCUMENT.to_string(),
        path: format!("/{path}"),
        field: field.to_string(),
        expected: expected.to_string(),
        actual: actual.to_string(),
        message: "duplicate resource id definition".to_string(),
    }
}

/// A document that exists but cannot be read or parsed is a finding, not a silent pass.
fn finding(file: &Path, expected: &str, actual: &str) -> Findings {
    Findings {
        issues: vec![SchemaIssue {
            schema: SCHEMA.to_string(),
            schema_path: String::new(),
            file: file.display().to_string(),
            document: DOCUMENT.to_string(),
            path: String::new(),
            field: "(root)".to_string(),
            expected: expected.to_string(),
            actual: actual.to_string(),
            message: format!("{}: {actual}", file.display()),
        }],
        warnings: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{check, check_file, definitions, range_note, render, SCHEMA, SCHEMA_DIR};
    use serde_json::json;
    use std::path::Path;

    /// Put the SDK-side schema where the check reads it.
    fn write_schema(root: &Path, runtime_os: &str, schema: &serde_json::Value) {
        let toolchain = if crate::support::config::is_open_harmony(runtime_os) {
            "openharmony"
        } else {
            "hms"
        };
        let dir = root
            .join("default")
            .join(toolchain)
            .join("toolchains")
            .join(SCHEMA_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SCHEMA), schema.to_string()).unwrap();
    }

    /// The shipped schema's own shape: the thirteen resource types and the id pattern.
    fn shipped_shape() -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "record": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["media", "profile", "integer", "string", "strarray",
                                         "intarray", "color", "plural", "boolean", "pattern",
                                         "theme", "float", "symbol"]
                            },
                            "name": {"type": "string", "minLength": 1},
                            "id": {
                                "type": "string",
                                "pattern": "^0x(0[1-689a-fA-F][0-9a-fA-F]{6}|[1-9a-fA-F][0-9a-fA-F]{7})$"
                            }
                        },
                        "required": ["type", "name", "id"],
                        "additionalProperties": false
                    }
                }
            }
        })
    }

    /// An id map the build itself would write passes.
    #[test]
    fn a_generated_id_map_passes() {
        let root = std::env::temp_dir().join(format!("hvolt-res-ok-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let document = json!({"record": [
            {"type": "string", "name": "app_name", "id": "0x01000000"},
            {"type": "media", "name": "background", "id": "0x01000001"},
            {"type": "profile", "name": "main_pages", "id": "0x01000002"}
        ]});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("id_defined.json"),
            &document,
        );
        assert!(findings.is_clean(), "{:?}", findings.issues);
        assert_eq!(definitions(&document).len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An id outside the schema's range fails, and the finding names the record's own fields.
    #[test]
    fn an_id_outside_the_range_is_a_finding() {
        let root = std::env::temp_dir().join(format!("hvolt-res-range-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let document = json!({"record": [
            {"type": "string", "name": "app_name", "id": "0x07800000"}
        ]});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("id_defined.json"),
            &document,
        );
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        let issue = &findings.issues[0];
        assert_eq!(issue.path, "/record/0/id");
        assert_eq!(issue.field, "record[0].id");
        assert!(issue.expected.contains("matching"), "{}", issue.expected);
        assert_eq!(issue.actual, "\"0x07800000\"");
        let text = render(&findings.issues);
        assert!(text.contains("id_defined.json"), "{text}");
        assert!(text.contains("0x07800000"), "{text}");
        // The range note explains the two byte values the pattern excludes.
        assert!(range_note("0x07800000").unwrap().contains("system id"));
        assert!(range_note("0x00000001").unwrap().contains("0x01xxxxxx"));
        assert_eq!(range_note("0x01000000"), None);
        assert_eq!(range_note("0x12000000"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A record the schema does not describe (`additionalProperties: false`) is reported.
    #[test]
    fn an_undeclared_record_key_is_reported() {
        let root = std::env::temp_dir().join(format!("hvolt-res-key-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let document = json!({"record": [
            {"type": "string", "name": "app_name", "id": "0x01000000", "order": 0}
        ]});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("id_defined.json"),
            &document,
        );
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        assert_eq!(findings.issues[0].path, "/record/0");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Two records claiming one id, or one `(type, name)`, are findings the schema cannot state.
    #[test]
    fn duplicate_definitions_are_findings() {
        let root = std::env::temp_dir().join(format!("hvolt-res-dup-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let document = json!({"record": [
            {"type": "string", "name": "app_name", "id": "0x01000000"},
            {"type": "string", "name": "other_name", "id": "0x01000000"},
            {"type": "string", "name": "app_name", "id": "0x01000003"}
        ]});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("id_defined.json"),
            &document,
        );
        assert_eq!(findings.issues.len(), 2, "{:?}", findings.issues);
        assert_eq!(findings.issues[0].path, "/record/1/id");
        assert!(
            findings.issues[0].actual.contains("record[0]"),
            "{:?}",
            findings.issues
        );
        assert_eq!(findings.issues[1].path, "/record/2/name");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A crash marker is a finding, and a `.json5` id map is read the way the reference reads it.
    #[test]
    fn json5_id_maps_are_read_and_garbage_is_a_finding() {
        let root = std::env::temp_dir().join(format!("hvolt-res-json5-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let file = root.join("id_defined.json5");
        std::fs::write(
            &file,
            "{record: [{type: 'string', name: 'app_name', id: '0x01000000'}]}",
        )
        .unwrap();
        let findings = check_file(&root, "OpenHarmony", &file);
        assert!(findings.is_clean(), "{:?}", findings.issues);
        std::fs::write(&file, "{ record: [ ").unwrap();
        let findings = check_file(&root, "OpenHarmony", &file);
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A missing schema skips the schema half but still judges the definitions.
    #[test]
    fn a_missing_schema_still_judges_the_definitions() {
        let root = std::env::temp_dir().join(format!("hvolt-res-none-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let document = json!({"record": [
            {"type": "string", "name": "app_name", "id": "0x01000000"},
            {"type": "string", "name": "app_name", "id": "0x01000000"}
        ]});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("id_defined.json"),
            &document,
        );
        assert_eq!(findings.issues.len(), 2, "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }
}
