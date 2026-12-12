//! `SyscapChecker.js`: the SDK hook that decides whether an API is reachable on the devices a
//! project declares.
//!
//! Ported from `<hms sdk>/ets/build-tools/ts-checker-hooks/SyscapChecker.js`. The reference's
//! linter asks it, per API declaration node, `check(apiNode, apiNode, projectConfig)`, where
//! `projectConfig.deviceTypes` is the product's device list and
//! `projectConfig.compatibleSdkVersion` the version floor.
//!
//! The rule runs off the SDK's own whitelist document,
//! `api/device-define/api-white-list.json`:
//!
//! ```text
//! [{ "file": "api/@ohos.deviceInfo.d.ts",
//!    "apiText": "export declare function getDeviceInfo(...): ...",
//!    "deviceTypes": [{ "deviceType": "phone", "diffCanIUse": "since", "since": "5.0.0(12)" }] }]
//! ```
//!
//! Three lookups stand between a calling node and the rule, and each is a string transformation
//! in the upstream file rather than a path/type walk:
//!
//! * the *file* key is everything after `/ets/` in the declaration's path, with `component/` or
//!   `build-tools/ets-loader/declarations/` rewritten to `api/@internal/component/ets/`;
//! * the *api* key is the declaration's text up to its first `{`, with all whitespace removed and
//!   trailing `;`/`,` stripped;
//! * the rule compares each declared device's `since` against the project's
//!   `compatibleSdkVersion`, both normalised to `x*10000+y*100+z`.
//!
//! The answer is inverted relative to its name: `check_result: true` means "this API is
//! unavailable to some declared device", and `check_message` is the sentence the linter prints.
//! The cache ignores the project config on purpose — that is the upstream class's behaviour, and
//! one build uses one config, so it stays here with the same key.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex_lite::Regex;

/// One device's entry under an API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceRule {
    pub(crate) device_type: String,
    /// `since` / `syscap` / `none`: how this device's support differs. The upstream switch value.
    pub(crate) diff_can_i_use: String,
    /// The device's minimum version, in any of the shapes `x`, `M.S.F` or `M.S.F(api)`.
    pub(crate) since: Option<String>,
}

/// The project side of the rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectConfig {
    pub(crate) compatible_sdk_version: String,
    pub(crate) device_types: Vec<String>,
}

/// The verdict the linter reads: `check_result` true means unavailable, `check_message` is the
/// sentence printed for it (empty when available).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) check_result: bool,
    pub(crate) check_message: String,
}

/// The SDK's API white list, keyed exactly the way `check` looks it up.
#[derive(Debug, Clone, Default)]
pub(crate) struct WhiteList {
    entries: BTreeMap<String, BTreeMap<String, Vec<DeviceRule>>>,
}

