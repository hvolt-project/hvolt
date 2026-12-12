//! `wukong exec`: the bounded monkey run — the argv, the argument rules and the injection licence.
//!
//! Grammar source: `ostest_wukong/shell_command/src/wukong_shell_command.cpp` (the command map:
//! `help`, `-v/--version`, `exec`, `special`, `focus`, `appinfo`) and
//! `ostest_wukong/test_flow/src/random_test_flow.cpp` (the option string the `exec` flow parses:
//! `"a:b:c:d:e:E:hIBi:k:p:s:t:T:H:m:S:C:r:Y:y:U:x:"`). The leaves this client builds are the four
//! the monkey run needs:
//!
//! ```text
//! wukong exec -b <bundle> [-s <seed>] (-c <count> | -T <minutes>) -i <interval-ms> [-I] [-B]
//! ```
//!
//! The rules are the ones the device itself enforces, checked here before any device call:
//!
//! - `-c` and `-T` are mutually exclusive (`CheckArgumentOptionOfc`/`OfT` answer
//!   `PARAM_COUNT_TIME_ERROR` when both are given) and one of them is required;
//! - `-i` must be integer digits (`SetRunningParam` regex `[0-9]+`);
//! - `-B` implies `-I` (`SetRunningIndicator` sets both screenshot flags).
//!
//! Two device facts shape the verdict: `wukong`'s `main` prints `exit main` and returns 0 for
//! every path (including a bad argument list, whose only evidence is the help text), and a
//! non-developer device answers `Not a development mode state, please check device mode.`
//!
//! **Injection licence.** `monkey::plan` takes no connection at all, so the refusal path cannot
//! reach a device by construction, and [`execute`] demands a [`InjectionGrant`] that only
//! [`InjectionGrant::from_flag`] mints from an explicit caller switch. Nothing here can mint one
//! from a default, from the config, or from the device's answer.

use std::time::Duration;

use crate::device::app_lifecycle::check_name;
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// `/data/local/tmp/wukong/report`: where the device writes the run's report
/// (`REPORT_PATH` in `wukong_define.h`; the same directory the UI test runner pulls).
pub(crate) const REPORT_DIR: &str = "/data/local/tmp/wukong/report";

/// The bounded run the caller asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MonkeySpec {
    pub bundle: String,
    /// `-s <seed>`: a recorded seed makes the run replayable.
    pub seed: Option<u32>,
    /// `-c <count>`: the iteration bound.
    pub iterations: Option<u32>,
    /// `-T <minutes>`: the time bound, expressed here in seconds and rounded up to minutes.
    pub duration_s: Option<u64>,
    /// `-i <interval-ms>`.
    pub interval_ms: u32,
    /// `-I`: capture a screenshot per event.
    pub screenshots: bool,
    /// `-B`: black/white screen detection (implies `-I` on the device).
    pub bw_check: bool,
}

/// A validated run: the exact argv the device will see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MonkeyPlan {
    pub bundle: String,
    pub seed: Option<u32>,
    pub iterations: Option<u32>,
    pub duration_s: Option<u64>,
    pub interval_ms: u32,
    pub screenshots: bool,
    pub bw_check: bool,
}

impl MonkeyPlan {
    pub(crate) fn argv(&self) -> Vec<String> {
        let mut argv: Vec<String> = vec!["wukong".to_string(), "exec".to_string()];
        argv.push("-b".to_string());
        argv.push(self.bundle.clone());
        if let Some(seed) = self.seed {
            argv.push("-s".to_string());
            argv.push(seed.to_string());
        }
        if let Some(iterations) = self.iterations {
            argv.push("-c".to_string());
            argv.push(iterations.to_string());
        } else if let Some(seconds) = self.duration_s {
            argv.push("-T".to_string());
            argv.push(monkey_minutes(seconds).to_string());
        }
        argv.push("-i".to_string());
        argv.push(self.interval_ms.to_string());
        if self.screenshots {
            argv.push("-I".to_string());
        }
        if self.bw_check {
            argv.push("-B".to_string());
        }
        argv
    }

    /// What one run produced.
    pub(crate) fn report_dir(&self) -> &'static str {
        REPORT_DIR
    }
}

/// `-T` takes minutes; a short bound still runs once, so seconds round up.
pub(crate) fn monkey_minutes(seconds: u64) -> u64 {
    seconds.div_ceil(60).max(1)
}

/// The most iterations one run may ask for. `wukong` itself has no cap; the plan does, so a typo
/// cannot turn into an unbounded run on a shared device.
pub(crate) const MAX_ITERATIONS: u32 = 200_000;
/// The longest time bound one run may ask for, in seconds.
pub(crate) const MAX_DURATION_S: u64 = 3_600;

#[derive(Debug)]
pub(crate) enum MonkeyError {
    Usage(String),
    /// The caller did not grant this run the right to inject input.
    Refused(String),
    Transport(String),
    Remote(String),
    Permission(String),
}

