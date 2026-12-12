// Build: the build chain — pack, native compile, ArkTS/ABC, resources, HAP assembly.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::AtomicI32;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::Once;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// SIGINT is an operator stopping the build, not a build verdict: leave with the shell's
/// interrupt status (128 + 2), never 0 and never a generic failure.
const INTERRUPT_EXIT: i32 = 130;
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
static SIGNAL_WRITE: AtomicI32 = AtomicI32::new(-1);
#[cfg(unix)]
static INSTALL: Once = Once::new();

/// Directories `--watch` does not look at: build products and stores a build does not read.
const WATCH_SKIPPED_DIRECTORIES: &[&str] = &[
    "build",
    "output",
    "node_modules",
    "oh_modules",
    "vendor",
    ".hvigor",
    ".git",
    "target",
    ".scratch",
    "signing",
];
/// Extensions `--watch` treats as project input (sources, configs, resources metadata).
const WATCH_EXTENSIONS: &[&str] = &["ets", "ts", "json", "json5", "toml", "hml", "css", "hbp"];

/// `--analyze`'s mode, from the reference's `process-build-analyze-mode.js`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnalyzeMode {
    Normal,
    Advanced,
}

impl AnalyzeMode {
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Advanced => "advanced",
        }
    }
}

/// One build, repeated when `--watch` asks for it.
///
/// `watch` is the landing of hvigor's `--watch`: after a build the CLI snapshots the project's
/// inputs and re-runs the whole chain when one changes. The reference reruns only the tasks whose
/// snapshots changed, which needs the task graph hvolt does not have; the observable half — the
/// artifacts refresh on an edit — is what is reproduced; the task-graph half is out of scope.
///
/// `analyze` is the landing of `--analyze[=<mode>]`: after the build it writes
/// `.hvigor/report/report-<buildId>.json` with the reference's top-level keys
/// (`version`/`ppid`/`events`/`workLog`). Events are stage-level because hvolt has no task
/// proxies; the file's location and shape are the reference's, the granularity is the boundary.
pub(crate) fn build(product: Option<String>, watch: bool, analyze: Option<String>) {
    let project = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mode = analyze_mode(analyze.as_deref());
    loop {
        let started = SystemTime::now();
        let began = std::time::Instant::now();
        match build_once(&project, product.as_deref(), started) {
            Ok(()) => {
                if let Some(mode) = mode {
                    write_analyze_report(&project, mode, started, began.elapsed());
                }
                // One JSON answer per build. `--watch` repeats the build, so it keeps the
                // empty-envelope fallback instead of printing one object per rebuild.
                if !watch && crate::support::cli::json_requested() {
                    if let Some(data) = build_payload(&project) {
                        crate::support::cli::emit(
                            &crate::support::result::Envelope::new("build")
                                .with_duration_ms(began.elapsed().as_millis() as u64)
                                .with_data(data),
                        );
                    }
                }
            }
            Err(error) if watch => crate::support::cli::report(&error),
            Err(error) => crate::support::cli::report_and_exit(error),
        }
        if !watch {
            break;
        }
        let snapshot = source_snapshot(&project);
        eprintln!("… watching for changes (ctrl-c stops)");
        if !wait_for_change(&project, &snapshot) {
            break;
        }
        eprintln!("↻ change detected, rebuilding");
    }
}

/// The `build.data` payload: the entry package the chain wrote, the entry abc's record and
/// source-unit counts, and the stages this run really finished.
///
/// Every field is read from disk or from the run's own report (`ffi::report`); a fact that
/// cannot be measured is left out of the object instead of being invented.
pub(crate) fn build_payload(project: &Path) -> Option<serde_json::Value> {
    let report = crate::ffi::report::peek();
    let stages: Vec<serde_json::Value> = report
        .stages
        .iter()
        .map(|stage| serde_json::json!({ "id": stage.id(), "ms": stage.ms(), "ok": stage.ok() }))
        .collect();
    let output = entry_package(project)?;
    let bytes = std::fs::read(&output).ok()?;
    let mut data = serde_json::json!({
        "output": output.display().to_string(),
        "bytes": u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        "sha256": sha256_hex(&bytes),
        "stages": stages,
    });
    // The entry package's abc is where the compile stage's records land; reading it back is
    // the same measurement `hvolt abc-records` prints, not a counter carried alongside.
    if let Some((records, units)) = abc_metrics(project) {
        if let Some(object) = data.as_object_mut() {
            object.insert("records".to_string(), serde_json::json!(records));
            object.insert("units".to_string(), serde_json::json!(units));
        }
    }
    Some(data)
}

/// The entry package a build wrote: the signed one when the sign pass ran, otherwise the
/// unsigned package the pack stage left in `build/`.
fn entry_package(project: &Path) -> Option<PathBuf> {
    use crate::build::deps::pipeline;
    if let Ok(mut packages) = pipeline::find_signed_packages(project) {
        if let Some(index) = packages
            .iter()
            .position(|path| path.extension().is_some_and(|ext| ext == "hap"))
        {
            return Some(packages.remove(index));
        }
        if let Some(first) = packages.into_iter().next() {
            return Some(first);
        }
    }
    pipeline::find_unsigned_hap(project)
}