impl WhiteList {
    /// Parse `api-white-list.json`. An empty array is the shape the installed HMS SDK ships, and
    /// it is a valid (silent) table, not an error.
    pub(crate) fn from_json(text: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("parse api-white-list: {e}"))?;
        let items = value
            .as_array()
            .ok_or_else(|| "api-white-list is not a JSON array".to_string())?;
        let mut entries: BTreeMap<String, BTreeMap<String, Vec<DeviceRule>>> = BTreeMap::new();
        for item in items {
            let file = item
                .get("file")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "api-white-list entry has no file".to_string())?;
            let api_text = item
                .get("apiText")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("api-white-list entry '{file}' has no apiText"))?;
            let mut rules = Vec::new();
            if let Some(devices) = item.get("deviceTypes").and_then(|v| v.as_array()) {
                for device in devices {
                    let device_type = device
                        .get("deviceType")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let diff_can_i_use = device
                        .get("diffCanIUse")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let since = device
                        .get("since")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    rules.push(DeviceRule {
                        device_type,
                        diff_can_i_use,
                        since,
                    });
                }
            }
            entries
                .entry(file.to_string())
                .or_default()
                .insert(normalize_api_text(api_text), rules);
        }
        Ok(Self { entries })
    }

    /// Read the whitelist from `path`.
    pub(crate) fn load(path: &std::path::Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Self::from_json(&text)
    }

    /// The files the table knows, in lookup order (`queryFiles`).
    #[allow(dead_code)] // the upstream class exposes it; no build path needs the listing.
    pub(crate) fn files(&self) -> Vec<&str> {
        self.entries.keys().map(String::as_str).collect()
    }

    /// One API's device rules (`queryApiDeviceTypes`).
    pub(crate) fn query(&self, file: &str, api_text: &str) -> Option<&Vec<DeviceRule>> {
        self.entries
            .get(file)
            .and_then(|apis| apis.get(&normalize_api_text(api_text)))
    }

    /// The number of (file, api) pairs the table holds.
    pub(crate) fn len(&self) -> usize {
        self.entries.values().map(BTreeMap::len).sum()
    }

    /// `check`: the project-versus-device verdict for one API declaration.
    pub(crate) fn check(&self, file: &str, api_text: &str, project: &ProjectConfig) -> Check {
        let Some(rules) = self.query(file, api_text) else {
            return Check {
                check_result: false,
                check_message: String::new(),
            };
        };
        let checked = check_syscap_configs(rules, project);
        if checked.check_result && !checked.messages.is_empty() {
            let mut syscap: Vec<String> = Vec::new();
            let mut since: Vec<(String, String)> = Vec::new();
            for text in &checked.messages {
                if let Some(rest) = text.strip_prefix("syscap:") {
                    syscap.push(rest.trim().to_string());
                } else if let Some(rest) = text.strip_prefix("since:") {
                    let mut parts = rest.splitn(2, '(');
                    let device = parts.next().unwrap_or_default().trim().to_string();
                    let version = parts
                        .next()
                        .map(|tail| tail.replace(')', "").trim().to_string())
                        .unwrap_or_default();
                    since.push((device, version));
                }
            }
            let mut devices: Vec<String> = syscap;
            devices.extend(since.into_iter().map(|(device, version)| {
                if version.is_empty() {
                    device
                } else {
                    format!("{device}({version})")
                }
            }));
            return Check {
                check_result: true,
                check_message: format!("This API is unavailable to {}.", devices.join(", ")),
            };
        }
        Check {
            check_result: checked.check_result,
            check_message: String::new(),
        }
    }
}

/// One device's verdict, before the sentence around it is built.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceVerdict {
    failed: bool,
    message: String,
}

/// A table's verdict for one API: the first failing device decides the message list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConfigVerdict {
    check_result: bool,
    messages: Vec<String>,
}

fn check_syscap_configs(rules: &[DeviceRule], project: &ProjectConfig) -> ConfigVerdict {
    let mut check_result = false;
    let mut messages: Vec<String> = Vec::new();
    for rule in rules {
        if rule.diff_can_i_use.is_empty() || !project.device_types.contains(&rule.device_type) {
            continue;
        }
        let verdict = check_single_device_type_config(rule, project);
        if verdict.failed {
            check_result = true;
            messages.push(verdict.message);
        }
    }
    ConfigVerdict {
        check_result,
        messages,
    }
}

/// The per-device switch (`checkSingleDeviceTypeConfig`).
fn check_single_device_type_config(rule: &DeviceRule, project: &ProjectConfig) -> DeviceVerdict {
    match rule.diff_can_i_use.as_str() {
        "since" => {
            let compatible = project.compatible_sdk_version.as_str();
            let mut syscap_version = "0".to_string();
            if let Some(since) = rule.since.as_deref() {
                if let Some(level) = bracket_level(since) {
                    syscap_version = level;
                } else if is_integer_level(since) || is_dot_version(since) {
                    syscap_version = since.to_string();
                }
            }
            let syscap_level = encoded_version(&syscap_version);
            let compatible_level = encoded_version(compatible);
            let failed = match (syscap_level, compatible_level) {
                (Some(syscap), Some(compatible)) => syscap > compatible,
                _ => false,
            };
            DeviceVerdict {
                failed,
                message: if failed {
                    format!(
                        "since: {}(earlier than API level {})",
                        rule.device_type, syscap_version
                    )
                } else {
                    String::new()
                },
            }
        }
        "syscap" => DeviceVerdict {
            failed: true,
            message: format!("syscap: {}", rule.device_type),
        },
        _ => DeviceVerdict {
            failed: false,
            message: String::new(),
        },
    }
}

