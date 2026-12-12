//! The `device ui test` assertion set and its suite executor (DEV-29).
//!
//! One dump is the whole truth: `ui::scan` turns the layout JSON into components, an
//! [`Assertion`] states what must hold about them, and [`run`] walks an ordered plan, stopping at
//! the first step that does not hold. The device is read, never written: action steps (click /
//! swipe / key) are parsed so a suite can name them, and then refused, because input injection is
//! not this command's face — the only injection face is `hvolt test --allow-input`.
//!
//! Every assertion carries its own result code, so a consumer can tell a missing component from a
//! wrong text, a false state flag, a moved rectangle, or a retry budget that ran out.

use std::path::Path;
use std::time::Duration;

use regex_lite::Regex;

use super::ui::{self, UiError, UiMatch, UiQuery};

/// The code a step reports when its retry budget ran out before a layout could be read.
pub(crate) const CODE_TIMEOUT: &str = "TEST.UI.TIMEOUT";
/// The code a step reports when the suite names an action this command never dispatches.
pub(crate) const CODE_ACTION_REFUSED: &str = "TEST.STEP.UNSUPPORTED";
/// How many attempts one step may make even when the clock still has room in the budget.
pub(crate) const MAX_ATTEMPTS: u32 = 64;
/// The wait between attempts when the caller names no other.
pub(crate) const DEFAULT_INTERVAL: Duration = Duration::from_millis(200);
/// The suite file schema string.
pub(crate) const SUITE_SCHEMA: &str = "hvolt.ui-suite/v1";

// ─── geometry ──────────────────────────────────────────────────────

/// A screen point, in the dump's own pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Point {
    pub x: i64,
    pub y: i64,
}

/// A component rectangle, parsed from the dump's `"[x,y][x2,y2]"` bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

impl Rect {
    /// Parse `[x,y][x2,y2]`. Anything else is not a rectangle: the assertion reports the text it
    /// could not read rather than inventing a rectangle.
    pub(crate) fn parse(text: &str) -> Option<Rect> {
        let body = text.strip_prefix('[')?.strip_suffix(']')?;
        let mut halves = body.split("][");
        let left = halves.next()?;
        let right = halves.next()?;
        if halves.next().is_some() {
            return None;
        }
        let (x, y) = pair(left)?;
        let (x2, y2) = pair(right)?;
        if x2 < x || y2 < y {
            return None;
        }
        Some(Rect {
            x,
            y,
            width: x2 - x,
            height: y2 - y,
        })
    }

    /// Whether the point lies on the rectangle, edges included (a tap on the edge hits the
    /// component in ArkUI's own hit test).
    pub(crate) fn contains(&self, point: Point) -> bool {
        point.x >= self.x
            && point.x <= self.x + self.width
            && point.y >= self.y
            && point.y <= self.y + self.height
    }
}

fn pair(text: &str) -> Option<(i64, i64)> {
    let mut parts = text.split(',');
    let x = parts.next()?.trim().parse().ok()?;
    let y = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((x, y))
}

/// What a bounds assertion requires of the matched component's rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundsExpect {
    /// The rectangle exactly as written in the dump.
    Exact(Rect),
    /// Named sides, each optional, compared with a tolerance in pixels (`0` is exact).
    Sides {
        x: Option<i64>,
        y: Option<i64>,
        width: Option<i64>,
        height: Option<i64>,
        tolerance: i64,
    },
}

impl BoundsExpect {
    fn holds(&self, rect: Rect) -> bool {
        match *self {
            BoundsExpect::Exact(want) => want == rect,
            BoundsExpect::Sides {
                x,
                y,
                width,
                height,
                tolerance,
            } => {
                let near = |want: Option<i64>, got: i64| match want {
                    None => true,
                    Some(want) => (want - got).abs() <= tolerance,
                };
                near(x, rect.x)
                    && near(y, rect.y)
                    && near(width, rect.width)
                    && near(height, rect.height)
            }
        }
    }

    fn describe(self) -> String {
        match self {
            BoundsExpect::Exact(rect) => format!(
                "exact x={} y={} width={} height={}",
                rect.x, rect.y, rect.width, rect.height
            ),
            BoundsExpect::Sides {
                x,
                y,
                width,
                height,
                tolerance,
            } => format!("x={x:?} y={y:?} width={width:?} height={height:?} tolerance={tolerance}"),
        }
    }
}

// ─── text, selector, state ─────────────────────────────────────────

/// How a text comparison reads its pattern.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum TextMode {
    /// Case-sensitive substring: the selector's own default.
    #[default]
    Contains,
    /// Whole-string equality.
    Exact,
    /// An `regex-lite` pattern (no lookaround, no backreferences).
    Regex,
}

impl TextMode {
    pub(crate) fn parse(text: &str) -> Option<TextMode> {
        match text {
            "contains" => Some(TextMode::Contains),
            "exact" => Some(TextMode::Exact),
            "regex" => Some(TextMode::Regex),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            TextMode::Contains => "contains",
            TextMode::Exact => "exact",
            TextMode::Regex => "regex",
        }
    }
}

/// A selector: the three dump fields plus the text comparison mode. The regex is compiled when
/// the selector is built, so a bad pattern is a usage error at the step that wrote it instead of
/// a silent non-match later.
pub(crate) struct Selector {
    query: UiQuery,
    mode: TextMode,
    regex: Option<Regex>,
}

impl Selector {
    pub(crate) fn new(query: UiQuery, mode: TextMode) -> Result<Selector, SuiteError> {
        let regex = match (&query.text, mode) {
            (Some(pattern), TextMode::Regex) => Some(Regex::new(pattern).map_err(|error| {
                SuiteError::usage(format!("invalid --text regex {pattern:?}: {error}"))
            })?),
            _ => None,
        };
        Ok(Selector { query, mode, regex })
    }

