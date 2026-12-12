//! `since-checker.js`: the SDK hook that decides whether an `@since` tag is satisfied.
//!
//! Ported from `<hms sdk>/ets/build-tools/ts-checker-hooks/since-checker.js`. The reference's
//! linter loads that file as the value checker of its `since` rule: `api_check_utils.js` does
//! `getValueChecker(SINCE_TAG_NAME)` and `api_checker/since_version_checker.js` asks
//! `!versionCompareFunction(minApiVersion, sdkVersion, ComparisonSenario.Trigger).result`, where
//! `minApiVersion` is the API declaration's `@since` and `sdkVersion` is
//! `originCompatibleSdkVersion ?? compatibleSdkVersion`.
//!
//! Three entry points are exported there and all three live here:
//!
//! * [`check_since_value`] — is an API's `@since` value satisfied by a target version, in one of
//!   the three comparison scenes (`ComparisonSenario`: 0 `Trigger`, 1 `SuppressByOHVersion`,
//!   2 `SuppressByOtherOSVersion`).
//! * [`check_available`] — is a minimum API version written in a form the rule accepts.
//! * [`check_distribution_os_version`] — is a HarmonyOS version a release the SDK maps to one
//!   OpenHarmony API level.
//!
//! The rules are comparisons over strings, and the strings are not one shape: an API level
//! (`12`), a HarmonyOS version (`5.0.0`), a HarmonyOS version carrying its level (`5.0.0(12)`,
//! the `@since` spelling inside the HMS declaration files), an `OpenHarmony 12` /
//! `HarmonyOS 5.0.0` prefixed version, and the linter's five-digit encoding (`50012`). Each
//! scene decides which pairs of shapes it can compare, and a pair it cannot compare is `false`
//! — the JS `{ result: false }` fallthrough. The shapes are kept verbatim because a scene's
//! answer is user-facing text: scene 1 refuses to answer when one API level maps to several
//! HarmonyOS releases, and that sentence is shipped by the upstream file.
//!
//! `calculateTenThousandth` reads only the `X.Y.Z` digits of a version, so `5.0.0(12)` encodes
//! as `50000`, not `50012`. That is the upstream behaviour (the regex is `/(\d+\.\d+\.\d+)/`),
//! and the golden tables below pin it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use regex_lite::Regex;

/// A verdict, plus the one message the upstream rule carries with it when it refuses to answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Verdict {
    pub(crate) result: bool,
    pub(crate) message: Option<String>,
}

impl Verdict {
    /// The plain `{ result }` answer.
    fn answer(result: bool) -> Self {
        Self {
            result,
            message: None,
        }
    }

    /// The answer with the caller-facing explanation the upstream file attaches to it.
    fn with_message(result: bool, message: &str) -> Self {
        Self {
            result,
            message: Some(message.to_string()),
        }
    }
}

/// The fixed sentence scene 1 uses when one OpenHarmony level maps to several HarmonyOS releases.
const MULTI_VERSION_MESSAGE: &str = "The current OpenHarmony SDK corresponds to multiple HarmonyOS SDK versions. To handle compatibility scenarios, use the distributionOSApiVersion function and specify the target HarmonyOS SDK version.";

/// The fixed sentence `checkAvailable` returns with every refusal.
#[allow(dead_code)] // exported rule surface (`checkAvailable`), exercised by the tests.
pub(crate) const UNAVAILABLE_MESSAGE: &str = "The OpenHarmony version must be an integer between 1 and 999, and when the OpenHarmony version is greater than or equal to 26, the version number format also supports the M.S.F format. The HarmonyOS version must follow the M.S.F format, where M is an integer between 1 and 99, and S and F are integers between 0 and 99.";

/// The fixed sentence `checkDistributionOSVersion` returns with every refusal.
#[allow(dead_code)] // exported rule surface (`checkDistributionOSVersion`).
pub(crate) const INVALID_DISTRIBUTION_MESSAGE: &str = "Invalid HarmonyOS version.";

/// What `checkSinceValue` answers, with the optional explanation.
#[allow(dead_code)] // the name the hook exports; `Verdict` is what the build uses.
pub(crate) type SinceVerdict = Verdict;

/// Whether `checkAvailable` accepted its input, and the sentence it refuses with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // exported rule surface; the build path asks `checkSinceValue`.
pub(crate) struct Availability {
    pub(crate) result: bool,
    pub(crate) message: Option<&'static str>,
}

