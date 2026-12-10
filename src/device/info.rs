//! Device information: real fields read from the device, each with its source.
//!
//! Nothing here is invented. A field the device does not expose (a `param` key that answers
//! `fail! errNum is:106!`, a `/proc` file the shell uid cannot read) is recorded in `missing`
//! with the device's own reason; when every source fails the command fails instead of answering
//! an empty success. The transparent-wrapper rule applies: every field names the command that
//! produced it.

use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for one information command.
pub(crate) const INFO_IDLE: Duration = Duration::from_secs(30);

/// The `param` keys that exist on a HarmonyOS build; a missing key is a missing field, not an error.
const PARAM_KEYS: &[&str] = &[
    "const.product.model",
    "const.product.brand",
    "const.product.name",
    "const.product.software.version",
    "const.ohos.apiversion",
    "const.product.cpu.abilist",
    "const.product.build.type",
];

/// One field that came from the device, with the command that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InfoField {
    pub key: String,
    pub value: String,
    pub source: String,
}

/// One field the device did not answer, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InfoMissing {
    pub key: String,
    pub reason: String,
}

/// What `device info` found. Named fields are convenience copies of their entries in `fields`.
#[derive(Debug, Clone, Default)]
pub(crate) struct InfoReport {
    pub fields: Vec<InfoField>,
    pub missing: Vec<InfoMissing>,
    pub model: Option<String>,
    pub brand: Option<String>,
    pub name: Option<String>,
    pub os_version: Option<String>,
    pub api_version: Option<String>,
    pub abi: Option<String>,
    pub build_type: Option<String>,
    pub kernel: Option<String>,
    pub arch: Option<String>,
    pub serial: Option<String>,
    pub cores: Option<u64>,
    pub uptime: Option<String>,
    pub uptime_s: Option<u64>,
    pub memory_total_kb: Option<u64>,
    pub memory_available_kb: Option<u64>,
    pub storage_total_kb: Option<u64>,
    pub storage_used_kb: Option<u64>,
    pub storage_available_kb: Option<u64>,
}

#[derive(Debug)]
pub(crate) enum InfoError {
    Transport(String),
    Remote(String),
    Permission(String),
}

impl std::fmt::Display for InfoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InfoError::Transport(text) | InfoError::Remote(text) | InfoError::Permission(text) => {
                f.write_str(text)
            }
        }
    }
}

impl From<ShellError> for InfoError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => InfoError::Transport(error.to_string()),
            _ => InfoError::Remote(error.to_string()),
        }
    }
}

struct Group {
    /// The keys this group is responsible for.
    keys: &'static [&'static str],
    argv: Vec<String>,
}

fn arg(value: &str) -> String {
    value.to_string()
}

fn groups() -> Vec<Group> {
    let mut param_script = String::from("for k in");
    for key in PARAM_KEYS {
        param_script.push(' ');
        param_script.push_str(key);
    }
    param_script.push_str("; do printf \"%s=\" \"$k\"; param get \"$k\"; done");
    vec![
        Group {
            keys: PARAM_KEYS,
            argv: vec![arg("sh"), arg("-c"), param_script, arg("sh")],
        },
        Group {
            keys: &["kernel", "arch", "cores"],
            argv: vec![
                arg("sh"),
                arg("-c"),
                arg("uname -r; uname -m; nproc"),
                arg("sh"),
            ],
        },
        Group {
            keys: &["memory_total_kb", "memory_available_kb"],
            argv: vec![
                arg("sh"),
                arg("-c"),
                arg("grep -E \"MemTotal|MemAvailable\" /proc/meminfo"),
                arg("sh"),
            ],
        },
        Group {
            keys: &[
                "storage_total_kb",
                "storage_used_kb",
                "storage_available_kb",
            ],
            argv: vec![arg("sh"), arg("-c"), arg("df -k /data"), arg("sh")],
        },
        Group {
            keys: &["uptime", "uptime_s"],
            argv: vec![arg("uptime")],
        },
    ]
}

/// Which `hidumper` views the caller asked for. Every one is a read-only dump.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SectionSet {
    pub services: bool,
    pub cpu: bool,
    pub memory: bool,
    pub network: bool,
    pub storage: bool,
    pub ipc: bool,
}

impl SectionSet {
    pub(crate) fn any(&self) -> bool {
        self.services || self.cpu || self.memory || self.network || self.storage || self.ipc
    }

