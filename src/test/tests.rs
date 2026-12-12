//! Declaration, licence, input, monkey and the two runner paths — against a scripted source.
//! No device is touched by these tests.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::artifacts::sha256_hex;
use super::config::{self, TestFile};
use super::input::{self, InputAction};
use super::license::{self, InputLicense, Limits};
use super::plan::{self, StepAction};
use super::run::{self, Options, Source};
use super::selector;
use crate::device::shell::{ShellEnd, ShellError, ShellRun};
use crate::device::ui::{UiDump, UiError, UiSummary};
use crate::support::result::Error;

const APP: &str = "com.example.demo";
const SECRET: &str = "s3cret-value-42";

const LAYOUT: &str = r#"{
  "attributes": {"type": "root", "bounds": "[0,0][1080,1920]", "text": ""},
  "children": [
    {"attributes": {"type": "Column", "bounds": "[0,0][1080,400]", "id": "root_column"}, "children": [
      {"attributes": {"type": "Text", "bounds": "[40,40][600,90]", "text": "Hello", "id": "greeting"}},
      {"attributes": {"type": "Button", "bounds": "[40,120][320,200]", "text": "Log in", "id": "login_button"}},
      {"attributes": {"type": "TextInput", "bounds": "[40,240][1000,320]", "text": "", "id": "user_field"}}
    ]},
    {"attributes": {"type": "Text", "bounds": "[0,0][0,0]", "text": "hidden", "id": "zero_area"}}
  ]
}"#;

const WINDOW_TABLE: &str = "WindowName             DisplayId Pid     WinId Type Mode Flag ZOrd Orientation [ x    y    w    h    ]\n\
ScreenLockWindow       0         1274    2     2110 1    0    4    0           [ 0    0    720  1280 ]\n\
com.example.demo       0         3773    11    1    1    1    1    0           [ 0    0    1080 1920 ]\n\
Focus window: 11\n";

const PS_TABLE: &str = "  3773 com.example.demo\n  1274 com.ohos.systemui\n";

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
[test.input]
max_ops = 50
min_interval_ms = 0

[[test.suite]]
kind = "ui"
name = "login"
bundle = "{APP}"
require_foreground = true

{steps}
"#
    )
}

fn monkey_toml(extra: &str) -> String {
    format!(
        r#"
[test]
[[test.suite]]
kind = "monkey"
name = "stability"
bundle = "{APP}"
{extra}
"#
    )
}

#[test]
fn defaults_and_multiple_suites_parse() {
    let config = declaration(&format!(
        r#"
[test]
timeout_ms = 120000

[[test.suite]]
kind = "ui"
name = "one"
bundle = "{APP}"

[[test.suite.steps]]
action = "assert_visible"
selector = {{ resource_id = "login_button" }}

[[test.suite]]
kind = "monkey"
name = "two"
bundle = "{APP}"
iterations = 10
interval_ms = 800
seed = 7
"#
    ));
    assert_eq!(config.out_dir, config::DEFAULT_OUT_DIR);
    assert_eq!(config.timeout_ms, 120_000);
    assert_eq!(config.input.max_ops, 200);
    assert_eq!(config.suites.len(), 2);
    assert_eq!(config.suites[1].iterations, Some(10));
    assert_eq!(config.suites[1].interval_ms, Some(800));
    assert_eq!(config.suites[1].seed, Some(7));
}

#[test]
fn monkey_count_and_duration_are_exclusive() {
    let config = declaration(&monkey_toml("iterations = 10\nduration_s = 30"));
    let error = config::validate(&config, APP).expect_err("both refused");
    assert!(format!("{error}").contains("exactly one"), "{error}");

    let config = declaration(&monkey_toml(""));
    let error = config::validate(&config, APP).expect_err("neither refused");
    assert!(format!("{error}").contains("exactly one"), "{error}");

    let config = declaration(&monkey_toml("iterations = 10"));
    config::validate(&config, APP).expect("count only");
    let config = declaration(&monkey_toml("duration_s = 30"));
    config::validate(&config, APP).expect("duration only");
}

#[test]
fn a_monkey_suite_takes_no_steps() {
    let config = declaration(&format!(
        r#"
[test]
[[test.suite]]
kind = "monkey"
name = "stability"
bundle = "{APP}"
iterations = 10

[[test.suite.steps]]
action = "assert_visible"
selector = {{ text = "x" }}
"#
    ));
    let error = config::validate(&config, APP).expect_err("steps refused");
    assert!(
        format!("{error}").contains("no [[test.suite.steps]]"),
        "{error}"
    );
}

