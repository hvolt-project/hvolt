// ffi: the C surface the on-device IDE loads. One entry, one shape:
//
//   char *hvolt_run(const char *argv_json, const char *cwd);
//
// `argv_json` is a JSON array of strings (the arguments after the program
// name), `cwd` is where the command runs (NULL = leave the process cwd alone).
// The returned pointer is a JSON object the caller must release with [`hvolt_free`]:
// `hvolt.result/v1` — the same object `--json` prints — plus the two fields only this boundary
// needs, `code` (the status the command would have exited with) and `output` (the text the CLI
// would have shown). Diagnostics, stages and artifacts are the contract's own objects, so an
// embedder parses one shape whether it reads this call or the CLI's output. A command that runs
// a build inside it reports the build's findings too: `build::diagnostics` is the build domain's
// record and this adapter is its only consumer.
//
// Everything the command prints is captured: stdout and stderr are redirected
// to a temporary file for the duration of the call, so the embedder gets the
// same text the CLI would have shown.
// This module *is* the C boundary: every entry here is `unsafe extern "C"` by contract, so the
// crate-wide `unsafe_code = "warn"` gate is waived for it alone.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::sync::Mutex;

use crate::support::result::{Code, Envelope, Error};

/// Append one line to the trace file (`$HVOLT_TRACE`, else `$HOME/hvolt-trace.log`).
///
/// The embedder redirects stdio into a buffer that a crash throws away, so the
/// only way to see how far a command got is a file written line by line.
pub fn trace(msg: &str) {
    #[cfg(feature = "ohos")]
    {
        use std::io::Write;
        let path = std::env::var("HVOLT_TRACE").unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            format!("{home}/hvolt-trace.log")
        });
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(f, "{msg}");
        }
    }
    #[cfg(not(feature = "ohos"))]
    {
        let _ = msg;
    }
}

/// Held for the duration of one call, so a run owns the process's stdio and its record alone.
static RUNNING: Mutex<()> = Mutex::new(());

/// Run one hvolt command in-process and return its captured result.
///
/// # Safety
/// Both pointers must be valid NUL-terminated strings (or NULL); the caller
/// owns the result and must free it with [`hvolt_free`].
#[no_mangle]
pub unsafe extern "C" fn hvolt_run(argv_json: *const c_char, cwd: *const c_char) -> *mut c_char {
    // One command at a time. A run redirects the process's stdout and stderr and owns the
    // process-wide record, so two concurrent calls would interleave each other's text and
    // findings. The embedder may call this from its own threads, so a second command waits
    // instead of corrupting the first; a poisoned lock still lets the next call through, because
    // the previous holder's failure is the previous command's business.
    let _running = RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // The record belongs to this call: it starts empty and is drained before returning, so two
    // runs in one process cannot read each other's stages.
    crate::ffi::report::reset();
    // The build keeps its findings in a thread-local record of its own. Clearing it here is what
    // stops the next command from inheriting them: a `--version` after a failed build must not
    // report the build's errors, and `build::diagnostics` itself only resets at the points a
    // build reaches. The command runs on this thread, so the record it fills is the one read
    // below.
    crate::build::diagnostics::reset();
    install_panic_trace();
    let started = std::time::Instant::now();

    let argv = if argv_json.is_null() {
        Vec::new()
    } else {
        match serde_json::from_str::<Vec<String>>(
            CStr::from_ptr(argv_json).to_str().unwrap_or("[]"),
        ) {
            Ok(argv) => argv,
            Err(error) => {
                let text = finish(
                    &[],
                    -1,
                    format!("bad argv json: {error}"),
                    crate::ffi::report::take(),
                    started.elapsed(),
                    None,
                );
                return leak(text);
            }
        }
    };

    let cwd = if cwd.is_null() {
        None
    } else {
        Some(CStr::from_ptr(cwd).to_string_lossy().to_string())
    };

    let (code, terminal, output) = run_captured(&argv, cwd.as_deref());
    crate::ffi::trace(&format!("ffi:captured code={code} bytes={}", output.len()));
    let json = finish(
        &argv,
        code,
        output,
        crate::ffi::report::take(),
        started.elapsed(),
        terminal,
    );
    crate::ffi::trace(&format!("ffi:json bytes={}", json.len()));
    leak(json)
}

/// Free a string returned by [`hvolt_run`].
///
/// # Safety
/// The pointer must come from [`hvolt_run`] and must not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn hvolt_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

