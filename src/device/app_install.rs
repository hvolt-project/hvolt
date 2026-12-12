//! `device app install/uninstall`: the package install face (`hdc install` semantics) and the
//! matching uninstall.
//!
//! Install travels over hdc's app transfer: the host announces a `TransferConfig` whose
//! `functionName` is `install`, streams the package bytes and reads the installer's verdict
//! ([`crate::device::hdc_proto::install_on`]). The `-r/-s/-g/-u` options ride in
//! `TransferConfig.options`, exactly where `hdc install` puts them: the host forwards every
//! token that begins with `-` (`developtools_hdc src/host/host_app.cpp:BeginInstall`) and the
//! daemon pastes that string into `bm install <options> -p <staging>`
//! (`src/daemon/daemon_app.cpp:PackageShell`).
//!
//! `-p` in `hdc install` names the package path itself (a directory stands for every package in
//! it). Here it is the `--path` alternative to the positional argument; a directory installs
//! each `.hap`/`.hsp`/`.app` it holds in sorted order through the same transfer. The host packs a
//! directory into one `.tar` and lets `bm install -p <dir>` install it; this client installs the
//! directory's members one by one through the same installer, so a failure names the exact
//! package instead of one tar.
//!
//! Uninstall is `bm uninstall` on the device with the documented flags
//! (`docs/tools/bm-tool.md` §uninstall), every flag its own argv element, so a bundle name can
//! never be re-parsed by the device shell.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::device::app_lifecycle::check_name;
use crate::device::hdc_proto::{self, HdcConn};
use crate::device::shell::{self, ShellEnd, ShellError};

/// One install can wait the `bm install -w` maximum (600 s); the device answers much earlier in
/// practice. Uninstall shares the budget.
pub(crate) const INSTALL_IDLE: Duration = Duration::from_secs(600);

/// The `hdc install` switches this client can express.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InstallOptions {
    /// `-r`: overwrite an existing HAP/HSP (`bm install -r`).
    pub replace: bool,
    /// `-s`: the package is an inter-app HSP (`bm install -s`).
    pub shared: bool,
    /// `-g`: grant user_grant/manual_settings permissions of a debug package
    /// (`bm install -g`; only debug certificates in developer mode).
    pub grant: bool,
    /// `-u <userId>`: install for this user (`bm install -u`).
    pub user: Option<u32>,
}

impl InstallOptions {
    /// The `TransferConfig.options` string.
    ///
    /// Only tokens this module builds go in — booleans and a numeric user id — never caller
    /// text, because the daemon splices the string into a device-side command line.
    pub(crate) fn wire(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.replace {
            parts.push("-r".to_string());
        }
        if self.shared {
            parts.push("-s".to_string());
        }
        if self.grant {
            parts.push("-g".to_string());
        }
        if let Some(user) = self.user {
            parts.push("-u".to_string());
            parts.push(user.to_string());
        }
        parts.join(" ")
    }
}

/// The uninstall switches `bm uninstall` documents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UninstallOptions {
    /// `-k`: keep the bundle data (`bm uninstall -k`).
    pub keep_data: bool,
    /// `-s`: the bundle name is a shared bundle (`bm uninstall -s`).
    pub shared: bool,
    /// `-m <module>`: uninstall one module instead of the whole bundle.
    pub module: Option<String>,
    /// `-v <versionCode>`: uninstall one shared-bundle version.
    pub version: Option<u64>,
    /// `-u <userId>`: uninstall for this user.
    pub user: Option<u32>,
}

#[derive(Debug)]
pub(crate) enum InstallError {
    Usage(String),
    NotFound(String),
    Transport(String),
    Remote(String),
    Permission(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Usage(text)
            | InstallError::NotFound(text)
            | InstallError::Transport(text)
            | InstallError::Remote(text)
            | InstallError::Permission(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for InstallError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => InstallError::Transport(error.to_string()),
            _ => InstallError::Remote(error.to_string()),
        }
    }
}

/// One installed package as the report describes it: the file's own bytes, digest and identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstalledPackage {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub bundle: Option<String>,
}

