// report: the process-scoped record of one command — stages, findings and artifacts.
//
// A command knows what it did while it runs: which stages it finished and how long they took,
// which findings it produced, which files it wrote. This module keeps that record and nothing
// else; `take` hands it to the result envelope at the FFI boundary, and that envelope is where
// the JSON is produced.
//
// The record holds the contract's own types (`support::result`). A finding recorded here is the
// object `--json` prints and the object the embedder receives, so there is no second vocabulary
// and no field list to keep in step with the contract.
//
// This is deliberately not the reference's `performance` pass. `ets-loader` keeps an
// `AnalyzeMode` (`DEFAULT/VERBOSE/FALSE/TRACE`), gates dotting on `isNeedPerformanceDotting(e)`
// (`perf === TRACE || perf === VERBOSE`), and `processExternalEvents` reads
// `ts.PerformanceDotting.getEventData()` to build an event tree. All of it hangs off a `perf`
// build option, and hvolt.toml has none (`rg -n "perf" src/support/config.rs` → 0 hits), so an
// event tree here would have no producer and no owner. What hvolt keeps instead is one flat
// record per build stage, listed on [`stage`] below and drained through [`take`].
use std::sync::Mutex;

use crate::support::result::{Artifact, Diagnostic, StageRecord};

/// What one command recorded. Drained once per call, so nothing leaks into the next one.
#[derive(Default)]
pub(crate) struct Report {
    pub(crate) stages: Vec<StageRecord>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) artifacts: Vec<Artifact>,
}

static REPORT: Mutex<Option<Report>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Report) -> R) -> R {
    let mut guard = REPORT.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Report::default());
    }
    f(guard.as_mut().expect("report initialised"))
}

/// Start a fresh report for the command that is about to run.
pub fn reset() {
    let mut guard = REPORT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Report::default());
}

/// Record one finished stage. `id` is a stable English identifier; the embedder owns the
/// display name.
///
/// The ids `native_build` emits, in the order it reaches them: `resolve` (config + SDK + module
/// discovery), `native` (C/C++ compile of `libs/`), `imports` (named-import/export check),
/// `compile` (ArkTS → `modules.abc`), `pack` (one HAP per package). Keep this list and the
/// `timed(...)` calls in `src/build/deps/pipeline.rs` in step: a stage that stops being recorded
/// leaves the envelope's `stages` array silently short, which is the state this file was in
/// before the calls were wired (the array was always empty).
pub fn stage(id: &str, ms: u64, ok: bool) {
    with(|report| report.stages.push(StageRecord::new(id, ms, ok)))
}

/// Run one stage, record how long it took and whether it succeeded, and hand the result back
/// unchanged. Stages are recorded even when the closure fails, which is what a failed build
/// needs in order to show where it stopped.
pub fn timed<R>(id: &str, f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let start = std::time::Instant::now();
    // Two trace lines bracket every stage: when the embedder process dies mid-build the
    // last line written names the stage that killed it.
    crate::ffi::trace(&format!("stage:begin:{id}"));
    let out = f();
    let elapsed = start.elapsed().as_millis();
    stage(id, u64::try_from(elapsed).unwrap_or(u64::MAX), out.is_ok());
    crate::ffi::trace(&format!("stage:end:{id} ok={} ms={elapsed}", out.is_ok()));
    out
}

/// Record one finding. The object is the contract's, so nothing is re-created here.
pub fn diagnostic(diagnostic: Diagnostic) {
    with(|report| report.diagnostics.push(diagnostic))
}

/// Record one file the command wrote.
///
/// This is the entry the pack batch calls, once per produced package, with the path as it should
/// appear in the result and the size of the file after its final write. `finish` attaches every
/// recorded artifact to the envelope, on success and on failure alike, so a command that produced
/// two of three packages still reports the two.
pub fn artifact(path: &str, bytes: u64) {
    with(|report| report.artifacts.push(Artifact::new(path, bytes)))
}

/// A copy of what the run recorded, without draining it.
///
/// The JSON envelope folds this copy; `take` stays the embedder's call so a command that
/// answers `--json` inside a host process cannot empty the host's report.
pub(crate) fn peek() -> Report {
    let guard = REPORT.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(report) => Report {
            stages: report.stages.clone(),
            diagnostics: report.diagnostics.clone(),
            artifacts: report.artifacts.clone(),
        },
        None => Report::default(),
    }
}

/// Drain the record. `reset` at the entry point of a run is what keeps two runs apart.
pub(crate) fn take() -> Report {
    let mut guard = REPORT.lock().unwrap_or_else(|e| e.into_inner());
    guard.take().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::result::{Code, Severity};

    fn code(text: &str) -> Code {
        Code::new(text).expect("registered family")
    }

    #[test]
    fn a_recorded_finding_keeps_its_contract_fields() {
        reset();
        diagnostic(
            Diagnostic::new(code("BUILD.ARKTS.10605008"), "unexpected token").at(
                "ets/pages/Index.ets",
                6,
                20,
            ),
        );
        let report = take();
        assert_eq!(report.diagnostics.len(), 1);
        let finding = &report.diagnostics[0];
        assert_eq!(finding.code().as_str(), "BUILD.ARKTS.10605008");
        assert_eq!(finding.severity(), Severity::Error);
        assert_eq!(finding.file(), Some("ets/pages/Index.ets"));
        assert_eq!((finding.line(), finding.column()), (6, 20));
    }

    #[test]
    fn taking_the_record_drains_it() {
        reset();
        stage("compile", 7, true);
        artifact("out.hap", 1234);
        let first = take();
        assert_eq!(first.stages.len(), 1);
        assert_eq!(first.stages[0].id(), "compile");
        assert_eq!(first.stages[0].ms(), 7);
        assert!(first.stages[0].ok());
        assert_eq!(first.artifacts[0].bytes(), 1234);
        let second = take();
        assert!(second.stages.is_empty() && second.diagnostics.is_empty());
    }

    #[test]
    fn a_failed_stage_is_still_recorded() {
        reset();
        let outcome: Result<(), String> = timed("compile", || Err("boom".to_string()));
        assert!(outcome.is_err());
        let report = take();
        assert_eq!(report.stages.len(), 1);
        assert!(!report.stages[0].ok());
        assert_eq!(report.stages[0].id(), "compile");
    }
}