/// The library version, for a load-time probe that proves the symbols resolved.
#[no_mangle]
pub extern "C" fn hvolt_lib_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

/// What [`hvolt_run`] answers: the contract's envelope, plus the two fields only this boundary
/// needs.
///
/// `code` is the status the command would have exited with; `argv` is the request as received;
/// `output` is the merged stdout/stderr text. Everything else comes from [`Envelope`], so the
/// embedder and the CLI parse one shape.
#[derive(serde::Serialize)]
struct RunResult {
    #[serde(flatten)]
    envelope: Envelope,
    code: i32,
    argv: Vec<String>,
    output: String,
}

/// Assemble the answer for one call: the recorded facts become the envelope, and a non-zero
/// boundary status becomes its terminal failure.
fn finish(
    argv: &[String],
    code: i32,
    output: String,
    report: crate::ffi::report::Report,
    elapsed: std::time::Duration,
    terminal: Option<Error>,
) -> String {
    let mut envelope = Envelope::new(command_id(argv)).with_duration_ms(elapsed_ms(elapsed));
    for stage in report.stages {
        envelope = envelope.with_stage(stage);
    }
    for diagnostic in report.diagnostics {
        envelope = envelope.with_diagnostic(diagnostic);
    }
    envelope = attach_build_diagnostics(envelope);
    for artifact in report.artifacts {
        envelope = envelope.with_artifact(artifact);
    }
    // A device leaf hands its terminal verdict straight through `dispatch`; the boundary
    // statuses (clap rejection, panic) stay classified here. The two never mix, so the code
    // the process would exit with and the envelope's `exit_code` are the same fact.
    if let Some(error) = terminal.or_else(|| boundary_error(code)) {
        envelope = envelope.fail(error);
    }
    result_json(&RunResult {
        envelope,
        code,
        argv: argv.to_vec(),
        output,
    })
}

/// Append the build's own findings to the envelope.
///
/// `build::diagnostics` holds the build domain's records; `result_diagnostics` maps them onto the
/// contract's `Diagnostic`, so no second vocabulary is created here. A non-build command leaves
/// the list empty, and a command that builds inside itself (`run`) reports the same findings a
/// `build` would. The generic report comes first because it is the sink any command may write to;
/// only the build stages write to this one, so a finding cannot appear twice.
fn attach_build_diagnostics(mut envelope: Envelope) -> Envelope {
    for diagnostic in crate::build::diagnostics::result_diagnostics() {
        envelope = envelope.with_diagnostic(diagnostic);
    }
    envelope
}

/// The registered command a call names, as the dotted id the result object carries.
///
/// The boundary receives a raw argv, not a parsed command, and the arguments after the command
/// belong to it (`device shell -d ADDR ls -l /`). The id is therefore the longest leading run of
/// arguments whose dotted join is a registered path: `device.file.push` wins over any shorter
/// candidate, a flag can never extend a match past the command it belongs to, and a positional
/// that happens to continue a path is what makes the longer id the right answer.
///
/// A command the registry does not know falls back to its first argument — the value the envelope
/// carried before the mapping existed — and an empty argv names nothing.
fn command_id(argv: &[String]) -> String {
    for take in (1..=argv.len()).rev() {
        let candidate = argv[..take].join(".");
        if crate::support::registry::spec(&candidate).is_some() {
            return candidate;
        }
    }
    argv.first().cloned().unwrap_or_default()
}

/// The terminal failure a non-zero boundary status means.
///
/// A handler that fails calls `cli_exit`, which under the embedder profile unwinds into the
/// `catch_unwind` as `-1` and under the CLI profile ends the process before this code runs — so
/// the statuses reachable here are clap's usage code and the boundary's own `-1`. Domain codes
/// become visible once the command batches stop calling `cli_exit`; until then an unclassified
/// status is reported as such rather than guessed into a domain code.
fn boundary_error(code: i32) -> Option<Error> {
    match code {
        0 => None,
        2 => Some(Error::new(
            Code::new("CLI.USAGE").unwrap_or_else(|_| Code::internal()),
            "the command line was rejected",
        )),
        other => Some(Error::new(
            Code::internal(),
            format!("the command did not complete (boundary status {other})"),
        )),
    }
}

/// Serialise the answer.
///
/// A struct of strings, numbers and the contract's own objects cannot fail to serialise; if it
/// ever did, the embedder still needs a well-formed answer, so the failure becomes the answer.
fn result_json(result: &RunResult) -> String {
    serde_json::to_string(result).unwrap_or_else(|error| {
        serde_json::json!({"code": -1, "output": error.to_string()}).to_string()
    })
}

