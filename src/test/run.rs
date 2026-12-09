//! The read-only runner: one layout dump per step, one selector assertion on those bytes, and
//! the artifacts sealed at the end. No input path exists here, by construction.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellError, ShellRun};
use crate::device::ui::{self, UiDump, UiError};
use crate::support::result::{Artifact, Envelope, Error};

use super::artifacts::{ArtifactRecord, TaskDir};
use super::config;
use super::config::{SelectorSpec, TestConfig, TestSuite};
use super::plan::{self, Action};
use super::selector::{self, LayoutNode};
use super::{code, failure, scope};

/// Idle budget for one dump and for the optional hidumper preflight.
pub(crate) const DUMP_IDLE: Duration = Duration::from_secs(60);

/// What the CLI passes down after it has opened a connection.
#[derive(Debug, Clone, Default)]
pub(crate) struct Options {
    pub(crate) json: bool,
    pub(crate) out: Option<PathBuf>,
    pub(crate) device: Option<String>,
}

/// One step that passed planning: read-only, selector-valid.
#[derive(Debug, Clone)]
pub(crate) struct PreparedStep {
    pub(crate) index: usize,
    pub(crate) action: Action,
    pub(crate) selector: SelectorSpec,
    pub(crate) timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedSuite<'a> {
    pub(crate) suite: &'a TestSuite,
    pub(crate) steps: Vec<PreparedStep>,
}

/// Validate the declaration and the whole step list. This runs before the caller connects, so a
/// refused injection step is guaranteed to have cost zero device calls.
pub(crate) fn prepare<'a>(
    config: &'a TestConfig,
    names: &[String],
    app_bundle: &str,
) -> Result<Vec<PreparedSuite<'a>>, Error> {
    config::validate(config, app_bundle)?;
    let selected = config::select(config, names)?;
    let mut prepared = Vec::with_capacity(selected.len());
    for suite in selected {
        if suite.kind != "ui" {
            return Err(Error::new(
                code("TEST.STEP.UNSUPPORTED"),
                format!(
                    "suite {:?}: kind `{}` is not implemented in this build (only `ui`)",
                    suite.name, suite.kind
                ),
            ));
        }
        let actions = plan::check_all(&suite.steps)?;
        let mut steps = Vec::with_capacity(suite.steps.len());
        for (index, (step, action)) in suite.steps.iter().zip(actions).enumerate() {
            steps.push(PreparedStep {
                index,
                action,
                selector: step.selector.clone().unwrap_or_default(),
                timeout_ms: step
                    .timeout_ms
                    .unwrap_or(super::config::DEFAULT_STEP_TIMEOUT_MS),
            });
        }
        prepared.push(PreparedSuite { suite, steps });
    }
    Ok(prepared)
}

/// The dump/shell operations the runner needs. Production implementation wraps the device
/// connection; tests feed synthesized bytes without a device.
pub(crate) trait Source {
    fn dump(&mut self, remote: &str, local: &Path, idle: Duration) -> Result<UiDump, UiError>;
    fn shell(&mut self, argv: &[String], idle: Duration) -> Result<ShellRun, ShellError>;
}

/// The real source: the same `device ui dump` pipeline the CLI already uses.
pub(crate) struct ConnSource<'a> {
    pub(crate) conn: &'a mut HdcConn,
}

impl Source for ConnSource<'_> {
    fn dump(&mut self, remote: &str, local: &Path, idle: Duration) -> Result<UiDump, UiError> {
        ui::dump(self.conn, remote, local, idle)
    }

    fn shell(&mut self, argv: &[String], idle: Duration) -> Result<ShellRun, ShellError> {
        shell::run_argv(
            self.conn,
            argv,
            idle,
            &std::sync::atomic::AtomicBool::new(false),
        )
    }
}

