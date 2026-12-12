//! `device media delete/export/import`: the media library's write faces.
//!
//! The device-side tool is `/bin/mediatool`. The SDK's `mediatool.md` documents exactly four
//! commands (`recv`, `delete`, `query`, `ls -l`) and, separately, one import channel (API 21+):
//! `hdc file send` into `/mnt/data/<uid>/media_fuse/Photo/`. The tool has **no** `import` /
//! `scan` / `refresh` subcommand — `mediatool --help` on the device prints only the four above
//! and exits 255 — so hvolt never generates an argv the tool does not document.
//!
//! - `delete`: `mediatool delete <asset-uri>`. The documented `all` form (it resets the whole
//!   media library) and folder-level uris (the tool deletes every asset under them) are refused
//!   before anything reaches the device.
//! - `export`: `mediatool recv <media-target> <dest>`. The target is an asset uri or one
//!   `/storage/media[/<uid>]/local/files/Photo/...` file; the destination must be under
//!   `/data/local/tmp` (the only root the tool accepts). `all` is refused: it exports the whole
//!   library.
//! - `import`: the documented `hdc file send` channel — hvolt's own file-send protocol into
//!   `/mnt/data/<uid>/media_fuse/Photo/[<album>/]<name>`. The current user id is discovered with
//!   one read-only shell glob; `--uid` overrides it.
//!
//! Every command here names exactly one asset or one file. A media library answer that does not
//! match the documented shape is a `Protocol` error, never a guessed success.

use std::time::Duration;

use crate::device::doc_tools::{self, ToolError};
use crate::device::hdc_proto::HdcConn;

/// Prefix of a media-library asset uri: `file://media/Photo/<bucket>/<id>/<display-name>`.
pub(crate) const MEDIA_URI_PREFIX: &str = "file://media/Photo/";
/// What `mediatool delete` prints on success (`mediatool.md`, delete section).
pub(crate) const DELETE_SUCCESS: &str = "[SUCCESS] delete success.";
/// The only destination root `mediatool recv` accepts.
pub(crate) const EXPORT_DEST_ROOT: &str = "/data/local/tmp";
/// One read-only glob that finds the media-library FUSE view of the current user (API 21+).
const MEDIA_FUSE_PROBE: &str = "ls -1d /mnt/data/*/media_fuse/Photo 2>/dev/null || true";
/// Suffixes the library indexes as photo assets. Import refuses anything else instead of
/// writing a file the library will silently ignore.
pub(crate) const IMPORT_SUFFIXES: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "gif", "bmp", "webp", "dng", "tif", "tiff", "mp4", "mov",
    "m4v", "3gp", "mkv", "webm", "avi", "wmv", "mpg", "mpeg",
];

/// One completed `mediatool delete`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaDelete {
    pub uri: String,
    pub argv: Vec<String>,
    pub answer: String,
    pub raw_text: String,
}

/// One completed `mediatool recv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaExport {
    pub target: String,
    pub dest: String,
    pub argv: Vec<String>,
    /// `Table Name:` labels the device printed (`Photos`, `Audios`, …).
    pub tables: Vec<String>,
    /// Exported file paths in the device's own order.
    pub files: Vec<String>,
    pub raw_text: String,
}

/// One completed import and the registration query that followed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MediaImport {
    pub local: String,
    pub filename: String,
    pub album: Option<String>,
    pub root: String,
    pub remote: String,
    pub bytes: u64,
    pub sha256: String,
    /// The library answered `find N result` for the imported display name.
    pub registered: bool,
    /// The asset uri `mediatool query -u` returned, when registration was confirmed.
    pub uri: Option<String>,
    /// Why registration was not confirmed (a miss is not an import failure).
    pub query_note: Option<String>,
}

/// Trim, refuse empty text and control characters: these values travel through the device's
/// `sh` and its own argv parser, so a newline would split a command.
fn check_text(text: &str, what: &str) -> Result<String, ToolError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ToolError::Usage(format!("{what} must not be empty")));
    }
    if trimmed.contains(['\0', '\n', '\r']) {
        return Err(ToolError::Usage(format!(
            "{what} contains a control character: {trimmed:?}"
        )));
    }
    Ok(trimmed.to_string())
}