/// `(records, units)` of the entry package's abc: records read back from the file, units the
/// number of distinct source files those records attribute to (the compile's own carrier).
fn abc_metrics(project: &Path) -> Option<(u64, u64)> {
    let abc = project.join("build/hvolt-out/ets/modules.abc");
    let records = crate::build::compile::abc_records::read(&abc).ok()?;
    let files: std::collections::BTreeSet<&str> = records
        .iter()
        .filter_map(|record| record.file.as_deref())
        .collect();
    Some((
        u64::try_from(records.len()).unwrap_or(u64::MAX),
        u64::try_from(files.len()).unwrap_or(u64::MAX),
    ))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A synthetic `build.data` for the registry's shape gate: a real build needs an SDK and a
/// project, so the gate validates this sample instead of a payload copy.
#[cfg(test)]
pub(crate) fn sample_data() -> serde_json::Value {
    serde_json::json!({
        "output": "output/default/entry-signed.hap",
        "bytes": 2_698_717,
        "sha256": "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9",
        "records": 128,
        "units": 42,
        "stages": [
            { "id": "resolve", "ms": 31, "ok": true },
            { "id": "native", "ms": 2, "ok": true },
            { "id": "imports", "ms": 5, "ok": true },
            { "id": "compile", "ms": 420, "ok": true },
            { "id": "pack", "ms": 118, "ok": true },
        ],
    })
}

/// One pass of the build chain, returning the failure instead of exiting so `--watch` can keep
/// watching after a failed rebuild (the reference's watcher does the same).
fn build_once(
    project: &Path,
    product: Option<&str>,
    started: SystemTime,
) -> Result<(), crate::support::result::Error> {
    // The project model is the build's first precondition. Naming it here keeps the status a
    // precondition (4) instead of the chain's compile failure (5) when the file is simply absent.
    let config_path = project.join("hvolt.toml");
    if !config_path.is_file() {
        return Err(config_error(format!(
            "no {} here — run `hvolt init` in an empty directory, or cd into a project",
            config_path.display()
        )));
    }
    arm_interrupt_guard();
    // A killed build can leave a lock or a half-unpacked dependency behind; sweeping before the
    // chain starts keeps the cache from growing one leftover per crash. A failure here is not
    // fatal: the build can still proceed with what is already installed.
    let _ = crate::build::deps::registry::sweep_leftovers();
    // The declaration documents a module carries and the id map a previous build left, judged
    // before the chain compiles anything: they are the documents the reference's own pre-build
    // tasks read (`configcheck`, `syscapcheck`, and the HAR deduplicate id map `rescheck`
    // judges; see `build::compile::{config_check, syscap_check, res_check}`).
    check_declaration_documents(project)
        .and_then(|()| check_id_maps(project))
        .map_err(config_error)?;
    match crate::build::deps::pipeline::build_and_sign(Path::new("."), product) {
        Ok(()) if !interrupted() => {}
        Ok(()) => leave_interrupted(project, started),
        Err(e) if interrupted() => {
            let _ = e;
            leave_interrupted(project, started);
        }
        Err(e) => return Err(build_error(e)),
    }
    // The resource stage handed restool an id map; judge it before the build answers success.
    check_id_maps(project).map_err(config_error)
}

/// A gate that ran before the chain touched an artifact: a project document or id map is not
/// what the build needs. It is a precondition (exit 4), not a compile failure.
fn config_error(message: String) -> crate::support::result::Error {
    crate::support::result::Error::new(code("BUILD.CONFIG"), message)
}

/// The chain's own terminal failure: it ran and the artifact is wrong (exit 5).
fn build_error(message: String) -> crate::support::result::Error {
    crate::support::result::Error::new(code("BUILD.FAILED"), message)
}

/// One registered code, by its literal.
fn code(text: &str) -> crate::support::result::Code {
    crate::support::result::Code::new(text)
        .unwrap_or_else(|_| crate::support::result::Code::internal())
}

/// Parse `--analyze[=<mode>]` with the reference's mode names; `false` disables the report.
fn analyze_mode(mode: Option<&str>) -> Option<AnalyzeMode> {
    match mode.map(str::trim) {
        None => None,
        Some("") | Some("normal") => Some(AnalyzeMode::Normal),
        Some("advanced") | Some("ultrafine") => Some(AnalyzeMode::Advanced),
        Some("false") => None,
        Some(other) => crate::support::cli::fail(
            "CLI.USAGE",
            format!(
                "unknown --analyze mode '{other}' (expected normal, advanced, ultrafine or false)"
            ),
        ),
    }
}

/// Write the analysis artifact where the reference writes its own (`--analyze`'s landing).
fn write_analyze_report(project: &Path, mode: AnalyzeMode, started: SystemTime, elapsed: Duration) {
    let millis = started
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0);
    let duration = elapsed.as_millis() as u64;
    let report = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "ppid": std::process::id(),
        "mode": mode.label(),
        "buildId": millis,
        "events": [{
            "name": "build",
            "startTime": millis,
            "duration": duration,
        }],
        "workLog": [{
            "message": "hvolt build",
            "duration": duration,
        }],
    });
    let directory = project.join(".hvigor").join("report");
    if let Err(error) = std::fs::create_dir_all(&directory) {
        eprintln!("✗ analyze: create {}: {error}", directory.display());
        return;
    }
    let path = directory.join(format!("report-{millis}.json"));
    match serde_json::to_string_pretty(&report) {
        Ok(text) => match std::fs::write(&path, text) {
            Ok(()) => eprintln!("  report {}", path.display()),
            Err(error) => eprintln!("✗ analyze: write {}: {error}", path.display()),
        },
        Err(error) => eprintln!("✗ analyze: encode report: {error}"),
    }
}

