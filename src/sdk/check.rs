//! `hvolt sdk check`: SDK manifest, component and tool availability diagnostics.
//!
//! The emulator and its system images ship with DevEco Studio, not with this SDK;
//! this check only inspects the SDK directory. Conditional tools (BLD-13 shader,
//! BLD-14 SPIR-V, BLD-15 obfuscation) are reported as available/missing, but their
//! capabilities are not claimed unless separately implemented.

use std::fs;
use std::path::{Path, PathBuf};

const REQUIRED_COMPONENTS: &[&str] = &["ets", "js", "native", "previewer", "toolchains"];

const REQUIRED_TOOLS: &[(&str, &str)] = &[
    (
        "es2abc",
        "ets/build-tools/ets-loader/bin/ark/build/bin/es2abc",
    ),
    (
        "merge_abc",
        "js/build-tools/ace-loader/bin/ark/build/bin/merge_abc",
    ),
    ("restool", "toolchains/restool"),
    ("ark_disasm", "toolchains/ark_disasm"),
    ("hdc", "toolchains/hdc"),
];

const CONDITIONAL_TOOLS: &[(&str, &str, &str)] = &[
    (
        "glslang_validator",
        "toolchains/glslang_validator",
        "BLD-13",
    ),
    ("spirv-remap", "toolchains/spirv-remap", "BLD-14"),
    (
        "panda_guard",
        "ets/build-tools/ets-loader/bin/ark/build/bin/panda_guard",
        "BLD-15",
    ),
];

#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) label: &'static str,
    pub(crate) path: PathBuf,
    pub(crate) present: bool,
    pub(crate) executable: bool,
    pub(crate) capability: &'static str,
}

#[derive(Debug)]
pub(crate) struct Manifest {
    pub(crate) version: String,
    pub(crate) api: String,
    pub(crate) platform: String,
    pub(crate) release: String,
}