fn is_all(text: &str) -> bool {
    text.eq_ignore_ascii_case("all")
}

/// The one uri shape `delete` accepts: `file://media/Photo/<bucket>/<id>/<display-name>`.
///
/// Folder-level uris are refused even though the tool documents them: `delete
/// file://media/Photo/<bucket>` removes every asset in that folder, and a truncated uri must
/// not become a bulk delete.
pub(crate) fn check_asset_uri(uri: &str) -> Result<String, ToolError> {
    let uri = check_text(uri, "uri")?;
    if is_all(&uri) {
        return Err(ToolError::Usage(
            "refusing `all`: the documented form resets the whole media library".to_string(),
        ));
    }
    let rest = uri.strip_prefix(MEDIA_URI_PREFIX).ok_or_else(|| {
        ToolError::Usage(format!(
            "uri must be a media asset uri {MEDIA_URI_PREFIX}<bucket>/<id>/<display-name>, got {uri:?}"
        ))
    })?;
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.len() < 3 {
        return Err(ToolError::Usage(format!(
            "refusing the folder-level uri {uri:?}: mediatool treats it as every asset under it; pass the full asset uri from `device media query <name> -u`"
        )));
    }
    if segments
        .iter()
        .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
    {
        return Err(ToolError::Usage(format!(
            "uri has an empty, `.` or `..` segment: {uri:?}"
        )));
    }
    let name = segments.last().copied().unwrap_or_default();
    if !name.contains('.') {
        return Err(ToolError::Usage(format!(
            "the last uri segment must be a display name with a suffix, got {name:?}"
        )));
    }
    Ok(uri)
}

/// The media target shapes `recv` accepts: one asset uri or one Photo-subtree file path.
/// `all` and folder paths are refused because they export the whole library / folder.
pub(crate) fn check_export_target(target: &str) -> Result<String, ToolError> {
    let target = check_text(target, "media target")?;
    if is_all(&target) {
        return Err(ToolError::Usage(
            "refusing `all`: it exports every asset in the library; name one asset uri or one Photo file path".to_string(),
        ));
    }
    if target.starts_with(MEDIA_URI_PREFIX) {
        return check_asset_uri(&target);
    }
    let guarded = match crate::device::media_ls::check_path(&target) {
        Ok(path) => path,
        Err(crate::device::media_ls::MediaError::Usage(text)) => {
            return Err(ToolError::Usage(text))
        }
        Err(other) => return Err(ToolError::Usage(other.to_string())),
    };
    let name = guarded.rsplit('/').next().unwrap_or_default();
    if !name.contains('.') {
        return Err(ToolError::Usage(format!(
            "the path form must name one file under the Photo subtree, got {guarded:?} (the tool refuses folder paths)"
        )));
    }
    Ok(guarded)
}

/// `recv` creates a file, so the destination must be a file path under `/data/local/tmp`.
pub(crate) fn check_export_dest(dest: &str) -> Result<String, ToolError> {
    let dest = check_text(dest, "dest path")?;
    if dest == EXPORT_DEST_ROOT {
        return Err(ToolError::Usage(format!(
            "dest path must name a file under {EXPORT_DEST_ROOT}, not the directory itself"
        )));
    }
    let rest = dest.strip_prefix("/data/local/tmp/").ok_or_else(|| {
        ToolError::Usage(format!(
            "dest path must be under {EXPORT_DEST_ROOT} (the only root mediatool recv accepts), got {dest:?}"
        ))
    })?;
    if rest.is_empty() || rest.ends_with('/') {
        return Err(ToolError::Usage(format!(
            "dest path must name the file to create, got {dest:?}"
        )));
    }
    if rest
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(ToolError::Usage(format!(
            "dest path has an empty, `.` or `..` segment: {dest:?}"
        )));
    }
    Ok(dest)
}

