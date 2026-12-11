// native_fmt: read-only C/C++ formatting gate through the SDK's clang-format.
//
// `hvolt check --fmt [--path <file|dir>]` runs the SDK tool with `--dry-run --Werror`.
// The tool only reads and reports; this module never passes `-i`, never writes a source,
// and never starts clangd.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

use crate::support::config::AppConfig;
use crate::support::result::{Code, Error};

const FMT: &str = "CHECK.FMT";
const TOOL_MISSING: &str = "CHECK.FMT.TOOL_MISSING";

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
    let root = crate::sdk::manage::sdk_root()?;
    let tool = crate::sdk::manage::component_root(&root, "native")
        .join("llvm/bin")
        .join(if cfg!(windows) {
            "clang-format.exe"
        } else {
            "clang-format"
        });
    tool.is_file().then_some(tool)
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

fn tool_version(tool: &Path) -> String {
    let output = match Command::new(tool).arg("--version").output() {
        Ok(output) if output.status.success() => output,
        _ => return "unknown".to_string(),
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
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
        path
    }

    #[cfg(unix)]
    fn fake_tool(root: &Path) -> (PathBuf, PathBuf) {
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

    #[test]
    fn missing_tool_uses_the_tool_missing_code() {
        let error = missing_tool("no clang-format");
        assert_eq!(error.diagnostic().code().as_str(), "CHECK.FMT.TOOL_MISSING");
    }

    #[cfg(unix)]
    #[test]
    fn fake_tool_argv_and_diagnostics_are_read_only() {
        let root = scratch("fake");
        let (tool, source) = fake_tool(&root);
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
}
