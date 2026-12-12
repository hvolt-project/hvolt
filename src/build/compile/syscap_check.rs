//! `syscapcheck`: the module's `syscap.json` judged against the SDK's own schema.
//!
//! Upstream basis (DevEco Studio's `hvigor-ohos-plugin`, hvigor 6.26.1):
//!
//! * `src/tasks/pre-build.js::sysCapValidate` is the whole gate:
//!   `!this.targetData.isHarmonyOS() && fse.existsSync(this.syscapJsonPath) &&
//!   ValidateUtil.submitSchemaCheckWork({moduleName, filePath: this.syscapJsonPath,
//!   schemaPath: this.sdkInfo.getSysCapSchema()})` -- only the OpenHarmony runtime judges it,
//!   and a module that carries no `syscap.json` is not judged at all.
//! * The path is the module's `src/main/syscap.json`: hvigor's own build log says
//!   `File: '<layout>/entry/src/main/syscap.json' from 'sysCapJsonPath' is not exists, just
//!   ignore.` when it is absent.
//! * The schema is `toolchains/syscapcheck/sysCapSchema.json`: `devices`
//!   (`general` device names, `custom` name -> `SystemCapability.*` list) is required, while
//!   `development.addedSysCaps` and `production.addedSysCaps`/`removedSysCaps` are optional.
//!
//! Nothing is transformed before judging: `syscap.json` is a source document a person writes,
//! so the packaged-form key stripping `module_check` applies to a generated manifest does not
//! apply here.

use std::path::Path;

use serde_json::Value;

use super::super::artifacts::module_check::{self, Document, Findings, SchemaIssue};

/// The `toolchains/` directory the schema lives in.
pub(crate) const SCHEMA_DIR: &str = "syscapcheck";
/// The schema file name under it.
pub(crate) const SCHEMA: &str = "sysCapSchema.json";
/// The document the schema describes, as a finding names it.
pub(crate) const DOCUMENT: &str = "syscap.json";
/// Where a module keeps the document, relative to its own directory.
#[allow(dead_code)] // 产品链未接：读文档的调用方（cli/build.rs）自己拼 `src/main/syscap.json`，尚未回指本常量
pub(crate) const MODULE_PATH: &str = "src/main/syscap.json";

/// Whether the runtime this project targets carries the check.
///
/// The reference judges `syscap.json` for an OpenHarmony target only (`!isHarmonyOS()`): the
/// document describes the extra system capabilities an OpenHarmony product claims, and a
/// HarmonyOS product takes its capabilities from the SDK's own device descriptions instead.
pub(crate) fn applies(runtime_os: &str) -> bool {
    crate::support::config::is_open_harmony(runtime_os)
}

/// Judge one parsed `syscap.json`.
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
    if let Err(issues) = module_check::validate_file(&schema_path, &judged) {
        findings.issues = issues;
    }
    findings
}