/// One executed step, as it appears in `data.steps[]`.
#[derive(Debug, Clone)]
pub(crate) struct StepRun {
    pub(crate) index: usize,
    pub(crate) suite: String,
    pub(crate) action: String,
    pub(crate) ok: bool,
    pub(crate) duration_ms: u64,
    pub(crate) selector: SelectorSpec,
    pub(crate) matched: Option<MatchInfo>,
    pub(crate) artifacts: Vec<ArtifactRecord>,
    pub(crate) error: Option<(String, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct MatchInfo {
    pub(crate) node_path: String,
    pub(crate) node_type: Option<String>,
    pub(crate) bounds: Option<String>,
    pub(crate) text: Option<String>,
    pub(crate) resource_id: Option<String>,
    pub(crate) matches: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SuiteRun {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) bundle: String,
    pub(crate) steps: u64,
    pub(crate) passed: u64,
    pub(crate) failed: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Stop {
    pub(crate) reason: String,
    pub(crate) at_step: Option<u64>,
}

/// The payload every consumer (envelope, schema test, skill sample) reads. One producer.
pub(crate) fn payload(
    task_id: &str,
    device: Option<&str>,
    suites: &[SuiteRun],
    steps: &[StepRun],
    stop: &Stop,
) -> Value {
    let steps_json: Vec<Value> = steps.iter().map(step_json).collect();
    let suites_json: Vec<Value> = suites
        .iter()
        .map(|suite| {
            json!({
                "name": suite.name,
                "kind": suite.kind,
                "bundle": suite.bundle,
                "steps": suite.steps,
                "passed": suite.passed,
                "failed": suite.failed,
            })
        })
        .collect();
    let passed = steps.iter().filter(|step| step.ok).count() as u64;
    let failed = steps.iter().filter(|step| !step.ok).count() as u64;
    json!({
        "task_id": task_id,
        "device": device,
        "suites": suites_json,
        "steps": steps_json,
        "counts": {
            "steps": steps.len() as u64,
            "passed": passed,
            "failed": failed,
        },
        "stop": {
            "reason": stop.reason,
            "at_step": stop.at_step,
        },
    })
}

fn step_json(step: &StepRun) -> Value {
    let selector = json!({
        "resource_id": step.selector.resource_id,
        "text": step.selector.text,
        "text_contains": step.selector.text_contains,
        "node_type": step.selector.node_type,
        "index": step.selector.index.map(|index| index as u64),
    });
    let matched = step.matched.as_ref().map(|matched| {
        json!({
            "node_path": matched.node_path,
            "node_type": matched.node_type,
            "bounds": matched.bounds,
            "text": matched.text,
            "resource_id": matched.resource_id,
            "matches": matched.matches,
        })
    });
    let artifacts: Vec<Value> = step
        .artifacts
        .iter()
        .map(|artifact| {
            json!({
                "kind": artifact.kind,
                "path": artifact.path,
                "bytes": artifact.bytes,
                "sha256": artifact.sha256,
            })
        })
        .collect();
    let error = step
        .error
        .as_ref()
        .map(|(code, message)| json!({ "code": code, "message": message }));
    json!({
        "index": step.index as u64,
        "suite": step.suite,
        "action": step.action,
        "ok": step.ok,
        "duration_ms": step.duration_ms,
        "selector": selector,
        "match": matched,
        "artifacts": artifacts,
        "error": error,
    })
}

/// Run the prepared suites. Every device answer, every artifact and every refusal lands in the
/// payload; the returned error is the first terminal failure (already in `data.stop`).
pub(crate) fn execute(
    prepared: &[PreparedSuite<'_>],
    source: &mut dyn Source,
    options: &Options,
    config: &TestConfig,
) -> Result<(), Error> {
    let started = Instant::now();
    let base = options
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(&config.out_dir));
    let task = TaskDir::create(&base)?;
    let mut suites = Vec::with_capacity(prepared.len());
    let mut steps: Vec<StepRun> = Vec::new();
    let mut stop = Stop {
        reason: "all_passed".to_string(),
        at_step: None,
    };
    let mut first_error: Option<Error> = None;

    'suites: for prepared_suite in prepared {
        let suite = prepared_suite.suite;
        if suite.require_foreground {
            if let Err(error) = check_foreground(source, &suite.bundle) {
                stop.reason = "scope".to_string();
                first_error = Some(error);
                break 'suites;
            }
        }
        let mut summary = SuiteRun {
            name: suite.name.clone(),
            kind: suite.kind.clone(),
            bundle: suite.bundle.clone(),
            steps: prepared_suite.steps.len() as u64,
            ..SuiteRun::default()
        };
        for step in &prepared_suite.steps {
            if started.elapsed().as_millis() as u64 > config.timeout_ms {
                stop.reason = "timeout".to_string();
                stop.at_step = Some(step.index as u64);
                first_error = Some(Error::new(
                    code("TEST"),
                    format!(
                        "run exceeded [test].timeout_ms={} before step {}",
                        config.timeout_ms, step.index
                    ),
                ));
                break 'suites;
            }
            let outcome = run_step(&task, source, suite, step);
            let run = outcome?;
            if !options.json {
                print_step(&run);
            }
            if run.ok {
                summary.passed += 1;
            } else {
                summary.failed += 1;
                if first_error.is_none() {
                    let (code_text, message) = run
                        .error
                        .clone()
                        .unwrap_or_else(|| ("TEST".to_string(), "step failed".to_string()));
                    first_error = Some(Error::new(code(&code_text), message));
                }
            }
            let stop_now =
                !run.ok && (suite.fail_fast || summary.failed >= u64::from(suite.max_failures));
            steps.push(run);
            if stop_now {
                stop.reason = if suite.fail_fast {
                    "step_failed".to_string()
                } else {
                    "max_failures".to_string()
                };
                stop.at_step = Some(step.index as u64);
                suites.push(summary);
                break 'suites;
            }
        }
        suites.push(summary);
    }

    let data = payload(task.id(), options.device.as_deref(), &suites, &steps, &stop);
    let result = task.write_result(&data)?;
    let mut records: Vec<ArtifactRecord> = steps
        .iter()
        .flat_map(|step| step.artifacts.iter().cloned())
        .collect();
    records.push(result);
    task.write_manifest(task.id(), &records)?;

    let mut envelope = Envelope::new("test")
        .with_duration_ms(started.elapsed().as_millis() as u64)
        .with_data(data);
    for record in &records {
        envelope = envelope.with_artifact(Artifact::new(record.path.clone(), record.bytes));
    }

    match first_error {
        Some(error) => {
            let envelope = envelope.fail(error.clone());
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).expect("envelope serialises")
                );
            } else {
                println!(
                    "test: {} suite(s), {} step(s), {} failed — artifacts in {}",
                    suites.len(),
                    steps.len(),
                    steps.iter().filter(|step| !step.ok).count(),
                    task.root().display()
                );
            }
            Err(error)
        }
        None => {
            if options.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).expect("envelope serialises")
                );
            } else {
                println!(
                    "test: {} suite(s), {} step(s), all passed — artifacts in {}",
                    suites.len(),
                    steps.len(),
                    task.root().display()
                );
            }
            Ok(())
        }
    }
}