fn elapsed_ms(elapsed: std::time::Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn leak(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => c.into_raw(),
        Err(_) => CString::new("{\"code\":-1,\"output\":\"nul byte in result\"}")
            .expect("static has no NUL")
            .into_raw(),
    }
}

/// Start a log follower; returns a handle as a JSON string.
///
/// # Safety
///
/// `params_json` must point to a NUL-terminated C string that stays valid for the duration of the
/// call. The returned pointer is owned by the caller and must be released with `hvolt_free`.
#[no_mangle]
pub unsafe extern "C" fn hvolt_stream_start(params_json: *const c_char) -> *mut c_char {
    let params = CStr::from_ptr(params_json).to_str().unwrap_or("");
    match crate::device::stream::start(params) {
        Ok(handle) => leak(serde_json::json!({"code": 0, "handle": handle}).to_string()),
        Err(e) => leak(serde_json::json!({"code": -1, "output": e}).to_string()),
    }
}

/// Wait for lines newer than `from` (up to `wait_ms`) and return them as `{next, rows}`.
///
/// # Safety
///
/// No pointer is dereferenced. The caller must pass a `handle` from `hvolt_stream_start` and must
/// not use it after `hvolt_stream_stop`. The returned pointer is released with `hvolt_free`.
#[no_mangle]
pub unsafe extern "C" fn hvolt_stream_next(
    handle: u64,
    from: u64,
    max: u32,
    wait_ms: u32,
) -> *mut c_char {
    match crate::device::stream::next(handle, from, max as usize, wait_ms as u64) {
        Ok(json) => leak(json),
        Err(e) => leak(serde_json::json!({"code": -1, "output": e}).to_string()),
    }
}

/// Stop a follower and release its ring.
///
/// # Safety
///
/// No pointer is dereferenced. `handle` must be the value returned by `hvolt_stream_start` and
/// must not be stopped twice.
#[no_mangle]
pub unsafe extern "C" fn hvolt_stream_stop(handle: u64) {
    crate::device::stream::stop(handle);
}

/// Redirect stdout/stderr into a temp file, run the command, restore, return text.
/// A panic inside a command unwinds to the boundary, but a *second* panic while the first is
/// in flight aborts the process and the embedder gets nothing back. This hook writes the
/// message and location to the trace file first, so the next launch can read what killed it.
fn install_panic_trace() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let msg = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic".to_string());
            let at = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_else(|| "unknown".to_string());
            crate::ffi::trace(&format!("panic:{msg} at {at}"));
            previous(info);
        }));
    });
}

fn run_captured(argv: &[String], cwd: Option<&str>) -> (i32, Option<Error>, String) {
    let saved_cwd = std::env::current_dir().ok();
    if let Some(dir) = cwd {
        if let Err(e) = std::env::set_current_dir(dir) {
            return (-1, None, format!("chdir {dir}: {e}"));
        }
    }

    let redir = crate::ffi::redirect::Capture::start();
    // A panic in a command must not abort the host app: it unwinds to here and
    // becomes an ordinary boundary failure (the `ohos` profile builds with unwind), which
    // `boundary_error` classifies as `HVOLT.INTERNAL` exactly as before.
    let (code, terminal) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(argv)))
            .unwrap_or((-1, None));
    let output = redir.map(|c| c.finish()).unwrap_or_default();

    if let Some(dir) = saved_cwd {
        let _ = std::env::set_current_dir(dir);
    }
    (code, terminal, output)
}

/// Parse the argv, run the command and report both the boundary status and the command's own
/// terminal error, so a device leaf's verdict reaches the envelope instead of ending the
/// process behind the embedder's back.
fn dispatch(argv: &[String]) -> (i32, Option<Error>) {
    use clap::Parser;
    let mut full = vec!["hvolt".to_string()];
    full.extend(argv.iter().cloned());
    match crate::support::cli::Args::try_parse_from(full) {
        Ok(args) => match crate::cli::dispatch(args.command) {
            Ok(()) => (0, None),
            Err(error) => (error.exit_code(), Some(error)),
        },
        Err(e) => {
            // clap prints help/usage to stdout on --help and to stderr on error.
            print!("{e}");
            let code = e.exit_code();
            (code, boundary_error(code))
        }
    }
}

