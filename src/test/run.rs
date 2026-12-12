//! The test runner: assertions, input steps behind the run's single licence, and monkey suites.
//! Planning happens before the caller opens a device connection, so a refused step (input
//! without `--allow-input`, unknown action) costs zero device calls.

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
use super::input::{self, InputAction};
use super::license::{self, InputLicense, Limits};
use super::monkey::{self, MonkeyRun};
use super::plan::{self, StepAction};
use super::selector::{self, LayoutNode, Rect};
use super::{code, failure, scope};

/// Idle budget for one dump, one preflight and one monkey run.
pub(crate) const DUMP_IDLE: Duration = Duration::from_secs(60);

/// What the CLI passes down after it has opened a connection.
#[derive(Debug, Clone, Default)]
pub(crate) struct Options {
    pub(crate) json: bool,
    pub(crate) out: Option<PathBuf>,
    pub(crate) device: Option<String>,
    /// The run's one grant. Every input step and monkey suite needs it.
    pub(crate) allow_input: bool,
    pub(crate) max_ops: Option<u32>,
    pub(crate) max_duration_ms: Option<u64>,
}

/// One step that passed planning.
#[derive(Debug, Clone)]
pub(crate) struct PreparedStep {
    pub(crate) index: usize,
    pub(crate) action: StepAction,
    pub(crate) selector: SelectorSpec,
    pub(crate) point: Option<[i64; 2]>,
    pub(crate) timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedSuite<'a> {
    pub(crate) suite: &'a TestSuite,
    pub(crate) steps: Vec<PreparedStep>,
    pub(crate) monkey: Option<monkey::Plan>,
}

impl PreparedSuite<'_> {
    fn needs_input(&self) -> bool {
        self.monkey.is_some() || self.steps.iter().any(|step| step.action.is_input())
    }

    fn has_input_step(&self) -> bool {
        self.steps.iter().any(|step| step.action.is_input())
    }
}

/// Validate the declaration and the whole step list. This runs before the caller connects, so a
/// refused input step is guaranteed to have cost zero device calls.
pub(crate) fn prepare<'a>(
    config: &'a TestConfig,
    names: &[String],
    app_bundle: &str,
    allow_input: bool,
) -> Result<Vec<PreparedSuite<'a>>, Error> {
    config::validate(config, app_bundle)?;
    let selected = config::select(config, names)?;
    let mut prepared = Vec::with_capacity(selected.len());
    for suite in selected {
        if suite.kind == "monkey" {
            if !allow_input {
                return Err(license::not_granted_suite(&suite.name));
            }
            let monkey = monkey::from_suite(0, suite)?;
            prepared.push(PreparedSuite {
                suite,
                steps: Vec::new(),
                monkey: Some(monkey),
            });
            continue;
        }
        let actions = plan::check_all(&suite.steps)?;
        let mut steps = Vec::with_capacity(suite.steps.len());
        for (index, (step, action)) in suite.steps.iter().zip(actions).enumerate() {
            if action.is_input() && !allow_input {
                return Err(license::not_granted(index, action.as_str()));
            }
            let point = match &action {
                StepAction::Input(input) => input.primary_point(),
                _ => None,
            };
            steps.push(PreparedStep {
                index,
                action,
                selector: step.selector.clone().unwrap_or_default(),
                point,
                timeout_ms: step
                    .timeout_ms
                    .unwrap_or(super::config::DEFAULT_STEP_TIMEOUT_MS),
            });
        }
        prepared.push(PreparedSuite {
            suite,
            steps,
            monkey: None,
        });
    }
    Ok(prepared)
}

/// The dump/shell/pull operations the runner needs. Production wraps the device connection;
/// tests script the answers.
pub(crate) trait Source {
    fn dump(&mut self, remote: &str, local: &Path, idle: Duration) -> Result<UiDump, UiError>;
    fn shell(&mut self, argv: &[String], idle: Duration) -> Result<ShellRun, ShellError>;
    fn pull_dir(&mut self, remote: &str, local: &Path, idle: Duration) -> Result<u64, String>;
}

