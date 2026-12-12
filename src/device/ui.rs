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

/// Which window a dump asks for. The default is the focused window — what `uitest dumpLayout`
/// reads with no selector. A bundle or a window id reads that window instead (`-b` / `-w`), which
/// is how an assertion run targets one app while another window holds the focus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UiTarget {
    pub bundle: Option<String>,
    pub window: Option<String>,
}

impl UiTarget {
    /// The argv tail that names the window; empty for the focused window.
    pub(crate) fn argv(&self) -> Result<Vec<String>, UiError> {
        match (&self.bundle, &self.window) {
            (Some(_), Some(_)) => Err(UiError::Protocol(
                "a dump targets one window: bundle and window are exclusive".to_string(),
            )),
            (Some(bundle), None) if bundle.is_empty() => {
                Err(UiError::Protocol("empty bundle name".to_string()))
            }
            (None, Some(window)) if window.is_empty() => {
                Err(UiError::Protocol("empty window id".to_string()))
            }
            (Some(bundle), None) => Ok(vec!["-b".to_string(), bundle.clone()]),
            (None, Some(window)) => Ok(vec!["-w".to_string(), window.clone()]),
            (None, None) => Ok(Vec::new()),
        }
    }

    /// Whether the dump reads whatever window holds the focus.
    pub(crate) fn is_focused(&self) -> bool {
        self.bundle.is_none() && self.window.is_none()
    }
}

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
    dump_targeted(conn, remote, local, idle, &UiTarget::default())
}

/// The same dump, reading the window `target` names instead of the focused one.
pub(crate) fn dump_targeted(
    conn: &mut HdcConn,
    remote: &str,
    local: &Path,
    idle: Duration,
    target: &UiTarget,
) -> Result<UiDump, UiError> {
    if remote.is_empty() || remote.contains('\0') {
        return Err(UiError::Protocol("empty or NUL remote path".to_string()));
    }
    let mut argv = vec![
        "uitest".to_string(),
        "dumpLayout".to_string(),
        "-p".to_string(),
        remote.to_string(),
    ];
    argv.extend(target.argv()?);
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

/// One component query for `device ui test`: each field is an AND condition, and an empty field
/// is not a filter. The comparison modes and the assertions live in `device::ui_assert`; this
/// module only turns the dump into the components those assertions read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UiQuery {
    pub text: Option<String>,
    pub node_type: Option<String>,
    pub resource_id: Option<String>,
}

impl UiQuery {
    /// Whether this selector asks for anything at all. The CLI refuses a bare `ui test`, so an
    /// empty selector only reaches an assertion that carries its own filter.
    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_none() && self.node_type.is_none() && self.resource_id.is_none()
    }
}

/// One component of the dump: everything an assertion may read. `kind`, `bounds` and `text` are
/// the three fields ArkUI always writes; the rest is `None` on nodes that do not carry them, and
/// a dump that writes `""` means "no value", not "false".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UiMatch {
    pub kind: String,
    pub bounds: Option<String>,
    pub text: Option<String>,
    pub resource_id: Option<String>,
    pub enabled: Option<bool>,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub visible: Option<bool>,
    pub focused: Option<bool>,
    /// How deep the node sat in the tree, for the point hit test.
    pub depth: u64,
}

/// Every component of the dump, in walk order. The summary caps its node list; an assertion
/// must not, so the whole tree is walked here.
pub(crate) fn scan(bytes: &[u8]) -> Result<Vec<UiMatch>, UiError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|error| UiError::Protocol(format!("layout is not JSON: {error}")))?;
    let mut out = Vec::new();
    scan_walk(&value, 0, &mut out);
    Ok(out)
}

fn scan_walk(value: &serde_json::Value, depth: u64, out: &mut Vec<UiMatch>) {
    if let Some(attributes) = value.get("attributes") {
        out.push(UiMatch {
            kind: text_of(attributes, "type").unwrap_or_default(),
            bounds: text_of(attributes, "bounds"),
            text: text_of(attributes, "text"),
            resource_id: text_of(attributes, "id").or_else(|| text_of(attributes, "key")),
            enabled: flag_of(attributes, "enabled"),
            checked: flag_of(attributes, "checked"),
            selected: flag_of(attributes, "selected"),
            visible: flag_of(attributes, "visible"),
            focused: flag_of(attributes, "focused"),
            depth,
        });
    }
    if let Some(children) = value.get("children").and_then(|value| value.as_array()) {
        for child in children {
            scan_walk(child, depth + 1, out);
        }
    }
}