/// stdout/stderr redirection into a temp file (unix-only; the embedder target).
pub mod redirect; // implementation lives in redirect.rs
pub mod report; // structured stages, findings and artifacts, on the contract's types

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString};

    use crate::support::result::Diagnostic;

    /// Serialises the tests that own the process-wide report.
    ///
    /// The report is one value for the whole process and a run owns it for the length of the
    /// call. A test that seeds it, or that asserts a run started empty, therefore has to hold
    /// this lock: otherwise a run on another thread reads the seed. Production has one writer
    /// (the command the run is executing), which is what makes the report a single value.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The sample the real-build tests build. `examples/` is not in the published tree —
    /// samples and fixtures stay local — so a run without it skips with a reason instead of
    /// failing. A test that cannot run here is not a failure, and a silent pass would be worse
    /// than a skip.
    fn sample_project() -> Option<std::path::PathBuf> {
        let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/hello-world");
        if sample.is_dir() {
            return Some(sample);
        }
        eprintln!(
            "skipping: examples/hello-world is not in this tree; restore the sample or point \
             this test at a local project"
        );
        None
    }

    /// Run one command through the C entry and parse what it answered.
    fn run(argv: &str) -> serde_json::Value {
        let argv = CString::new(argv).expect("argv");
        let ptr = unsafe { super::hvolt_run(argv.as_ptr(), std::ptr::null()) };
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { super::hvolt_free(ptr) };
        serde_json::from_str(&text).expect("the answer is one JSON object")
    }

    // The answer is the contract's object: every key the embedder reads has to be there, and the
    // boundary adds exactly its two fields.
    #[test]
    fn the_answer_is_the_contract_envelope_plus_the_boundary_fields() {
        let value = run("[\"skill\", \"list\"]");
        assert_eq!(value["schema"], "hvolt.result/v1");
        assert_eq!(value["code"], 0);
        assert_eq!(value["ok"], true);
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["command"], "skill.list");
        assert!(value["duration_ms"].is_u64());
        assert_eq!(value["data"], serde_json::Value::Null);
        assert!(value["output"].is_string());
        assert!(value["argv"].is_array());
        assert!(value["stages"].is_array());
        assert!(value["diagnostics"].is_array());
        assert!(value["artifacts"].is_array());
        assert_eq!(value["error"], serde_json::Value::Null);
    }

    #[test]
    fn a_rejected_command_line_fails_the_envelope() {
        let value = run("[\"definitely-not-a-subcommand\"]");
        assert_eq!(value["code"], 2);
        assert_eq!(value["ok"], false);
        assert_eq!(value["exit_code"], 2);
        assert_eq!(value["error"]["code"], "CLI.USAGE");
        assert_eq!(value["error"]["stage"], "usage");
        assert_eq!(value["error"]["severity"], "error");
        // `output` is the merged stdio text, and only its type is asserted here: under the test
        // harness `print!` is intercepted by the per-thread output capture, so the CLI's text
        // never reaches the redirected descriptor. A real process is the only place the content
        // is observable, which is why the pre-existing test asserted the type alone.
        assert!(value["output"].is_string());
    }

    #[test]
    fn a_bad_argv_request_answers_in_the_contract() {
        let argv = CString::new("not json").expect("argv");
        let ptr = unsafe { super::hvolt_run(argv.as_ptr(), std::ptr::null()) };
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { super::hvolt_free(ptr) };
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["code"], -1);
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], "HVOLT.INTERNAL");
        assert_eq!(value["error"]["stage"], "internal");
        assert!(value["output"]
            .as_str()
            .expect("output")
            .starts_with("bad argv json:"));
    }

    #[test]
    fn a_build_finding_recorded_by_the_build_reaches_the_envelope() {
        use crate::build::diagnostics::{BuildDiagnostic, Code, Group, Severity, Stage};

        crate::build::diagnostics::record(BuildDiagnostic::new(
            Code::ConfigMissing,
            Severity::Error,
            Stage::Resolve,
            Group::Resolve,
            "read ./hvolt.toml: No such file or directory (os error 2)",
        ));
        let text = super::finish(
            &[],
            0,
            String::new(),
            crate::ffi::report::Report::default(),
            std::time::Duration::ZERO,
            None,
        );
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        let findings = value["diagnostics"].as_array().expect("array");
        assert_eq!(findings.len(), 1, "{text}");
        assert_eq!(findings[0]["code"], "BUILD.CONFIG.MISSING");
        assert_eq!(findings[0]["stage"], "resolve");
        assert_eq!(findings[0]["severity"], "error");
    }

    #[test]
    fn the_command_id_is_the_registered_path_the_argv_names() {
        assert_eq!(
            super::command_id(
                &[
                    "device",
                    "file",
                    "push",
                    "out/x.hap",
                    "/data/local/tmp/x.hap"
                ]
                .map(String::from)
            ),
            "device.file.push"
        );
        assert_eq!(
            super::command_id(
                &["device", "shell", "-d", "192.0.2.1:8710", "ls", "-l"].map(String::from)
            ),
            "device.shell"
        );
        assert_eq!(
            super::command_id(&["skill", "show", "hvolt-skill"].map(String::from)),
            "skill.show"
        );
        assert_eq!(
            super::command_id(&["build", "--product", "phone"].map(String::from)),
            "build"
        );
    }

    #[test]
    fn an_unregistered_command_keeps_its_first_argument() {
        assert_eq!(
            super::command_id(&["definitely-not-a-subcommand"].map(String::from)),
            "definitely-not-a-subcommand"
        );
        assert_eq!(super::command_id(&[]), "");
    }

    #[test]
    fn a_recorded_artifact_reaches_the_envelope() {
        crate::ffi::report::reset();
        crate::ffi::report::artifact("build/default/entry-default-signed.hap", 48213);
        let text = super::finish(
            &[],
            0,
            String::new(),
            crate::ffi::report::take(),
            std::time::Duration::ZERO,
            None,
        );
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(
            value["artifacts"],
            serde_json::json!([{"path": "build/default/entry-default-signed.hap", "bytes": 48213}])
        );
        assert_eq!(value["ok"], true);
    }

    #[test]
    fn a_run_does_not_inherit_the_previous_build_findings() {
        use crate::build::diagnostics::{BuildDiagnostic, Code, Group, Severity, Stage};

        let _serial = serial();
        crate::build::diagnostics::record(BuildDiagnostic::new(
            Code::ResolveDependency,
            Severity::Error,
            Stage::Resolve,
            Group::Resolve,
            "left over from an earlier build",
        ));
        let value = run("[\"--version\"]");
        assert_eq!(value["diagnostics"], serde_json::json!([]));
        assert!(
            crate::build::diagnostics::result_diagnostics().is_empty(),
            "the run clears the build record at its entry"
        );
    }

    #[test]
    fn a_run_does_not_inherit_the_previous_artifacts() {
        let _serial = serial();

        crate::ffi::report::reset();
        crate::ffi::report::artifact("build/from-an-earlier-run.hap", 1);
        let value = run("[\"--version\"]");
        assert_eq!(value["artifacts"], serde_json::json!([]));
    }

    #[test]
    fn a_run_starts_from_an_empty_record() {
        let _serial = serial();

        crate::ffi::report::reset();
        crate::ffi::report::stage("compile", 5, true);
        crate::ffi::report::diagnostic(Diagnostic::new(
            crate::support::result::Code::new("BUILD.ARKTS").expect("registered family"),
            "left over from another run",
        ));
        let value = run("[\"--version\"]");
        assert_eq!(value["stages"], serde_json::json!([]));
        assert_eq!(value["diagnostics"], serde_json::json!([]));
        assert_eq!(value["ok"], true);
    }

    // The end-to-end check of this adapter: a real command that fails before it compiles records
    // its finding in `build::diagnostics`, and the answer the boundary returns carries it.
    //
    // Needs the embedder posture: a failing command calls `cli_exit`, which ends the process
    // under the CLI profile and unwinds into the boundary's `catch_unwind` under `ohos`. Run it
    // with
    //   HVOLT_TRACE=$TMPDIR/trace.log cargo test --features ohos --lib ffi:: -- \
    //       --ignored a_failed_build_reports_its_findings
    #[test]
    #[ignore]
    fn a_failed_build_reports_its_findings_through_the_boundary() {
        let dir = std::env::temp_dir().join("hvolt-boundary-no-config");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let argv = CString::new("[\"build\"]").expect("argv");
        let cwd = CString::new(dir.to_string_lossy().to_string()).expect("cwd");
        let ptr = unsafe { super::hvolt_run(argv.as_ptr(), cwd.as_ptr()) };
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { super::hvolt_free(ptr) };
        let _ = std::fs::remove_dir_all(&dir);
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_ne!(
            value["code"], 0,
            "a build without hvolt.toml must fail: {text}"
        );
        let findings = value["diagnostics"].as_array().expect("array");
        assert!(
            findings
                .iter()
                .any(|finding| finding["code"] == "BUILD.CONFIG.MISSING"),
            "the recorded config failure reaches the envelope: {text}"
        );
        assert_eq!(value["ok"], false);
    }

    // Needs the SDK and a buildable sample on the machine; run it explicitly with
    // `cargo test --release -- --ignored`.
    #[test]
    #[ignore]
    fn a_build_reports_its_stages() {
        let Some(sample) = sample_project() else {
            return;
        };
        let argv = CString::new("[\"build\"]").expect("argv");
        let cwd = CString::new(sample.to_string_lossy().to_string()).expect("cwd");
        let ptr = unsafe { super::hvolt_run(argv.as_ptr(), cwd.as_ptr()) };
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { super::hvolt_free(ptr) };
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["code"], 0, "build failed: {text}");
        println!("stages: {}", value["stages"]);
        let ids: Vec<String> = value["stages"]
            .as_array()
            .expect("stages")
            .iter()
            .map(|s| s["id"].as_str().unwrap_or_default().to_string())
            .collect();
        for want in ["resolve", "native", "imports", "compile", "pack"] {
            assert!(
                ids.iter().any(|i| i == want),
                "missing stage {want} in {ids:?}"
            );
        }
        assert!(
            value["stages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["ms"].as_u64().is_some() && s["ok"].as_bool() == Some(true)),
            "stage timings or outcomes missing: {}",
            value["stages"]
        );
    }

    // Needs the SDK and the sample; run with `cargo test --release -- --ignored`.
    //
    // The findings reach the envelope through `build::diagnostics`, which the boundary attaches
    // after the command finishes; this test also asserts the terminal error, because a failing
    // build must report both the evidence and the verdict.
    #[test]
    #[ignore]
    fn a_broken_source_reports_a_failed_envelope() {
        let Some(sample) = sample_project() else {
            return;
        };
        let tmp = std::env::temp_dir().join("hvolt-diag-sample");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        for entry in ["hvolt.toml", "src", "resources"].iter() {
            let from = sample.join(entry);
            if from.is_file() {
                let _ = std::fs::copy(&from, tmp.join(entry));
            } else if from.is_dir() {
                let _ = std::fs::remove_dir_all(tmp.join(entry));
                std::fs::create_dir_all(tmp.join(entry)).expect("mkdir child");
                copy_tree(&from, &tmp.join(entry)).expect("copy tree");
            }
        }
        let page = tmp.join("src/pages/Index.ets");
        let mut text = std::fs::read_to_string(&page).expect("read page");
        text.push_str("\nconst broken: number = ;\n");
        std::fs::write(&page, text).expect("write page");

        let argv = CString::new("[\"build\"]").expect("argv");
        let cwd = CString::new(tmp.to_string_lossy().to_string()).expect("cwd");
        let ptr = unsafe { super::hvolt_run(argv.as_ptr(), cwd.as_ptr()) };
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { super::hvolt_free(ptr) };
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_ne!(value["code"], 0, "broken source must fail: {text}");
        assert_eq!(
            value["ok"], false,
            "a failing build cannot report ok: {text}"
        );
        assert!(
            value["error"].is_object(),
            "a failing build carries a terminal error: {text}"
        );
    }

    fn copy_tree(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.path().is_dir() {
                std::fs::create_dir_all(&target)?;
                copy_tree(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), &target)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod terminal_tests {
    /// A device leaf hands its terminal verdict through `dispatch`, so the status the process
    /// would exit with and the envelope's `exit_code`/`error` are one fact, never two.
    #[test]
    fn a_terminal_error_becomes_the_envelope_failure() {
        let error = crate::support::result::Error::new(
            crate::support::result::Code::new("DEVICE.NOT_CONFIGURED").expect("registered family"),
            "no device configured",
        );
        let text = super::finish(
            &["device".to_string(), "shell".to_string()],
            error.exit_code(),
            String::new(),
            crate::ffi::report::Report::default(),
            std::time::Duration::ZERO,
            Some(error),
        );
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["code"], 3);
        assert_eq!(value["exit_code"], 3);
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], "DEVICE.NOT_CONFIGURED");
        assert_eq!(value["error"]["stage"], "resolve");
    }
}
