// Deploy: push, run and uninstall after a build.
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::support::result::{Code, Envelope, Error};

/// One package a push installed, summarised from the file itself.
#[derive(Debug, Clone)]
pub(crate) struct PushPackage {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub bundle: Option<String>,
    pub version: Option<String>,
}

/// `hvolt push`: install the project's signed packages (or `--hap`), text by default.
pub(crate) fn push(
    device: Option<String>,
    device_flag: Option<String>,
    hap: Option<PathBuf>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let device = warn_if_conflict(device, device_flag, "push");
    // What would be installed is decided before the device is contacted, so "there is nothing
    // signed to push" is a precondition of this build (4) rather than a remote failure (5):
    // the status used to come from the chain's own message wording, and the two commands then
    // disagreed about the same condition.
    let paths: Vec<PathBuf> = match &hap {
        Some(package) => {
            if !package.is_file() {
                return Err(push_failure(
                    Error::new(
                        code("IO.NOT_FOUND"),
                        format!("{}: no such file", package.display()),
                    ),
                    &started,
                ));
            }
            vec![package.clone()]
        }
        None => {
            crate::build::deps::pipeline::find_signed_packages(Path::new(".")).unwrap_or_default()
        }
    };
    if paths.is_empty() {
        return Err(push_failure(
            Error::new(
                code("SIGN.MATERIAL.MISSING"),
                "no *-signed.hap or *-signed.hsp in output/, output/<product>/ or build/ — run \
                 `hvolt build` first",
            ),
            &started,
        ));
    }
    let result = match &hap {
        Some(package) => crate::build::deps::pipeline::push_package(package, device.as_deref()),
        None => {
            crate::build::deps::pipeline::push_app(std::path::Path::new("."), device.as_deref())
        }
    };
    match result {
        Ok(()) => {
            if json {
                let rows: Vec<PushPackage> =
                    paths.iter().map(|path| summarize_package(path)).collect();
                let envelope = Envelope::new("push")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(push_data(true, device.as_deref(), &rows));
                print_envelope(&envelope);
            }
            Ok(())
        }
        Err(message) => Err(push_failure(
            Error::new(code("DEVICE.REMOTE"), message).hint(
                crate::support::result::Hint::suggestion(
                    "install order to check: signature trust → bundle identity (an installed \
                     version must share the signature) → profile validity → device constraints \
                     (space, package manager); runtime permission failures come from the API, \
                     module declarations or ACL, not from re-signing",
                ),
            ),
            &started,
        )),
    }
}

/// Render `push`'s terminal failure the way the command answers, then hand it back.
fn push_failure(error: Error, started: &std::time::Instant) -> Error {
    let json = crate::support::cli::json_requested();
    if json {
        let envelope = Envelope::new("push")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .fail(error.clone());
        print_envelope(&envelope);
    }
    error
}

/// One registered code, by its literal.
fn code(text: &str) -> Code {
    Code::new(text).unwrap_or_else(|_| Code::internal())
}

/// One package as the CLI reports it: size and digest from the file, identity from its manifest.
pub(crate) fn summarize_package(path: &Path) -> PushPackage {
    let bytes = std::fs::read(path).unwrap_or_default();
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    PushPackage {
        path: path.display().to_string(),
        bytes: bytes.len() as u64,
        sha256,
        bundle: crate::project::hap::bundle_name(path).ok(),
        version: hap_version(path),
    }
}

/// `app.versionName` from the package's own `module.json` (any read failure is `None`).
fn hap_version(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let name = ["module.json", "bundle-info"]
        .iter()
        .find(|name| archive.by_name(name).is_ok())?
        .to_string();
    let mut entry = archive.by_name(&name).ok()?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut entry, &mut text).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("app")
        .and_then(|app| app.get("versionName"))
        .and_then(|version| version.as_str())
        .map(str::to_string)
}

pub(crate) fn push_data(
    installed: bool,
    device: Option<&str>,
    rows: &[PushPackage],
) -> serde_json::Value {
    let packages = package_rows(rows);
    serde_json::json!({
        "installed": installed,
        "device": device,
        "count": packages.len(),
        "bytes": rows.iter().map(|row| row.bytes).sum::<u64>(),
        "packages": packages,
    })
}

