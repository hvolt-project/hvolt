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
    /// hvolt's own argument problem (e.g. a pid with no per-process view, an empty `-s` name).
    Usage(String),
}

impl std::fmt::Display for InfoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InfoError::Transport(text)
            | InfoError::Remote(text)
            | InfoError::Permission(text)
            | InfoError::Usage(text) => f.write_str(text),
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

/// Which `hidumper` views the caller asked for. Every one is a read-only dump except `zip`,
/// which is the device's own documented export command and writes under `/data/log/hidumper`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SectionSet {
    pub services: bool,
    pub cpu: bool,
    pub memory: bool,
    pub network: bool,
    pub storage: bool,
    pub ipc: bool,
    /// `--cpufreq`: the actual frequency of each core, in kHz.
    pub cpufreq: bool,
    /// `-s <SA>`: one named system ability (the device's own `hidumper -s` slot).
    pub sa: Option<String>,
    /// `--mem-smaps <pid>`: one process's memory map, debug-version applications only.
    pub mem_smaps_pid: Option<u32>,
    /// `--zip`: ask the device to export the requested views into `/data/log/hidumper`.
    pub zip: bool,
    /// pid targeting for `--cpuusage/--mem/--net/--storage/--ipc` (`hidumper <view> <pid>`).
    pub pid: Option<u32>,
    /// `-lc`: list the system-information clusters (read-only).
    pub list_clusters: bool,
    /// `-c`: dump every system-information cluster.
    pub all_clusters: bool,
    /// `-c [labels…]`: dump only the named clusters (`hidumper -c base system`).
    pub cluster_labels: Vec<String>,
    /// `--prune`: the simplified memory dump (`hidumper --mem [pid] --prune`).
    pub prune: bool,
    /// `--mem-jsheap <pid>`: trigger GC / dump the JS heap of a debuggable application.
    pub mem_jsheap_pid: Option<u32>,
}

/// One `hidumper` invocation: the section name, the source string, and the exact argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SectionRequest {
    pub name: &'static str,
    pub source: String,
    pub argv: Vec<String>,
}

impl SectionSet {
    pub(crate) fn any(&self) -> bool {
        self.services
            || self.cpu
            || self.memory
            || self.network
            || self.storage
            || self.ipc
            || self.cpufreq
            || self.sa.is_some()
            || self.mem_smaps_pid.is_some()
            || self.zip
            || self.list_clusters
            || self.all_clusters
            || !self.cluster_labels.is_empty()
            || self.mem_jsheap_pid.is_some()
    }

