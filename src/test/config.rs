//! `[test]` / `[[test.suite]]` / `[[test.suite.steps]]` in hvolt.toml.
//!
//! The parser accepts the whole step vocabulary on purpose: an unimplemented step has to fail
//! as `TEST.STEP.UNSUPPORTED` at plan time, not as a TOML type error. `plan` owns the allow-list.
//!
//! ```toml
//! [test]
//! out_dir    = "build/test"
//! timeout_ms = 600000
//!
//! [[test.suite]]
//! kind   = "ui"
//! name   = "login"
//! bundle = "com.example.demo"
//!
//! [[test.suite.steps]]
//! action   = "assert_visible"
//! selector = { resource_id = "login_button" }
//! ```

use std::path::Path;

use serde::Deserialize;

use crate::support::result::Error;

use super::usage;

pub(crate) const DEFAULT_OUT_DIR: &str = "build/test";
pub(crate) const DEFAULT_RUN_TIMEOUT_MS: u64 = 600_000;
pub(crate) const DEFAULT_STEP_TIMEOUT_MS: u64 = 15_000;
pub(crate) const MAX_TIMEOUT_MS: u64 = 3_600_000;

/// The subset of `hvolt.toml` this command reads. Unknown keys stay ignored, so the rest of
/// the project file is the other commands' business, exactly as serde already treats it.
#[derive(Debug, Deserialize, Default)]
pub(crate) struct TestFile {
    #[serde(default)]
    pub(crate) test: Option<TestConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TestConfig {
    #[serde(default = "default_out_dir")]
    pub(crate) out_dir: String,
    #[serde(default = "default_run_timeout")]
    pub(crate) timeout_ms: u64,
    /// Caps the single-task licence carries into this run (`[test.input]`).
    #[serde(default)]
    pub(crate) input: InputCaps,
    #[serde(default, rename = "suite")]
    pub(crate) suites: Vec<TestSuite>,
}

/// `[test.input]`: the licence's ceilings. The CLI may tighten `max_ops`; it cannot raise them
/// past these without editing the declaration.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct InputCaps {
    #[serde(default = "default_max_ops")]
    pub(crate) max_ops: u32,
    #[serde(default = "default_min_interval_ms")]
    pub(crate) min_interval_ms: u32,
    #[serde(default = "default_max_duration_ms")]
    pub(crate) max_duration_ms: u64,
}

impl Default for InputCaps {
    fn default() -> Self {
        Self {
            max_ops: default_max_ops(),
            min_interval_ms: default_min_interval_ms(),
            max_duration_ms: default_max_duration_ms(),
        }
    }
}

fn default_max_ops() -> u32 {
    200
}

fn default_min_interval_ms() -> u32 {
    500
}

fn default_max_duration_ms() -> u64 {
    600_000
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TestSuite {
    /// `ui` in this build; `monkey` is declared but not implemented (refused at plan time).
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) bundle: String,
    #[serde(default)]
    pub(crate) device: Option<String>,
    #[serde(default)]
    pub(crate) timeout_ms: Option<u64>,
    #[serde(default = "default_true")]
    pub(crate) fail_fast: bool,
    #[serde(default = "default_max_failures")]
    pub(crate) max_failures: u32,
    /// Opt-in preflight: the declared bundle must own the focused window (read-only hidumper).
    #[serde(default)]
    pub(crate) require_foreground: bool,
    /// Test an application that is not `[app].bundle`.
    #[serde(default)]
    pub(crate) external: bool,
    // ── monkey (`kind = "monkey"`); rejected on a ui suite ──────────────────────────────
    #[serde(default)]
    pub(crate) seed: Option<u64>,
    #[serde(default)]
    pub(crate) iterations: Option<u32>,
    #[serde(default)]
    pub(crate) duration_s: Option<u32>,
    #[serde(default)]
    pub(crate) interval_ms: Option<u32>,
    #[serde(default)]
    pub(crate) capture_screenshots: bool,
    #[serde(default)]
    pub(crate) bw_screen_check: bool,
    #[serde(default)]
    pub(crate) steps: Vec<TestStep>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub(crate) struct TestStep {
    #[serde(default)]
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) selector: Option<SelectorSpec>,
    #[serde(default)]
    pub(crate) timeout_ms: Option<u64>,
    // Parsed only so an injection step is refused with a precise message instead of a
    // deserialisation error. Nothing below reaches a device in this build.
    #[serde(default)]
    pub(crate) point: Option<Vec<i64>>,
    #[serde(default)]
    pub(crate) from: Option<Vec<i64>>,
    #[serde(default)]
    pub(crate) to: Option<Vec<i64>>,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) text_env: Option<String>,
    #[serde(default)]
    pub(crate) key: Option<String>,
    #[serde(default)]
    pub(crate) direction: Option<i64>,
    #[serde(default)]
    pub(crate) velocity: Option<i64>,
    #[serde(default)]
    pub(crate) ms: Option<u64>,
}