    /// The selector a suite file writes: text is a substring, as it is everywhere else in hvolt.
    pub(crate) fn contains(query: UiQuery) -> Result<Selector, SuiteError> {
        Selector::new(query, TextMode::Contains)
    }

    pub(crate) fn query(&self) -> &UiQuery {
        &self.query
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    pub(crate) fn mode(&self) -> TextMode {
        self.mode
    }

    /// Whether one component satisfies every field of the selector.
    pub(crate) fn matches(&self, node: &UiMatch) -> bool {
        self.text_holds(node.text.as_deref().unwrap_or(""))
            && self
                .query
                .node_type
                .as_ref()
                .is_none_or(|want| node.kind == *want)
            && self
                .query
                .resource_id
                .as_ref()
                .is_none_or(|want| node.resource_id.as_deref() == Some(want.as_str()))
    }

    fn text_holds(&self, text: &str) -> bool {
        match (&self.query.text, self.mode) {
            (None, _) => true,
            (Some(want), TextMode::Contains) => text.contains(want.as_str()),
            (Some(want), TextMode::Exact) => text == want,
            (Some(_), TextMode::Regex) => self
                .regex
                .as_ref()
                .is_some_and(|regex| regex.is_match(text)),
        }
    }

    fn describe(&self) -> serde_json::Value {
        serde_json::json!({
            "text": self.query.text,
            "match": self.mode().name(),
            "type": self.query.node_type,
            "resource_id": self.query.resource_id,
        })
    }
}

/// The selector as one line, so a test failure shows what the step asked for.
impl std::fmt::Debug for Selector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&compact(self))
    }
}

/// The boolean state flags an assertion can require.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StateKey {
    Enabled,
    Checked,
    Selected,
    Visible,
    Focused,
}

impl StateKey {
    pub(crate) fn parse(text: &str) -> Option<StateKey> {
        match text {
            "enabled" => Some(StateKey::Enabled),
            "checked" => Some(StateKey::Checked),
            "selected" => Some(StateKey::Selected),
            "visible" => Some(StateKey::Visible),
            "focused" => Some(StateKey::Focused),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            StateKey::Enabled => "enabled",
            StateKey::Checked => "checked",
            StateKey::Selected => "selected",
            StateKey::Visible => "visible",
            StateKey::Focused => "focused",
        }
    }

    /// The result code this state assertion reports when it does not hold.
    pub(crate) fn code(self) -> &'static str {
        match self {
            StateKey::Enabled => "TEST.UI.STATE.ENABLED",
            StateKey::Checked => "TEST.UI.STATE.CHECKED",
            StateKey::Selected => "TEST.UI.STATE.SELECTED",
            StateKey::Visible => "TEST.UI.STATE.VISIBLE",
            StateKey::Focused => "TEST.UI.STATE.FOCUSED",
        }
    }

    fn read(self, node: &UiMatch) -> Option<bool> {
        match self {
            StateKey::Enabled => node.enabled,
            StateKey::Checked => node.checked,
            StateKey::Selected => node.selected,
            StateKey::Visible => node.visible,
            StateKey::Focused => node.focused,
        }
    }
}

// ─── assertions ────────────────────────────────────────────────────

/// A text pattern with its comparison mode, compiled once when the step is parsed.
pub(crate) enum TextMatcher {
    Contains(String),
    Exact(String),
    Regex(String, Regex),
}

impl TextMatcher {
    pub(crate) fn parse(
        mode: TextMode,
        value: impl Into<String>,
    ) -> Result<TextMatcher, SuiteError> {
        let value = value.into();
        Ok(match mode {
            TextMode::Contains => TextMatcher::Contains(value),
            TextMode::Exact => TextMatcher::Exact(value),
            TextMode::Regex => {
                let regex = Regex::new(&value).map_err(|error| {
                    SuiteError::usage(format!("invalid text regex {value:?}: {error}"))
                })?;
                TextMatcher::Regex(value, regex)
            }
        })
    }

    pub(crate) fn mode(&self) -> TextMode {
        match self {
            TextMatcher::Contains(_) => TextMode::Contains,
            TextMatcher::Exact(_) => TextMode::Exact,
            TextMatcher::Regex(..) => TextMode::Regex,
        }
    }

    pub(crate) fn value(&self) -> &str {
        match self {
            TextMatcher::Contains(value)
            | TextMatcher::Exact(value)
            | TextMatcher::Regex(value, _) => value,
        }
    }

    /// The result code this text assertion reports when it does not hold.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            TextMatcher::Contains(_) => "TEST.UI.TEXT.CONTAINS",
            TextMatcher::Exact(_) => "TEST.UI.TEXT.EQUALS",
            TextMatcher::Regex(..) => "TEST.UI.TEXT.REGEX",
        }
    }

    fn holds(&self, text: &str) -> bool {
        match self {
            TextMatcher::Contains(value) => text.contains(value.as_str()),
            TextMatcher::Exact(value) => text == value,
            TextMatcher::Regex(_, regex) => regex.is_match(text),
        }
    }
}

/// One thing that must hold about the current layout.
pub(crate) enum Assertion {
    /// List the components the selector matches; never fails (the bare `ui test`).
    Report { selector: Selector },
    /// At least one component matches the selector.
    Exists { selector: Selector },
    /// No component matches the selector.
    Absent { selector: Selector },
    /// A component matches the selector and its text satisfies the matcher.
    Text {
        selector: Selector,
        matcher: TextMatcher,
    },
    /// A component matches the selector and carries the state value.
    State {
        selector: Selector,
        key: StateKey,
        expect: bool,
    },
    /// A component matches the selector and its rectangle satisfies the expectation.
    Bounds {
        selector: Selector,
        expect: BoundsExpect,
    },
    /// A component matches the selector and its rectangle contains the point.
    Coordinate { selector: Selector, point: Point },
    /// The deepest component covering the point matches the selector: what a tap would hit.
    HitTest { selector: Selector, point: Point },
}

