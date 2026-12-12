// Project: init, import, doctor, clean, check, reports, parse checks, language server.
use std::path::{Path, PathBuf};

use crate::support::result::{Code, Envelope, Error};

pub(crate) fn init(name: String) {
    // validate the GENERATED bundle segment against the official
    // schema semantics, not the raw name charset — and keep nested
    // paths working (scaffold.plan takes the basename;
    // the previous charset check both missed _abc/abc_ and locked
    // `init examples/test-app`)
    if let Err(e) = crate::project::scaffold::validate_project_name(&name) {
        crate::support::cli::fail("CLI.USAGE", e.to_string());
    }
    crate::project::scaffold::init(&name);
    println!("✓ Created hvolt project: {}/", name);
    println!("  Next: cd {} && hvolt build", name);
}

pub(crate) fn migrate(from: Option<PathBuf>, out: Option<PathBuf>, dry_run: bool) {
    if let Err(e) = crate::project::import::run(from.as_deref(), out.as_deref(), dry_run) {
        crate::support::cli::fail("IO", e.to_string());
    }
}

pub(crate) fn dep(action: crate::support::cli::DepAction) {
    match action {
        crate::support::cli::DepAction::Sync { project } => sync_deps(project),
        crate::support::cli::DepAction::Fetch {
            project,
            package,
            version,
        } => fetch_deps(project, package, version),
    }
}

/// `hvolt dep sync`: registry packages on disk → `deps/<scope>/<name>/`.
fn sync_deps(project: Option<PathBuf>) {
    let dir = project.unwrap_or_else(|| PathBuf::from("."));
    match crate::project::dep_sync::sync(&dir) {
        Ok((moved, locked)) if moved.is_empty() => {
            println!("{locked} vendored package(s) recorded in hvolt.lock; nothing to move")
        }
        Ok((moved, locked)) => {
            for item in &moved {
                println!(
                    "✓ {} → {} (from {})",
                    item.package,
                    item.dest,
                    item.from.display()
                );
            }
            println!(
                "{} package(s) moved into vendor/, {locked} recorded in hvolt.lock",
                moved.len()
            );
        }
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    }
}

pub(crate) fn doctor(product: Option<String>) {
    let started = std::time::Instant::now();
    let rep = crate::project::doctor::run(std::path::Path::new("."), product.as_deref());
    let status = rep.finish();
    if crate::support::cli::json_requested() {
        let (errors, warnings) = rep.counts();
        let data = crate::project::doctor::payload(errors, warnings, &rep.findings());
        let mut envelope = Envelope::new("doctor")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(data);
        // The envelope's `ok`/`exit_code` and the process status are one answer: a gate that
        // found something carries the finding code, so `--json` cannot answer "ok" while the
        // process exits non-zero.
        if status != 0 {
            let code = Code::new("GATE.FINDINGS").unwrap_or_else(|_| Code::internal());
            envelope = envelope.fail(Error::new(
                code,
                format!("doctor found {errors} error(s) and {warnings} warning(s)"),
            ));
        }
        crate::support::cli::emit(&envelope);
    }
    if status != 0 {
        crate::support::cli::exit_with_code("GATE.FINDINGS");
    }
}

pub(crate) fn clean() {
    let build_dir = std::path::Path::new(".").join("build");
    let removed = build_dir.exists();
    if removed {
        std::fs::remove_dir_all(&build_dir).expect("clean build dir");
    }
    if crate::support::cli::json_requested() {
        crate::support::cli::emit(&Envelope::new("clean").with_data(serde_json::json!({
            "removed": removed,
            "path": build_dir.display().to_string(),
        })));
    } else if removed {
        println!("✓ Cleaned build/");
    } else {
        println!("✓ Already clean (no build/)");
    }
}

