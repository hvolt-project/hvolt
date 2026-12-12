//! `device app info/list`: read-only bundle facts from `bm dump`.
//!
//! `bm dump -n <bundle> -u <user>` prints `<bundle>:` followed by one JSON object; `bm dump -a`
//! prints the installed bundle list (this ROM: one entry per line, either `bundleName: …` or a
//! bare bundle name). Both commands are reads: nothing is installed, uninstalled or stopped.
//! Parsing accepts the JSON-first shape and the line list, and a parse failure is a protocol
//! error — never an empty success.

use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

pub(crate) const APP_IDLE: Duration = Duration::from_secs(30);
/// This ROM only answers `bm dump -n` with an explicit `-u`; 100 is the default user.
pub(crate) const DEFAULT_USER_ID: u64 = 100;

/// One ability row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppAbility {
    pub name: String,
    pub module: Option<String>,
    pub kind: Option<String>,
    pub label: Option<String>,
    pub label_id: Option<u64>,
    pub exported: Option<bool>,
}

/// The bundle facts `device app info` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppInfo {
    pub bundle: String,
    pub version_name: Option<String>,
    pub version_code: Option<u64>,
    pub uid: Option<u64>,
    pub app_id: Option<String>,
    pub code_path: Option<String>,
    pub vendor: Option<String>,
    pub description: Option<String>,
    pub update_time: Option<u64>,
    pub first_install_time: Option<u64>,
    pub user_id: u64,
    pub modules: Vec<String>,
    pub abilities: Vec<AppAbility>,
}

/// One row of `device app list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppListEntry {
    pub bundle: String,
    pub version_code: Option<u64>,
    pub uid: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppList {
    pub bundles: Vec<AppListEntry>,
}

#[derive(Debug)]
pub(crate) enum AppError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::Usage(text)
            | AppError::Transport(text)
            | AppError::Remote(text)
            | AppError::Permission(text)
            | AppError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for AppError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => AppError::Transport(error.to_string()),
            _ => AppError::Remote(error.to_string()),
        }
    }
}

fn run(conn: &mut HdcConn, argv: &[&str], idle: Duration) -> Result<String, AppError> {
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let text = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => Ok(text),
        ShellEnd::Exited(_) if is_permission(&text) => Err(AppError::Permission(text)),
        ShellEnd::Exited(_) => Err(AppError::Remote(text)),
        end => Err(AppError::Transport(format!(
            "bm dump ended without an exit status ({end:?})"
        ))),
    }
}

/// `bm dump -n <bundle> -u <user>` → structured facts.
pub(crate) fn info(
    conn: &mut HdcConn,
    bundle: &str,
    user_id: u64,
    idle: Duration,
) -> Result<AppInfo, AppError> {
    if bundle.is_empty()
        || bundle
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-'))
    {
        return Err(AppError::Usage(format!(
            "bundle name must be letters/digits/._-, got {bundle:?}"
        )));
    }
    let user = user_id.to_string();
    let text = run(conn, &["bm", "dump", "-n", bundle, "-u", &user], idle)?;
    parse_info(&text, bundle, user_id)
}

/// `bm dump -a` → the installed bundle list.
pub(crate) fn list(conn: &mut HdcConn, idle: Duration) -> Result<AppList, AppError> {
    let text = run(conn, &["bm", "dump", "-a"], idle)?;
    parse_list(&text)
}