/// The real source: the same device paths the CLI already uses.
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

    fn pull_dir(&mut self, remote: &str, local: &Path, idle: Duration) -> Result<u64, String> {
        let report =
            crate::device::file_dir::pull_dir(self.conn, remote, local, false, idle, |_, _, _| {})
                .map_err(|error| error.to_string())?;
        Ok(report.files.len() as u64)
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
    pub(crate) input: Option<InputInfo>,
    pub(crate) license_seq: Option<u32>,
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

/// What one injection did. The text value never appears here — only its length.
#[derive(Debug, Clone)]
pub(crate) struct InputInfo {
    pub(crate) ops: u32,
    pub(crate) point: Vec<u64>,
    pub(crate) remote_exit: Option<i64>,
    pub(crate) text_chars: Option<u64>,
    pub(crate) sensitive: bool,
    pub(crate) window_id: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SuiteRun {
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) bundle: String,
    pub(crate) seed: Option<u64>,
    pub(crate) steps: u64,
    pub(crate) passed: u64,
    pub(crate) failed: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Stop {
    pub(crate) reason: String,
    pub(crate) at_step: Option<u64>,
}

/// A granted licence as the payload reports it (no device state, no secret material).
#[derive(Debug, Clone)]
pub(crate) struct LicenseInfo {
    pub(crate) task_id: String,
    pub(crate) ops_used: u32,
    pub(crate) max_ops: u32,
    pub(crate) sensitive_ops: u32,
}

impl LicenseInfo {
    fn of(license: &InputLicense) -> Self {
        Self {
            task_id: license.task_id().to_string(),
            ops_used: license.ops_used(),
            max_ops: license.max_ops(),
            sensitive_ops: license.sensitive_ops(),
        }
    }
}

/// The payload every consumer (envelope, schema test, skill sample) reads. One producer.
pub(crate) fn payload(
    task_id: &str,
    device: Option<&str>,
    license: Option<&LicenseInfo>,
    suites: &[SuiteRun],
    steps: &[StepRun],
    monkeys: &[MonkeyRun],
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
                "seed": suite.seed,
                "steps": suite.steps,
                "passed": suite.passed,
                "failed": suite.failed,
            })
        })
        .collect();
    let monkeys_json: Vec<Value> = monkeys
        .iter()
        .map(|run| {
            json!({
                "suite": run.suite,
                "bundle": run.bundle,
                "seed": run.seed,
                "count": run.count,
                "duration_s": run.duration_s,
                "interval_ms": run.interval_ms,
                "crashed": run.crashed,
                "faults_before": run.faults_before,
                "faults_after": run.faults_after,
                "report_dir": run.report_dir,
                "report_files": run.report_files,
                "fault_record": run.fault_record,
                "fault_reason": run.fault_reason,
                "elapsed_ms": run.elapsed_ms,
                "auto_stop": run.auto_stop,
            })
        })
        .collect();
    let license_json = license.map(|license| {
        json!({
            "granted": true,
            "task_id": license.task_id,
            "ops_used": license.ops_used,
            "max_ops": license.max_ops,
            "sensitive_ops": license.sensitive_ops,
        })
    });
    let passed = steps.iter().filter(|step| step.ok).count() as u64;
    let failed = steps.iter().filter(|step| !step.ok).count() as u64;
    json!({
        "task_id": task_id,
        "device": device,
        "license": license_json,
        "suites": suites_json,
        "steps": steps_json,
        "monkey": monkeys_json,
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
    let input = step.input.as_ref().map(|input| {
        json!({
            "ops": input.ops,
            "point": input.point,
            "remote_exit": input.remote_exit,
            "text_chars": input.text_chars,
            "sensitive": input.sensitive,
            "window_id": input.window_id,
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
        "input": input,
        "license_seq": step.license_seq.map(|seq| seq as u64),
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
    if prepared.iter().any(PreparedSuite::needs_input) && !options.allow_input {
        // Defence in depth: `prepare` already refused this, but no caller may reach a device
        // with an input step and no grant.
        let suite = prepared
            .iter()
            .find(|suite| suite.needs_input())
            .map(|suite| suite.suite.name.clone())
            .unwrap_or_default();
        return Err(license::not_granted_suite(&suite));
    }
    let base = options
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(&config.out_dir));
    let task = TaskDir::create(&base)?;
    let limits = limits_for(config, options);
    let mut license = if prepared.iter().any(PreparedSuite::needs_input) && options.allow_input {
        let bundle = prepared
            .iter()
            .find(|suite| suite.needs_input())
            .map(|suite| suite.suite.bundle.clone())
            .unwrap_or_default();
        Some(InputLicense::grant(task.id(), &bundle, limits, started))
    } else {
        None
    };

    let mut suites = Vec::with_capacity(prepared.len());
    let mut steps: Vec<StepRun> = Vec::new();
    let mut monkeys: Vec<MonkeyRun> = Vec::new();
    let mut stop = Stop {
        reason: "all_passed".to_string(),
        at_step: None,
    };
    let mut first_error: Option<Error> = None;

    'suites: for prepared_suite in prepared {
        let suite = prepared_suite.suite;
        let needs_focus = suite.require_foreground || prepared_suite.has_input_step();
        let scope = if needs_focus {
            match check_focus(source, &suite.bundle) {
                Ok(scope) => Some(scope),
                Err(error) => {
                    stop.reason = "scope".to_string();
                    first_error = Some(error);
                    break 'suites;
                }
            }
        } else {
            None
        };
        if let (Some(license), Some(scope)) = (license.as_mut(), scope.as_ref()) {
            if license.bundle() != suite.bundle {
                stop.reason = "scope".to_string();
                first_error = Some(scope_error(format!(
                    "suite {:?} targets {}, but this run's licence was granted for {}",
                    suite.name,
                    suite.bundle,
                    license.bundle()
                )));
                break 'suites;
            }
            license.set_window_id(scope.window_id);
        }

        let mut summary = SuiteRun {
            name: suite.name.clone(),
            kind: suite.kind.clone(),
            bundle: suite.bundle.clone(),
            seed: suite.seed,
            steps: prepared_suite.steps.len() as u64,
            ..SuiteRun::default()
        };

        if let Some(plan) = &prepared_suite.monkey {
            let Some(license) = license.as_mut() else {
                stop.reason = "license".to_string();
                first_error = Some(license::not_granted_suite(&suite.name));
                break 'suites;
            };
            match monkey::execute(
                plan,
                &suite.name,
                license,
                source,
                &task,
                limits.max_ops,
                Instant::now(),
            ) {
                Ok(run) => {
                    summary.passed = 1;
                    summary.steps = 1;
                    if run.crashed {
                        summary.passed = 0;
                        summary.failed = 1;
                        stop.reason = "crashed".to_string();
                        first_error = Some(Error::new(
                            code("TEST.MONKEY"),
                            format!(
                                "suite {:?}: a crash record for {} appeared during the run (seed {})",
                                suite.name, suite.bundle, run.seed
                            ),
                        ));
                    }
                    monkeys.push(run);
                    suites.push(summary);
                    if stop.reason == "crashed" {
                        break 'suites;
                    }
                }
                Err(error) => {
                    summary.failed = 1;
                    summary.steps = 1;
                    stop.reason = "monkey_failed".to_string();
                    first_error = Some(error);
                    suites.push(summary);
                    break 'suites;
                }
            }
            continue;
        }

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
            let outcome = run_step(&task, source, suite, step, scope.as_ref(), license.as_mut());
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

    let license_info = license.as_ref().map(LicenseInfo::of);
    let data = payload(
        task.id(),
        options.device.as_deref(),
        license_info.as_ref(),
        &suites,
        &steps,
        &monkeys,
        &stop,
    );
    let result = task.write_result(&data)?;
    let mut records: Vec<ArtifactRecord> = steps
        .iter()
        .flat_map(|step| step.artifacts.iter().cloned())
        .collect();
    records.extend(monkey_artifacts(&task));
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

fn limits_for(config: &TestConfig, options: &Options) -> Limits {
    let max_ops = options
        .max_ops
        .unwrap_or(config.input.max_ops)
        .min(config.input.max_ops);
    let max_duration_ms = options
        .max_duration_ms
        .unwrap_or(config.input.max_duration_ms)
        .min(config.input.max_duration_ms);
    Limits {
        max_ops,
        min_interval: Duration::from_millis(u64::from(config.input.min_interval_ms)),
        max_duration: Duration::from_millis(max_duration_ms),
    }
}

fn run_step(
    task: &TaskDir,
    source: &mut dyn Source,
    suite: &TestSuite,
    step: &PreparedStep,
    scope: Option<&Scope>,
    license: Option<&mut InputLicense>,
) -> Result<StepRun, Error> {
    match &step.action {
        StepAction::AssertVisible | StepAction::AssertNotVisible => {
            run_assert_step(task, source, suite, step)
        }
        StepAction::Input(action) => {
            let Some(license) = license else {
                return Err(license::not_granted(step.index, step.action.as_str()));
            };
            let Some(scope) = scope else {
                return Err(scope_error(format!(
                    "step {} needs input but no focused window was resolved",
                    step.index
                )));
            };
            run_input_step(task, source, suite, step, action, scope, license)
        }
    }
}

fn run_assert_step(
    task: &TaskDir,
    source: &mut dyn Source,
    suite: &TestSuite,
    step: &PreparedStep,
) -> Result<StepRun, Error> {
    let began = Instant::now();
    let (local, bytes) = dump_layout(task, source, suite, step)?;
    let nodes = selector::parse(&bytes)?;
    let artifact = task.record("layout", &local, &bytes);
    let mut evaluation = evaluate(&step.action, &step.selector, &nodes);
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
    Ok(StepRun {
        index: step.index,
        suite: suite.name.clone(),
        action: step.action.as_str().to_string(),
        ok: evaluation.ok,
        duration_ms: elapsed,
        selector: step.selector.clone(),
        matched: evaluation.chosen.as_ref().map(match_info),
        input: None,
        license_seq: None,
        artifacts: vec![artifact],
        error: evaluation.error,
    })
}

fn run_input_step(
    task: &TaskDir,
    source: &mut dyn Source,
    suite: &TestSuite,
    step: &PreparedStep,
    action: &InputAction,
    scope: &Scope,
    license: &mut InputLicense,
) -> Result<StepRun, Error> {
    let began = Instant::now();
    let mut artifacts = Vec::new();
    let mut matched = None;

    // A selector is resolved from the same dump the artifact keeps; a literal point skips it.
    let point = if action.needs_selector() {
        let (local, bytes) = dump_layout(task, source, suite, step)?;
        let nodes = selector::parse(&bytes)?;
        let chosen = selector::choose(&nodes, &step.selector)?.ok_or_else(|| {
            failure(format!(
                "selector {} matched none of {} nodes",
                step.selector.describe(),
                nodes.len()
            ))
        })?;
        matched = Some(match_info(&chosen));
        artifacts.push(task.record("layout", &local, &bytes));
        let rect = chosen.node.rect.ok_or_else(|| {
            failure(format!(
                "selector {} matched node {}, which has no bounds",
                step.selector.describe(),
                chosen.node.path
            ))
        })?;
        Some([(rect.x1 + rect.x2) / 2, (rect.y1 + rect.y2) / 2])
    } else {
        step.point
    };

    let outcome = input::execute(
        action,
        license,
        source,
        step.index,
        point,
        scope.rect,
        Instant::now(),
    )?;

    // Focus must still be the declared window after the injection; a stolen focus ends the run
    // as a recorded step failure (the artifacts above stay).
    let after = match check_focus(source, &suite.bundle) {
        Ok(after) => after,
        Err(error) => {
            return Ok(StepRun {
                index: step.index,
                suite: suite.name.clone(),
                action: step.action.as_str().to_string(),
                ok: false,
                duration_ms: began.elapsed().as_millis() as u64,
                selector: step.selector.clone(),
                matched,
                input: Some(input_info(&outcome, scope, point)),
                license_seq: Some(outcome.ops),
                artifacts,
                error: Some(("TEST.SCOPE".to_string(), error.to_string())),
            });
        }
    };
    if after.window_id != scope.window_id || after.pid != scope.pid {
        return Ok(StepRun {
            index: step.index,
            suite: suite.name.clone(),
            action: step.action.as_str().to_string(),
            ok: false,
            duration_ms: began.elapsed().as_millis() as u64,
            selector: step.selector.clone(),
            matched,
            input: Some(input_info(&outcome, scope, point)),
            license_seq: Some(outcome.ops),
            artifacts,
            error: Some((
                "TEST.SCOPE".to_string(),
                format!(
                    "focus moved from window {} (pid {}) to window {} (pid {}) after the injection",
                    scope.window_id, scope.pid, after.window_id, after.pid
                ),
            )),
        });
    }

    Ok(StepRun {
        index: step.index,
        suite: suite.name.clone(),
        action: step.action.as_str().to_string(),
        ok: true,
        duration_ms: began.elapsed().as_millis() as u64,
        selector: step.selector.clone(),
        matched,
        input: Some(input_info(&outcome, scope, point)),
        license_seq: Some(outcome.ops),
        artifacts,
        error: None,
    })
}

fn input_info(outcome: &input::InputOutcome, scope: &Scope, point: Option<[i64; 2]>) -> InputInfo {
    InputInfo {
        ops: outcome.ops,
        point: point
            .map(|point| vec![point[0] as u64, point[1] as u64])
            .unwrap_or_default(),
        remote_exit: outcome.remote_exit.map(i64::from),
        text_chars: outcome.text_chars,
        sensitive: outcome.sensitive,
        window_id: Some(u64::from(scope.window_id)),
    }
}

fn dump_layout(
    task: &TaskDir,
    source: &mut dyn Source,
    suite: &TestSuite,
    step: &PreparedStep,
) -> Result<(PathBuf, Vec<u8>), Error> {
    let remote = format!(
        "/data/local/tmp/hvolt-test-{}-{}-{}.json",
        std::process::id(),
        suite.name,
        step.index
    );
    let local = task.step_layout_path(step.index, step.action.as_str())?;
    let dump = source
        .dump(&remote, &local, DUMP_IDLE)
        .map_err(map_ui_error)?;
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
    Ok((local, bytes))
}

struct Evaluation {
    ok: bool,
    chosen: Option<selector::Chosen>,
    error: Option<(String, String)>,
}

/// `assert_visible` needs one matching node with drawable bounds; `assert_not_visible` needs no
/// match at all. An ambiguous selector is a failure for both.
fn evaluate(action: &StepAction, spec: &SelectorSpec, nodes: &[LayoutNode]) -> Evaluation {
    let yes = matches!(action, StepAction::AssertVisible);
    match selector::choose(nodes, spec) {
        Err(error) => Evaluation {
            ok: false,
            chosen: None,
            error: Some(("TEST.SELECTOR".to_string(), format!("{error}"))),
        },
        Ok(None) => {
            if yes {
                Evaluation {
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
                }
            } else {
                Evaluation {
                    ok: true,
                    chosen: None,
                    error: None,
                }
            }
        }
        Ok(Some(chosen)) => {
            if !yes {
                return Evaluation {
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
                };
            }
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
    }
}

fn match_info(chosen: &selector::Chosen) -> MatchInfo {
    MatchInfo {
        node_path: chosen.node.path.clone(),
        node_type: chosen.node.node_type.clone(),
        bounds: chosen.node.bounds.clone(),
        text: chosen.node.text.clone(),
        resource_id: chosen.node.resource_id.clone(),
        matches: chosen.matches as u64,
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

fn scope_error(message: impl Into<String>) -> Error {
    scope(message)
}

/// The focused window and its rectangle: `hidumper -s WindowManagerService -a -a`, then `ps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) window_id: u32,
    pub(crate) pid: u32,
    pub(crate) rect: Rect,
}

fn check_focus(source: &mut dyn Source, bundle: &str) -> Result<Scope, Error> {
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
    let window_id = parse_focus_window(&table)
        .ok_or_else(|| scope("hidumper printed no parseable `Focus window` line"))?;
    let (pid, rect) = parse_window(&table, window_id).ok_or_else(|| {
        scope(format!(
            "focus window {window_id} is not in the window table"
        ))
    })?;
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
    if !pid_line_has_bundle(&processes, pid, bundle) {
        return Err(scope(format!(
            "focus window {window_id} belongs to pid {pid}, whose command line does not name {bundle}"
        )));
    }
    Ok(Scope {
        window_id,
        pid,
        rect,
    })
}

pub(crate) fn parse_focus_window(table: &str) -> Option<u32> {
    table.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Focus window:")
            .and_then(|rest| rest.trim().parse().ok())
    })
}

/// Columns: `WindowName DisplayId Pid WinId Type Mode Flag ZOrd Orientation [x y w h] …`.
pub(crate) fn parse_window(table: &str, window: u32) -> Option<(u32, Rect)> {
    for line in table.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 4 {
            continue;
        }
        let (Ok(pid), Ok(win)) = (columns[2].parse::<u32>(), columns[3].parse::<u32>()) else {
            continue;
        };
        if win != window {
            continue;
        }
        let bracket = columns.iter().position(|column| column.starts_with('['))?;
        let numbers: Vec<i64> = columns[bracket..]
            .iter()
            .filter_map(|column| {
                column
                    .trim_matches(|c: char| !c.is_ascii_digit() && c != '-')
                    .parse()
                    .ok()
            })
            .collect();
        if numbers.len() < 4 {
            return None;
        }
        let (x, y, w, h) = (numbers[0], numbers[1], numbers[2], numbers[3]);
        return Some((
            pid,
            Rect {
                x1: x,
                y1: y,
                x2: x + w,
                y2: y + h,
            },
        ));
    }
    None
}

#[cfg(test)]
pub(crate) fn parse_window_pid(table: &str, window: u32) -> Option<u32> {
    parse_window(table, window).map(|(pid, _)| pid)
}

pub(crate) fn pid_line_has_bundle(processes: &str, pid: u32, bundle: &str) -> bool {
    processes.lines().any(|line| {
        let mut columns = line.split_whitespace();
        matches!(columns.next().and_then(|value| value.parse::<u32>().ok()), Some(found) if found == pid)
            && line.contains(bundle)
    })
}

/// Files a pulled monkey report left behind, recorded as artifacts.
fn monkey_artifacts(task: &TaskDir) -> Vec<ArtifactRecord> {
    let root = match task.root().join("monkey") {
        path if path.is_dir() => path,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    collect_files(&root, &mut out);
    out.into_iter()
        .filter_map(|path| {
            let bytes = std::fs::read(&path).ok()?;
            Some(task.record("monkey-report", &path, &bytes))
        })
        .collect()
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The skill payload sample: the same `payload` producer a real run uses, fed with a synthetic
/// run so a renamed field fails the schema test instead of drifting from a hand-written copy.
#[cfg(test)]
pub(crate) fn sample_payload() -> Value {
    let license = LicenseInfo {
        task_id: "t20261209T110000-4242".to_string(),
        ops_used: 2,
        max_ops: 200,
        sensitive_ops: 1,
    };
    let suites = vec![
        SuiteRun {
            name: "login".to_string(),
            kind: "ui".to_string(),
            bundle: "com.example.demo".to_string(),
            seed: None,
            steps: 3,
            passed: 3,
            failed: 0,
        },
        SuiteRun {
            name: "stability".to_string(),
            kind: "monkey".to_string(),
            bundle: "com.example.demo".to_string(),
            seed: Some(20261209),
            steps: 1,
            passed: 1,
            failed: 0,
        },
    ];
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
            input: None,
            license_seq: None,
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
            action: "click".to_string(),
            ok: true,
            duration_ms: 120,
            selector: SelectorSpec {
                text: Some("Log in".to_string()),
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
            input: Some(InputInfo {
                ops: 1,
                point: vec![360, 940],
                remote_exit: Some(0),
                text_chars: None,
                sensitive: false,
                window_id: Some(11),
            }),
            license_seq: Some(1),
            artifacts: vec![ArtifactRecord {
                kind: "layout".to_string(),
                path: "steps/01-click/layout.json".to_string(),
                bytes: 4096,
                sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9"
                    .to_string(),
            }],
            error: None,
        },
        StepRun {
            index: 2,
            suite: "login".to_string(),
            action: "input_text".to_string(),
            ok: true,
            duration_ms: 140,
            selector: SelectorSpec {
                resource_id: Some("user_field".to_string()),
                ..SelectorSpec::default()
            },
            matched: Some(MatchInfo {
                node_path: "0.2".to_string(),
                node_type: Some("TextInput".to_string()),
                bounds: Some("[40,300][1000,380]".to_string()),
                text: None,
                resource_id: Some("user_field".to_string()),
                matches: 1,
            }),
            input: Some(InputInfo {
                ops: 2,
                point: vec![520, 340],
                remote_exit: Some(0),
                text_chars: Some(11),
                sensitive: true,
                window_id: Some(11),
            }),
            license_seq: Some(2),
            artifacts: vec![ArtifactRecord {
                kind: "layout".to_string(),
                path: "steps/02-input_text/layout.json".to_string(),
                bytes: 4096,
                sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9"
                    .to_string(),
            }],
            error: None,
        },
    ];
    let monkeys = vec![MonkeyRun {
        suite: "stability".to_string(),
        bundle: "com.example.demo".to_string(),
        seed: 20261209,
        count: Some(100),
        duration_s: None,
        interval_ms: 1500,
        crashed: false,
        faults_before: 0,
        faults_after: 0,
        report_dir: Some("/data/local/tmp/wukong/report".to_string()),
        report_files: 4,
        fault_record: None,
        fault_reason: None,
        elapsed_ms: 60_000,
        auto_stop: "not_needed".to_string(),
    }];
    let stop = Stop {
        reason: "all_passed".to_string(),
        at_step: None,
    };
    payload(
        "t20261209T110000-4242",
        Some("3DK0124929000096"),
        Some(&license),
        &suites,
        &steps,
        &monkeys,
        &stop,
    )
}