impl Assertion {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Assertion::Report { .. } => "report",
            Assertion::Exists { .. } => "exists",
            Assertion::Absent { .. } => "absent",
            Assertion::Text { .. } => "text",
            Assertion::State { .. } => "state",
            Assertion::Bounds { .. } => "bounds",
            Assertion::Coordinate { .. } => "coordinate",
            Assertion::HitTest { .. } => "hit_test",
        }
    }

    pub(crate) fn selector(&self) -> &Selector {
        match self {
            Assertion::Report { selector }
            | Assertion::Exists { selector }
            | Assertion::Absent { selector }
            | Assertion::Text { selector, .. }
            | Assertion::State { selector, .. }
            | Assertion::Bounds { selector, .. }
            | Assertion::Coordinate { selector, .. }
            | Assertion::HitTest { selector, .. } => selector,
        }
    }

    /// One line naming what the step asks for, for `--json` reports and text output.
    pub(crate) fn describe(&self) -> String {
        match self {
            Assertion::Report { selector } => format!("report {}", compact(selector)),
            Assertion::Exists { selector } => format!("exists {}", compact(selector)),
            Assertion::Absent { selector } => format!("absent {}", compact(selector)),
            Assertion::Text { selector, matcher } => format!(
                "text {}={:?} {}",
                matcher.mode().name(),
                matcher.value(),
                compact(selector)
            ),
            Assertion::State {
                selector,
                key,
                expect,
            } => format!("state {}={expect} {}", key.name(), compact(selector)),
            Assertion::Bounds { selector, expect } => {
                format!("bounds {} {}", expect.describe(), compact(selector))
            }
            Assertion::Coordinate { selector, point } => {
                format!(
                    "coordinate ({}, {}) {}",
                    point.x,
                    point.y,
                    compact(selector)
                )
            }
            Assertion::HitTest { selector, point } => {
                format!("hit_test ({}, {}) {}", point.x, point.y, compact(selector))
            }
        }
    }
}

fn compact(selector: &Selector) -> String {
    serde_json::to_string(&selector.describe()).unwrap_or_else(|_| "{}".to_string())
}

/// What one assertion found in one layout.
pub(crate) struct Verdict {
    pub(crate) passed: bool,
    /// The components the assertion is about: every match for `report`, the satisfying components
    /// for every other assertion, and the hit component for the point hit test.
    pub(crate) rows: Vec<UiMatch>,
    pub(crate) code: Option<&'static str>,
    pub(crate) message: String,
    pub(crate) detail: serde_json::Value,
}

/// Evaluate one assertion against one layout.
pub(crate) fn evaluate(assertion: &Assertion, nodes: &[UiMatch]) -> Verdict {
    match assertion {
        Assertion::Report { selector } => {
            let rows = matching(nodes, selector);
            let matched = rows.len();
            Verdict {
                passed: true,
                code: None,
                message: format!("{matched} component(s) match"),
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "expected": "any",
                    "observed": matched,
                }),
                rows,
            }
        }
        Assertion::Exists { selector } => {
            let rows = matching(nodes, selector);
            let passed = !rows.is_empty();
            Verdict {
                passed,
                code: Some("TEST.UI.EXISTS"),
                message: if passed {
                    format!("{} component(s) match", rows.len())
                } else {
                    format!("no component matches {}", compact(selector))
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "expected": "at_least_one",
                    "observed": rows.len(),
                }),
                rows,
            }
        }
        Assertion::Absent { selector } => {
            let rows = matching(nodes, selector);
            let passed = rows.is_empty();
            Verdict {
                passed,
                code: Some("TEST.UI.ABSENT"),
                message: if passed {
                    "no component matches".to_string()
                } else {
                    format!("{} component(s) match {}", rows.len(), compact(selector))
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "expected": "none",
                    "observed": rows.len(),
                }),
                rows,
            }
        }
        Assertion::Text { selector, matcher } => {
            let candidates = matching(nodes, selector);
            let rows: Vec<UiMatch> = candidates
                .iter()
                .filter(|node| matcher.holds(node.text.as_deref().unwrap_or("")))
                .cloned()
                .collect();
            let observed = texts_of(&candidates);
            let passed = !rows.is_empty();
            Verdict {
                passed,
                code: Some(matcher.code()),
                message: if passed {
                    format!(
                        "{} component(s) satisfy text {}={:?}",
                        rows.len(),
                        matcher.mode().name(),
                        matcher.value()
                    )
                } else {
                    format!(
                        "no component satisfies text {}={:?} {} (observed texts: {observed:?})",
                        matcher.mode().name(),
                        matcher.value(),
                        compact(selector)
                    )
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "mode": matcher.mode().name(),
                    "value": matcher.value(),
                    "expected": "at_least_one",
                    "observed": rows.len(),
                    "observed_texts": observed,
                }),
                rows,
            }
        }
        Assertion::State {
            selector,
            key,
            expect,
        } => {
            let candidates = matching(nodes, selector);
            let rows: Vec<UiMatch> = candidates
                .iter()
                .filter(|node| key.read(node) == Some(*expect))
                .cloned()
                .collect();
            let observed: Vec<serde_json::Value> = candidates
                .iter()
                .take(8)
                .map(|node| match key.read(node) {
                    Some(flag) => serde_json::Value::Bool(flag),
                    None => serde_json::Value::Null,
                })
                .collect();
            let passed = !rows.is_empty();
            Verdict {
                passed,
                code: Some(key.code()),
                message: if passed {
                    format!("{} component(s) have {}={expect}", rows.len(), key.name())
                } else {
                    format!(
                        "no component has {}={expect} {} (observed: {observed:?})",
                        key.name(),
                        compact(selector)
                    )
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "state": key.name(),
                    "expected": expect,
                    "observed": observed,
                }),
                rows,
            }
        }
        Assertion::Bounds { selector, expect } => {
            let candidates = matching(nodes, selector);
            let rows: Vec<UiMatch> = candidates
                .iter()
                .filter(|node| {
                    node.bounds
                        .as_deref()
                        .and_then(Rect::parse)
                        .is_some_and(|rect| expect.holds(rect))
                })
                .cloned()
                .collect();
            let observed = bounds_of(&candidates);
            let passed = !rows.is_empty();
            Verdict {
                passed,
                code: Some("TEST.UI.BOUNDS"),
                message: if passed {
                    format!(
                        "{} component(s) satisfy bounds {}",
                        rows.len(),
                        expect.describe()
                    )
                } else {
                    format!(
                        "no component satisfies bounds {} {} (observed: {observed:?})",
                        expect.describe(),
                        compact(selector)
                    )
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "expected": expect.describe(),
                    "observed": observed,
                }),
                rows,
            }
        }
        Assertion::Coordinate { selector, point } => {
            let candidates = matching(nodes, selector);
            let rows: Vec<UiMatch> = candidates
                .iter()
                .filter(|node| {
                    node.bounds
                        .as_deref()
                        .and_then(Rect::parse)
                        .is_some_and(|rect| rect.contains(*point))
                })
                .cloned()
                .collect();
            let observed = bounds_of(&candidates);
            let passed = !rows.is_empty();
            Verdict {
                passed,
                code: Some("TEST.UI.COORD"),
                message: if passed {
                    format!(
                        "{} component(s) cover point ({}, {})",
                        rows.len(),
                        point.x,
                        point.y
                    )
                } else {
                    format!(
                        "no component covers point ({}, {}) {} (observed: {observed:?})",
                        point.x,
                        point.y,
                        compact(selector)
                    )
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "point": {"x": point.x, "y": point.y},
                    "observed": observed,
                }),
                rows,
            }
        }
        Assertion::HitTest { selector, point } => {
            let hit = hit_test(nodes, *point);
            let passed = hit.as_ref().is_some_and(|node| selector.matches(node));
            let rows: Vec<UiMatch> = hit.iter().cloned().collect();
            let observed = hit.as_ref().map(node_view);
            Verdict {
                passed,
                code: Some("TEST.UI.HIT_TEST"),
                message: if passed {
                    format!("the component at ({}, {}) matches", point.x, point.y)
                } else {
                    format!(
                        "the component at ({}, {}) does not match {} (hit: {})",
                        point.x,
                        point.y,
                        compact(selector),
                        observed
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| "none".to_string())
                    )
                },
                detail: serde_json::json!({
                    "selector": selector.describe(),
                    "point": {"x": point.x, "y": point.y},
                    "hit": observed,
                }),
                rows,
            }
        }
    }
}

