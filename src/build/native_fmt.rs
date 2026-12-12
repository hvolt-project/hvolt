// native_fmt: read-only C/C++ formatting and static-analysis gates through the SDK's LLVM.
//
// `hvolt check --fmt [--path <file|dir>]` runs the SDK `clang-format --dry-run --Werror`;
// `hvolt check --tidy [--path <file|dir>]` runs the SDK `clang-tidy --quiet` and keeps every
// finding as a structured diagnostic (file, line, column, rule, severity, message).
// Both tools only read and report: this module never writes a source, never passes `-i`,
// never starts clangd, and never fixes anything.
//
// The tidy gate follows the tree it analyses: a `compile_commands.json` above the sources hands
// clang-tidy the real per-TU flags (`-p <db dir>`, no invented dialect), and the nearest
// `.clang-tidy` is passed explicitly (`--config-file`) so the project's own check set is what
// runs. Both files are only read; neither is written.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

use crate::support::config::AppConfig;
use crate::support::result::{Code, Error};

const FMT: &str = "CHECK.FMT";
const TOOL_MISSING: &str = "CHECK.FMT.TOOL_MISSING";

/// The C++ dialect the SDK's own host clang-tidy gets when the fixture has no compile database.
const TIDY_CPP_STD: &str = "-std=c++17";
/// The C dialect for a C-only source set.
const TIDY_C_STD: &str = "-std=c11";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FmtDiagnostic {
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FmtReport {
    pub(crate) tool: String,
    pub(crate) tool_version: String,
    pub(crate) files: usize,
    pub(crate) sources: Vec<String>,
    pub(crate) diagnostics: Vec<FmtDiagnostic>,
    pub(crate) exit_code: i32,
}

impl FmtReport {
    pub(crate) fn data(&self) -> serde_json::Value {
        json!({
            "tool": self.tool,
            "tool_version": self.tool_version,
            "files": self.files,
            "sources": self.sources,
            "diagnostics": self.diagnostics.iter().map(|diagnostic| json!({
                "code": FMT,
                "file": diagnostic.file,
                "line": diagnostic.line,
                "column": diagnostic.column,
                "message": diagnostic.message,
            })).collect::<Vec<_>>(),
            "exit_code": self.exit_code,
        })
    }
}

/// One clang-tidy finding. `rule` is the check that produced it
/// (`clang-analyzer-core.NullDereference`, `clang-diagnostic-error`, ...), `severity` is the
/// level clang-tidy printed (`error`, `warning`, `note`, `remark`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TidyDiagnostic {
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) rule: String,
    pub(crate) severity: String,
    pub(crate) message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TidyReport {
    pub(crate) tool: String,
    pub(crate) tool_version: String,
    pub(crate) sources: Vec<String>,
    pub(crate) diagnostics: Vec<TidyDiagnostic>,
    pub(crate) exit_code: i32,
    /// What the run picked up from the tree (`compile_commands.json` / `.clang-tidy`).
    pub(crate) context: TidyContext,
}

impl TidyReport {
    pub(crate) fn files(&self) -> usize {
        self.sources.len()
    }

    pub(crate) fn data(&self) -> serde_json::Value {
        let structured: Vec<_> = self
            .diagnostics
            .iter()
            .map(|diagnostic| {
                json!({
                    "file": diagnostic.file,
                    "line": diagnostic.line,
                    "column": diagnostic.column,
                    "rule": diagnostic.rule,
                    "severity": diagnostic.severity,
                    "message": diagnostic.message,
                })
            })
            .collect();
        // The flat list keeps the `check.fmt.diagnostic` face working for consumers that only
        // know the clang-format report; the structured list below adds rule/severity.
        let flat: Vec<_> = self
            .diagnostics
            .iter()
            .map(|diagnostic| {
                let mut message = format!("{}: {}", diagnostic.severity, diagnostic.message);
                if !diagnostic.rule.is_empty() {
                    message.push_str(" [");
                    message.push_str(&diagnostic.rule);
                    message.push(']');
                }
                json!({
                    "code": FMT,
                    "file": diagnostic.file,
                    "line": diagnostic.line,
                    "column": diagnostic.column,
                    "message": message,
                })
            })
            .collect();
        json!({
            "tool": self.tool,
            "tool_version": self.tool_version,
            "files": self.files(),
            "sources": self.sources,
            "diagnostics": flat,
            "exit_code": self.exit_code,
            "tidy": {
                "tool": self.tool,
                "tool_version": self.tool_version,
                "files": self.files(),
                "sources": self.sources,
                "diagnostics": structured,
                "exit_code": self.exit_code,
            },
        })
    }
}

