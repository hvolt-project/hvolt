//! `configcheck`: the FA model's `config.json` judged against the SDK's own schemas.
//!
//! Upstream basis (DevEco Studio's `hvigor-ohos-plugin`, the toolchain this build replaces;
//! read from the installed plugin, hvigor 6.26.1):
//!
//! * `src/tasks/legacy-tasks/legacy-pre-build.js::doValidateForDiffApiType` judges the legacy
//!   (FA) module's `config.json` against the toolchain's `configcheck` schemas:
//!   `this.service.hasLiteDevice() ? this.sdkInfo.getLiteSchema() : this.sdkInfo.getRichSchema()`,
//!   then `ValidateUtil.submitSchemaCheckWork({filePath, schemaPath, errorHandlers:
//!   [removeLegacyPhoneSupport]})`.
//! * `src/tasks/service/module-task-service.js::hasLiteDevice` is
//!   `getDeviceTypes().some(t => t === "liteWearable" || t === "smartVision")`: the module's
//!   own device list picks the flavor. (`legacy-target-res-model-impl.js` words the same rule
//!   with an extra `!deviceType ||` branch; the pre-build task goes through the service, so the
//!   `some` form is the one a build sees.)
//! * `src/utils/validate/error-handlers.js::removeLegacyPhoneSupport` drops every finding whose
//!   instance path names the `deviceType` entry holding `phone`, and warns
//!   [`PHONE_NOTICE`]. Both shipped schemas' `deviceType` enums omit `phone`
//!   (`configSchema_lite.json`: `car liteWearable smartVision router`; `configSchema_rich.json`:
//!   `car default tablet tv wearable 2in1`), so without that filter a `phone` device -- a type
//!   the platform retired -- would fail a document the reference accepts.
//!
//! The schema files are the SDK's own (`toolchains/configcheck/`), read per check so a newer
//! SDK's rules win over a copy.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use super::super::artifacts::module_check::{self, Document, Findings, SchemaIssue};

/// The `toolchains/` directory the FA schemas live in.
pub(crate) const SCHEMA_DIR: &str = "configcheck";
/// The document these schemas describe, as a finding names it.
pub(crate) const DOCUMENT: &str = "config.json";
/// The basic-watch schema (`configSchema_lite.json`).
pub(crate) const LITE_SCHEMA: &str = "configSchema_lite.json";
/// The full-device schema (`configSchema_rich.json`).
pub(crate) const RICH_SCHEMA: &str = "configSchema_rich.json";

/// The device types only the lite schema admits: the upstream `hasLiteDevice` pair.
pub(crate) const LITE_DEVICE_TYPES: [&str; 2] = ["liteWearable", "smartVision"];

/// The warning the reference prints when it drops a `phone` finding.
pub(crate) const PHONE_NOTICE: &str = "Currently, the device type 'phone' is not supported in \
     module.json5 or config.json. You are advised to change the device type to 'default'.";

/// Which schema judges a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Flavor {
    /// A module that declares a lite device (`liteWearable` / `smartVision`).
    Lite,
    /// Every other module.
    Rich,
}

impl Flavor {
    /// The schema file name under `toolchains/configcheck/`.
    pub(crate) fn schema(self) -> &'static str {
        match self {
            Flavor::Lite => LITE_SCHEMA,
            Flavor::Rich => RICH_SCHEMA,
        }
    }

    /// The flavor's own name, for a reading.
    #[allow(dead_code)] // 尚无调用者：产品渲染由 module_check::render_against 给标题，本读法保留给 flavor 自述
    pub(crate) fn name(self) -> &'static str {
        match self {
            Flavor::Lite => "lite",
            Flavor::Rich => "rich",
        }
    }
}

/// The module's declared device types.
///
/// `config.json` (FA) spells the field `module.deviceType`; `module.json5` (stage) spells the
/// same list `module.deviceTypes`. The upstream error handler reads `deviceTypes` first and
/// falls back to `deviceType` (`error-handlers.js`), so this does the same: a document either
/// spelling is read, and one of each is not a state the reference distinguishes either.
pub(crate) fn device_types(config: &Value) -> Vec<String> {
    let module = config.get("module");
    let list = module
        .and_then(|module| module.get("deviceTypes"))
        .or_else(|| module.and_then(|module| module.get("deviceType")));
    list.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Which schema judges this document: lite exactly when a lite device is declared.
pub(crate) fn flavor(config: &Value) -> Flavor {
    if device_types(config)
        .iter()
        .any(|device| LITE_DEVICE_TYPES.contains(&device.as_str()))
    {
        Flavor::Lite
    } else {
        Flavor::Rich
    }
}

/// Judge one parsed `config.json`.
///
/// A missing schema file is an optional SDK asset and skips the check, the same rule
/// `module_check::validate_file` applies to its own schemas.
pub(crate) fn check(
    sdk_root: &Path,
    runtime_os: &str,
    file: &Path,
    config: &Value,
    flavor: Flavor,
) -> Findings {
    let schema_path =
        module_check::toolchain_schema(sdk_root, runtime_os, SCHEMA_DIR, flavor.schema());
    let document = Document {
        schema: flavor.schema(),
        document: DOCUMENT,
        file: file.display().to_string(),
        value: config.clone(),
        strip: &[],
    };
    let mut findings = Findings::default();
    match module_check::validate_file(&schema_path, &document) {
        Ok(()) => {}
        Err(issues) => {
            let (kept, dropped_phone) = without_retired_phone(issues, config);
            if dropped_phone {
                findings.warnings.push(PHONE_NOTICE.to_string());
            }
            findings.issues = kept;
        }
    }
    findings
}

/// Judge one `config.json` on disk, naming it by this path.
pub(crate) fn check_file(sdk_root: &Path, runtime_os: &str, file: &Path) -> Findings {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) => return unreadable(file, &error),
    };
    let config: Value = match serde_json::from_str(&text) {
        Ok(config) => config,
        Err(error) => return unparseable(file, &error),
    };
    check(sdk_root, runtime_os, file, &config, flavor(&config))
}

