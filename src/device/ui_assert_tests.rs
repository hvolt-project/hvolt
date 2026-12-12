//! `device ui test` assertion and suite tests (DEV-29).
//!
//! The engine runs against scripted layouts, so order, the fail-fast stop, the retry policy and
//! every code are pinned without a device. The layout fixture (`ui_assert-layout.json`) is a real
//! `device ui dump` export, kept verbatim: the parser and the assertions see the device's own
//! bytes, not a hand-written shape.

use std::time::Duration;

use super::ui::{self, UiError, UiQuery};
use super::ui_assert::{
    evaluate, parse_suite, run, Assertion, AssertionStep, BoundsExpect, Clock, LayoutSource, Point,
    Rect, RunOptions, Selector, StateKey, SuiteError, SuiteFormat, TextMatcher, TextMode,
    DEFAULT_INTERVAL, MAX_ATTEMPTS,
};

/// The real dump: `uitest dumpLayout` on 192.168.3.5:8710, 2026-12-11, 29 nodes.
const FIXTURE: &str = include_str!("ui_assert-layout.json");
/// A node id only the real dump carries (the power menu's restart button).
const REBOOT_ID: &str = "PowerOff_Layout_rebootButton__FOCUS";
/// The shutdown button, one sibling to the right.
const SHUTDOWN_ID: &str = "PowerOff_Layout_shutdownButton__FOCUS";

// ─── scripted source and clock ─────────────────────────────────────

enum Script {
    Layout(String),
    Transport(String),
}

struct Scripted {
    script: Vec<Script>,
    fetches: usize,
}

impl Scripted {
    fn fixture() -> Scripted {
        Scripted {
            script: vec![Script::Layout(FIXTURE.to_string())],
            fetches: 0,
        }
    }

    fn new(script: Vec<Script>) -> Scripted {
        Scripted { script, fetches: 0 }
    }
}

impl LayoutSource for Scripted {
    fn fetch(&mut self) -> Result<Vec<u8>, UiError> {
        self.fetches += 1;
        // Past the end the same layout is read again: a retry sees the screen it just saw.
        let index = (self.fetches - 1).min(self.script.len() - 1);
        match &self.script[index] {
            Script::Layout(text) => Ok(text.clone().into_bytes()),
            Script::Transport(text) => Err(UiError::Transport(text.clone())),
        }
    }
}

struct FakeClock {
    elapsed: Duration,
}

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock {
            elapsed: Duration::ZERO,
        }
    }
}

impl Clock for FakeClock {
    fn now(&mut self) -> Duration {
        self.elapsed
    }

    fn wait(&mut self, duration: Duration) {
        self.elapsed += duration;
    }
}

fn nodes() -> Vec<ui::UiMatch> {
    ui::scan(FIXTURE.as_bytes()).expect("the fixture scans")
}

fn by_id(id: &str) -> Selector {
    Selector::contains(UiQuery {
        resource_id: Some(id.to_string()),
        ..UiQuery::default()
    })
    .expect("selector")
}

fn by_type(kind: &str) -> Selector {
    Selector::contains(UiQuery {
        node_type: Some(kind.to_string()),
        ..UiQuery::default()
    })
    .expect("selector")
}

fn by_text(text: &str) -> Selector {
    Selector::contains(UiQuery {
        text: Some(text.to_string()),
        ..UiQuery::default()
    })
    .expect("selector")
}

fn text_matcher(mode: TextMode, value: &str) -> TextMatcher {
    TextMatcher::parse(mode, value).expect("matcher")
}

fn step(assertion: Assertion) -> AssertionStep {
    AssertionStep {
        assertion,
        timeout: None,
        interval: None,
        label: None,
    }
}

fn retry_step(assertion: Assertion, timeout_ms: u64, interval_ms: u64) -> AssertionStep {
    AssertionStep {
        assertion,
        timeout: Some(Duration::from_millis(timeout_ms)),
        interval: Some(Duration::from_millis(interval_ms)),
        label: None,
    }
}

fn options() -> RunOptions {
    RunOptions {
        timeout: Duration::ZERO,
        interval: DEFAULT_INTERVAL,
    }
}

fn verdict(assertion: &Assertion) -> super::ui_assert::Verdict {
    evaluate(assertion, &nodes())
}