fn matching(nodes: &[UiMatch], selector: &Selector) -> Vec<UiMatch> {
    nodes
        .iter()
        .filter(|node| selector.matches(node))
        .cloned()
        .collect()
}

fn texts_of(nodes: &[UiMatch]) -> Vec<String> {
    nodes
        .iter()
        .take(8)
        .map(|node| node.text.clone().unwrap_or_default())
        .collect()
}

fn bounds_of(nodes: &[UiMatch]) -> Vec<String> {
    nodes
        .iter()
        .take(8)
        .map(|node| node.bounds.clone().unwrap_or_default())
        .collect()
}

fn node_view(node: &UiMatch) -> serde_json::Value {
    serde_json::json!({
        "type": node.kind,
        "bounds": node.bounds,
        "text": node.text,
        "resource_id": node.resource_id,
    })
}

/// The deepest component whose rectangle covers the point; ties go to the later node in walk
/// order (the one painted on top).
fn hit_test(nodes: &[UiMatch], point: Point) -> Option<UiMatch> {
    let mut best: Option<&UiMatch> = None;
    for node in nodes {
        let covers = node
            .bounds
            .as_deref()
            .and_then(Rect::parse)
            .is_some_and(|rect| rect.contains(point));
        if !covers {
            continue;
        }
        match best {
            Some(current) if current.depth > node.depth => {}
            _ => best = Some(node),
        }
    }
    best.cloned()
}

// ─── executor ──────────────────────────────────────────────────────

/// Where an attempt reads its layout from: the device in production, a scripted sequence in
/// tests. The engine never writes anything back.
pub(crate) trait LayoutSource {
    fn fetch(&mut self) -> Result<Vec<u8>, UiError>;
}

/// The two clock facts the retry policy needs. Tests drive it on virtual time, [`RealClock`]
/// sleeps for real.
pub(crate) trait Clock {
    fn now(&mut self) -> Duration;
    fn wait(&mut self, duration: Duration);
}

/// The monotonic wall clock.
pub(crate) struct RealClock {
    started: std::time::Instant,
}

impl RealClock {
    pub(crate) fn new() -> RealClock {
        RealClock {
            started: std::time::Instant::now(),
        }
    }
}

impl Clock for RealClock {
    fn now(&mut self) -> Duration {
        self.started.elapsed()
    }

    fn wait(&mut self, duration: Duration) {
        if !duration.is_zero() {
            std::thread::sleep(duration);
        }
    }
}

/// One assertion with its own retry policy and label.
pub(crate) struct AssertionStep {
    pub(crate) assertion: Assertion,
    pub(crate) timeout: Option<Duration>,
    pub(crate) interval: Option<Duration>,
    pub(crate) label: Option<String>,
}

impl std::fmt::Debug for AssertionStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssertionStep")
            .field("assertion", &self.assertion.describe())
            .field("timeout", &self.timeout)
            .field("interval", &self.interval)
            .field("label", &self.label)
            .finish()
    }
}

/// What a step gets when it names no budget of its own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RunOptions {
    pub(crate) timeout: Duration,
    pub(crate) interval: Duration,
}