    /// The requested sections in a fixed order, with the exact device argv.
    pub(crate) fn requested(&self) -> Vec<(&'static str, &'static str, Vec<&'static str>)> {
        let mut rows = Vec::new();
        if self.services {
            rows.push(("services", "hidumper -ls", vec!["hidumper", "-ls"]));
        }
        if self.cpu {
            rows.push(("cpu", "hidumper --cpuusage", vec!["hidumper", "--cpuusage"]));
        }
        if self.memory {
            rows.push(("memory", "hidumper --mem", vec!["hidumper", "--mem"]));
        }
        if self.network {
            rows.push(("network", "hidumper --net", vec!["hidumper", "--net"]));
        }
        if self.storage {
            rows.push((
                "storage",
                "hidumper --storage",
                vec!["hidumper", "--storage"],
            ));
        }
        if self.ipc {
            rows.push(("ipc", "hidumper --ipc", vec!["hidumper", "--ipc"]));
        }
        rows
    }
}

/// One requested `hidumper` view. `missing` is set when the device refused or returned nothing;
/// the raw text is still kept so the caller can judge it instead of trusting a fabricated zero.
#[derive(Debug, Clone)]
pub(crate) struct InfoSection {
    pub name: String,
    pub source: String,
    pub argv: Vec<String>,
    pub raw: String,
    pub bytes: u64,
    pub missing: bool,
    pub warning: Option<String>,
}

/// Run each requested `hidumper` view. A refused view is a `missing` section, not a failure of
/// the whole `device info`; a dead connection still fails the command.
pub(crate) fn collect_sections(
    conn: &mut HdcConn,
    set: SectionSet,
    idle: Duration,
) -> Result<Vec<InfoSection>, InfoError> {
    let mut sections = Vec::new();
    for (name, source, argv) in set.requested() {
        let owned: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let run = match shell::run_argv(conn, &owned, idle, &stop) {
            Ok(run) => run,
            Err(shell::ShellError::Transport(text)) => return Err(InfoError::Transport(text)),
            Err(error) => {
                return Err(InfoError::Remote(error.to_string()));
            }
        };
        let text = String::from_utf8_lossy(&run.output).into_owned();
        let (missing, warning) = match run.end {
            shell::ShellEnd::Exited(0) => {
                if text.trim().is_empty() {
                    (true, Some("device printed nothing".to_string()))
                } else {
                    (false, None)
                }
            }
            shell::ShellEnd::Exited(code) => (
                true,
                Some(format!(
                    "hidumper exited {code}: {}",
                    text.trim().chars().take(160).collect::<String>()
                )),
            ),
            end => (true, Some(format!("no exit status ({end:?})"))),
        };
        sections.push(InfoSection {
            name: name.to_string(),
            source: source.to_string(),
            argv: owned,
            bytes: text.len() as u64,
            raw: text,
            missing,
            warning,
        });
    }
    Ok(sections)
}

/// Read the device's identity and basic resources.
pub(crate) fn collect(
    conn: &mut HdcConn,
    serial: Option<&str>,
    idle: Duration,
) -> Result<InfoReport, InfoError> {
    let mut report = InfoReport {
        serial: serial.map(str::to_string),
        ..InfoReport::default()
    };
    let mut answered = 0usize;
    let mut permission_denied = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for group in groups() {
        match run_group(conn, &group.argv, idle) {
            Ok(GroupOutput::Text(text)) => {
                answered += 1;
                apply_group(&mut report, group.keys, &text);
            }
            Ok(GroupOutput::Permission(text)) => {
                permission_denied += 1;
                for key in group.keys {
                    report.missing.push(InfoMissing {
                        key: (*key).to_string(),
                        reason: format!(
                            "permission denied: {}",
                            crate::device::devtools::preview(text.as_bytes())
                        ),
                    });
                }
            }
            Ok(GroupOutput::Refused(text)) => {
                for key in group.keys {
                    report.missing.push(InfoMissing {
                        key: (*key).to_string(),
                        reason: crate::device::devtools::preview(text.as_bytes()),
                    });
                }
                failures.push(text);
            }
            Err(error) => {
                for key in group.keys {
                    report.missing.push(InfoMissing {
                        key: (*key).to_string(),
                        reason: error.to_string(),
                    });
                }
                failures.push(error.to_string());
            }
        }
    }

    if answered == 0 {
        let text = failures.join("; ");
        if permission_denied > 0 {
            return Err(InfoError::Permission(text));
        }
        return Err(InfoError::Remote(if text.is_empty() {
            "no information source answered".to_string()
        } else {
            text
        }));
    }
    Ok(report)
}

enum GroupOutput {
    Text(String),
    Permission(String),
    Refused(String),
}