fn code(text: &str) -> Code {
    Code::new(text).unwrap_or_else(|_| Code::internal())
}

fn fmt_error(message: impl Into<String>) -> Error {
    Error::new(code(FMT), message.into())
}

fn missing_tool(message: impl Into<String>) -> Error {
    Error::new(code(TOOL_MISSING), message.into())
}

/// The SDK's `clang-format`, resolved the same way the native build resolves clang.
pub(crate) fn sdk_clang_format() -> Option<PathBuf> {
    let tool = llvm_bin()?.join(tool_name("clang-format"));
    tool.is_file().then_some(tool)
}

/// The SDK's `clang-tidy`; same managed-LLVM exception as clang/clang-format (NAT-01/02/03).
pub(crate) fn sdk_clang_tidy() -> Option<PathBuf> {
    let tool = llvm_bin()?.join(tool_name("clang-tidy"));
    tool.is_file().then_some(tool)
}

fn llvm_bin() -> Option<PathBuf> {
    let root = crate::sdk::manage::sdk_root()?;
    Some(crate::sdk::manage::component_root(&root, "native").join("llvm/bin"))
}

fn tool_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// The SDK sysroot include root, handed to clang-tidy so a fixture that includes an OHOS
/// header resolves it the way the native build would.
pub(crate) fn sdk_sysroot_include() -> Option<PathBuf> {
    let root = crate::sdk::manage::sdk_root()?;
    let include = crate::sdk::manage::component_root(&root, "native")
        .join("sysroot")
        .join("usr")
        .join("include");
    include.is_dir().then_some(include)
}

/// Run the fmt gate. `path` wins over the project's `[native].sources`.
pub(crate) fn run(path: Option<&Path>) -> Result<FmtReport, Error> {
    let tool = sdk_clang_format()
        .ok_or_else(|| missing_tool("clang-format was not found in the SDK's native/llvm/bin"))?;
    let files = match path {
        Some(path) => collect_explicit(path)?,
        None => collect_project_sources()?,
    };
    if files.is_empty() {
        return Err(fmt_error("no C/C++ source files matched"));
    }
    let version = tool_version(&tool);
    let sources = files
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    let mut report = run_tool(&tool, &files)?;
    report.tool = tool.display().to_string();
    report.tool_version = version;
    report.files = files.len();
    report.sources = sources;
    Ok(report)
}

/// Run a specific tool over explicit files. Used by the real/fake-tool tests.
pub(crate) fn run_tool(tool: &Path, files: &[PathBuf]) -> Result<FmtReport, Error> {
    let mut command = Command::new(tool);
    command.args(["--dry-run", "--Werror"]).args(files);
    let output = command
        .output()
        .map_err(|error| fmt_error(format!("run {}: {error}", tool.display())))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut diagnostics = parse_diagnostics(&stderr);
    diagnostics.extend(parse_diagnostics(&stdout));
    let exit_code = output.status.code().unwrap_or(-1);
    if !output.status.success() && diagnostics.is_empty() {
        let message = stderr.trim().to_string();
        diagnostics.push(FmtDiagnostic {
            file: String::new(),
            line: 0,
            column: 0,
            message: if message.is_empty() {
                format!("clang-format failed with exit code {exit_code}")
            } else {
                message
            },
        });
    }
    Ok(FmtReport {
        tool: tool.display().to_string(),
        tool_version: String::new(),
        files: files.len(),
        sources: files
            .iter()
            .map(|file| file.display().to_string())
            .collect(),
        diagnostics,
        exit_code,
    })
}

