//! Device file transfer: streaming frames, atomic local writes, explicit task teardown.
//!
//! Frames follow the daemon's `HdcFile` state machine:
//!
//! * push (host is master): `CHECK` (TransferConfig) → `BEGIN` (daemon) → `DATA`* → `FINISH(1)`
//!   → `FINISH(0)` (daemon) → channel close.
//! * pull (device is master): `INIT` (command line) → `CHECK` (TransferConfig) → `BEGIN` (host)
//!   → `DATA`* → `FINISH(1)` (device) → `FINISH(0)` (host) → channel close.
//!
//! `FINISH` is symmetric: each side sends `1` when its own IO finishes, and the peer answers `0`
//! to acknowledge and end the task (`HdcFile::WhenTransferFinish` / `CommandDispatch`). A peer
//! `FINISH(1)` therefore means completion, not failure; a failed transfer arrives as `MSG_FAIL`
//! text, so a push succeeds only when no failure text arrived and the byte count matches.
//! `DATA` carries a 64-byte `TransferPayload` header followed by the bytes; `index` is an
//! absolute byte offset, so a dropped frame leaves a hole and the total length alone cannot
//! prove integrity.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::shell::{self, ShellEnd};

use super::hdc_proto::{
    new_channel_id, put_str, put_uint, HdcConn, PayloadProtect, RecvError, CMD_FILE_BEGIN,
    CMD_FILE_CHECK, CMD_FILE_DATA, CMD_FILE_FINISH, CMD_FILE_INIT, CMD_KERNEL_CHANNEL_CLOSE,
    CMD_KERNEL_ECHO, CMD_KERNEL_WAKEUP_SLAVETASK, FILE_CHUNK, FILE_PACKAGE_HEAD, V_CODE,
};

/// Silence allowed while waiting for the device to open the transfer.
const OPEN_IDLE: Duration = Duration::from_secs(25);
/// Silence allowed between two data frames.
const DATA_IDLE: Duration = Duration::from_secs(30);
/// Silence allowed while the daemon reports the transfer result.
const FINISH_IDLE: Duration = Duration::from_secs(30);
/// Time to wait for the daemon to close the task after our final `FINISH(0)`.
const CLOSE_IDLE: Duration = Duration::from_secs(2);
/// `MessageLevel::MSG_FAIL` — the level byte that marks a device error message.
const MSG_FAIL: u8 = 0;

/// What a completed transfer reports.
#[derive(Debug)]
pub(crate) struct TransferReport {
    pub bytes: u64,
    pub sha256: String,
    /// Device-side message attached to a successful transfer, when the daemon sent one.
    pub device_message: Option<String>,
}

/// Push options that change the wire request.
#[derive(Debug, Default)]
pub(crate) struct PushOptions<'a> {
    /// Debug-app sandbox name (`-b`); the daemon reads it from `TransferConfig.reserve1`.
    pub bundle: Option<&'a str>,
}

#[derive(Debug)]
pub(crate) enum FileError {
    LocalIo(String),
    Device(String),
    Protocol(String),
    Transport(String),
    Timeout,
    Unsupported(String),
    SizeMismatch { expected: u64, actual: u64 },
    FrameGap { expected: u64, actual: u64 },
    InvalidArgument(String),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocalIo(e) => write!(f, "local file: {e}"),
            Self::Device(e) => write!(f, "device rejected the transfer: {e}"),
            Self::Protocol(e) => write!(f, "file protocol: {e}"),
            Self::Transport(e) => write!(f, "file transport: {e}"),
            Self::Timeout => write!(f, "file transfer timed out"),
            Self::Unsupported(e) => write!(f, "unsupported: {e}"),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "size mismatch: expected {expected} bytes, received {actual}"
                )
            }
            Self::FrameGap { expected, actual } => {
                write!(
                    f,
                    "frame gap: expected offset {expected}, frame carried {actual}"
                )
            }
            Self::InvalidArgument(e) => write!(f, "invalid argument: {e}"),
        }
    }
}

impl From<FileError> for String {
    fn from(e: FileError) -> Self {
        e.to_string()
    }
}