/// The one release a HarmonyOS version names, when the SDK maps it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // exported rule surface; the build path asks `checkSinceValue`.
pub(crate) struct Distribution {
    pub(crate) valid: bool,
    pub(crate) version: String,
    pub(crate) message: &'static str,
}

// ─── regexes, one per format predicate ────────────────────────────

fn cached<'a>(slot: &'a OnceLock<Regex>, pattern: &str) -> &'a Regex {
    slot.get_or_init(|| Regex::new(pattern).expect("the SDK hook's pattern compiles"))
}

fn pure_number() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^[0-9]+(\.[0-9]+)?$")
}

fn bracket_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}\([0-9]+\)$")
}

fn ge26_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}$")
}

fn ohxx_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^OpenHarmony\s+[0-9]+(\.[0-9]+)?$")
}

fn oh_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^OpenHarmony\s+[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}$")
}

fn hs_version() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^HarmonyOS\s+[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}$")
}

fn ten_thousandth_digits() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"^[0-9]+$")
}

fn bracket_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"\(([0-9]+)\)")
}

fn ohxx_num() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"OpenHarmony\s+([0-9]+(\.[0-9]+)?)")
}

fn xyz_digits() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    cached(&RE, r"([0-9]+\.[0-9]+\.[0-9]+)")
}

// ─── the version map ──────────────────────────────────────────────

/// The OpenHarmony API level → HarmonyOS release table (`sdkApiVersionMap.json`).
///
/// Keyed by the level, valued by the releases it carries; a level that maps to more than one
/// release is what scene 1 refuses to compare against (see [`check_since_value`]).
///
/// Keys are iterated in ascending order, which is the order the JS object yields for these
/// integer-like keys, so "first release of a level" means the same thing on both sides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct VersionMap {
    entries: BTreeMap<String, Vec<String>>,
}

impl VersionMap {
    /// Parse the JSON document the SDK ships.
    pub(crate) fn from_json(text: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("parse version map: {e}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| "version map is not a JSON object".to_string())?;
        let mut entries = BTreeMap::new();
        for (key, releases) in object {
            let list = releases
                .as_array()
                .ok_or_else(|| format!("version map '{key}' is not an array"))?;
            let mut versions = Vec::with_capacity(list.len());
            for release in list {
                let release = release
                    .as_str()
                    .ok_or_else(|| format!("version map '{key}' holds a non-string release"))?;
                versions.push(release.to_string());
            }
            entries.insert(key.clone(), versions);
        }
        Ok(Self { entries })
    }

    /// Read the table from `path`.
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Self::from_json(&text)
    }

    /// The table as the installed SDK ships it, frozen at the version this port was written for.
    ///
    /// Used only when the SDK carries no `sdkApiVersionMap.json` (an older SDK, or a data
    /// override that lists only the whitelist): the hook cannot answer at all without a table,
    /// and answering with the shipped one is what the reference would do with that SDK.
    pub(crate) fn embedded() -> Self {
        Self::from_json(EMBEDDED_MAP).expect("the embedded map parses")
    }

    /// Number of levels the map knows.
    #[allow(dead_code)] // read by the tests and by `deps` reporting; not by a comparison.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// The first release a level maps to, if the map knows the level.
    ///
    /// `findVersionByXX`: the key is `String(Math.ceil(parseFloat(xx)))`, so `12.4` reads as
    /// `"12"` and `26` reads as `"26"` — a level the map spells `"26.0.0"` is not found.
    fn find_version_by_xx(&self, xx: f64) -> &[String] {
        let key = format!("{}", xx.ceil() as i64);
        self.entries.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Every level whose releases include `version` (`findXXByVersion`, document order).
    fn find_xx_by_version(&self, version: &str) -> Vec<String> {
        let mut out = Vec::new();
        for (key, releases) in &self.entries {
            for release in releases {
                if let Some(captures) = xyz_digits().captures(release) {
                    if captures.get(1).map(|m| m.as_str()) == Some(version) {
                        out.push(key.clone());
                    }
                }
            }
        }
        out
    }
}

/// The table the installed SDK shipped when this port was written (12..24 plus `26.0.0`).
///
/// Read out of `<hms sdk>/ets/build-tools/ts-checker-hooks/sdkApiVersionMap.json` rather than
/// derived: it is SDK data, not a rule.
pub(crate) const EMBEDDED_MAP: &str = r#"{
  "12": ["5.0.0(12)"],
  "13": ["5.0.1(13)"],
  "14": ["5.0.2(14)"],
  "15": ["5.0.3(15)"],
  "16": ["5.0.4(16)"],
  "17": ["5.0.5(17)"],
  "18": ["5.1.0(18)"],
  "19": ["5.1.1(19)"],
  "20": ["6.0.0(20)"],
  "21": ["6.0.1(21)"],
  "22": ["6.0.2(22)"],
  "23": ["6.1.0(23)"],
  "24": ["6.1.1(24)"],
  "26.0.0": ["26.0.0"]
}"#;