/// Run the tidy gate. `path` wins over the project's `[native].sources`.
pub(crate) fn run_tidy(path: Option<&Path>) -> Result<TidyReport, Error> {
    let tool = sdk_clang_tidy()
        .ok_or_else(|| missing_tool("clang-tidy was not found in the SDK's native/llvm/bin"))?;
    let files = match path {
        Some(path) => collect_explicit(path)?,
        None => collect_project_sources()?,
    };
    if files.is_empty() {
        return Err(fmt_error("no C/C++ source files matched"));
    }
    let version = tool_version(&tool);
    let sources = files
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    let mut report = run_tidy_tool(&tool, &files)?;
    report.tool = tool.display().to_string();
    report.tool_version = version;
    report.sources = sources;
    Ok(report)
}

/// Run clang-tidy over explicit files. Used by the real/fake-tool tests.
pub(crate) fn run_tidy_tool(tool: &Path, files: &[PathBuf]) -> Result<TidyReport, Error> {
    let cxx = files.iter().any(|file| is_cxx(file));
    let context = TidyContext::discover(files);
    let sysroot = sdk_sysroot_include();
    let mut command = Command::new(tool);
    command
        .arg("--quiet")
        .args(context.options())
        .args(files)
        .args(context.compiler_arguments(cxx, sysroot.as_deref()));
    let output = command
        .output()
        .map_err(|error| fmt_error(format!("run {}: {error}", tool.display())))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut diagnostics = parse_tidy(&stderr);
    diagnostics.extend(parse_tidy(&stdout));
    let exit_code = output.status.code().unwrap_or(-1);
    if !output.status.success() && diagnostics.is_empty() {
        let message = stderr.trim().to_string();
        diagnostics.push(TidyDiagnostic {
            file: String::new(),
            line: 0,
            column: 0,
            rule: String::new(),
            severity: "error".to_string(),
            message: if message.is_empty() {
                format!("clang-tidy failed with exit code {exit_code}")
            } else {
                message
            },
        });
    }
    Ok(TidyReport {
        tool: tool.display().to_string(),
        tool_version: String::new(),
        sources: files
            .iter()
            .map(|file| file.display().to_string())
            .collect(),
        diagnostics,
        exit_code,
        context,
    })
}