impl From<RecvError> for FileError {
    fn from(e: RecvError) -> Self {
        match e {
            RecvError::Timeout => Self::Timeout,
            RecvError::Closed => Self::Transport("device closed the connection".to_string()),
            RecvError::Protocol(e) => Self::Protocol(e),
            RecvError::Io(e) => Self::Transport(e),
        }
    }
}

fn frame(channel: u32, command: u16) -> PayloadProtect {
    PayloadProtect {
        channel_id: channel,
        command_flag: command,
        check_sum: 0,
        v_code: V_CODE,
    }
}

/// A device path travels inside the daemon's command line and its `TransferConfig`, so it must
/// be non-empty and free of NUL and of the double quote that splits that command line.
/// The path rule the directory walker shares with the single-file transfer.
pub(crate) fn validate_remote_path(remote: &str) -> Result<(), FileError> {
    validate_remote(remote)
}

fn validate_remote(remote: &str) -> Result<(), FileError> {
    if remote.is_empty() {
        return Err(FileError::InvalidArgument("empty device path".to_string()));
    }
    if remote.contains('\0') || remote.contains('"') {
        return Err(FileError::InvalidArgument(format!(
            "device path contains a NUL or a double quote: {remote}"
        )));
    }
    Ok(())
}

fn transfer_config(size: u64, remote: &str, name: &str, options: &PushOptions<'_>) -> Vec<u8> {
    let mut config = Vec::new();
    put_uint(&mut config, 1, size); // fileSize
    put_uint(&mut config, 2, 0); // atime (ns)
    put_uint(&mut config, 3, 0); // mtime (ns)
    put_str(&mut config, 4, ""); // options
    put_str(&mut config, 5, remote); // path on the device
    put_str(&mut config, 6, name); // optionalName
    put_uint(&mut config, 7, 0); // updateIfNew
    put_uint(&mut config, 8, 0); // compressType: none
    put_uint(&mut config, 9, 0); // holdTimestamp
    put_str(&mut config, 10, ""); // functionName
    put_str(&mut config, 11, ""); // clientCwd
    put_str(&mut config, 12, options.bundle.unwrap_or("")); // reserve1: sandbox bundle
    put_str(&mut config, 13, ""); // reserve2
    config
}

/// Text of a `CMD_KERNEL_ECHO` frame when it carries a failure (level byte `MSG_FAIL`).
fn device_failure(payload: &[u8]) -> Option<String> {
    let (level, text) = payload.split_first()?;
    if *level != MSG_FAIL {
        return None;
    }
    let text = String::from_utf8_lossy(text).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Text of a `CMD_KERNEL_ECHO` frame that is informational (`MSG_INFO` / `MSG_OK`).
fn device_info(payload: &[u8]) -> Option<String> {
    let (level, text) = payload.split_first()?;
    if *level == MSG_FAIL {
        return None;
    }
    let text = String::from_utf8_lossy(text).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Next frame that belongs to our task channel, skipping session traffic (heartbeats).
fn recv_ours(
    conn: &mut HdcConn,
    channel: u32,
    idle: Duration,
) -> Result<(u16, Vec<u8>), FileError> {
    let deadline = Instant::now() + idle;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(FileError::Timeout);
        }
        let slice = conn
            .poll_slice()
            .map(|s| s.min(remaining))
            .unwrap_or(remaining);
        conn.set_read_timeout(slice).map_err(FileError::Transport)?;
        match conn.recv_packet() {
            Ok((frame, payload)) => {
                if frame.channel_id == channel {
                    return Ok((frame.command_flag, payload));
                }
            }
            Err(RecvError::Timeout) => continue,
            Err(error) => return Err(FileError::from(error)),
        }
    }
}

fn close_channel(conn: &mut HdcConn, channel: u32) {
    let _ = conn.send_packet(frame(channel, CMD_KERNEL_CHANNEL_CLOSE), &[1]);
}