/// A non-empty string attribute, or `None`.
fn text_of(attributes: &serde_json::Value, key: &str) -> Option<String> {
    attributes
        .get(key)
        .and_then(|value| value.as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// A boolean attribute. The dump writes `"true"`/`"false"` (and `""` where the node has no
/// value); a real JSON boolean reads the same way so a future daemon cannot change the meaning.
fn flag_of(attributes: &serde_json::Value, key: &str) -> Option<bool> {
    match attributes.get(key) {
        Some(serde_json::Value::Bool(flag)) => Some(*flag),
        Some(serde_json::Value::String(text)) if text == "true" => Some(true),
        Some(serde_json::Value::String(text)) if text == "false" => Some(false),
        _ => None,
    }
}

/// The result-code family a dump failure belongs to: the wire, the device's own refusal, a local
/// read, or a payload that is not the layout JSON.
pub(crate) fn code_for(error: &UiError) -> &'static str {
    match error {
        UiError::Permission(_) => "DEVICE.PERMISSION",
        UiError::Transport(_) => "DEVICE.TRANSPORT",
        UiError::Remote(_) => "DEVICE.REMOTE",
        UiError::Protocol(_) => "DEVICE.REMOTE",
        UiError::Io(_) => "IO",
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    const LAYOUT: &[u8] = br#"{
      "attributes": {"type": "Column", "bounds": "[0,0][100,100]", "text": "", "id": ""},
      "children": [
        {"attributes": {"type": "Button", "bounds": "[10,10][50,40]", "text": "Login", "id": "login_btn",
          "enabled": "true", "checked": "false", "selected": "false", "visible": "true", "focused": "false"}},
        {"attributes": {"type": "Text", "bounds": "[10,50][90,70]", "text": "Welcome", "id": "welcome"}},
        {"attributes": {"type": "Row", "bounds": "bad", "text": "", "id": ""}, "children": [
          {"attributes": {"type": "Text", "text": "deep", "visible": true, "key": "row_key"}}
        ]}
      ]
    }"#;

    #[test]
    fn every_node_becomes_one_component_in_walk_order_with_its_depth() {
        let nodes = scan(LAYOUT).expect("scan");
        let outline: Vec<(&str, u64)> = nodes
            .iter()
            .map(|node| (node.kind.as_str(), node.depth))
            .collect();
        assert_eq!(
            outline,
            vec![
                ("Column", 0),
                ("Button", 1),
                ("Text", 1),
                ("Row", 1),
                ("Text", 2)
            ]
        );
    }

    #[test]
    fn attributes_are_read_from_the_dump_text_and_empties_are_absent() {
        let nodes = scan(LAYOUT).expect("scan");
        let button = &nodes[1];
        assert_eq!(button.text.as_deref(), Some("Login"));
        assert_eq!(button.resource_id.as_deref(), Some("login_btn"));
        assert_eq!(button.enabled, Some(true));
        assert_eq!(button.checked, Some(false));
        assert_eq!(button.selected, Some(false));
        assert_eq!(button.visible, Some(true));
        assert_eq!(button.focused, Some(false));
        assert_eq!(button.bounds.as_deref(), Some("[10,10][50,40]"));
        // The root writes `""` for text and id: that is no value, not an empty match.
        assert_eq!(nodes[0].text, None);
        assert_eq!(nodes[0].resource_id, None);
        assert_eq!(nodes[0].enabled, None);
        // `key` stands in for `id` when the dump leaves the id empty; a JSON boolean is read too.
        assert_eq!(nodes[4].resource_id.as_deref(), Some("row_key"));
        assert_eq!(nodes[4].visible, Some(true));
    }

    #[test]
    fn a_payload_that_is_not_a_layout_is_a_protocol_error() {
        let error = scan(b"not json").expect_err("must fail");
        assert!(matches!(error, UiError::Protocol(_)));
        assert!(scan(b"{}").expect("empty object").is_empty());
    }
}