fn run_group(
    conn: &mut HdcConn,
    argv: &[String],
    idle: Duration,
) -> Result<GroupOutput, InfoError> {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, argv, idle, &stop)?;
    let text = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => Ok(GroupOutput::Text(text)),
        ShellEnd::Exited(_) => {
            if is_permission(&text) {
                Ok(GroupOutput::Permission(text))
            } else {
                Ok(GroupOutput::Refused(text))
            }
        }
        end => Err(InfoError::Transport(format!(
            "information command ended without an exit status ({end:?})"
        ))),
    }
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied") || text.contains("not permitted")
}

fn apply_group(report: &mut InfoReport, keys: &[&str], text: &str) {
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if keys.contains(&key) {
                apply_param(report, key, value.trim());
                continue;
            }
        }
        // The uname/meminfo/df/uptime groups answer positionally; each caller reads its own.
    }
    match keys {
        ["kernel", "arch", "cores"] => {
            let mut lines = text.lines().filter(|line| !line.trim().is_empty());
            if let Some(kernel) = lines.next() {
                report.kernel = Some(kernel.trim().to_string());
                push_field(report, "kernel", kernel.trim(), "uname -r");
            }
            if let Some(arch) = lines.next() {
                report.arch = Some(arch.trim().to_string());
                push_field(report, "arch", arch.trim(), "uname -m");
            }
            if let Some(cores) = lines
                .next()
                .and_then(|line| line.trim().parse::<u64>().ok())
            {
                report.cores = Some(cores);
                report.fields.push(InfoField {
                    key: "cores".to_string(),
                    value: cores.to_string(),
                    source: "nproc".to_string(),
                });
            } else {
                report.missing.push(InfoMissing {
                    key: "cores".to_string(),
                    reason: "nproc did not answer a number".to_string(),
                });
            }
        }
        ["memory_total_kb", "memory_available_kb"] => {
            for line in text.lines() {
                let mut parts = line.split_whitespace();
                let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let Some(kb) = value.parse::<u64>().ok() else {
                    continue;
                };
                match name.trim_end_matches(':') {
                    "MemTotal" => {
                        report.memory_total_kb = Some(kb);
                        report.fields.push(InfoField {
                            key: "memory_total_kb".to_string(),
                            value: kb.to_string(),
                            source: "/proc/meminfo".to_string(),
                        });
                    }
                    "MemAvailable" => {
                        report.memory_available_kb = Some(kb);
                        report.fields.push(InfoField {
                            key: "memory_available_kb".to_string(),
                            value: kb.to_string(),
                            source: "/proc/meminfo".to_string(),
                        });
                    }
                    _ => {}
                }
            }
            for key in keys {
                if field_present(report, key) {
                    continue;
                }
                report.missing.push(InfoMissing {
                    key: (*key).to_string(),
                    reason: "/proc/meminfo did not carry this counter".to_string(),
                });
            }
        }
        ["storage_total_kb", "storage_used_kb", "storage_available_kb"] => {
            if let Some((total, used, available)) = parse_df(text) {
                report.storage_total_kb = Some(total);
                report.storage_used_kb = Some(used);
                report.storage_available_kb = Some(available);
                for (key, value) in [
                    ("storage_total_kb", total),
                    ("storage_used_kb", used),
                    ("storage_available_kb", available),
                ] {
                    report.fields.push(InfoField {
                        key: key.to_string(),
                        value: value.to_string(),
                        source: "df -k /data".to_string(),
                    });
                }
            } else {
                for key in keys {
                    report.missing.push(InfoMissing {
                        key: (*key).to_string(),
                        reason: "df -k /data did not answer a parsable row".to_string(),
                    });
                }
            }
        }
        ["uptime", "uptime_s"] => {
            let trimmed = text.trim();
            if let Some(seconds) = parse_uptime_seconds(trimmed) {
                report.uptime = Some(trimmed.to_string());
                report.uptime_s = Some(seconds);
                report.fields.push(InfoField {
                    key: "uptime".to_string(),
                    value: trimmed.to_string(),
                    source: "uptime".to_string(),
                });
            } else {
                for key in keys {
                    report.missing.push(InfoMissing {
                        key: (*key).to_string(),
                        reason: "uptime did not answer".to_string(),
                    });
                }
            }
        }
        _ => {}
    }
}

fn field_present(report: &InfoReport, key: &str) -> bool {
    report.fields.iter().any(|field| field.key == key)
}

fn apply_param(report: &mut InfoReport, key: &str, value: &str) {
    if value.contains("fail! errNum is:") || value.starts_with("Get parameter ") {
        report.missing.push(InfoMissing {
            key: key.to_string(),
            reason: format!("device does not expose this parameter ({value})"),
        });
        return;
    }
    if value.is_empty() {
        report.missing.push(InfoMissing {
            key: key.to_string(),
            reason: "device answered an empty value".to_string(),
        });
        return;
    }
    push_field(report, key, value, "param get");
    match key {
        "const.product.model" => report.model = Some(value.to_string()),
        "const.product.brand" => report.brand = Some(value.to_string()),
        "const.product.name" => report.name = Some(value.to_string()),
        "const.product.software.version" => report.os_version = Some(value.to_string()),
        "const.ohos.apiversion" => report.api_version = Some(value.to_string()),
        "const.product.cpu.abilist" => report.abi = Some(value.to_string()),
        "const.product.build.type" => report.build_type = Some(value.to_string()),
        _ => {}
    }
}