/// One package as the JSON the push and run payloads both carry.
fn package_rows(rows: &[PushPackage]) -> Vec<serde_json::Value> {
    rows.iter()
        .map(|row| {
            serde_json::json!({
                "path": row.path,
                "bytes": row.bytes,
                "sha256": row.sha256,
                "bundle": row.bundle,
                "version": row.version,
            })
        })
        .collect()
}

/// The contract serialises the envelope; nothing else is printed in `--json` mode.
fn print_envelope(envelope: &Envelope) {
    crate::support::cli::emit(envelope);
}

pub(crate) fn run(device: Option<String>, device_flag: Option<String>) {
    let device = warn_if_conflict(device, device_flag, "run");
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let project = std::path::Path::new(".");
    // What the chain is about to do, read from the same config it reads: a project with no
    // signing declaration pushes the package `sign --local` left behind instead of building,
    // and that branch does not launch.
    let (bundle, builds, starts) = run_plan(project);
    crate::build::deps::pipeline::run(project, device.as_deref());
    if !json {
        return;
    }
    // The chain returned success, so every signed package it found is installed; the package
    // facts come from the files themselves, and `pid` is read back from the device.
    let rows: Vec<PushPackage> = crate::build::deps::pipeline::find_signed_packages(project)
        .unwrap_or_default()
        .iter()
        .map(|path| summarize_package(path))
        .collect();
    let mut data = serde_json::json!({
        "built": builds,
        "installed": true,
        "packages": package_rows(&rows),
        "bundle": bundle,
        "started": starts,
    });
    if builds {
        if let Some(build) = crate::cli::build::build_payload(project) {
            data["build"] = build;
        }
    }
    if starts {
        if let Some(pid) = running_pid(device.as_deref(), &bundle) {
            data["pid"] = serde_json::json!(pid);
        }
    }
    print_envelope(
        &Envelope::new("run")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .with_data(data),
    );
}

/// What `pipeline::run` will do with this project: `(bundle, builds, starts)`.
///
/// A project with an `[app.signing]` table for its product is built, signed and then launched;
/// without one the chain pushes the signed package that is already on disk and returns before
/// the launch (`pipeline::run`'s no-signing branch).
fn run_plan(project: &Path) -> (String, bool, bool) {
    let Ok(declared) = crate::support::config::AppConfig::from_file(&project.join("hvolt.toml"))
    else {
        return (String::new(), false, false);
    };
    let bundle = declared.app.bundle.clone();
    let product = declared.default_product_name().to_string();
    let Ok(config) = declared.with_product(&product) else {
        return (bundle, false, false);
    };
    let builds = !config.app.signing.is_empty();
    let starts = builds && config.app.signing_for(&product).is_some();
    (bundle, builds, starts)
}

/// The launched process's pid, read from the device with the same read-only channel the chain
/// uses. A pid is evidence, not a success condition: a device that answers nothing omits it.
fn running_pid(device: Option<&str>, bundle: &str) -> Option<u32> {
    if bundle.is_empty() {
        return None;
    }
    let target = crate::device::target::resolve_target(device).ok()?;
    let output = crate::device::devtools::sh_line_at(
        &target,
        &format!("pidof {bundle}"),
        std::time::Duration::from_secs(10),
    )
    .ok()?;
    output.split_whitespace().next()?.parse().ok()
}

/// A synthetic `run.data` for the registry's shape gate: `run` needs a project and a device, so
/// the gate validates this sample instead of a produced payload.
#[cfg(test)]
pub(crate) fn sample_data() -> serde_json::Value {
    serde_json::json!({
        "built": true,
        "build": crate::cli::build::sample_data(),
        "installed": true,
        "packages": [{
            "path": "output/default/entry-signed.hap",
            "bytes": 2_698_717,
            "sha256": "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9",
            "bundle": "com.example.demo",
            "version": "1.0.0",
        }],
        "bundle": "com.example.demo",
        "started": true,
        "pid": 12_345,
    })
}