fn run_plan(
    steps: Vec<AssertionStep>,
    mut source: Scripted,
    options: RunOptions,
) -> (super::ui_assert::SuiteReport, usize) {
    let mut clock = FakeClock::new();
    let report = run(&mut source, &steps, &options, &mut clock);
    let fetches = source.fetches;
    (report, fetches)
}

fn plan_of_json(json: &str) -> Result<Vec<AssertionStep>, SuiteError> {
    parse_suite(json.as_bytes(), Some(SuiteFormat::Json))?.plan()
}

fn plan_of_toml(toml: &str) -> Result<Vec<AssertionStep>, SuiteError> {
    parse_suite(toml.as_bytes(), Some(SuiteFormat::Toml))?.plan()
}

// ─── the fixture is the device's own dump ──────────────────────────

#[test]
fn the_fixture_is_a_real_dump_and_reads_as_components() {
    let nodes = nodes();
    assert_eq!(nodes.len(), 29, "the captured screen has 29 nodes");
    let reboot = nodes
        .iter()
        .find(|node| node.resource_id.as_deref() == Some(REBOOT_ID))
        .expect("the restart button");
    assert_eq!(reboot.kind, "Button");
    assert_eq!(reboot.bounds.as_deref(), Some("[364,1133][588,1357]"));
    assert_eq!(reboot.enabled, Some(true));
    assert_eq!(reboot.checked, Some(false));
    assert_eq!(reboot.depth, 11);
    let shutdown = nodes
        .iter()
        .find(|node| node.resource_id.as_deref() == Some(SHUTDOWN_ID))
        .expect("the shutdown button");
    assert_eq!(shutdown.bounds.as_deref(), Some("[728,1133][952,1357]"));
    // The screen's own words, as the device wrote them.
    assert!(nodes
        .iter()
        .any(|node| node.text.as_deref() == Some("重启")));
    assert!(nodes
        .iter()
        .any(|node| node.text.as_deref() == Some("关机")));
    assert!(nodes.iter().any(|node| node
        .text
        .as_deref()
        .is_some_and(|text| text.starts_with("提示：同时长按音量下键"))));
}

// ─── suite parsing ─────────────────────────────────────────────────

#[test]
fn a_json_suite_parses_into_the_file_order_with_its_policies() {
    let plan = plan_of_json(
        r#"{
          "schema": "hvolt.ui-suite/v1",
          "steps": [
            {"assert": "exists", "label": "reboot button is on screen",
             "selector": {"resource_id": "PowerOff_Layout_rebootButton__FOCUS"}},
            {"assert": "text", "mode": "exact", "value": "关机", "selector": {"type": "Text"}},
            {"assert": "state", "state": "enabled", "expect": true, "selector": {"type": "Button"},
             "timeout_ms": 1200, "interval_ms": 100}
          ]
        }"#,
    )
    .expect("suite parses");
    assert_eq!(plan.len(), 3);
    let kinds: Vec<&str> = plan.iter().map(|step| step.assertion.kind()).collect();
    assert_eq!(kinds, vec!["exists", "text", "state"]);
    assert_eq!(plan[0].label.as_deref(), Some("reboot button is on screen"));
    assert_eq!(plan[0].timeout, None);
    assert_eq!(plan[2].timeout, Some(Duration::from_millis(1200)));
    assert_eq!(plan[2].interval, Some(Duration::from_millis(100)));
    // The selector of step 1 is the resource id, and step 2's type is exact.
    assert_eq!(
        plan[0].assertion.selector().query().resource_id.as_deref(),
        Some(REBOOT_ID)
    );
    assert_eq!(
        plan[1].assertion.selector().query().node_type.as_deref(),
        Some("Text")
    );
}

#[test]
fn the_toml_spelling_parses_into_the_same_plan() {
    let plan = plan_of_toml(
        r#"
schema = "hvolt.ui-suite/v1"

[[steps]]
assert = "exists"
label = "reboot button is on screen"

[steps.selector]
resource_id = "PowerOff_Layout_rebootButton__FOCUS"

[[steps]]
assert = "text"
mode = "exact"
value = "关机"

[steps.selector]
type = "Text"

[[steps]]
assert = "state"
state = "enabled"
expect = true
timeout_ms = 1200
interval_ms = 100

[steps.selector]
type = "Button"
"#,
    )
    .expect("suite parses");
    assert_eq!(plan.len(), 3);
    let kinds: Vec<&str> = plan.iter().map(|step| step.assertion.kind()).collect();
    assert_eq!(kinds, vec!["exists", "text", "state"]);
    assert_eq!(plan[0].label.as_deref(), Some("reboot button is on screen"));
    assert_eq!(plan[2].timeout, Some(Duration::from_millis(1200)));
    assert_eq!(plan[2].interval, Some(Duration::from_millis(100)));
}