/// Print a `resources.index` as JSON: the structure the oracle compares.
///
/// Two builds of one project must agree on what the index *says* — every config, every
/// `(type, name)` entry, its value bytes, and which entries share an id — while the id numbers
/// themselves are the producing tool's business (the reference numbers resources in its own
/// order, see `compare-artifacts.py`).
pub(crate) fn index_dump(file: PathBuf) {
    let data = match std::fs::read(&file) {
        Ok(data) => data,
        Err(error) => {
            crate::support::cli::fail("IO", format!("{}: {error}", file.display()));
        }
    };
    let index = match crate::build::artifacts::res_index::parse(&data) {
        Ok(index) => index,
        Err(error) => {
            crate::support::cli::fail("IO", format!("{}: {error}", file.display()));
        }
    };
    let mut out = String::new();
    out.push_str("{\"version\":");
    out.push_str(&json_string(&index.version));
    out.push_str(",\"configs\":[");
    for (at, config) in index.configs.iter().enumerate() {
        if at > 0 {
            out.push(',');
        }
        out.push_str("{\"qualifiers\":[");
        for (pos, qualifier) in config.qualifiers.iter().enumerate() {
            if pos > 0 {
                out.push(',');
            }
            out.push_str(&format!("[{},{}]", qualifier.kind, qualifier.value));
        }
        out.push_str("],\"entries\":[");
        for (pos, entry) in config.entries.iter().enumerate() {
            if pos > 0 {
                out.push(',');
            }
            // The value is compared by digest, not by length: two values of the same length
            // are not the same value.
            let digest = {
                use sha2::{Digest, Sha256};
                let mut hasher = Sha256::new();
                hasher.update(&entry.value);
                format!("{:x}", hasher.finalize())
            };
            out.push_str(&format!(
                "{{\"id\":{},\"type\":\"{:?}\",\"name\":{},\"value\":{},\"value_len\":{}}}",
                entry.id,
                entry.kind,
                json_string(&entry.name),
                json_string(&digest[..16]),
                entry.value.len()
            ));
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    println!("{out}");
}

/// A JSON string literal for `text` (the output never carries control bytes: names and version
/// strings, both read from the file's own pool).
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// The flags one `check` call carries. A struct instead of eight positional arguments keeps the
/// mode count and the dispatch readable as modes are added: `--filecheck` is a field, not a
/// seventh boolean parameter.
pub(crate) struct CheckArgs {
    pub(crate) package: Option<PathBuf>,
    pub(crate) size_limit: Option<u64>,
    pub(crate) fmt: bool,
    pub(crate) tidy: bool,
    pub(crate) syscap: Option<String>,
    pub(crate) filecheck: Option<PathBuf>,
    pub(crate) path: Option<PathBuf>,
}

pub(crate) fn check(args: CheckArgs) {
    let json = crate::support::cli::json_requested();
    let CheckArgs {
        package,
        size_limit,
        fmt,
        tidy,
        syscap,
        filecheck,
        path,
    } = args;
    let modes = usize::from(fmt)
        + usize::from(tidy)
        + usize::from(syscap.is_some())
        + usize::from(filecheck.is_some());
    if modes > 1 {
        crate::support::cli::fail(
            "CLI.USAGE",
            "--fmt, --tidy, --syscap and --filecheck are mutually exclusive",
        );
    }
    if modes == 0 {
        if path.is_some() || json {
            crate::support::cli::fail(
                "CLI.USAGE",
                "--path needs --fmt, --tidy, --syscap or --filecheck",
            );
        }
    } else if package.is_some() {
        crate::support::cli::fail(
            "CLI.USAGE",
            "--fmt/--tidy/--syscap/--filecheck take --path, not a package positional",
        );
    }
    if fmt {
        run_fmt(path);
        return;
    }
    if tidy {
        run_tidy(path);
        return;
    }
    if let Some(query) = syscap {
        run_syscap(&query);
        return;
    }
    if let Some(check_file) = filecheck {
        run_filecheck(&check_file, path.as_deref());
        return;
    }
    // Source-level names first: the package gate only sees files, and a package can be perfectly
    // well formed while a file inside it calls a name that was never imported.
    if crate::build::stage::semantic_check::enabled() {
        let (diagnostics, read, skipped) =
            crate::build::stage::semantic_check::check_sources(std::path::Path::new("."));
        for diagnostic in &diagnostics {
            println!(
                "{}:{}:{}: error: {}",
                diagnostic.file, diagnostic.line, diagnostic.column, diagnostic.message
            );
        }
        if skipped > 0 {
            println!(
                "semantic: {read} source(s), {skipped} not readable without lowering \
                 (checked during build)"
            );
        }
        if !diagnostics.is_empty() {
            crate::support::cli::fail(
                "GATE.FINDINGS",
                format!("{} undefined identifier(s)", diagnostics.len()),
            );
        }
    }
    if let Err(e) = crate::project::check::check_package(
        std::path::Path::new("."),
        package.as_deref(),
        size_limit,
    ) {
        crate::support::cli::fail("GATE.FINDINGS", e.to_string());
    }
}

/// `check --filecheck <CHECK_FILE> --path <INPUT>`: the FileCheck verdict, decided in process.
///
/// The engine (`analyze::filecheck`) owns every semantic; this adapter only reads the two files,
/// projects the verdict into the payload and picks the status: 0 when every directive holds,
/// `CHECK.FILECHECK` (exit 5) on the first mismatch, `CLI.USAGE` (exit 2) when a file cannot be
/// read. Nothing is written and no process is spawned.
fn run_filecheck(check_file: &Path, input_file: Option<&Path>) {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let Some(input_file) = input_file else {
        // clap's `requires = "path"` refuses this on the command line first; the guard keeps a
        // programmatic caller from handing the engine no input at all.
        report_usage(
            usage_error("--filecheck needs --path <input file>"),
            started,
        );
    };
    let outcome = match filecheck_outcome(check_file, input_file) {
        Ok(outcome) => outcome,
        Err(error) => report_usage(error, started),
    };
    if json {
        let mut envelope = Envelope::new("check")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(outcome.data);
        if let Some(error) = outcome.error {
            envelope = envelope.fail(error);
        }
        crate::support::cli::emit(&envelope);
        if !envelope.ok() {
            crate::support::cli_exit(envelope.exit_code());
        }
        return;
    }
    match &outcome.error {
        None => println!(
            "FileCheck: {} of {} directive(s) hold, {} input line(s), {} bytes [{}]",
            number(&outcome.data, "matched"),
            number(&outcome.data, "directives"),
            number(&outcome.data, "input_lines"),
            number(&outcome.data, "input_bytes"),
            outcome.data["input_file"].as_str().unwrap_or_default()
        ),
        Some(error) => {
            crate::support::cli::report(error);
            crate::support::cli_exit(error.exit_code());
        }
    }
}

/// A JSON unsigned field as text, for the human summary line only.
fn number(data: &serde_json::Value, key: &str) -> String {
    data[key]
        .as_u64()
        .map(|value| value.to_string())
        .unwrap_or_default()
}

/// One FileCheck verdict as the CLI answers it: the payload always, the terminal error on a
/// mismatch. Reading either file is the only way to fail here, and that is a usage gap.
#[derive(Debug)]
pub(crate) struct FilecheckOutcome {
    pub(crate) data: serde_json::Value,
    pub(crate) error: Option<Error>,
}

/// Read the check file and its input, then project the engine's verdict. `Err` is a usage gap:
/// the run never reached the engine, so no verdict exists and no payload is published.
pub(crate) fn filecheck_outcome(
    check_file: &Path,
    input_file: &Path,
) -> Result<FilecheckOutcome, Error> {
    let check = std::fs::read_to_string(check_file).map_err(|error| {
        usage_error(format!(
            "cannot read check file `{}`: {error}",
            check_file.display()
        ))
    })?;
    let input = std::fs::read_to_string(input_file).map_err(|error| {
        usage_error(format!(
            "cannot read input file `{}`: {error}",
            input_file.display()
        ))
    })?;
    Ok(filecheck_outcome_of(check_file, input_file, &check, &input))
}

/// The pure half: one (check, input) pair in, one payload plus verdict out. The skill sample and
/// every real run come through here, so a copy of the payload cannot drift from what prints.
fn filecheck_outcome_of(
    check_file: &Path,
    input_file: &Path,
    check: &str,
    input: &str,
) -> FilecheckOutcome {
    use crate::cli::analyze::kit::filecheck;

    let check_file = check_file.display().to_string();
    let input_file = input_file.display().to_string();
    let input_bytes = input.len() as u64;
    let input_sha256 = crate::cli::analyze::kit::sha256_hex(input.as_bytes());
    let input_lines = input.lines().count() as u64;
    let directives = filecheck::parse(check).len() as u64;
    match filecheck::verify(check, input) {
        Ok(summary) => FilecheckOutcome {
            data: serde_json::json!({
                "check_file": check_file,
                "input_file": input_file,
                "input_bytes": input_bytes,
                "input_sha256": input_sha256,
                "input_lines": summary.input_lines as u64,
                "directives": summary.directives as u64,
                "matched": summary.matched as u64,
                "passed": true,
                "failure": serde_json::Value::Null,
            }),
            error: None,
        },
        Err(failure) => {
            let rendered = failure.render();
            let data = serde_json::json!({
                "check_file": check_file,
                "input_file": input_file,
                "input_bytes": input_bytes,
                "input_sha256": input_sha256,
                "input_lines": input_lines,
                "directives": directives,
                "matched": serde_json::Value::Null,
                "passed": false,
                "failure": serde_json::json!({
                    "kind": failure.kind.token(),
                    "pattern": failure.pattern,
                    "check_line": failure.check_line as u64,
                    "input_line": failure.input_line.map(|line| line as u64),
                    "message": failure.message,
                }),
            });
            FilecheckOutcome {
                data,
                error: Some(Error::new(
                    Code::new("CHECK.FILECHECK").unwrap_or_else(|_| Code::internal()),
                    rendered,
                )),
            }
        }
    }
}

/// A gap the caller can fix (missing argument, unreadable file): nothing was verified.
fn usage_error(message: impl Into<String>) -> Error {
    Error::new(
        Code::new("CLI.USAGE").unwrap_or_else(|_| Code::internal()),
        message,
    )
}

/// Answer a usage gap with the envelope or the one line, then stop with the code's own status.
fn report_usage(error: Error, started: std::time::Instant) -> ! {
    let json = crate::support::cli::json_requested();
    let exit = error.exit_code();
    if json {
        let envelope = Envelope::new("check")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .fail(error);
        crate::support::cli::emit(&envelope);
    } else {
        crate::support::cli::report(&error);
    }
    crate::support::cli_exit(exit)
}

/// The skill payload sample for `check --fmt`: one diagnostic, the same shape a real run emits.
#[cfg(test)]
pub(crate) fn sample_fmt_data() -> serde_json::Value {
    serde_json::json!({
        "tool": "sdk/native/llvm/bin/clang-format",
        "tool_version": "OHOS (dev) clang-format version 15.0.4",
        "files": 1,
        "sources": ["src/native/entry.cpp"],
        "diagnostics": [{
            "code": "CHECK.FMT",
            "file": "src/native/entry.cpp",
            "line": 12,
            "column": 8,
            "message": "code should be clang-formatted [-Wclang-format-violations]",
        }],
        "exit_code": 1,
    })
}

/// The skill payload sample for `check --filecheck`: the passing pair from the engine's parity
/// list, projected by the function every real run goes through.
#[cfg(test)]
pub(crate) fn sample_filecheck_data() -> serde_json::Value {
    filecheck_outcome_of(
        Path::new("tests/entry.check"),
        Path::new("build/entry.txt"),
        "CHECK: alpha\nCHECK: beta\n",
        "alpha\nmiddle\nbeta\n",
    )
    .data
}

fn run_fmt(path: Option<PathBuf>) {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match crate::build::native_fmt::run(path.as_deref()) {
        Ok(report) => {
            if json {
                let failed = report.exit_code != 0 || !report.diagnostics.is_empty();
                let mut envelope = Envelope::new("check")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(report.data());
                if failed {
                    envelope = envelope.fail(Error::new(
                        Code::new("CHECK.FMT").unwrap_or_else(|_| Code::internal()),
                        format!(
                            "clang-format reported {} diagnostic(s) (exit {})",
                            report.diagnostics.len(),
                            report.exit_code
                        ),
                    ));
                }
                crate::support::cli::emit(&envelope);
            } else {
                println!(
                    "clang-format: {} ({}), {} file(s), exit {}",
                    report.tool, report.tool_version, report.files, report.exit_code
                );
                for diagnostic in &report.diagnostics {
                    println!(
                        "{}:{}:{}: CHECK.FMT: {}",
                        diagnostic.file, diagnostic.line, diagnostic.column, diagnostic.message
                    );
                }
            }
            if report.exit_code != 0 || !report.diagnostics.is_empty() {
                crate::support::cli::exit_with_code("GATE.FINDINGS");
            }
        }
        Err(error) => {
            let exit = error.exit_code();
            if json {
                let envelope = Envelope::new("check")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error);
                crate::support::cli::emit(&envelope);
            } else {
                crate::support::cli::report(&error);
            }
            crate::support::cli_exit(exit);
        }
    }
}

fn run_tidy(path: Option<PathBuf>) {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match crate::build::native_fmt::run_tidy(path.as_deref()) {
        Ok(report) => {
            // clang-tidy exits 0 for ordinary warnings: the diagnostic set decides, not the
            // process exit code. Notes alone are the analyzer's explanation chain, not a gate.
            let actionable = report
                .diagnostics
                .iter()
                .filter(|diagnostic| {
                    matches!(
                        diagnostic.severity.as_str(),
                        "error" | "warning" | "fatal error"
                    )
                })
                .count();
            let failed = report.exit_code != 0 || actionable > 0;
            if json {
                let mut envelope = Envelope::new("check")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(report.data());
                if failed {
                    envelope = envelope.fail(Error::new(
                        Code::new("CHECK.FMT").unwrap_or_else(|_| Code::internal()),
                        format!(
                            "clang-tidy reported {} error/warning(s) (exit {})",
                            actionable, report.exit_code
                        ),
                    ));
                }
                crate::support::cli::emit(&envelope);
            } else {
                println!(
                    "clang-tidy: {} ({}), {} file(s), tool exit {}",
                    report.tool,
                    report.tool_version,
                    report.files(),
                    report.exit_code
                );
                for diagnostic in &report.diagnostics {
                    if diagnostic.rule.is_empty() {
                        println!(
                            "{}:{}:{}: {}: {}",
                            diagnostic.file,
                            diagnostic.line,
                            diagnostic.column,
                            diagnostic.severity,
                            diagnostic.message
                        );
                    } else {
                        println!(
                            "{}:{}:{}: {}: {} [{}]",
                            diagnostic.file,
                            diagnostic.line,
                            diagnostic.column,
                            diagnostic.severity,
                            diagnostic.message,
                            diagnostic.rule
                        );
                    }
                }
            }
            if failed {
                crate::support::cli::exit_with_code("GATE.FINDINGS");
            }
        }
        Err(error) => report_error(error, started),
    }
}

fn run_syscap(query: &str) {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match crate::sdk::native_syscap::run(query) {
        Ok(report) => {
            let failed = report.exit_code != 0;
            if json {
                let mut envelope = Envelope::new("check")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(report.data());
                if failed {
                    envelope = envelope.fail(Error::new(
                        Code::new("CHECK.FMT").unwrap_or_else(|_| Code::internal()),
                        format!(
                            "`{}` is mapped but has no file in the SDK's sysroot",
                            report
                                .missing
                                .first()
                                .map(String::as_str)
                                .unwrap_or("header")
                        ),
                    ));
                }
                crate::support::cli::emit(&envelope);
            } else {
                println!(
                    "native syscap: {} ({}), query={}",
                    report.config, report.sdk_version, report.query
                );
                if !report.syscaps.is_empty() {
                    println!("  syscaps: {}", report.syscaps.join(", "));
                }
                if !report.headers.is_empty() {
                    println!("  headers: {}", report.headers.join(", "));
                }
                println!(
                    "  stats: {} syscap(s), {} mapped header(s), {} resolved, {} missing, \
                     {} sysroot header(s), {} unmapped",
                    report.stats.syscaps,
                    report.stats.mapped_headers,
                    report.stats.resolved,
                    report.stats.missing,
                    report.stats.sysroot_headers,
                    report.stats.unmapped
                );
                for header in &report.missing {
                    println!("  missing: {header}");
                }
                if let Some(teekit) = &report.teekit {
                    let total = teekit.dirs.len() + teekit.missing.len();
                    println!(
                        "  teekit: {}/{} dir(s), {} key file(s) under {}",
                        teekit.dirs.len(),
                        total,
                        teekit.key_files.len(),
                        teekit.root
                    );
                    if !teekit.missing.is_empty() {
                        println!("  teekit missing: {}", teekit.missing.join(", "));
                    }
                }
            }
            if failed {
                crate::support::cli::exit_with_code("GATE.FINDINGS");
            }
        }
        Err(error) => report_error(error, started),
    }
}

fn report_error(error: Error, started: std::time::Instant) {
    let json = crate::support::cli::json_requested();
    let exit = error.exit_code();
    if json {
        let envelope = Envelope::new("check")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .fail(error);
        crate::support::cli::emit(&envelope);
    } else {
        crate::support::cli::report(&error);
    }
    crate::support::cli_exit(exit);
}

pub(crate) fn export_report(ts_root: PathBuf) {
    match crate::build::artifacts::export_check::scan(&ts_root) {
        Ok(missing) if missing.is_empty() => {
            println!("✓ no export mismatches in {}", ts_root.display());
        }
        Ok(missing) => {
            println!(
                "{} import(s) name something the target does not export:",
                missing.len()
            );
            for m in &missing {
                println!("  {}: {} from {}", m.from, m.name, m.spec);
            }
            crate::support::cli::exit_with_code("GATE.FINDINGS");
        }
        Err(e) => {
            crate::support::cli::fail("IO", e.to_string());
        }
    }
}

pub(crate) fn parse_report(dir: Option<String>) {
    fn collect_ets(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                // `build/` holds staged copies of the same sources.
                if p.file_name().and_then(|n| n.to_str()) == Some("build") {
                    continue;
                }
                collect_ets(&p, out);
            } else if p.extension().is_some_and(|e| e == "ets")
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.ends_with(".d.ets"))
                    .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    let root = std::path::PathBuf::from(dir.unwrap_or_else(|| ".".to_string()));
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    collect_ets(&root, &mut files);
    files.sort();
    // Cross-module component names decide whether `Foo({...}) { ... }` is a call
    // block, exactly as in the real build; collect them before parsing.
    let mut project_builders: Vec<String> = Vec::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else {
            continue;
        };
        for line in src.lines() {
            let t = line.trim_start();
            for prefix in ["struct ", "export struct "] {
                if let Some(rest) = t.strip_prefix(prefix) {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() && !project_builders.contains(&name) {
                        project_builders.push(name);
                    }
                }
            }
        }
    }
    let mut ok = 0usize;
    let mut failures: Vec<(std::path::PathBuf, String)> = Vec::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else {
            continue;
        };
        match crate::build::lower::ets_component::parse_components(&src, &project_builders) {
            Ok(_) => ok += 1,
            Err(e) => failures.push((f.clone(), e)),
        }
    }
    println!(
        "files: {}  parsed: {}  failed: {}",
        files.len(),
        ok,
        failures.len()
    );
    for (f, e) in &failures {
        println!("✗ {}", f.display());
        for line in e.lines() {
            println!("    {}", line);
        }
    }
}

