//! The monkey suite: `wukong exec` with a forced allow-list, a recorded seed and a bounded run.
//!
//! The device tool is the existing one (no new device code): `wukong exec -b <bundle> …`. The
//! suite is bounded by count or duration, never both, and every run records the seed it used so
//! an event sequence can be replayed. A crash record that appears during the run stops the
//! suite: `auto_stop` says how (post-hoc today, because the shell call is synchronous).

use std::time::{Duration, Instant};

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
    /// The fault record that stopped the run, when one appeared while the tool was running.
    pub(crate) fault_record: Option<String>,
    pub(crate) fault_reason: Option<String>,
    /// How long the tool ran before it returned or was stopped.
    pub(crate) elapsed_ms: u64,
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
    let started = Instant::now();
    // The tool runs under a device-side watcher: it polls the fault list once a second and
    // kills the tool the moment a new record for this bundle appears, so a crash stops the run
    // instead of being discovered after it has finished.
    let before_text = fault_records(source)?;
    let bundle_faults_before = count_bundle(&before_text, &plan.bundle);
    let script = watcher_script(plan);
    let shell_argv = vec!["sh".to_string(), "-c".to_string(), script];
    let run = source.shell(&shell_argv, MONKEY_IDLE).map_err(|error| {
        crate::support::result::Error::new(
            code("DEVICE.TRANSPORT"),
            format!("`sh -c <monkey watcher>`: {error}"),
        )
    })?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let output = String::from_utf8_lossy(&run.output).into_owned();
    let mid_crash = output.lines().any(|line| line.contains("crashed=1"));
    let tool_rc = output
        .lines()
        .find_map(|line| line.strip_prefix("HVOLT_MONKEY_EXIT"))
        .and_then(|rest| {
            rest.split_whitespace()
                .find_map(|word| word.strip_prefix("rc="))
                .and_then(|rc| rc.parse::<i32>().ok())
        })
        .unwrap_or(0);
    if !mid_crash && tool_rc != 0 {
        return Err(crate::support::result::Error::new(
            code("TEST.MONKEY"),
            format!("`wukong exec` exited {tool_rc}: {output}"),
        ));
    }
    let after_text = fault_records(source)?;
    let bundle_faults_after = count_bundle(&after_text, &plan.bundle);
    let record = parse_bundle_record(&after_text, &plan.bundle);
    let crashed = mid_crash || bundle_faults_after > bundle_faults_before;

    // Keep the record the device printed as evidence, when the table named one.
    let mut fault_record = None;
    let mut fault_reason = None;
    if let Some((id, reason)) = record {
        fault_record = Some(id.clone());
        fault_reason = Some(reason);
        if let Ok(path) = task.monkey_fault_path(suite_name, &id) {
            let print_argv = vec![
                "hidumper".to_string(),
                "-e".to_string(),
                "--print".to_string(),
                id.clone(),
            ];
            if let Ok(print) = source.shell(&print_argv, MONKEY_IDLE) {
                let _ = std::fs::write(path, &print.output);
            }
        }
    }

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
        fault_record,
        fault_reason,
        elapsed_ms,
        auto_stop: if crashed {
            "mid_run_crash".to_string()
        } else {
            "not_needed".to_string()
        },
    })
}

/// The device-side watcher: `wukong` in the background, the fault list polled once a second,
/// and the tool killed as soon as a record for this bundle appears.
fn watcher_script(plan: &Plan) -> String {
    let wukong = argv(plan)
        .iter()
        .map(|arg| format!("'{}'", arg.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "bundle='{bundle}'\n\
         before=$(hidumper -e --list -n 20 | grep -c \"$bundle\")\n\
         mkdir -p /data/local/tmp/hvolt-monkey\n\
         {wukong} > /data/local/tmp/hvolt-monkey/out.log 2>&1 &\n\
         WP=$!\n\
         crashed=0\n\
         while kill -0 \"$WP\" 2>/dev/null; do\n\
         \t sleep 1\n\
         \t now=$(hidumper -e --list -n 20 | grep -c \"$bundle\")\n\
         \t if [ \"$now\" -gt \"$before\" ]; then kill -9 \"$WP\" 2>/dev/null; crashed=1; break; fi\n\
         done\n\
         wait \"$WP\" 2>/dev/null\n\
         rc=$?\n\
         echo \"HVOLT_MONKEY_EXIT rc=$rc crashed=$crashed\"\n",
        bundle = plan.bundle,
        wukong = wukong
    )
}

/// The newest fault record whose process column is this bundle: `(record_id, reason)`.
fn parse_bundle_record(text: &str, bundle: &str) -> Option<(String, String)> {
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() >= 6 && tokens[5] == bundle {
            return Some((tokens[4].to_string(), tokens[3].to_string()));
        }
    }
    None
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
