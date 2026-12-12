//! `ts-checker-hooks`: the SDK's `since` and `syscap` rules, in Rust.
//!
//! The reference runs these two rules inside its TypeScript linter through the hook files
//! `<hms sdk>/ets/build-tools/ts-checker-hooks/since-checker.js` and `SyscapChecker.js`; the
//! linter side that calls them is `ets-loader`'s `fast_build/system_api/` (the `since` rule is
//! `SinceJSDocChecker` asking `checkSinceValue(minApiVersion, sdkVersion, Trigger)`, the syscap
//! rule is `SyscapWarningSuppressor` asking the white list). hvolt has both halves here:
//!
//! | module | what it ported |
//! |---|---|
//! | [`since`] | `checkSinceValue` / `checkAvailable` / `checkDistributionOSVersion` and the version map |
//! | [`syscap`] | `SyscapChecker.check` and the white-list lookup |
//! | [`table`] | where the SDK's two documents are read from |
//! | [`usage`] | which SDK declarations a project's sources reach |
//!
//! [`diagnose`] is the build's entry: it answers both rules for every API declaration a project
//! actually uses, and returns the findings the build prints and records. Both rules are
//! *warnings* — the reference reports them as `DiagnosticCategory.Warning` unless a project sets
//! `strictMode.apiCompatibilityCheck` to `error`, and a build that fails on them would refuse
//! packages the reference accepts.
//!
//! The `@Available` decorator rule (code `11706012`) and the suppressor chain that decides
//! whether a finding prints are implemented in `available.rs` and `suppress.rs`; both restate a
//! checker-driven upstream pass over source text, and both state their text-visible boundary.
//! The rules that decide availability — `checkSinceValue`, `checkDistributionOSVersion`,
//! `checkAvailable` and the full `SyscapChecker` surface — are all implemented.

pub(crate) mod available;
pub(crate) mod since;
pub(crate) mod suppress;
pub(crate) mod syscap;
pub(crate) mod table;
pub(crate) mod usage;

use std::path::{Path, PathBuf};

use crate::build::diagnostics::{BuildDiagnostic, Cause, Code, Group, Severity, Stage};

/// The code the reference gives a `since` finding: `api_check_define.js`'s
/// `SINCE_TAG_CHECK_ERROR` is `11706011`, and the console prints it as part of the diagnostic.
pub(crate) const SINCE_CODE: &str = "11706011";

/// Which hook produced a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    Since,
    Available,
    Syscap,
}

/// One finding, positioned in a project source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    /// The source path, relative to the project root when it is under it.
    pub(crate) source: String,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) rule: Rule,
    /// The API the finding is about, as its declaration names it.
    pub(crate) api: String,
    pub(crate) message: String,
}

/// What one build's hook run found.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)] // read once the build reports the hook run.
pub(crate) struct Summary {
    pub(crate) findings: Vec<Finding>,
    /// Source files the scan read.
    pub(crate) sources: usize,
    /// API references the scan resolved to a declaration.
    pub(crate) apis: usize,
    /// Where the since table came from (the SDK's document or the embedded snapshot).
    pub(crate) since_table: String,
    /// Where the white list came from.
    pub(crate) whitelist_table: String,
    /// Whether the white list carried no rules at all.
    pub(crate) whitelist_empty: bool,
}