/// One executed step, pass or fail.
pub(crate) struct StepReport {
    /// 1-based position in the plan.
    pub(crate) index: usize,
    pub(crate) kind: &'static str,
    pub(crate) label: String,
    pub(crate) passed: bool,
    /// The code this step failed with; `None` while it passed.
    pub(crate) code: Option<&'static str>,
    pub(crate) message: String,
    pub(crate) attempts: u32,
    pub(crate) elapsed: Duration,
    /// Whether the retry budget ran out — an assertion that never held, or a layout never read.
    pub(crate) timed_out: bool,
    pub(crate) rows: Vec<UiMatch>,
    pub(crate) detail: serde_json::Value,
}

impl StepReport {
    /// The step as the result envelope's `data.steps` carries it.
    pub(crate) fn data(&self) -> serde_json::Value {
        serde_json::json!({
            "index": self.index,
            "kind": self.kind,
            "label": self.label,
            "passed": self.passed,
            "code": self.code,
            "attempts": self.attempts,
            "elapsed_ms": self.elapsed.as_millis() as u64,
            "timed_out": self.timed_out,
            "matched": self.rows.len(),
            "detail": self.detail,
        })
    }
}

/// The run: the steps it reached, in order, and how many the plan had.
pub(crate) struct SuiteReport {
    pub(crate) steps: Vec<StepReport>,
    pub(crate) total: usize,
}

impl SuiteReport {
    /// The step that stopped the run; `None` when the whole plan passed.
    pub(crate) fn failed(&self) -> Option<&StepReport> {
        self.steps.iter().rev().find(|step| !step.passed)
    }

    pub(crate) fn passed(&self) -> bool {
        self.steps.len() == self.total && self.steps.iter().all(|step| step.passed)
    }
}

/// Execute the plan in file order and stop at the first step that does not hold.
pub(crate) fn run(
    source: &mut dyn LayoutSource,
    steps: &[AssertionStep],
    options: &RunOptions,
    clock: &mut dyn Clock,
) -> SuiteReport {
    let mut reports = Vec::new();
    for (position, step) in steps.iter().enumerate() {
        let report = run_step(source, step, position + 1, options, clock);
        let passed = report.passed;
        reports.push(report);
        if !passed {
            break;
        }
    }
    SuiteReport {
        steps: reports,
        total: steps.len(),
    }
}

fn run_step(
    source: &mut dyn LayoutSource,
    step: &AssertionStep,
    index: usize,
    options: &RunOptions,
    clock: &mut dyn Clock,
) -> StepReport {
    let started = clock.now();
    let timeout = step.timeout.unwrap_or(options.timeout);
    let interval = step.interval.unwrap_or(options.interval);
    let label = step
        .label
        .clone()
        .unwrap_or_else(|| step.assertion.describe());
    let kind = step.assertion.kind();
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        match source.fetch().and_then(|bytes| ui::scan(&bytes)) {
            Ok(nodes) => {
                let verdict = evaluate(&step.assertion, &nodes);
                let elapsed = clock.now().saturating_sub(started);
                if verdict.passed {
                    return StepReport {
                        index,
                        kind,
                        label,
                        passed: true,
                        code: None,
                        message: verdict.message,
                        attempts,
                        elapsed,
                        timed_out: false,
                        rows: verdict.rows,
                        detail: with_attempts(verdict.detail, attempts),
                    };
                }
                if elapsed >= timeout || attempts >= MAX_ATTEMPTS {
                    let timed_out = timeout > Duration::ZERO;
                    let message = if timed_out {
                        format!(
                            "{} (after {attempts} attempt(s) in {} ms)",
                            verdict.message,
                            elapsed.as_millis()
                        )
                    } else {
                        verdict.message
                    };
                    return StepReport {
                        index,
                        kind,
                        label,
                        passed: false,
                        code: verdict.code,
                        message,
                        attempts,
                        elapsed,
                        timed_out,
                        rows: verdict.rows,
                        detail: with_attempts(verdict.detail, attempts),
                    };
                }
                clock.wait(interval.min(timeout.saturating_sub(elapsed)));
            }
            Err(error) => {
                let failure = ui::code_for(&error);
                let text = error.to_string();
                let elapsed = clock.now().saturating_sub(started);
                if elapsed >= timeout || attempts >= MAX_ATTEMPTS {
                    // A budget the caller asked for that never got a layout is a UI timeout; a
                    // single-shot read surfaces the transport or device code it actually hit.
                    let timed_out = timeout > Duration::ZERO;
                    return StepReport {
                        index,
                        kind,
                        label,
                        passed: false,
                        code: Some(if timed_out { CODE_TIMEOUT } else { failure }),
                        message: if timed_out {
                            format!(
                                "no layout within {} ms ({attempts} attempt(s)); last error {failure}: {text}",
                                timeout.as_millis()
                            )
                        } else {
                            text.clone()
                        },
                        attempts,
                        elapsed,
                        timed_out,
                        rows: Vec::new(),
                        detail: serde_json::json!({
                            "error_code": failure,
                            "error": text,
                            "attempts": attempts,
                        }),
                    };
                }
                clock.wait(interval.min(timeout.saturating_sub(elapsed)));
            }
        }
    }
}

fn with_attempts(detail: serde_json::Value, attempts: u32) -> serde_json::Value {
    match detail {
        serde_json::Value::Object(mut map) => {
            map.insert("attempts".to_string(), serde_json::json!(attempts));
            serde_json::Value::Object(map)
        }
        other => other,
    }
}

// ─── suite files ───────────────────────────────────────────────────

/// The two file formats a suite may be written in. An extension picks one; without one the
/// parser tries JSON and then TOML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SuiteFormat {
    Json,
    Toml,
}

impl SuiteFormat {
    /// The format a file name names; `None` asks the parser to try both.
    pub(crate) fn of(path: &Path) -> Option<SuiteFormat> {
        let extension = path.extension().and_then(|ext| ext.to_str())?;
        match extension.to_ascii_lowercase().as_str() {
            "json" => Some(SuiteFormat::Json),
            "toml" => Some(SuiteFormat::Toml),
            _ => None,
        }
    }
}