fn run_step(
    task: &TaskDir,
    source: &mut dyn Source,
    suite: &TestSuite,
    step: &PreparedStep,
) -> Result<StepRun, Error> {
    let began = Instant::now();
    let remote = format!(
        "/data/local/tmp/hvt-test-{}-{}-{}.json",
        std::process::id(),
        suite.name,
        step.index
    );
    let local = task.step_layout_path(step.index, step.action.as_str())?;
    let dump = source
        .dump(&remote, &local, DUMP_IDLE)
        .map_err(map_ui_error)?;

    // The artifact is the very buffer the assertion is about to parse: read it back, and hold
    // the record to the same size/digest the transfer reported.
    let bytes = std::fs::read(&local)
        .map_err(|error| Error::new(code("IO"), format!("read {}: {error}", local.display())))?;
    if bytes.len() as u64 != dump.bytes {
        return Err(failure(format!(
            "artifact {} is {} bytes, the transfer reported {}",
            local.display(),
            bytes.len(),
            dump.bytes
        )));
    }
    let digest = super::artifacts::sha256_hex(&bytes);
    if digest != dump.sha256 {
        return Err(failure(format!(
            "artifact {} digest {digest} differs from the transfer's {}",
            local.display(),
            dump.sha256
        )));
    }
    let nodes = selector::parse(&bytes)?;
    let artifact = task.record("layout", &local, &bytes);
    let mut evaluation = evaluate(step.action, &step.selector, &nodes);
    let elapsed = began.elapsed().as_millis() as u64;
    if elapsed > step.timeout_ms {
        evaluation = Evaluation {
            ok: false,
            chosen: evaluation.chosen,
            error: Some((
                "TEST".to_string(),
                format!(
                    "step exceeded timeout_ms={} (took {elapsed} ms)",
                    step.timeout_ms
                ),
            )),
        };
    }
    let matched = evaluation.chosen.as_ref().map(|chosen| MatchInfo {
        node_path: chosen.node.path.clone(),
        node_type: chosen.node.node_type.clone(),
        bounds: chosen.node.bounds.clone(),
        text: chosen.node.text.clone(),
        resource_id: chosen.node.resource_id.clone(),
        matches: chosen.matches as u64,
    });

    Ok(StepRun {
        index: step.index,
        suite: suite.name.clone(),
        action: step.action.as_str().to_string(),
        ok: evaluation.ok,
        duration_ms: elapsed,
        selector: step.selector.clone(),
        matched,
        artifacts: vec![artifact],
        error: evaluation.error,
    })
}