#[test]
fn a_bare_step_array_is_a_suite_too() {
    let plan = plan_of_json(r#"[{"assert": "exists", "selector": {"text": "重启"}}]"#)
        .expect("bare array parses");
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].assertion.kind(), "exists");
}

#[test]
fn a_suite_without_an_extension_is_tried_as_json_then_toml() {
    let suite = parse_suite(
        br#"[[steps]]
assert = "absent"
selector = { text = "zzz-not-on-screen" }
"#,
        None,
    )
    .expect("TOML parses without an extension");
    assert_eq!(suite.plan().expect("plan").len(), 1);
}

#[test]
fn every_parse_failure_names_its_step_and_the_field() {
    let cases: &[(&str, Option<usize>, &str)] = &[
        (
            r#"{"steps":[{"assert":"nope","selector":{"text":"x"}}]}"#,
            Some(1),
            "unknown assertion",
        ),
        (
            r#"{"steps":[{"assert":"text","selector":{"text":"x"}}]}"#,
            Some(1),
            "needs `value`",
        ),
        (
            r#"{"steps":[{"assert":"state","state":"enabled","selector":{"text":"x"}}]}"#,
            Some(1),
            "needs `expect`",
        ),
        (
            r#"{"steps":[{"assert":"state","state":"hidden","expect":true,"selector":{"text":"x"}}]}"#,
            Some(1),
            "unknown state",
        ),
        (
            r#"{"steps":[{"assert":"exists"}]}"#,
            Some(1),
            "needs a selector",
        ),
        (
            r#"{"steps":[{"assert":"exists","selector":{"text":"x"},"value":"typo"}]}"#,
            Some(1),
            "does not take value",
        ),
        (
            r#"{"steps":[{"assert":"text","mode":"regex","value":"([","selector":{"text":"x"}}]}"#,
            Some(1),
            "invalid text regex",
        ),
        (
            r#"{"steps":[{"assert":"text","mode":"glob","value":"x","selector":{"text":"x"}}]}"#,
            Some(1),
            "unknown text mode",
        ),
        (
            r#"{"steps":[{"assert":"bounds","bounds":{"exact":"bad"},"selector":{"text":"x"}}]}"#,
            Some(1),
            "is not [x,y][x2,y2]",
        ),
        (
            r#"{"steps":[{"assert":"bounds","bounds":{"tolerance":1},"selector":{"text":"x"}}]}"#,
            Some(1),
            "bounds needs",
        ),
        (
            r#"{"steps":[{"assert":"coordinate","selector":{"text":"x"}}]}"#,
            Some(1),
            "needs `point`",
        ),
        (
            r#"{"steps":[{"assert":"exists","action":"click","selector":{"text":"x"}}]}"#,
            Some(1),
            "both `assert` and `action`",
        ),
        (
            r#"{"steps":[{}]}"#,
            Some(1),
            "neither `assert` nor `action`",
        ),
        // A serde-level field typo is refused before any step is built, so it carries no step
        // number; the message still names the field and the line.
        (
            r#"{"steps":[{"assert":"exists","selector":{"text":"x"},"typo":1}]}"#,
            None,
            "unknown field",
        ),
        (r#"{"steps":[]}"#, None, "suite has no steps"),
        (
            r#"{"schema":"hvolt.ui-suite/v2","steps":[{"assert":"exists","selector":{"text":"x"}}]}"#,
            None,
            "suite schema",
        ),
    ];
    for (json, step, needle) in cases {
        let error = parse_suite(json.as_bytes(), Some(SuiteFormat::Json))
            .expect_err("the file must be refused");
        assert_eq!(error.code, "CLI.USAGE", "{json}");
        assert_eq!(error.step, *step, "{json}: {}", error.message);
        assert!(
            error.message.contains(needle),
            "{json}: {:?} does not mention {needle:?}",
            error.message
        );
        // The message a person reads carries the step and the code.
        let rendered = error.to_string();
        assert!(rendered.contains("[CLI.USAGE]"), "{rendered}");
        if let Some(step) = step {
            assert!(rendered.contains(&format!("step {step}")), "{rendered}");
        }
    }
}

// ─── action steps: parsed, then refused ────────────────────────────

#[test]
fn an_action_step_parses_and_is_refused_before_any_device_call() {
    let cases: &[(&str, usize, &str)] = &[
        (
            r#"{"steps":[{"assert":"exists","selector":{"text":"x"}},{"action":"click","selector":{"text":"关机"}}]}"#,
            2,
            "click {",
        ),
        (
            r#"{"steps":[{"action":"swipe","from":{"x":1,"y":2},"to":{"x":3,"y":4},"duration_ms":250}]}"#,
            1,
            "swipe (1, 2) -> (3, 4) 250 ms",
        ),
        (
            r#"{"steps":[{"action":"key","key":"BACK"}]}"#,
            1,
            "key back (keycode 2)",
        ),
        (
            r#"{"steps":[{"action":"key","key":4}]}"#,
            1,
            "key 4 (keycode 4)",
        ),
    ];
    for (json, step, needle) in cases {
        let error = plan_of_json(json).expect_err("an action is refused");
        assert_eq!(error.code, "TEST.STEP.UNSUPPORTED", "{json}");
        assert_eq!(error.step, Some(*step));
        assert!(error.message.contains(needle), "{:?}", error.message);
        // The refusal names the only injection face.
        assert!(
            error.message.contains("--allow-input"),
            "{:?}",
            error.message
        );
    }
}

#[test]
fn an_action_step_that_cannot_be_dispatched_is_still_well_formed() {
    let cases: &[(&str, &str)] = &[
        (
            r#"{"steps":[{"action":"click"}]}"#,
            "needs a selector to name the component",
        ),
        (
            r#"{"steps":[{"action":"swipe","from":{"x":1,"y":2}}]}"#,
            "needs `to`",
        ),
        (
            r#"{"steps":[{"action":"key","key":"NOPE"}]}"#,
            "unknown key",
        ),
        (
            r#"{"steps":[{"action":"longpress","selector":{"text":"x"}}]}"#,
            "unknown action",
        ),
        (
            r#"{"steps":[{"action":"key","key":"BACK","timeout_ms":10}]}"#,
            "takes no `timeout_ms`",
        ),
        // An action is never dispatched, so a missing `key` is a parse error, not a no-op.
        (r#"{"steps":[{"action":"key"}]}"#, "`key` needs `key`"),
    ];
    for (json, needle) in cases {
        let error = plan_of_json(json).expect_err("the step is refused");
        assert_eq!(error.code, "CLI.USAGE", "{json}");
        assert!(error.message.contains(needle), "{:?}", error.message);
    }
}

// ─── every assertion kind, judged on the real dump ─────────────────

#[test]
fn exists_and_absent_judge_presence_and_report_their_own_codes() {
    let hit = verdict(&Assertion::Exists {
        selector: by_id(REBOOT_ID),
    });
    assert!(hit.passed);
    assert_eq!(hit.rows.len(), 1);
    assert_eq!(
        hit.code,
        Some("TEST.UI.EXISTS"),
        "the verdict names the code the assertion fails with"
    );

    let miss = verdict(&Assertion::Exists {
        selector: by_id("no-such-id"),
    });
    assert!(!miss.passed);
    assert_eq!(miss.code, Some("TEST.UI.EXISTS"));
    assert!(miss.message.contains("no component matches"));

    let absent = verdict(&Assertion::Absent {
        selector: by_id("no-such-id"),
    });
    assert!(absent.passed);

    let present = verdict(&Assertion::Absent {
        selector: by_text("关机"),
    });
    assert!(!present.passed);
    assert_eq!(present.code, Some("TEST.UI.ABSENT"));
}

#[test]
fn text_assertions_read_exact_contains_and_regex_against_the_device_text() {
    let exact = verdict(&Assertion::Text {
        selector: by_type("Text"),
        matcher: text_matcher(TextMode::Exact, "关机"),
    });
    assert!(exact.passed);
    assert_eq!(exact.rows.len(), 1);
    assert_eq!(
        exact.rows[0].text.as_deref(),
        Some("关机"),
        "the row is the component that carries the text"
    );

    let wrong = verdict(&Assertion::Text {
        selector: by_type("Text"),
        matcher: text_matcher(TextMode::Exact, "关机!"),
    });
    assert!(!wrong.passed);
    assert_eq!(wrong.code, Some("TEST.UI.TEXT.EQUALS"));
    assert!(
        wrong.message.contains("observed texts"),
        "{}",
        wrong.message
    );

    let contains = verdict(&Assertion::Text {
        selector: by_type("Text"),
        matcher: text_matcher(TextMode::Contains, "提示："),
    });
    assert!(contains.passed);

    // A regex assertion over the whole tree (an empty selector is the whole tree).
    let regex = verdict(&Assertion::Text {
        selector: Selector::contains(UiQuery::default()).expect("selector"),
        matcher: text_matcher(TextMode::Regex, "^提示：.*强制重启$"),
    });
    assert!(regex.passed);

    let no_match = verdict(&Assertion::Text {
        selector: by_type("Text"),
        matcher: text_matcher(TextMode::Regex, "^\\d{4}$"),
    });
    assert!(!no_match.passed);
    assert_eq!(no_match.code, Some("TEST.UI.TEXT.REGEX"));
}

#[test]
fn state_assertions_read_enabled_checked_selected_visible_and_focused() {
    let enabled = verdict(&Assertion::State {
        selector: by_id(REBOOT_ID),
        key: StateKey::Enabled,
        expect: true,
    });
    assert!(enabled.passed);

    let checked = verdict(&Assertion::State {
        selector: by_id(REBOOT_ID),
        key: StateKey::Checked,
        expect: true,
    });
    assert!(!checked.passed);
    assert_eq!(checked.code, Some("TEST.UI.STATE.CHECKED"));
    // The detail says what was read, not just that it disagreed.
    assert_eq!(checked.detail["state"], "checked");
    assert_eq!(checked.detail["expected"], true);
    assert_eq!(checked.detail["observed"][0], false);

    let selected = verdict(&Assertion::State {
        selector: by_type("Button"),
        key: StateKey::Selected,
        expect: false,
    });
    assert!(selected.passed);

    let visible = verdict(&Assertion::State {
        selector: by_id(SHUTDOWN_ID),
        key: StateKey::Visible,
        expect: true,
    });
    assert!(visible.passed);

    let focused = verdict(&Assertion::State {
        selector: by_type("Text"),
        key: StateKey::Focused,
        expect: true,
    });
    assert!(!focused.passed);
    assert_eq!(focused.code, Some("TEST.UI.STATE.FOCUSED"));
}

#[test]
fn bounds_assertions_read_the_rectangle_the_dump_wrote() {
    let exact = verdict(&Assertion::Bounds {
        selector: by_id(REBOOT_ID),
        expect: BoundsExpect::Exact(Rect {
            x: 364,
            y: 1133,
            width: 224,
            height: 224,
        }),
    });
    assert!(exact.passed);
    assert_eq!(exact.rows.len(), 1);

    let moved = verdict(&Assertion::Bounds {
        selector: by_id(REBOOT_ID),
        expect: BoundsExpect::Sides {
            x: Some(364),
            y: Some(1133),
            width: Some(100),
            height: None,
            tolerance: 0,
        },
    });
    assert!(!moved.passed);
    assert_eq!(moved.code, Some("TEST.UI.BOUNDS"));
    assert_eq!(moved.detail["observed"][0], "[364,1133][588,1357]");

    let tolerance = verdict(&Assertion::Bounds {
        selector: by_id(REBOOT_ID),
        expect: BoundsExpect::Sides {
            x: Some(360),
            y: None,
            width: None,
            height: Some(220),
            tolerance: 5,
        },
    });
    assert!(tolerance.passed, "a 5 px tolerance covers 364 and 224");
}

#[test]
fn coordinate_and_hit_test_judge_points_against_real_rectangles() {
    let inside = verdict(&Assertion::Coordinate {
        selector: by_type("Button"),
        point: Point { x: 400, y: 1200 },
    });
    assert!(inside.passed);
    assert_eq!(inside.rows.len(), 1, "the restart button covers (400,1200)");

    let outside = verdict(&Assertion::Coordinate {
        selector: by_type("Image"),
        point: Point { x: 400, y: 1200 },
    });
    assert!(!outside.passed);
    assert_eq!(outside.code, Some("TEST.UI.COORD"));

    // What a tap at (450,1250) would hit: the deepest component there is the button's Image.
    let hit_image = verdict(&Assertion::HitTest {
        selector: by_type("Image"),
        point: Point { x: 450, y: 1250 },
    });
    assert!(hit_image.passed);
    assert_eq!(hit_image.rows.len(), 1);
    assert_eq!(hit_image.rows[0].kind, "Image");

    let wrong_target = verdict(&Assertion::HitTest {
        selector: by_type("Button"),
        point: Point { x: 450, y: 1250 },
    });
    assert!(!wrong_target.passed);
    assert_eq!(wrong_target.code, Some("TEST.UI.HIT_TEST"));
    assert_eq!(wrong_target.detail["hit"]["type"], "Image");

    let empty_corner = verdict(&Assertion::HitTest {
        selector: by_type("Button"),
        point: Point { x: 5, y: 5 },
    });
    assert!(!empty_corner.passed);
    assert_eq!(empty_corner.detail["hit"]["type"], "Column");
}

#[test]
fn a_report_lists_matches_and_never_fails() {
    let report = verdict(&Assertion::Report {
        selector: by_type("Button"),
    });
    assert!(report.passed);
    assert_eq!(report.rows.len(), 2, "two buttons on the captured screen");
    assert_eq!(report.code, None);
}

// ─── the executor: order, fail-fast, retry, budgets ────────────────

#[test]
fn the_engine_runs_in_file_order_and_stops_at_the_first_failure() {
    let steps = vec![
        step(Assertion::Exists {
            selector: by_id(REBOOT_ID),
        }),
        step(Assertion::Absent {
            selector: by_id(REBOOT_ID),
        }),
        step(Assertion::Exists {
            selector: by_id(SHUTDOWN_ID),
        }),
    ];
    let (report, fetches) = run_plan(steps, Scripted::fixture(), options());
    assert_eq!(report.total, 3);
    assert_eq!(report.steps.len(), 2, "the third step never ran");
    assert_eq!(fetches, 2, "one dump per executed step");
    assert!(!report.passed());
    let failed = report.failed().expect("a failing step");
    assert_eq!(failed.index, 2);
    assert_eq!(failed.code, Some("TEST.UI.ABSENT"));
    assert_eq!(failed.rows.len(), 1, "the row that made it fail");
    assert_eq!(report.steps[1].attempts, 1);
    assert!(!report.steps[1].timed_out);
}

#[test]
fn a_step_that_passes_reports_the_run_as_passed() {
    let steps = vec![
        step(Assertion::Exists {
            selector: by_id(REBOOT_ID),
        }),
        step(Assertion::Text {
            selector: by_type("Text"),
            matcher: text_matcher(TextMode::Exact, "关机"),
        }),
    ];
    let (report, fetches) = run_plan(steps, Scripted::fixture(), options());
    assert!(report.passed());
    assert_eq!(report.steps.len(), 2);
    assert_eq!(fetches, 2);
    assert!(report.failed().is_none());
    assert!(report.steps.iter().all(|step| step.code.is_none()));
}

#[test]
fn a_retry_budget_passes_once_the_screen_catches_up() {
    let steps = vec![retry_step(
        Assertion::Exists {
            selector: by_id(REBOOT_ID),
        },
        1000,
        100,
    )];
    let source = Scripted::new(vec![
        Script::Layout(r#"{"attributes":{},"children":[]}"#.to_string()),
        Script::Layout(FIXTURE.to_string()),
    ]);
    let (report, fetches) = run_plan(steps, source, options());
    assert!(report.passed());
    let step = &report.steps[0];
    assert_eq!(step.attempts, 2);
    assert_eq!(step.elapsed, Duration::from_millis(100));
    assert_eq!(fetches, 2);
}

#[test]
fn an_exhausted_assertion_budget_reports_the_assertion_code_and_timed_out() {
    let steps = vec![retry_step(
        Assertion::Exists {
            selector: by_id(REBOOT_ID),
        },
        300,
        100,
    )];
    let empty = Scripted::new(vec![Script::Layout(
        r#"{"attributes":{},"children":[]}"#.to_string(),
    )]);
    let (report, fetches) = run_plan(steps, empty, options());
    assert!(!report.passed());
    let step = &report.steps[0];
    assert_eq!(step.code, Some("TEST.UI.EXISTS"));
    assert!(step.timed_out);
    assert_eq!(step.attempts, 4, "attempts at 0, 100, 200 and 300 ms");
    assert_eq!(step.elapsed, Duration::from_millis(300));
    assert_eq!(fetches, 4);
    assert!(
        step.message.contains("after 4 attempt(s) in 300 ms"),
        "{}",
        step.message
    );
    assert_eq!(step.detail["attempts"], 4);
}

#[test]
fn a_single_shot_read_surfaces_the_transport_error_it_hit() {
    let steps = vec![step(Assertion::Exists {
        selector: by_id(REBOOT_ID),
    })];
    let broken = Scripted::new(vec![Script::Transport("wire closed".to_string())]);
    let (report, _) = run_plan(steps, broken, options());
    let step = &report.steps[0];
    assert!(!step.passed);
    assert_eq!(step.code, Some("DEVICE.TRANSPORT"));
    assert!(!step.timed_out, "a single attempt is not a timeout");
    assert_eq!(step.attempts, 1);
    assert_eq!(step.detail["error_code"], "DEVICE.TRANSPORT");
    assert_eq!(step.detail["error"], "wire closed");
}

#[test]
fn a_budget_that_never_gets_a_layout_is_a_ui_timeout() {
    let steps = vec![retry_step(
        Assertion::Exists {
            selector: by_id(REBOOT_ID),
        },
        200,
        100,
    )];
    let broken = Scripted::new(vec![Script::Transport("wire closed".to_string())]);
    let (report, fetches) = run_plan(steps, broken, options());
    let step = &report.steps[0];
    assert_eq!(step.code, Some("TEST.UI.TIMEOUT"));
    assert!(step.timed_out);
    assert_eq!(step.attempts, 3);
    assert_eq!(fetches, 3);
    assert!(
        step.message.contains("no layout within 200 ms"),
        "{}",
        step.message
    );
    assert_eq!(step.detail["error_code"], "DEVICE.TRANSPORT");
}

#[test]
fn one_failed_read_is_retried_inside_the_budget() {
    let steps = vec![retry_step(
        Assertion::Exists {
            selector: by_id(REBOOT_ID),
        },
        1000,
        50,
    )];
    let source = Scripted::new(vec![
        Script::Transport("wire closed".to_string()),
        Script::Layout(FIXTURE.to_string()),
    ]);
    let (report, fetches) = run_plan(steps, source, options());
    assert!(report.passed());
    assert_eq!(report.steps[0].attempts, 2);
    assert_eq!(fetches, 2);
}

#[test]
fn the_attempt_cap_stops_a_zero_interval_budget() {
    let steps = vec![retry_step(
        Assertion::Exists {
            selector: by_id(REBOOT_ID),
        },
        10_000,
        0,
    )];
    let empty = Scripted::new(vec![Script::Layout(
        r#"{"attributes":{},"children":[]}"#.to_string(),
    )]);
    let (report, fetches) = run_plan(steps, empty, options());
    let step = &report.steps[0];
    assert_eq!(step.attempts, MAX_ATTEMPTS);
    assert_eq!(fetches, MAX_ATTEMPTS as usize);
    assert!(step.timed_out);
    assert_eq!(step.code, Some("TEST.UI.EXISTS"));
    assert!(step.message.contains("64 attempt(s)"), "{}", step.message);
}

#[test]
fn the_step_report_is_the_structured_record_of_one_step() {
    let steps = vec![
        step(Assertion::Exists {
            selector: by_id(REBOOT_ID),
        }),
        step(Assertion::State {
            selector: by_id(REBOOT_ID),
            key: StateKey::Checked,
            expect: true,
        }),
    ];
    let (report, _) = run_plan(steps, Scripted::fixture(), options());
    let data = report.steps[1].data();
    assert_eq!(data["index"], 2);
    assert_eq!(data["kind"], "state");
    assert_eq!(data["passed"], false);
    assert_eq!(data["code"], "TEST.UI.STATE.CHECKED");
    assert_eq!(data["attempts"], 1);
    assert_eq!(data["timed_out"], false);
    assert_eq!(data["matched"], 0);
    assert_eq!(data["detail"]["state"], "checked");
    assert_eq!(data["detail"]["expected"], true);
    assert!(data["label"]
        .as_str()
        .is_some_and(|label| !label.is_empty()));
    assert_eq!(data["elapsed_ms"], 0);
}

// ─── selector modes and geometry ───────────────────────────────────

#[test]
fn the_selector_text_comparison_follows_the_mode() {
    let nodes = nodes();
    let count = |selector: &Selector| nodes.iter().filter(|node| selector.matches(node)).count();
    let exact = Selector::new(
        UiQuery {
            text: Some("关机".to_string()),
            ..UiQuery::default()
        },
        TextMode::Exact,
    )
    .expect("selector");
    assert_eq!(count(&exact), 1);
    let contains = Selector::new(
        UiQuery {
            text: Some("关".to_string()),
            ..UiQuery::default()
        },
        TextMode::Contains,
    )
    .expect("selector");
    assert_eq!(count(&contains), 1);
    let regex = Selector::new(
        UiQuery {
            text: Some("^提示：.*强制重启$".to_string()),
            ..UiQuery::default()
        },
        TextMode::Regex,
    )
    .expect("selector");
    assert_eq!(count(&regex), 1);
    let bad = Selector::new(
        UiQuery {
            text: Some("([".to_string()),
            ..UiQuery::default()
        },
        TextMode::Regex,
    )
    .expect_err("an invalid pattern is refused when the selector is built");
    assert_eq!(bad.code, "CLI.USAGE");
    assert!(
        bad.message.contains("invalid --text regex"),
        "{}",
        bad.message
    );
    // Type and resource id stay exact in every mode.
    assert_eq!(count(&by_type("button")), 0, "types are case sensitive");
    assert_eq!(count(&by_id(REBOOT_ID)), 1);
}

#[test]
fn geometry_reads_the_dumps_own_bounds_text() {
    assert_eq!(
        Rect::parse("[364,1133][588,1357]"),
        Some(Rect {
            x: 364,
            y: 1133,
            width: 224,
            height: 224,
        })
    );
    assert_eq!(Rect::parse("not a rectangle"), None);
    assert_eq!(Rect::parse("[0,0]"), None);
    assert_eq!(Rect::parse("[10,10][5,20]"), None, "an inverted rect");
    let rect = Rect {
        x: 10,
        y: 20,
        width: 30,
        height: 40,
    };
    assert!(
        rect.contains(Point { x: 10, y: 20 }),
        "the corners are inside"
    );
    assert!(rect.contains(Point { x: 40, y: 60 }));
    assert!(!rect.contains(Point { x: 41, y: 60 }));
    assert!(!rect.contains(Point { x: 40, y: 61 }));
}

#[test]
fn a_state_flag_the_dump_turns_true_is_read_as_true() {
    let mut value: serde_json::Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
    set_flag(&mut value, REBOOT_ID, "checked", "true");
    let text = serde_json::to_string(&value).expect("serialise");
    let nodes = ui::scan(text.as_bytes()).expect("scan");
    let checked = evaluate(
        &Assertion::State {
            selector: by_id(REBOOT_ID),
            key: StateKey::Checked,
            expect: true,
        },
        &nodes,
    );
    assert!(checked.passed, "the derived dump says checked=true");
    assert_eq!(checked.rows[0].checked, Some(true));
    // The rest of the screen still reads as it was.
    let selected = evaluate(
        &Assertion::State {
            selector: by_id(REBOOT_ID),
            key: StateKey::Selected,
            expect: true,
        },
        &nodes,
    );
    assert!(!selected.passed);
    assert_eq!(selected.code, Some("TEST.UI.STATE.SELECTED"));
}

/// Derive a fixture copy: one attribute on one real node, everything else untouched.
fn set_flag(value: &mut serde_json::Value, id: &str, key: &str, flag: &str) {
    if let Some(attributes) = value
        .get_mut("attributes")
        .and_then(|value| value.as_object_mut())
    {
        let carries = attributes.get("id").and_then(|value| value.as_str()) == Some(id);
        if carries {
            attributes.insert(key.to_string(), serde_json::json!(flag));
        }
    }
    if let Some(children) = value
        .get_mut("children")
        .and_then(|value| value.as_array_mut())
    {
        for child in children {
            set_flag(child, id, key, flag);
        }
    }
}

#[test]
fn an_empty_suite_file_is_refused_without_a_step_number() {
    let error = parse_suite(b"", None).expect_err("empty file");
    assert_eq!(error.code, "CLI.USAGE");
    assert_eq!(error.step, None);
    assert!(!error.message.is_empty(), "{}", error.message);
    // A file whose extension names a format keeps that format's own message.
    let error = parse_suite(b"not a suite", Some(SuiteFormat::Toml)).expect_err("bad TOML");
    assert_eq!(error.code, "CLI.USAGE");
    assert_eq!(error.step, None);
}