/// Wait until the daemon has the destination open (`CMD_FILE_BEGIN`).
fn await_begin(conn: &mut HdcConn, channel: u32) -> Result<(), FileError> {
    loop {
        let (flag, payload) = recv_ours(conn, channel, OPEN_IDLE)?;
        match flag {
            CMD_FILE_BEGIN => return Ok(()),
            CMD_KERNEL_ECHO => {
                if let Some(text) = device_failure(&payload) {
                    return Err(FileError::Device(text));
                }
            }
            // The wake-up frame has no handler, so the fresh task answers it with a short
            // close. A longer close payload is the device explaining a refusal.
            CMD_KERNEL_CHANNEL_CLOSE if payload.len() > 2 => {
                let text = String::from_utf8_lossy(&payload).trim().to_string();
                return Err(FileError::Device(text));
            }
            CMD_KERNEL_CHANNEL_CLOSE => {}
            _ => {}
        }
    }
}

/// Wait for the daemon's verdict after our `FINISH(1)`.
fn await_finish(conn: &mut HdcConn, channel: u32) -> Result<Option<String>, FileError> {
    let mut message = None;
    loop {
        let (flag, payload) = recv_ours(conn, channel, FINISH_IDLE)?;
        match flag {
            CMD_FILE_FINISH => match payload.first() {
                // The device acknowledged our finish marker.
                Some(0) => return Ok(message),
                // The device finished writing on its own; acknowledge so its task can end.
                Some(1) => {
                    conn.send_packet(frame(channel, CMD_FILE_FINISH), &[0])
                        .map_err(FileError::Transport)?;
                    return Ok(message);
                }
                other => {
                    return Err(FileError::Protocol(format!(
                        "unexpected file finish payload {other:?}"
                    )))
                }
            },
            CMD_KERNEL_ECHO => {
                if let Some(text) = device_failure(&payload) {
                    return Err(FileError::Device(text));
                }
                if let Some(text) = device_info(&payload) {
                    message = Some(text);
                }
            }
            CMD_KERNEL_CHANNEL_CLOSE => {
                return Err(FileError::Device(message.unwrap_or_else(|| {
                    "device closed the transfer before reporting a result".to_string()
                })))
            }
            _ => {}
        }
    }
}

/// Wait for `CMD_FILE_CHECK` and return the announced file size.
fn await_check(conn: &mut HdcConn, channel: u32) -> Result<u64, FileError> {
    let mut message = None;
    loop {
        let (flag, payload) = recv_ours(conn, channel, OPEN_IDLE)?;
        match flag {
            CMD_FILE_CHECK => return parse_config_size(&payload),
            CMD_KERNEL_ECHO => {
                if let Some(text) = device_failure(&payload) {
                    return Err(FileError::Device(text));
                }
                if let Some(text) = device_info(&payload) {
                    message = Some(text);
                }
            }
            CMD_KERNEL_CHANNEL_CLOSE => {
                return Err(FileError::Device(message.unwrap_or_else(|| {
                    "device closed the transfer before announcing its size".to_string()
                })))
            }
            _ => {}
        }
    }
}

/// Read one protobuf varint, `None` when the slice ends first (zero padding is not an error).
fn header_varint(buf: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *buf.get(pos)?;
        pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((value, pos));
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

fn parse_config_size(payload: &[u8]) -> Result<u64, FileError> {
    let mut pos = 0;
    let mut size = None;
    while pos < payload.len() {
        let Some((key, next)) = header_varint(payload, pos) else {
            break;
        };
        let (field, wire) = (key >> 3, key & 7);
        if wire != 0 || field == 0 {
            break;
        }
        let Some((value, next)) = header_varint(payload, next) else {
            break;
        };
        pos = next;
        if field == 1 {
            size = Some(value);
            break;
        }
    }
    size.ok_or_else(|| FileError::Protocol("transfer config carries no file size".to_string()))
}

fn read_chunk(file: &mut File, buf: &mut [u8]) -> Result<usize, FileError> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FileError::LocalIo(format!("read: {e}"))),
        }
    }
    Ok(filled)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Stream one local file to the device.
/// Refuse a local entry that is not a regular file: a FIFO would block on open, and a symlink
/// would be dereferenced into a regular file, silently changing the entry's type on the device.
pub(crate) fn ensure_regular_file(path: &Path) -> Result<(), FileError> {
    use std::os::unix::fs::FileTypeExt;
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|e| FileError::LocalIo(format!("stat {}: {e}", path.display())))?;
    let kind = metadata.file_type();
    if kind.is_file() {
        return Ok(());
    }
    if kind.is_dir() {
        return Err(FileError::InvalidArgument(format!(
            "{} is a directory; use a directory transfer",
            path.display()
        )));
    }
    let what = if kind.is_symlink() {
        "symbolic link"
    } else if kind.is_fifo() {
        "FIFO (named pipe)"
    } else {
        "special file"
    };
    Err(FileError::Unsupported(format!(
        "refusing to transfer {what} {}: only regular files are transferred (symlinks are not followed)",
        path.display()
    )))
}