struct Evaluation {
    ok: bool,
    chosen: Option<selector::Chosen>,
    error: Option<(String, String)>,
}

/// The assertion itself: `assert_visible` needs one matching node with drawable bounds;
/// `assert_not_visible` needs no match at all. An ambiguous selector is a failure for both,
/// because "the first one" is exactly the kind of guess this project refuses.
fn evaluate(action: Action, spec: &SelectorSpec, nodes: &[LayoutNode]) -> Evaluation {
    match selector::choose(nodes, spec) {
        Err(error) => Evaluation {
            ok: false,
            chosen: None,
            error: Some(("TEST.SELECTOR".to_string(), format!("{error}"))),
        },
        Ok(None) => match action {
            Action::AssertVisible => Evaluation {
                ok: false,
                chosen: None,
                error: Some((
                    "TEST.SELECTOR.NOT_FOUND".to_string(),
                    format!(
                        "selector {} matched none of {} nodes",
                        spec.describe(),
                        nodes.len()
                    ),
                )),
            },
            Action::AssertNotVisible => Evaluation {
                ok: true,
                chosen: None,
                error: None,
            },
        },
        Ok(Some(chosen)) => match action {
            Action::AssertVisible => {
                let drawable = chosen.node.rect.is_some_and(|rect| rect.area() > 0);
                if drawable {
                    Evaluation {
                        ok: true,
                        chosen: Some(chosen),
                        error: None,
                    }
                } else {
                    let path = chosen.node.path.clone();
                    Evaluation {
                        ok: false,
                        chosen: Some(chosen),
                        error: Some((
                            "TEST.SELECTOR.NOT_FOUND".to_string(),
                            format!(
                                "selector {} matched node {path}, which has no drawable bounds",
                                spec.describe()
                            ),
                        )),
                    }
                }
            }
            Action::AssertNotVisible => Evaluation {
                ok: false,
                error: Some((
                    "TEST.STEP.FAILED".to_string(),
                    format!(
                        "selector {} matched {} node(s); expected none (first at {})",
                        spec.describe(),
                        chosen.matches,
                        chosen.node.path
                    ),
                )),
                chosen: Some(chosen),
            },
        },
    }
}

fn print_step(step: &StepRun) {
    let mark = if step.ok { "✓" } else { "✗" };
    let matched = step
        .matched
        .as_ref()
        .map(|matched| format!(" at {}", matched.node_path))
        .unwrap_or_default();
    println!(
        "  {mark} {index} {suite}/{action}{matched} ({ms} ms)",
        index = step.index,
        suite = step.suite,
        action = step.action,
        ms = step.duration_ms
    );
    if let Some((code, message)) = &step.error {
        println!("      {code}: {message}");
    }
}

fn map_ui_error(error: UiError) -> Error {
    match error {
        UiError::Permission(text) => Error::new(code("DEVICE.PERMISSION"), text),
        UiError::Transport(text) => Error::new(code("DEVICE.TRANSPORT"), text),
        UiError::Io(text) => Error::new(code("IO"), text),
        UiError::Remote(text) | UiError::Protocol(text) => failure(text),
    }
}