/// Run both rules over the project's sources.
///
/// `sources` are the project's own `.ets`/`.ts` files; `compatible_sdk_version` is the project's
/// floor (`hvolt.toml`: `compatible_sdk_version`) and `device_types` the devices its modules
/// declare. A scan that resolves nothing (no SDK imports, no tables) is an empty summary, not a
/// failure: the reference linter also reports nothing when there is nothing to report.
pub(crate) fn diagnose(
    project_dir: &Path,
    sdk_root: &Path,
    sources: &[PathBuf],
    compatible_sdk_version: &str,
    device_types: &[String],
) -> Summary {
    let mut summary = Summary::default();
    if sources.is_empty() {
        return summary;
    }
    let tables = table::load(sdk_root);
    summary.since_table = tables.since_source.display().to_string();
    summary.whitelist_table = tables.whitelist_source.display().to_string();
    summary.whitelist_empty = tables.whitelist_empty;

    let mut roots = vec![super::sdk_facts::platform_root(sdk_root)];
    if let Some(hms) = table::hms_root(sdk_root) {
        roots.push(hms);
    }
    let trees = usage::ApiTrees { roots };
    let usages = usage::collect(sources, &trees);
    summary.sources = sources.len();
    summary.apis = usages.len();

    let project = syscap::ProjectConfig {
        compatible_sdk_version: compatible_sdk_version.to_string(),
        device_types: device_types.to_vec(),
    };
    let mut texts: std::collections::BTreeMap<PathBuf, String> = std::collections::BTreeMap::new();
    for source in sources {
        if let Ok(text) = std::fs::read_to_string(source) {
            texts.insert(source.clone(), text);
        }
    }
    let suppressed = |usage: &usage::Usage, rule: Rule, required: Option<&str>| -> bool {
        let Some(text) = texts.get(&usage.source) else {
            return false;
        };
        let offset = suppress::offset_of(text, usage.line, usage.column);
        let declaration_file = usage
            .declaration
            .file
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        suppress::suppresses(&suppress::Site {
            text,
            offset,
            api: &usage.declaration.name,
            rule,
            required,
            declaration_file: &declaration_file,
        })
    };
    let mut cache = syscap::CheckCache::default();
    for usage in &usages {
        let declaration = &usage.declaration;
        let source = display_source(project_dir, &usage.source);
        if let Some(api_since) = declaration.since.as_deref() {
            let verdict =
                since::check_since_value(&tables.since, api_since, compatible_sdk_version, 0);
            if !verdict.result && !suppressed(usage, Rule::Since, Some(api_since)) {
                summary.findings.push(Finding {
                    source: source.clone(),
                    line: usage.line,
                    column: usage.column,
                    rule: Rule::Since,
                    api: declaration.name.clone(),
                    message: since_message(&declaration.name, api_since, compatible_sdk_version),
                });
            }
        }
        if !tables.whitelist_empty {
            let file = syscap::file_key(&declaration.file.to_string_lossy());
            let checked = cache.check(&tables.whitelist, &file, &declaration.text, &project);
            if checked.check_result && !suppressed(usage, Rule::Syscap, None) {
                summary.findings.push(Finding {
                    source,
                    line: usage.line,
                    column: usage.column,
                    rule: Rule::Syscap,
                    api: declaration.name.clone(),
                    message: checked.check_message,
                });
            }
        }
    }
    summary.findings.extend(available::findings(
        project_dir,
        sources,
        compatible_sdk_version,
    ));
    summary.findings.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then(left.line.cmp(&right.line))
            .then(left.column.cmp(&right.column))
            .then(format!("{:?}", left.rule).cmp(&format!("{:?}", right.rule)))
    });
    summary
}

/// The reference's sentence for a `since` finding (`api_check_define.js`'s
/// `SINCE_TAG_CHECK_ERROR`, `$SINCE1` = the declaration's `@since`, `$SINCE2` = the project's).
pub(crate) fn since_message(api: &str, api_since: &str, compatible_sdk_version: &str) -> String {
    format!(
        "The '{api}' API is supported since SDK version {api_since}. However, the current \
         compatible SDK version is {compatible_sdk_version}.  It is recommended to use \
         apiAvailable to safeguard API compatibility."
    )
}

/// The console line, in the form the build's other linter findings use:
/// `<severity> <code> <file>:<line>:<column> <message>`.
///
/// A `since` finding carries its upstream code; a syscap finding has none (`SYSCAP_TAG_CHECK_*
/// is a sentence without a numeric code in `api_check_define.js`), so it prints `-`.
pub(crate) fn console_line(finding: &Finding) -> String {
    let code = match finding.rule {
        Rule::Since => SINCE_CODE,
        Rule::Available => available::AVAILABLE_CODE,
        Rule::Syscap => "-",
    };
    format!(
        "WARN {code} {}:{}:{} {}",
        finding.source, finding.line, finding.column, finding.message
    )
}