/// The watched project inputs: `(mtime, size)` per file, so an edit or a touch both count.
fn source_snapshot(project: &Path) -> BTreeMap<PathBuf, (u64, u64)> {
    let mut snapshot = BTreeMap::new();
    collect_watched(project, &mut snapshot);
    snapshot
}

fn collect_watched(directory: &Path, snapshot: &mut BTreeMap<PathBuf, (u64, u64)>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            let skipped = path
                .file_name()
                .map(|name| WATCH_SKIPPED_DIRECTORIES.contains(&name.to_string_lossy().as_ref()))
                .unwrap_or(true);
            if !skipped {
                collect_watched(&path, snapshot);
            }
        } else if kind.is_file() {
            let watched = path
                .extension()
                .map(|extension| {
                    WATCH_EXTENSIONS
                        .contains(&extension.to_string_lossy().to_ascii_lowercase().as_str())
                })
                .unwrap_or(false);
            if watched {
                if let Ok(metadata) = entry.metadata() {
                    let modified = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                        .map(|since| since.as_millis() as u64)
                        .unwrap_or(0);
                    snapshot.insert(path, (modified, metadata.len()));
                }
            }
        }
    }
}

/// Block until a watched input changes; `false` when SIGINT asked the loop to stop.
fn wait_for_change(project: &Path, snapshot: &BTreeMap<PathBuf, (u64, u64)>) -> bool {
    loop {
        if interrupted() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(400));
        if &source_snapshot(project) != snapshot {
            return true;
        }
    }
}

/// Judge the declaration documents a module carries, before the chain compiles anything.
///
/// Two of the reference's pre-build checks read a document the *project* wrote rather than one
/// the build generates, so they can run before the chain starts:
///
/// * the FA model's `config.json` against `configcheck`, with the lite or rich schema its own
///   device list selects (`hvigor-ohos-plugin/src/tasks/legacy-tasks/legacy-pre-build.js`).
/// * the module's `src/main/syscap.json` against `syscapcheck`, for an OpenHarmony runtime
///   (`hvigor-ohos-plugin/src/tasks/pre-build.js::sysCapValidate`).
///
/// A stage-model project carries neither document, so nothing is judged and the build proceeds;
/// a document that exists but cannot be read or parsed is a finding, not a silent pass. The
/// findings are recorded in `build::diagnostics` like every other stage's, and the console block
/// is what fails the build.
fn check_declaration_documents(project: &Path) -> Result<(), String> {
    use crate::build::compile::{config_check, syscap_check};
    let Ok(config) = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))
    else {
        // The chain reports an unreadable project model itself, with its own diagnostics.
        return Ok(());
    };
    let Some(sdk_root) = crate::sdk::manage::sdk_root() else {
        return Ok(());
    };
    let runtime_os = config.app.runtime_os.clone();
    let mut issues = Vec::new();
    let mut judged = Vec::new();
    for member in &config.app.members {
        let module_dir = project.join(member);
        if let Some(fa_config) = declaration_document(&module_dir, "config.json") {
            let findings = config_check::check_file(&sdk_root, &runtime_os, &fa_config);
            record_warnings(&findings.warnings);
            judged.push(format!("{} (configcheck)", fa_config.display()));
            issues.extend(findings.issues);
        }
        if let Some(syscap) = declaration_document(&module_dir, syscap_check::DOCUMENT) {
            if !syscap_check::applies(&runtime_os) {
                continue;
            }
            let findings = syscap_check::check_file(&sdk_root, &runtime_os, &syscap);
            record_warnings(&findings.warnings);
            judged.push(format!("{} (syscapcheck)", syscap.display()));
            issues.extend(findings.issues);
        }
    }
    if issues.is_empty() {
        return Ok(());
    }
    record_check_issues(&issues);
    Err(crate::build::artifacts::module_check::render_against(
        &issues,
        &format!("finding(s) against {}", judged.join(", ")),
    ))
}

/// The document a module declares, under the module's own source root.
///
/// The reference keeps these files at `<module>/src/main/<name>`: the module directory holds
/// `src/main`, and `src/main` is the module's source root (`hvigor` resolves the FA `config.json`
/// and `syscap.json` there). hvolt's own flat layout makes the member directory the source root
/// itself, so the same document sits at `<member>/<name>`. Both paths describe the module's source
/// root, and the first one that exists is the document; a module that declares neither is the
/// stage-model module this build writes.
fn declaration_document(module_dir: &Path, name: &str) -> Option<PathBuf> {
    let reference = module_dir.join("src").join("main").join(name);
    if reference.is_file() {
        return Some(reference);
    }
    let flat = module_dir.join(name);
    flat.is_file().then_some(flat)
}