#[test]
fn an_input_step_without_the_flag_is_refused_before_any_device() {
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "click"
selector = { resource_id = "login_button" }"#,
    ));
    let error = run::prepare(&config, &[], APP, false).expect_err("licence missing");
    assert_eq!(
        error.diagnostic().code().as_str(),
        "TEST.LICENSE.NOT_GRANTED"
    );
    assert!(format!("{error}").contains("--allow-input"), "{error}");

    // The same declaration plans cleanly once the run is granted.
    run::prepare(&config, &[], APP, true).expect("granted");
}

#[test]
fn a_monkey_suite_without_the_flag_is_refused_before_any_device() {
    let config = declaration(&monkey_toml("iterations = 10"));
    let error = run::prepare(&config, &[], APP, false).expect_err("licence missing");
    assert_eq!(
        error.diagnostic().code().as_str(),
        "TEST.LICENSE.NOT_GRANTED"
    );
    run::prepare(&config, &[], APP, true).expect("granted");
}

#[test]
fn readonly_steps_need_no_licence() {
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { text = "Hello" }"#,
    ));
    run::prepare(&config, &[], APP, false).expect("read-only needs no licence");
}

#[test]
fn the_licence_charges_ops_interval_and_expiry() {
    let now = Instant::now();
    let mut license = InputLicense::grant(
        "t1",
        APP,
        Limits {
            max_ops: 2,
            min_interval: Duration::from_millis(100),
            max_duration: Duration::from_millis(1000),
        },
        now,
    );
    assert_eq!(license.charge(false, now).expect("first"), 1);
    let error = license
        .charge(false, now + Duration::from_millis(10))
        .expect_err("interval");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.LICENSE.EXHAUSTED");
    assert_eq!(
        license
            .charge(true, now + Duration::from_millis(120))
            .expect("second"),
        2
    );
    assert_eq!(license.sensitive_ops(), 1);
    let error = license
        .charge(false, now + Duration::from_millis(300))
        .expect_err("budget");
    assert!(format!("{error}").contains("2 input operation"), "{error}");
    let error = license
        .charge(false, now + Duration::from_millis(2000))
        .expect_err("expired");
    assert!(format!("{error}").contains("expired"), "{error}");
}

#[test]
fn input_validation_covers_coordinates_velocity_and_text() {
    let step = |text: &str| -> config::TestStep { toml::from_str(text).expect("parses") };

    let bad_velocity = step("action = \"swipe\"\nfrom = [1, 2]\nto = [3, 4]\nvelocity = 10");
    let error = input::from_step(0, &bad_velocity).expect_err("velocity");
    assert!(format!("{error}").contains("velocity"), "{error}");

    let bad_direction = step("action = \"dirc_fling\"\ndirection = 4");
    let error = input::from_step(0, &bad_direction).expect_err("direction");
    assert!(format!("{error}").contains("direction"), "{error}");

    let inline_text = step("action = \"input_text\"\ntext = \"hi\"\npoint = [1, 2]");
    let error = input::from_step(0, &inline_text).expect_err("inline text");
    assert!(format!("{error}").contains("text_env"), "{error}");

    let no_env = step("action = \"text_focused\"");
    let error = input::from_step(0, &no_env).expect_err("text_env missing");
    assert!(format!("{error}").contains("text_env"), "{error}");

    let combined = step("action = \"key\"\nkey = \"Back 1\"");
    let error = input::from_step(0, &combined).expect_err("combined Back");
    assert!(format!("{error}").contains("cannot be combined"), "{error}");

    let both = step("action = \"click\"\npoint = [1, 2]\nselector = { text = \"x\" }");
    let error = input::from_step(0, &both).expect_err("point and selector");
    assert!(
        format!("{error}").contains("either point or selector"),
        "{error}"
    );
}