pub(crate) fn uninstall(bundle: Option<String>, yes: bool, device: Option<String>) {
    let started = std::time::Instant::now();
    // The convenience leaf removes a package and its data, which is exactly the irreversible
    // step the device leaves ask `--yes` for; it now asks too.
    if !yes {
        crate::support::cli::report_and_exit(
            Error::new(
                code("CLI.USAGE"),
                "uninstalling removes the package and its data",
            )
            .hint(crate::support::result::Hint::suggestion(
                "pass --yes to confirm, or use `hvolt device app uninstall -k` to keep the data",
            )),
        );
    }
    // The action comes first: the config read is the reason, not the instruction.
    let bundle = bundle.unwrap_or_else(|| {
        let config =
            crate::support::config::AppConfig::from_file(std::path::Path::new("hvolt.toml"))
                .unwrap_or_else(|e| {
                    crate::support::cli::fail(
                        "IO",
                        format!("pass the bundle name explicitly: no usable hvolt.toml here ({e})"),
                    )
                });
        config.app.bundle
    });
    if let Err(message) = crate::device::devtools::uninstall(&bundle, device.as_deref()) {
        crate::support::cli::report_and_exit(Error::new(code("DEVICE.REMOTE"), message));
    }
    if crate::support::cli::json_requested() {
        crate::support::cli::emit(
            &Envelope::new("uninstall")
                .with_duration_ms(started.elapsed().as_millis() as u64)
                .with_data(serde_json::json!({
                    "bundle": bundle,
                    "uninstalled": true,
                })),
        );
    }
}

/// positional + flag both given → honor positional, say so (never silently)
fn warn_if_conflict(pos: Option<String>, flag: Option<String>, cmd: &str) -> Option<String> {
    match (pos, flag) {
        (Some(p), Some(f)) => {
            eprintln!(
                "note: both positional and -d given to {}; using positional '{}', ignoring '{}'",
                cmd, p, f
            );
            Some(p)
        }
        (p, f) => p.or(f),
    }
}

#[cfg(test)]
mod push_tests {
    use std::io::Write;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("target"));
        let path = base.join("device-tests").join(format!(
            "{tag}-{}-{:08x}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&path).expect("create test directory");
        path
    }

    /// A minimal HAP: a zip whose `module.json` declares bundle and version.
    fn hap(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        let file = std::fs::File::create(&path).expect("create hap");
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("module.json", zip::write::SimpleFileOptions::default())
            .expect("module entry");
        zip.write_all(
            br#"{"app":{"bundleName":"com.example.demo","versionName":"1.2.3","versionCode":1000003},"module":{"name":"entry","type":"entry"}}"#,
        )
        .expect("write manifest");
        zip.finish().expect("finish zip");
        path
    }

    #[test]
    fn summarize_package_reads_size_digest_bundle_and_version() {
        let dir = scratch("push-summary");
        let path = hap(&dir, "entry-signed.hap");
        let row = super::summarize_package(&path);
        assert_eq!(row.path, path.display().to_string());
        assert!(row.bytes > 0);
        assert_eq!(row.sha256.len(), 64);
        assert_eq!(row.bundle.as_deref(), Some("com.example.demo"));
        assert_eq!(row.version.as_deref(), Some("1.2.3"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn push_data_counts_and_sums_the_packages() {
        let dir = scratch("push-data");
        let first = super::summarize_package(&hap(&dir, "a.hap"));
        let second = super::summarize_package(&hap(&dir, "b.hap"));
        let total = first.bytes + second.bytes;
        let data = super::push_data(true, Some("3DK0124929000096"), &[first, second]);
        assert_eq!(data["installed"], true);
        assert_eq!(data["device"], "3DK0124929000096");
        assert_eq!(data["count"], 2);
        assert_eq!(data["bytes"], total);
        assert_eq!(data["packages"][0]["bundle"], "com.example.demo");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_precondition_codes_answer_with_their_own_status() {
        for (text, exit) in [
            ("SIGN.MATERIAL.MISSING", 4),
            ("IO.NOT_FOUND", 3),
            ("DEVICE.REMOTE", 5),
        ] {
            assert_eq!(super::code(text).exit().as_i32(), exit, "{text}");
        }
    }
}