/// The block a caller prints for these findings.
// 产品链未接：`cli/build.rs` 把 configcheck/syscapcheck/rescheck 三份 findings 合成一个
// `render_against` 块（标题带文档列表），本模块级标题目前只被本模块用例打印。
#[allow(dead_code)]
pub(crate) fn render(issues: &[SchemaIssue]) -> String {
    module_check::render_against(
        issues,
        "FA model config.json does not satisfy the SDK's configcheck schema",
    )
}

/// A document that exists but cannot be read is a finding, not a silent pass.
fn unreadable(file: &Path, error: &std::io::Error) -> Findings {
    Findings {
        issues: vec![SchemaIssue {
            schema: RICH_SCHEMA.to_string(),
            schema_path: String::new(),
            file: file.display().to_string(),
            document: DOCUMENT.to_string(),
            path: String::new(),
            field: "(root)".to_string(),
            expected: "a readable document".to_string(),
            actual: error.to_string(),
            message: format!("read {}: {error}", file.display()),
        }],
        warnings: Vec::new(),
    }
}

/// A document that exists but is not JSON is a finding too.
fn unparseable(file: &Path, error: &serde_json::Error) -> Findings {
    Findings {
        issues: vec![SchemaIssue {
            schema: RICH_SCHEMA.to_string(),
            schema_path: String::new(),
            file: file.display().to_string(),
            document: DOCUMENT.to_string(),
            path: String::new(),
            field: "(root)".to_string(),
            expected: "a JSON document".to_string(),
            actual: error.to_string(),
            message: format!("parse {}: {error}", file.display()),
        }],
        warnings: Vec::new(),
    }
}

/// Drop the findings the reference drops: the ones about a `phone` deviceType entry.
///
/// Upstream compares the array index the instance path carries with `deviceType.indexOf("phone")`;
/// here the same position is read off the JSON pointer (`/module/deviceType/<i>`), and the
/// document decides which index holds `phone` (`error-handlers.js` reads the same document).
fn without_retired_phone(issues: Vec<SchemaIssue>, config: &Value) -> (Vec<SchemaIssue>, bool) {
    let retired: BTreeSet<usize> = device_types(config)
        .iter()
        .enumerate()
        .filter(|(_, device)| device.as_str() == "phone")
        .map(|(index, _)| index)
        .collect();
    if retired.is_empty() {
        return (issues, false);
    }
    let mut dropped = false;
    let kept = issues
        .into_iter()
        .filter(|issue| match device_type_index(&issue.path) {
            Some(index) if retired.contains(&index) => {
                dropped = true;
                false
            }
            _ => true,
        })
        .collect();
    (kept, dropped)
}

