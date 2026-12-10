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
    json: bool,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let device = warn_if_conflict(device, device_flag, "push");
    let result = match &hap {
        Some(package) => crate::build::deps::pipeline::push_package(package, device.as_deref()),
        None => {
            crate::build::deps::pipeline::push_app(std::path::Path::new("."), device.as_deref())
        }
    };
    match result {
        Ok(()) => {
            if json {
                let paths: Vec<PathBuf> = match &hap {
                    Some(package) => vec![package.clone()],
                    None => crate::build::deps::pipeline::find_signed_packages(Path::new("."))
                        .unwrap_or_default(),
                };
                let rows: Vec<PushPackage> =
                    paths.iter().map(|path| summarize_package(path)).collect();
                let envelope = Envelope::new("push")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(push_data(true, device.as_deref(), &rows));
                print_envelope(&envelope);
            }
            Ok(())
        }
        Err(message) => {
            if json {
                let error = Error::new(push_code(&message), message);
                let envelope = Envelope::new("push")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                print_envelope(&envelope);
                Err(error)
            } else {
                crate::build::deps::pipeline::report_push_failure(message)
            }
        }
    }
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
    let packages: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| {
            serde_json::json!({
                "path": row.path,
                "bytes": row.bytes,
                "sha256": row.sha256,
                "bundle": row.bundle,
                "version": row.version,
            })
        })
        .collect();
    serde_json::json!({
        "installed": installed,
        "device": device,
        "count": packages.len(),
        "bytes": rows.iter().map(|row| row.bytes).sum::<u64>(),
        "packages": packages,
    })
}

fn push_code(message: &str) -> Code {
    let name = if message.contains("not found") {
        "DEVICE.NOT_FOUND"
    } else if message.contains("not signed") || message.contains("no signed package") {
        "CLI.USAGE"
    } else {
        "DEVICE.REMOTE"
    };
    Code::new(name).expect("registered code family")
}

/// The contract serialises the envelope; nothing else is printed in `--json` mode.
fn print_envelope(envelope: &Envelope) {
    println!(
        "{}",
        serde_json::to_string_pretty(envelope).expect("envelope serialises")
    );
}

pub(crate) fn run(device: Option<String>, device_flag: Option<String>) {
    let device = warn_if_conflict(device, device_flag, "run");
    crate::build::deps::pipeline::run(std::path::Path::new("."), device.as_deref());
}

pub(crate) fn uninstall(bundle: Option<String>, device: Option<String>) {
    let b = bundle.unwrap_or_else(|| {
        let c = crate::support::config::AppConfig::from_file(std::path::Path::new("hvolt.toml"))
            .unwrap_or_else(|e| {
                eprintln!("✗ {} — pass the bundle name explicitly", e);
                crate::support::cli_exit(1);
            });
        c.app.bundle
    });
    if let Err(e) = crate::device::devtools::uninstall(&b, device.as_deref()) {
        eprintln!("✗ {}", e);
        crate::support::cli_exit(1);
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
    fn a_missing_package_maps_to_not_found_and_a_bad_signature_to_usage() {
        assert_eq!(
            super::push_code("x.hap not found").to_string(),
            "DEVICE.NOT_FOUND"
        );
        assert_eq!(
            super::push_code("a.hap is not signed — run `hvolt sign a.hap` first").to_string(),
            "CLI.USAGE"
        );
        assert_eq!(
            super::push_code("INSTALL_FAILED_VERIFY").to_string(),
            "DEVICE.REMOTE"
        );
    }
}