/// The outcome of one install request (one or more packages, one transfer each).
#[derive(Debug, Clone)]
pub(crate) struct InstallReport {
    pub device: String,
    pub options: String,
    pub packages: Vec<InstalledPackage>,
    pub outputs: Vec<String>,
}

impl InstallReport {
    pub(crate) fn total_bytes(&self) -> u64 {
        self.packages.iter().map(|package| package.bytes).sum()
    }
}

/// One uninstall invocation: the exact argv and the device's own text.
#[derive(Debug, Clone)]
pub(crate) struct UninstallRun {
    pub device: String,
    pub bundle: String,
    pub argv: Vec<String>,
    pub output: String,
}

/// The package files one request names, sorted.
///
/// `--path` is the `hdc install -p` equivalent: a file is the package, a directory stands for
/// every package inside it. Giving both the positional package and `--path` is a usage error
/// rather than a silent priority rule.
pub(crate) fn plan(
    package: Option<&Path>,
    path: Option<&Path>,
) -> Result<Vec<PathBuf>, InstallError> {
    let chosen = match (package, path) {
        (Some(_), Some(_)) => {
            return Err(InstallError::Usage(
                "give either the package argument or --path, not both".to_string(),
            ))
        }
        (Some(package), None) | (None, Some(package)) => package,
        (None, None) => {
            return Err(InstallError::Usage(
                "name a package (or --path <file|dir>)".to_string(),
            ))
        }
    };
    if chosen.is_dir() {
        let mut found: Vec<PathBuf> = std::fs::read_dir(chosen)
            .map_err(|error| InstallError::NotFound(format!("read {}: {error}", chosen.display())))?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| is_package(path))
            .collect();
        found.sort();
        if found.is_empty() {
            return Err(InstallError::NotFound(format!(
                "{} holds no .hap/.hsp/.app package",
                chosen.display()
            )));
        }
        Ok(found)
    } else if chosen.is_file() {
        Ok(vec![chosen.to_path_buf()])
    } else {
        Err(InstallError::NotFound(format!(
            "{} not found",
            chosen.display()
        )))
    }
}

fn is_package(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("hap" | "hsp" | "app")
    )
}

/// Validate the names the switches claim about the packages, before anything is sent.
pub(crate) fn check(packages: &[PathBuf], options: &InstallOptions) -> Result<(), InstallError> {
    if packages.is_empty() {
        return Err(InstallError::Usage("no package to install".to_string()));
    }
    for package in packages {
        let name = package
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !is_package(package) {
            return Err(InstallError::Usage(format!(
                "{name}: not a .hap/.hsp/.app package"
            )));
        }
        if options.shared && !name.to_ascii_lowercase().ends_with(".hsp") {
            return Err(InstallError::Usage(format!(
                "--shared installs an inter-app HSP; {name} is not one"
            )));
        }
    }
    Ok(())
}

/// A HAP/HSP is installed only when it is signed; the device would otherwise answer a signature
/// error that says nothing about the fix. An `.app` is an outer container the signing-block
/// inspector does not read, so it is left to the device.
pub(crate) fn check_signed(package: &Path) -> Result<(), InstallError> {
    let is_hap = matches!(
        package
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("hap" | "hsp")
    );
    if !is_hap {
        return Ok(());
    }
    match crate::project::hap::is_signed(package) {
        Ok(true) => Ok(()),
        Ok(false) => Err(InstallError::Usage(format!(
            "{} is not signed — run `hvolt sign {}` first",
            package.display(),
            package.display()
        ))),
        Err(error) => Err(InstallError::Usage(format!(
            "{}: {error}",
            package.display()
        ))),
    }
}

fn summarize(package: &Path) -> InstalledPackage {
    let bytes = std::fs::read(package).unwrap_or_default();
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    InstalledPackage {
        path: package.display().to_string(),
        bytes: bytes.len() as u64,
        sha256,
        bundle: crate::project::hap::bundle_name(package).ok(),
    }
}

