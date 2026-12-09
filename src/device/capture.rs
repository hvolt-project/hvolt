//! `device capture`: one PNG screenshot, pulled through hvolt's file channel.
//!
//! The device runs `uitest screenCap -p <tmp>`; hvolt pulls the bytes, checks the PNG signature
//! and IHDR header, and writes the image plus a manifest. An existing local file is never
//! overwritten, nothing is truncated, and a device refusal is reported with its own text.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::device::file;
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};
use crate::device::trace::write_atomic;

pub(crate) const CAPTURE_IDLE: Duration = Duration::from_secs(180);

/// A completed capture.
#[derive(Debug, Clone)]
pub(crate) struct Capture {
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub manifest_path: PathBuf,
    pub manifest_sha256: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
pub(crate) enum CaptureError {
    Usage(String),
    Io(String),
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CaptureError::Usage(text)
            | CaptureError::Io(text)
            | CaptureError::Transport(text)
            | CaptureError::Remote(text)
            | CaptureError::Permission(text)
            | CaptureError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for CaptureError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => CaptureError::Transport(error.to_string()),
            _ => CaptureError::Remote(error.to_string()),
        }
    }
}

impl From<file::FileError> for CaptureError {
    fn from(error: file::FileError) -> Self {
        match error {
            file::FileError::LocalIo(_) => CaptureError::Io(error.to_string()),
            file::FileError::Transport(_) | file::FileError::Timeout => {
                CaptureError::Transport(error.to_string())
            }
            file::FileError::InvalidArgument(text) => CaptureError::Usage(text),
            file::FileError::Device(text) => CaptureError::Remote(text),
            _ => CaptureError::Protocol(error.to_string()),
        }
    }
}

/// Capture one screenshot. Refuses an existing `local` before touching the device.
pub(crate) fn capture(
    conn: &mut HdcConn,
    remote: &str,
    local: &Path,
    idle: Duration,
) -> Result<Capture, CaptureError> {
    if local.exists() {
        return Err(CaptureError::Usage(format!(
            "refusing to overwrite an existing file: {}",
            local.display()
        )));
    }
    if remote.is_empty() || remote.contains('\0') {
        return Err(CaptureError::Protocol(
            "empty or NUL remote path".to_string(),
        ));
    }
    let argv = vec![
        "uitest".to_string(),
        "screenCap".to_string(),
        "-p".to_string(),
        remote.to_string(),
    ];
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).trim().to_string();
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&output) => {
            return Err(CaptureError::Permission(output))
        }
        ShellEnd::Exited(_) => return Err(CaptureError::Remote(output)),
        end => {
            return Err(CaptureError::Transport(format!(
                "uitest screenCap ended without an exit status ({end:?})"
            )))
        }
    }
    if !output.contains("ScreenCap saved to") {
        return Err(CaptureError::Remote(if output.is_empty() {
            "uitest did not report a saved screenshot".to_string()
        } else {
            output
        }));
    }

    let mut progress = |_sent: u64, _total: u64| {};
    let report = file::pull(conn, remote, local, &mut progress)?;
    let bytes = std::fs::read(local)
        .map_err(|error| CaptureError::Io(format!("read {}: {error}", local.display())))?;
    let (width, height) = match png_size(&bytes) {
        Ok(size) => size,
        Err(reason) => {
            let _ = std::fs::remove_file(local);
            return Err(CaptureError::Protocol(format!(
                "the device did not produce a PNG: {reason}"
            )));
        }
    };
    let sha256 = hex(&Sha256::digest(&bytes));
    let created_at = now_epoch();
    let manifest = serde_json::json!({
        "schema": "hvolt.capture/v1",
        "created_at": created_at,
        "created_at_utc": crate::device::diag::utc_string(created_at),
        "device_argv": argv,
        "remote": remote,
        "path": local.display().to_string(),
        "bytes": report.bytes,
        "sha256": sha256,
        "mime": "image/png",
        "width": width,
        "height": height,
        "truncated": false,
        "device_output": output,
    });
    let manifest_body = serde_json::to_vec_pretty(&manifest)
        .map_err(|error| CaptureError::Protocol(format!("manifest json: {error}")))?;
    let manifest_path = PathBuf::from(format!("{}.manifest.json", local.display()));
    if let Err(error) = write_atomic(&manifest_path, &manifest_body) {
        let _ = std::fs::remove_file(local);
        return Err(CaptureError::Io(error.to_string()));
    }
    let _ = shell::run_argv(
        conn,
        &["rm".to_string(), "-f".to_string(), remote.to_string()],
        idle,
        &std::sync::atomic::AtomicBool::new(false),
    );
    Ok(Capture {
        path: local.to_path_buf(),
        bytes: report.bytes,
        sha256,
        manifest_path,
        manifest_sha256: hex(&Sha256::digest(&manifest_body)),
        width,
        height,
    })
}

/// PNG signature + IHDR dimensions; anything else is not a PNG.
pub(crate) fn png_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 {
        return Err(format!("only {} bytes", bytes.len()));
    }
    if &bytes[..8] != SIGNATURE {
        return Err("bad PNG signature".to_string());
    }
    if &bytes[12..16] != b"IHDR" {
        return Err("first chunk is not IHDR".to_string());
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return Err(format!("empty dimensions {width}x{height}"));
    }
    Ok((width, height))
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

fn now_epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