/// Recursively copy a directory tree.
#[allow(dead_code)] // used by the scaffold copy path only
fn copy_dir_flat(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src)
        .map_err(|e| format!("read {}: {e}", src.display()))?
        .flatten()
    {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_flat(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| format!("copy {}: {e}", from.display()))?;
        }
    }
    Ok(())
}

/// `hvolt dep fetch`: pull registry packages into `vendor/` and record them in `hvolt.lock`.
fn fetch_deps(project: Option<PathBuf>, package: Option<String>, version: Option<String>) {
    let dir = project.unwrap_or_else(|| PathBuf::from("."));
    let requests = match (package, version) {
        (Some(name), Some(version)) => vec![crate::project::fetch::Requested { name, version }],
        (Some(name), None) => {
            crate::support::cli::fail("CLI.USAGE", format!("--package {name} needs --version"))
        }
        _ => crate::project::fetch::declared_requests(&dir)
            .unwrap_or_else(|error| crate::support::cli::fail("IO", error.to_string())),
    };
    if requests.is_empty() {
        println!("no registry dependency to fetch");
        return;
    }
    match crate::project::fetch::fetch(&dir, &requests) {
        Ok(done) => {
            for item in &done {
                println!("✓ {}@{} -> {}", item.package, item.version, item.vendor);
            }
            println!(
                "{} package(s) in vendor/, recorded in hvolt.lock",
                done.len()
            );
        }
        Err(error) => {
            crate::support::cli::fail("IO", error.to_string());
        }
    }
}

