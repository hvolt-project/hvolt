//! `device media ls`: read-only listing of the system media directory through `mediatool`.
//!
//! Only `mediatool ls -l <path>` is executed. The path is restricted to the documented media
//! subtree (`/storage/media[/<uid>]/local/files/Photo…`); `recv`, `delete` and `query` are never
//! generated. Nothing is written on the device or locally.

use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

pub(crate) const MEDIA_IDLE: Duration = Duration::from_secs(30);
/// Default listing root; maps to the current user's Photo directory.
pub(crate) const MEDIA_DEFAULT_PATH: &str = "/storage/media/local/files/Photo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaEntry {
    pub name: String,
    pub mode: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaListing {
    pub path: String,
    pub argv: Vec<String>,
    pub entries: Vec<MediaEntry>,
    pub raw_count: usize,
    pub truncated: bool,
    pub raw_text: String,
}

#[derive(Debug)]
pub(crate) enum MediaError {
    Usage(String),
    Permission(String),
    Transport(String),
    Remote(String),
    Protocol(String),
}

impl std::fmt::Display for MediaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MediaError::Usage(text)
            | MediaError::Permission(text)
            | MediaError::Transport(text)
            | MediaError::Remote(text)
            | MediaError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for MediaError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => MediaError::Transport(error.to_string()),
            _ => MediaError::Remote(error.to_string()),
        }
    }
}

/// Accept only the documented Photo subtree, with or without the current user's uid.
pub(crate) fn check_path(path: &str) -> Result<String, MediaError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(MediaError::Usage("--path must not be empty".to_string()));
    }
    if trimmed.contains(['\0', '\n', '\r']) {
        return Err(MediaError::Usage(
            "--path contains a control character".to_string(),
        ));
    }
    if allowed(trimmed, MEDIA_DEFAULT_PATH) {
        return Ok(trimmed.to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("/storage/media/") {
        if let Some((uid, _)) = rest.split_once('/') {
            if !uid.is_empty() && uid.bytes().all(|byte| byte.is_ascii_digit()) {
                let base = format!("/storage/media/{uid}/local/files/Photo");
                if allowed(trimmed, &base) {
                    return Ok(trimmed.to_string());
                }
            }
        }
    }
    Err(MediaError::Usage(format!(
        "path must be under /storage/media/local/files/Photo or /storage/media/<uid>/local/files/Photo, got {trimmed:?}"
    )))
}

fn allowed(path: &str, base: &str) -> bool {
    path == base || path.starts_with(&format!("{base}/"))
}

/// Run `mediatool ls -l <path>` and parse the result.
pub(crate) fn collect(
    conn: &mut HdcConn,
    path: &str,
    idle: Duration,
) -> Result<MediaListing, MediaError> {
    let path = check_path(path)?;
    let argv: Vec<String> = ["mediatool", "ls", "-l", path.as_str()]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let text = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if text.contains("Permission denied") => {
            return Err(MediaError::Permission(text))
        }
        ShellEnd::Exited(_) if text.contains("[FAIL] path invalid") => {
            return Err(MediaError::Remote(text))
        }
        ShellEnd::Exited(code) => {
            return Err(MediaError::Remote(format!(
                "mediatool ls exited {code}: {}",
                text.trim().chars().take(200).collect::<String>()
            )))
        }
        end => {
            return Err(MediaError::Transport(format!(
                "mediatool ls ended without an exit status ({end:?})"
            )))
        }
    }
    let (entries, truncated) = parse(&text);
    if entries.is_empty() && !text.trim().is_empty() {
        return Err(MediaError::Protocol(format!(
            "mediatool ls printed no parseable entry: {}",
            text.trim().chars().take(200).collect::<String>()
        )));
    }
    if text.trim().is_empty() {
        return Err(MediaError::Protocol(
            "mediatool ls printed nothing".to_string(),
        ));
    }
    Ok(MediaListing {
        path,
        argv,
        entries,
        raw_count: text.lines().count(),
        truncated,
        raw_text: text,
    })
}

/// Parse `ls -l` rows. A row is `mode links owner group size date time name…`; `total …` lines
/// are skipped. Names may contain spaces, so the tail after the time is the name.
pub(crate) fn parse(text: &str) -> (Vec<MediaEntry>, bool) {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with("total ") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(mode) = parts.next() else { continue };
        let Some(links) = parts.next() else { continue };
        let Some(owner) = parts.next() else { continue };
        let Some(group) = parts.next() else { continue };
        let Some(size) = parts.next() else { continue };
        let Some(date) = parts.next() else { continue };
        let Some(time) = parts.next() else { continue };
        let rest: Vec<&str> = parts.collect();
        let name = rest.join(" ");
        let valid_mode = mode.len() == 10
            && matches!(
                mode.as_bytes()[0],
                b'-' | b'd' | b'l' | b'c' | b'b' | b's' | b'p'
            );
        if !valid_mode
            || links.is_empty()
            || owner.is_empty()
            || group.is_empty()
            || name.is_empty()
        {
            continue;
        }
        let Ok(size) = size.parse::<u64>() else {
            continue;
        };
        entries.push(MediaEntry {
            name,
            mode: mode.to_string(),
            is_dir: mode.starts_with('d'),
            size,
            mtime: format!("{date} {time}"),
        });
    }
    let truncated = entries.len() > 4096;
    (entries, truncated)
}

pub(crate) fn data(listing: &MediaListing) -> serde_json::Value {
    let entries: Vec<serde_json::Value> = listing
        .entries
        .iter()
        .map(|entry| {
            serde_json::json!({
                "name": entry.name,
                "is_dir": entry.is_dir,
                "size": entry.size,
                "mtime": entry.mtime,
                "mode": entry.mode,
            })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.media.ls/v1",
        "path": listing.path,
        "argv": listing.argv,
        "entries": entries,
        "count": listing.entries.len(),
        "raw_count": listing.raw_count,
        "truncated": listing.truncated,
        "raw_text": listing.raw_text,
    })
}
