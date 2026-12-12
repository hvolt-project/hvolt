//! Directory transfer: walk one side, create the tree, then stream each file with the
//! single-file protocol.
//!
//! The single-file `push` / `pull` stays the only byte mover: a directory transfer is a plan
//! (which entries exist, which are newer) plus one `push`/`pull` per file. That keeps every
//! file streamed, hashed and committed atomically on its own — an interrupted or refused file
//! leaves the previous copy in place and is reported as one failed entry instead of poisoning
//! the whole run.
//!
//! Enumeration is a device fact, not a guess: `find . -mindepth 1 -exec stat …` runs with the
//! root as its working directory (the daemon shell starts in `/`, where `find` cannot even stat
//! `.`), so the entry names come back `./`-relative and the tree shape is exactly what the
//! device reports.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Remove leftovers of an interrupted transfer: our hidden part files are the only files a
/// hard-killed walk leaves behind (every file is committed by rename, so no destination file is
/// ever half-written), and a sweep at the start of the next walk keeps the destination clean
/// instead of accumulating them forever. A SIGINT therefore costs at most the file in flight.
pub(crate) fn sweep_part_files(root: &Path) -> usize {
    let mut removed = 0;
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            removed += sweep_part_files(&path);
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if name.starts_with('.')
            && name.contains(".hvolt-part.")
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

use crate::device::file::{self, FileError, PullOptions, PushOptions, TransferReport};
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd};

/// One entry on either side of a directory transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirEntry {
    /// Path relative to the transfer root, `/` separated.
    pub relative: String,
    pub is_dir: bool,
    pub size: u64,
    pub mode: Option<u32>,
    /// Modification time in unix seconds.
    pub mtime: Option<i64>,
}

/// What one file ended up doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirFileReport {
    pub relative: String,
    /// `transferred`, `skipped` or `failed`.
    pub status: &'static str,
    pub bytes: u64,
    pub sha256: Option<String>,
    pub reason: Option<String>,
}

/// The manifest of one directory transfer. Per-file facts are kept; the counters are only a
/// summary of them, never a replacement.
#[derive(Debug, Clone, Default)]
pub(crate) struct DirReport {
    pub files: Vec<DirFileReport>,
    pub dirs: u64,
    pub bytes: u64,
    pub transferred: usize,
    pub skipped: usize,
    pub failed: usize,
}

impl DirReport {
    fn record(&mut self, report: DirFileReport) {
        match report.status {
            "transferred" => {
                self.transferred += 1;
                self.bytes += report.bytes;
            }
            "skipped" => self.skipped += 1,
            _ => self.failed += 1,
        }
        self.files.push(report);
    }
}

/// The device-side enumeration: `cd` into the root first, because the daemon shell's cwd is `/`
/// and `find .` there is refused.
const LIST_SCRIPT: &str =
    "cd \"$1\" || exit 3; find . -mindepth 1 -exec stat -c \"%F|%s|%a|%Y|%n\" {} +";

/// A plain shell run: the command's text, and whether it exited 0.
fn shell_text(
    conn: &mut HdcConn,
    argv: &[String],
    idle: Duration,
) -> Result<(ShellEnd, String), FileError> {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, argv, idle, &stop).map_err(|error| match error {
        shell::ShellError::Transport(text) => FileError::Transport(text),
        other => FileError::Protocol(other.to_string()),
    })?;
    Ok((run.end, String::from_utf8_lossy(&run.output).into_owned()))
}

fn arg(value: &str) -> String {
    value.to_string()
}

/// Whether a device path is a directory (one `test -d`, so a file path never reaches the
/// directory walker).
/// Enumerate the device tree below `root` (inclusive of `root`'s children only).
pub(crate) fn remote_entries(
    conn: &mut HdcConn,
    root: &str,
    idle: Duration,
) -> Result<Vec<DirEntry>, FileError> {
    file::validate_remote_path(root)?;
    let argv = vec![arg("sh"), arg("-c"), arg(LIST_SCRIPT), arg("sh"), arg(root)];
    let (end, text) = shell_text(conn, &argv, idle)?;
    match end {
        ShellEnd::Exited(0) => Ok(parse_entries(&text)?),
        ShellEnd::Exited(3) => Err(FileError::Device(format!(
            "device cannot enter {root} (permission or missing directory)"
        ))),
        ShellEnd::Exited(rc) => Err(FileError::Device(format!(
            "listing {root} failed with status {rc}: {}",
            crate::device::devtools::preview(text.as_bytes())
        ))),
        end => Err(FileError::Transport(format!(
            "listing {root} ended without an exit status ({end:?})"
        ))),
    }
}