/// Judge one `syscap.json` on disk, naming it by this path.
pub(crate) fn check_file(sdk_root: &Path, runtime_os: &str, file: &Path) -> Findings {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) => return finding(file, "a readable document", &error.to_string()),
    };
    let document: Value = match serde_json::from_str(&text) {
        Ok(document) => document,
        Err(error) => return finding(file, "a JSON document", &error.to_string()),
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
        "syscap.json does not satisfy the SDK's syscapcheck schema",
    )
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
    use super::{applies, check, check_file, render, SCHEMA, SCHEMA_DIR};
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

    /// The shipped schema's own shape: `devices` with `general`/`custom`, an optional
    /// `development`/`production` block, and `SystemCapability.*` names everywhere else.
    fn shipped_shape() -> serde_json::Value {
        json!({
            "type": "object",
            "required": ["devices"],
            "propertyNames": {"enum": ["devices", "development", "production"]},
            "properties": {
                "devices": {
                    "type": "object",
                    "propertyNames": {"enum": ["general", "custom"]},
                    "properties": {
                        "general": {
                            "type": "array",
                            "items": {"type": "string", "enum": ["default", "tablet", "tv"]}
                        },
                        "custom": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "maxProperties": 1,
                                "minProperties": 1,
                                "patternProperties": {
                                    ".+": {
                                        "type": "array",
                                        "items": {
                                            "type": "string",
                                            "pattern": "^SystemCapability(?:\\.[a-zA-Z0-9]+)+$"
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                "development": {
                    "type": "object",
                    "propertyNames": {"enum": ["addedSysCaps"]},
                    "properties": {
                        "addedSysCaps": {
                            "type": "array",
                            "items": {
                                "type": "string",
                                "pattern": "^SystemCapability(?:\\.[a-zA-Z0-9]+)+$"
                            }
                        }
                    }
                },
                "production": {
                    "type": "object",
                    "propertyNames": {"enum": ["addedSysCaps", "removedSysCaps"]},
                    "properties": {
                        "addedSysCaps": {
                            "type": "array",
                            "items": {
                                "type": "string",
                                "pattern": "^SystemCapability(?:\\.[a-zA-Z0-9]+)+$"
                            }
                        },
                        "removedSysCaps": {
                            "type": "array",
                            "items": {
                                "type": "string",
                                "pattern": "^SystemCapability(?:\\.[a-zA-Z0-9]+)+$"
                            }
                        }
                    }
                }
            }
        })
    }

    /// A conforming document passes.
    #[test]
    fn a_conforming_syscap_passes() {
        let root = std::env::temp_dir().join(format!("hvolt-syscap-ok-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let document = json!({
            "devices": {
                "general": ["default", "tablet"],
                "custom": [{"TV": ["SystemCapability.Ability.AbilityRuntime"]}]
            },
            "development": {"addedSysCaps": ["SystemCapability.Test.Example"]},
            "production": {
                "addedSysCaps": ["SystemCapability.Test.Example"],
                "removedSysCaps": ["SystemCapability.Test.Gone"]
            }
        });
        let findings = check(&root, "OpenHarmony", Path::new("syscap.json"), &document);
        assert!(findings.is_clean(), "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Each of the three blocks is judged: `devices` is required, and a capability name that
    /// does not start with `SystemCapability.` fails wherever it appears.
    #[test]
    fn the_three_blocks_are_judged() {
        let root = std::env::temp_dir().join(format!("hvolt-syscap-bad-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        // No `devices` at all.
        let findings = check(&root, "OpenHarmony", Path::new("syscap.json"), &json!({}));
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        assert_eq!(findings.issues[0].path, "");
        assert!(
            findings.issues[0].expected.contains("devices"),
            "{:?}",
            findings.issues
        );
        // A declared capability that is not a `SystemCapability.*` name.
        let document = json!({
            "devices": {"general": ["default"]},
            "development": {"addedSysCaps": ["NotACapability"]}
        });
        let findings = check(&root, "OpenHarmony", Path::new("syscap.json"), &document);
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        assert_eq!(findings.issues[0].path, "/development/addedSysCaps/0");
        assert_eq!(findings.issues[0].field, "development.added_sys_caps[0]");
        let text = render(&findings.issues);
        assert!(text.contains("syscap.json"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A block the schema does not declare is reported by name, not dropped.
    #[test]
    fn an_undeclared_block_is_reported() {
        let root = std::env::temp_dir().join(format!("hvolt-syscap-block-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let document = json!({"devices": {"general": ["default"]}, "addition": {}});
        let findings = check(&root, "OpenHarmony", Path::new("syscap.json"), &document);
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        assert!(
            findings.issues[0].message.contains("addition"),
            "{:?}",
            findings.issues
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The check runs for an OpenHarmony target only, and a missing schema skips it.
    #[test]
    fn the_check_is_open_harmony_only_and_survives_a_missing_schema() {
        assert!(applies("OpenHarmony"));
        assert!(!applies("HarmonyOS"));
        let root = std::env::temp_dir().join(format!("hvolt-syscap-none-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let findings = check(
            &root,
            "HarmonyOS",
            Path::new("syscap.json"),
            &json!({"devices": {"general": ["bogus"]}}),
        );
        assert!(findings.is_clean(), "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A document that is not JSON is a finding rather than a panic.
    #[test]
    fn an_unparseable_syscap_is_a_finding() {
        let root = std::env::temp_dir().join(format!("hvolt-syscap-parse-{}", std::process::id()));
        write_schema(&root, "OpenHarmony", &shipped_shape());
        let file = root.join("syscap.json");
        std::fs::write(&file, "devices: [").unwrap();
        let findings = check_file(&root, "OpenHarmony", &file);
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }
}