/// A selector over the `dumpLayout` tree. Every set field must match; `index` picks one of
/// several matches. `resource_id` is the dump's `attributes.id` (aliases `resourceId` and
/// `resource_id` are accepted because the device key has not been observed on this hardware).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct SelectorSpec {
    #[serde(default, alias = "id", alias = "resourceId")]
    pub(crate) resource_id: Option<String>,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) text_contains: Option<String>,
    #[serde(default, rename = "type")]
    pub(crate) node_type: Option<String>,
    #[serde(default)]
    pub(crate) index: Option<usize>,
}

impl SelectorSpec {
    /// A short human face for the envelope and the test lines.
    pub(crate) fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(id) = &self.resource_id {
            parts.push(format!("id={id}"));
        }
        if let Some(text) = &self.text {
            parts.push(format!("text={text:?}"));
        }
        if let Some(text) = &self.text_contains {
            parts.push(format!("text_contains={text:?}"));
        }
        if let Some(kind) = &self.node_type {
            parts.push(format!("type={kind}"));
        }
        if let Some(index) = self.index {
            parts.push(format!("index={index}"));
        }
        parts.join(" ")
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.resource_id.is_none()
            && self.text.is_none()
            && self.text_contains.is_none()
            && self.node_type.is_none()
    }
}

fn default_out_dir() -> String {
    DEFAULT_OUT_DIR.to_string()
}

fn default_run_timeout() -> u64 {
    DEFAULT_RUN_TIMEOUT_MS
}

fn default_true() -> bool {
    true
}

fn default_max_failures() -> u32 {
    1
}

/// Read the declaration. A missing `[test]` is a usage error, not an empty run.
pub(crate) fn load(path: &Path) -> Result<TestConfig, Error> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        Error::new(
            super::code("IO"),
            format!("read {}: {error}", path.display()),
        )
    })?;
    let file: TestFile =
        toml::from_str(&text).map_err(|error| usage(format!("{}: {error}", path.display())))?;
    file.test.ok_or_else(|| {
        usage(format!(
            "{}: no [test] section; declare a suite under [[test.suite]]",
            path.display()
        ))
    })
}

/// Pick the suites to run. No names = every declared suite.
pub(crate) fn select<'a>(
    config: &'a TestConfig,
    names: &[String],
) -> Result<Vec<&'a TestSuite>, Error> {
    if names.is_empty() {
        if config.suites.is_empty() {
            return Err(usage(
                "no [[test.suite]] is declared, so there is nothing to run",
            ));
        }
        return Ok(config.suites.iter().collect());
    }
    let mut out: Vec<&TestSuite> = Vec::new();
    for name in names {
        let suite = config
            .suites
            .iter()
            .find(|suite| &suite.name == name)
            .ok_or_else(|| {
                let known: Vec<&str> = config.suites.iter().map(|s| s.name.as_str()).collect();
                usage(format!(
                    "unknown suite {name:?}; declared: {}",
                    if known.is_empty() {
                        "(none)".to_string()
                    } else {
                        known.join(", ")
                    }
                ))
            })?;
        if out.iter().any(|seen| seen.name == suite.name) {
            return Err(usage(format!("suite {name:?} was selected twice")));
        }
        out.push(suite);
    }
    Ok(out)
}