/// The imported file keeps its own name in the library, so the name must be a display name
/// with a suffix the library indexes.
pub(crate) fn check_import_name(local: &str) -> Result<String, ToolError> {
    let path = std::path::Path::new(local.trim());
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            ToolError::Usage(format!("local path has no usable file name: {local:?}"))
        })?;
    if name.is_empty() || name == "." || name == ".." || name.starts_with('.') {
        return Err(ToolError::Usage(format!(
            "local path has no usable file name: {local:?}"
        )));
    }
    if name.contains(['\0', '\n', '\r']) {
        return Err(ToolError::Usage(format!(
            "file name contains a control character: {name:?}"
        )));
    }
    let suffix = name
        .rsplit_once('.')
        .map(|(_, suffix)| suffix.to_ascii_lowercase())
        .unwrap_or_default();
    if suffix.is_empty() || !IMPORT_SUFFIXES.contains(&suffix.as_str()) {
        return Err(ToolError::Usage(format!(
            "import needs a photo suffix ({}), got {name:?}",
            IMPORT_SUFFIXES.join("/")
        )));
    }
    Ok(name.to_string())
}

/// An album is one existing directory name under the Photo root; the import channel cannot
/// create directories, so a path separator or a hidden name is refused up front.
pub(crate) fn check_album(album: Option<&str>) -> Result<Option<String>, ToolError> {
    let Some(album) = album else {
        return Ok(None);
    };
    let album = album.trim();
    if album.is_empty() {
        return Err(ToolError::Usage(
            "--album must not be empty; omit it to import into the Photo root".to_string(),
        ));
    }
    if album.contains(['\0', '\n', '\r', '/']) {
        return Err(ToolError::Usage(format!(
            "--album must be one album name without `/` or control characters, got {album:?}"
        )));
    }
    if album == "." || album == ".." || album.starts_with('.') {
        return Err(ToolError::Usage(format!(
            "--album must be a visible album name, got {album:?}"
        )));
    }
    Ok(Some(album.to_string()))
}

/// The documented import destination: `<root>/[<album>/]<filename>`.
pub(crate) fn import_remote_path(root: &str, album: Option<&str>, filename: &str) -> String {
    match album {
        Some(album) => format!("{root}/{album}/{filename}"),
        None => format!("{root}/{filename}"),
    }
}

/// The `(uid, root)` pairs a media-FUSE listing reports. Pure, so the ambiguity rule is tested
/// without a device.
pub(crate) fn parse_media_roots(text: &str) -> Vec<(u32, String)> {
    let mut roots = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("/mnt/data/") else {
            continue;
        };
        let Some((uid, tail)) = rest.split_once('/') else {
            continue;
        };
        if tail != "media_fuse/Photo" {
            continue;
        }
        let Ok(uid) = uid.parse::<u32>() else {
            continue;
        };
        roots.push((uid, format!("/mnt/data/{uid}/media_fuse/Photo")));
    }
    roots.sort_by_key(|(uid, _)| *uid);
    roots.dedup_by_key(|(uid, _)| *uid);
    roots
}

/// Resolve the current user's media-library import root. `--uid` skips the probe; otherwise one
/// read-only glob lists it, and more than one user root is refused instead of guessed.
pub(crate) fn resolve_media_root(
    conn: &mut HdcConn,
    uid: Option<u32>,
    idle: Duration,
) -> Result<String, ToolError> {
    if let Some(uid) = uid {
        return Ok(format!("/mnt/data/{uid}/media_fuse/Photo"));
    }
    let argv: Vec<String> = ["sh", "-c", MEDIA_FUSE_PROBE]
        .iter()
        .map(|argument| (*argument).to_string())
        .collect();
    let output = doc_tools::run_allow_exit(conn, "sh", &argv, idle, &[])?;
    let mut roots = parse_media_roots(&output.raw);
    match roots.len() {
        1 => Ok(roots.remove(0).1),
        0 => Err(ToolError::NotFound(
            "the device does not expose /mnt/data/<uid>/media_fuse/Photo (the documented import channel needs API 21+); pass --uid only if the path exists"
                .to_string(),
        )),
        _ => {
            let uids: Vec<String> = roots.iter().map(|(uid, _)| uid.to_string()).collect();
            Err(ToolError::Usage(format!(
                "the device reports several user media roots ({}) — pass --uid",
                uids.join(", ")
            )))
        }
    }
}

/// One line of the device's answer, bounded, for error text.
fn excerpt(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    line.chars().take(400).collect()
}

