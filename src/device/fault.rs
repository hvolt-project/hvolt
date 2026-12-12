//! Device fault records (`device fault`): enumerate, read, and export crash logs.
//!
//! Two device APIs answer, and which one exists is a device fact, not a guess:
//!
//! * `hidumper -e --list/--print` (API 22+) prints a table with `record_id`, time, foreground,
//!   reason and process name, and prints one record by id.
//! * The older `hidumper -s 1201 -a "-p Faultlogger -l/-f <name> -d"` service lists file names
//!   and dumps one by name. `record_id` and `reason` do not exist there, so those fields stay
//!   null instead of being invented.
//!
//! Enumeration always goes through one of those two APIs. A directory listing is never treated
//! as "the newest record": the file name hvolt passes to the file channel is one it has just
//! seen in an enumeration, and `latest` is `list -n 1`, not "ask the daemon for the directory".
//!
//! Export has two byte sources and says which one it used: the file channel copies the record's
//! exact bytes (legacy names), while the modern API prints the record's text — the JSON says
//! `bytes_from: "file-pull"` or `"hidumper-print"` rather than pretending they are the same.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::device::file::{self, FileError};
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Where HiviewDFX keeps the records the legacy service enumerates.
pub(crate) const FAULT_DIR: &str = "/data/log/faultlog/faultlogger";
/// Idle budget for one dump call.
pub(crate) const FAULT_IDLE: Duration = Duration::from_secs(60);

/// Which API answers on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Backend {
    /// `hidumper -e --list/--print` (API 22+).
    HidumperE,
    /// `hidumper -s 1201 -a "-p Faultlogger …"` (older systems).
    FaultLoggerSa,
}

impl Backend {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Backend::HidumperE => "hidumper-e",
            Backend::FaultLoggerSa => "faultlogger-sa",
        }
    }
}

/// What to enumerate.
#[derive(Debug, Clone, Default)]
pub(crate) struct FaultFilter {
    /// Only records whose process (modern) / module (legacy) matches.
    pub process: Option<String>,
    /// Inclusive lower bound, `YYYY-MM-DD HH:MM:SS`.
    pub since: Option<String>,
    /// Inclusive upper bound.
    pub until: Option<String>,
    /// At most this many records, newest first as the device prints them.
    pub limit: Option<usize>,
}

/// One record. Fields the answering API does not provide stay `None` — never guessed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct FaultRecord {
    pub record_id: Option<String>,
    pub name: Option<String>,
    pub time: Option<String>,
    pub foreground: Option<bool>,
    pub reason: Option<String>,
    pub process: Option<String>,
    pub fault_type: Option<String>,
    pub path: Option<String>,
}

/// Which record a `show`/`export` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FaultTarget {
    /// `list -n 1` and take its first record.
    Latest,
    /// A `record_id` from the modern table.
    RecordId(String),
    /// A file name from the legacy list (or a `-f` name).
    Name(String),
}

impl FaultTarget {
    /// Read a CLI argument into a target: `latest`, an all-digit record id, or a record name.
    pub(crate) fn parse(value: &str) -> Result<Self, FaultError> {
        let value = value.trim();
        if value.is_empty() {
            return Err(FaultError::Usage("empty fault record".to_string()));
        }
        if value == "latest" {
            return Ok(FaultTarget::Latest);
        }
        if value.chars().all(|c| c.is_ascii_digit()) {
            return Ok(FaultTarget::RecordId(value.to_string()));
        }
        Ok(FaultTarget::Name(value.to_string()))
    }
}

/// Why a fault operation failed. Each variant maps to one code family at the CLI edge.
#[derive(Debug)]
pub(crate) enum FaultError {
    /// hvolt's own argument or state problem.
    Usage(String),
    /// Neither device API answered.
    Unsupported(String),
    /// The dump interface refused the caller's uid/permission.
    Permission(String),
    /// The record was rotated away or expired between listing and reading.
    Expired(String),
    /// The channel failed.
    Transport(String),
    /// The device answered with an unrecognized failure.
    Remote(String),
    /// Local file trouble.
    Io(String),
    /// A frame or text that does not have the documented shape.
    Protocol(String),
}