// ─── format predicates ───────────────────────────────────────────

fn is_pure_number(text: &str) -> bool {
    pure_number().is_match(text)
}

fn is_bracket_version(text: &str) -> bool {
    bracket_version().is_match(text)
}

fn is_ge26_version(text: &str) -> bool {
    ge26_version().is_match(text)
}

fn is_ohxx(text: &str) -> bool {
    ohxx_version().is_match(text)
}

fn is_oh_version(text: &str) -> bool {
    oh_version().is_match(text)
}

fn is_hs_version(text: &str) -> bool {
    hs_version().is_match(text)
}

/// The linter's five-digit encoding: plain digits, at least five and fewer than seven.
fn is_ten_thousandth(text: &str) -> bool {
    ten_thousandth_digits().is_match(text) && text.len() >= 5 && text.len() < 7
}

/// Any shape a `X.Y.Z` comparison accepts: a HarmonyOS/OpenHarmony version, a level with its
/// release in parentheses, or a bare `M.S.F`.
fn is_xyz_type(text: &str) -> bool {
    is_bracket_version(text) || is_ge26_version(text) || is_hs_version(text) || is_oh_version(text)
}

// ─── value predicates ────────────────────────────────────────────

/// The leading number of `text`, as `parseFloat` reads it (trailing text is ignored).
fn parse_float(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let mut end = 0;
    let mut seen_digit = false;
    let mut seen_dot = false;
    for (index, character) in text.char_indices() {
        match character {
            '+' | '-' if index == 0 => {}
            '0'..='9' => seen_digit = true,
            '.' if !seen_dot => seen_dot = true,
            _ => break,
        }
        end = index + character.len_utf8();
    }
    if !seen_digit {
        return None;
    }
    text[..end].parse::<f64>().ok()
}

/// `parseInt`: the leading number truncated toward zero.
fn parse_int(text: &str) -> Option<i64> {
    parse_float(text).map(|value| value.trunc() as i64)
}

/// `Math.ceil(parseFloat(text))`.
fn ceil_number(text: &str) -> Option<i64> {
    parse_float(text).map(|value| value.ceil() as i64)
}

/// The API level in `5.0.0(12)`.
fn extract_bracket_num(text: &str) -> Option<i64> {
    let captures = bracket_num().captures(text)?;
    captures.get(1)?.as_str().parse().ok()
}

/// The level in `OpenHarmony 12` / `OpenHarmony 5.0.0`, rounded up.
fn extract_ohxx_num(text: &str) -> Option<i64> {
    let captures = ohxx_num().captures(text)?;
    parse_float(captures.get(1)?.as_str()).map(|value| value.ceil() as i64)
}

/// `x * 10000 + y * 100 + z` for the `X.Y.Z` digits of a version.
fn calculate_ten_thousandth(text: &str) -> Option<i64> {
    let captures = xyz_digits().captures(text)?;
    let parts: Vec<i64> = captures
        .get(1)?
        .as_str()
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    if parts.len() != 3 {
        return None;
    }
    Some(parts[0] * 10000 + parts[1] * 100 + parts[2])
}

/// The inverse encoding. The digits are not zero-padded upstream, and neither are they here.
fn parse_ten_thousandth(value: i64) -> String {
    let x = value / 10000;
    let remainder = value % 10000;
    let y = remainder / 100;
    let z = remainder % 100;
    format!("{x}.{y}.{z}")
}

/// `getXXValue`: the API level a value names, when it names one directly.
fn get_xx_value(text: &str) -> Option<i64> {
    if is_pure_number(text) {
        return ceil_number(text);
    }
    if is_ohxx(text) {
        return extract_ohxx_num(text);
    }
    if is_bracket_version(text) {
        return extract_bracket_num(text);
    }
    None
}