/// A refused step, a malformed step, or a malformed file: the code the CLI reports, the 1-based
/// step it belongs to (when it belongs to one), and the text a person reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SuiteError {
    pub(crate) code: &'static str,
    pub(crate) step: Option<usize>,
    pub(crate) message: String,
}

impl SuiteError {
    fn usage(message: impl Into<String>) -> SuiteError {
        SuiteError {
            code: "CLI.USAGE",
            step: None,
            message: message.into(),
        }
    }

    fn usage_at(step: usize, message: impl Into<String>) -> SuiteError {
        SuiteError {
            code: "CLI.USAGE",
            step: Some(step),
            message: message.into(),
        }
    }

    fn at_step(mut self, step: usize) -> SuiteError {
        if self.step.is_none() {
            self.step = Some(step);
        }
        self
    }

    fn refused(step: usize, message: impl Into<String>) -> SuiteError {
        SuiteError {
            code: CODE_ACTION_REFUSED,
            step: Some(step),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SuiteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.step {
            Some(step) => write!(f, "step {step}: {} [{}]", self.message, self.code),
            None => write!(f, "{} [{}]", self.message, self.code),
        }
    }
}

/// A parsed suite: an ordered list of steps, each an assertion or an action.
pub(crate) struct Suite {
    steps: Vec<SuiteStep>,
}

pub(crate) enum SuiteStep {
    Assertion(AssertionStep),
    Action(ActionStep),
}

impl Suite {
    /// The assertion plan, in file order. An action step is refused here, before any device call:
    /// input injection is not this command's face.
    pub(crate) fn plan(self) -> Result<Vec<AssertionStep>, SuiteError> {
        let mut plan = Vec::with_capacity(self.steps.len());
        for (position, step) in self.steps.into_iter().enumerate() {
            match step {
                SuiteStep::Assertion(step) => plan.push(step),
                SuiteStep::Action(step) => {
                    return Err(SuiteError::refused(
                        position + 1,
                        format!(
                            "action `{}` would inject input; an assertion suite is read-only and \
                             dispatches nothing (input injection needs an explicit per-run \
                             authorization: `hvolt test --allow-input` is the only injection face)",
                            step.action.describe()
                        ),
                    ))
                }
            }
        }
        Ok(plan)
    }
}

impl std::fmt::Debug for Suite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Suite")
            .field("steps", &self.steps.len())
            .finish()
    }
}

/// One action a suite may name. It is parsed and refused, never dispatched.
pub(crate) struct ActionStep {
    pub(crate) action: Action,
}

pub(crate) enum Action {
    Click {
        selector: Selector,
    },
    Swipe {
        from: Point,
        to: Point,
        duration: Duration,
    },
    Key {
        key: KeyName,
    },
}

impl Action {
    pub(crate) fn describe(&self) -> String {
        match self {
            Action::Click { selector } => format!("click {}", compact(selector)),
            Action::Swipe { from, to, duration } => format!(
                "swipe ({}, {}) -> ({}, {}) {} ms",
                from.x,
                from.y,
                to.x,
                to.y,
                duration.as_millis()
            ),
            Action::Key { key } => format!("key {} (keycode {})", key.name(), key.keycode()),
        }
    }
}

/// The keys a suite may name. The codes are the OpenHarmony `KEYCODE_*` values this interface
/// would use; nothing here is ever dispatched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyName {
    Back,
    Home,
    Power,
    VolumeUp,
    VolumeDown,
    Code(u32),
}

impl KeyName {
    fn parse(name: &str) -> Option<KeyName> {
        match name.to_ascii_lowercase().as_str() {
            "back" => Some(KeyName::Back),
            "home" => Some(KeyName::Home),
            "power" => Some(KeyName::Power),
            "volume_up" => Some(KeyName::VolumeUp),
            "volume_down" => Some(KeyName::VolumeDown),
            other => other.parse::<u32>().ok().map(KeyName::Code),
        }
    }

    pub(crate) fn keycode(self) -> u32 {
        match self {
            KeyName::Back => 2,
            KeyName::Home => 3,
            KeyName::VolumeUp => 16,
            KeyName::VolumeDown => 17,
            KeyName::Power => 18,
            KeyName::Code(code) => code,
        }
    }

    pub(crate) fn name(self) -> String {
        match self {
            KeyName::Back => "back".to_string(),
            KeyName::Home => "home".to_string(),
            KeyName::Power => "power".to_string(),
            KeyName::VolumeUp => "volume_up".to_string(),
            KeyName::VolumeDown => "volume_down".to_string(),
            KeyName::Code(code) => code.to_string(),
        }
    }
}

// ─── suite parsing ─────────────────────────────────────────────────

/// Parse a suite file. `format` comes from the extension when it has one; otherwise the parser
/// tries JSON first and TOML second.
pub(crate) fn parse_suite(bytes: &[u8], format: Option<SuiteFormat>) -> Result<Suite, SuiteError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| SuiteError::usage(format!("suite is not UTF-8: {error}")))?;
    if let Some(format) = format {
        // The extension named the format, so its own error is the error: a step number and a
        // field name must reach the user instead of being folded into a generic parse failure.
        return parse_text(text, format);
    }
    match parse_text(text, SuiteFormat::Json) {
        Ok(suite) => Ok(suite),
        Err(json_error) => match parse_text(text, SuiteFormat::Toml) {
            Ok(suite) => Ok(suite),
            Err(toml_error) => {
                // Report the format the file looks like, so the message quotes the right syntax.
                let looks_json = matches!(text.trim_start().chars().next(), Some('{') | Some('['));
                Err(if looks_json { json_error } else { toml_error })
            }
        },
    }
}