#[derive(Debug)]
pub(crate) struct Report {
    pub(crate) root: PathBuf,
    pub(crate) version_dir: PathBuf,
    pub(crate) manifest: Option<Manifest>,
    pub(crate) components: Vec<Item>,
    pub(crate) required_tools: Vec<Item>,
    pub(crate) conditional_tools: Vec<Item>,
    pub(crate) errors: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

fn locate_version_dir(root: &Path) -> Result<PathBuf, String> {
    if !root.exists() {
        return Err(format!("SDK path does not exist: {}", root.display()));
    }
    // Store root (`~/.hvolt/sdk`) -> default; a version dir -> itself.
    for candidate in [root.to_path_buf(), root.join("default")] {
        if candidate.join("sdk-pkg.json").is_file() {
            return Ok(candidate);
        }
    }
    if root.join("default/openharmony").is_dir() {
        return Ok(root.join("default"));
    }
    if root.join("openharmony").is_dir() {
        return Ok(root.to_path_buf());
    }
    Err(format!(
        "{} is not an SDK root: no sdk-pkg.json or openharmony/ (expected a version dir or default/)",
        root.display()
    ))
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn item(base: &Path, label: &'static str, rel: &str, capability: &'static str) -> Item {
    let path = base.join(rel);
    let present = path.exists();
    let executable = is_executable(&path);
    Item {
        label,
        path,
        present,
        executable,
        capability,
    }
}

fn manifest(version_dir: &Path, errors: &mut Vec<String>) -> Option<Manifest> {
    let path = version_dir.join("sdk-pkg.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => {
            errors.push(format!("read {}: {e}", path.display()));
            return None;
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => {
            errors.push(format!("parse {}: {e}", path.display()));
            return None;
        }
    };
    let data = match value.get("data") {
        Some(data) if data.is_object() => data,
        _ => {
            errors.push(format!("{} has no `data` object", path.display()));
            return None;
        }
    };
    let get = |key: &str| {
        data.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let version = get("version");
    let api = get("apiVersion");
    let platform = get("platformVersion");
    let release = get("releaseType").unwrap_or_else(|| "unknown".to_string());
    if version.is_none() {
        errors.push("sdk-pkg.json data.version is missing/empty".into());
    }
    if api.is_none() {
        errors.push("sdk-pkg.json data.apiVersion is missing/empty".into());
    }
    if platform.is_none() {
        errors.push("sdk-pkg.json data.platformVersion is missing/empty".into());
    }
    Some(Manifest {
        version: version.unwrap_or_default(),
        api: api.unwrap_or_default(),
        platform: platform.unwrap_or_default(),
        release,
    })
}

pub(crate) fn inspect(root: &Path) -> Result<Report, String> {
    let version_dir = locate_version_dir(root)?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let manifest = manifest(&version_dir, &mut errors);
    let oh = version_dir.join("openharmony");

    let mut components = Vec::new();
    for name in REQUIRED_COMPONENTS {
        let path = oh.join(name);
        let present = path.is_dir();
        if !present {
            errors.push(format!("required component missing: openharmony/{name}"));
        }
        components.push(Item {
            label: name,
            path,
            present,
            executable: false,
            capability: "SDK",
        });
    }

    let mut required_tools = Vec::new();
    for (label, rel) in REQUIRED_TOOLS {
        let item = item(&oh, label, rel, "SDK");
        if !item.present {
            errors.push(format!("required tool missing: {rel}"));
        } else if !item.executable {
            errors.push(format!("required tool is not executable: {rel}"));
        }
        required_tools.push(item);
    }

    let mut conditional_tools = Vec::new();
    for (label, rel, capability) in CONDITIONAL_TOOLS {
        let item = item(&oh, label, rel, capability);
        if !item.present {
            warnings.push(format!(
                "{capability} tool missing: {rel} (capability not claimed)"
            ));
        } else if !item.executable {
            warnings.push(format!(
                "{capability} tool is not executable: {rel} (capability not claimed)"
            ));
        }
        conditional_tools.push(item);
    }

    Ok(Report {
        root: root.to_path_buf(),
        version_dir,
        manifest,
        components,
        required_tools,
        conditional_tools,
        errors,
        warnings,
    })
}

fn status(item: &Item) -> &'static str {
    if !item.present {
        "missing"
    } else if item.executable {
        "ok"
    } else {
        "not-executable"
    }
}

pub(crate) fn run(path: Option<&Path>) -> Result<(), String> {
    let root = match path {
        Some(path) => path.to_path_buf(),
        None => crate::sdk::manage::sdk_dir("")?,
    };
    let report = inspect(&root)?;
    println!("SDK check: {}", report.root.display());
    println!("  version dir: {}", report.version_dir.display());
    if let Some(m) = &report.manifest {
        println!(
            "  manifest: version={} api={} platform={} release={}",
            m.version, m.api, m.platform, m.release
        );
    } else {
        println!("  manifest: missing/unreadable");
    }
    println!("  components:");
    for component in &report.components {
        println!(
            "    {:<12} {:<5} {}",
            component.label,
            if component.present { "ok" } else { "missing" },
            component.path.display()
        );
    }
    println!("  required tools:");
    for tool in &report.required_tools {
        println!(
            "    {:<12} {:<14} {}",
            tool.label,
            status(tool),
            tool.path.display()
        );
    }
    println!("  conditional tools (availability only; not wired):");
    for tool in &report.conditional_tools {
        println!(
            "    {:<18} {:<14} {} [{}]",
            tool.label,
            status(tool),
            tool.path.display(),
            tool.capability
        );
    }
    for warning in &report.warnings {
        println!("  ⚠ {warning}");
    }
    if report.errors.is_empty() {
        println!("result: PASS ({} warning(s))", report.warnings.len());
        Ok(())
    } else {
        for error in &report.errors {
            eprintln!("  ✗ {error}");
        }
        Err(format!("SDK check found {} error(s)", report.errors.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("sdk-check-{tag}-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, executable: bool) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"fixture").unwrap();
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms).unwrap();
        }
    }

    fn make_sdk(
        tag: &str,
        missing_required: Option<&str>,
        missing_conditional: Option<&str>,
    ) -> PathBuf {
        let root = fixture(tag);
        fs::write(
            root.join("sdk-pkg.json"),
            r#"{"data":{"apiVersion":"26","platformVersion":"26.0.0","version":"26.0.0.38","releaseType":"Release"}}"#,
        )
        .unwrap();
        for component in REQUIRED_COMPONENTS {
            fs::create_dir_all(root.join("openharmony").join(component)).unwrap();
        }
        for (label, rel) in REQUIRED_TOOLS {
            if missing_required == Some(*label) {
                continue;
            }
            write_file(&root.join("openharmony").join(rel), true);
        }
        for (label, rel, _) in CONDITIONAL_TOOLS {
            if missing_conditional == Some(*label) {
                continue;
            }
            write_file(&root.join("openharmony").join(rel), true);
        }
        root
    }

    #[test]
    fn complete_sdk_passes_and_reports_conditional_tools() {
        let root = make_sdk("ok", None, None);
        let report = inspect(&root).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.components.len(), 5);
        assert!(report.conditional_tools.iter().all(|t| t.present));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_required_tool_fails() {
        let root = make_sdk("req", Some("restool"), None);
        let report = inspect(&root).unwrap();
        assert!(
            report.errors.iter().any(|e| e.contains("restool")),
            "{:?}",
            report.errors
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_conditional_tool_is_warning_not_error() {
        let root = make_sdk("cond", None, Some("glslang_validator"));
        let report = inspect(&root).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("glslang_validator")),
            "{:?}",
            report.warnings
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_manifest_fails() {
        let root = make_sdk("bad", None, None);
        fs::write(root.join("sdk-pkg.json"), "{").unwrap();
        let report = inspect(&root).unwrap();
        assert!(report.manifest.is_none());
        assert!(!report.errors.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn default_layout_is_resolved() {
        let root = fixture("default");
        let version = root.join("default");
        fs::create_dir_all(&version).unwrap();
        fs::write(
            version.join("sdk-pkg.json"),
            r#"{"data":{"apiVersion":"26","platformVersion":"26.0.0","version":"26.0.0.38"}}"#,
        )
        .unwrap();
        for component in REQUIRED_COMPONENTS {
            fs::create_dir_all(version.join("openharmony").join(component)).unwrap();
        }
        let report = inspect(&root).unwrap();
        assert_eq!(report.version_dir, version);
        assert!(report.errors.iter().any(|e| e.contains("es2abc")));
        let _ = fs::remove_dir_all(root);
    }
}