/// The opt-in preflight: read-only hidumper + ps, never a launch.
fn check_foreground(source: &mut dyn Source, bundle: &str) -> Result<(), Error> {
    let dump = source
        .shell(
            &[
                "hidumper".to_string(),
                "-s".to_string(),
                "WindowManagerService".to_string(),
                "-a".to_string(),
                "-a".to_string(),
            ],
            DUMP_IDLE,
        )
        .map_err(|error| Error::new(code("DEVICE.TRANSPORT"), format!("hidumper: {error}")))?;
    let table = String::from_utf8_lossy(&dump.output);
    let focus = parse_focus_window(&table)
        .ok_or_else(|| scope("hidumper printed no parseable `Focus window` line"))?;
    let pid = parse_window_pid(&table, focus)
        .ok_or_else(|| scope(format!("focus window {focus} is not in the window table")))?;
    let ps = source
        .shell(
            &[
                "ps".to_string(),
                "-A".to_string(),
                "-o".to_string(),
                "pid,args".to_string(),
            ],
            DUMP_IDLE,
        )
        .map_err(|error| Error::new(code("DEVICE.TRANSPORT"), format!("ps: {error}")))?;
    let processes = String::from_utf8_lossy(&ps.output);
    if pid_line_has_bundle(&processes, pid, bundle) {
        Ok(())
    } else {
        Err(scope(format!(
            "focus window {focus} belongs to pid {pid}, whose command line does not name {bundle}"
        )))
    }
}

pub(crate) fn parse_focus_window(table: &str) -> Option<u32> {
    table.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Focus window:")
            .and_then(|rest| rest.trim().parse().ok())
    })
}

/// Columns: `WindowName DisplayId Pid WinId Type Mode Flag ZOrd Orientation [x y w h]`.
pub(crate) fn parse_window_pid(table: &str, window: u32) -> Option<u32> {
    for line in table.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 4 {
            continue;
        }
        let (Ok(pid), Ok(win)) = (columns[2].parse::<u32>(), columns[3].parse::<u32>()) else {
            continue;
        };
        if win == window {
            return Some(pid);
        }
    }
    None
}

pub(crate) fn pid_line_has_bundle(processes: &str, pid: u32, bundle: &str) -> bool {
    processes.lines().any(|line| {
        let mut columns = line.split_whitespace();
        matches!(columns.next().and_then(|value| value.parse::<u32>().ok()), Some(found) if found == pid)
            && line.contains(bundle)
    })
}

/// The synthetic run the skill payload sample is built from. Same `payload` producer as a real
/// run; only the inputs are invented.
#[cfg(test)]
pub(crate) fn sample_payload() -> Value {
    let suites = vec![SuiteRun {
        name: "login".to_string(),
        kind: "ui".to_string(),
        bundle: "com.example.demo".to_string(),
        steps: 2,
        passed: 1,
        failed: 1,
    }];
    let steps = vec![
        StepRun {
            index: 0,
            suite: "login".to_string(),
            action: "assert_visible".to_string(),
            ok: true,
            duration_ms: 42,
            selector: SelectorSpec {
                resource_id: Some("login_button".to_string()),
                ..SelectorSpec::default()
            },
            matched: Some(MatchInfo {
                node_path: "0.1.2".to_string(),
                node_type: Some("Button".to_string()),
                bounds: Some("[40,900][680,980]".to_string()),
                text: Some("Log in".to_string()),
                resource_id: Some("login_button".to_string()),
                matches: 1,
            }),
            artifacts: vec![ArtifactRecord {
                kind: "layout".to_string(),
                path: "steps/00-assert_visible/layout.json".to_string(),
                bytes: 4096,
                sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9"
                    .to_string(),
            }],
            error: None,
        },
        StepRun {
            index: 1,
            suite: "login".to_string(),
            action: "assert_visible".to_string(),
            ok: false,
            duration_ms: 17,
            selector: SelectorSpec {
                text: Some("Welcome".to_string()),
                ..SelectorSpec::default()
            },
            matched: None,
            artifacts: vec![ArtifactRecord {
                kind: "layout".to_string(),
                path: "steps/01-assert_visible/layout.json".to_string(),
                bytes: 4096,
                sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9"
                    .to_string(),
            }],
            error: Some((
                "TEST.SELECTOR.NOT_FOUND".to_string(),
                "selector text=\"Welcome\" matched none of 141 nodes".to_string(),
            )),
        },
    ];
    let stop = Stop {
        reason: "step_failed".to_string(),
        at_step: Some(1),
    };
    payload(
        "t20261209T110000-4242",
        Some("3DK0124929000096"),
        &suites,
        &steps,
        &stop,
    )
}