fn regexes() -> &'static (OnceLock<Regex>, OnceLock<Regex>, OnceLock<Regex>) {
    static RE: OnceLock<(OnceLock<Regex>, OnceLock<Regex>, OnceLock<Regex>)> = OnceLock::new();
    RE.get_or_init(|| {
        (
            // `^(\d+)\.(\d+)\.(\d+)\((\d+)\)$` — the version with its API level in parentheses.
            OnceLock::new(),
            // `^([1-9][0-9]?|99)\.([0-9]|[1-9][0-9])\.([0-9]|[1-9][0-9])$` — a bare `M.S.F`.
            OnceLock::new(),
            // `^(100|[1-9][0-9]|[1-9])$` — a bare OpenHarmony API level.
            OnceLock::new(),
        )
    })
}

fn bracket_level(version: &str) -> Option<String> {
    let (with_level, _, _) = regexes();
    let re = with_level.get_or_init(|| {
        Regex::new(r"^([0-9]+)\.([0-9]+)\.([0-9]+)\(([0-9]+)\)$").expect("pattern compiles")
    });
    let captures = re.captures(version)?;
    captures
        .get(4)?
        .as_str()
        .parse::<u64>()
        .ok()
        .map(|v| v.to_string())
}

fn is_dot_version(version: &str) -> bool {
    let (_, dot, _) = regexes();
    let re = dot.get_or_init(|| {
        Regex::new(r"^([1-9][0-9]?|99)\.([0-9]|[1-9][0-9])\.([0-9]|[1-9][0-9])$")
            .expect("pattern compiles")
    });
    re.is_match(version)
}

fn is_integer_level(version: &str) -> bool {
    let (_, _, integer) = regexes();
    let re =
        integer.get_or_init(|| Regex::new(r"^(100|[1-9][0-9]|[1-9])$").expect("pattern compiles"));
    re.is_match(version)
}

/// `x*10000+y*100+z`, or `x*10000` for a bare level; `None` is the JS `NaN` that makes the rule
/// stay silent rather than fail.
fn encoded_version(version: &str) -> Option<i64> {
    if is_integer_level(version) {
        return version.parse::<i64>().ok().map(|level| level * 10000);
    }
    if is_dot_version(version) {
        let parts: Vec<i64> = version
            .split('.')
            .filter_map(|part| part.parse::<i64>().ok())
            .collect();
        if parts.len() != 3 {
            return None;
        }
        return Some(parts[0] * 10000 + parts[1] * 100 + parts[2]);
    }
    None
}

/// The `file` key: the path after `/ets/`, with the two declaration prefixes rewritten.
pub(crate) fn file_key(full_path: &str) -> String {
    let normalized = full_path.replace('\\', "/");
    let relative = match normalized.find("/ets/") {
        Some(index) => normalized[index + 5..].to_string(),
        None => normalized,
    };
    for prefix in ["component/", "build-tools/ets-loader/declarations/"] {
        if let Some(rest) = relative.strip_prefix(prefix) {
            return format!("api/@internal/component/ets/{rest}");
        }
    }
    relative
}

/// The `api` key: whitespace removed, trailing `;`/`,`/whitespace stripped.
pub(crate) fn normalize_api_text(text: &str) -> String {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    compact.trim_end_matches([';', ',']).to_string()
}

/// The lookup cache: the same key and the same LFU eviction the upstream class uses.
///
/// One build answers for one project config, so the cache is per [`WhiteList`] use and the key
/// stays `file + api_text` exactly as upstream wrote it.
#[derive(Debug, Default, Clone)]
pub(crate) struct CheckCache {
    inner: BTreeMap<String, Check>,
    access: BTreeMap<String, usize>,
}

/// The upstream class's cache size.
const CACHE_SIZE: usize = 5000;

impl CheckCache {
    /// `check` with the cache in front of it.
    pub(crate) fn check(
        &mut self,
        whitelist: &WhiteList,
        file: &str,
        api_text: &str,
        project: &ProjectConfig,
    ) -> Check {
        let key = format!("{file}{}", normalize_api_text(api_text));
        if let Some(cached) = self.inner.get(&key) {
            *self.access.entry(key.clone()).or_insert(0) += 1;
            return cached.clone();
        }
        let check = whitelist.check(file, api_text, project);
        self.inner.insert(key.clone(), check.clone());
        self.access.insert(key, 1);
        if self.inner.len() > CACHE_SIZE {
            self.evict_least_frequently_used();
        }
        check
    }