/// Install every package, one transfer each, on the already open session.
pub(crate) fn install(
    conn: &mut HdcConn,
    addr: &str,
    packages: &[PathBuf],
    options: &InstallOptions,
    idle: Duration,
) -> Result<InstallReport, InstallError> {
    let wire = options.wire();
    let mut rows = Vec::new();
    let mut outputs = Vec::new();
    for package in packages {
        let output =
            hdc_proto::install_on(conn, package, &wire, idle).map_err(classify_install_error)?;
        // The transfer has no exit code of its own: the installer's own success line is the only
        // positive evidence, and a clean transport carrying an error is still a failure.
        if !install_succeeded(&output) {
            return Err(InstallError::Remote(if output.trim().is_empty() {
                "installer printed nothing".to_string()
            } else {
                output
            }));
        }
        rows.push(summarize(package));
        outputs.push(output);
    }
    Ok(InstallReport {
        device: addr.to_string(),
        options: wire,
        packages: rows,
        outputs,
    })
}

/// The uninstall name rules, split out so the CLI can refuse a bad name before it connects.
pub(crate) fn check_uninstall(
    bundle: &str,
    options: &UninstallOptions,
) -> Result<(), InstallError> {
    check_name("bundle", bundle).map_err(|error| InstallError::Usage(error.to_string()))?;
    if let Some(module) = &options.module {
        check_name("module", module).map_err(|error| InstallError::Usage(error.to_string()))?;
    }
    Ok(())
}

/// `bm uninstall` with the documented flags; success is the installer's own line, not the exit
/// status alone.
pub(crate) fn uninstall(
    conn: &mut HdcConn,
    addr: &str,
    bundle: &str,
    options: &UninstallOptions,
    idle: Duration,
) -> Result<UninstallRun, InstallError> {
    check_uninstall(bundle, options)?;
    let mut argv: Vec<String> = vec![
        "bm".to_string(),
        "uninstall".to_string(),
        "-n".to_string(),
        bundle.to_string(),
    ];
    if let Some(module) = &options.module {
        argv.push("-m".to_string());
        argv.push(module.clone());
    }
    if options.keep_data {
        argv.push("-k".to_string());
    }
    if options.shared {
        argv.push("-s".to_string());
    }
    if let Some(version) = options.version {
        argv.push("-v".to_string());
        argv.push(version.to_string());
    }
    if let Some(user) = options.user {
        argv.push("-u".to_string());
        argv.push(user.to_string());
    }
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) if uninstall_succeeded(&output) => Ok(UninstallRun {
            device: addr.to_string(),
            bundle: bundle.to_string(),
            argv,
            output,
        }),
        ShellEnd::Exited(0) => Err(InstallError::Remote(if output.trim().is_empty() {
            "bm uninstall printed no success line".to_string()
        } else {
            output
        })),
        ShellEnd::Exited(_) if is_permission(&output) => Err(InstallError::Permission(output)),
        ShellEnd::Exited(_) => Err(InstallError::Remote(output)),
        end => Err(InstallError::Transport(format!(
            "bm uninstall ended without an exit status ({end:?})"
        ))),
    }
}

/// The installer reports success as `msg:install bundle successfully.` (hdc docs, Return value).
fn install_succeeded(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    lowered.contains("success") && !lowered.contains("fail") && !lowered.contains("error")
}

/// `bm uninstall` answers `uninstall bundle successfully.`.
fn uninstall_succeeded(text: &str) -> bool {
    // `bm uninstall` answers `uninstall bundle successfully.`; an empty exit-0 answer is not
    // that line, so it stays a remote error instead of being read as a silent success.
    text.to_ascii_lowercase().contains("success")
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

fn classify_install_error(text: String) -> InstallError {
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("permission denied") || lowered.contains("not permitted") {
        return InstallError::Permission(text);
    }
    if lowered.starts_with("read ")
        || lowered.contains("connect")
        || lowered.contains("transport")
        || lowered.contains("timed out")
    {
        return InstallError::Transport(text);
    }
    InstallError::Remote(text)
}