/// Parse `<bundle>:` + JSON (the real `bm dump -n` shape).
pub(crate) fn parse_info(text: &str, bundle: &str, user_id: u64) -> Result<AppInfo, AppError> {
    let start = text.find('{').ok_or_else(|| {
        AppError::Protocol(format!("bm dump printed no JSON object: {}", preview(text)))
    })?;
    let value: serde_json::Value = serde_json::from_str(&text[start..]).map_err(|error| {
        AppError::Protocol(format!(
            "bm dump JSON is invalid: {error}: {}",
            preview(&text[start..])
        ))
    })?;
    let application = value
        .get("applicationInfo")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let pick = |keys: &[&str]| -> Option<serde_json::Value> {
        for key in keys {
            if let Some(found) = value.get(*key) {
                if !found.is_null() {
                    return Some(found.clone());
                }
            }
            if let Some(found) = application.get(*key) {
                if !found.is_null() {
                    return Some(found.clone());
                }
            }
        }
        None
    };
    let text_of = |value: Option<serde_json::Value>| {
        value.and_then(|value| match value {
            serde_json::Value::String(text) if !text.is_empty() => Some(text),
            _ => None,
        })
    };
    let u64_of = |value: Option<serde_json::Value>| {
        value.and_then(|value| match value {
            serde_json::Value::Number(number) => number.as_u64(),
            _ => None,
        })
    };

    let mut modules = Vec::new();
    let mut abilities = Vec::new();
    if let Some(module_infos) = value
        .get("hapModuleInfos")
        .and_then(|value| value.as_array())
    {
        for module in module_infos {
            if let Some(name) = module.get("moduleName").and_then(|value| value.as_str()) {
                if !name.is_empty() {
                    modules.push(name.to_string());
                }
            }
            if let Some(rows) = module
                .get("abilityInfos")
                .and_then(|value| value.as_array())
            {
                for ability in rows {
                    let Some(name) = ability.get("name").and_then(|value| value.as_str()) else {
                        continue;
                    };
                    abilities.push(AppAbility {
                        name: name.to_string(),
                        module: ability
                            .get("moduleName")
                            .and_then(|value| value.as_str())
                            .map(str::to_string),
                        kind: ability
                            .get("type")
                            .map(|value| match value {
                                serde_json::Value::Number(number) => number.to_string(),
                                serde_json::Value::String(text) => text.clone(),
                                _ => String::new(),
                            })
                            .filter(|text| !text.is_empty()),
                        label: ability
                            .get("label")
                            .and_then(|value| value.as_str())
                            .map(str::to_string),
                        label_id: ability.get("labelId").and_then(|value| value.as_u64()),
                        exported: ability.get("exported").and_then(|value| value.as_bool()),
                    });
                }
            }
        }
    }
    let bundle_name = text_of(pick(&["bundleName"]))
        .or_else(|| {
            value
                .get("applicationInfo")
                .and_then(|info| info.get("bundleName"))
                .and_then(|value| value.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| bundle.to_string());
    Ok(AppInfo {
        bundle: bundle_name,
        version_name: text_of(pick(&["versionName"])),
        version_code: u64_of(pick(&["versionCode"])),
        uid: u64_of(pick(&["uid"])),
        app_id: text_of(pick(&["appId"])),
        code_path: text_of(pick(&["codePath"])),
        vendor: text_of(pick(&["vendor"])),
        description: text_of(pick(&["description"])),
        update_time: u64_of(pick(&["updateTime"])),
        first_install_time: u64_of(pick(&["firstInstallTime"])),
        user_id,
        modules,
        abilities,
    })
}

/// Parse `bm dump -a`: a JSON list when the ROM prints one, otherwise one bundle per line.
pub(crate) fn parse_list(text: &str) -> Result<AppList, AppError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(AppError::Protocol("bm dump -a printed nothing".to_string()));
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let mut bundles = Vec::new();
        let rows = value
            .as_array()
            .cloned()
            .or_else(|| {
                value
                    .get("bundles")
                    .and_then(|value| value.as_array())
                    .cloned()
            })
            .unwrap_or_default();
        for row in rows {
            match row {
                serde_json::Value::String(bundle) => bundles.push(AppListEntry {
                    bundle,
                    version_code: None,
                    uid: None,
                }),
                serde_json::Value::Object(object) => {
                    let bundle = object
                        .get("bundleName")
                        .and_then(|value| value.as_str())
                        .or_else(|| object.get("bundle").and_then(|value| value.as_str()));
                    if let Some(bundle) = bundle {
                        bundles.push(AppListEntry {
                            bundle: bundle.to_string(),
                            version_code: object
                                .get("versionCode")
                                .and_then(|value| value.as_u64()),
                            uid: object.get("uid").and_then(|value| value.as_u64()),
                        });
                    }
                }
                _ => {}
            }
        }
        if bundles.is_empty() {
            return Err(AppError::Protocol(
                "bm dump -a JSON carried no bundle rows".to_string(),
            ));
        }
        return Ok(AppList { bundles });
    }
    let mut bundles = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let bundle = line
            .split_once("bundleName:")
            .map(|(_, rest)| {
                rest.split(',')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .or_else(|| {
                let candidate = line.trim_end_matches(':').trim();
                (candidate.contains('.') && !candidate.contains(char::is_whitespace))
                    .then(|| candidate.to_string())
            });
        if let Some(bundle) = bundle.filter(|bundle| !bundle.is_empty()) {
            if !bundles
                .iter()
                .any(|row: &AppListEntry| row.bundle == bundle)
            {
                bundles.push(AppListEntry {
                    bundle,
                    version_code: parse_version_hint(line),
                    uid: parse_uid_hint(line),
                });
            }
        }
    }
    if bundles.is_empty() {
        return Err(AppError::Protocol(format!(
            "bm dump -a printed no bundle rows: {}",
            preview(text)
        )));
    }
    Ok(AppList { bundles })
}

fn parse_version_hint(line: &str) -> Option<u64> {
    line.split_once("versionCode:")
        .and_then(|(_, rest)| rest.trim_start().split([',', ' ']).next())
        .and_then(|text| text.trim().parse().ok())
}

fn parse_uid_hint(line: &str) -> Option<u64> {
    line.split_once("uid:")
        .and_then(|(_, rest)| rest.trim_start().split([',', ' ']).next())
        .and_then(|text| text.trim().parse().ok())
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

fn preview(text: &str) -> String {
    text.trim().chars().take(200).collect()
}
