//! `device ui dump`: the current ArkUI layout tree, as a structured summary plus the raw export.
//!
//! The device side is `uitest dumpLayout -p <tmp>`; hvolt pulls that JSON through its own file
//! channel, keeps it as the raw export, and parses the same bytes into the summary the CLI
//! prints. Nothing is synthesised: a refused or failed `uitest` is an error with the device's own
//! text, and the tree is whatever the device wrote.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crate::device::file;
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for the dump command and the transfer that follows it.
pub(crate) const UI_IDLE: Duration = Duration::from_secs(60);
/// How many nodes the structured summary keeps (the raw export keeps all of them).
pub(crate) const MAX_SUMMARY_NODES: usize = 200;

/// One node of the summary: type, bounds and text are the fields ArkUI always writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UiNode {
    pub kind: String,
    pub bounds: Option<String>,
    pub text: Option<String>,
}

/// What the CLI reports about one dump.
#[derive(Debug, Clone)]
pub(crate) struct UiSummary {
    pub node_count: u64,
    pub depth: u64,
    pub root_type: Option<String>,
    pub root_bounds: Option<String>,
    pub types: Vec<(String, u64)>,
    pub nodes: Vec<UiNode>,
    pub truncated: bool,
}

/// A completed dump: the raw export on disk and the summary of the same bytes.
#[derive(Debug, Clone)]
pub(crate) struct UiDump {
    pub raw_path: std::path::PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub summary: UiSummary,
}

#[derive(Debug)]
pub(crate) enum UiError {
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
    Io(String),
}

impl std::fmt::Display for UiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UiError::Transport(text)
            | UiError::Remote(text)
            | UiError::Permission(text)
            | UiError::Protocol(text)
            | UiError::Io(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for UiError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => UiError::Transport(error.to_string()),
            _ => UiError::Remote(error.to_string()),
        }
    }
}

impl From<file::FileError> for UiError {
    fn from(error: file::FileError) -> Self {
        match error {
            file::FileError::LocalIo(_) => UiError::Io(error.to_string()),
            file::FileError::Transport(_) | file::FileError::Timeout => {
                UiError::Transport(error.to_string())
            }
            file::FileError::Device(text) if text.contains("Permission") => {
                UiError::Permission(text)
            }
            file::FileError::Device(text) => UiError::Remote(text),
            file::FileError::InvalidArgument(text) => UiError::Io(text),
            _ => UiError::Protocol(error.to_string()),
        }
    }
}

/// Dump the layout to `remote` on the device, pull it to `local`, and summarise the same bytes.
pub(crate) fn dump(
    conn: &mut HdcConn,
    remote: &str,
    local: &Path,
    idle: Duration,
) -> Result<UiDump, UiError> {
    if remote.is_empty() || remote.contains('\0') {
        return Err(UiError::Protocol("empty or NUL remote path".to_string()));
    }
    let argv = vec![
        "uitest".to_string(),
        "dumpLayout".to_string(),
        "-p".to_string(),
        remote.to_string(),
    ];
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).trim().to_string();
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if is_permission(&output) => return Err(UiError::Permission(output)),
        ShellEnd::Exited(_) => return Err(UiError::Remote(output)),
        end => {
            return Err(UiError::Transport(format!(
                "uitest dumpLayout ended without an exit status ({end:?})"
            )))
        }
    }
    if !output.contains("DumpLayout saved to") {
        return Err(UiError::Remote(if output.is_empty() {
            "uitest did not report a saved layout".to_string()
        } else {
            output
        }));
    }

    let mut progress = |_sent: u64, _total: u64| {};
    let report = file::pull(conn, remote, local, &mut progress)?;
    let bytes = std::fs::read(local)
        .map_err(|error| UiError::Io(format!("read {}: {error}", local.display())))?;
    let summary = summarize(&bytes)?;
    // The device-side copy is only a staging file for this run.
    let _ = shell::run_argv(
        conn,
        &["rm".to_string(), "-f".to_string(), remote.to_string()],
        idle,
        &std::sync::atomic::AtomicBool::new(false),
    );
    Ok(UiDump {
        raw_path: local.to_path_buf(),
        bytes: report.bytes,
        sha256: report.sha256,
        summary,
    })
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}

/// Parse the `uitest dumpLayout` JSON: every node has `attributes`, `children` are optional.
pub(crate) fn summarize(bytes: &[u8]) -> Result<UiSummary, UiError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| UiError::Protocol(format!("layout is not JSON: {error}")))?;
    let mut types: BTreeMap<String, u64> = BTreeMap::new();
    let mut nodes = Vec::new();
    let mut node_count = 0u64;
    let mut truncated = false;
    let mut root_type = None;
    let mut root_bounds = None;
    let depth = walk(
        &value,
        0,
        &mut node_count,
        &mut types,
        &mut nodes,
        &mut truncated,
    );
    if let Some(attributes) = value.get("attributes") {
        root_type = attributes
            .get("type")
            .and_then(|value| value.as_str())
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        root_bounds = attributes
            .get("bounds")
            .and_then(|value| value.as_str())
            .map(str::to_string);
    }
    Ok(UiSummary {
        node_count,
        depth,
        root_type,
        root_bounds,
        types: types.into_iter().collect(),
        nodes,
        truncated,
    })
}

fn walk(
    value: &serde_json::Value,
    depth: u64,
    count: &mut u64,
    types: &mut BTreeMap<String, u64>,
    nodes: &mut Vec<UiNode>,
    truncated: &mut bool,
) -> u64 {
    *count += 1;
    let attributes = value.get("attributes");
    let kind = attributes
        .and_then(|attributes| attributes.get("type"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let bounds = attributes
        .and_then(|attributes| attributes.get("bounds"))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let text = attributes
        .and_then(|attributes| attributes.get("text"))
        .and_then(|value| value.as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    if !kind.is_empty() {
        *types.entry(kind.clone()).or_insert(0) += 1;
    }
    if nodes.len() < MAX_SUMMARY_NODES {
        nodes.push(UiNode { kind, bounds, text });
    } else {
        *truncated = true;
    }
    let mut deepest = depth;
    if let Some(children) = value.get("children").and_then(|value| value.as_array()) {
        for child in children {
            deepest = deepest.max(walk(child, depth + 1, count, types, nodes, truncated));
        }
    }
    deepest
}