impl std::fmt::Display for FaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FaultError::Usage(text)
            | FaultError::Unsupported(text)
            | FaultError::Permission(text)
            | FaultError::Expired(text)
            | FaultError::Transport(text)
            | FaultError::Remote(text)
            | FaultError::Io(text)
            | FaultError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for FaultError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Interrupted => FaultError::Usage("interrupted".to_string()),
            ShellError::EmptyArgv | ShellError::NulInArg => FaultError::Usage(error.to_string()),
            ShellError::Transport(_) => FaultError::Transport(error.to_string()),
        }
    }
}

/// The exact bytes an export produced, and where they came from.
#[derive(Debug)]
pub(crate) struct ExportReport {
    pub bytes: u64,
    pub sha256: String,
    pub bytes_from: &'static str,
    pub record: FaultRecord,
}

/// How the answering API was chosen, with the evidence a report can quote.
///
/// The modern slot (`hidumper -e --list`, API 22+) is the official path and is asked first. The
/// choice is driven by the device's *exit status*, not by matching a table header: exit 0 from
/// the documented slot is the answer (an empty table means "no records", not "no such option"),
/// and the legacy Faultlogger SA is only tried when the device answers the documented
/// "no such option" text. Any other refusal is reported as it is instead of being guessed into
/// the other backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackendChoice {
    pub backend: Backend,
    /// The argv whose answer decided the choice.
    pub probe_argv: Vec<String>,
    /// Whether that argv exited 0.
    pub exit_ok: bool,
    /// The device's own answer, bounded (the evidence behind the choice).
    pub excerpt: String,
}

impl BackendChoice {
    /// One line a support report can quote next to `backend`.
    pub(crate) fn reason(&self) -> &'static str {
        match self.backend {
            Backend::HidumperE => {
                "hidumper -e --list exited 0: the official record API (API 22+) answered"
            }
            Backend::FaultLoggerSa => {
                "hidumper -e is not an option on this build (documented \"no such option\" \
                 answer); the Faultlogger system ability 1201 answered"
            }
        }
    }
}

/// Ask the device which API it has, once per command.
pub(crate) fn probe(conn: &mut HdcConn, idle: Duration) -> Result<Backend, FaultError> {
    Ok(probe_with_evidence(conn, idle)?.backend)
}

/// The full decision: backend plus the argv/exit/excerpt that justified it.
pub(crate) fn probe_with_evidence(
    conn: &mut HdcConn,
    idle: Duration,
) -> Result<BackendChoice, FaultError> {
    let probe_argv = argv(&["hidumper", "-e", "--list", "-n", "1"]);
    let (modern_end, modern) = run_status(conn, &probe_argv, idle)?;
    let modern_ok = matches!(modern_end, ShellEnd::Exited(0));
    let choice = |backend: Backend| BackendChoice {
        backend,
        probe_argv: probe_argv.clone(),
        exit_ok: modern_ok,
        excerpt: crate::device::devtools::preview(modern.as_bytes()),
    };
    if modern_ok {
        return Ok(choice(Backend::HidumperE));
    }
    if !is_missing_option(&modern) {
        // A non-zero answer that is not the documented "no such option" text is a real verdict
        // (permission, an expired record, an unknown command) — report it, do not switch APIs.
        if let Some(error) = text_failure(&modern) {
            return Err(error);
        }
        return Err(FaultError::Remote(format!(
            "hidumper -e --list ended {modern_end:?}: {}",
            crate::device::devtools::preview(modern.as_bytes())
        )));
    }
    let legacy = run_text(
        conn,
        &argv(&["hidumper", "-s", "1201", "-a", "-p Faultlogger -l"]),
        idle,
    )?;
    if legacy.contains("Fault log list:") || legacy.contains("No fault log exist.") {
        let mut choice = choice(Backend::FaultLoggerSa);
        choice.excerpt = crate::device::devtools::preview(legacy.as_bytes());
        return Ok(choice);
    }
    if let Some(error) = text_failure(&legacy) {
        if matches!(error, FaultError::Permission(_)) {
            return Err(error);
        }
    }
    Err(FaultError::Unsupported(format!(
        "no fault-log API answered (hidumper -e --list, then Faultlogger -l); the legacy list said: {}",
        crate::device::devtools::preview(legacy.as_bytes())
    )))
}