/// Suite-level validation. Step-level refusals live in `plan` so an injection step fails with
/// `TEST.STEP.UNSUPPORTED` (and before a device is opened) rather than as a config error.
pub(crate) fn validate(config: &TestConfig, app_bundle: &str) -> Result<(), Error> {
    if config.timeout_ms == 0 || config.timeout_ms > MAX_TIMEOUT_MS {
        return Err(usage(format!(
            "[test].timeout_ms must be 1..={MAX_TIMEOUT_MS}, got {}",
            config.timeout_ms
        )));
    }
    if config.out_dir.trim().is_empty() {
        return Err(usage("[test].out_dir must not be empty"));
    }
    if config.input.max_ops == 0 || config.input.max_ops > 10_000 {
        return Err(usage(format!(
            "[test.input].max_ops must be 1..=10000, got {}",
            config.input.max_ops
        )));
    }
    if config.input.min_interval_ms > 60_000 {
        return Err(usage(format!(
            "[test.input].min_interval_ms must be 0..=60000, got {}",
            config.input.min_interval_ms
        )));
    }
    if config.input.max_duration_ms == 0 || config.input.max_duration_ms > MAX_TIMEOUT_MS {
        return Err(usage(format!(
            "[test.input].max_duration_ms must be 1..={MAX_TIMEOUT_MS}, got {}",
            config.input.max_duration_ms
        )));
    }
    let mut seen: Vec<&str> = Vec::new();
    for suite in &config.suites {
        validate_suite(suite, app_bundle)?;
        if seen.contains(&suite.name.as_str()) {
            return Err(usage(format!(
                "suite name {:?} is declared twice",
                suite.name
            )));
        }
        seen.push(&suite.name);
    }
    Ok(())
}

fn validate_suite(suite: &TestSuite, app_bundle: &str) -> Result<(), Error> {
    if suite.kind != "ui" && suite.kind != "monkey" {
        return Err(usage(format!(
            "suite {:?}: kind must be `ui` or `monkey`, got {:?}",
            suite.name, suite.kind
        )));
    }
    if suite.name.trim().is_empty() {
        return Err(usage("a suite needs a non-empty name"));
    }
    if !suite
        .name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(usage(format!(
            "suite {:?}: name must be [a-z0-9_-]+",
            suite.name
        )));
    }
    if suite.bundle.trim().is_empty() {
        return Err(usage(format!(
            "suite {:?}: bundle must not be empty",
            suite.name
        )));
    }
    if !suite.external && suite.bundle != app_bundle {
        return Err(usage(format!(
            "suite {:?}: bundle {:?} differs from [app].bundle {:?}; set external = true to test another app",
            suite.name, suite.bundle, app_bundle
        )));
    }
    if suite.max_failures == 0 {
        return Err(usage(format!(
            "suite {:?}: max_failures must be >= 1",
            suite.name
        )));
    }
    if let Some(timeout) = suite.timeout_ms {
        if timeout == 0 || timeout > MAX_TIMEOUT_MS {
            return Err(usage(format!(
                "suite {:?}: timeout_ms must be 1..={MAX_TIMEOUT_MS}, got {timeout}",
                suite.name
            )));
        }
    }
    let monkey_fields = suite.iterations.is_some()
        || suite.duration_s.is_some()
        || suite.interval_ms.is_some()
        || suite.capture_screenshots
        || suite.bw_screen_check;
    match suite.kind.as_str() {
        "ui" => {
            if suite.steps.is_empty() {
                return Err(usage(format!(
                    "suite {:?}: a ui suite needs at least one [[test.suite.steps]]",
                    suite.name
                )));
            }
            if monkey_fields {
                return Err(usage(format!(
                    "suite {:?}: iterations/duration_s/interval_ms/capture_screenshots/bw_screen_check belong to a monkey suite",
                    suite.name
                )));
            }
        }
        "monkey" => {
            if !suite.steps.is_empty() {
                return Err(usage(format!(
                    "suite {:?}: a monkey suite takes no [[test.suite.steps]]",
                    suite.name
                )));
            }
            if suite.iterations.is_some() == suite.duration_s.is_some() {
                return Err(usage(format!(
                    "suite {:?}: set exactly one of iterations or duration_s",
                    suite.name
                )));
            }
            if let Some(interval) = suite.interval_ms {
                if interval == 0 || interval > 60_000 {
                    return Err(usage(format!(
                        "suite {:?}: interval_ms must be 1..=60000, got {interval}",
                        suite.name
                    )));
                }
            }
        }
        _ => {}
    }
    Ok(())
}