/// Read `find|stat` output (`%F|%s|%a|%Y|%n`, `./`-relative names).
pub(crate) fn parse_entries(text: &str) -> Result<Vec<DirEntry>, FileError> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(5, '|');
        let (Some(kind), Some(size), Some(mode), Some(mtime), Some(name)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(FileError::Protocol(format!(
                "enumeration line is not `type|size|mode|mtime|name`: {line}"
            )));
        };
        let Some(name) = name.strip_prefix("./") else {
            return Err(FileError::Protocol(format!(
                "enumeration name is not root-relative: {name}"
            )));
        };
        if name.is_empty() {
            continue;
        }
        let is_dir = match kind {
            "directory" => true,
            "regular file" | "regular empty file" => false,
            other => {
                return Err(FileError::Unsupported(format!(
                    "unsupported entry type {other:?} at {name}"
                )))
            }
        };
        entries.push(DirEntry {
            relative: name.to_string(),
            is_dir,
            size: size.parse().map_err(|_| {
                FileError::Protocol(format!("entry size is not a number: {size:?} at {name}"))
            })?,
            mode: u32::from_str_radix(mode, 8).ok(),
            mtime: mtime.parse().ok(),
        });
    }
    entries.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(entries)
}

/// Walk the local tree below `root`: directories first (so empty ones exist), then files.
pub(crate) fn local_entries(root: &Path) -> Result<Vec<DirEntry>, FileError> {
    let mut entries = Vec::new();
    walk_local(root, root, &mut entries)?;
    entries.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(entries)
}

fn walk_local(root: &Path, dir: &Path, out: &mut Vec<DirEntry>) -> Result<(), FileError> {
    let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| FileError::LocalIo(format!("read_dir {}: {e}", dir.display())))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(|e| FileError::LocalIo(format!("read_dir {}: {e}", dir.display())))?;
    children.sort();
    for path in children {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| {
                FileError::LocalIo(format!(
                    "{} is not below {}",
                    path.display(),
                    root.display()
                ))
            })?
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| FileError::LocalIo(format!("stat {}: {e}", path.display())))?;
        if metadata.is_dir() {
            out.push(DirEntry {
                relative: relative.clone(),
                is_dir: true,
                size: 0,
                mode: Some(file::unix_permission_bits(&metadata) & 0o7777),
                mtime: mtime_secs(&metadata),
            });
            walk_local(root, &path, out)?;
        } else if metadata.is_file() {
            out.push(DirEntry {
                relative,
                is_dir: false,
                size: metadata.len(),
                mode: Some(file::unix_permission_bits(&metadata) & 0o7777),
                mtime: mtime_secs(&metadata),
            });
        } else {
            let kind = metadata.file_type();
            let what = if kind.is_symlink() {
                "symbolic link"
            } else {
                file::special_kind(&kind)
            };
            return Err(FileError::Unsupported(format!(
                "not a regular file or directory: {what} at {} (symlinks are not followed)",
                path.display()
            )));
        }
    }
    Ok(())
}

fn mtime_secs(metadata: &std::fs::Metadata) -> Option<i64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs() as i64)
}

/// The device path of one relative entry.
fn join_remote(root: &str, relative: &str) -> String {
    format!("{}/{}", root.trim_end_matches('/'), relative)
}

/// Create every directory of the plan in one `mkdir -p` (chunked so the argv stays sane).
fn create_remote_dirs(
    conn: &mut HdcConn,
    root: &str,
    dirs: &[&DirEntry],
    idle: Duration,
) -> Result<(), FileError> {
    for chunk in dirs.chunks(64) {
        let mut argv = vec![arg("mkdir"), arg("-p")];
        for dir in chunk {
            argv.push(join_remote(root, &dir.relative));
        }
        let (end, text) = shell_text(conn, &argv, idle)?;
        match end {
            ShellEnd::Exited(0) => {}
            ShellEnd::Exited(rc) => {
                return Err(FileError::Device(format!(
                    "mkdir -p failed with status {rc}: {}",
                    crate::device::devtools::preview(text.as_bytes())
                )))
            }
            end => {
                return Err(FileError::Transport(format!(
                    "mkdir -p ended without an exit status ({end:?})"
                )))
            }
        }
    }
    Ok(())
}

