//! The monkey suite: `wukong exec` with a forced allow-list, a recorded seed and a bounded run.
//!
//! The device tool is the existing one (no new device code): `wukong exec -b <bundle> …`. The
//! suite is bounded by count or duration, never both, and every run records the seed it used so
//! an event sequence can be replayed. A crash record that appears during the run stops the
//! suite: `auto_stop` says how (post-hoc today, because the shell call is synchronous).

use std::time::{Duration, Instant};

use crate::device::shell::ShellEnd;

use super::artifacts::TaskDir;
use super::config::TestSuite;
use super::license::InputLicense;
use super::run::Source;
use super::{code, usage};

const MONKEY_IDLE: Duration = Duration::from_secs(120);

/// One validated monkey suite.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub(crate) bundle: String,
    pub(crate) seed: u64,
    pub(crate) count: Option<u32>,
    pub(crate) duration_s: Option<u32>,
    pub(crate) interval_ms: u32,
    pub(crate) capture_screenshots: bool,
    pub(crate) bw_screen_check: bool,
}

/// What one monkey run produced.
#[derive(Debug, Clone)]
pub(crate) struct MonkeyRun {
    pub(crate) suite: String,
    pub(crate) bundle: String,
    pub(crate) seed: u64,
    pub(crate) count: Option<u32>,
    pub(crate) duration_s: Option<u32>,
    pub(crate) interval_ms: u32,
    pub(crate) crashed: bool,
    pub(crate) faults_before: u64,
    pub(crate) faults_after: u64,
    pub(crate) report_dir: Option<String>,
    pub(crate) report_files: u64,
    pub(crate) auto_stop: String,
}

/// Validate a monkey suite. The bundle is mandatory (the tool would otherwise walk the whole
/// device), and count/duration are exclusive.
pub(crate) fn from_suite(
    index: usize,
    suite: &TestSuite,
) -> Result<Plan, crate::support::result::Error> {
    let _ = index;
    if suite.bundle.trim().is_empty() {
        return Err(usage(format!(
            "suite {:?}: monkey needs an explicit bundle",
            suite.name
        )));
    }
    match (suite.iterations, suite.duration_s) {
        (Some(_), Some(_)) => Err(usage(format!(
            "suite {:?}: set either iterations or duration_s, not both",
            suite.name
        ))),
        (None, None) => Err(usage(format!(
            "suite {:?}: monkey needs iterations or duration_s",
            suite.name
        ))),
        (Some(0), None) => Err(usage(format!(
            "suite {:?}: iterations must be >= 1",
            suite.name
        ))),
        (None, Some(0)) => Err(usage(format!(
            "suite {:?}: duration_s must be >= 1",
            suite.name
        ))),
        _ => {
            let interval = suite.interval_ms.unwrap_or(1500);
            if interval == 0 || interval > 60_000 {
                return Err(usage(format!(
                    "suite {:?}: interval_ms must be 1..=60000, got {interval}",
                    suite.name
                )));
            }
            let seed = suite.seed.unwrap_or_else(default_seed);
            Ok(Plan {
                bundle: suite.bundle.clone(),
                seed,
                count: suite.iterations,
                duration_s: suite.duration_s,
                interval_ms: interval,
                capture_screenshots: suite.capture_screenshots,
                bw_screen_check: suite.bw_screen_check,
            })
        }
    }
}

/// A seed drawn once per run and echoed in the result, so the same sequence can be requested
/// again with `seed = <value>`.
fn default_seed() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(1);
    nanos ^ ((std::process::id() as u64) << 32)
}

