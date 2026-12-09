//! The declaration, the selector, the refusal path, and one end-to-end run against a synthetic
//! layout source. No device is touched by these tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::artifacts::sha256_hex;
use super::config::{self, TestFile};
use super::plan::{self, Action};
use super::run::{self, Options, Source};
use super::selector;
use crate::device::shell::{ShellError, ShellRun};
use crate::device::ui::{UiDump, UiError, UiSummary};

const APP: &str = "com.example.demo";

const LAYOUT: &str = r#"{
  "attributes": {"type": "root", "bounds": "[0,0][1080,1920]", "text": ""},
  "children": [
    {"attributes": {"type": "Column", "bounds": "[0,0][1080,400]", "id": "root_column"}, "children": [
      {"attributes": {"type": "Text", "bounds": "[40,40][600,90]", "text": "Hello", "id": "greeting"}},
      {"attributes": {"type": "Button", "bounds": "[40,120][320,200]", "text": "Log in", "id": "login_button"}}
    ]},
    {"attributes": {"type": "Text", "bounds": "[0,0][0,0]", "text": "hidden", "id": "zero_area"}}
  ]
}"#;

fn declaration(text: &str) -> config::TestConfig {
    toml::from_str::<TestFile>(text)
        .expect("test declaration parses")
        .test
        .expect("[test] present")
}

fn suite_toml(steps: &str) -> String {
    format!(
        r#"
[test]
out_dir = "build/test"

[[test.suite]]
kind = "ui"
name = "login"
bundle = "{APP}"

{steps}
"#
    )
}

#[test]
fn defaults_and_multiple_suites_parse() {
    let config = declaration(
        r#"
[test]
timeout_ms = 120000

[[test.suite]]
kind = "ui"
name = "one"
bundle = "com.example.demo"

[[test.suite.steps]]
action = "assert_visible"
selector = { resource_id = "login_button" }

[[test.suite]]
kind = "ui"
name = "two"
bundle = "com.example.demo"
external = true

[[test.suite.steps]]
action = "assert_not_visible"
selector = { text = "Loading" }
"#,
    );
    assert_eq!(config.out_dir, config::DEFAULT_OUT_DIR);
    assert_eq!(config.timeout_ms, 120_000);
    assert_eq!(config.suites.len(), 2);
    assert!(config.suites[0].fail_fast);
    assert_eq!(config.suites[0].max_failures, 1);
    assert!(config.suites[1].external);
}

#[test]
fn a_missing_test_section_is_a_usage_error() {
    let file: TestFile = toml::from_str("[app]\nbundle = \"x\"\n").expect("parses");
    assert!(file.test.is_none());
}

#[test]
fn bundle_must_match_the_project_unless_external() {
    let mut config = declaration(&suite_toml(
        "[[test.suite.steps]]\naction = \"assert_visible\"\nselector = { text = \"x\" }",
    ));
    config::validate(&config, APP).expect("matching bundle");
    config.suites[0].bundle = "com.other.app".to_string();
    let error = config::validate(&config, APP).expect_err("mismatch refused");
    assert!(format!("{error}").contains("external = true"), "{error}");
    config.suites[0].external = true;
    config::validate(&config, APP).expect("external allows another bundle");
}

#[test]
fn a_ui_suite_needs_steps() {
    let config = declaration(
        r#"
[test]
[[test.suite]]
kind = "ui"
name = "empty"
bundle = "com.example.demo"
"#,
    );
    let error = config::validate(&config, APP).expect_err("no steps refused");
    assert!(format!("{error}").contains("at least one"), "{error}");
}

#[test]
fn input_steps_are_refused_as_unsupported() {
    for action in plan::INPUT_ACTIONS {
        let step: config::TestStep = toml::from_str(&format!(
            "action = \"{action}\"\npoint = [1, 2]\nselector = {{ text = \"x\" }}"
        ))
        .expect("step parses");
        let error = plan::check(0, &step).expect_err("input step refused");
        assert_eq!(error.diagnostic().code().as_str(), "TEST.STEP.UNSUPPORTED");
        assert!(
            format!("{error}").contains("input injection"),
            "{action}: {error}"
        );
    }
}

#[test]
fn readonly_actions_need_a_selector() {
    let step: config::TestStep =
        toml::from_str("action = \"assert_visible\"").expect("step parses");
    let error = plan::check(2, &step).expect_err("selector required");
    assert!(format!("{error}").contains("step 2"), "{error}");
    assert!(format!("{error}").contains("selector"), "{error}");

    let empty: config::TestStep =
        toml::from_str("action = \"assert_visible\"\nselector = { text = \"\" }")
            .expect("step parses");
    assert!(plan::check(0, &empty).is_err());
}