fn tool_version(tool: &Path) -> String {
    let output = match Command::new(tool).arg("--version").output() {
        Ok(output) if output.status.success() => output,
        _ => return "unknown".to_string(),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    // clang-format puts the version on line 1; clang-tidy prints "LLVM (...)" first and the
    // version on the next line, so a version-bearing line wins and the first line is the fallback.
    stdout
        .lines()
        .find(|line| line.to_ascii_lowercase().contains("version"))
        .or_else(|| stdout.lines().next())
        .unwrap_or("unknown")
        .trim()
        .to_string()
}

fn parse_diagnostics(text: &str) -> Vec<FmtDiagnostic> {
    let mut out = Vec::new();
    for line in text.lines() {
        // `path:line:column: severity: message`; the source/caret lines have no fields.
        let mut fields = line.splitn(3, ':');
        let (Some(file), Some(line_no), Some(rest)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some((column, message)) = rest.split_once(": ") else {
            continue;
        };
        let (Ok(line_no), Ok(column)) = (line_no.parse::<u32>(), column.parse::<u32>()) else {
            continue;
        };
        out.push(FmtDiagnostic {
            file: file.to_string(),
            line: line_no,
            column,
            message: message.to_string(),
        });
    }
    out
}

/// Parse clang-tidy's `path:line:column: severity: message [rule]` lines. `note:` findings are
/// kept too: they are the analyzer's explanation chain and the `severity` field says which one
/// is the actionable warning.
fn parse_tidy(text: &str) -> Vec<TidyDiagnostic> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.splitn(3, ':');
        let (Some(file), Some(line_no), Some(rest)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some((column, tail)) = rest.split_once(": ") else {
            continue;
        };
        let (Ok(line_no), Ok(column)) = (line_no.parse::<u32>(), column.parse::<u32>()) else {
            continue;
        };
        let Some((severity, message)) = tail.split_once(": ") else {
            continue;
        };
        if !matches!(
            severity,
            "error" | "warning" | "note" | "remark" | "fatal error"
        ) {
            continue;
        }
        let (message, rule) = split_rule(message);
        out.push(TidyDiagnostic {
            file: file.to_string(),
            line: line_no,
            column,
            rule,
            severity: severity.to_string(),
            message,
        });
    }
    out
}

/// Split `message [rule]` into the message and the rule name; a bracketed tail with spaces is
/// part of the message, not a rule.
fn split_rule(message: &str) -> (String, String) {
    if let Some(stripped) = message.strip_suffix(']') {
        if let Some(position) = stripped.rfind(" [") {
            let rule = &stripped[position + 2..];
            if !rule.is_empty() && !rule.contains(' ') {
                return (stripped[..position].to_string(), rule.to_string());
            }
        }
    }
    (message.to_string(), String::new())
}

/// The configuration a tidy run reads from the source tree.
///
/// `compile_commands.json` is how the reference toolchain hands clang-tidy the real per-TU flags
/// (`clang-tidy -p <dir>`); without one hvolt falls back to one dialect plus the SDK sysroot.
/// `.clang-tidy` is the project's own check configuration and is handed over explicitly
/// (`--config-file`) so the file that was found is the file that ran. Both are read only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TidyContext {
    /// Directory holding a `compile_commands.json` with a command for every analysed source.
    pub(crate) compile_database: Option<PathBuf>,
    /// The nearest `.clang-tidy` above the analysed sources.
    pub(crate) config_file: Option<PathBuf>,
}

impl TidyContext {
    /// Discover what the analysed files sit under.
    pub(crate) fn discover(files: &[PathBuf]) -> TidyContext {
        TidyContext {
            compile_database: compile_database(files),
            config_file: nearest_config(files),
        }
    }

    /// Options that go before the source list (`clang-tidy [options] <source...>`).
    pub(crate) fn options(&self) -> Vec<String> {
        let mut options = Vec::new();
        if let Some(config) = &self.config_file {
            options.push(format!("--config-file={}", config.display()));
        }
        if let Some(database) = &self.compile_database {
            options.push("-p".to_string());
            options.push(database.display().to_string());
        }
        options
    }

    /// The `[-- compiler-options]` tail. A database already carries the real flags, so the tail
    /// is only built for the no-database fallback.
    pub(crate) fn compiler_arguments(&self, cxx: bool, sysroot: Option<&Path>) -> Vec<String> {
        if self.compile_database.is_some() {
            return Vec::new();
        }
        let mut arguments = vec![
            "--".to_string(),
            (if cxx { TIDY_CPP_STD } else { TIDY_C_STD }).to_string(),
        ];
        if let Some(include) = sysroot {
            arguments.push(format!("-I{}", include.display()));
        }
        arguments
    }
}

/// The `compile_commands.json` directory for the source set, nearest first. It only counts when
/// every source has a command there: clang-tidy refuses (`Unable to find compile command`) for
/// the files a partial database misses, which would turn a real analysis into a hard error.
fn compile_database(files: &[PathBuf]) -> Option<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for file in files {
        let Some(parent) = file.parent() else {
            continue;
        };
        for dir in ancestors(parent) {
            if seen.contains(&dir) {
                continue;
            }
            let candidate = dir.join("compile_commands.json");
            if candidate.is_file() && database_covers(&candidate, files) {
                return Some(dir);
            }
            seen.push(dir);
        }
    }
    None
}