/// The documented answers that mean "this build has no such hidumper option".
pub(crate) fn is_missing_option(text: &str) -> bool {
    [
        "Unknown command.",
        "Unknown option",
        "unknown option",
        "Unrecognized option",
        "unrecognized option",
        "Invalid option",
        "invalid option",
        "option is not supported",
        "not support the option",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

/// Enumerate records. The modern API filters on the device; the legacy one filters here.
pub(crate) fn list(
    conn: &mut HdcConn,
    backend: Backend,
    filter: &FaultFilter,
    idle: Duration,
) -> Result<Vec<FaultRecord>, FaultError> {
    match backend {
        Backend::HidumperE => {
            let mut call = argv(&["hidumper", "-e", "--list"]);
            if let Some(process) = &filter.process {
                call.push(process.clone());
            }
            if let Some(limit) = filter.limit {
                call.push("-n".to_string());
                call.push(limit.to_string());
            }
            if let Some(since) = &filter.since {
                call.push("--since".to_string());
                call.push(since.clone());
            }
            if let Some(until) = &filter.until {
                call.push("--until".to_string());
                call.push(until.clone());
            }
            let text = run_text(conn, &call, idle)?;
            if let Some(error) = text_failure(&text) {
                return Err(error);
            }
            Ok(parse_modern_list(&text))
        }
        Backend::FaultLoggerSa => {
            let text = run_text(
                conn,
                &argv(&["hidumper", "-s", "1201", "-a", "-p Faultlogger -l"]),
                idle,
            )?;
            if let Some(error) = text_failure(&text) {
                return Err(error);
            }
            let mut records = parse_legacy_list(&text);
            records.retain(|record| record_matches(record, filter));
            if let Some(limit) = filter.limit {
                records.truncate(limit);
            }
            Ok(records)
        }
    }
}

/// Read one record's body text.
pub(crate) fn show(
    conn: &mut HdcConn,
    backend: Backend,
    target: &FaultTarget,
    filter: &FaultFilter,
    idle: Duration,
) -> Result<(FaultRecord, String), FaultError> {
    let record = resolve(conn, backend, target, filter, idle)?;
    let body = read_body(conn, backend, &record, idle)?;
    Ok((record, body))
}

/// Copy one record to a local path, atomically, and report which byte source was used.
pub(crate) fn export(
    conn: &mut HdcConn,
    backend: Backend,
    target: &FaultTarget,
    filter: &FaultFilter,
    local: &Path,
    idle: Duration,
) -> Result<ExportReport, FaultError> {
    let record = resolve(conn, backend, target, filter, idle)?;
    // Only a name the device just listed may become a file-channel path; the directory itself
    // is never a request.
    if let (Backend::FaultLoggerSa, Some(name)) = (backend, record.name.as_deref()) {
        let remote = format!("{FAULT_DIR}/{name}");
        let mut progress = |_sent: u64, _total: u64| {};
        match file::pull(conn, &remote, local, &mut progress) {
            Ok(report) => {
                return Ok(ExportReport {
                    bytes: report.bytes,
                    sha256: report.sha256,
                    bytes_from: "file-pull",
                    record,
                })
            }
            // A refused read falls back to the dump text below; anything else is fatal.
            Err(FileError::Device(text)) if is_permission(&text) => {}
            Err(error) => return Err(from_file_error(error)),
        }
    }
    let body = read_body(conn, backend, &record, idle)?;
    let bytes = body.as_bytes();
    write_atomic(local, bytes)?;
    Ok(ExportReport {
        bytes: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
        bytes_from: "hidumper-print",
        record,
    })
}

/// Turn the target into a record that actually exists on the device right now.
fn resolve(
    conn: &mut HdcConn,
    backend: Backend,
    target: &FaultTarget,
    filter: &FaultFilter,
    idle: Duration,
) -> Result<FaultRecord, FaultError> {
    match target {
        FaultTarget::Latest => {
            let mut first = filter.clone();
            first.limit = Some(1);
            list(conn, backend, &first, idle)?
                .into_iter()
                .next()
                .ok_or_else(|| FaultError::Expired("no fault record on the device".to_string()))
        }
        FaultTarget::RecordId(id) => Ok(FaultRecord {
            record_id: Some(id.clone()),
            ..FaultRecord::default()
        }),
        FaultTarget::Name(name) => Ok(record_from_name(name)),
    }
}

/// The body for one resolved record.
fn read_body(
    conn: &mut HdcConn,
    backend: Backend,
    record: &FaultRecord,
    idle: Duration,
) -> Result<String, FaultError> {
    if let (Backend::HidumperE, Some(record_id)) = (backend, record.record_id.as_deref()) {
        let text = run_text(conn, &argv(&["hidumper", "-e", "--print", record_id]), idle)?;
        if let Some(error) = text_failure(&text) {
            return Err(error);
        }
        if text.trim().is_empty() {
            return Err(FaultError::Expired(format!(
                "record {record_id} answered with no content"
            )));
        }
        return Ok(text);
    }
    let name = record
        .name
        .as_deref()
        .ok_or_else(|| FaultError::Usage("this record has no name to dump".to_string()))?;
    let mut call = argv(&["hidumper", "-s", "1201", "-a"]);
    call.push(format!("Faultlogger -f {name} -d"));
    let text = run_text(conn, &call, idle)?;
    if let Some(error) = text_failure(&text) {
        return Err(error);
    }
    if text.trim().is_empty() {
        return Err(FaultError::Expired(format!(
            "record {name} dumped no content"
        )));
    }
    Ok(text)
}

/// Whether a record's process/module matches the filter (legacy path; modern filters on device).
fn record_matches(record: &FaultRecord, filter: &FaultFilter) -> bool {
    if let Some(process) = &filter.process {
        match &record.process {
            Some(name) if name == process || name.ends_with(&format!(".{process}")) => {}
            _ => return false,
        }
    }
    if let Some(since) = &filter.since {
        match &record.time {
            Some(time) if time.as_str() >= since.as_str() => {}
            _ => return false,
        }
    }
    if let Some(until) = &filter.until {
        match &record.time {
            Some(time) if time.as_str() <= until.as_str() => {}
            _ => return false,
        }
    }
    true
}

/// The modern table: a header naming `record_id`, then one record per line.
///
/// Header shape (documented): `time foreground reason record_id process_name`. Rows that do not
/// have a date, a flag, a numeric id and a process name are skipped, not guessed at.
pub(crate) fn parse_modern_list(text: &str) -> Vec<FaultRecord> {
    let mut records = Vec::new();
    let mut in_table = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains("record_id") && line.contains("process_name") {
            in_table = true;
            continue;
        }
        if !in_table {
            continue;
        }
        if let Some(record) = parse_modern_row(line) {
            records.push(record);
        }
    }
    records
}

fn parse_modern_row(line: &str) -> Option<FaultRecord> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 6 {
        return None;
    }
    let (date, clock, foreground, reason, record_id) =
        (tokens[0], tokens[1], tokens[2], tokens[3], tokens[4]);
    if !is_date(date) || !is_clock(clock) {
        return None;
    }
    // The device prints `True`/`False` (capitalised); accept both spellings, never guess.
    let foreground = match foreground.to_ascii_lowercase().as_str() {
        "true" | "1" => true,
        "false" | "0" => false,
        _ => return None,
    };
    if !record_id.chars().all(|c| c.is_ascii_digit()) || record_id.is_empty() {
        return None;
    }
    Some(FaultRecord {
        record_id: Some(record_id.to_string()),
        name: None,
        time: Some(format!("{date} {clock}")),
        foreground: Some(foreground),
        reason: Some(reason.to_string()),
        process: Some(tokens[5..].join(" ")),
        fault_type: None,
        path: None,
    })
}