/// `mediatool delete <uri>`.
pub(crate) fn delete(
    conn: &mut HdcConn,
    uri: &str,
    idle: Duration,
) -> Result<MediaDelete, ToolError> {
    let uri = check_asset_uri(uri)?;
    let argv: Vec<String> = ["mediatool", "delete", uri.as_str()]
        .iter()
        .map(|argument| (*argument).to_string())
        .collect();
    // A missing asset is exit 255 with `[FAIL] uri invalid`; that is the tool's own answer, not
    // a transport failure, so both documented exits are captured and judged by the body.
    let output = doc_tools::run_allow_exit(conn, "mediatool", &argv, idle, &[0, 255])?;
    let raw_text = output.raw;
    if raw_text.contains("[FAIL] uri invalid") {
        return Err(ToolError::NotFound(format!(
            "no media asset matches uri {uri:?} (device answer: {})",
            excerpt(&raw_text)
        )));
    }
    if output.remote_exit != Some(0) {
        return Err(ToolError::Remote(format!(
            "mediatool delete exited {}: {}",
            output.remote_exit.unwrap_or(255),
            excerpt(&raw_text)
        )));
    }
    if !raw_text.contains(DELETE_SUCCESS) {
        return Err(ToolError::Protocol(format!(
            "mediatool delete printed no documented success marker: {}",
            excerpt(&raw_text)
        )));
    }
    Ok(MediaDelete {
        uri,
        argv,
        answer: DELETE_SUCCESS.to_string(),
        raw_text,
    })
}

/// The `Table Name:` labels and exported file paths of a `recv` answer.
pub(crate) fn parse_export(text: &str) -> (Vec<String>, Vec<String>) {
    let mut tables = Vec::new();
    let mut files = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(table) = line.strip_prefix("Table Name:") {
            let table = table.trim();
            if !table.is_empty() {
                tables.push(table.to_string());
            }
            continue;
        }
        if line.starts_with('/') {
            files.push(line.to_string());
        }
    }
    (tables, files)
}

/// `mediatool recv <media-target> <dest>`.
pub(crate) fn export(
    conn: &mut HdcConn,
    target: &str,
    dest: &str,
    idle: Duration,
) -> Result<MediaExport, ToolError> {
    let target = check_export_target(target)?;
    let dest = check_export_dest(dest)?;
    let argv: Vec<String> = ["mediatool", "recv", target.as_str(), dest.as_str()]
        .iter()
        .map(|argument| (*argument).to_string())
        .collect();
    let output = doc_tools::run_allow_exit(conn, "mediatool", &argv, idle, &[0, 255])?;
    let raw_text = output.raw;
    if raw_text.contains("[FAIL] recv target invalid") {
        return Err(ToolError::NotFound(format!(
            "the device has no media asset at {target:?} (device answer: {})",
            excerpt(&raw_text)
        )));
    }
    if output.remote_exit != Some(0) {
        return Err(ToolError::Remote(format!(
            "mediatool recv exited {}: {}",
            output.remote_exit.unwrap_or(255),
            excerpt(&raw_text)
        )));
    }
    let (tables, files) = parse_export(&raw_text);
    if files.is_empty() {
        return Err(ToolError::Protocol(format!(
            "mediatool recv printed no exported path: {}",
            excerpt(&raw_text)
        )));
    }
    Ok(MediaExport {
        target,
        dest,
        argv,
        tables,
        files,
        raw_text,
    })
}

/// `device.media.delete` data payload.
pub(crate) fn delete_data(result: &MediaDelete) -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.media.delete/v1",
        "uri": result.uri,
        "argv": result.argv,
        "deleted": true,
        "answer": result.answer,
        "raw_text": result.raw_text,
    })
}

/// `device.media.export` data payload.
pub(crate) fn export_data(result: &MediaExport) -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.media.export/v1",
        "target": result.target,
        "dest": result.dest,
        "argv": result.argv,
        "tables": result.tables,
        "files": result.files,
        "count": result.files.len(),
        "raw_text": result.raw_text,
    })
}

/// `device.media.import` data payload.
pub(crate) fn import_data(result: &MediaImport) -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.media.import/v1",
        "local": result.local,
        "filename": result.filename,
        "album": result.album,
        "root": result.root,
        "remote": result.remote,
        "bytes": result.bytes,
        "sha256": result.sha256,
        "registered": result.registered,
        "uri": result.uri,
        "query_note": result.query_note,
    })
}