/// The array index a `/module/deviceType/<i>`-style path names, when it names one.
fn device_type_index(path: &str) -> Option<usize> {
    let mut segments = path.trim_start_matches('/').split('/');
    while let Some(segment) = segments.next() {
        if segment == "deviceType" || segment == "deviceTypes" {
            return segments.next().and_then(|index| index.parse().ok());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        check, check_file, device_type_index, device_types, flavor, render, Flavor, LITE_SCHEMA,
        PHONE_NOTICE, RICH_SCHEMA, SCHEMA_DIR,
    };
    use serde_json::json;

    /// Lay down the schema the check reads, under the layout
    /// `module_check::toolchain_schema` expects.
    fn write_schema(root: &Path, runtime_os: &str, name: &str, schema: &serde_json::Value) {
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
        std::fs::write(dir.join(name), schema.to_string()).unwrap();
    }

    use std::path::Path;

    /// A module declaring a lite device is judged by the lite schema, everything else by the
    /// rich one -- the upstream `hasLiteDevice` branch.
    #[test]
    fn a_lite_device_selects_the_lite_schema() {
        assert_eq!(
            flavor(&json!({"module": {"deviceType": ["default", "liteWearable"]}})),
            Flavor::Lite
        );
        assert_eq!(
            flavor(&json!({"module": {"deviceType": ["smartVision"]}})),
            Flavor::Lite
        );
        assert_eq!(
            flavor(&json!({"module": {"deviceType": ["default", "tablet"]}})),
            Flavor::Rich
        );
        // The stage spelling of the same list.
        assert_eq!(
            flavor(&json!({"module": {"deviceTypes": ["liteWearable"]}})),
            Flavor::Lite
        );
        assert_eq!(flavor(&json!({"module": {}})), Flavor::Rich);
        assert_eq!(Flavor::Lite.schema(), LITE_SCHEMA);
        assert_eq!(Flavor::Rich.schema(), RICH_SCHEMA);
    }

    /// A conforming document passes against the SDK's own schema shape.
    #[test]
    fn a_conforming_config_passes() {
        let root = std::env::temp_dir().join(format!("hvolt-config-ok-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "required": ["app", "deviceConfig", "module"],
            "properties": {
                "module": {
                    "type": "object",
                    "required": ["deviceType"],
                    "properties": {"deviceType": {"type": "array", "items": {"enum": ["default"]}}}
                }
            }
        });
        write_schema(&root, "OpenHarmony", RICH_SCHEMA, &schema);
        let config = json!({
            "app": {},
            "deviceConfig": {},
            "module": {"deviceType": ["default"]}
        });
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("config.json"),
            &config,
            Flavor::Rich,
        );
        assert!(findings.is_clean(), "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A violation names the file, the declaration path, the expectation and the value found.
    #[test]
    fn a_violation_carries_the_declaration_path() {
        let root = std::env::temp_dir().join(format!("hvolt-config-bad-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "properties": {
                "module": {
                    "type": "object",
                    "properties": {"deviceType": {"type": "array", "items": {"enum": ["default"]}}}
                }
            }
        });
        write_schema(&root, "OpenHarmony", RICH_SCHEMA, &schema);
        let config = json!({"module": {"deviceType": ["bogus"]}});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("entry/src/main/config.json"),
            &config,
            Flavor::Rich,
        );
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        let issue = &findings.issues[0];
        assert_eq!(issue.document, "config.json");
        assert_eq!(issue.path, "/module/deviceType/0");
        assert_eq!(issue.field, "module.device_type[0]");
        assert!(issue.expected.contains("default"), "{}", issue.expected);
        assert_eq!(issue.actual, "\"bogus\"");
        let text = render(&findings.issues);
        assert!(text.contains("config.json"), "{text}");
        assert!(text.contains("bogus"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The `phone` finding is dropped and the reference's warning is emitted instead, exactly
    /// as `removeLegacyPhoneSupport` does.
    #[test]
    fn a_retired_phone_device_warns_instead_of_failing() {
        let root = std::env::temp_dir().join(format!("hvolt-config-phone-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "properties": {
                "module": {
                    "type": "object",
                    "properties": {
                        "deviceType": {"type": "array", "items": {"enum": ["default", "tablet"]}}
                    }
                }
            }
        });
        write_schema(&root, "OpenHarmony", RICH_SCHEMA, &schema);
        let config = json!({"module": {"deviceType": ["default", "phone"]}});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("config.json"),
            &config,
            Flavor::Rich,
        );
        assert!(findings.is_clean(), "{:?}", findings.issues);
        assert_eq!(findings.warnings, vec![PHONE_NOTICE.to_string()]);
        // The same document with an undeclared device type still fails: only `phone` is dropped.
        let config = json!({"module": {"deviceType": ["default", "bogus"]}});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("config.json"),
            &config,
            Flavor::Rich,
        );
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        assert!(findings.warnings.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The document is read from disk, and an unparseable one is a finding rather than panic.
    #[test]
    fn an_unparseable_config_is_a_finding() {
        let root = std::env::temp_dir().join(format!("hvolt-config-parse-{}", std::process::id()));
        write_schema(
            &root,
            "OpenHarmony",
            RICH_SCHEMA,
            &json!({"type": "object"}),
        );
        let file = root.join("config.json");
        std::fs::write(&file, "{ not json").unwrap();
        let findings = check_file(&root, "OpenHarmony", &file);
        assert_eq!(findings.issues.len(), 1, "{:?}", findings.issues);
        assert!(
            findings.issues[0].message.contains("parse"),
            "{:?}",
            findings.issues
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A missing schema file skips the check: an SDK without the `configcheck` directory must
    /// not fail a project.
    #[test]
    fn a_missing_schema_skips_the_check() {
        let root = std::env::temp_dir().join(format!("hvolt-config-none-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let config = json!({"module": {"deviceType": ["bogus"]}});
        let findings = check(
            &root,
            "OpenHarmony",
            Path::new("config.json"),
            &config,
            Flavor::Rich,
        );
        assert!(findings.is_clean(), "{:?}", findings.issues);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Device types are read from either spelling, in document order.
    #[test]
    fn device_types_keep_their_document_order() {
        assert_eq!(
            device_types(&json!({"module": {"deviceType": ["tablet", "default"]}})),
            vec!["tablet".to_string(), "default".to_string()]
        );
        assert!(device_types(&json!({"app": {}})).is_empty());
        assert_eq!(device_type_index("/module/deviceType/1"), Some(1));
        assert_eq!(device_type_index("/module/deviceTypes/0"), Some(0));
        assert_eq!(device_type_index("/module/abilities/0"), None);
    }
}