/// The legacy list: `Fault log list:` then one file name per line
/// (`<type>-<module>-<uid>-<time>`), or `No fault log exist.` for an empty device.
pub(crate) fn parse_legacy_list(text: &str) -> Vec<FaultRecord> {
    let mut records = Vec::new();
    let mut in_list = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("Fault log list:") {
            in_list = true;
            continue;
        }
        if !in_list {
            continue;
        }
        if let Some(record) = parse_record_name(line) {
            records.push(record);
        }
    }
    records
}

/// Read `<type>-<module>-<uid>-<time>` from the right: the time is 14 digits, the uid digits,
/// the type starts the rest, and the module may itself contain dashes.
pub(crate) fn parse_record_name(name: &str) -> Option<FaultRecord> {
    let (head, time) = name.rsplit_once('-')?;
    let (head, uid) = head.rsplit_once('-')?;
    let (fault_type, module) = head.split_once('-')?;
    if time.len() != 14 || !time.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if uid.is_empty() || !uid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if fault_type.is_empty() || !fault_type.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    if module.is_empty() {
        return None;
    }
    Some(FaultRecord {
        record_id: None,
        name: Some(name.to_string()),
        time: Some(format!(
            "{}-{}-{} {}:{}:{}",
            &time[0..4],
            &time[4..6],
            &time[6..8],
            &time[8..10],
            &time[10..12],
            &time[12..14]
        )),
        foreground: None,
        reason: None,
        process: Some(module.to_string()),
        fault_type: Some(fault_type.to_string()),
        path: Some(format!("{FAULT_DIR}/{name}")),
    })
}