#[test]
fn every_input_action_builds_the_expected_argv_with_the_task_token() {
    let license = InputLicense::grant("tok", APP, Limits::default(), Instant::now());
    let token = license.task_id();
    type ArgvCase<'a> = (InputAction, Option<[i64; 2]>, Vec<&'a str>);
    let cases: Vec<ArgvCase<'_>> = vec![
        (
            InputAction::Click {
                point: Some([10, 20]),
            },
            Some([10, 20]),
            vec!["click", "10", "20"],
        ),
        (
            InputAction::DoubleClick {
                point: Some([10, 20]),
            },
            Some([10, 20]),
            vec!["doubleClick", "10", "20"],
        ),
        (
            InputAction::LongClick {
                point: Some([10, 20]),
            },
            Some([10, 20]),
            vec!["longClick", "10", "20"],
        ),
        (
            InputAction::Swipe {
                from: [1, 2],
                to: [3, 4],
                velocity: Some(600),
            },
            None,
            vec!["swipe", "1", "2", "3", "4", "600"],
        ),
        (
            InputAction::Drag {
                from: [1, 2],
                to: [3, 4],
                velocity: None,
            },
            None,
            vec!["drag", "1", "2", "3", "4"],
        ),
        (
            InputAction::Fling {
                from: [1, 2],
                to: [3, 4],
                velocity: Some(800),
            },
            None,
            vec!["fling", "1", "2", "3", "4", "800"],
        ),
        (
            InputAction::DircFling {
                direction: 2,
                velocity: None,
            },
            None,
            vec!["dircFling", "2"],
        ),
        (
            InputAction::InputText {
                text_env: "X".to_string(),
                point: Some([5, 6]),
            },
            Some([5, 6]),
            vec!["inputText", "5", "6", "hello"],
        ),
        (
            InputAction::TextFocused {
                text_env: "X".to_string(),
            },
            None,
            vec!["text", "hello"],
        ),
        (
            InputAction::Key {
                keys: vec!["Back".to_string()],
            },
            None,
            vec!["keyEvent", "Back"],
        ),
    ];
    for (action, point, tail) in cases {
        let argv = input::build_argv(&action, point, Some("hello"), token, 3);
        assert_eq!(&argv[0], "env");
        assert_eq!(argv[1], format!("HVOLT_TEST_TASK={token}"));
        assert_eq!(argv[2], "HVOLT_TEST_STEP=3");
        assert_eq!(&argv[3..5], &["uitest", "uiInput"]);
        let got: Vec<&str> = argv[5..].iter().map(String::as_str).collect();
        assert_eq!(got, tail, "{}", action.name());
    }
}

#[test]
fn a_point_outside_the_window_is_refused_before_the_shell() {
    let mut license = InputLicense::grant("t", APP, Limits::default(), Instant::now());
    let mut source = Fake::new(LAYOUT, true);
    let action = InputAction::Click {
        point: Some([5000, 5000]),
    };
    let error = input::execute(
        &action,
        &mut license,
        &mut source,
        0,
        Some([5000, 5000]),
        selector::Rect {
            x1: 0,
            y1: 0,
            x2: 1080,
            y2: 1920,
        },
        Instant::now(),
    )
    .expect_err("outside");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.BOUNDARY.COORD");
    assert!(source.calls.is_empty(), "no device call before the check");
}

#[test]
fn selectors_match_by_id_text_and_type() {
    let nodes = selector::parse(LAYOUT.as_bytes()).expect("layout parses");
    assert_eq!(nodes.len(), 6);

    let by_id = config::SelectorSpec {
        resource_id: Some("login_button".to_string()),
        ..config::SelectorSpec::default()
    };
    let chosen = selector::choose(&nodes, &by_id)
        .expect("no ambiguity")
        .expect("one match");
    assert_eq!(chosen.node.text.as_deref(), Some("Log in"));

    let ambiguous = config::SelectorSpec {
        node_type: Some("Text".to_string()),
        ..config::SelectorSpec::default()
    };
    assert!(selector::choose(&nodes, &ambiguous).is_err());
}

struct Fake {
    layout: Vec<u8>,
    calls: Vec<Vec<String>>,
    focus_after: String,
    faults_after: String,
    fault_calls: usize,
    uitest_status: u8,
}

impl Fake {
    fn new(layout: &str, focus_stable: bool) -> Self {
        Self {
            layout: layout.as_bytes().to_vec(),
            calls: Vec::new(),
            focus_after: if focus_stable {
                WINDOW_TABLE.to_string()
            } else {
                WINDOW_TABLE.replace(
                    "com.example.demo       0         3773    11",
                    "com.other.app          0         4242    12",
                )
            },
            faults_after: String::new(),
            fault_calls: 0,
            uitest_status: 0,
        }
    }