/// The device's own type name for one path (`stat -c %F`), used to refuse non-files before a pull.
pub(crate) fn remote_kind(
    conn: &mut HdcConn,
    remote: &str,
    idle: Duration,
) -> Result<String, FileError> {
    validate_remote_path(remote)?;
    let argv = vec![
        "stat".to_string(),
        "-c".to_string(),
        "%F".to_string(),
        remote.to_string(),
    ];
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop).map_err(|error| match error {
        shell::ShellError::Transport(text) => FileError::Transport(text),
        other => FileError::Protocol(other.to_string()),
    })?;
    let text = String::from_utf8_lossy(&run.output).trim().to_string();
    match run.end {
        ShellEnd::Exited(0) => Ok(text),
        ShellEnd::Exited(_) => Err(FileError::Device(format!(
            "cannot stat {remote}: {}",
            crate::device::devtools::preview(text.as_bytes())
        ))),
        end => Err(FileError::Transport(format!(
            "stat {remote} ended without an exit status ({end:?})"
        ))),
    }
}

/// Pull one remote entry, refusing anything that is not a regular file.
///
/// A device symlink must not become a local regular file (or directory); a FIFO must not be
/// opened. The preflight costs one `stat` and happens before the file channel is opened.
pub(crate) fn pull_checked(
    conn: &mut HdcConn,
    remote: &str,
    local: &Path,
    idle: Duration,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<TransferReport, FileError> {
    let kind = remote_kind(conn, remote, idle)?;
    if !matches!(kind.as_str(), "regular file" | "regular empty file") {
        return Err(FileError::Unsupported(format!(
            "device entry is a {kind} at {remote}: only regular files are transferred \\             (symlinks are not followed)"
        )));
    }
    pull(conn, remote, local, progress)
}

pub(crate) fn push(
    conn: &mut HdcConn,
    local: &Path,
    remote: &str,
    options: &PushOptions<'_>,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<TransferReport, FileError> {
    ensure_regular_file(local)?;
    validate_remote(remote)?;
    let mut file = File::open(local)
        .map_err(|e| FileError::LocalIo(format!("open {}: {e}", local.display())))?;
    let metadata = file
        .metadata()
        .map_err(|e| FileError::LocalIo(format!("stat {}: {e}", local.display())))?;
    if !metadata.is_file() {
        return Err(FileError::InvalidArgument(format!(
            "not a regular file: {}",
            local.display()
        )));
    }
    let size = metadata.len();
    let name = remote
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("file");

    let channel = new_channel_id();
    let config = transfer_config(size, remote, name, options);
    conn.send_packet(frame(channel, CMD_KERNEL_WAKEUP_SLAVETASK), &[])
        .map_err(FileError::Transport)?;
    conn.send_packet(frame(channel, CMD_FILE_CHECK), &config)
        .map_err(FileError::Transport)?;
    await_begin(conn, channel)?;

    let mut buffer = vec![0u8; FILE_CHUNK];
    let mut sent = 0u64;
    let mut hasher = Sha256::new();
    loop {
        let filled = read_chunk(&mut file, &mut buffer)?;
        if filled == 0 {
            break;
        }
        hasher.update(&buffer[..filled]);
        let mut payload = Vec::with_capacity(FILE_PACKAGE_HEAD + filled);
        put_uint(&mut payload, 1, sent);
        put_uint(&mut payload, 2, 0); // compressType: none
        put_uint(&mut payload, 3, filled as u64); // compressSize
        put_uint(&mut payload, 4, filled as u64); // uncompressSize
        payload.resize(FILE_PACKAGE_HEAD, 0);
        payload.extend_from_slice(&buffer[..filled]);
        conn.send_packet(frame(channel, CMD_FILE_DATA), &payload)
            .map_err(FileError::Transport)?;
        sent += filled as u64;
        progress(sent, size);
    }
    conn.send_packet(frame(channel, CMD_FILE_FINISH), &[1])
        .map_err(FileError::Transport)?;
    let device_message = await_finish(conn, channel)?;
    close_channel(conn, channel);
    Ok(TransferReport {
        bytes: sent,
        sha256: hex(&hasher.finalize()),
        device_message,
    })
}

/// A temporary file next to the destination. It is removed on drop unless committed, so a
/// failed or interrupted transfer never replaces the destination.
struct PartFile {
    path: PathBuf,
    file: Option<File>,
    committed: bool,
}

impl PartFile {
    fn create(parent: &Path, name: &OsStr) -> Result<Self, FileError> {
        let unique = format!(
            ".{}.hvolt-part.{}.{:08x}",
            name.to_string_lossy(),
            std::process::id(),
            rand::random::<u32>()
        );
        let path = parent.join(unique);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| FileError::LocalIo(format!("create {}: {e}", path.display())))?;
        Ok(Self {
            path,
            file: Some(file),
            committed: false,
        })
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), FileError> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| FileError::LocalIo("part file already closed".to_string()))?;
        file.write_all(data)
            .map_err(|e| FileError::LocalIo(format!("write {}: {e}", self.path.display())))
    }

    /// Flush, then replace the destination in one rename.
    fn commit(mut self, destination: &Path) -> Result<(), FileError> {
        let file = self
            .file
            .take()
            .ok_or_else(|| FileError::LocalIo("part file already closed".to_string()))?;
        file.sync_all()
            .map_err(|e| FileError::LocalIo(format!("fsync {}: {e}", self.path.display())))?;
        drop(file);
        std::fs::rename(&self.path, destination).map_err(|e| {
            FileError::LocalIo(format!(
                "rename {} -> {}: {e}",
                self.path.display(),
                destination.display()
            ))
        })?;
        self.committed = true;
        if let Some(parent) = destination.parent() {
            sync_dir(parent);
        }
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Best-effort directory fsync so the rename survives a crash.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(handle) = File::open(dir) {
            let _ = handle.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

fn parse_data(payload: &[u8]) -> Result<(u64, &[u8]), FileError> {
    if payload.len() < FILE_PACKAGE_HEAD {
        return Err(FileError::Protocol(format!(
            "data frame is {} bytes, shorter than its {FILE_PACKAGE_HEAD}-byte header",
            payload.len()
        )));
    }
    let header = &payload[..FILE_PACKAGE_HEAD];
    let mut index = 0u64;
    let mut compress = 0u8;
    let mut compress_size = 0u32;
    let mut uncompress_size = 0u32;
    let mut pos = 0;
    // The 64-byte header is zero-padded: a zero pad byte is key 0, so the walk stops at the pad
    // instead of running off the end of the buffer (large files reach a pad boundary mid-varint).
    while pos < header.len() {
        let Some((key, next)) = header_varint(header, pos) else {
            break;
        };
        let (field, wire) = (key >> 3, key & 7);
        if wire != 0 || field == 0 || field > 4 {
            break;
        }
        let Some((value, next)) = header_varint(header, next) else {
            break;
        };
        pos = next;
        match field {
            1 => index = value,
            2 => compress = value as u8,
            3 => compress_size = value as u32,
            4 => uncompress_size = value as u32,
            _ => {}
        }
    }
    if compress != 0 {
        return Err(FileError::Unsupported(format!(
            "compressed transfer (compressType {compress}) is not supported"
        )));
    }
    if compress_size != uncompress_size {
        return Err(FileError::Protocol(format!(
            "compressed and uncompressed sizes disagree: {compress_size} != {uncompress_size}"
        )));
    }
    let end = FILE_PACKAGE_HEAD + compress_size as usize;
    if payload.len() < end {
        return Err(FileError::Protocol(format!(
            "data frame declares {compress_size} bytes but carries {}",
            payload.len() - FILE_PACKAGE_HEAD
        )));
    }
    Ok((index, &payload[FILE_PACKAGE_HEAD..end]))
}

/// Pull one device file into `local`, replacing it only after the whole transfer verified.
pub(crate) fn pull(
    conn: &mut HdcConn,
    remote: &str,
    local: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<TransferReport, FileError> {
    validate_remote(remote)?;
    let name = local
        .file_name()
        .ok_or_else(|| FileError::InvalidArgument(format!("no file name: {}", local.display())))?;
    let parent = local
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let channel = new_channel_id();
    // The daemon takes the second-to-last argument as the path to open; both positions name the
    // same device path so the command line is unambiguous. Its parser understands double quotes.
    let mut cmdline = format!("file recv \"{remote}\" \"{remote}\"").into_bytes();
    cmdline.push(0);
    conn.send_packet(frame(channel, CMD_FILE_INIT), &cmdline)
        .map_err(FileError::Transport)?;
    let size = await_check(conn, channel)?;

    let mut part = PartFile::create(parent, name)?;
    // Feature flags: no huge buffer, no compression, no sandbox capability.
    conn.send_packet(frame(channel, CMD_FILE_BEGIN), &[0u8; 8])
        .map_err(FileError::Transport)?;

    let mut received = 0u64;
    let mut hasher = Sha256::new();
    let mut device_message = None;
    while received < size {
        let (flag, payload) = recv_ours(conn, channel, DATA_IDLE)?;
        match flag {
            CMD_FILE_DATA => {
                let (index, data) = parse_data(&payload)?;
                if index != received {
                    return Err(FileError::FrameGap {
                        expected: received,
                        actual: index,
                    });
                }
                part.write_all(data)?;
                hasher.update(data);
                received += data.len() as u64;
                progress(received, size);
            }
            CMD_FILE_FINISH => {
                return Err(FileError::Device(device_message.unwrap_or_else(|| {
                    "device ended the transfer before all bytes arrived".to_string()
                })))
            }
            CMD_KERNEL_ECHO => {
                if let Some(text) = device_failure(&payload) {
                    return Err(FileError::Device(text));
                }
                if let Some(text) = device_info(&payload) {
                    device_message = Some(text);
                }
            }
            CMD_KERNEL_CHANNEL_CLOSE => {
                return Err(FileError::Device(device_message.unwrap_or_else(|| {
                    "device closed the transfer before all bytes arrived".to_string()
                })))
            }
            _ => {}
        }
    }
    if received != size {
        return Err(FileError::SizeMismatch {
            expected: size,
            actual: received,
        });
    }
    // The host is the slave here: once every byte is in, its IO is what a `FINISH(1)` marker
    // reports, and the device (master) answers with `FINISH(0)` before closing the task.
    conn.send_packet(frame(channel, CMD_FILE_FINISH), &[1])
        .map_err(FileError::Transport)?;
    await_finish_ack(conn, channel, &mut device_message)?;
    part.commit(local)?;
    close_channel(conn, channel);
    Ok(TransferReport {
        bytes: received,
        sha256: hex(&hasher.finalize()),
        device_message,
    })
}

/// Wait for the peer's answer to our `FINISH(1)` on a pull.
///
/// The device answers `FINISH(0)` and closes; a `FINISH(1)` (its own IO also finishing) is
/// acknowledged, and a close after the bytes are complete is still success. Anything the device
/// reports as a failure wins.
fn await_finish_ack(
    conn: &mut HdcConn,
    channel: u32,
    device_message: &mut Option<String>,
) -> Result<(), FileError> {
    let deadline = Instant::now() + CLOSE_IDLE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        let Ok((flag, payload)) = recv_ours(conn, channel, remaining) else {
            return Ok(());
        };
        match flag {
            CMD_FILE_FINISH => match payload.first() {
                Some(1) => {
                    conn.send_packet(frame(channel, CMD_FILE_FINISH), &[0])
                        .map_err(FileError::Transport)?;
                }
                Some(0) => return Ok(()),
                other => {
                    return Err(FileError::Protocol(format!(
                        "unexpected file finish payload {other:?}"
                    )))
                }
            },
            CMD_KERNEL_ECHO => {
                if let Some(text) = device_failure(&payload) {
                    return Err(FileError::Device(text));
                }
                if let Some(text) = device_info(&payload) {
                    *device_message = Some(text);
                }
            }
            CMD_KERNEL_CHANNEL_CLOSE => return Ok(()),
            _ => {}
        }
    }
}