    fn evict_least_frequently_used(&mut self) {
        let mut victim: Option<(String, usize)> = None;
        for (key, count) in &self.access {
            if victim.as_ref().is_none_or(|(_, least)| count < least) {
                victim = Some((key.clone(), *count));
            }
        }
        if let Some((key, _)) = victim {
            self.inner.remove(&key);
            self.access.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whitelist and the project configs are the fixture the SDK's own `SyscapChecker.js` was
    /// run against under node (harness quoted in `work-reports/BLD-DEPS.md`); every expected
    /// answer below is what that run printed.
    const WHITELIST: &str = r#"[
      {
        "file": "api/@ohos.deviceInfo.d.ts",
        "apiText": "export declare function getDeviceInfo(deviceId: string): Promise<DeviceInfo>;",
        "deviceTypes": [
          { "deviceType": "phone", "diffCanIUse": "since", "since": "5.0.0(12)" },
          { "deviceType": "tablet", "diffCanIUse": "since", "since": "12" },
          { "deviceType": "2in1", "diffCanIUse": "syscap" },
          { "deviceType": "tv", "diffCanIUse": "none" }
        ]
      },
      {
        "file": "api/@ohos.net.connection.d.ts",
        "apiText": "export declare function getDefaultNet(callback: AsyncCallback<NetHandle>): void;",
        "deviceTypes": [
          { "deviceType": "phone", "diffCanIUse": "since", "since": "6.0.0" },
          { "deviceType": "tv", "diffCanIUse": "since", "since": "23" }
        ]
      }
    ]"#;

    const DEVICE_INFO: &str =
        "export declare function getDeviceInfo(deviceId: string): Promise<DeviceInfo>;";
    const NET_CONNECTION: &str =
        "export declare function getDefaultNet(callback: AsyncCallback<NetHandle>): void;";

    fn whitelist() -> WhiteList {
        WhiteList::from_json(WHITELIST).expect("whitelist parses")
    }

    fn config(version: &str, devices: &[&str]) -> ProjectConfig {
        ProjectConfig {
            compatible_sdk_version: version.to_string(),
            device_types: devices.iter().map(|d| d.to_string()).collect(),
        }
    }

    fn check(file: &str, api: &str, project: &ProjectConfig) -> (bool, String) {
        let answer = whitelist().check(file, api, project);
        (answer.check_result, answer.check_message)
    }

    #[test]
    fn the_sdk_hooks_answers_are_reproduced() {
        let four = config("5.0.0(12)", &["phone", "tablet", "2in1", "tv"]);
        assert_eq!(
            check("api/@ohos.deviceInfo.d.ts", DEVICE_INFO, &four),
            (true, "This API is unavailable to 2in1.".to_string())
        );
        assert_eq!(
            check("api/@ohos.net.connection.d.ts", NET_CONNECTION, &four),
            (false, String::new())
        );

        let plain = config("5.0.0", &["phone", "tablet"]);
        assert_eq!(
            check("api/@ohos.deviceInfo.d.ts", DEVICE_INFO, &plain),
            (
                true,
                "This API is unavailable to phone(earlier than API level 12), \
                 tablet(earlier than API level 12)."
                    .to_string()
            )
        );
        assert_eq!(
            check("api/@ohos.net.connection.d.ts", NET_CONNECTION, &plain),
            (
                true,
                "This API is unavailable to phone(earlier than API level 6.0.0).".to_string()
            )
        );

        let newest = config("26.0.0", &["phone"]);
        assert_eq!(
            check("api/@ohos.deviceInfo.d.ts", DEVICE_INFO, &newest),
            (false, String::new())
        );
        assert_eq!(
            check("api/@ohos.net.connection.d.ts", NET_CONNECTION, &newest),
            (false, String::new())
        );

        // A bare API level is not `M.S.F`, so the compatible side encodes to `NaN` and the rule
        // stays silent — the upstream `isNaN` guard, not a silent pass invented here.
        let integer = config("12", &["phone"]);
        assert_eq!(
            check("api/@ohos.deviceInfo.d.ts", DEVICE_INFO, &integer),
            (false, String::new())
        );
        assert_eq!(
            check("api/@ohos.net.connection.d.ts", NET_CONNECTION, &integer),
            (false, String::new())
        );
    }

    #[test]
    fn an_unknown_file_or_api_is_not_a_finding() {
        let project = config("5.0.0", &["phone"]);
        assert_eq!(
            check("api/@ohos.unknown.d.ts", DEVICE_INFO, &project),
            (false, String::new())
        );
        assert_eq!(
            check(
                "api/@ohos.deviceInfo.d.ts",
                "export declare function other(): void;",
                &project
            ),
            (false, String::new())
        );
    }

    #[test]
    fn the_component_prefix_is_rewritten_to_the_declaration_tree() {
        assert_eq!(
            file_key("/sdk/default/openharmony/ets/api/@ohos.deviceInfo.d.ts"),
            "api/@ohos.deviceInfo.d.ts"
        );
        assert_eq!(
            file_key("/sdk/default/openharmony/ets/component/Text.d.ts"),
            "api/@internal/component/ets/Text.d.ts"
        );
        assert_eq!(
            file_key("/sdk/default/openharmony/ets/build-tools/ets-loader/declarations/Text.d.ts"),
            "api/@internal/component/ets/Text.d.ts"
        );
        assert_eq!(
            file_key("relative/api/@ohos.deviceInfo.d.ts"),
            "relative/api/@ohos.deviceInfo.d.ts"
        );
        assert_eq!(
            file_key("/sdk\\default\\openharmony\\ets\\api\\@ohos.deviceInfo.d.ts"),
            "api/@ohos.deviceInfo.d.ts"
        );
    }

    #[test]
    fn api_texts_are_compacted_the_way_the_lookup_key_is() {
        assert_eq!(
            normalize_api_text("export declare function f(\n  a: string\n): void;"),
            "exportdeclarefunctionf(a:string):void"
        );
        assert_eq!(normalize_api_text("  a  , "), "a");
        assert_eq!(normalize_api_text("a;"), "a");
        assert_eq!(normalize_api_text(""), "");
    }

    #[test]
    fn the_lookup_ignores_whitespace_differences() {
        let project = config("5.0.0", &["phone", "tablet"]);
        let spaced =
            "export declare function getDeviceInfo(deviceId: string): Promise<DeviceInfo> ;";
        assert!(
            whitelist()
                .check("api/@ohos.deviceInfo.d.ts", spaced, &project)
                .check_result
        );
    }

    /// The cache key is `file + api_text` (upstream), so a second project config reuses the first
    /// answer. Pinned because it is observable, not because it is desirable.
    #[test]
    fn the_cache_answers_the_first_project_config() {
        let mut cache = CheckCache::default();
        let table = whitelist();
        let first = cache.check(
            &table,
            "api/@ohos.deviceInfo.d.ts",
            DEVICE_INFO,
            &config("5.0.0", &["phone", "tablet"]),
        );
        let second = cache.check(
            &table,
            "api/@ohos.deviceInfo.d.ts",
            DEVICE_INFO,
            &config("5.0.0(12)", &["phone", "tablet", "2in1", "tv"]),
        );
        assert_eq!(first, second);
        assert_eq!(
            second.check_message,
            "This API is unavailable to phone(earlier than API level 12), \
             tablet(earlier than API level 12)."
        );
    }

    #[test]
    fn the_table_exposes_its_files_and_pairs() {
        let table = whitelist();
        assert_eq!(
            table.files(),
            vec!["api/@ohos.deviceInfo.d.ts", "api/@ohos.net.connection.d.ts"]
        );
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn version_encoding_reads_the_documented_shapes() {
        assert_eq!(encoded_version("12"), Some(120000));
        assert_eq!(encoded_version("100"), Some(1000000));
        assert_eq!(encoded_version("5.0.0"), Some(50000));
        assert_eq!(encoded_version("26.0.0"), Some(260000));
        assert_eq!(encoded_version("5.0.0(12)"), None);
        assert_eq!(encoded_version("bogus"), None);
        assert_eq!(bracket_level("5.0.0(12)"), Some("12".to_string()));
        assert_eq!(bracket_level("5.0.0"), None);
        assert!(is_dot_version("6.0.0"));
        assert!(!is_dot_version("0.5.0"));
        assert!(is_integer_level("12"));
        assert!(!is_integer_level("1000"));
    }
}