fn push_field(report: &mut InfoReport, key: &str, value: &str, source: &str) {
    let short = match key {
        "const.product.model" => "model",
        "const.product.brand" => "brand",
        "const.product.name" => "name",
        "const.product.software.version" => "os_version",
        "const.ohos.apiversion" => "api_version",
        "const.product.cpu.abilist" => "abi",
        "const.product.build.type" => "build_type",
        other => other,
    };
    report.fields.retain(|field| field.key != short);
    report.fields.push(InfoField {
        key: short.to_string(),
        value: value.to_string(),
        source: source.to_string(),
    });
}

/// One `hidumper` view as the CLI reports it: source, exact argv, raw text and whether it was
/// refused. `missing` sections keep their raw text and warning.
pub(crate) fn section_json(section: &InfoSection) -> serde_json::Value {
    serde_json::json!({
        "name": section.name,
        "source": section.source,
        "argv": section.argv,
        "bytes": section.bytes,
        "missing": section.missing,
        "warning": section.warning,
        "raw": section.raw,
    })
}

pub(crate) fn sections_json(sections: &[InfoSection]) -> Vec<serde_json::Value> {
    sections.iter().map(section_json).collect()
}

/// The payload `device info` answers with; the CLI prints it, the diag archive stores it.
pub(crate) fn report_json(report: &InfoReport) -> serde_json::Value {
    let fields: Vec<serde_json::Value> = report
        .fields
        .iter()
        .map(|field| {
            serde_json::json!({
                "key": field.key,
                "value": field.value,
                "source": field.source,
            })
        })
        .collect();
    let missing: Vec<serde_json::Value> = report
        .missing
        .iter()
        .map(|entry| serde_json::json!({"key": entry.key, "reason": entry.reason}))
        .collect();
    serde_json::json!({
        "model": report.model,
        "brand": report.brand,
        "name": report.name,
        "os_version": report.os_version,
        "api_version": report.api_version,
        "abi": report.abi,
        "build_type": report.build_type,
        "kernel": report.kernel,
        "arch": report.arch,
        "serial": report.serial,
        "cores": report.cores,
        "uptime": report.uptime,
        "uptime_s": report.uptime_s,
        "memory_total_kb": report.memory_total_kb,
        "memory_available_kb": report.memory_available_kb,
        "storage_total_kb": report.storage_total_kb,
        "storage_used_kb": report.storage_used_kb,
        "storage_available_kb": report.storage_available_kb,
        "fields": fields,
        "missing": missing,
        "count": report.fields.len(),
        "missing_count": report.missing.len(),
    })
}

/// `df -k /data` row: Filesystem 1K-blocks Used Available Use% Mounted on.
pub(crate) fn parse_df(text: &str) -> Option<(u64, u64, u64)> {
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        if parts[0] == "Filesystem" {
            continue;
        }
        let numbers: Vec<u64> = parts[1..4]
            .iter()
            .filter_map(|part| part.parse::<u64>().ok())
            .collect();
        if numbers.len() == 3 {
            return Some((numbers[0], numbers[1], numbers[2]));
        }
    }
    None
}

/// Parse the `up 5 days,  4:19` part of `uptime` into seconds.
pub(crate) fn parse_uptime_seconds(text: &str) -> Option<u64> {
    let up = text.split(" up ").nth(1)?;
    let up = up.split("user").next()?.trim_end_matches([',', ' ']);
    let tokens: Vec<&str> = up
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|token| !token.is_empty())
        .collect();
    let mut seconds = 0u64;
    let mut index = 0;
    while index < tokens.len() {
        if index + 1 < tokens.len() && tokens[index + 1].starts_with("day") {
            if let Ok(days) = tokens[index].parse::<u64>() {
                seconds = seconds.saturating_add(days.saturating_mul(86_400));
            }
            index += 2;
            continue;
        }
        if let Some((hours, minutes)) = tokens[index].split_once(':') {
            if let (Ok(h), Ok(m)) = (hours.parse::<u64>(), minutes.parse::<u64>()) {
                seconds = seconds.saturating_add(h * 3_600 + m * 60);
            }
        }
        index += 1;
    }
    (seconds > 0).then_some(seconds)
}