#[test]
fn the_plan_accepts_the_two_readonly_actions() {
    let steps = vec![
        toml::from_str::<config::TestStep>(
            "action = \"assert_visible\"\nselector = { resource_id = \"login_button\" }",
        )
        .expect("parses"),
        toml::from_str::<config::TestStep>(
            "action = \"assert_not_visible\"\nselector = { text = \"Loading\" }",
        )
        .expect("parses"),
    ];
    let actions = plan::check_all(&steps).expect("both allowed");
    assert_eq!(
        actions,
        vec![Action::AssertVisible, Action::AssertNotVisible]
    );
}

#[test]
fn a_mixed_suite_is_refused_before_it_can_reach_a_device() {
    // The first (read-only) step is fine; the second is the injection step. `prepare` must fail
    // on the declaration alone — it has no device argument at all, so a green path here is also
    // proof the refusal happened before any connection existed.
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { text = "Hello" }

[[test.suite.steps]]
action = "click"
point = [10, 20]"#,
    ));
    let error = run::prepare(&config, &[], APP).expect_err("click refused");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.STEP.UNSUPPORTED");
}

#[test]
fn a_monkey_suite_is_refused_as_unsupported() {
    let config = declaration(
        r#"
[test]
[[test.suite]]
kind = "monkey"
name = "stability"
bundle = "com.example.demo"
iterations = 10
"#,
    );
    let error = run::prepare(&config, &[], APP).expect_err("monkey refused");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.STEP.UNSUPPORTED");
}

#[test]
fn selectors_match_by_id_text_and_type() {
    let nodes = selector::parse(LAYOUT.as_bytes()).expect("layout parses");
    assert_eq!(nodes.len(), 5);

    let by_id = config::SelectorSpec {
        resource_id: Some("login_button".to_string()),
        ..config::SelectorSpec::default()
    };
    let chosen = selector::choose(&nodes, &by_id)
        .expect("no ambiguity")
        .expect("one match");
    assert_eq!(chosen.node.text.as_deref(), Some("Log in"));
    assert_eq!(chosen.node.rect.expect("bounds").area(), 280 * 80);

    let by_text = config::SelectorSpec {
        text: Some("Hello".to_string()),
        ..config::SelectorSpec::default()
    };
    assert!(selector::choose(&nodes, &by_text)
        .expect("no ambiguity")
        .is_some());

    let by_type = config::SelectorSpec {
        node_type: Some("Button".to_string()),
        ..config::SelectorSpec::default()
    };
    assert!(selector::choose(&nodes, &by_type)
        .expect("single button")
        .is_some());

    let missing = config::SelectorSpec {
        text: Some("Nope".to_string()),
        ..config::SelectorSpec::default()
    };
    assert!(selector::choose(&nodes, &missing)
        .expect("no error")
        .is_none());
}

#[test]
fn several_matches_need_an_index() {
    let nodes = selector::parse(LAYOUT.as_bytes()).expect("layout parses");
    let text_nodes = config::SelectorSpec {
        node_type: Some("Text".to_string()),
        ..config::SelectorSpec::default()
    };
    let error = selector::choose(&nodes, &text_nodes).expect_err("ambiguous");
    assert!(format!("{error}").contains("add index"), "{error}");

    let picked = config::SelectorSpec {
        node_type: Some("Text".to_string()),
        index: Some(1),
        ..config::SelectorSpec::default()
    };
    let chosen = selector::choose(&nodes, &picked)
        .expect("index resolves")
        .expect("match");
    assert_eq!(chosen.node.resource_id.as_deref(), Some("zero_area"));
}

#[test]
fn bounds_parser_accepts_the_device_shape() {
    let rect = selector::parse_rect("[0,0][1316,2832]").expect("rect");
    assert_eq!((rect.x1, rect.y1, rect.x2, rect.y2), (0, 0, 1316, 2832));
    assert_eq!(selector::parse_rect("not a rect"), None);
    assert_eq!(selector::parse_rect("[0,0][10]"), None);
}

struct FakeSource {
    layout: Vec<u8>,
}

impl Source for FakeSource {
    fn dump(&mut self, _remote: &str, local: &Path, _idle: Duration) -> Result<UiDump, UiError> {
        std::fs::write(local, &self.layout).map_err(|error| UiError::Io(error.to_string()))?;
        Ok(UiDump {
            raw_path: local.to_path_buf(),
            bytes: self.layout.len() as u64,
            sha256: sha256_hex(&self.layout),
            summary: UiSummary {
                node_count: 1,
                depth: 0,
                root_type: None,
                root_bounds: None,
                types: Vec::new(),
                nodes: Vec::new(),
                truncated: false,
            },
        })
    }