fn parse_text(text: &str, format: SuiteFormat) -> Result<Suite, SuiteError> {
    match format {
        SuiteFormat::Json if text.trim_start().starts_with('[') => {
            let steps: Vec<RawStep> = serde_json::from_str(text)
                .map_err(|error| SuiteError::usage(format!("JSON: {error}")))?;
            build(steps, None)
        }
        SuiteFormat::Json => {
            let suite: RawSuite = serde_json::from_str(text)
                .map_err(|error| SuiteError::usage(format!("JSON: {error}")))?;
            build(suite.steps, suite.schema)
        }
        SuiteFormat::Toml => {
            let suite: RawSuite = toml::from_str(text)
                .map_err(|error| SuiteError::usage(format!("TOML: {error}")))?;
            build(suite.steps, suite.schema)
        }
    }
}

fn build(steps: Vec<RawStep>, schema: Option<String>) -> Result<Suite, SuiteError> {
    if let Some(schema) = schema {
        if schema != SUITE_SCHEMA {
            return Err(SuiteError::usage(format!(
                "suite schema {schema:?} is not {SUITE_SCHEMA:?}"
            )));
        }
    }
    if steps.is_empty() {
        return Err(SuiteError::usage("suite has no steps"));
    }
    let mut built = Vec::with_capacity(steps.len());
    for (position, raw) in steps.into_iter().enumerate() {
        built.push(build_step(raw, position + 1)?);
    }
    Ok(Suite { steps: built })
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSuite {
    #[serde(default)]
    schema: Option<String>,
    steps: Vec<RawStep>,
}

#[derive(Debug, serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawStep {
    #[serde(default, rename = "assert")]
    assertion: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    selector: Option<RawSelector>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    expect: Option<bool>,
    #[serde(default)]
    bounds: Option<RawBounds>,
    #[serde(default)]
    point: Option<RawPoint>,
    #[serde(default)]
    from: Option<RawPoint>,
    #[serde(default)]
    to: Option<RawPoint>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    key: Option<RawKey>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    interval_ms: Option<u64>,
}

#[derive(Debug, serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSelector {
    #[serde(default)]
    text: Option<String>,
    #[serde(default, rename = "type")]
    node_type: Option<String>,
    #[serde(default)]
    resource_id: Option<String>,
}

#[derive(Debug, serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawBounds {
    #[serde(default)]
    exact: Option<String>,
    #[serde(default)]
    x: Option<i64>,
    #[serde(default)]
    y: Option<i64>,
    #[serde(default)]
    width: Option<i64>,
    #[serde(default)]
    height: Option<i64>,
    #[serde(default)]
    tolerance: Option<i64>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPoint {
    x: i64,
    y: i64,
}

#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
enum RawKey {
    Name(String),
    Code(u32),
}

/// The step-specific keys a file may write. A key the step's kind does not use is a typo, not
/// data, so it is refused by name.
const STEP_FIELDS: &[&str] = &[
    "mode",
    "value",
    "state",
    "expect",
    "bounds",
    "point",
    "from",
    "to",
    "duration_ms",
    "key",
];

fn reject_unused(
    raw: &RawStep,
    kind: &str,
    allowed: &[&str],
    index: usize,
) -> Result<(), SuiteError> {
    let mut unused = Vec::new();
    for field in STEP_FIELDS {
        if allowed.contains(field) {
            continue;
        }
        let set = match *field {
            "mode" => raw.mode.is_some(),
            "value" => raw.value.is_some(),
            "state" => raw.state.is_some(),
            "expect" => raw.expect.is_some(),
            "bounds" => raw.bounds.is_some(),
            "point" => raw.point.is_some(),
            "from" => raw.from.is_some(),
            "to" => raw.to.is_some(),
            "duration_ms" => raw.duration_ms.is_some(),
            "key" => raw.key.is_some(),
            _ => false,
        };
        if set {
            unused.push(*field);
        }
    }
    if unused.is_empty() {
        Ok(())
    } else {
        Err(SuiteError::usage_at(
            index,
            format!("`{kind}` does not take {}", unused.join(", ")),
        ))
    }
}

fn build_step(raw: RawStep, index: usize) -> Result<SuiteStep, SuiteError> {
    let timeout = raw.timeout_ms.map(Duration::from_millis);
    let interval = raw.interval_ms.map(Duration::from_millis);
    match (raw.assertion.as_deref(), raw.action.as_deref()) {
        (Some(_), Some(_)) => Err(SuiteError::usage_at(
            index,
            "step sets both `assert` and `action`",
        )),
        (None, None) => Err(SuiteError::usage_at(
            index,
            "step sets neither `assert` nor `action`",
        )),
        (Some(_), None) => {
            let assertion = build_assertion(&raw, index)?;
            Ok(SuiteStep::Assertion(AssertionStep {
                assertion,
                timeout,
                interval,
                label: raw.label,
            }))
        }
        (None, Some(action)) => {
            let action = build_action(&raw, index, action)?;
            Ok(SuiteStep::Action(ActionStep { action }))
        }
    }
}

fn build_selector(raw: Option<&RawSelector>, index: usize) -> Result<Selector, SuiteError> {
    let query = match raw {
        Some(raw) => UiQuery {
            text: raw.text.clone(),
            node_type: raw.node_type.clone(),
            resource_id: raw.resource_id.clone(),
        },
        None => UiQuery::default(),
    };
    Selector::contains(query).map_err(|error| error.at_step(index))
}