/// `wukong exec -b <bundle> -s <seed> (-c N | -T minutes) -i <ms> [-I] [-B]`.
pub(crate) fn argv(plan: &Plan) -> Vec<String> {
    let mut argv = vec![
        "wukong".to_string(),
        "exec".to_string(),
        "-b".to_string(),
        plan.bundle.clone(),
        "-s".to_string(),
        plan.seed.to_string(),
    ];
    match (plan.count, plan.duration_s) {
        (Some(count), _) => {
            argv.push("-c".to_string());
            argv.push(count.to_string());
        }
        (None, Some(seconds)) => {
            argv.push("-T".to_string());
            // `wukong -T` takes minutes; round up so a short duration still runs once.
            argv.push(seconds.div_ceil(60).max(1).to_string());
        }
        (None, None) => {}
    }
    argv.push("-i".to_string());
    argv.push(plan.interval_ms.to_string());
    if plan.capture_screenshots {
        argv.push("-I".to_string());
    }
    if plan.bw_screen_check {
        argv.push("-B".to_string());
    }
    argv
}

/// Run one monkey suite. The licence is only checked (charged once), because the tool owns the
/// per-event injection; the run's op budget still bounds the declared iteration count.
pub(crate) fn execute(
    plan: &Plan,
    suite_name: &str,
    license: &mut InputLicense,
    source: &mut dyn Source,
    task: &TaskDir,
    max_ops: u32,
    now: Instant,
) -> Result<MonkeyRun, crate::support::result::Error> {
    if let Some(count) = plan.count {
        if count > max_ops {
            return Err(usage(format!(
                "suite {suite_name:?}: iterations {count} exceeds the run's input budget {max_ops}"
            )));
        }
    }
    license.charge(false, now)?;
    let before = fault_records(source)?;
    let argv = argv(plan);
    let run = source.shell(&argv, MONKEY_IDLE).map_err(|error| {
        crate::support::result::Error::new(
            code("DEVICE.TRANSPORT"),
            format!("`{}`: {error}", argv.join(" ")),
        )
    })?;
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(status) => {
            return Err(crate::support::result::Error::new(
                code("TEST.MONKEY"),
                format!(
                    "`{}` exited {status}: {}",
                    argv.join(" "),
                    String::from_utf8_lossy(&run.output).trim()
                ),
            ))
        }
        other => {
            return Err(crate::support::result::Error::new(
                code("TEST.MONKEY"),
                format!(
                    "`{}` ended without a remote status ({other:?})",
                    argv.join(" ")
                ),
            ))
        }
    }
    let after = fault_records(source)?;
    let bundle_faults_before = count_bundle(&before, &plan.bundle);
    let bundle_faults_after = count_bundle(&after, &plan.bundle);
    let crashed = bundle_faults_after > bundle_faults_before;

    // Pull the tool's own report directory; a failed pull is recorded, not hidden.
    let remote_report = "/data/local/tmp/wukong/report".to_string();
    let local_report = task.monkey_report_dir(suite_name)?;
    let (report_dir, report_files) =
        match source.pull_dir(&remote_report, &local_report, MONKEY_IDLE) {
            Ok(count) => (Some(remote_report), count),
            Err(_) => (None, 0),
        };

    Ok(MonkeyRun {
        suite: suite_name.to_string(),
        bundle: plan.bundle.clone(),
        seed: plan.seed,
        count: plan.count,
        duration_s: plan.duration_s,
        interval_ms: plan.interval_ms,
        crashed,
        faults_before: bundle_faults_before,
        faults_after: bundle_faults_after,
        report_dir,
        report_files,
        auto_stop: if crashed {
            "post_hoc_crash".to_string()
        } else {
            "not_needed".to_string()
        },
    })
}

/// `hidumper -e --list` output; an unavailable backend yields an empty list rather than a
/// fabricated record.
fn fault_records(source: &mut dyn Source) -> Result<String, crate::support::result::Error> {
    let argv = vec![
        "hidumper".to_string(),
        "-e".to_string(),
        "--list".to_string(),
        "-n".to_string(),
        "20".to_string(),
    ];
    let run = source.shell(&argv, MONKEY_IDLE).map_err(|error| {
        crate::support::result::Error::new(
            code("DEVICE.TRANSPORT"),
            format!("`{}`: {error}", argv.join(" ")),
        )
    })?;
    Ok(String::from_utf8_lossy(&run.output).into_owned())
}

fn count_bundle(records: &str, bundle: &str) -> u64 {
    records.lines().filter(|line| line.contains(bundle)).count() as u64
}