    fn shell(&mut self, _argv: &[String], _idle: Duration) -> Result<ShellRun, ShellError> {
        panic!("the read-only runner must not shell out for these steps")
    }
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let path = base.join("test-tests").join(format!(
            "{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&path).expect("scratch");
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run_config(steps: &str) -> config::TestConfig {
    declaration(&suite_toml(steps))
}

fn executed_run_dir(scratch: &Scratch) -> PathBuf {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&scratch.path)
        .expect("read base")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 1, "exactly one task directory: {entries:?}");
    entries.remove(0)
}

#[test]
fn a_passing_run_writes_artifacts_and_a_schema_valid_payload() {
    let scratch = Scratch::new("pass");
    let config = run_config(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { resource_id = "login_button" }

[[test.suite.steps]]
action = "assert_not_visible"
selector = { text = "Loading" }"#,
    );
    let prepared = run::prepare(&config, &[], APP).expect("plan");
    let mut source = FakeSource {
        layout: LAYOUT.as_bytes().to_vec(),
    };
    let options = Options {
        json: false,
        out: Some(scratch.path.clone()),
        device: Some("fake".to_string()),
    };
    run::execute(&prepared, &mut source, &options, &config).expect("run passes");

    let task = executed_run_dir(&scratch);
    let result = std::fs::read(task.join("result.json")).expect("result.json");
    let data: serde_json::Value = serde_json::from_slice(&result).expect("result parses");
    assert_eq!(data["counts"]["steps"], 2);
    assert_eq!(data["counts"]["passed"], 2);
    assert_eq!(data["stop"]["reason"], "all_passed");

    let shape = crate::support::shapes::shape("test.data").expect("test.data shape");
    let schema = crate::support::registry_schema::render(shape);
    crate::support::registry_schema::validate(&data, &schema)
        .unwrap_or_else(|problems| panic!("payload violates its shape: {problems:?}"));

    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("manifest.json")).expect("manifest"))
            .expect("manifest parses");
    assert_eq!(manifest["schema"], "hvolt.test.manifest/v1");
    let artifacts = manifest["artifacts"].as_array().expect("artifact list");
    assert_eq!(artifacts.len(), 3, "two layouts + result.json");
    for artifact in artifacts {
        let path = task.join(artifact["path"].as_str().expect("path"));
        let bytes = std::fs::read(&path).expect("artifact exists");
        assert_eq!(bytes.len() as u64, artifact["bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), artifact["sha256"].as_str().unwrap());
    }
}

#[test]
fn a_failed_assertion_keeps_the_step_and_the_real_reason() {
    let scratch = Scratch::new("fail");
    let config = run_config(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { text = "Missing" }"#,
    );
    let prepared = run::prepare(&config, &[], APP).expect("plan");
    let mut source = FakeSource {
        layout: LAYOUT.as_bytes().to_vec(),
    };
    let options = Options {
        json: false,
        out: Some(scratch.path.clone()),
        device: Some("fake".to_string()),
    };
    let error = run::execute(&prepared, &mut source, &options, &config).expect_err("assert fails");
    assert_eq!(
        error.diagnostic().code().as_str(),
        "TEST.SELECTOR.NOT_FOUND"
    );

    let task = executed_run_dir(&scratch);
    let data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("result.json")).expect("result"))
            .expect("parses");
    assert_eq!(data["counts"]["failed"], 1);
    assert_eq!(data["steps"][0]["ok"], false);
    assert_eq!(data["steps"][0]["error"]["code"], "TEST.SELECTOR.NOT_FOUND");
    assert_eq!(data["stop"]["reason"], "step_failed");
}

#[test]
fn assert_visible_rejects_a_zero_area_node() {
    let config = run_config(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { resource_id = "zero_area" }"#,
    );
    let prepared = run::prepare(&config, &[], APP).expect("plan");
    let scratch = Scratch::new("zero");
    let mut source = FakeSource {
        layout: LAYOUT.as_bytes().to_vec(),
    };
    let options = Options {
        json: false,
        out: Some(scratch.path.clone()),
        device: None,
    };
    let error = run::execute(&prepared, &mut source, &options, &config).expect_err("zero area");
    assert!(format!("{error}").contains("drawable bounds"), "{error}");
}

#[test]
fn the_hidumper_table_and_ps_parsers_agree_on_the_documented_sample() {
    let table = "WindowName             DisplayId Pid     WinId Type Mode Flag ZOrd Orientation [ x    y    w    h    ]\n\
ScreenLockWindow       0         1274    2     2110 1    0    4    0           [ 0    0    720  1280 ]\n\
settings0              0         10733   11    1    1    1    1    0           [ 0    72   720  1136 ]\n\
Focus window: 11\n";
    assert_eq!(run::parse_focus_window(table), Some(11));
    assert_eq!(run::parse_window_pid(table, 11), Some(10733));
    assert_eq!(run::parse_window_pid(table, 2), Some(1274));
    assert!(run::pid_line_has_bundle(
        "10733 com.example.demo\n1274 com.ohos.systemui\n",
        10733,
        "com.example.demo"
    ));
    assert!(!run::pid_line_has_bundle(
        "10733 com.example.demo\n",
        1274,
        "com.example.demo"
    ));
}