// ─── comparisons ─────────────────────────────────────────────────

fn compare_num(api: i64, target: i64) -> Verdict {
    Verdict::answer(api <= target)
}

fn compare_xyz(api: &str, target: &str) -> Verdict {
    match (
        calculate_ten_thousandth(api),
        calculate_ten_thousandth(target),
    ) {
        (Some(api), Some(target)) => Verdict::answer(api <= target),
        _ => Verdict::answer(false),
    }
}

#[allow(dead_code)] // kept because the hook exports it; no scene reaches it.
fn compare_xx_to_xyz(map: &VersionMap, xx: i64, target: &str) -> Verdict {
    let releases = map.find_version_by_xx(xx as f64);
    let Some(first) = releases.first() else {
        return Verdict::answer(false);
    };
    match (
        calculate_ten_thousandth(first),
        calculate_ten_thousandth(target),
    ) {
        (Some(api), Some(target)) => Verdict::answer(api <= target),
        _ => Verdict::answer(false),
    }
}

fn compare_xx_and_ten_thousandth(map: &VersionMap, xx: i64, ten_thousandth: &str) -> Verdict {
    let releases = map.find_version_by_xx(xx as f64);
    if let Some(first) = releases.first() {
        let api = calculate_ten_thousandth(first);
        let target = parse_int(ten_thousandth);
        return match (api, target) {
            (Some(api), Some(target)) => Verdict::answer(api <= target),
            _ => Verdict::answer(false),
        };
    }
    let Some(encoded) = parse_int(ten_thousandth) else {
        return Verdict::answer(false);
    };
    let levels = map.find_xx_by_version(&parse_ten_thousandth(encoded));
    match levels.first().and_then(|level| parse_int(level)) {
        Some(level) => Verdict::answer(xx <= level),
        None => Verdict::answer(false),
    }
}

fn compare_xx_and_xyz_two_way(map: &VersionMap, xx: i64, xyz: &str) -> Verdict {
    let releases = map.find_version_by_xx(xx as f64);
    if let Some(first) = releases.first() {
        return match (
            calculate_ten_thousandth(first),
            calculate_ten_thousandth(xyz),
        ) {
            (Some(api), Some(target)) => Verdict::answer(api <= target),
            _ => Verdict::answer(false),
        };
    }
    let Some(captures) = xyz_digits().captures(xyz) else {
        return Verdict::answer(false);
    };
    let Some(version) = captures.get(1) else {
        return Verdict::answer(false);
    };
    let levels = map.find_xx_by_version(version.as_str());
    match levels.first().and_then(|level| parse_int(level)) {
        Some(level) => Verdict::answer(xx <= level),
        None => Verdict::answer(false),
    }
}

fn compare_xyz_and_xx_two_way(map: &VersionMap, xyz: &str, xx: i64) -> Verdict {
    let releases = map.find_version_by_xx(xx as f64);
    if let Some(first) = releases.first() {
        return match (
            calculate_ten_thousandth(xyz),
            calculate_ten_thousandth(first),
        ) {
            (Some(api), Some(target)) => Verdict::answer(api <= target),
            _ => Verdict::answer(false),
        };
    }
    let Some(captures) = xyz_digits().captures(xyz) else {
        return Verdict::answer(false);
    };
    let Some(version) = captures.get(1) else {
        return Verdict::answer(false);
    };
    let levels = map.find_xx_by_version(version.as_str());
    match levels.first().and_then(|level| parse_int(level)) {
        Some(level) => Verdict::answer(level <= xx),
        None => Verdict::answer(false),
    }
}

// ─── scenes ──────────────────────────────────────────────────────

/// Scene 0: `ComparisonSenario.Trigger` — the plain "is this API old enough for the project" ask.
fn handle_scene0(map: &VersionMap, api: &str, target: &str) -> Verdict {
    if is_pure_number(api) {
        if is_bracket_version(target) {
            let Some(api) = parse_int(api) else {
                return Verdict::answer(false);
            };
            let Some(target) = extract_bracket_num(target) else {
                return Verdict::answer(false);
            };
            return compare_num(api, target);
        }
        if is_ge26_version(target) {
            let Some(api) = parse_int(api) else {
                return Verdict::answer(false);
            };
            return compare_xx_and_xyz_two_way(map, api, target);
        }
    }
    if is_ohxx(api) {
        let xx = extract_ohxx_num(api);
        if is_bracket_version(target) {
            let (Some(xx), Some(target)) = (xx, extract_bracket_num(target)) else {
                return Verdict::answer(false);
            };
            return compare_num(xx, target);
        }
        if is_ge26_version(target) {
            let Some(xx) = xx else {
                return Verdict::answer(false);
            };
            return compare_xx_and_xyz_two_way(map, xx, target);
        }
    }
    if is_xyz_type(api) && (is_bracket_version(target) || is_ge26_version(target)) {
        return compare_xyz(api, target);
    }
    Verdict::answer(false)
}