/// Apply the source file's mode and mtime on the device (best effort, after the bytes landed).
fn apply_remote_meta(
    conn: &mut HdcConn,
    remote: &str,
    mode: Option<u32>,
    mtime: Option<i64>,
    idle: Duration,
) -> Result<(), FileError> {
    if let Some(mode) = mode {
        let argv = vec![
            arg("chmod"),
            arg(&format!("{:o}", mode & 0o7777)),
            arg(remote),
        ];
        let (end, text) = shell_text(conn, &argv, idle)?;
        if !matches!(end, ShellEnd::Exited(0)) {
            return Err(FileError::Device(format!(
                "chmod on {remote} failed: {}",
                crate::device::devtools::preview(text.as_bytes())
            )));
        }
    }
    if let Some(mtime) = mtime {
        let argv = vec![
            arg("touch"),
            arg("-d"),
            arg(&format!("@{mtime}")),
            arg(remote),
        ];
        let (end, text) = shell_text(conn, &argv, idle)?;
        if !matches!(end, ShellEnd::Exited(0)) {
            return Err(FileError::Device(format!(
                "touch on {remote} failed: {}",
                crate::device::devtools::preview(text.as_bytes())
            )));
        }
    }
    Ok(())
}

/// The device's stat of one file, or `None` when it does not exist (or its parent cannot be
/// listed). Used by single-file `--newer` sync; a missing entry means "nothing to compare".
pub(crate) fn remote_stat(
    conn: &mut HdcConn,
    remote: &str,
    idle: Duration,
) -> Result<Option<DirEntry>, FileError> {
    file::validate_remote_path(remote)?;
    let (parent, name) = match remote.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((parent, name)) => (parent, name),
        None => (".", remote),
    };
    if name.is_empty() || name == "." || name == ".." {
        return Ok(None);
    }
    match remote_entries(conn, parent, idle) {
        Ok(entries) => Ok(entries.into_iter().find(|entry| entry.relative == name)),
        Err(FileError::Device(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Upload one directory tree. Each file is streamed, hashed and committed on its own; a file
/// that fails is recorded and the rest continue.
pub(crate) fn push_dir(
    conn: &mut HdcConn,
    local_root: &Path,
    remote_root: &str,
    options: &PushOptions<'_>,
    newer_only: bool,
    idle: Duration,
    mut progress: impl FnMut(&str, u64, u64),
) -> Result<DirReport, FileError> {
    file::validate_remote_path(remote_root)?;
    let entries = local_entries(local_root)?;
    let dirs: Vec<&DirEntry> = entries.iter().filter(|entry| entry.is_dir).collect();
    let files: Vec<&DirEntry> = entries.iter().filter(|entry| !entry.is_dir).collect();

    let remote = if newer_only {
        // A missing remote root is the normal first sync, not a failure.
        match remote_entries(conn, remote_root, idle) {
            Ok(entries) => entries
                .into_iter()
                .map(|entry| (entry.relative.clone(), entry))
                .collect(),
            Err(FileError::Device(_)) => HashMap::new(),
            Err(error) => return Err(error),
        }
    } else {
        HashMap::new()
    };

    create_remote_dirs(conn, remote_root, &dirs, idle)?;
    let mut manifest = DirReport {
        dirs: dirs.len() as u64,
        ..DirReport::default()
    };
    for entry in files {
        let local = local_root.join(&entry.relative);
        let remote_path = join_remote(remote_root, &entry.relative);
        if newer_only {
            if let Some(current) = remote.get(&entry.relative) {
                if !current.is_dir
                    && is_not_newer(entry.mtime, current.mtime, entry.size, current.size)
                {
                    manifest.record(DirFileReport {
                        relative: entry.relative.clone(),
                        status: "skipped",
                        bytes: 0,
                        sha256: None,
                        reason: Some("device copy is not older".to_string()),
                    });
                    continue;
                }
            }
        }
        let mut report = |bytes: u64, total: u64| progress(&entry.relative, bytes, total);
        match file::push(conn, &local, &remote_path, options, &mut report) {
            Ok(TransferReport { bytes, sha256, .. }) => {
                // Mode/time are metadata of a successful transfer, not of the bytes; a failure
                // here is still a per-file failure (the manifest must not hide it).
                if let Err(error) =
                    apply_remote_meta(conn, &remote_path, entry.mode, entry.mtime, idle)
                {
                    manifest.record(DirFileReport {
                        relative: entry.relative.clone(),
                        status: "failed",
                        bytes,
                        sha256: Some(sha256),
                        reason: Some(error.to_string()),
                    });
                } else {
                    manifest.record(DirFileReport {
                        relative: entry.relative.clone(),
                        status: "transferred",
                        bytes,
                        sha256: Some(sha256),
                        reason: None,
                    });
                }
            }
            Err(error) => {
                manifest.record(DirFileReport {
                    relative: entry.relative.clone(),
                    status: "failed",
                    bytes: 0,
                    sha256: None,
                    reason: Some(error.to_string()),
                });
            }
        }
    }
    Ok(manifest)
}

/// Whether the destination already holds this content (same size, not older).
fn is_not_newer(
    source: Option<i64>,
    target: Option<i64>,
    source_size: u64,
    target_size: u64,
) -> bool {
    matches!(
        (source, target),
        (Some(source), Some(target)) if target >= source && target_size == source_size
    )
}

/// Download one device directory tree. Each file is pulled atomically; a refused file is
/// recorded and the rest continue.
pub(crate) fn pull_dir(
    conn: &mut HdcConn,
    remote_root: &str,
    local_root: &Path,
    newer_only: bool,
    idle: Duration,
    progress: impl FnMut(&str, u64, u64),
) -> Result<DirReport, FileError> {
    pull_dir_with(
        conn,
        remote_root,
        local_root,
        newer_only,
        idle,
        &PullOptions::default(),
        progress,
    )
}

/// `pull_dir` with the documented single-file switches carried into every file pull.
pub(crate) fn pull_dir_with(
    conn: &mut HdcConn,
    remote_root: &str,
    local_root: &Path,
    newer_only: bool,
    idle: Duration,
    options: &PullOptions<'_>,
    mut progress: impl FnMut(&str, u64, u64),
) -> Result<DirReport, FileError> {
    let entries = remote_entries(conn, remote_root, idle)?;
    let _ = sweep_part_files(local_root);
    std::fs::create_dir_all(local_root)
        .map_err(|e| FileError::LocalIo(format!("create {}: {e}", local_root.display())))?;
    let mut manifest = DirReport::default();
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        let path = local_root.join(&entry.relative);
        std::fs::create_dir_all(&path)
            .map_err(|e| FileError::LocalIo(format!("create {}: {e}", path.display())))?;
        manifest.dirs += 1;
    }
    for entry in entries.iter().filter(|entry| !entry.is_dir) {
        let local = local_root.join(&entry.relative);
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| FileError::LocalIo(format!("create {}: {e}", parent.display())))?;
        }
        if newer_only && local_is_not_older(&local, entry) {
            manifest.record(DirFileReport {
                relative: entry.relative.clone(),
                status: "skipped",
                bytes: 0,
                sha256: None,
                reason: Some("local copy is not older".to_string()),
            });
            continue;
        }
        let remote = join_remote(remote_root, &entry.relative);
        let mut report = |bytes: u64, total: u64| progress(&entry.relative, bytes, total);
        match file::pull_with(conn, &remote, &local, options, &mut report) {
            Ok(TransferReport { bytes, sha256, .. }) => {
                apply_local_meta(&local, entry.mode, entry.mtime);
                manifest.record(DirFileReport {
                    relative: entry.relative.clone(),
                    status: "transferred",
                    bytes,
                    sha256: Some(sha256),
                    reason: None,
                });
            }
            Err(error) => manifest.record(DirFileReport {
                relative: entry.relative.clone(),
                status: "failed",
                bytes: 0,
                sha256: None,
                reason: Some(error.to_string()),
            }),
        }
    }
    Ok(manifest)
}