    fn run(&self, code: u8, output: &str) -> ShellRun {
        ShellRun {
            end: ShellEnd::Exited(code),
            output: output.as_bytes().to_vec(),
            stderr: Vec::new(),
            trailing_after_exit: false,
            split: false,
            sandbox: None,
            sandbox_failed: false,
        }
    }
}

impl Source for Fake {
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

    fn shell(&mut self, argv: &[String], _idle: Duration) -> Result<ShellRun, ShellError> {
        self.calls.push(argv.to_vec());
        match argv.first().map(String::as_str) {
            Some("hidumper") if argv.get(1).map(String::as_str) == Some("-e") => {
                self.fault_calls += 1;
                if self.fault_calls == 1 {
                    Ok(self.run(0, ""))
                } else {
                    Ok(self.run(0, &self.faults_after.clone()))
                }
            }
            Some("sh") => {
                // The device-side watcher reports whether it killed the tool on a fault.
                let crashed = !self.faults_after.trim().is_empty();
                Ok(self.run(
                    0,
                    &format!("HVOLT_MONKEY_EXIT rc=0 crashed={}\n", u8::from(crashed)),
                ))
            }
            Some("hidumper") if argv.get(1).map(String::as_str) == Some("--print") => {
                Ok(self.run(0, "fault record body\n"))
            }
            Some("hidumper") => {
                if self
                    .calls
                    .iter()
                    .filter(|call| call[0] == "hidumper")
                    .count()
                    > 1
                    && self.focus_after != WINDOW_TABLE
                {
                    Ok(self.run(0, &self.focus_after.clone()))
                } else {
                    Ok(self.run(0, WINDOW_TABLE))
                }
            }
            Some("ps") => Ok(self.run(0, PS_TABLE)),
            Some("env") | Some("uitest") => Ok(self.run(self.uitest_status, "injected")),
            Some("wukong") => Ok(self.run(0, "monkey done")),
            other => Ok(self.run(0, other.unwrap_or(""))),
        }
    }

    fn pull_dir(&mut self, _remote: &str, local: &Path, _idle: Duration) -> Result<u64, String> {
        std::fs::create_dir_all(local).map_err(|error| error.to_string())?;
        std::fs::write(local.join("wukong.log"), b"log").map_err(|error| error.to_string())?;
        std::fs::write(local.join("wukong_report.csv"), b"csv")
            .map_err(|error| error.to_string())?;
        Ok(2)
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
            Instant::now().elapsed().as_nanos()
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

fn run_dir(scratch: &Scratch) -> PathBuf {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&scratch.path)
        .expect("read base")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 1, "one task directory: {entries:?}");
    entries.remove(0)
}

fn options(scratch: &Scratch, allow_input: bool) -> Options {
    Options {
        json: false,
        out: Some(scratch.path.clone()),
        device: Some("fake".to_string()),
        allow_input,
        max_ops: None,
        max_duration_ms: None,
    }
}

fn shape_ok(data: &serde_json::Value) {
    let shape = crate::support::shapes::shape("test.data").expect("test.data shape");
    let schema = crate::support::registry_schema::render(shape);
    crate::support::registry_schema::validate(data, &schema)
        .unwrap_or_else(|problems| panic!("payload violates its shape: {problems:?}"));
}

#[test]
fn a_passing_readonly_run_keeps_artifacts_and_a_schema_valid_payload() {
    let scratch = Scratch::new("pass");
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { resource_id = "login_button" }

[[test.suite.steps]]
action = "assert_not_visible"
selector = { text = "Loading" }"#,
    ));
    let prepared = run::prepare(&config, &[], APP, false).expect("plan");
    let mut source = Fake::new(LAYOUT, true);
    run::execute(&prepared, &mut source, &options(&scratch, false), &config).expect("run");

    let task = run_dir(&scratch);
    let data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("result.json")).expect("result"))
            .expect("parses");
    assert_eq!(data["counts"]["passed"], 2);
    assert!(data["license"].is_null());
    shape_ok(&data);

    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("manifest.json")).expect("manifest"))
            .expect("manifest parses");
    for artifact in manifest["artifacts"].as_array().expect("list") {
        let bytes = std::fs::read(task.join(artifact["path"].as_str().unwrap())).expect("file");
        assert_eq!(bytes.len() as u64, artifact["bytes"].as_u64().unwrap());
        assert_eq!(sha256_hex(&bytes), artifact["sha256"].as_str().unwrap());
    }
}