/// Scene 0's scene-1 handler table, in the order the upstream file tries them.
fn scene1_xx_comparison(api_xx: Option<i64>, target_xx: Option<i64>) -> Option<Verdict> {
    match (api_xx, target_xx) {
        (Some(api), Some(target)) => Some(compare_num(api, target)),
        _ => None,
    }
}

fn scene1_xx_to_xyz(map: &VersionMap, api_xx: Option<i64>, target: &str) -> Option<Verdict> {
    let api_xx = api_xx?;
    if is_ge26_version(target) {
        return Some(compare_xx_and_xyz_two_way(map, api_xx, target));
    }
    if is_oh_version(target) {
        return Some(compare_xx_and_xyz_two_way(map, api_xx, target));
    }
    None
}

fn scene1_xyz_to_xx(map: &VersionMap, api_tag: &str, target_xx: Option<i64>) -> Option<Verdict> {
    let target_xx = target_xx?;
    if is_hs_version(api_tag) || is_oh_version(api_tag) {
        return Some(compare_xyz_and_xx_two_way(map, api_tag, target_xx));
    }
    if is_ge26_version(api_tag) {
        let releases = map.find_version_by_xx(target_xx as f64);
        let Some(first) = releases.first() else {
            return Some(Verdict::answer(false));
        };
        return match (
            calculate_ten_thousandth(api_tag),
            calculate_ten_thousandth(first),
        ) {
            (Some(api), Some(target)) => Some(Verdict::answer(api <= target)),
            _ => Some(Verdict::answer(false)),
        };
    }
    None
}

fn scene1_xyz_comparison(api: &str, target: &str) -> Option<Verdict> {
    if is_xyz_type(api) && is_xyz_type(target) {
        return Some(compare_xyz(api, target));
    }
    None
}

/// Scene 1: `ComparisonSenario.SuppressByOHVersion`.
fn handle_scene1(map: &VersionMap, api: &str, target: &str) -> Verdict {
    let api_xx = get_xx_value(api);
    let target_xx = get_xx_value(target);
    if let Some(verdict) = scene1_xx_comparison(api_xx, target_xx) {
        return verdict;
    }
    if let Some(verdict) = scene1_xx_to_xyz(map, api_xx, target) {
        return verdict;
    }
    if let Some(verdict) = scene1_xyz_to_xx(map, api, target_xx) {
        return verdict;
    }
    if let Some(verdict) = scene1_xyz_comparison(api, target) {
        return verdict;
    }
    Verdict::answer(false)
}

/// Scene 2: `ComparisonSenario.SuppressByOtherOSVersion`.
fn handle_scene2(map: &VersionMap, api: &str, target: &str) -> Verdict {
    if is_ten_thousandth(target) {
        if is_pure_number(api) {
            if let Some(api) = parse_int(api) {
                return compare_xx_and_ten_thousandth(map, api, target);
            }
            return Verdict::answer(false);
        }
        if is_ohxx(api) {
            if let Some(xx) = extract_ohxx_num(api) {
                return compare_xx_and_ten_thousandth(map, xx, target);
            }
            return Verdict::answer(false);
        }
        if is_xyz_type(api) {
            return match (calculate_ten_thousandth(api), parse_int(target)) {
                (Some(api), Some(target)) => Verdict::answer(api <= target),
                _ => Verdict::answer(false),
            };
        }
    }

    if is_hs_version(target) {
        if is_pure_number(api) || is_ohxx(api) {
            let xx = if is_pure_number(api) {
                parse_int(api)
            } else {
                extract_ohxx_num(api)
            };
            let Some(xx) = xx else {
                return Verdict::answer(false);
            };
            return compare_xx_and_xyz_two_way(map, xx, target);
        }
        if is_xyz_type(api) {
            return compare_xyz(api, target);
        }
    }

    if is_ge26_version(target) {
        if is_pure_number(api) || is_ohxx(api) {
            let xx = if is_pure_number(api) {
                parse_int(api)
            } else {
                extract_ohxx_num(api)
            };
            let Some(xx) = xx else {
                return Verdict::answer(false);
            };
            return compare_xx_and_xyz_two_way(map, xx, target);
        }
        if is_xyz_type(api) {
            return compare_xyz(api, target);
        }
    }

    Verdict::answer(false)
}