impl std::fmt::Display for MonkeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MonkeyError::Usage(text)
            | MonkeyError::Refused(text)
            | MonkeyError::Transport(text)
            | MonkeyError::Remote(text)
            | MonkeyError::Permission(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for MonkeyError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => MonkeyError::Transport(error.to_string()),
            _ => MonkeyError::Remote(error.to_string()),
        }
    }
}

/// The right to inject input for one run. Minted only from an explicit caller switch.
#[derive(Debug)]
pub(crate) struct InjectionGrant {
    _private: (),
}

impl InjectionGrant {
    /// `allow_input` is the caller's own flag (`hvolt device monkey --allow-input`). A config file
    /// or a device answer can never supply it.
    pub(crate) fn from_flag(allow_input: bool) -> Option<Self> {
        allow_input.then_some(Self { _private: () })
    }
}

/// One finished run: the exact argv and the device's own text.
#[derive(Debug, Clone)]
pub(crate) struct MonkeyRun {
    pub bundle: String,
    pub argv: Vec<String>,
    pub output: String,
    pub report_dir: String,
}

/// Validate the run and require the licence. **This function takes no connection**: a refused
/// plan cannot touch a device because it has no channel to touch.
pub(crate) fn plan(
    spec: &MonkeySpec,
    grant: Option<&InjectionGrant>,
) -> Result<MonkeyPlan, MonkeyError> {
    if grant.is_none() {
        return Err(MonkeyError::Refused(
            "wukong exec injects input; pass --allow-input to grant this one run".to_string(),
        ));
    }
    check_name("bundle", &spec.bundle).map_err(|error| MonkeyError::Usage(error.to_string()))?;
    match (spec.iterations, spec.duration_s) {
        (Some(_), Some(_)) => {
            return Err(MonkeyError::Usage(
                "wukong exec: -c <count> and -T <minutes> are mutually exclusive; give one"
                    .to_string(),
            ));
        }
        (None, None) => {
            return Err(MonkeyError::Usage(
                "wukong exec needs a bound: -c <count> or -T <seconds>".to_string(),
            ));
        }
        _ => {}
    }
    if let Some(iterations) = spec.iterations {
        if iterations == 0 || iterations > MAX_ITERATIONS {
            return Err(MonkeyError::Usage(format!(
                "wukong exec -c is 1..={MAX_ITERATIONS} (got {iterations})"
            )));
        }
    }
    if let Some(seconds) = spec.duration_s {
        if seconds == 0 || seconds > MAX_DURATION_S {
            return Err(MonkeyError::Usage(format!(
                "wukong exec -T is 1..={MAX_DURATION_S} seconds (got {seconds})"
            )));
        }
    }
    if spec.interval_ms == 0 || spec.interval_ms > 60_000 {
        return Err(MonkeyError::Usage(format!(
            "wukong exec -i is 1..=60000 ms (got {})",
            spec.interval_ms
        )));
    }
    Ok(MonkeyPlan {
        bundle: spec.bundle.clone(),
        seed: spec.seed,
        iterations: spec.iterations,
        duration_s: spec.duration_s,
        interval_ms: spec.interval_ms,
        screenshots: spec.screenshots,
        // `SetRunningIndicator`: `-B` turns the screenshot flag on too.
        bw_check: spec.bw_check,
    })
}

/// Run one plan on the open session. The grant travels with the call, so a caller without one
/// cannot reach this function at all.
pub(crate) fn execute(
    conn: &mut HdcConn,
    plan: &MonkeyPlan,
    _grant: &mut InjectionGrant,
    idle: Duration,
) -> Result<MonkeyRun, MonkeyError> {
    let argv = plan.argv();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => verdict(plan, output),
        ShellEnd::Exited(_) if is_permission(&output) => Err(MonkeyError::Permission(output)),
        ShellEnd::Exited(_) => Err(MonkeyError::Remote(output)),
        end => Err(MonkeyError::Transport(format!(
            "wukong exec ended without an exit status ({end:?})"
        ))),
    }
}

/// `wukong` returns 0 on every path (`main` prints `exit main` and returns 0), so the text is the
/// only evidence: `exit main` is the completed run, the help block and the two `error:` sentences
/// are the refusals.
fn verdict(plan: &MonkeyPlan, output: String) -> Result<MonkeyRun, MonkeyError> {
    if output.contains("Not a development mode state") {
        return Err(MonkeyError::Permission(format!(
            "the device is not in developer mode: {}",
            output.trim()
        )));
    }
    let refused = output.contains("requires a value")
        || output.contains("with an unknown option")
        || output.contains("must specify an option")
        || output.contains("is not a valid wukong command")
        || output.contains("has running");
    if refused {
        return Err(MonkeyError::Remote(output));
    }
    if output.trim().is_empty() {
        return Err(MonkeyError::Remote(
            "wukong exec printed nothing (the tool may already be running)".to_string(),
        ));
    }
    if !output.contains("exit main") {
        return Err(MonkeyError::Remote(output));
    }
    Ok(MonkeyRun {
        bundle: plan.bundle.clone(),
        argv: plan.argv(),
        output,
        report_dir: plan.report_dir().to_string(),
    })
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("only root")
}