    /// Validate the combinations the device documents before any hidumper call is made.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if let Some(sa) = &self.sa {
            if sa.trim().is_empty() {
                return Err(
                    "-s needs a system ability name (`hidumper -ls` lists them)".to_string()
                );
            }
        }
        if self.mem_smaps_pid == Some(0) {
            return Err("--mem-smaps needs a process id (it is a per-process view)".to_string());
        }
        if self.list_clusters && (self.all_clusters || !self.cluster_labels.is_empty()) {
            return Err("-lc lists the clusters and -c dumps them; ask one of the two".to_string());
        }
        if self.all_clusters && !self.cluster_labels.is_empty() {
            return Err(
                "--clusters dumps every cluster; --cluster names specific ones; ask one"
                    .to_string(),
            );
        }
        if self.prune && !self.memory {
            return Err("--prune simplifies --memory; ask --memory too".to_string());
        }
        if self.mem_jsheap_pid == Some(0) {
            return Err("--mem-jsheap needs a process id (it is a per-process view)".to_string());
        }
        if self.pid == Some(0) {
            return Err("--pid must be a process id greater than 0".to_string());
        }
        if self.pid.is_some()
            && !(self.cpu || self.memory || self.network || self.storage || self.ipc)
        {
            return Err(
                "--pid targets --cpu/--memory/--network/--storage/--ipc; ask one of them too"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// The requested sections in a fixed order, with the exact device argv. `--zip` is appended
    /// to each view (the device's own combination); with no view it becomes `hidumper --zip`.
    pub(crate) fn requested(&self) -> Vec<SectionRequest> {
        let mut rows: Vec<SectionRequest> = Vec::new();
        let pid_arg = self.pid.map(|pid| pid.to_string());
        let mut push = |name: &'static str, flag: &str, pid: bool, extra: &[String]| {
            let mut argv = vec!["hidumper".to_string(), flag.to_string()];
            if pid {
                if let Some(pid) = &pid_arg {
                    argv.push(pid.clone());
                }
            }
            argv.extend(extra.iter().cloned());
            if self.zip {
                argv.push("--zip".to_string());
            }
            let mut source = format!("hidumper {flag}");
            if pid {
                if let Some(pid) = &pid_arg {
                    source.push(' ');
                    source.push_str(pid);
                }
            }
            for arg in extra {
                source.push(' ');
                source.push_str(arg);
            }
            if self.zip {
                source.push_str(" --zip");
            }
            rows.push(SectionRequest { name, source, argv });
        };
        if self.services {
            push("services", "-ls", false, &[]);
        }
        if self.list_clusters {
            push("list-clusters", "-lc", false, &[]);
        }
        if self.all_clusters {
            push("clusters", "-c", false, &[]);
        }
        if !self.cluster_labels.is_empty() {
            push("clusters", "-c", false, &self.cluster_labels);
        }
        if self.cpu {
            push("cpu", "--cpuusage", true, &[]);
        }
        if self.memory {
            let extra: Vec<String> = if self.prune {
                vec!["--prune".to_string()]
            } else {
                Vec::new()
            };
            push("memory", "--mem", true, &extra);
        }
        if self.network {
            push("network", "--net", true, &[]);
        }
        if self.storage {
            push("storage", "--storage", true, &[]);
        }
        if self.ipc {
            let mut ipc_extra: Vec<String> = Vec::new();
            match &pid_arg {
                Some(pid) => ipc_extra.push(pid.clone()),
                None => ipc_extra.push("-a".to_string()),
            }
            ipc_extra.push("--stat".to_string());
            push("ipc", "--ipc", false, &ipc_extra);
        }
        if self.cpufreq {
            push("cpufreq", "--cpufreq", false, &[]);
        }
        if let Some(sa) = &self.sa {
            let mut argv = vec![
                "hidumper".to_string(),
                "-s".to_string(),
                sa.trim().to_string(),
            ];
            if self.zip {
                argv.push("--zip".to_string());
            }
            rows.push(SectionRequest {
                name: "sa",
                source: format!(
                    "hidumper -s {}{}",
                    sa.trim(),
                    if self.zip { " --zip" } else { "" }
                ),
                argv,
            });
        }
        if let Some(pid) = self.mem_jsheap_pid {
            let mut argv = vec![
                "hidumper".to_string(),
                "--mem-jsheap".to_string(),
                pid.to_string(),
            ];
            if self.zip {
                argv.push("--zip".to_string());
            }
            rows.push(SectionRequest {
                name: "mem-jsheap",
                source: format!(
                    "hidumper --mem-jsheap {pid}{}",
                    if self.zip { " --zip" } else { "" }
                ),
                argv,
            });
        }
        if let Some(pid) = self.mem_smaps_pid {
            let mut argv = vec![
                "hidumper".to_string(),
                "--mem-smaps".to_string(),
                pid.to_string(),
            ];
            if self.zip {
                argv.push("--zip".to_string());
            }
            rows.push(SectionRequest {
                name: "mem-smaps",
                source: format!(
                    "hidumper --mem-smaps {pid}{}",
                    if self.zip { " --zip" } else { "" }
                ),
                argv,
            });
        }
        if self.zip && rows.is_empty() {
            rows.push(SectionRequest {
                name: "zip",
                source: "hidumper --zip".to_string(),
                argv: vec!["hidumper".to_string(), "--zip".to_string()],
            });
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
    set: &SectionSet,
    idle: Duration,
) -> Result<Vec<InfoSection>, InfoError> {
    set.validate().map_err(InfoError::Usage)?;
    let mut sections = Vec::new();
    for request in set.requested() {
        let owned = request.argv;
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
        // `--mem-jsheap` triggers GC and writes a heap snapshot on the device; say so on the
        // section instead of letting a local reader believe it was a pure read.
        let warning = if set.mem_jsheap_pid.is_some() && request.name == "mem-jsheap" && !missing {
            Some(
                "device-side action: --mem-jsheap may trigger GC and writes a heap snapshot under /data/log"
                    .to_string(),
            )
        } else if set.zip && !missing {
            let path = zip_result_path(&text);
            Some(match path {
                Some(path) => {
                    format!("device wrote the exported trace under /data/log/hidumper: {path}")
                }
                None => "device wrote the exported trace under /data/log/hidumper".to_string(),
            })
        } else {
            warning
        };
        sections.push(InfoSection {
            name: request.name.to_string(),
            source: request.source,
            argv: owned,
            bytes: text.len() as u64,
            raw: text,
            missing,
            warning,
        });
    }
    Ok(sections)
}

/// `hidumper --zip` answers `100%,[-],The result is:/data/log/hidumper/<ts>.zip`.
pub(crate) fn zip_result_path(text: &str) -> Option<String> {
    text.split("The result is:")
        .nth(1)
        .map(|rest| rest.trim().to_string())
        .filter(|path| !path.is_empty())
}

/// Fold the machine-readable readings out of the requested `hidumper` sections into the report's
/// `fields`, each naming the command that produced it. A section that a ROM formats differently
/// simply yields no field: the raw text stays in the section, nothing is invented.
pub(crate) fn apply_semantics(report: &mut InfoReport, sections: &[InfoSection]) {
    for section in sections {
        if section.missing {
            continue;
        }
        match section.name.as_str() {
            "services" => {
                if let Some(count) = parse_sa_count(&section.raw) {
                    push_field(report, "sa_count", &count.to_string(), &section.source);
                }
            }
            "cpu" => apply_cpu_usage(report, section),
            "memory" => apply_memory_view(report, section),
            "cpufreq" => apply_cpufreq(report, section),
            "mem-smaps" => apply_mem_smaps(report, section),
            "zip" => {
                if let Some(path) = zip_result_path(&section.raw) {
                    push_field(report, "zip_path", &path, &section.source);
                }
            }
            _ => {}
        }
    }
}

/// `hidumper -ls`: count the service names under the `System ability list:` header.
pub(crate) fn parse_sa_count(text: &str) -> Option<usize> {
    let mut lines = text.lines();
    lines.find(|line| line.contains("System ability list"))?;
    let count = lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.split_whitespace().count())
        .sum();
    (count > 0).then_some(count)
}

fn apply_cpu_usage(report: &mut InfoReport, section: &InfoSection) {
    for line in section.raw.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Load average:") {
            let loads: Vec<&str> = rest
                .split(';')
                .next()
                .unwrap_or("")
                .split('/')
                .map(str::trim)
                .collect();
            for (key, value) in ["load1", "load5", "load15"].iter().zip(loads) {
                if value.parse::<f64>().is_ok() {
                    push_field(report, key, value, &section.source);
                }
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("Total:") else {
            continue;
        };
        for part in rest.split(';') {
            // The first number follows the `Total:` label itself; the rest are `name: value`.
            let (name, value) = match part.split_once(':') {
                Some(pair) => pair,
                None => ("Total", part),
            };
            let key = match name.trim() {
                "Total" => "cpu_total_pct",
                "User Space" => "cpu_user_pct",
                "Kernel Space" => "cpu_kernel_pct",
                "iowait" => "cpu_iowait_pct",
                "irq" => "cpu_irq_pct",
                "idle" => "cpu_idle_pct",
                _ => continue,
            };
            let value = value.trim().trim_end_matches('%').trim();
            if value.parse::<f64>().is_ok() {
                push_field(report, key, value, &section.source);
            }
        }
    }
}

fn apply_memory_view(report: &mut InfoReport, section: &InfoSection) {
    for line in section.raw.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Total RAM:") {
            if let Some(kb) = first_number_before_kb(rest) {
                push_field(report, "mem_ram_total_kb", &kb.to_string(), &section.source);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Free RAM:") {
            if let Some(kb) = first_number_before_kb(rest) {
                push_field(report, "mem_ram_free_kb", &kb.to_string(), &section.source);
            }
            if let Some(inner) = rest.split('(').nth(1) {
                if let Some(cached) = inner
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    push_field(
                        report,
                        "mem_ram_cached_kb",
                        &cached.to_string(),
                        &section.source,
                    );
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Used RAM:") {
            if let Some(kb) = first_number_before_kb(rest) {
                push_field(report, "mem_ram_used_kb", &kb.to_string(), &section.source);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Lost RAM:") {
            if let Some(kb) = first_number_before_kb(rest) {
                push_field(report, "mem_ram_lost_kb", &kb.to_string(), &section.source);
            }
            continue;
        }
        // `hidumper --mem <pid>` prints one `Total <Pss> <SharedClean> …` row: the first number
        // after the row label is the process's total PSS in kB.
        if line.starts_with("Total ") && !line.contains("Pss") {
            let mut parts = line.split_whitespace();
            let _ = parts.next();
            if let Some(pss) = parts.next().and_then(|value| value.parse::<u64>().ok()) {
                push_field(report, "mem_proc_pss_kb", &pss.to_string(), &section.source);
            }
        }
    }
}

/// The first number in a value string, before its `kB` unit.
fn first_number_before_kb(text: &str) -> Option<u64> {
    text.split_whitespace()
        .next()
        .and_then(|value| value.parse::<u64>().ok())
}

pub(crate) struct CoreFreq {
    pub core: u64,
    pub cur_khz: Option<u64>,
    pub max_khz: Option<u64>,
}

/// `hidumper --cpufreq`: `cmd is: cat /sys/.../cpuN/cpufreq/cpuinfo_<cur|max>_freq` followed by
/// the value on its own line. Core ids and both readings are kept; anything else is ignored.
pub(crate) fn parse_cpufreq(text: &str) -> Vec<CoreFreq> {
    let mut cores: std::collections::BTreeMap<u64, CoreFreq> = Default::default();
    let mut pending: Option<(u64, bool)> = None; // (core, is_cur)
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("cmd is:") {
            pending = parse_cpufreq_path(rest.trim());
            continue;
        }
        if let (Some((core, is_cur)), true) = (pending, !line.is_empty()) {
            if let Ok(khz) = line.parse::<u64>() {
                let row = cores.entry(core).or_insert(CoreFreq {
                    core,
                    cur_khz: None,
                    max_khz: None,
                });
                if is_cur {
                    row.cur_khz = Some(khz);
                } else {
                    row.max_khz = Some(khz);
                }
                pending = None;
            }
        }
    }
    cores.into_values().collect()
}

fn parse_cpufreq_path(path: &str) -> Option<(u64, bool)> {
    // `/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_cur_freq`: the id is the `cpu<N>` component
    // (the earlier `system/cpu` component has no digits and must not be read as core 0).
    let core = path.split('/').find_map(|component| {
        let rest = component.strip_prefix("cpu")?;
        if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        rest.parse::<u64>().ok()
    })?;
    let is_cur = path.ends_with("cpuinfo_cur_freq");
    let is_max = path.ends_with("cpuinfo_max_freq");
    (is_cur || is_max).then_some((core, is_cur))
}

fn apply_cpufreq(report: &mut InfoReport, section: &InfoSection) {
    let cores = parse_cpufreq(&section.raw);
    if cores.is_empty() {
        return;
    }
    push_field(
        report,
        "cpufreq_cores",
        &cores.len().to_string(),
        &section.source,
    );
    for core in cores.iter().take(128) {
        if let Some(cur) = core.cur_khz {
            push_field(
                report,
                &format!("cpufreq_core{}_cur_khz", core.core),
                &cur.to_string(),
                &section.source,
            );
        }
        if let Some(max) = core.max_khz {
            push_field(
                report,
                &format!("cpufreq_core{}_max_khz", core.core),
                &max.to_string(),
                &section.source,
            );
        }
    }
}

fn apply_mem_smaps(report: &mut InfoReport, section: &InfoSection) {
    let (rows, rss, pss) = parse_mem_smaps(&section.raw);
    if rows == 0 {
        return;
    }
    push_field(report, "mem_smaps_rows", &rows.to_string(), &section.source);
    push_field(
        report,
        "mem_smaps_rss_kb",
        &rss.to_string(),
        &section.source,
    );
    push_field(
        report,
        "mem_smaps_pss_kb",
        &pss.to_string(),
        &section.source,
    );
}

/// `hidumper --mem-smaps <pid>` rows are `Size Rss Pss …` per memory segment; the aggregate is
/// the row count plus the Rss/Pss totals. Header prose and the trailing notes are skipped.
pub(crate) fn parse_mem_smaps(text: &str) -> (usize, u64, u64) {
    let mut rows = 0usize;
    let mut rss = 0u64;
    let mut pss = 0u64;
    for line in text.lines() {
        let line = line.trim();
        let mut parts = line.split_whitespace();
        let Some(size) = parts.next() else { continue };
        if size.parse::<u64>().is_err() {
            continue;
        }
        let Some(row_rss) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let Some(row_pss) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        rows += 1;
        rss = rss.saturating_add(row_rss);
        pss = pss.saturating_add(row_pss);
    }
    (rows, rss, pss)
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