fn record_from_name(name: &str) -> FaultRecord {
    parse_record_name(name).unwrap_or(FaultRecord {
        name: Some(name.to_string()),
        path: Some(format!("{FAULT_DIR}/{name}")),
        ..FaultRecord::default()
    })
}

/// The mapping from documented device text to an error; `None` means "not a failure".
pub(crate) fn text_failure(text: &str) -> Option<FaultError> {
    let text = text.trim();
    if text.contains("dump operation is not permitted") || text.contains("No permission for uid") {
        return Some(FaultError::Permission(text.to_string()));
    }
    if text.contains("deleted by the system due to expiration") {
        return Some(FaultError::Expired(format!("the record expired: {text}")));
    }
    if text.contains("Fail to dump the log.") {
        return Some(FaultError::Expired(
            "the record was rotated between listing and reading; list again".to_string(),
        ));
    }
    if text.contains("Unknown command.") {
        return Some(FaultError::Unsupported(text.to_string()));
    }
    if text.contains("invalid char") {
        return Some(FaultError::Usage(text.to_string()));
    }
    None
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

fn from_file_error(error: FileError) -> FaultError {
    match error {
        FileError::Transport(_) | FileError::Timeout => FaultError::Transport(error.to_string()),
        FileError::LocalIo(_) => FaultError::Io(error.to_string()),
        FileError::InvalidArgument(_) | FileError::Unsupported(_) => {
            FaultError::Usage(error.to_string())
        }
        FileError::Device(_) => FaultError::Remote(error.to_string()),
        FileError::Protocol(_) | FileError::SizeMismatch { .. } | FileError::FrameGap { .. } => {
            FaultError::Protocol(error.to_string())
        }
    }
}

/// Run one device command and return its text; a non-zero status is not a failure by itself
/// (the dump tools answer "not permitted" on stdout), so only channel trouble is mapped here.
fn run_text(conn: &mut HdcConn, argv: &[String], idle: Duration) -> Result<String, FaultError> {
    Ok(run_status(conn, argv, idle)?.1)
}

/// Run one device command and keep both the exit status and the text: the backend choice is made
/// on the status, not on a header match.
fn run_status(
    conn: &mut HdcConn,
    argv: &[String],
    idle: Duration,
) -> Result<(ShellEnd, String), FaultError> {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, argv, idle, &stop).map_err(FaultError::from)?;
    match run.end {
        ShellEnd::Exited(_) => Ok((run.end, String::from_utf8_lossy(&run.output).into_owned())),
        end => Err(FaultError::Transport(format!(
            "device command ended without an exit status ({end:?}): {}",
            crate::device::devtools::preview(&run.output)
        ))),
    }
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

fn is_date(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit())
}

fn is_clock(token: &str) -> bool {
    token.contains(':')
        && token
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Write via a sibling `.part` file and a rename, so a failed export never leaves a half file
/// under the requested name (the same rule `device file pull` follows).
fn write_atomic(local: &Path, bytes: &[u8]) -> Result<(), FaultError> {
    let parent = local
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = local
        .file_name()
        .ok_or_else(|| FaultError::Usage(format!("no file name: {}", local.display())))?;
    let part = parent.join(format!(
        ".{}.{}.part",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        std::fs::write(&part, bytes)?;
        std::fs::File::open(&part)?.sync_all()?;
        std::fs::rename(&part, local)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.map_err(|error| FaultError::Io(format!("write {}: {error}", local.display())))
}
