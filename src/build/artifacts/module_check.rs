//! Validate the documents a build generates against the SDK's own modulecheck schemas.
//!
//! The schemas ship with the SDK (`toolchains/modulecheck/*.json`), so the rules stay those of
//! the platform hvolt builds for instead of a copy that drifts. Reading them per build costs a
//! few file reads; keeping a copy would trade that for a silent disagreement with a newer SDK.
//!
//! Two measured differences separate a packaged document from the schema's source form, and
//! both are handled by stripping before the rest of the document is judged:
//!
//! * hvigor writes numeric ids where the source declares references (`labelId` beside `label`,
//!   `descriptionId`, ...) and stamps the build (`buildMode`, `compileSdkVersion`, ...). The
//!   schemas describe the source form, so [`PACKAGED_ONLY`] keys are removed first.
//! * A packaged `route_map.json` entry carries `ohmurl` / `bundleName` / `moduleName`, which the
//!   installer resolves through (`res_compile::write_route_map`) but the source-form schema's
//!   `propertyNames` enum does not list; [`ROUTE_MAP_PACKAGED_ONLY`] removes them the same way.
//!
//! [`SCHEMAS`] accounts for every schema the SDK ships (`openharmony` 20, `hms` 5) and for the
//! document the build generates against it. It is the comparison with the upstream schema set:
//! a schema a newer SDK adds is reported as unknown by [`unknown_schemas`] instead of being
//! silently ignored, and a schema whose own goldens contradict it is recorded as such rather
//! than enforced.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One schema violation in the form a build diagnostic needs: which file, which declaration
/// path, what the schema wanted and what the document carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SchemaIssue {
    /// Schema file name (`module.json`, `pages.json`, ...).
    pub(crate) schema: String,
    /// Where in the schema the constraint sits (JSON pointer).
    pub(crate) schema_path: String,
    /// The document file a person opens.
    pub(crate) file: String,
    /// The document's name in the build (`module.json`, `app.json`, `main_pages.json`, ...).
    pub(crate) document: String,
    /// Where in the document the finding sits (JSON pointer).
    pub(crate) path: String,
    /// The same position as the declaration that writes it (`module.type`, `abilities[0].label`).
    pub(crate) field: String,
    /// The constraint the schema states.
    pub(crate) expected: String,
    /// What the document carried there.
    pub(crate) actual: String,
    /// The validator's own sentence.
    pub(crate) message: String,
}

impl SchemaIssue {
    /// One line for the console: file, declaration path, expectation, and what was there.
    pub(crate) fn line(&self) -> String {
        format!(
            "{}: {} — expected {}, found {} ({})",
            self.file, self.field, self.expected, self.actual, self.message
        )
    }

    /// The same facts without the file, for a diagnostic's cause detail.
    pub(crate) fn detail(&self) -> String {
        format!(
            "{} at {}: expected {}; actual {}; schema {} at {}",
            self.document, self.path, self.expected, self.actual, self.schema, self.schema_path
        )
    }
}

/// One document handed to the checker.
pub(crate) struct Document<'a> {
    /// Schema file name under `toolchains/modulecheck/`.
    pub(crate) schema: &'a str,
    /// How the build names the document (`pages.json` for `main_pages.json`).
    pub(crate) document: &'a str,
    /// The file the finding points at.
    pub(crate) file: String,
    /// The document's parsed JSON.
    pub(crate) value: Value,
    /// Keys written by the packager that the source-form schema does not list; removed at every
    /// object level before the rest is judged.
    pub(crate) strip: &'a [&'a str],
}