#[test]
fn an_input_run_uses_the_licence_and_never_records_the_text() {
    let scratch = Scratch::new("input");
    std::env::set_var("HVOLT_TEST_TEXT", SECRET);
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "click"
selector = { resource_id = "login_button" }

[[test.suite.steps]]
action = "input_text"
selector = { resource_id = "user_field" }
text_env = "HVOLT_TEST_TEXT""#,
    ));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan");
    let mut source = Fake::new(LAYOUT, true);
    run::execute(&prepared, &mut source, &options(&scratch, true), &config).expect("run");

    let task = run_dir(&scratch);
    let raw = std::fs::read(task.join("result.json")).expect("result");
    let text = String::from_utf8_lossy(&raw);
    assert!(!text.contains(SECRET), "the secret leaked into the result");
    let data: serde_json::Value = serde_json::from_slice(&raw).expect("parses");
    assert_eq!(data["license"]["granted"], true);
    assert_eq!(data["license"]["ops_used"], 2);
    assert_eq!(data["license"]["sensitive_ops"], 1);
    assert_eq!(
        data["steps"][1]["input"]["text_chars"],
        SECRET.chars().count()
    );
    assert_eq!(data["steps"][1]["input"]["sensitive"], true);
    assert_eq!(data["steps"][0]["license_seq"], 1);
    assert_eq!(data["steps"][1]["license_seq"], 2);
    shape_ok(&data);

    let injected: Vec<&Vec<String>> = source
        .calls
        .iter()
        .filter(|call| call[0] == "env")
        .collect();
    assert_eq!(injected.len(), 2);
    assert!(injected[1].iter().any(|arg| arg == SECRET));
}

#[test]
fn focus_drift_after_an_injection_stops_the_step() {
    let scratch = Scratch::new("drift");
    std::env::set_var("HVOLT_TEST_TEXT", "abc");
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "click"
selector = { resource_id = "login_button" }"#,
    ));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan");
    let mut source = Fake::new(LAYOUT, false);
    let error = run::execute(&prepared, &mut source, &options(&scratch, true), &config)
        .expect_err("focus moved");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.SCOPE");
    let task = run_dir(&scratch);
    let data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("result.json")).expect("result"))
            .expect("parses");
    assert_eq!(data["steps"][0]["ok"], false);
    assert_eq!(data["steps"][0]["error"]["code"], "TEST.SCOPE");
    assert_eq!(data["stop"]["reason"], "step_failed");
}

#[test]
fn a_monkey_suite_forces_the_bundle_records_the_seed_and_detects_a_crash() {
    let scratch = Scratch::new("monkey");
    let config = declaration(&monkey_toml("iterations = 10\ninterval_ms = 800\nseed = 7"));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan");
    let mut source = Fake::new(LAYOUT, true);
    source.faults_after = format!("2026-12-10 14:30:00 True CppCrash 1234567890 {APP}\n");
    let error = run::execute(&prepared, &mut source, &options(&scratch, true), &config)
        .expect_err("crash stops the suite");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.MONKEY");

    let task = run_dir(&scratch);
    let data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("result.json")).expect("result"))
            .expect("parses");
    assert_eq!(data["monkey"][0]["crashed"], true);
    assert_eq!(data["monkey"][0]["seed"], 7);
    assert_eq!(data["monkey"][0]["count"], 10);
    assert_eq!(data["monkey"][0]["report_files"], 2);
    assert_eq!(data["monkey"][0]["auto_stop"], "mid_run_crash");
    assert_eq!(data["monkey"][0]["fault_record"], "1234567890");
    assert_eq!(data["monkey"][0]["fault_reason"], "CppCrash");
    assert_eq!(data["stop"]["reason"], "crashed");
    shape_ok(&data);

    let watcher = source
        .calls
        .iter()
        .find(|call| call[0] == "sh")
        .expect("watcher ran");
    let script = &watcher[2];
    for expected in ["-b", APP, "-s", "7", "-c", "10", "-i", "800"] {
        assert!(script.contains(expected), "missing {expected} in {script}");
    }
    assert!(script.contains("hidumper -e --list"));
    assert!(script.contains("kill -9"));
}

