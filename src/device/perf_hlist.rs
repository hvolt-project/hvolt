//! `device perf hlist`: read-only enumeration of the device's `hiperf` event types.
//!
//! This runs exactly one command, `hiperf list`, and writes nothing on the device or locally.
//! Its output is plain text grouped by section ("Supported events for hardware:", "software",
//! "tracepoint", …) plus `event not support …` notices; the parser keeps both the structured
//! groups and the raw line count so a ROM that adds keys or events is not silently mangled.

use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

pub(crate) const HLIST_IDLE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HlistCategory {
    pub name: String,
    pub events: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HlistReport {
    pub source: String,
    pub argv: Vec<String>,
    pub raw_count: usize,
    pub categories: Vec<HlistCategory>,
    pub unsupported: Vec<String>,
    pub truncated: bool,
    pub raw_text: String,
}

#[derive(Debug)]
pub(crate) enum HlistError {
    Transport(String),
    Remote(String),
    Permission(String),
    Protocol(String),
}

impl std::fmt::Display for HlistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HlistError::Transport(text)
            | HlistError::Remote(text)
            | HlistError::Permission(text)
            | HlistError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for HlistError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => HlistError::Transport(error.to_string()),
            _ => HlistError::Remote(error.to_string()),
        }
    }
}

/// Run `hiperf list` and parse it. No files, no side effects.
pub(crate) fn collect(conn: &mut HdcConn, idle: Duration) -> Result<HlistReport, HlistError> {
    let argv: Vec<String> = ["hiperf", "list"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let text = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => {}
        ShellEnd::Exited(_) if text.contains("Permission denied") => {
            return Err(HlistError::Permission(text))
        }
        ShellEnd::Exited(code) => {
            return Err(HlistError::Remote(format!(
                "hiperf list exited {code}: {}",
                text.trim().chars().take(200).collect::<String>()
            )))
        }
        end => {
            return Err(HlistError::Transport(format!(
                "hiperf list ended without an exit status ({end:?})"
            )))
        }
    }
    if text.trim().is_empty() {
        return Err(HlistError::Protocol(
            "hiperf list printed nothing".to_string(),
        ));
    }
    let (categories, unsupported, truncated) = parse(&text);
    if categories.is_empty() {
        return Err(HlistError::Protocol(format!(
            "hiperf list has no `Supported events for …` section: {}",
            text.trim().chars().take(200).collect::<String>()
        )));
    }
    Ok(HlistReport {
        source: "hiperf".to_string(),
        argv,
        raw_count: text.lines().count(),
        categories,
        unsupported,
        truncated,
        raw_text: text,
    })
}

/// Split the plain-text listing into categories. Anything before the first section header is
/// ignored; `event not support <name>` lines are collected separately.
pub(crate) fn parse(text: &str) -> (Vec<HlistCategory>, Vec<String>, bool) {
    let mut truncated = false;
    let mut categories: Vec<HlistCategory> = Vec::new();
    let mut unsupported: Vec<String> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Supported events for ") {
            let name = rest.trim_end_matches(':').trim().to_string();
            categories.push(HlistCategory {
                name,
                events: Vec::new(),
            });
            current = Some(categories.len() - 1);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("event not support ") {
            unsupported.push(rest.trim().to_string());
            continue;
        }
        if let Some(index) = current {
            // Event lines are tab-indented in the real output; header prose lines are not and are
            // skipped by requiring an indented line or a `:`/`-` event name.
            let indented = line.starts_with('\t') || line.starts_with("    ");
            if indented {
                categories[index].events.push(trimmed.to_string());
            }
        }
    }
    if categories.len() > 64
        || categories
            .iter()
            .any(|category| category.events.len() > 4096)
    {
        truncated = true;
    }
    (categories, unsupported, truncated)
}

/// The envelope data for one listing.
pub(crate) fn data(report: &HlistReport) -> serde_json::Value {
    let categories: Vec<serde_json::Value> = report
        .categories
        .iter()
        .map(|category| {
            serde_json::json!({
                "name": category.name,
                "count": category.events.len(),
                "events": category.events,
            })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.perf.hlist/v1",
        "source": report.source,
        "argv": report.argv,
        "raw_count": report.raw_count,
        "categories": categories,
        "unsupported": report.unsupported,
        "truncated": report.truncated,
        "raw_text": report.raw_text,
    })
}