fn build_assertion(raw: &RawStep, index: usize) -> Result<Assertion, SuiteError> {
    let kind = raw
        .assertion
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace('-', "_");
    let selector = build_selector(raw.selector.as_ref(), index)?;
    let assertion = match kind.as_str() {
        "report" => {
            reject_unused(raw, &kind, &[], index)?;
            Assertion::Report { selector }
        }
        "exists" | "absent" => {
            reject_unused(raw, &kind, &[], index)?;
            if selector.is_empty() {
                return Err(SuiteError::usage_at(
                    index,
                    format!("`{kind}` needs a selector (a bare selector would match everything)"),
                ));
            }
            if kind == "exists" {
                Assertion::Exists { selector }
            } else {
                Assertion::Absent { selector }
            }
        }
        "text" => {
            reject_unused(raw, &kind, &["mode", "value"], index)?;
            let mode = match raw.mode.as_deref() {
                None => TextMode::Exact,
                Some(text) => TextMode::parse(text).ok_or_else(|| {
                    SuiteError::usage_at(
                        index,
                        format!("unknown text mode {text:?}: use contains|exact|regex"),
                    )
                })?,
            };
            let value = raw
                .value
                .clone()
                .ok_or_else(|| SuiteError::usage_at(index, "`text` needs `value`"))?;
            let matcher = TextMatcher::parse(mode, value).map_err(|error| error.at_step(index))?;
            Assertion::Text { selector, matcher }
        }
        "state" => {
            reject_unused(raw, &kind, &["state", "expect"], index)?;
            let key = raw.state.as_deref().ok_or_else(|| {
                SuiteError::usage_at(
                    index,
                    "`state` needs `state` (enabled|checked|selected|visible|focused)",
                )
            })?;
            let key = StateKey::parse(key).ok_or_else(|| {
                SuiteError::usage_at(
                    index,
                    format!("unknown state {key:?}: use enabled|checked|selected|visible|focused"),
                )
            })?;
            let expect = raw.expect.ok_or_else(|| {
                SuiteError::usage_at(index, "`state` needs `expect` (true or false)")
            })?;
            Assertion::State {
                selector,
                key,
                expect,
            }
        }
        "bounds" => {
            reject_unused(raw, &kind, &["bounds"], index)?;
            let bounds = raw
                .bounds
                .as_ref()
                .ok_or_else(|| SuiteError::usage_at(index, "`bounds` needs `bounds`"))?;
            Assertion::Bounds {
                selector,
                expect: build_bounds(bounds, index)?,
            }
        }
        "coordinate" | "hit_test" => {
            reject_unused(raw, &kind, &["point"], index)?;
            let point = raw
                .point
                .as_ref()
                .ok_or_else(|| SuiteError::usage_at(index, format!("`{kind}` needs `point`")))?;
            let point = Point {
                x: point.x,
                y: point.y,
            };
            if kind == "coordinate" {
                Assertion::Coordinate { selector, point }
            } else {
                Assertion::HitTest { selector, point }
            }
        }
        other => {
            return Err(SuiteError::usage_at(
                index,
                format!(
                    "unknown assertion {other:?}: use exists|absent|text|state|bounds|coordinate|hit_test|report"
                ),
            ))
        }
    };
    Ok(assertion)
}

fn build_bounds(raw: &RawBounds, index: usize) -> Result<BoundsExpect, SuiteError> {
    if let Some(exact) = raw.exact.as_deref() {
        if raw.x.is_some()
            || raw.y.is_some()
            || raw.width.is_some()
            || raw.height.is_some()
            || raw.tolerance.is_some()
        {
            return Err(SuiteError::usage_at(
                index,
                "bounds `exact` cannot be combined with sides or tolerance",
            ));
        }
        let rect = Rect::parse(exact).ok_or_else(|| {
            SuiteError::usage_at(
                index,
                format!("bounds `exact` {exact:?} is not [x,y][x2,y2]"),
            )
        })?;
        return Ok(BoundsExpect::Exact(rect));
    }
    if raw.x.is_none() && raw.y.is_none() && raw.width.is_none() && raw.height.is_none() {
        return Err(SuiteError::usage_at(
            index,
            "bounds needs `exact` or at least one of x/y/width/height",
        ));
    }
    let tolerance = raw.tolerance.unwrap_or(0);
    if tolerance < 0 {
        return Err(SuiteError::usage_at(
            index,
            format!("bounds tolerance {tolerance} is negative"),
        ));
    }
    Ok(BoundsExpect::Sides {
        x: raw.x,
        y: raw.y,
        width: raw.width,
        height: raw.height,
        tolerance,
    })
}

fn build_action(raw: &RawStep, index: usize, action: &str) -> Result<Action, SuiteError> {
    if raw.timeout_ms.is_some() || raw.interval_ms.is_some() {
        return Err(SuiteError::usage_at(
            index,
            "an action step takes no `timeout_ms`/`interval_ms`",
        ));
    }
    let kind = action.to_ascii_lowercase().replace('-', "_");
    match kind.as_str() {
        "click" => {
            reject_unused(raw, &kind, &[], index)?;
            let selector = build_selector(raw.selector.as_ref(), index)?;
            if selector.is_empty() {
                return Err(SuiteError::usage_at(
                    index,
                    "`click` needs a selector to name the component",
                ));
            }
            Ok(Action::Click { selector })
        }
        "swipe" => {
            reject_unused(raw, &kind, &["from", "to", "duration_ms"], index)?;
            let from = raw
                .from
                .as_ref()
                .ok_or_else(|| SuiteError::usage_at(index, "`swipe` needs `from`"))?;
            let to = raw
                .to
                .as_ref()
                .ok_or_else(|| SuiteError::usage_at(index, "`swipe` needs `to`"))?;
            Ok(Action::Swipe {
                from: Point {
                    x: from.x,
                    y: from.y,
                },
                to: Point { x: to.x, y: to.y },
                duration: Duration::from_millis(raw.duration_ms.unwrap_or(300)),
            })
        }
        "key" => {
            reject_unused(raw, &kind, &["key"], index)?;
            let raw_key = raw
                .key
                .as_ref()
                .ok_or_else(|| SuiteError::usage_at(index, "`key` needs `key`"))?;
            let key = match raw_key {
                RawKey::Name(name) => KeyName::parse(name)
                    .ok_or_else(|| SuiteError::usage_at(index, format!("unknown key {name:?}")))?,
                RawKey::Code(code) => KeyName::Code(*code),
            };
            Ok(Action::Key { key })
        }
        other => Err(SuiteError::usage_at(
            index,
            format!("unknown action {other:?}: use click|swipe|key"),
        )),
    }
}