#[test]
fn a_monkey_run_without_a_crash_record_completes() {
    let scratch = Scratch::new("monkey-clean");
    let config = declaration(&monkey_toml("iterations = 5\ninterval_ms = 800\nseed = 42"));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan");
    let mut source = Fake::new(LAYOUT, true);
    run::execute(&prepared, &mut source, &options(&scratch, true), &config).expect("clean run");

    let task = run_dir(&scratch);
    let data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(task.join("result.json")).expect("result"))
            .expect("parses");
    assert_eq!(data["monkey"][0]["crashed"], false);
    assert_eq!(data["monkey"][0]["auto_stop"], "not_needed");
    assert!(data["monkey"][0]["fault_record"].is_null());
    assert!(data["monkey"][0]["elapsed_ms"].as_u64().is_some());
    assert_eq!(data["stop"]["reason"], "all_passed");
    shape_ok(&data);
}

#[test]
fn monkey_iterations_cannot_exceed_the_run_budget() {
    let scratch = Scratch::new("monkey-budget");
    let config = declaration(&monkey_toml("iterations = 10"));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan");
    let mut source = Fake::new(LAYOUT, true);
    let mut opts = options(&scratch, true);
    opts.max_ops = Some(5);
    let error = run::execute(&prepared, &mut source, &opts, &config).expect_err("over budget");
    assert!(format!("{error}").contains("exceeds"), "{error}");
}

#[test]
fn a_refused_step_costs_zero_device_calls() {
    // `prepare` has no device parameter; the declaration alone decides. The mixed suite is
    // refused for its click even though the first step is read-only.
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "assert_visible"
selector = { text = "Hello" }

[[test.suite.steps]]
action = "click"
selector = { text = "Log in" }"#,
    ));
    let error = run::prepare(&config, &[], APP, false).expect_err("refused");
    assert_eq!(
        error.diagnostic().code().as_str(),
        "TEST.LICENSE.NOT_GRANTED"
    );
}

#[test]
fn the_hidumper_row_and_ps_parsers_agree_on_the_documented_shape() {
    assert_eq!(run::parse_focus_window(WINDOW_TABLE), Some(11));
    assert_eq!(run::parse_window_pid(WINDOW_TABLE, 11), Some(3773));
    let (pid, rect) = run::parse_window(WINDOW_TABLE, 11).expect("rect");
    assert_eq!(pid, 3773);
    assert_eq!((rect.x1, rect.y1, rect.x2, rect.y2), (0, 0, 1080, 1920));
    assert!(run::pid_line_has_bundle(PS_TABLE, 3773, APP));
    assert!(!run::pid_line_has_bundle(PS_TABLE, 1274, APP));
}

#[test]
fn an_input_step_without_a_licence_in_the_runner_is_refused_too() {
    // Defence in depth: even if a caller skips `prepare`, the runner refuses to inject without
    // the token.
    let scratch = Scratch::new("no-token");
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "click"
selector = { resource_id = "login_button" }"#,
    ));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan with grant");
    let mut source = Fake::new(LAYOUT, true);
    let error = run::execute(&prepared, &mut source, &options(&scratch, false), &config)
        .expect_err("no licence");
    assert_eq!(
        error.diagnostic().code().as_str(),
        "TEST.LICENSE.NOT_GRANTED"
    );
    assert!(source.calls.is_empty());
}

#[test]
fn input_actions_are_planned_with_the_validated_variant() {
    let config = declaration(&suite_toml(
        r#"[[test.suite.steps]]
action = "dirc_fling"
direction = 3
velocity = 900"#,
    ));
    let prepared = run::prepare(&config, &[], APP, true).expect("plan");
    assert!(matches!(
        prepared[0].steps[0].action,
        StepAction::Input(InputAction::DircFling { direction: 3, .. })
    ));
}

#[test]
fn unknown_actions_are_still_unsupported() {
    let step: config::TestStep = toml::from_str("action = \"screenshot\"").expect("parses");
    let error = plan::check(0, &step).expect_err("unsupported");
    assert_eq!(error.diagnostic().code().as_str(), "TEST.STEP.UNSUPPORTED");
}

#[test]
fn licence_grant_is_task_scoped_and_not_cloneable() {
    let license = InputLicense::grant("t", APP, Limits::default(), Instant::now());
    assert_eq!(license.task_id(), "t");
    assert_eq!(license.bundle(), APP);
    assert_eq!(license.ops_used(), 0);
    assert!(Error::new(super::code("TEST.LICENSE.NOT_GRANTED"), "x")
        .diagnostic()
        .code()
        .as_str()
        .starts_with("TEST."));
    let _ = license::not_granted(1, "click");
}