/// Does this database carry a command for every analysed file?
fn database_covers(database: &Path, files: &[PathBuf]) -> bool {
    let Ok(text) = std::fs::read_to_string(database) else {
        return false;
    };
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&text) else {
        return false;
    };
    let mut commands: Vec<PathBuf> = Vec::new();
    for entry in &entries {
        let Some(file) = entry.get("file").and_then(|value| value.as_str()) else {
            continue;
        };
        let file = Path::new(file);
        let path = if file.is_absolute() {
            file.to_path_buf()
        } else {
            let Some(directory) = entry.get("directory").and_then(|value| value.as_str()) else {
                continue;
            };
            Path::new(directory).join(file)
        };
        commands.push(settle(&path));
    }
    !files.is_empty() && files.iter().all(|file| commands.contains(&settle(file)))
}

/// The nearest `.clang-tidy` above the analysed sources.
fn nearest_config(files: &[PathBuf]) -> Option<PathBuf> {
    for file in files {
        let Some(parent) = file.parent() else {
            continue;
        };
        for dir in ancestors(parent) {
            let candidate = dir.join(".clang-tidy");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// A directory and every parent, nearest first.
fn ancestors(dir: &Path) -> Vec<PathBuf> {
    dir.ancestors().map(Path::to_path_buf).collect()
}

/// `canonicalize` when the path exists, so both sides of a database comparison agree even when
/// one was written relative to the build directory.
fn settle(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn collect_explicit(path: &Path) -> Result<Vec<PathBuf>, Error> {
    let meta = std::fs::metadata(path)
        .map_err(|error| fmt_error(format!("cannot read `{}`: {error}", path.display())))?;
    if meta.is_file() {
        if is_c_like(path) {
            return Ok(vec![path.to_path_buf()]);
        }
        return Err(fmt_error(format!(
            "`{}` is not a C/C++ source/header",
            path.display()
        )));
    }
    if !meta.is_dir() {
        return Err(fmt_error(format!(
            "`{}` is neither a file nor a directory",
            path.display()
        )));
    }
    let mut files = Vec::new();
    collect_dir(path, &mut files)?;
    Ok(files)
}

fn collect_dir(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), Error> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| fmt_error(format!("read `{}`: {error}", dir.display())))?;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            collect_dir(&path, files)?;
        } else if kind.is_file() && is_c_like(&path) {
            files.push(path);
        }
    }
    files.sort();
    Ok(())
}

fn collect_project_sources() -> Result<Vec<PathBuf>, Error> {
    let project = std::env::current_dir().map_err(|error| fmt_error(format!("cwd: {error}")))?;
    let declared = AppConfig::from_file(&project.join("hvolt.toml"))
        .map_err(|error| fmt_error(format!("read hvolt.toml: {error}")))?;
    let app = declared
        .with_product(declared.default_product_name())
        .map_err(|error| fmt_error(format!("resolve product: {error}")))?;
    let (modules, _native) = crate::translator::discover_modules(&project, &app)
        .map_err(|error| fmt_error(format!("discover modules: {error}")))?;
    let mut files = Vec::new();
    for (module_dir, module) in modules {
        let Some(native) = module.native.as_ref() else {
            continue;
        };
        let sources = crate::build::artifacts::native_compile::collect_sources(
            &project.join(&module_dir),
            &native.sources,
        )
        .map_err(fmt_error)?;
        files.extend(sources);
    }
    files.sort();
    Ok(files)
}

fn is_c_like(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx"
            )
        })
        .unwrap_or(false)
}