fn local_is_not_older(local: &Path, remote: &DirEntry) -> bool {
    let Ok(metadata) = std::fs::metadata(local) else {
        return false;
    };
    // pull: source is the device copy, destination is the local one.
    is_not_newer(
        remote.mtime,
        mtime_secs(&metadata),
        remote.size,
        metadata.len(),
    )
}

/// Apply the device entry's POSIX mode to a pulled file (best effort). Unix applies the mode
/// itself; Windows has no mode, so the write bits map onto the read-only attribute.
#[cfg(unix)]
fn apply_local_mode(local: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(local, std::fs::Permissions::from_mode(mode & 0o7777));
}

#[cfg(not(unix))]
fn apply_local_mode(local: &Path, mode: u32) {
    if let Ok(metadata) = std::fs::metadata(local) {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(mode & 0o222 == 0);
        let _ = std::fs::set_permissions(local, permissions);
    }
}

/// Apply the device entry's mode and mtime to a pulled file (best effort).
fn apply_local_meta(local: &Path, mode: Option<u32>, mtime: Option<i64>) {
    if let Some(mode) = mode {
        apply_local_mode(local, mode);
    }
    if let Some(mtime) = mtime {
        if let Ok(file) = OpenOptions::new().write(true).open(local) {
            let time = UNIX_EPOCH + Duration::from_secs(mtime.max(0) as u64);
            let times = std::fs::FileTimes::new().set_modified(time);
            let _ = file.set_times(times);
        }
    }
}

/// A summary line for a report (used by the CLI and by tests).
pub(crate) fn summarize(report: &DirReport) -> String {
    format!(
        "{} files ({} transferred, {} skipped, {} failed), {} directories, {} bytes",
        report.files.len(),
        report.transferred,
        report.skipped,
        report.failed,
        report.dirs,
        report.bytes
    )
}