/// Record a finding in the build's structured diagnostics.
///
/// Both rules are warnings of the type-check stage, so they join `Group::TypeCheck` without
/// changing any failure count (`diagnostics::count` counts errors only).
pub(crate) fn record(finding: &Finding) {
    let code = match finding.rule {
        Rule::Since => Code::Arkts(SINCE_CODE.to_string()),
        Rule::Available => Code::Arkts(available::AVAILABLE_CODE.to_string()),
        Rule::Syscap => Code::ArktsFile,
    };
    let mut diagnostic = BuildDiagnostic::new(
        code,
        Severity::Warning,
        Stage::Compile,
        Group::TypeCheck,
        finding.message.clone(),
    )
    .at(finding.source.clone(), finding.line, finding.column);
    match finding.rule {
        Rule::Since => diagnostic = diagnostic.cause(Cause::upstream(SINCE_CODE)),
        Rule::Available => {
            diagnostic = diagnostic.cause(Cause::upstream(available::AVAILABLE_CODE));
        }
        Rule::Syscap => {}
    }
    crate::build::diagnostics::record(diagnostic);
}

/// The project's own ArkTS/TypeScript sources: every module's source tree.
///
/// The reference's linter sees a module's compiled sources — the routes, the abilities, the
/// module entry and everything they import. A module keeps them in one of the three layouts
/// `build::layout` already names (`src/main/ets`, `ets`, or the module directory itself — the
/// flat layout a fixture module uses), so the root is the first of those that exists.
///
/// Directories a module carries but does not compile are skipped by name (`SKIPPED_DIRECTORIES`):
/// `build/`, the package stores, `resources/`, and the test trees, which the reference's linter
/// treats under a separate config and the build does not put in the package these rules judge.
pub(crate) fn module_sources(
    project_dir: &Path,
    modules: &[(String, crate::support::config::ModuleConfig)],
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (directory, _) in modules {
        let root = project_dir.join(directory);
        let source_root = ["src/main/ets", "ets"]
            .iter()
            .map(|layer| root.join(layer))
            .find(|candidate| candidate.is_dir())
            .unwrap_or(root);
        walk_sources(&source_root, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// Directory names no source walk descends into.
const SKIPPED_DIRECTORIES: [&str; 10] = [
    "build",
    "node_modules",
    "oh_modules",
    "vendor",
    "resources",
    "hvigor",
    ".hvigor",
    "test",
    "ohosTest",
    "mock",
];

fn walk_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        if path.is_dir() {
            let skipped = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .is_some_and(|name| SKIPPED_DIRECTORIES.contains(&name.as_str()));
            if !skipped {
                walk_sources(&path, out);
            }
            continue;
        }
        if path
            .extension()
            .is_some_and(|ext| ext == "ets" || ext == "ts")
        {
            out.push(path);
        }
    }
}

/// The switch that makes a build report these findings: `HVOLT_TS_CHECKER=warn` (or `error`)
/// turns the run on; unset, `off` and `0` leave it off.
///
/// Off is the default because the reference corpus' own builds record no such diagnostics:
/// `fixtures/api-since-no-check/golden/diagnostics.txt` is empty while the API that fixture calls
/// (`launcherBundleManager.getLauncherAbilityInfoSync`) carries `@since 18` and the fixture's
/// compatible version is `5.0.5(17)`. The hook file on its own says that pair is not satisfied;
/// the linter that calls it in the reference's build records nothing, so a build that reported it
/// by default would print a warning the reference does not. The rules are complete and verified
/// against the hook (see the module documentation); only the *reporting* is opt-in, and the
/// switch is the one place a corpus run can compare the two.
pub(crate) const REPORT_ENV: &str = "HVOLT_TS_CHECKER";

/// Whether this build should report the hooks' findings.
pub(crate) fn reporting_enabled() -> bool {
    std::env::var(REPORT_ENV)
        .map(|value| {
            let value = value.trim().to_ascii_lowercase();
            value == "warn" || value == "error" || value == "on" || value == "1" || value == "true"
        })
        .unwrap_or(false)
}

/// Run both hooks for one build: print each finding in the console's diagnostic form and record
/// it in the build's structured diagnostics.
///
/// The compatible version is the project's floor (`compatible_sdk_version`, which the config
/// resolution already fills from `sdk_version` when it is empty) — the value `SinceJSDocChecker`
/// reads as `originCompatibleSdkVersion ?? compatibleSdkVersion`. The device list is every
/// module's declared devices, which is what `projectConfig.deviceTypes` holds for the reference.
///
/// Reporting is gated by [`REPORT_ENV`]; see that constant for why the default is off.
pub(crate) fn report_build(
    project_dir: &Path,
    sdk_root: &Path,
    config: &crate::support::config::AppConfig,
    modules: &[(String, crate::support::config::ModuleConfig)],
) {
    if !reporting_enabled() {
        return;
    }
    let mut device_types: Vec<String> = Vec::new();
    for (_, module) in modules {
        for device in &module.module.device_types {
            if !device_types.iter().any(|known| known == device) {
                device_types.push(device.clone());
            }
        }
    }
    let sources = module_sources(project_dir, modules);
    let summary = diagnose(
        project_dir,
        sdk_root,
        &sources,
        &config.app.compatible_sdk_version,
        &device_types,
    );
    for finding in &summary.findings {
        eprintln!("{}", console_line(finding));
        record(finding);
    }
}

/// The source path as the console should print it: relative to the project when it is under it.
fn display_source(project_dir: &Path, source: &Path) -> String {
    source
        .strip_prefix(project_dir)
        .unwrap_or(source)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_since_sentence_is_the_one_the_reference_ships() {
        assert_eq!(
            since_message("getDeviceInfo", "12", "9"),
            "The 'getDeviceInfo' API is supported since SDK version 12. However, the current \
             compatible SDK version is 9.  It is recommended to use apiAvailable to safeguard \
             API compatibility."
        );
    }

    #[test]
    fn a_since_line_carries_its_upstream_code_and_a_syscap_line_carries_none() {
        let since = Finding {
            source: "entry/src/main/ets/pages/Index.ets".to_string(),
            line: 12,
            column: 3,
            rule: Rule::Since,
            api: "getDeviceInfo".to_string(),
            message: "m".to_string(),
        };
        assert_eq!(
            console_line(&since),
            "WARN 11706011 entry/src/main/ets/pages/Index.ets:12:3 m"
        );
        let syscap = Finding {
            rule: Rule::Syscap,
            ..since
        };
        assert_eq!(
            console_line(&syscap),
            "WARN - entry/src/main/ets/pages/Index.ets:12:3 m"
        );
    }

    #[test]
    fn a_project_without_sources_has_nothing_to_report() {
        let summary = diagnose(
            Path::new("/project"),
            Path::new("/sdk"),
            &[],
            "5.0.0",
            &["phone".to_string()],
        );
        assert!(summary.findings.is_empty());
        assert_eq!(summary.sources, 0);
        assert_eq!(summary.apis, 0);
    }

    /// End to end over a scratch project and a scratch SDK: one named import whose `@since` the
    /// project's floor does not satisfy, and one whose it does.
    #[test]
    fn both_rules_report_over_a_scratch_project() {
        let root = std::env::temp_dir().join(format!("hvolt-tscheck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sdk = root.join("sdk");
        let api = sdk.join("default/openharmony");
        let declaration = api.join("ets/api/@ohos.deviceInfo.d.ts");
        std::fs::create_dir_all(declaration.parent().expect("parent")).unwrap();
        std::fs::write(
            &declaration,
            "declare namespace deviceInfo {\n    /**\n     * @since 20\n     */\n    const deviceType: string;\n    /**\n     * @since 6\n     */\n    const sdkApiVersion: number;\n}\n",
        )
        .unwrap();
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let source = project.join("entry/src/main/ets/pages/Index.ets");
        std::fs::create_dir_all(source.parent().expect("parent")).unwrap();
        std::fs::write(
            &source,
            "import deviceInfo from '@ohos.deviceInfo';\n\nlet a = deviceInfo.deviceType;\nlet b = deviceInfo.sdkApiVersion;\n",
        )
        .unwrap();
        let summary = diagnose(&project, &sdk, &[source], "5.0.0", &["phone".to_string()]);
        assert_eq!(summary.apis, 2);
        assert_eq!(summary.findings.len(), 1);
        let finding = &summary.findings[0];
        assert_eq!(finding.rule, Rule::Since);
        assert_eq!(finding.api, "deviceType");
        assert_eq!(finding.line, 3);
        assert_eq!(finding.source, "entry/src/main/ets/pages/Index.ets");
        let _ = std::fs::remove_dir_all(&root);
    }
}