/// `checkSinceValue(apiTagValue, targetValue, triggerScene)`.
///
/// Scene 1 first refuses when either value is a level the table maps to more than one HarmonyOS
/// release: comparing against "the" release of that level would pick one arbitrarily.
pub(crate) fn check_since_value(
    map: &VersionMap,
    api_tag_value: &str,
    target_value: &str,
    scene: u8,
) -> Verdict {
    let api_tag_value = api_tag_value.trim();
    let target_value = target_value.trim();

    if scene == 1 {
        for value in [api_tag_value, target_value] {
            if is_pure_number(value) {
                if let Some(level) = ceil_number(value) {
                    if map.find_version_by_xx(level as f64).len() > 1 {
                        return Verdict::with_message(false, MULTI_VERSION_MESSAGE);
                    }
                }
            }
        }
    }

    match scene {
        0 => handle_scene0(map, api_tag_value, target_value),
        1 => handle_scene1(map, api_tag_value, target_value),
        2 => handle_scene2(map, api_tag_value, target_value),
        _ => Verdict::answer(false),
    }
}

/// `checkAvailable(minApiVersion)`: the accepted shapes are `HarmonyOS M.S.F` and a bare `M.S.F`.
#[allow(dead_code)] // exported rule surface, exercised by the tests below.
pub(crate) fn check_available(min_api_version: &str) -> Availability {
    static HARMONYOS_MSF: OnceLock<Regex> = OnceLock::new();
    static MSF: OnceLock<Regex> = OnceLock::new();
    let harmonyos = cached(
        &HARMONYOS_MSF,
        r"^HarmonyOS ([0-9]{1,2}\.[0-9]{1,2}\.[0-9]{1,2})$",
    );
    let msf = cached(&MSF, r"^[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}$");

    let version = if let Some(captures) = harmonyos.captures(min_api_version) {
        captures.get(1).map(|m| m.as_str().to_string())
    } else if msf.is_match(min_api_version) {
        Some(min_api_version.to_string())
    } else {
        None
    };
    let Some(version) = version else {
        return Availability {
            result: false,
            message: Some(UNAVAILABLE_MESSAGE),
        };
    };
    let parts: Vec<Option<i64>> = version
        .split('.')
        .map(|part| part.parse::<i64>().ok())
        .collect();
    if parts.len() != 3 || parts.iter().any(Option::is_none) {
        return Availability {
            result: false,
            message: Some(UNAVAILABLE_MESSAGE),
        };
    }
    let (x, y, z) = (
        parts[0].unwrap_or(0),
        parts[1].unwrap_or(0),
        parts[2].unwrap_or(0),
    );
    if x > 0 && y >= 0 && z >= 0 {
        Availability {
            result: true,
            message: None,
        }
    } else {
        Availability {
            result: false,
            message: Some(UNAVAILABLE_MESSAGE),
        }
    }
}

