//! `device bugreport [FILE]`: the device's own system report, captured as text.
//!
//! hdc's `bugreport` is not a file transfer: the host sends `CMD_UNITY_BUGREPORT_INIT` and the
//! device daemon runs `hidumper` and streams the result back as `CMD_UNITY_BUGREPORT_DATA`
//! chunks (`developtools_hdc @ master`, `src/daemon/daemon_unity.cpp: CommandDispatch`:
//! `case CMD_UNITY_BUGREPORT_INIT: currentDataCommand = CMD_UNITY_BUGREPORT_DATA;
//! ExecuteShell("hidumper");`). The enum values quoted from `src/common/define_enum.h` are
//! `CMD_UNITY_BUGREPORT_INIT = 1011` and `CMD_UNITY_BUGREPORT_DATA = 1012` (the block after
//! `CMD_JDWP_TRACK = 1009` and `CMD_UNITY_COMMAND_TAIL`).
//!
//! hvolt speaks the same command, so the bytes are the device's own report — not a local
//! re-assembly of `getprop`/`ps` output. A refusal arrives as an `MSG_FAIL` echo
//! (`CheckControl`: `persist.hdc.control.shell` must be `true`) and is reported as such. When a
//! local file is named, the report is written through a temporary file and renamed, so a failed
//! or interrupted write never replaces an existing file.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::device::hdc_proto::{
    new_channel_id, HdcConn, PayloadProtect, RecvError, CMD_KERNEL_CHANNEL_CLOSE, CMD_KERNEL_ECHO,
    V_CODE,
};

/// `define_enum.h`: `CMD_UNITY_BUGREPORT_INIT` (`hidumper` streaming starts here).
pub(crate) const CMD_UNITY_BUGREPORT_INIT: u16 = 1011;
/// `define_enum.h`: `CMD_UNITY_BUGREPORT_DATA` (one chunk of the report).
pub(crate) const CMD_UNITY_BUGREPORT_DATA: u16 = 1012;
/// `MessageLevel::MSG_FAIL` (`define_enum.h`).
const MSG_FAIL: u8 = 0;

/// A full system report is large; `hidumper` on the recorded device took tens of seconds.
pub(crate) const BUGREPORT_IDLE: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub(crate) struct BugreportRun {
    pub text: String,
    pub bytes: usize,
    /// Local path when the report was also written to a file.
    pub path: Option<String>,
    /// SHA-256 of the report bytes when it was written.
    pub sha256: Option<String>,
}

#[derive(Debug)]
pub(crate) enum BugreportError {
    Transport(String),
    Remote(String),
    Io(String),
}

impl std::fmt::Display for BugreportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BugreportError::Transport(text)
            | BugreportError::Remote(text)
            | BugreportError::Io(text) => f.write_str(text),
        }
    }
}

/// Ask the daemon for the report and collect the streamed chunks.
pub(crate) fn collect(conn: &mut HdcConn, idle: Duration) -> Result<BugreportRun, BugreportError> {
    let channel = new_channel_id();
    let protect = |flag: u16| PayloadProtect {
        channel_id: channel,
        command_flag: flag,
        check_sum: 0,
        v_code: V_CODE,
    };
    conn.send_packet(protect(CMD_UNITY_BUGREPORT_INIT), b"")
        .map_err(BugreportError::Transport)?;

    let mut body: Vec<u8> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut last_frame = Instant::now();
    loop {
        let remaining = idle.saturating_sub(last_frame.elapsed());
        if remaining.is_zero() {
            close_channel(conn, channel);
            return Err(BugreportError::Transport(format!(
                "bugreport: the device sent no data for {}s",
                idle.as_secs()
            )));
        }
        let slice = conn
            .poll_slice()
            .map(|slice| slice.min(remaining))
            .unwrap_or(remaining);
        conn.set_read_timeout(slice)
            .map_err(BugreportError::Transport)?;
        match conn.recv_packet() {
            Ok((frame, chunk)) => {
                if frame.channel_id != channel {
                    continue;
                }
                match frame.command_flag {
                    CMD_UNITY_BUGREPORT_DATA => {
                        last_frame = Instant::now();
                        body.extend_from_slice(&chunk);
                    }
                    CMD_KERNEL_ECHO => {
                        last_frame = Instant::now();
                        if let Some((&level, text)) = chunk.split_first() {
                            if level == MSG_FAIL {
                                failures.push(String::from_utf8_lossy(text).into_owned());
                            }
                        }
                    }
                    CMD_KERNEL_CHANNEL_CLOSE => break,
                    _ => {}
                }
            }
            Err(RecvError::Timeout) => continue,
            Err(error) => {
                close_channel(conn, channel);
                return Err(BugreportError::Transport(format!(
                    "bugreport transport: {error:?}"
                )));
            }
        }
    }
    if body.is_empty() {
        if !failures.is_empty() {
            return Err(BugreportError::Remote(format!(
                "bugreport was refused: {}",
                failures.join("; ")
            )));
        }
        return Err(BugreportError::Remote(
            "bugreport returned no bytes".to_string(),
        ));
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok(BugreportRun {
        text,
        bytes: body.len(),
        path: None,
        sha256: None,
    })
}

/// Write the report atomically (`<path>.part` + rename) and record its digest.
pub(crate) fn write_file(run: &mut BugreportRun, path: &Path) -> Result<(), BugreportError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                BugreportError::Io(format!("create {}: {error}", parent.display()))
            })?;
        }
    }
    let part = path.with_extension(format!(
        "{}part",
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| format!("{extension}."))
            .unwrap_or_default()
    ));
    let mut file = std::fs::File::create(&part)
        .map_err(|error| BugreportError::Io(format!("create {}: {error}", part.display())))?;
    file.write_all(run.text.as_bytes())
        .map_err(|error| BugreportError::Io(format!("write {}: {error}", part.display())))?;
    file.flush()
        .map_err(|error| BugreportError::Io(format!("flush {}: {error}", part.display())))?;
    drop(file);
    std::fs::rename(&part, path).map_err(|error| {
        let _ = std::fs::remove_file(&part);
        BugreportError::Io(format!("rename {}: {error}", path.display()))
    })?;
    run.path = Some(path.display().to_string());
    run.sha256 = Some(sha256_hex(run.text.as_bytes()));
    Ok(())
}

/// The `device.tool.data` payload for one report (`parsed` carries the local file facts).
pub(crate) fn data(run: &BugreportRun) -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.bugreport/v1",
        "tool": "bugreport",
        "argv": ["bugreport"],
        "end": "exited",
        "remote_exit": 0,
        "raw_text": run.text,
        "raw_bytes": run.bytes,
        "truncated": false,
        "parsed": {
            "path": run.path,
            "bytes": run.bytes,
            "sha256": run.sha256,
        },
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn close_channel(conn: &mut HdcConn, channel: u32) {
    let protect = PayloadProtect {
        channel_id: channel,
        command_flag: CMD_KERNEL_CHANNEL_CLOSE,
        check_sum: 0,
        v_code: V_CODE,
    };
    let _ = conn.send_packet(protect, &[1]);
}