/// Judge every resource id map the resource stage wrote (`rescheck`).
///
/// `res_compile` stages `ids_map/id_defined.json` and hands restool `--defined-ids`; restool then
/// keeps every id it finds there. The SDK ships the schema for that document
/// (`toolchains/rescheck/id_defines.json`), so the build validates what it hands restool instead
/// of trusting its own renderer: an id outside the schema's range, or two records claiming one
/// id, is a finding here rather than a resource the device cannot resolve.
fn check_id_maps(project: &Path) -> Result<(), String> {
    use crate::build::compile::res_check;
    let Some(sdk_root) = crate::sdk::manage::sdk_root() else {
        return Ok(());
    };
    let runtime_os = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))
        .map(|config| config.app.runtime_os.clone())
        .unwrap_or_else(|_| "HarmonyOS".to_string());
    let mut issues = Vec::new();
    for map in id_maps(&project.join("build")) {
        let findings = res_check::check_file(&sdk_root, &runtime_os, &map);
        record_warnings(&findings.warnings);
        issues.extend(findings.issues);
    }
    if issues.is_empty() {
        return Ok(());
    }
    record_check_issues(&issues);
    Err(crate::build::artifacts::module_check::render_against(
        &issues,
        "resource id map(s) do not satisfy the SDK's rescheck schema",
    ))
}

/// Every `ids_map/id_defined.json` under a build directory, sorted.
fn id_maps(build: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect_id_maps(build, &mut found);
    found.sort();
    found
}

fn collect_id_maps(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_id_maps(&path, out);
        } else if kind.is_file() && path.ends_with("ids_map/id_defined.json") {
            out.push(path);
        }
    }
}

/// Record one check's notes as warnings, and print them: the reference prints its `phone` note
/// the same way, as a warning that does not fail the build.
fn record_warnings(warnings: &[String]) {
    for warning in warnings {
        crate::build::diagnostics::record(crate::build::diagnostics::BuildDiagnostic::new(
            crate::build::diagnostics::Code::ConfigInvalid,
            crate::build::diagnostics::Severity::Warning,
            crate::build::diagnostics::Stage::Resolve,
            crate::build::diagnostics::Group::Resolve,
            warning.clone(),
        ));
        eprintln!("  ⚠ {warning}");
    }
}

/// Record every schema finding in the build's diagnostic pipeline: the file it belongs to, the
/// declaration path that writes it, and a cause carrying the expectation and the value found.
fn record_check_issues(issues: &[crate::build::artifacts::module_check::SchemaIssue]) {
    for issue in issues {
        crate::build::diagnostics::record_resolve(
            crate::build::diagnostics::Code::ConfigInvalid,
            Some(issue.file.clone()),
            0,
            0,
            Some(issue.field.clone()),
            format!("{}: {}", issue.document, issue.message),
            crate::build::diagnostics::Cause::parse(issue.detail()),
        );
    }
}

/// Exit through the interrupt path after cleaning this run's half-built output.
fn leave_interrupted(project: &Path, started: SystemTime) -> ! {
    cleanup_interrupted_build(project, started);
    eprintln!("interrupted");
    std::process::exit(interrupt_exit_code());
}