/// `checkDistributionOSVersion(version)`: is the HarmonyOS version a release the SDK maps, and
/// to which OpenHarmony level.
#[allow(dead_code)] // exported rule surface, exercised by the tests below.
pub(crate) fn check_distribution_os_version(map: &VersionMap, version: &str) -> Distribution {
    static WITH_LEVEL: OnceLock<Regex> = OnceLock::new();
    static PLAIN: OnceLock<Regex> = OnceLock::new();
    let with_level = cached(
        &WITH_LEVEL,
        r"^[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}\([0-9]+\)$",
    );
    let plain = cached(&PLAIN, r"^[1-9][0-9]?\.[0-9]{1,2}\.[0-9]{1,2}$");

    if !with_level.is_match(version) && !plain.is_match(version) {
        return Distribution {
            valid: false,
            version: String::new(),
            message: INVALID_DISTRIBUTION_MESSAGE,
        };
    }

    let prefix = format!("{version}(");
    for (level, releases) in &map.entries {
        let matched = releases
            .iter()
            .any(|release| release == version || release.starts_with(&prefix));
        if matched {
            return Distribution {
                valid: true,
                version: level.clone(),
                message: "",
            };
        }
    }

    Distribution {
        valid: false,
        version: String::new(),
        message: INVALID_DISTRIBUTION_MESSAGE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> VersionMap {
        VersionMap::embedded()
    }

    /// Every row of this table is an answer produced by the SDK's own `since-checker.js`, run
    /// under node against the SDK's own `sdkApiVersionMap.json` (the harness is quoted in
    /// `work-reports/BLD-DEPS.md`). The table pins the port to the file it was ported from.
    #[test]
    fn the_sdk_hooks_answers_are_reproduced() {
        let map = map();
        let cases: &[(u8, &str, &str, bool)] = &[
            (0, "12", "5.0.0(12)", true),
            (0, "12", "5.0.0(11)", false),
            (0, "12", "6.0.0", true),
            (0, "12", "26.0.0", true),
            (0, "26", "6.0.0", false),
            (0, "OpenHarmony 12", "5.0.0(12)", true),
            (0, "OpenHarmony 12", "26.0.0", true),
            (0, "5.0.0(12)", "12", false),
            (0, "5.0.0(12)", "6.0.0", true),
            (0, "5.0.0(12)", "5.0.0(13)", true),
            (0, "bogus", "12", false),
            (0, "12", "bogus", false),
            (0, "HarmonyOS 5.0.0", "5.0.0(12)", true),
            (1, "12", "12", true),
            (1, "12", "9", false),
            (1, "12", "6.0.0", true),
            (1, "12", "26.0.0", true),
            (1, "5.0.0(12)", "13", true),
            (1, "5.0.0(12)", "12", true),
            (1, "HarmonyOS 5.0.0", "12", true),
            (1, "26.0.0", "26.0.0", true),
            (1, "HarmonyOS 5.0.0", "HarmonyOS 5.0.0", true),
            (1, "12", "HarmonyOS 5.0.0", false),
            (2, "12", "50012", true),
            (2, "12", "50011", true),
            (2, "26", "260000", true),
            (2, "12", "HarmonyOS 5.0.0", true),
            (2, "12", "6.0.0", true),
            (2, "5.0.0(12)", "6.0.0", true),
            (2, "5.0.0(12)", "50012", true),
            (2, "OpenHarmony 12", "50012", true),
            (2, "OpenHarmony 6.0.1", "50012", false),
            (3, "12", "12", false),
        ];
        for &(scene, api, target, expected) in cases {
            let verdict = check_since_value(&map, api, target, scene);
            assert_eq!(
                verdict.result, expected,
                "scene {scene}: checkSinceValue({api:?}, {target:?}) expected {expected}"
            );
            assert_eq!(
                verdict.message, None,
                "scene {scene}: no message for a plain answer"
            );
        }
    }

    /// Scene 1's refusal is the upstream sentence, byte for byte; the table it needs (one level,
    /// two HarmonyOS releases) is not in the installed SDK, so the JS was run with a copied map.
    #[test]
    fn scene_one_refuses_a_level_with_several_releases() {
        let map = VersionMap::from_json(r#"{"12":["5.0.0(12)","5.0.1(12)"],"13":["5.0.1(13)"]}"#)
            .expect("map parses");
        let verdict = check_since_value(&map, "12", "5.0.0(12)", 1);
        assert!(!verdict.result);
        assert_eq!(verdict.message.as_deref(), Some(MULTI_VERSION_MESSAGE));
        let verdict = check_since_value(&map, "12", "13", 1);
        assert!(!verdict.result);
        assert_eq!(verdict.message.as_deref(), Some(MULTI_VERSION_MESSAGE));
        // A level with one release in the same table is answered normally.
        assert!(check_since_value(&map, "5.0.0(12)", "5.0.0(12)", 1).result);
        assert!(check_since_value(&map, "5.0.0(12)", "13", 1).result);
    }

    /// The same answers through the exported `checkAvailable` (JS: `checkAvailable`).
    #[test]
    fn check_available_matches_the_sdk_hook() {
        let accepted = ["5.0.0", "HarmonyOS 5.0.0", "26.0.0"];
        let refused = ["12", "0.5.0", "5.0.0(12)", "100.0.0", "abc"];
        for value in accepted {
            let answer = check_available(value);
            assert!(answer.result, "checkAvailable({value:?}) must accept");
            assert_eq!(answer.message, None);
        }
        for value in refused {
            let answer = check_available(value);
            assert!(!answer.result, "checkAvailable({value:?}) must refuse");
            assert_eq!(answer.message, Some(UNAVAILABLE_MESSAGE));
        }
    }

    /// The same answers through the exported `checkDistributionOSVersion`.
    #[test]
    fn distribution_versions_match_the_sdk_hook() {
        let map = map();
        let cases: &[(&str, bool, &str)] = &[
            ("5.0.0(12)", true, "12"),
            ("5.0.0", true, "12"),
            ("6.0.0", true, "20"),
            ("6.0.0(21)", false, ""),
            ("26.0.0", true, "26.0.0"),
            ("0.5.0", false, ""),
            ("abc", false, ""),
        ];
        for &(version, valid, level) in cases {
            let answer = check_distribution_os_version(&map, version);
            assert_eq!(
                answer.valid, valid,
                "checkDistributionOSVersion({version:?})"
            );
            assert_eq!(
                answer.version, level,
                "checkDistributionOSVersion({version:?})"
            );
            let expected_message = if valid {
                ""
            } else {
                INVALID_DISTRIBUTION_MESSAGE
            };
            assert_eq!(answer.message, expected_message);
        }
    }

    #[test]
    fn the_embedded_map_is_the_documents_the_sdk_ships() {
        let map = VersionMap::embedded();
        assert_eq!(map.len(), 14);
        assert_eq!(map.find_version_by_xx(12.0), &["5.0.0(12)".to_string()]);
        assert_eq!(map.find_version_by_xx(26.0), &[] as &[String]);
        assert_eq!(map.find_version_by_xx(26.4), &[] as &[String]);
        // `20.9` rounds up to level 21, the shape `Math.ceil` gives the hook's key.
        assert_eq!(map.find_version_by_xx(20.9), &["6.0.1(21)".to_string()]);
        assert_eq!(map.find_xx_by_version("6.0.0"), vec!["20".to_string()]);
        assert_eq!(map.find_xx_by_version("26.0.0"), vec!["26.0.0".to_string()]);
    }

    #[test]
    fn version_arithmetic_reads_the_shapes_the_hook_reads() {
        assert_eq!(parse_float("12abc"), Some(12.0));
        assert_eq!(parse_float("bogus"), None);
        assert_eq!(parse_int("26.0.0"), Some(26));
        assert_eq!(ceil_number("12.4"), Some(13));
        assert_eq!(extract_bracket_num("5.0.0(12)"), Some(12));
        assert_eq!(extract_ohxx_num("OpenHarmony 12"), Some(12));
        assert_eq!(extract_ohxx_num("OpenHarmony 12.4"), Some(13));
        assert_eq!(calculate_ten_thousandth("5.0.1(13)"), Some(50001));
        assert_eq!(calculate_ten_thousandth("HarmonyOS 6.1.0"), Some(60100));
        assert_eq!(calculate_ten_thousandth("no version"), None);
        assert_eq!(parse_ten_thousandth(260000), "26.0.0");
        assert_eq!(parse_ten_thousandth(50012), "5.0.12");
    }

    #[test]
    fn the_format_predicates_split_on_the_documented_shapes() {
        assert!(is_pure_number("12"));
        assert!(is_pure_number("12.4"));
        assert!(!is_pure_number("12.4.1"));
        assert!(is_bracket_version("5.0.0(12)"));
        assert!(!is_bracket_version("5.0.0"));
        assert!(is_ge26_version("6.0.0"));
        assert!(is_ge26_version("26.0.0"));
        assert!(!is_ge26_version("6.0.0(20)"));
        assert!(is_ohxx("OpenHarmony 12"));
        assert!(is_ohxx("OpenHarmony 12.4"));
        assert!(is_oh_version("OpenHarmony 5.0.0"));
        assert!(!is_oh_version("OpenHarmony 12"));
        assert!(is_hs_version("HarmonyOS 5.0.0"));
        assert!(is_ten_thousandth("50012"));
        assert!(!is_ten_thousandth("5001"));
        assert!(!is_ten_thousandth("5000123"));
        assert!(is_xyz_type("5.0.0(12)"));
        assert!(is_xyz_type("HarmonyOS 5.0.0"));
        assert!(!is_xyz_type("12"));
    }
}