fn is_cxx(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            matches!(
                extension.to_string_lossy().to_ascii_lowercase().as_str(),
                "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx"
            )
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target"));
        let path = base.join(format!("native-fmt-tests/{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch");
        // Absolute: a relative `CARGO_TARGET_DIR` (or none, when the test binary runs outside
        // cargo) would otherwise become a relative fixture root, and `write_compile_database`
        // writes those paths into `directory`/`file`. A relative pair resolves twice when the
        // database is read, so `TidyContext::discover` would miss a `compile_commands.json`
        // that is really there.
        std::fs::canonicalize(&path).expect("scratch canonical")
    }

    #[cfg(unix)]
    fn fake_format_tool(root: &Path) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let argv = root.join("argv.txt");
        let tool = root.join("clang-format");
        let source = root.join("bad.cpp");
        std::fs::write(&source, b"int  main(){return 0;}\n").expect("source");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho '{}:2:3: error: code should be clang-formatted [-Wclang-format-violations]' >&2\nexit 1\n",
            argv.display(),
            source.display()
        );
        std::fs::write(&tool, script).expect("fake tool");
        let mut permissions = std::fs::metadata(&tool).expect("meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&tool, permissions).expect("chmod");
        (tool, source)
    }

    #[cfg(unix)]
    fn fake_tidy_tool(root: &Path) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let argv = root.join("tidy-argv.txt");
        let tool = root.join("clang-tidy");
        let source = root.join("deref.cpp");
        std::fs::write(
            &source,
            b"int main() {\n    int *p = nullptr;\n    *p = 1;\n    return 0;\n}\n",
        )
        .expect("source");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{argv}'\n\
             echo '{source}:3:8: warning: Dereference of null pointer [clang-analyzer-core.NullDereference]' >&2\n\
             echo '{source}:2:5: note: p initialized to a null pointer value' >&2\n\
             echo '1 warning generated.' >&2\n\
             exit 0\n",
            argv = argv.display(),
            source = source.display()
        );
        std::fs::write(&tool, script).expect("fake tool");
        let mut permissions = std::fs::metadata(&tool).expect("meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&tool, permissions).expect("chmod");
        (tool, source)
    }

    #[test]
    fn missing_tool_uses_the_tool_missing_code() {
        let error = missing_tool("no clang-format");
        assert_eq!(error.diagnostic().code().as_str(), "CHECK.FMT.TOOL_MISSING");
    }

    #[test]
    fn split_rule_keeps_bracketed_prose_in_the_message() {
        assert_eq!(
            split_rule("something [rule-name]"),
            ("something".to_string(), "rule-name".to_string())
        );
        assert_eq!(
            split_rule("a set of values [with spaces]"),
            ("a set of values [with spaces]".to_string(), String::new())
        );
        assert_eq!(
            split_rule("plain message"),
            ("plain message".to_string(), String::new())
        );
    }

    #[cfg(unix)]
    #[test]
    fn fake_format_tool_argv_and_diagnostics_are_read_only() {
        let root = scratch("fake");
        let (tool, source) = fake_format_tool(&root);
        let before = std::fs::read(&source).expect("read source");
        let report = run_tool(&tool, std::slice::from_ref(&source)).expect("run fake tool");
        assert_eq!(report.exit_code, 1);
        assert_eq!(report.files, 1);
        assert_eq!(report.diagnostics.len(), 1);
        let diagnostic = &report.diagnostics[0];
        assert_eq!(diagnostic.line, 2);
        assert_eq!(diagnostic.column, 3);
        assert!(diagnostic.message.contains("clang-formatted"));
        let argv = std::fs::read_to_string(root.join("argv.txt")).expect("argv");
        assert!(argv.contains("--dry-run"), "{argv}");
        assert!(argv.contains("--Werror"), "{argv}");
        assert!(argv.contains("bad.cpp"), "{argv}");
        let shape = crate::support::shapes::shape("check.fmt.data").expect("shape");
        crate::support::registry_schema::validate(
            &report.data(),
            &crate::support::registry_schema::render(shape),
        )
        .expect("check.fmt.data shape");
        assert_eq!(std::fs::read(&source).expect("read source"), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn fake_tidy_tool_reports_structured_diagnostics() {
        let root = scratch("fake-tidy");
        let (tool, source) = fake_tidy_tool(&root);
        let before = std::fs::read(&source).expect("read source");
        let report = run_tidy_tool(&tool, std::slice::from_ref(&source)).expect("run fake tidy");
        assert_eq!(report.exit_code, 0);
        assert_eq!(report.diagnostics.len(), 2);
        let warning = &report.diagnostics[0];
        assert_eq!(warning.file, source.display().to_string());
        assert_eq!(warning.line, 3);
        assert_eq!(warning.column, 8);
        assert_eq!(warning.severity, "warning");
        assert_eq!(warning.rule, "clang-analyzer-core.NullDereference");
        assert!(warning.message.contains("Dereference of null pointer"));
        let note = &report.diagnostics[1];
        assert_eq!(note.severity, "note");
        assert!(note.rule.is_empty());
        let argv = std::fs::read_to_string(root.join("tidy-argv.txt")).expect("argv");
        assert!(argv.contains("--quiet"), "{argv}");
        assert!(argv.contains("--"), "{argv}");
        assert!(argv.contains("-std=c++17"), "{argv}");
        assert!(argv.contains("deref.cpp"), "{argv}");
        let shape = crate::support::shapes::shape("check.fmt.data").expect("shape");
        crate::support::registry_schema::validate(
            &report.data(),
            &crate::support::registry_schema::render(shape),
        )
        .expect("check.fmt.data shape");
        let tidy = crate::support::shapes::shape("check.tidy.data").expect("tidy shape");
        crate::support::registry_schema::validate(
            &report.data()["tidy"],
            &crate::support::registry_schema::render(tidy),
        )
        .expect("check.tidy.data shape");
        assert_eq!(std::fs::read(&source).expect("read source"), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_sdk_clang_format_reports_without_writing() {
        let Some(tool) = sdk_clang_format() else {
            return;
        };
        let root = scratch("real");
        let source = root.join("bad.cpp");
        std::fs::write(&source, b"int  main(){return 0;}\n").expect("source");
        let before = std::fs::read(&source).expect("read source");
        let report = run_tool(&tool, std::slice::from_ref(&source)).expect("real tool");
        assert_ne!(report.exit_code, 0, "unformatted fixture must fail");
        assert!(!report.diagnostics.is_empty());
        assert_eq!(std::fs::read(&source).expect("read source"), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_sdk_clang_tidy_reports_rule_and_severity() {
        let Some(tool) = sdk_clang_tidy() else {
            return;
        };
        let root = scratch("real-tidy");
        let source = root.join("deref.cpp");
        std::fs::write(
            &source,
            b"int main() {\n    int *p = nullptr;\n    *p = 1;\n    return 0;\n}\n",
        )
        .expect("source");
        let before = std::fs::read(&source).expect("read source");
        let report = run_tidy_tool(&tool, std::slice::from_ref(&source)).expect("real tidy");
        let warning = report
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.severity == "warning")
            .expect("a null-dereference warning");
        assert_eq!(warning.line, 3, "{:?}", report.diagnostics);
        assert_eq!(warning.column, 8, "{:?}", report.diagnostics);
        assert!(
            warning.rule.starts_with("clang-analyzer"),
            "rule = {}",
            warning.rule
        );
        let shape = crate::support::shapes::shape("check.fmt.data").expect("shape");
        crate::support::registry_schema::validate(
            &report.data(),
            &crate::support::registry_schema::render(shape),
        )
        .expect("check.fmt.data shape");
        assert_eq!(std::fs::read(&source).expect("read source"), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Write a `compile_commands.json` in `root` with one entry per `(file, command)` pair.
    fn write_compile_database(root: &Path, entries: &[(PathBuf, &str)]) -> PathBuf {
        let database = root.join("compile_commands.json");
        let array: Vec<serde_json::Value> = entries
            .iter()
            .map(|(file, command)| {
                serde_json::json!({
                    "directory": root.display().to_string(),
                    "file": file.display().to_string(),
                    "command": command,
                })
            })
            .collect();
        std::fs::write(
            &database,
            serde_json::to_vec(&array).expect("database json"),
        )
        .expect("database");
        database
    }

    #[cfg(unix)]
    #[test]
    fn tidy_uses_a_compile_database_and_drops_the_fallback_dialect() {
        let root = scratch("db");
        let (tool, source) = fake_tidy_tool(&root);
        write_compile_database(
            &root,
            &[(source.clone(), "clang++ -std=c++20 -c deref.cpp")],
        );
        let context = TidyContext::discover(std::slice::from_ref(&source));
        assert_eq!(context.compile_database.as_deref(), Some(root.as_path()));
        let report = run_tidy_tool(&tool, std::slice::from_ref(&source)).expect("run fake tidy");
        let argv = std::fs::read_to_string(root.join("tidy-argv.txt")).expect("argv");
        assert!(argv.contains("-p\n"), "{argv}");
        assert!(argv.contains(&root.display().to_string()), "{argv}");
        assert!(!argv.contains("-std=c++17"), "{argv}");
        assert_eq!(
            report.context.compile_database.as_deref(),
            Some(root.as_path())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tidy_ignores_a_database_that_misses_a_source() {
        let root = scratch("db-partial");
        let first = root.join("a.cpp");
        let second = root.join("b.cpp");
        std::fs::write(&first, b"int a(){return 0;}\n").expect("a");
        std::fs::write(&second, b"int b(){return 0;}\n").expect("b");
        write_compile_database(&root, &[(first.clone(), "clang++ -std=c++20 -c a.cpp")]);
        let context = TidyContext::discover(&[first, second]);
        assert!(context.compile_database.is_none());
        assert!(context.options().is_empty(), "{:?}", context.options());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn tidy_hands_the_nearest_clang_tidy_file_to_the_tool() {
        let root = scratch("config");
        let nested = root.join("module/src");
        std::fs::create_dir_all(&nested).expect("nested");
        let source = nested.join("braces.cpp");
        std::fs::write(&source, b"int g(int x){if(x)return 1;return 0;}\n").expect("source");
        let config = root.join(".clang-tidy");
        std::fs::write(
            &config,
            b"Checks: '-*,readability-braces-around-statements'\n",
        )
        .expect("config");
        let context = TidyContext::discover(std::slice::from_ref(&source));
        assert_eq!(context.config_file.as_deref(), Some(config.as_path()));
        let (tool, _) = fake_tidy_tool(&root);
        let report = run_tidy_tool(&tool, std::slice::from_ref(&source)).expect("run fake tidy");
        let argv = std::fs::read_to_string(root.join("tidy-argv.txt")).expect("argv");
        assert!(argv.contains("--config-file="), "{argv}");
        assert!(argv.contains(".clang-tidy"), "{argv}");
        assert_eq!(
            report.context.config_file.as_deref(),
            Some(config.as_path())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_sdk_clang_tidy_honours_a_compile_database() {
        let Some(tool) = sdk_clang_tidy() else {
            return;
        };
        let root = scratch("real-db");
        let source = root.join("dialect.cpp");
        std::fs::write(
            &source,
            b"#if __cplusplus >= 202002L\nint f(){return 0;}\n#else\n#error needs c++20\n#endif\nint main(){return f();}\n",
        )
        .expect("source");
        write_compile_database(
            &root,
            &[(source.clone(), "clang++ -std=c++20 -c dialect.cpp")],
        );
        let report = run_tidy_tool(&tool, std::slice::from_ref(&source)).expect("real tidy");
        assert!(
            report
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity != "error"),
            "{:?}",
            report.diagnostics
        );
        assert_eq!(
            report.context.compile_database.as_deref(),
            Some(root.as_path())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn real_sdk_clang_tidy_honours_a_project_clang_tidy_file() {
        let Some(tool) = sdk_clang_tidy() else {
            return;
        };
        let root = scratch("real-config");
        let source = root.join("braces.cpp");
        std::fs::write(&source, b"int g(int x){if(x)return 1;return 0;}\n").expect("source");
        std::fs::write(
            root.join(".clang-tidy"),
            b"Checks: '-*,readability-braces-around-statements'\n",
        )
        .expect("config");
        let report = run_tidy_tool(&tool, std::slice::from_ref(&source)).expect("real tidy");
        assert!(
            report
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.rule == "readability-braces-around-statements"),
            "{:?}",
            report.diagnostics
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