/// Install the one process-wide SIGINT guard.
///
/// The handler only records the flag and wakes the watcher through a non-blocking pipe: the
/// watcher (a normal thread) can then walk `/proc` and terminate every build child. Keeping the
/// kill outside the signal handler leaves `read`/`wait` interruptible and lets the build map the
/// final exit itself instead of dying mid-write.
#[cfg(unix)]
#[allow(unsafe_code)]
fn arm_interrupt_guard() {
    INSTALL.call_once(move || {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        let flags = unsafe { libc::fcntl(fds[1], libc::F_GETFL) };
        if flags >= 0 {
            unsafe {
                libc::fcntl(fds[1], libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        SIGNAL_WRITE.store(fds[1], Ordering::SeqCst);
        unsafe {
            libc::signal(libc::SIGINT, on_sigint as *const () as libc::sighandler_t);
        }
        let read_fd = fds[0];
        let _ = std::thread::Builder::new()
            .name("hvolt-sigint".to_string())
            .spawn(move || watch_for_interrupt(read_fd));
    });
}

/// Windows has no SIGINT handler to install: the console delivers Ctrl-C to every process
/// attached to it, so the build's children stop with the build. There is no `/proc` walk and no
/// half-built output to sweep from inside a handler, so the guard is a no-op here.
#[cfg(not(unix))]
fn arm_interrupt_guard() {}

#[cfg(unix)]
#[allow(unsafe_code)]
extern "C" fn on_sigint(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
    let fd = SIGNAL_WRITE.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = b"x";
        unsafe {
            libc::write(fd, byte.as_ptr() as *const libc::c_void, 1);
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn watch_for_interrupt(read_fd: i32) {
    let mut byte = [0u8; 1];
    loop {
        let n = unsafe { libc::read(read_fd, byte.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            break;
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
    }
    terminate_descendants();
}

/// Signal every descendant until it is gone: SIGINT first, then SIGTERM, then SIGKILL.
#[cfg(unix)]
#[allow(unsafe_code)]
fn terminate_descendants() {
    for round in 0..100 {
        let pids = descendants(std::process::id() as i32);
        if pids.is_empty() {
            return;
        }
        let signal = if round < 20 {
            libc::SIGINT
        } else if round < 60 {
            libc::SIGTERM
        } else {
            libc::SIGKILL
        };
        for pid in pids {
            unsafe {
                libc::kill(pid, signal);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Build children from `/proc/<pid>/task/<pid>/children`, recursively.
#[cfg(unix)]
fn descendants(root: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        let path = format!("/proc/{pid}/task/{pid}/children");
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for token in text.split_whitespace() {
            if let Ok(child) = token.parse::<i32>() {
                out.push(child);
                stack.push(child);
            }
        }
    }
    out
}

/// Remove this run's build output, keep artifacts that predate it, and sweep dependency locks.
fn cleanup_interrupted_build(project: &Path, started: SystemTime) {
    let build = project.join("build");
    let out = build.join("hvolt-out");
    for _ in 0..3 {
        if !out.exists() {
            break;
        }
        if std::fs::remove_dir_all(&out).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Ok(entries) = std::fs::read_dir(&build) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let new = entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|modified| modified >= started)
                .unwrap_or(false);
            if new {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let _ = crate::build::deps::registry::sweep_leftovers();
}

fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

fn interrupt_exit_code() -> i32 {
    if interrupted() {
        INTERRUPT_EXIT
    } else {
        1
    }
}

pub(crate) fn pack_hap(module_build: PathBuf, out: PathBuf, hvolt_out: bool) {
    let _ = hvolt_out;
    let inputs = crate::build::artifacts::hap_pack::inputs_from_hvolt_out(&module_build);
    match crate::build::artifacts::hap_pack::pack(&inputs, &out) {
        Ok(()) => println!("✓ packed {}", out.display()),
        Err(e) => {
            crate::support::cli::fail("BUILD.FAILED", e.to_string());
        }
    }
}

pub(crate) fn build_native(project: PathBuf, out: Option<PathBuf>) {
    let run = || -> Result<(), String> {
        let app = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))?;
        let (_modules, native) = crate::translator::discover_modules(&project, &app)
            .map_err(|e| format!("discover modules: {e}"))?;
        let sdk_root =
            crate::sdk::manage::sdk_root().ok_or_else(|| "no SDK root resolved".to_string())?;
        let default_out = project.join("build/hvolt-out/libs");
        let out_dir = out.unwrap_or(default_out);
        let native_names: Vec<(String, std::path::PathBuf)> = native
            .iter()
            .map(|(name, _)| {
                let dir = app
                    .dependencies
                    .get(name)
                    .and_then(|dep| dep.path.as_deref());
                let dir = dir
                    .map(|path| project.join(path))
                    .unwrap_or_else(|| project.join("libs").join(name));
                (name.clone(), dir)
            })
            .collect();
        let produced =
            crate::build::artifacts::native_compile::build_all(&sdk_root, &native_names, &out_dir)?;
        for p in &produced {
            println!("  lib {}", p.display());
        }
        println!(
            "✓ native built: {} files → {}",
            produced.len(),
            out_dir.display()
        );
        Ok(())
    };
    if let Err(e) = run() {
        crate::support::cli::fail("BUILD.FAILED", e.to_string());
    }
}

pub(crate) fn assemble_ets(ets_dir: PathBuf, out: PathBuf, bundle: String, module: String) {
    let result = (|| -> Result<(), String> {
        let kit_configs = crate::build::ets_assemble::sdk_kit_configs()?;
        let ts_root = std::env::temp_dir().join(format!("hvolt-ets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ts_root);
        let staged = [crate::build::ets_assemble::StageModule {
            name: &module,
            dir: &ets_dir,
            entry_file: "EntryAbility.ets",
            // The command assembles a bare ETS tree, not a configured module, so every
            // source under it is compiled.
            entries: &[],
            // A bare ETS tree assembled by this command is not a configured module, so it is
            // not a HAR.
            compile_har: false,
            main: None,
        }];
        let abc = crate::build::ets_assemble::assemble(
            &staged,
            &ts_root,
            &out,
            &crate::build::ets_assemble::AssembleOptions {
                bundle: &bundle,
                version: "1.0.0",
                // The command assembles a bare ETS tree, not a configured project: the profile
                // carries the values `AppFields` would derive for the `1.0.0` it names above.
                version_code: 1_000_000,
                bundle_type: "app",
                product: "default",
                target: "default",
                build_mode: "debug",
                build_version: None,
                kit_configs_dir: &kit_configs,
                compile_context_info: None,
                packages: &[],
                // Same supply as the product path (`pipeline.rs` hands `assemble_packages`
                // `compiler_target_api_version()`): the compile pin's plain level floored at
                // API26 (user ruling 2026-12-04), not the compatible pin read here before.
                target_api_version: crate::support::config::AppConfig::from_file(
                    &std::path::Path::new(".").join("hvolt.toml"),
                )
                .map(|cfg| cfg.app.compiler_target_api_version())
                .unwrap_or(26),
                debug: true,
            },
        )?;
        println!("✓ assembled {}", abc.display());
        Ok(())
    })();
    if let Err(e) = result {
        crate::support::cli::fail("BUILD.FAILED", e.to_string());
    }
}

/// Write an already-staged `.ts` tree as one `modules.abc`.
///
/// The tree is written the way `merge_abc` writes its output: every staged file is lowered into
/// its **own** program (one compile unit), the units are merged into one program, and the merged
/// file is read back and verified before the command answers. `build::compile::abc_merge` holds
/// the merge itself; its tests pin that merging N units writes exactly the bytes one program
/// holding the same N files writes, so the decomposition changes nothing about the artifact.
///
/// `file_threads` still has no effect: the units are lowered in this process and the merge is
/// what the external tool needed a thread pool for. The CLI flag is kept so existing
/// invocations keep parsing.
pub(crate) fn compile_abc(ts_root: PathBuf, out: PathBuf, _file_threads: u32) {
    // 编译前先核对每个具名 import 在源模块里确有对应导出。设备端只会在启动时
    // 报 "Cannot execute ark file ..."，那时拿不到原因，所以判据必须放在这里。
    if let Err(problem) = crate::build::imports::check(&ts_root) {
        crate::support::cli::fail(
            "BUILD.IMPORTS",
            format!("具名 import 解析失败:\n{}", problem),
        );
    }
    let result = (|| -> Result<String, String> {
        // The same supply the product path uses (`pipeline.rs` hands `assemble_packages`
        // `compiler_target_api_version()`): the compile pin's plain level floored at API26
        // (user ruling 2026-12-04). A bare staged tree names no project, so an unreadable
        // `hvolt.toml` keeps the supported floor 26, the supply's answer for an absent pin.
        let target_api_version = crate::support::config::AppConfig::from_file(
            &std::path::Path::new(".").join("hvolt.toml"),
        )
        .map(|cfg| cfg.app.compiler_target_api_version())
        .unwrap_or(26);
        let version = crate::aim::backend::abc::header::Version(
            crate::support::config::bc_version_for_api(target_api_version, "beta1")?,
        );
        let units = staged_units(&ts_root)?;
        let report = crate::build::compile::abc_merge::write(units, Some(version), &out)?;
        Ok(format!(
            "✓ merged {} (records={} units={} bytes={})",
            out.display(),
            report.records,
            report.units,
            report.bytes
        ))
    })();
    match result {
        Ok(line) => println!("{line}"),
        Err(e) => {
            crate::support::cli::fail("BUILD.IMPORTS", e.to_string());
        }
    }
}

/// Every staged source under `ts_root` as its own compile unit.
///
/// The tree is walked the way `program_emit::staged_files_in` walks it (sorted paths, `.ts` and
/// `.js`, symlinks skipped), and each file carries what `program_emit::StagedFile` carries: the
/// record name `abc_compile::record_name_from_ts` derives plus the module convention's version,
/// the language column, and the source-file carrier. The lowering is `ProgramLowering`, the same
/// one the whole-module route uses, so a unit is exactly one file of that route.
fn staged_units(
    ts_root: &Path,
) -> Result<Vec<crate::build::compile::abc_merge::MergeUnit>, String> {
    use crate::build::compile::abc_compile;
    use crate::build::compile::abc_merge::MergeUnit;
    let mut paths = Vec::new();
    collect_staged(ts_root, &mut paths);
    paths.sort();
    let mut units = Vec::new();
    for path in paths {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let rel = path
            .strip_prefix(ts_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let named = abc_compile::record_name_from_ts(ts_root, &path, "");
        let module = rel.split('/').next().unwrap_or("");
        let version = abc_compile::record_version(module, "");
        let record = if version.is_empty() {
            named
        } else {
            format!("{named}&{version}")
        };
        let Some(aim) = crate::build::lower::program_emit::lower_staged_text(&text) else {
            return Err(format!("{}: the source does not parse", path.display()));
        };
        let mut lowering = crate::aim::backend::abc::lower::ProgramLowering::new();
        lowering
            .push(&aim, &record)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut program = lowering.finish().program;
        // The carriers the build's filesInfo columns supply (`program_emit::StagedFile`).
        let language = if rel.ends_with(".js") || rel.contains("generated/r/") {
            3
        } else {
            4
        };
        let source_file = rel
            .split_once('/')
            .map(|(_, rest)| rest.to_string())
            .unwrap_or_else(|| rel.clone());
        program.source_langs.insert(record.clone(), language);
        program.source_texts.insert(record.clone(), text);
        program.source_files.insert(record.clone(), source_file);
        units.push(MergeUnit {
            source: path.display().to_string(),
            program,
        });
    }
    Ok(units)
}

/// Every `.ts`/`.js` under a staged tree, depth first and in name order.
fn collect_staged(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        let Ok(kind) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if kind.is_dir() {
            collect_staged(&path, out);
        } else if kind.is_file()
            && matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("ts") | Some("js")
            )
        {
            out.push(path);
        }
    }
}

pub(crate) fn abc_records(path: PathBuf) {
    crate::build::compile::abc_records::run(&path);
}

pub(crate) fn res_compile(project: PathBuf, module: String, out: Option<PathBuf>) {
    let run = || -> Result<(), String> {
        let declared = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))?;
        let app = declared.with_product(declared.default_product_name())?;
        let (modules, _native) = crate::translator::discover_modules(&project, &app)
            .map_err(|e| format!("discover modules: {e}"))?;
        let module_cfg = pick_module(&modules, &module)?;
        let module_dir = modules
            .iter()
            .find(|(_, cfg)| cfg.module.name == module_cfg.module.name)
            .map(|(dir, _)| dir.clone())
            .or_else(|| modules.first().map(|(dir, _)| dir.clone()))
            .ok_or_else(|| "no modules found in hvolt.toml".to_string())?;
        let default_out = project.join("build/hvolt-out/res");
        let out_dir = out.unwrap_or(default_out);
        let env = crate::sdk::manage::detect("")?;
        let api = crate::build::deps::sdk_facts::compatible_api(&app.app.compatible_sdk_version)
            .unwrap_or_default();
        let facts = crate::build::deps::sdk_facts::SdkFacts::detect(&env.ohos_sdk, api)?;
        let table = crate::build::artifacts::res_compile::run(
            &project,
            &project.join(&module_dir),
            module_cfg,
            &app,
            &out_dir,
            "debug",
            &facts,
        )?;
        println!("✓ resources compiled: {}", table.display());
        Ok(())
    };
    if let Err(e) = run() {
        crate::support::cli::fail("BUILD.FAILED", e.to_string());
    }
}

pub(crate) fn assemble_hap(project: PathBuf, module: String, out: Option<PathBuf>) {
    if let Err(e) = crate::build::artifacts::assemble_hap::run(&project, &module, out.as_deref()) {
        crate::support::cli::fail("BUILD.FAILED", e.to_string());
    }
}

#[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
pub(crate) fn render_module_json(
    project: PathBuf,
    res_table: PathBuf,
    module: String,
    build_mode: String,
    compile_sdk_version: String,
    api_release_type: String,
    pack_info: bool,
    pkg_context: bool,
) {
    let run = || -> Result<(), String> {
        let declared = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))?;
        let app = declared.with_product(declared.default_product_name())?;
        let (modules, native) = crate::translator::discover_modules(&project, &app)
            .map_err(|e| format!("discover modules: {e}"))?;
        let (module_dir, module_cfg) = match modules
            .iter()
            .find(|(m, _)| module.is_empty() || m == &module)
        {
            Some((m, c)) => (m.clone(), c),
            None => return Err(format!("module '{}' not found", module)),
        };
        let text = std::fs::read_to_string(&res_table)
            .map_err(|e| format!("read {}: {}", res_table.display(), e))?;
        let ids = crate::build::compile::ets_resources::parse_table(&text);
        let dependencies =
            crate::build::artifacts::module_json::module_dependencies(&project, &app, module_cfg);
        let out = crate::build::artifacts::module_json::render(
            &crate::build::artifacts::module_json::RenderInput {
                app: &app,
                module: module_cfg,
                module_dir: Some(std::path::Path::new(&module_dir)),
                ids: &ids,
                build_mode: &build_mode,
                compile_sdk_version: &compile_sdk_version,
                api_release_type: &api_release_type,
                virtual_machine: "",
                has_insight_intent: false,
                has_route_map: !module_cfg.module.router_map.is_empty(),
                dependencies: &dependencies,
            },
        );
        let formatted =
            serde_json::to_string_pretty(&out).map_err(|e| format!("serialize: {e}"))?;
        println!("{formatted}");
        if pkg_context {
            let pc = crate::build::artifacts::pkg_context::render(
                &crate::build::artifacts::pkg_context::PkgContextInput {
                    module_name: &module_dir,
                    project_dir: &project,
                    native_deps: &native,
                    own_entry_path: if module_cfg.module.is_hsp() {
                        ""
                    } else {
                        "src/main/"
                    },
                    ets_deps: &[],
                    packages: &[],
                    app: &app,
                },
            );
            let pc_formatted = serde_json::to_string_pretty(&pc)
                .map_err(|e| format!("serialize pkgContextInfo: {e}"))?;
            println!("{}", pc_formatted);
        }
        if pack_info {
            let pi = crate::build::artifacts::pack_info::render(
                &crate::build::artifacts::pack_info::PackInput {
                    module_dir: Some(std::path::Path::new(&module_dir)),
                    module_name: &module_dir,
                    module: module_cfg,
                    app: &app,
                    product: app
                        .resolved
                        .as_ref()
                        .map(|product| product.name.as_str())
                        .unwrap_or("default"),
                    build_mode: &build_mode,
                    compile_sdk_version: &compile_sdk_version,
                    api_release_type: &api_release_type,
                    virtual_machine: "",
                    has_insight_intent: false,
                    ids: &ids,
                    dependencies: &dependencies,
                },
            );
            let pi_formatted = serde_json::to_string_pretty(&pi)
                .map_err(|e| format!("serialize pack.info: {e}"))?;
            println!("{}", pi_formatted);
        }
        Ok(())
    };
    if let Err(e) = run() {
        crate::support::cli::fail("BUILD.FAILED", e.to_string());
    }
}

pub(crate) fn transpile_ets(
    input: PathBuf,
    kit_configs: Option<PathBuf>,
    bundle: Option<String>,
    module: Option<String>,
    page: Option<String>,
) {
    let result = (|| -> Result<(), String> {
        let src = std::fs::read_to_string(&input)
            .map_err(|e| format!("read {}: {}", input.display(), e))?;
        let dirs = match kit_configs {
            Some(d) => vec![d],
            None => crate::build::ets_assemble::sdk_kit_configs()?,
        };
        let route = match (&bundle, &module, &page) {
            (Some(b), Some(m), Some(p)) => Some(crate::build::lower::ets_transpile::RouteInfo {
                bundle: b,
                module: m,
                page: p,
                compile_har: false,
            }),
            _ => None,
        };
        let out = crate::build::lower::ets_transpile::transpile(
            &src,
            &crate::build::lower::ets_transpile::TranspileOptions {
                kit_config_dirs: &dirs,
                project_builders: &[],
                route,
            },
        )?;
        print!("{}", out.text());
        Ok(())
    })();
    if let Err(e) = result {
        crate::support::cli::fail("BUILD.FAILED", e.to_string());
    }
}

pub(crate) fn compile_ets(
    input: PathBuf,
    out: Option<PathBuf>,
    bundle: String,
    module: String,
    page: String,
    res_table: Option<PathBuf>,
) {
    // 与 `transpile-ets` 同一个入口：命令行编译不另起一套展开实现。
    let result = (|| -> Result<String, String> {
        let src = std::fs::read_to_string(&input)
            .map_err(|e| format!("read {}: {}", input.display(), e))?;
        let dirs = crate::build::ets_assemble::sdk_kit_configs()?;
        let mut js = crate::build::lower::ets_transpile::transpile(
            &src,
            &crate::build::lower::ets_transpile::TranspileOptions {
                kit_config_dirs: &dirs,
                project_builders: &[],
                route: Some(crate::build::lower::ets_transpile::RouteInfo {
                    bundle: &bundle,
                    module: &module,
                    page: &page,
                    compile_har: false,
                }),
            },
        )?
        .text();
        // `$r('app.…')` 在转译完成后再换成运行时可解析的 id：转译阶段它是普通调用，
        // 不会被子块识别成组件参数。
        if let Some(path) = &res_table {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("read {}: {}", path.display(), e))?;
            let table = crate::build::compile::ets_resources::parse_table(&text);
            let (rewritten, missing) =
                crate::build::compile::ets_resources::rewrite(&js, &table, &bundle, &module);
            js = rewritten;
            if !missing.is_empty() {
                return Err(format!("$r 未解析: {}", missing.join(", ")));
            }
        }
        Ok(js)
    })();
    match result {
        Ok(js) => match out {
            Some(path) => match std::fs::write(&path, &js) {
                Ok(()) => println!("✓ wrote {}", path.display()),
                Err(e) => {
                    crate::support::cli::fail("IO", format!("write {}: {}", path.display(), e));
                }
            },
            None => print!("{js}"),
        },
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    }
}

/// Pick the module to build: explicit name, else the first member.
fn pick_module<'a>(
    modules: &'a [(String, crate::support::config::ModuleConfig)],
    module: &str,
) -> Result<&'a crate::support::config::ModuleConfig, String> {
    if module.is_empty() {
        modules
            .first()
            .map(|(_, m)| m)
            .ok_or_else(|| "no modules found in hvolt.toml".to_string())
    } else {
        modules
            .iter()
            .find(|(n, _)| n == module)
            .map(|(_, m)| m)
            .ok_or_else(|| format!("module {module} not found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupt_maps_to_130_and_a_normal_failure_to_1() {
        INTERRUPTED.store(true, Ordering::SeqCst);
        assert!(interrupted());
        assert_eq!(interrupt_exit_code(), 130);
        INTERRUPTED.store(false, Ordering::SeqCst);
        assert!(!interrupted());
        assert_eq!(interrupt_exit_code(), 1);
    }

    #[test]
    fn cleanup_removes_this_runs_output_and_keeps_older_packages() {
        let root = std::env::temp_dir().join(format!("hvolt-sigint-clean-{}", std::process::id()));
        let build = root.join("build");
        std::fs::create_dir_all(build.join("hvolt-out")).unwrap();
        std::fs::write(build.join("hvolt-out/partial"), b"x").unwrap();
        let started = SystemTime::now();
        let old = build.join("old-signed.hap");
        std::fs::write(&old, b"old").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(started - Duration::from_secs(60))
            .unwrap();
        let new = build.join("new-unsigned.hap");
        std::fs::write(&new, b"new").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&new)
            .unwrap()
            .set_modified(started + Duration::from_secs(1))
            .unwrap();
        cleanup_interrupted_build(&root, started);
        assert!(!build.join("hvolt-out").exists());
        assert!(!new.exists());
        assert!(old.exists(), "a package from an earlier build survives");
        let _ = std::fs::remove_dir_all(&root);
    }
}