#[cfg(test)]
mod filecheck_tests {
    use super::*;

    /// Fixtures land under the crate target dir; the suite never writes `/tmp`.
    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            let base = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("target"));
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = base
                .join("cli-project-filecheck-tests")
                .join(format!("{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn file(&self, name: &str, body: &str) -> PathBuf {
            let path = self.path.join(name);
            std::fs::write(&path, body).expect("fixture");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn assert_inside_shape(data: &serde_json::Value) {
        let shape = crate::support::shapes::shape("check.filecheck.data").expect("shape row");
        let schema = crate::support::registry_schema::render(shape);
        crate::support::registry_schema::validate(data, &schema)
            .unwrap_or_else(|problems| panic!("payload violates its shape: {problems:?}"));
    }

    #[test]
    fn the_filecheck_argv_parses_and_requires_the_input_path() {
        use crate::support::cli::{Args, Command};
        use clap::Parser;

        let args = Args::try_parse_from([
            "hvolt",
            "check",
            "--filecheck",
            "tests/entry.check",
            "--path",
            "build/entry.txt",
            "--json",
        ])
        .expect("check --filecheck parses");
        let Command::Check {
            filecheck, path, ..
        } = args.command
        else {
            panic!("expected a check command");
        };
        assert_eq!(filecheck.as_deref(), Some(Path::new("tests/entry.check")));
        assert_eq!(path.as_deref(), Some(Path::new("build/entry.txt")));
        // `--json` is one global flag now, so the parse result carries it beside the command.
        assert!(args.json);

        let error = Args::try_parse_from(["hvolt", "check", "--filecheck", "tests/entry.check"])
            .err()
            .expect("--filecheck without --path is refused by clap");
        assert!(error.to_string().contains("--path"), "{error}");
    }

    #[test]
    fn a_matching_pair_passes_and_satisfies_its_shape() {
        let scratch = Scratch::new("pass");
        let check = scratch.file("ok.check", "CHECK: alpha\nCHECK: beta\n");
        let input = scratch.file("ok.txt", "alpha\nmiddle\nbeta\n");
        let outcome = filecheck_outcome(&check, &input).expect("both files read");
        assert!(outcome.error.is_none(), "a matching pair must pass");
        assert_eq!(outcome.data["passed"], serde_json::Value::Bool(true));
        assert_eq!(outcome.data["directives"], 2);
        assert_eq!(outcome.data["matched"], 2);
        assert_eq!(outcome.data["input_lines"], 3);
        assert!(outcome.data["failure"].is_null());
        assert_inside_shape(&outcome.data);
    }

    #[test]
    fn a_mismatch_is_the_dedicated_code_and_the_findings_status() {
        let scratch = Scratch::new("mismatch");
        let check = scratch.file("bad.check", "CHECK: alpha\nCHECK: beta\n");
        let input = scratch.file("bad.txt", "alpha\n");
        let outcome = filecheck_outcome(&check, &input).expect("both files read");
        let error = outcome.error.expect("a mismatch is a failure");
        assert_eq!(error.diagnostic().code().as_str(), "CHECK.FILECHECK");
        // The old assertion pinned exit 1, which was the unclassified bucket and made `check`
        // answer two different statuses for two kinds of finding; M13 put every findings gate
        // on the failure tier (5).
        assert_eq!(error.exit_code(), 5);
        assert!(
            error
                .to_string()
                .contains("CHECK: expected string not found"),
            "{error}"
        );
        assert_eq!(outcome.data["passed"], serde_json::Value::Bool(false));
        assert!(outcome.data["matched"].is_null());
        assert_eq!(outcome.data["failure"]["kind"], "CHECK");
        assert_eq!(outcome.data["failure"]["check_line"], 2);
        assert_eq!(outcome.data["failure"]["pattern"], "beta");
        assert_inside_shape(&outcome.data);
    }

    #[test]
    fn an_unreadable_pair_is_a_usage_gap_and_never_a_verdict() {
        let scratch = Scratch::new("gap");
        let check = scratch.file("ok.check", "CHECK: alpha\n");
        let input = scratch.file("ok.txt", "alpha\n");

        let error = filecheck_outcome(&scratch.path.join("absent.check"), &input)
            .expect_err("no check file");
        assert_eq!(error.diagnostic().code().as_str(), "CLI.USAGE");
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("cannot read check file"),
            "{error}"
        );

        let error =
            filecheck_outcome(&check, &scratch.path.join("absent.txt")).expect_err("no input file");
        assert_eq!(error.diagnostic().code().as_str(), "CLI.USAGE");
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("cannot read input file"),
            "{error}"
        );
    }

    #[test]
    fn the_skill_sample_is_the_producer_a_real_run_uses() {
        let data = sample_filecheck_data();
        assert_eq!(data["passed"], serde_json::Value::Bool(true));
        assert_eq!(data["directives"], 2);
        assert_inside_shape(&data);
    }
}