/// What the build does with one schema the SDK ships.
pub(crate) enum Coverage {
    /// The build writes this document and validates it.
    Generated { document: &'static str },
    /// The build writes this document; the packager's own keys are stripped before judging.
    GeneratedWithPackagedKeys {
        document: &'static str,
        stripped: &'static [&'static str],
    },
    /// A `$ref` target inside another schema; validating the parent covers it.
    Inner { parent: &'static str },
    /// Every golden in the tree contradicts the schema, so validating would reject a document
    /// the reference itself writes. Recorded, not enforced.
    ReferenceContradicts { why: &'static str },
    /// hvolt does not generate this document at all.
    NotGenerated { why: &'static str },
}

/// One row of [`SCHEMAS`].
pub(crate) struct SchemaCoverage {
    pub(crate) name: &'static str,
    pub(crate) coverage: Coverage,
}

/// Keys a packaged `route_map.json` entry carries on top of the source form.
pub(crate) const ROUTE_MAP_PACKAGED_ONLY: [&str; 3] = ["ohmurl", "bundleName", "moduleName"];

/// Every schema the SDK's `toolchains/modulecheck/` ships (20 under `openharmony`, the five the
/// `hms` copy carries are all here too), and what the build does with it.
///
/// The mapping is the upstream comparison in one table: five schemas judge a generated
/// document, one is contradicted by the reference's own goldens, two are `$ref` targets, and the
/// remaining twelve describe documents hvolt does not generate.
pub(crate) const SCHEMAS: [SchemaCoverage; 20] = [
    SchemaCoverage {
        name: "module.json",
        coverage: Coverage::Generated {
            document: "module.json",
        },
    },
    SchemaCoverage {
        name: "app.json",
        coverage: Coverage::Generated {
            document: "app.json",
        },
    },
    SchemaCoverage {
        name: "pages.json",
        coverage: Coverage::Generated {
            document: "pages.json",
        },
    },
    SchemaCoverage {
        name: "routerMap.json",
        coverage: Coverage::GeneratedWithPackagedKeys {
            document: "routerMap.json",
            stripped: &ROUTE_MAP_PACKAGED_ONLY,
        },
    },
    SchemaCoverage {
        name: "forms.json",
        coverage: Coverage::Generated {
            document: "forms.json",
        },
    },
    SchemaCoverage {
        name: "insightIntent.json",
        coverage: Coverage::ReferenceContradicts {
            why: "every hvigor golden in the tree writes `extractInsightIntents` \
                  (fixtures/user-intent/golden/insight_intent.json, fixtures/state-decorators/\
                  actual/insight_intent.json), while this schema's propertyNames allows only \
                  `insightIntents` / `insightIntentsSrcEntry`; enforcing it would reject a \
                  document the reference itself writes",
        },
    },
    SchemaCoverage {
        name: "insightIntentInner.json",
        coverage: Coverage::Inner {
            parent: "insightIntent.json",
        },
    },
    SchemaCoverage {
        name: "appStartupInner.json",
        coverage: Coverage::Inner {
            parent: "appStartup.json",
        },
    },
    SchemaCoverage {
        name: "appStartup.json",
        coverage: Coverage::NotGenerated {
            why: "the reference's appStartup task writes `resources/base/profile/app_startup.json`; hvolt has no startup-task model",
        },
    },
    SchemaCoverage {
        name: "agentCard.json",
        coverage: Coverage::NotGenerated {
            why: "agent cards are an `agentCard` extension config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "arkDataSchema.json",
        coverage: Coverage::NotGenerated {
            why: "data-share schema config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "commonEvents.json",
        coverage: Coverage::NotGenerated {
            why: "static common-event config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "configuration.json",
        coverage: Coverage::NotGenerated {
            why: "app configuration profile; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "crossAppSharedConfig.json",
        coverage: Coverage::NotGenerated {
            why: "cross-app shared data config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "customUtds.json",
        coverage: Coverage::NotGenerated {
            why: "custom uniform-type-descriptor config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "distroFilter.json",
        coverage: Coverage::NotGenerated {
            why: "FA-model distribution filter; hvolt builds stage-model packages only",
        },
    },
    SchemaCoverage {
        name: "menu.json",
        coverage: Coverage::NotGenerated {
            why: "file-context menu config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "shortcuts.json",
        coverage: Coverage::NotGenerated {
            why: "shortcut config; hvolt does not generate one",
        },
    },
    SchemaCoverage {
        name: "startWindow.json",
        coverage: Coverage::NotGenerated {
            why: "start-window profile; hvolt's start-window values stay in the ability block",
        },
    },
    SchemaCoverage {
        name: "themeConfig.json",
        coverage: Coverage::NotGenerated {
            why: "system-theme profile; hvolt does not generate one",
        },
    },
];

/// Fields the packaged manifest carries that the SDK schema files describe only in their
/// source form (description / icon / label). hvigor writes the id form after restool assigns
/// them, so the packaged document is expected to hold these keys while the schema lists the
/// source keys. Removing them here keeps the rest of the document under the same strict check.
const PACKAGED_ONLY: [&str; 17] = [
    "compileMode",
    "packageName",
    // The ark version string. hvigor's golden carries it on every module, but the schemas
    // branch lists a 28-name allow-list that omits it; judging the document
    // against a list the reference itself does not honour would fail a manifest hvigor accepts.
    "virtualMachine",
    "descriptionId",
    "iconId",
    "labelId",
    "startWindowBackgroundId",
    "startWindowIconId",
    "reasonId",
    // app.json: the build stamp written into the packaged document.
    "buildMode",
    "compileSdkType",
    "compileSdkVersion",
    "minMinorAPIVersion",
    "minPatchAPIVersion",
    "targetMinorAPIVersion",
    "targetPatchAPIVersion",
    // hvigor's golden carries it on every module that declares an insight intent; the
    // schema's allow-list omits it for the same reason it omits `virtualMachine`.
    "hasInsightIntent",
];

/// Where the SDK keeps the schemas its own validator uses.
///
/// `sdk_root` is the store root, so the version is reached through the `default` link, and the
/// toolchain matches the runtime the project targets — the hms copy carries the stricter rules.
fn schema_dir(sdk_root: &Path, runtime_os: &str) -> PathBuf {
    toolchains_dir(sdk_root, runtime_os).join("modulecheck")
}

/// The `toolchains/` directory of the toolchain the runtime selects.
///
/// `modulecheck` is not the only schema directory the SDK ships: `configcheck` (FA model
/// `config.json`), `rescheck` (the `id_defined` id map) and `syscapcheck` (`syscap.json`) each
/// carry their own schemas beside it. They are the same kind of check -- one document, one
/// schema file, the same [`SchemaIssue`] -- so the directory walk lives here once instead of in
/// each caller.
pub(crate) fn toolchains_dir(sdk_root: &Path, runtime_os: &str) -> PathBuf {
    let toolchain = if crate::support::config::is_open_harmony(runtime_os) {
        "openharmony"
    } else {
        "hms"
    };
    sdk_root.join("default").join(toolchain).join("toolchains")
}

/// One schema file under a named `toolchains/` subdirectory (`modulecheck`, `configcheck`,
/// `rescheck`, `syscapcheck`).
pub(crate) fn toolchain_schema(
    sdk_root: &Path,
    runtime_os: &str,
    directory: &str,
    name: &str,
) -> PathBuf {
    toolchains_dir(sdk_root, runtime_os)
        .join(directory)
        .join(name)
}

fn schema_path(sdk_root: &Path, runtime_os: &str, schema_name: &str) -> PathBuf {
    schema_dir(sdk_root, runtime_os).join(schema_name)
}

/// The documents a build generates, with the schema that judges each and the packager-only keys
/// to strip before judging.
///
/// Callers iterate this instead of restating the mapping: adding a schema to [`SCHEMAS`] is what
/// makes a build validate its document. The rows are `(schema, document, strip)`.
pub(crate) fn document_plan() -> Vec<(&'static str, &'static str, &'static [&'static str])> {
    let known: BTreeSet<&str> = SCHEMAS.iter().map(|row| row.name).collect();
    let mut plan = Vec::new();
    for row in &SCHEMAS {
        match &row.coverage {
            Coverage::Generated { document } => plan.push((row.name, *document, &[][..])),
            Coverage::GeneratedWithPackagedKeys { document, stripped } => {
                plan.push((row.name, *document, *stripped))
            }
            Coverage::Inner { parent } => {
                debug_assert!(
                    known.contains(parent),
                    "inner parent {parent} is not a schema"
                );
            }
            Coverage::ReferenceContradicts { why } => debug_assert!(!why.is_empty()),
            Coverage::NotGenerated { why } => debug_assert!(!why.is_empty()),
        }
    }
    plan
}

/// The schema files this SDK's toolchain ships, sorted.
///
/// An SDK without a modulecheck directory (an OpenHarmony-only install carries no `hms` copy)
/// reports an empty set rather than an error: the check is skipped there, as [`check`] does.
pub(crate) fn inventory(sdk_root: &Path, runtime_os: &str) -> Result<Vec<String>, String> {
    let dir = schema_dir(sdk_root, runtime_os);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

/// Schemas only the commercial toolchain ships. The declared set is the OpenHarmony twenty; the
/// `hms` copy adds these, and a document hvolt does not generate is treated the same here.
pub(crate) const HMS_ONLY: [(&str, &str); 1] = [(
    "easy_go.json",
    "hms-only easy-go configuration; hvolt does not generate one",
)];

/// Schemas this build has no mapping for: a newer SDK's addition, reported instead of being
/// silently ignored.
pub(crate) fn unknown_schemas(sdk_root: &Path, runtime_os: &str) -> Result<Vec<String>, String> {
    let known: BTreeSet<&str> = SCHEMAS
        .iter()
        .map(|row| row.name)
        .chain(HMS_ONLY.iter().map(|(name, _)| *name))
        .collect();
    Ok(inventory(sdk_root, runtime_os)?
        .into_iter()
        .filter(|name| !known.contains(name.as_str()))
        .collect())
}

/// `camelCase` -> `snake_case`, the rule `parse_module`/`parse_app` read toml with.
fn snake(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len() + 4);
    for (i, ch) in segment.char_indices() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

/// `/abilities/0/label` -> `abilities[0].label`, so a report names the field a person wrote.
fn toml_key(instance_path: &str) -> String {
    let mut out = String::new();
    for segment in instance_path.trim_start_matches('/').split('/') {
        if segment.is_empty() {
            continue;
        }
        if let Ok(index) = segment.parse::<usize>() {
            out.push_str(&format!("[{index}]"));
            continue;
        }
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(&snake(segment));
    }
    if out.is_empty() {
        "(root)".to_string()
    } else {
        out
    }
}

/// The value a JSON pointer names, with the `~1`/`~0` escapes the validator emits undone.
fn pointer_get<'a>(value: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer.is_empty() {
        return Some(value);
    }
    let mut current = value;
    for segment in pointer.trim_start_matches('/').split('/') {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        current = match current {
            Value::Object(map) => map.get(&segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

/// A compact rendering of one JSON value for a diagnostic line.
fn compact(value: &Value, limit: usize) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "<unprintable>".to_string());
    if text.chars().count() <= limit {
        return text;
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// What one document check answers: the violations a caller reports, and the notes the
/// reference prints without failing.
///
/// The `modulecheck` entry answers `Result` instead because it has no notes to carry; a check
/// that can both fail a document and warn about it (`config_check`'s retired `phone` device
/// type) needs the two halves side by side.
#[derive(Debug, Default)]
pub(crate) struct Findings {
    /// Every violation; empty when the document conforms.
    pub(crate) issues: Vec<SchemaIssue>,
    /// Notes the reference prints but does not fail on.
    pub(crate) warnings: Vec<String>,
}

impl Findings {
    /// Whether the document conforms (whatever warnings it earned).
    // 产品链未接：产品侧（`src/cli/build.rs`）直接读 `findings.issues` 判空、把 issues 交
    // `module_check::render_against` 统一渲染，不经过这个判据；该访问器目前只被
    // config_check/res_check/syscap_check 的用例调用。保留为「文档是否合规」的唯一读法。
    #[allow(dead_code)]
    pub(crate) fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }
}

/// The constraint a schema keyword states, in words a diagnostic can print.
fn expectation(keyword: &str, node: &Value) -> String {
    match keyword {
        "enum" => format!("one of {}", compact(node, 200)),
        "const" => compact(node, 80),
        "type" => format!("type {}", compact(node, 80)),
        "required" => format!("the required field(s) {}", compact(node, 200)),
        "pattern" => format!("text matching {}", compact(node, 120)),
        "propertyNames" => format!("a property name among {}", compact(node, 200)),
        "additionalProperties" => "no undeclared properties".to_string(),
        "uniqueItems" => "unique items".to_string(),
        other => format!("{other} {}", compact(node, 160)),
    }
}

/// `/abilities/0/label`-style instance paths; the validator's own message names the keyword, so
/// the keyword is read back from the schema path's last non-index segment.
fn keyword_of(schema_path: &str) -> &str {
    schema_path
        .rsplit('/')
        .find(|segment| !segment.is_empty() && segment.parse::<u32>().is_err())
        .unwrap_or("")
}

/// Strip the packager's keys and the caller's own packaged-only keys at every object level.
fn strip_packaged_only(value: &mut Value, extra: &[&str]) {
    match value {
        Value::Object(map) => {
            for key in PACKAGED_ONLY {
                map.remove(key);
            }
            for key in extra {
                map.remove(*key);
            }
            // virtualMachine carries the ark version (ark13.0.1.0) in the packaged manifest and
            // hvigor's golden writes it the same way; the schema only lists the bare name.
            if let Some(Value::String(text)) = map.get("virtualMachine") {
                if text.starts_with("ark") && text != "ark" {
                    map.insert(
                        "virtualMachine".to_string(),
                        Value::String("ark".to_string()),
                    );
                }
            }
            for child in map.values_mut() {
                strip_packaged_only(child, extra);
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                strip_packaged_only(item, extra);
            }
        }
        _ => {}
    }
}

/// Check one generated document against the schema that describes it.
///
/// Fails with every violation at once, each naming the document, the declaration path, the
/// schema constraint and the value found. A missing schema file is an optional SDK asset and
/// skips the check (an OpenHarmony-only SDK carries no `hms` copy); any other read error is a
/// finding, because a schema that exists but cannot be read must not silently pass.
pub(crate) fn check(
    sdk_root: &Path,
    runtime_os: &str,
    document: &Document<'_>,
) -> Result<(), Vec<SchemaIssue>> {
    validate_file(
        &schema_path(sdk_root, runtime_os, document.schema),
        document,
    )
}

/// Judge one document against one schema file, wherever the SDK keeps it.
///
/// The `modulecheck` entry ([`check`]) is this function with the schema file its table names;
/// the FA `config.json` (`config_check`), resource id map (`res_check`) and `syscap.json`
/// (`syscap_check`) checks are the same call with their own schema file.
pub(crate) fn validate_file(path: &Path, document: &Document<'_>) -> Result<(), Vec<SchemaIssue>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(vec![SchemaIssue {
                schema: document.schema.to_string(),
                schema_path: String::new(),
                file: document.file.clone(),
                document: document.document.to_string(),
                path: String::new(),
                field: "(root)".to_string(),
                expected: "a readable schema".to_string(),
                actual: error.to_string(),
                message: format!("read {}: {error}", path.display()),
            }])
        }
    };
    let schema: Value = match serde_json::from_str(&text) {
        Ok(schema) => schema,
        Err(error) => {
            return Err(vec![SchemaIssue {
                schema: document.schema.to_string(),
                schema_path: String::new(),
                file: document.file.clone(),
                document: document.document.to_string(),
                path: String::new(),
                field: "(root)".to_string(),
                expected: "a parseable JSON schema".to_string(),
                actual: error.to_string(),
                message: format!("parse {}: {error}", path.display()),
            }])
        }
    };
    let mut judged = document.value.clone();
    strip_packaged_only(&mut judged, document.strip);
    let validator = match jsonschema::validator_for(&schema) {
        Ok(validator) => validator,
        Err(error) => {
            return Err(vec![SchemaIssue {
                schema: document.schema.to_string(),
                schema_path: String::new(),
                file: document.file.clone(),
                document: document.document.to_string(),
                path: String::new(),
                field: "(root)".to_string(),
                expected: "a schema the validator accepts".to_string(),
                actual: error.to_string(),
                message: format!("build a validator from {}: {error}", path.display()),
            }])
        }
    };

    let mut issues: Vec<SchemaIssue> = Vec::new();
    for error in validator.iter_errors(&judged) {
        let path_at = error.instance_path().to_string();
        let schema_at = error.schema_path().to_string();
        let keyword = keyword_of(&schema_at);
        let kind = error.kind();
        let expected = pointer_get(&schema, &schema_at)
            .map(|node| expectation(keyword, node))
            .unwrap_or_else(|| "the constraint the validator reports".to_string());
        // A missing required property has nothing at the position the validator names, so its
        // "actual" is absence rather than the object that lacked it.
        let actual = if matches!(
            kind,
            jsonschema::error::ValidationErrorKind::Required { .. }
        ) {
            "(absent)".to_string()
        } else {
            pointer_get(&judged, &path_at)
                .map(|value| compact(value, 120))
                .unwrap_or_else(|| "(absent)".to_string())
        };
        let mut field = toml_key(&path_at);
        // The validator names the missing property in its error kind, so the field path ends in
        // the key a person has to add rather than in the object that lacked it.
        if let jsonschema::error::ValidationErrorKind::Required { property } = kind {
            if let Some(missing) = property.as_str() {
                field = if field == "(root)" {
                    missing.to_string()
                } else {
                    format!("{field}.{missing}")
                };
            }
        }
        issues.push(SchemaIssue {
            schema: document.schema.to_string(),
            schema_path: schema_at,
            file: document.file.clone(),
            document: document.document.to_string(),
            path: path_at,
            field,
            expected,
            actual,
            message: error.to_string(),
        });
    }
    if issues.is_empty() {
        return Ok(());
    }
    issues.sort_by(|left, right| {
        (&left.file, &left.path, &left.schema_path).cmp(&(
            &right.file,
            &right.path,
            &right.schema_path,
        ))
    });
    Err(issues)
}

/// The console block for a set of findings: one line each, with the schema that rejected it.
pub(crate) fn render(issues: &[SchemaIssue]) -> String {
    render_against(
        issues,
        "generated document(s) do not satisfy the SDK's modulecheck schema(s)",
    )
}

/// The same console block for any schema directory's findings.
///
/// `configcheck`, `rescheck` and `syscapcheck` answer [`SchemaIssue`] too, so they render
/// through here with their own subject instead of each restating the block.
pub(crate) fn render_against(issues: &[SchemaIssue], subject: &str) -> String {
    let mut out = format!("{} {subject}:", issues.len());
    for issue in issues {
        out.push_str("\n  ");
        out.push_str(&issue.line());
        out.push_str(&format!(" [schema {}]", issue.schema));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        check, inventory, snake, toml_key, unknown_schemas, Coverage, Document, SchemaIssue,
        HMS_ONLY, SCHEMAS,
    };
    use serde_json::json;

    /// Lay down the SDK-side schema the check reads, under the layout `schema_path` expects.
    fn write_schema(
        root: &std::path::Path,
        runtime_os: &str,
        name: &str,
        schema: &serde_json::Value,
    ) {
        let toolchain = if crate::support::config::is_open_harmony(runtime_os) {
            "openharmony"
        } else {
            "hms"
        };
        let dir = root
            .join("default")
            .join(toolchain)
            .join("toolchains")
            .join("modulecheck");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), schema.to_string()).unwrap();
    }

    fn document<'a>(
        schema: &'a str,
        name: &'a str,
        file: &str,
        value: serde_json::Value,
    ) -> Document<'a> {
        Document {
            schema,
            document: name,
            file: file.to_string(),
            value,
            strip: &[],
        }
    }

    /// An SDK that ships no modulecheck copy must not fail the build: this is the shape an
    /// OpenHarmony-only SDK has, and it used to abort every build with a read error.
    #[test]
    fn a_missing_schema_skips_the_check() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-none-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let doc = document(
            "module.json",
            "module.json",
            "module.json",
            json!({"name": "entry"}),
        );
        assert!(check(&root, "OpenHarmony", &doc).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A conforming manifest passes against the SDK's own schema.
    #[test]
    fn a_conforming_manifest_passes() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-ok-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "required": ["name"],
            "properties": {"name": {"type": "string"}}
        });
        write_schema(&root, "OpenHarmony", "module.json", &schema);
        let doc = document(
            "module.json",
            "module.json",
            "module.json",
            json!({"name": "entry"}),
        );
        assert!(check(&root, "OpenHarmony", &doc).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A violation carries the file, the declaration path, the expectation and the value found,
    /// not just the validator's prose: those are the fields a diagnostic consumer needs.
    #[test]
    fn a_violation_carries_file_path_expected_and_actual() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-bad-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "properties": {
                "module": {
                    "type": "object",
                    "properties": {"type": {"type": "string", "enum": ["entry", "feature"]}}
                }
            }
        });
        write_schema(&root, "OpenHarmony", "module.json", &schema);
        let doc = document(
            "module.json",
            "module.json",
            "build/module.json",
            json!({"module": {"type": "bogus"}}),
        );
        let issues = check(&root, "OpenHarmony", &doc).expect_err("bogus type must fail");
        assert_eq!(issues.len(), 1);
        let issue = &issues[0];
        assert_eq!(issue.file, "build/module.json");
        assert_eq!(issue.document, "module.json");
        assert_eq!(issue.schema, "module.json");
        assert_eq!(issue.path, "/module/type");
        assert_eq!(issue.field, "module.type");
        assert!(issue.expected.contains("entry"), "{}", issue.expected);
        assert!(issue.expected.contains("feature"), "{}", issue.expected);
        assert_eq!(issue.actual, "\"bogus\"");
        let line = issue.line();
        assert!(line.contains("build/module.json"), "{line}");
        assert!(line.contains("module.type"), "{line}");
        assert!(issue.detail().contains("expected"), "{}", issue.detail());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A missing required field names the field, not only the object that lacked it.
    #[test]
    fn a_missing_required_field_ends_the_path_in_the_key() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-req-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "properties": {
                "module": {"type": "object", "required": ["name"]}
            }
        });
        write_schema(&root, "OpenHarmony", "module.json", &schema);
        let doc = document(
            "module.json",
            "module.json",
            "module.json",
            json!({"module": {}}),
        );
        let issues = check(&root, "OpenHarmony", &doc).expect_err("missing name must fail");
        assert_eq!(issues[0].field, "module.name");
        assert!(
            issues[0].expected.contains("name"),
            "{}",
            issues[0].expected
        );
        assert_eq!(issues[0].actual, "(absent)");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Array indexes survive the mapping: the report names `abilities[0].label`.
    #[test]
    fn array_indexes_survive_the_mapping() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-arr-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "properties": {
                "abilities": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {"label": {"type": "string"}}
                    }
                }
            }
        });
        write_schema(&root, "OpenHarmony", "module.json", &schema);
        let doc = document(
            "module.json",
            "module.json",
            "module.json",
            json!({"abilities": [{"label": 42}]}),
        );
        let issues = check(&root, "OpenHarmony", &doc).expect_err("integer label must fail");
        assert_eq!(issues[0].path, "/abilities/0/label");
        assert_eq!(issues[0].field, "abilities[0].label");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The packaged document's packager-written keys are stripped before judging: the schema's
    /// `propertyNames` allow-list describes the source form only.
    #[test]
    fn packaged_only_keys_do_not_fail_the_source_form_schema() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-pack-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "properties": {
                "app": {
                    "type": "object",
                    "propertyNames": {"enum": ["bundleName", "label"]},
                    "properties": {
                        "bundleName": {"type": "string"},
                        "label": {"type": "string"}
                    }
                }
            }
        });
        write_schema(&root, "OpenHarmony", "app.json", &schema);
        let doc = document(
            "app.json",
            "app.json",
            "module.json",
            json!({"app": {"bundleName": "com.example.x", "label": "$string:app_name", "labelId": 1}}),
        );
        assert!(check(&root, "OpenHarmony", &doc).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A packaged `route_map.json` entry carries the installer's fields; the schema lists the
    /// source form, so the caller strips them and the rest is still checked.
    #[test]
    fn route_map_packaged_keys_are_stripped_from_every_entry() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-route-{}", std::process::id()));
        let schema = json!({
            "type": "object",
            "required": ["routerMap"],
            "properties": {
                "routerMap": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "propertyNames": {"enum": ["name", "pageSourceFile", "buildFunction"]},
                        "required": ["name", "pageSourceFile", "buildFunction"],
                        "properties": {
                            "name": {"type": "string"},
                            "pageSourceFile": {"type": "string"},
                            "buildFunction": {"type": "string"}
                        }
                    }
                }
            }
        });
        write_schema(&root, "OpenHarmony", "routerMap.json", &schema);
        let value = json!({"routerMap": [{
            "name": "Detail",
            "pageSourceFile": "src/main/ets/pages/Detail.ets",
            "buildFunction": "DetailBuilder",
            "ohmurl": "@normalized:N&&&entry/src/main/ets/pages/Detail&",
            "bundleName": "com.example.x",
            "moduleName": "entry"
        }]});
        let mut doc = document(
            "routerMap.json",
            "routerMap.json",
            "route_map.json",
            value.clone(),
        );
        doc.strip = &super::ROUTE_MAP_PACKAGED_ONLY;
        assert!(check(&root, "OpenHarmony", &doc).is_ok());
        // Without the strip the packaged keys are reported, which is why the caller passes it.
        let unstripped = document("routerMap.json", "routerMap.json", "route_map.json", value);
        let issues = check(&root, "OpenHarmony", &unstripped).expect_err("packaged keys fail");
        assert!(
            issues.iter().any(|issue| issue.message.contains("ohmurl")),
            "{issues:?}"
        );
        assert!(
            issues.iter().all(|issue| issue.path == "/routerMap/0"),
            "{issues:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The coverage table is the upstream comparison: every schema the SDK ships is accounted
    /// for exactly once, and a schema a newer SDK adds is reported as unknown.
    #[test]
    fn every_shipped_schema_is_accounted_for() {
        let names: Vec<&str> = SCHEMAS.iter().map(|row| row.name).collect();
        assert_eq!(names.len(), 20, "{names:?}");
        let distinct: std::collections::BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(
            distinct.len(),
            names.len(),
            "duplicate schema row: {names:?}"
        );
        let mut documents = std::collections::BTreeSet::new();
        for row in &SCHEMAS {
            match &row.coverage {
                Coverage::Generated { document } => {
                    assert!(documents.insert(*document), "duplicate document {document}");
                }
                Coverage::GeneratedWithPackagedKeys { document, .. } => {
                    assert!(documents.insert(*document), "duplicate document {document}");
                }
                Coverage::Inner { parent } => {
                    assert!(names.contains(parent), "inner parent {parent} missing");
                }
                Coverage::ReferenceContradicts { why } => assert!(!why.is_empty()),
                Coverage::NotGenerated { why } => assert!(!why.is_empty()),
            }
        }
        assert_eq!(documents.len(), 5, "{documents:?}");
    }

    /// The plan a build iterates is the table's generated rows, strip lists included.
    #[test]
    fn the_document_plan_is_the_generated_rows_of_the_table() {
        let plan = super::document_plan();
        assert_eq!(plan.len(), 5, "{plan:?}");
        let names: Vec<&str> = plan.iter().map(|(_, document, _)| *document).collect();
        assert_eq!(
            names,
            [
                "module.json",
                "app.json",
                "pages.json",
                "routerMap.json",
                "forms.json"
            ]
        );
        let route = plan
            .iter()
            .find(|(schema, _, _)| *schema == "routerMap.json")
            .expect("routerMap row");
        assert_eq!(route.2, &super::ROUTE_MAP_PACKAGED_ONLY);
    }

    /// The `hms` toolchain ships one schema the OpenHarmony twenty do not (`easy_go.json`); it
    /// is accounted for, so a HarmonyOS build does not report it as unknown.
    #[test]
    fn the_hms_only_schema_is_accounted_for() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-hms-{}", std::process::id()));
        let schema = json!({"type": "object"});
        for row in &SCHEMAS {
            write_schema(&root, "HarmonyOS", row.name, &schema);
        }
        write_schema(&root, "HarmonyOS", "easy_go.json", &schema);
        assert!(unknown_schemas(&root, "HarmonyOS")
            .expect("unknown")
            .is_empty());
        assert!(!HMS_ONLY.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The inventory reads the toolchain the runtime selects and reports a newer schema the
    /// table does not know, which is the drift signal a build prints.
    #[test]
    fn a_schema_the_table_does_not_know_is_reported() {
        let root = std::env::temp_dir().join(format!("hvolt-schema-inv-{}", std::process::id()));
        let schema = json!({"type": "object"});
        for row in &SCHEMAS {
            write_schema(&root, "HarmonyOS", row.name, &schema);
        }
        write_schema(&root, "HarmonyOS", "brandNew.json", &schema);
        let names = inventory(&root, "HarmonyOS").expect("inventory");
        assert_eq!(names.len(), 21, "{names:?}");
        assert_eq!(
            unknown_schemas(&root, "HarmonyOS").expect("unknown"),
            vec!["brandNew.json".to_string()]
        );
        // A toolchain with no modulecheck directory reports the empty set, not an error.
        assert!(inventory(&root, "OpenHarmony").expect("empty").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A finding renders on one console line with the fact a reader can act on.
    #[test]
    fn a_rendered_block_names_the_schema_and_the_expectation() {
        let issues = vec![SchemaIssue {
            schema: "module.json".into(),
            schema_path: "/properties/module/properties/type/enum".into(),
            file: "build/module.json".into(),
            document: "module.json".into(),
            path: "/module/type".into(),
            field: "module.type".into(),
            expected: "one of [\"entry\",\"feature\"]".into(),
            actual: "\"bogus\"".into(),
            message: "is not one of the allowed values".into(),
        }];
        let text = super::render(&issues);
        assert!(text.contains("build/module.json"), "{text}");
        assert!(text.contains("module.type"), "{text}");
        assert!(text.contains("one of"), "{text}");
        assert!(text.contains("bogus"), "{text}");
        assert!(text.contains("schema module.json"), "{text}");
    }

    #[test]
    fn camel_case_maps_back_to_the_toml_key() {
        assert_eq!(snake("backgroundModes"), "background_modes");
        assert_eq!(snake("startWindowIcon"), "start_window_icon");
        assert_eq!(snake("name"), "name");
    }

    #[test]
    fn array_indexes_keep_their_brackets() {
        assert_eq!(toml_key("/abilities/0/label"), "abilities[0].label");
        assert_eq!(toml_key("/deviceTypes"), "device_types");
        assert_eq!(toml_key(""), "(root)");
    }
}
