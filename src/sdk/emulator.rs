//! emulator: drive the official HarmonyOS Emulator CLI.
//!
//! Command surface measured from `Emulator -help` (26.0.0.200, mac arm64):
//! -create/-delete/-imageList/-install/-uninstall/-list/-start/-stop,
//! plus -instance scenario controls (shake/battery/gps/screenshot).
//! hvolt passes through what matters for headless workflows; the GUI stays
//! the IDE's job.

use crate::support::platform;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long `emulator start` waits for the official CLI to report running before
/// killing the child. The old implementation waited for the process to exit, which
/// never happens for a GUI emulator and hung for 245 s on an unaccepted license.
const START_TIMEOUT: Duration = Duration::from_secs(120);
const START_POLL: Duration = Duration::from_millis(500);

/// Locate the Emulator binary: DevEco installs (mac/win), then PATH.
pub fn find_emulator_bin(env: Option<&crate::sdk::manage::SdkEnv>) -> Option<PathBuf> {
    if let Some(e) = env {
        if let Some(ref emu) = e.emulator {
            if emu.exists() {
                return Some(emu.clone());
            }
        }
    }
    let cands: Vec<PathBuf> = if platform::is_windows() {
        [
            "C:\\Program Files\\Huawei\\DevEco Studio\\tools\\emulator\\Emulator.exe",
            "C:\\Program Files\\Huawei\\DevEco-Studio\\tools\\emulator\\Emulator.exe",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    } else if crate::support::platform::is_macos() {
        vec![
            PathBuf::from("/Applications/DevEco-Studio.app/Contents/tools/emulator/Emulator"),
            PathBuf::from("/Applications/DevEco Studio.app/Contents/tools/emulator/Emulator"),
        ]
    } else {
        vec![] // Linux: no emulator binary ships with DevEco there
    };
    cands
        .into_iter()
        .find(|p| p.exists())
        .or_else(|| platform::on_path("Emulator").or_else(|| platform::on_path("emulator")))
}

/// The typed command set (mirrors the verified CLI surface).
pub enum EmuCmd {
    List {
        details: bool,
    },
    Start {
        name: String,
        no_window: bool,
    },
    Stop {
        name: String,
    },
    Create {
        name: String,
        device_type: String,
        os_version: Option<String>,
        memory: Option<u32>,
    },
    Delete {
        name: String,
        force: bool,
    },
    Images {
        downloaded_only: bool,
    },
    ImageInstall {
        device_type: String,
        os_version: String,
        force: bool,
    },
    AcceptLicense,
}

/// Assemble the argv for an emulator action (pure; unit-tested).
/// Returns args AFTER the binary path.
pub(crate) fn emu_args(action: &EmuCmd) -> Vec<String> {
    match action {
        EmuCmd::List { details } => {
            let mut a = vec!["-list".into()];
            if *details {
                a.push("-details".into());
            }
            a
        }
        EmuCmd::Start { name, no_window } => {
            let mut a = vec!["-start".into(), name.clone()];
            if *no_window {
                a.push("-noWindow".into());
            }
            a
        }
        EmuCmd::Stop { name } => vec!["-stop".into(), name.clone()],
        EmuCmd::Create {
            name,
            device_type,
            os_version,
            memory,
        } => {
            let mut a = vec![
                "-create".into(),
                name.clone(),
                "-deviceType".into(),
                device_type.clone(),
            ];
            if let Some(v) = os_version {
                a.extend(vec!["-osVersion".into(), v.clone()]);
            }
            if let Some(m) = memory {
                a.extend(vec!["-memory".into(), m.to_string()]);
            }
            a
        }
        EmuCmd::Delete { name, force } => {
            let mut a = vec!["-delete".into(), name.clone()];
            if *force {
                a.push("-force".into());
            }
            a
        }
        EmuCmd::Images { downloaded_only } => {
            let mut a = vec!["-imageList".into()];
            if *downloaded_only {
                a.extend(vec!["-downloaded".into(), "true".into()]);
            }
            a
        }
        EmuCmd::ImageInstall {
            device_type,
            os_version,
            force,
        } => {
            let mut a = vec![
                "-install".into(),
                "-deviceType".into(),
                device_type.clone(),
                "-osVersion".into(),
                os_version.clone(),
            ];
            if *force {
                a.push("-force".into());
            }
            a
        }
        EmuCmd::AcceptLicense => vec!["-license".into(), "accept".into()],
    }
}

/// Official failure collocations observed from the real CLI (create/
/// delete/start/stop/install + "cannot be empty"). License prose mentions
/// "fail" in legal sentences — collocation keeps it out of the net.
pub(crate) fn official_failure(text: &str) -> bool {
    let t = text.to_lowercase();
    if t.contains("stop emulator") && t.contains("failed") {
        // The official CLI prints `Stop emulator  "Pura 90"  failed, emulator is not
        // exists.` and exits 0; the old `"stop fail"` collocation has words between
        // the verb and `failed`, so it was swallowed as success.
        return true;
    }
    [
        "create fail",
        "delete fail",
        "start fail",
        "stop fail",
        "install fail",
        "uninstall fail",
        "cannot be empty",
        "image is not found",
        "no such image",
    ]
    .iter()
    .any(|p| t.contains(p))
}

/// `-license` with stdin closed is the read-only licence probe. The official CLI
/// asks `Do you want to continue?` and then prints `License check aborted by user.`
/// when no answer is available; both are proof that the licence is not accepted yet.
fn license_unaccepted(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    t.contains("need to be reviewed")
        || t.contains("license check aborted")
        || t.contains("aborted by user")
}

fn precheck_license(bin: &Path) -> Result<(), String> {
    let out = Command::new(bin)
        .arg("-license")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("emulator license precheck: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if license_unaccepted(&text) {
        return Err(
            "emulator license is not accepted: run `hvolt emulator license` first, then retry"
                .into(),
        );
    }
    if !out.status.success() {
        return Err(format!(
            "emulator license precheck failed (exit {}): {}",
            out.status.code().unwrap_or(-1),
            text.trim()
        ));
    }
    Ok(())
}

/// Parse `-list -details` JSON for one instance. `None` means the instance was
/// absent or the payload was not the official JSON (caller keeps polling).
fn instance_is_running(raw: &str, name: &str) -> Option<bool> {
    let value: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    value
        .as_array()?
        .iter()
        .find(|item| item["name"].as_str() == Some(name))
        .map(|item| item["isRunning"].as_bool().unwrap_or(false))
}

fn list_details(bin: &Path) -> Result<String, String> {
    let out = Command::new(bin)
        .args(["-list", "-details"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("emulator list: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "emulator list exited {}",
            out.status.code().unwrap_or(-1)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn terminate_child(child: &mut Child) -> Result<(), String> {
    child
        .kill()
        .map_err(|e| format!("emulator start cleanup: {e}"))?;
    child
        .wait()
        .map_err(|e| format!("emulator start cleanup wait: {e}"))?;
    Ok(())
}

fn start_emulator_with(
    bin: &Path,
    name: &str,
    no_window: bool,
    timeout: Duration,
    poll: Duration,
) -> Result<(), String> {
    precheck_license(bin)?;
    let mut args = vec!["-start".to_string(), name.to_string()];
    if no_window {
        args.push("-noWindow".to_string());
    }
    let mut child = Command::new(bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("emulator start: {e}"))?;
    let deadline = Instant::now() + timeout;
    let mut last_list_error = None::<String>;
    loop {
        match list_details(bin) {
            Ok(raw) => {
                if instance_is_running(&raw, name) == Some(true) {
                    println!("✓ started {name}");
                    // Do not wait: the emulator is a long-lived process and the
                    // caller should return as soon as the instance reports running.
                    return Ok(());
                }
            }
            Err(e) => last_list_error = Some(e),
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(format!(
                    "emulator start exited ({}) before reporting running",
                    status
                ));
            }
            Ok(None) => {}
            Err(e) => return Err(format!("emulator start wait: {e}")),
        }
        if Instant::now() >= deadline {
            let cleanup = terminate_child(&mut child);
            let detail = last_list_error
                .as_deref()
                .map(|e| format!("; last list error: {e}"))
                .unwrap_or_default();
            let suffix = cleanup.err().map(|e| format!("; {e}")).unwrap_or_default();
            return Err(format!(
                "emulator start did not report running within {}s{}{}",
                timeout.as_secs(),
                detail,
                suffix
            ));
        }
        std::thread::sleep(poll);
    }
}

/// Exact process match for cleanup: the argv must be the Emulator binary followed
/// immediately by `-start <name>`; another instance whose name starts with `name`
/// (`Pura 90 Pro`) is rejected because the token after the name is neither end nor
/// an option (`-…`).
fn is_exact_emulator_start_command(command: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let command = command.trim();
    let Some(at) = command.find("-start") else {
        return false;
    };
    let before = command[..at].trim_end();
    if before != "Emulator" && !before.ends_with("/Emulator") {
        return false;
    }
    let after = &command[at + "-start".len()..];
    let Some(after) = after.strip_prefix(' ') else {
        return false;
    };
    let Some(rest) = after.strip_prefix(name) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with(' ') && (rest.trim().is_empty() || rest.trim_start().starts_with('-'))
}

#[cfg(unix)]
fn process_entries() -> Result<Vec<(u32, String)>, String> {
    let out = Command::new("ps")
        .args(["-axo", "pid=,command="])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("process list: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "process list exited {}",
            out.status.code().unwrap_or(-1)
        ));
    }
    let mut entries = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.trim().splitn(2, char::is_whitespace);
        let Some(pid) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
            continue;
        };
        let Some(command) = parts.next() else {
            continue;
        };
        entries.push((pid, command.trim().to_string()));
    }
    Ok(entries)
}

#[cfg(not(unix))]
fn process_entries() -> Result<Vec<(u32, String)>, String> {
    Ok(Vec::new())
}

fn kill_pid(pid: u32) -> Result<(), String> {
    let status = Command::new("kill")
        .arg(pid.to_string())
        .status()
        .map_err(|e| format!("kill {pid}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("kill {pid} exited {}", status.code().unwrap_or(-1)))
    }
}

fn cleanup_exact_start_process(name: &str) -> Result<bool, String> {
    let entries = process_entries()?;
    let mut killed = false;
    for (pid, command) in entries {
        if is_exact_emulator_start_command(&command, name) {
            kill_pid(pid)?;
            killed = true;
        }
    }
    Ok(killed)
}

fn stop_emulator(bin: &Path, name: &str) -> Result<(), String> {
    let out = Command::new(bin)
        .args(["-stop", name])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("emulator stop: {e}"))?;
    let so = String::from_utf8_lossy(&out.stdout);
    let se = String::from_utf8_lossy(&out.stderr);
    print!("{so}{se}");
    let failed = official_failure(&format!("{so}{se}"));
    let listed = list_details(bin)
        .ok()
        .and_then(|raw| instance_is_running(&raw, name));
    let stopped = listed == Some(false);
    let mut cleaned = false;
    if failed || stopped {
        cleaned = cleanup_exact_start_process(name)?;
    }
    if failed {
        return Err(format!(
            "emulator stop failed: {}",
            format!("{so}{se}").trim()
        ));
    }
    if cleaned {
        return Err(format!(
            "emulator stop reported success but the exact `-start {name}` process survived; cleaned it"
        ));
    }
    if !out.status.success() {
        return Err(format!(
            "emulator stop exited {}",
            out.status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

pub fn run(action: &EmuCmd) -> Result<(), String> {
    let bin = find_emulator_bin(None)
        .ok_or("Emulator not found — it ships with DevEco Studio (Windows/macOS); Linux has no official emulator binary")?;
    match action {
        EmuCmd::Start { name, no_window } => {
            start_emulator_with(&bin, name, *no_window, START_TIMEOUT, START_POLL)
        }
        EmuCmd::Stop { name } => stop_emulator(&bin, name),
        _ => run_once(&bin, action),
    }
}

fn run_once(bin: &Path, action: &EmuCmd) -> Result<(), String> {
    let args = emu_args(action);
    let out = Command::new(bin)
        .args(&args)
        .output()
        .map_err(|e| format!("emulator: {e}"))?;
    let so = String::from_utf8_lossy(&out.stdout);
    let se = String::from_utf8_lossy(&out.stderr);
    // images list: the official CLI answers raw JSON — render a table and
    // show the exact quoted download command
    if matches!(action, EmuCmd::List { details: true }) {
        if let Some(table) = render_instances(&so) {
            print!("{}", table);
            return if out.status.success() {
                Ok(())
            } else {
                Err("emulator exit".into())
            };
        }
    }
    if matches!(action, EmuCmd::Images { .. }) {
        if let Some(table) = render_images(&so) {
            print!("{}", table);
            return if out.status.success() {
                Ok(())
            } else {
                Err("emulator exit".into())
            };
        }
    }
    print!("{}{}", so, se);
    // The official CLI returns 0 even on "Device create fail." (measured), but
    // a blanket "fail" substring is wrong: the license agreement text contains
    // "failure to fulfill obligations" and accepting it succeeds. Match only the
    // verb+fail collocations the tool actually emits.
    let mutating = !matches!(action, EmuCmd::List { .. } | EmuCmd::Images { .. });
    if mutating && official_failure(&format!("{}{}", so, se)) {
        return Err(
            "emulator reported failure (official exit code is unreliable — see output above)"
                .into(),
        );
    }
    if !out.status.success() {
        if so.contains("agreement") || se.contains("agreement") {
            println!("→ first run needs the agreement: hvolt emulator license");
        }
        return Err(format!("emulator exit {}", out.status.code().unwrap_or(-1)));
    }
    Ok(())
}

/// -list -details answers a wide JSON per instance — render the columns a
/// an operator actually scans.
pub(crate) fn render_instances(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let arr = v.as_array()?;
    // column widths adapt to content (a 27-char osVersion
    // overflowed the fixed {:<22} and desynced the table)
    let rows: Vec<(String, String, String, String, String, String)> = arr
        .iter()
        .map(|it| {
            (
                it["name"].as_str().unwrap_or("?").to_string(),
                it["deviceType"].as_str().unwrap_or("?").to_string(),
                it["os.osVersion"].as_str().unwrap_or("?").to_string(),
                it["hw.ramSize"].as_str().unwrap_or("?").to_string(),
                it["hw.cpu.ncore"].as_str().unwrap_or("?").to_string(),
                if it["isRunning"].as_bool().unwrap_or(false) {
                    "● running".into()
                } else {
                    "  stopped".into()
                },
            )
        })
        .collect();
    let wn = rows.iter().map(|r| r.0.len()).max().unwrap_or(4).max(4) + 2;
    let wt = rows.iter().map(|r| r.1.len()).max().unwrap_or(4).max(4) + 2;
    let wo = rows.iter().map(|r| r.2.len()).max().unwrap_or(9).max(9) + 2;
    let mut out = String::from("Instances:\n");
    out.push_str(&format!(
        "  {:<wn$} {:<wt$} {:<wo$} {:>4} {:>4}  {}\n",
        "name", "type", "osVersion", "ram", "cpu", "state"
    ));
    for r in &rows {
        out.push_str(&format!(
            "  {:<wn$} {:<wt$} {:<wo$} {:>4} {:>4}  {}\n",
            r.0, r.1, r.2, r.3, r.4, r.5
        ));
    }
    Some(out)
}

/// Format the official -imageList JSON into "osVersion  deviceType  state"
/// rows + a copy-pasteable download example. None when the payload is not
/// the expected JSON (the raw payload is passed through unchanged).
pub(crate) fn render_images(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let arr = v.as_array()?;
    let mut rows = String::new();
    let mut first_dl: Option<String> = None;
    for it in arr {
        let osv = it["osVersion"].as_str()?;
        let dt = it["deviceType"].as_str().unwrap_or("?");
        let dl = it["downloaded"].as_str() == Some("true");
        let rel = it["releaseType"].as_str().unwrap_or("");
        rows.push_str(&format!(
            "  {:<22} {:<16} {}  {}\n",
            osv,
            dt,
            if dl { "✓ downloaded" } else { "  available" },
            rel
        ));
        if !dl && first_dl.is_none() {
            first_dl = Some(osv.to_string());
        }
    }
    let mut out = format!("System images:\n{}\n", rows);
    if let Some(v) = first_dl {
        out.push_str(&format!(
            "download: hvolt emulator images download \"{}\"\n",
            v
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_create_full_and_minimal() {
        let a = emu_args(&EmuCmd::Create {
            name: "dev1".into(),
            device_type: "phone".into(),
            os_version: Some("HarmonyOS-26.0.0".into()),
            memory: Some(4096),
        });
        assert_eq!(
            a,
            vec![
                "-create",
                "dev1",
                "-deviceType",
                "phone",
                "-osVersion",
                "HarmonyOS-26.0.0",
                "-memory",
                "4096"
            ]
        );
        let a = emu_args(&EmuCmd::Create {
            name: "d".into(),
            device_type: "tablet".into(),
            os_version: None,
            memory: None,
        });
        assert_eq!(a, vec!["-create", "d", "-deviceType", "tablet"]);
    }

    #[test]
    fn argv_start_stop_delete() {
        assert_eq!(
            emu_args(&EmuCmd::Start {
                name: "e1".into(),
                no_window: true
            }),
            vec!["-start", "e1", "-noWindow"]
        );
        assert_eq!(
            emu_args(&EmuCmd::Start {
                name: "e1".into(),
                no_window: false
            }),
            vec!["-start", "e1"]
        );
        assert_eq!(
            emu_args(&EmuCmd::Stop { name: "e1".into() }),
            vec!["-stop", "e1"]
        );
        assert_eq!(
            emu_args(&EmuCmd::Delete {
                name: "e1".into(),
                force: true
            }),
            vec!["-delete", "e1", "-force"]
        );
    }

    #[test]
    fn argv_images_and_license() {
        assert_eq!(
            emu_args(&EmuCmd::Images {
                downloaded_only: true
            }),
            vec!["-imageList", "-downloaded", "true"]
        );
        assert_eq!(
            emu_args(&EmuCmd::ImageInstall {
                device_type: "phone".into(),
                os_version: "v".into(),
                force: false
            }),
            vec!["-install", "-deviceType", "phone", "-osVersion", "v"]
        );
        assert_eq!(emu_args(&EmuCmd::AcceptLicense), vec!["-license", "accept"]);
    }

    #[test]
    fn failure_collocation_no_license_false_positive() {
        assert!(official_failure("Device create fail."));
        assert!(official_failure(
            "The virtual device version cannot be empty."
        ));
        // license prose (measured 9 "fail" occurrences) must not trip it
        assert!(!official_failure(
            "failure to fulfill obligations may cause negotiation fails"
        ));
        assert!(!official_failure(
            "Failed to create config directory is mentioned in section 4"
        ));
        // ^ a standalone "failed" without the verb collocation is not matched
    }

    #[test]
    fn instances_details_table_renders_or_falls_back() {
        let raw = r#"[{"name":"Pura 90","deviceType":"phone","os.osVersion":"HarmonyOS 6.1.1(24)","hw.ramSize":"8192","hw.cpu.ncore":"4","isRunning":true}]"#;
        let t = render_instances(raw).unwrap();
        assert!(
            t.contains("Pura 90") && t.contains("● running") && t.contains("6.1.1"),
            "{}",
            t
        );
        assert!(render_instances("plain text list").is_none());
    }

    #[test]
    fn images_table_renders_and_flags_quotes() {
        let raw = r#"[{"osVersion":"HarmonyOS 6.1.1(24)","deviceType":"2in1","downloaded":"false","releaseType":"Release"},{"osVersion":"HarmonyOS 5.0.0(12)","deviceType":"phone","downloaded":"true","releaseType":"Release"}]"#;
        let t = render_images(raw).unwrap();
        assert!(t.contains("HarmonyOS 6.1.1(24)"), "{}", t);
        assert!(t.contains("✓ downloaded"));
        assert!(t.contains("available"));
        // the suggested command MUST quote the spaced version string
        assert!(t.contains(r#"download "HarmonyOS 6.1.1(24)""#), "{}", t);
        // non-JSON stays None (raw passthrough)
        assert!(render_images("not json").is_none());
    }

    #[test]
    fn discovery_returns_existing_paths_only() {
        // with DevEco installed here it must find the binary; without it,
        // None — never a fabricated path
        if let Some(p) = find_emulator_bin(None) {
            assert!(p.exists(), "discovery must only return existing files");
        }
    }
    #[test]
    fn license_probe_detects_unaccepted_and_accepts_clean_text() {
        assert!(license_unaccepted(
            "There are 2 license agreements that need to be reviewed."
        ));
        assert!(license_unaccepted(
            "Do you want to continue? (y/N): License check aborted by user."
        ));
        assert!(!license_unaccepted("license accepted"));
        assert!(!license_unaccepted("HarmonyOS Emulator :26.0.0.200"));
    }

    #[test]
    fn instance_state_is_exact_name_only() {
        let raw =
            r#"[{"name":"Pura 90","isRunning":true},{"name":"Pura 90 Pro","isRunning":true}]"#;
        assert_eq!(instance_is_running(raw, "Pura 90"), Some(true));
        assert_eq!(instance_is_running(raw, "Pura 90 Pro"), Some(true));
        assert_eq!(instance_is_running(raw, "Pura 9"), None);
        assert_eq!(instance_is_running("not json", "Pura 90"), None);
        let stopped = r#"[{"name":"Pura 90","isRunning":false}]"#;
        assert_eq!(instance_is_running(stopped, "Pura 90"), Some(false));
    }

    #[test]
    fn stop_emulator_failure_text_is_a_failure() {
        assert!(official_failure(
            "Stop emulator  \"Pura 90\"  failed, emulator is not exists."
        ));
        assert!(official_failure("stop emulator failed"));
        assert!(!official_failure("Stop emulator  \"Pura 90\"  succeeded."));
    }

    #[test]
    fn process_match_is_exact_instance_and_binary() {
        let mac = "/Applications/DevEco Studio.app/Contents/tools/emulator/Emulator -start Pura 90 -noWindow";
        assert!(is_exact_emulator_start_command(mac, "Pura 90"));
        assert!(is_exact_emulator_start_command(
            "/Applications/DevEco-Studio.app/Contents/tools/emulator/Emulator -start Pura 90",
            "Pura 90"
        ));
        assert!(!is_exact_emulator_start_command(mac, "Pura 9"));
        assert!(!is_exact_emulator_start_command(mac, "Pura 90 Pro"));
        // Another instance whose name begins with the target must not match.
        let other = "/Applications/DevEco Studio.app/Contents/tools/emulator/Emulator -start Pura 90 Pro -noWindow";
        assert!(!is_exact_emulator_start_command(other, "Pura 90"));
        // Not the emulator binary.
        assert!(!is_exact_emulator_start_command(
            "/usr/bin/foo -start Pura 90",
            "Pura 90"
        ));
        // Prefix of an instance name must not match.
        assert!(!is_exact_emulator_start_command(
            "/Applications/DevEco Studio.app/Contents/tools/emulator/Emulator -start Pura 90X",
            "Pura 90"
        ));
    }

    #[cfg(unix)]
    fn fake_emulator(running: bool, unaccepted_license: bool) -> (PathBuf, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("emulator-fake-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("started.pid");
        let license = if unaccepted_license {
            "echo 'There are 2 license agreements that need to be reviewed.'; echo 'Do you want to continue? (y/N): License check aborted by user.';"
        } else {
            "echo 'license accepted';"
        };
        let yes_json = r#"echo '[{"name":"Pura 90","deviceType":"phone","os.osVersion":"x","hw.ramSize":"4096","hw.cpu.ncore":"4","isRunning":true}]'"#;
        let no_json = r#"echo '[{"name":"Pura 90","deviceType":"phone","os.osVersion":"x","hw.ramSize":"4096","hw.cpu.ncore":"4","isRunning":false}]'"#;
        let list = if running {
            format!(
                "if [ -f '{}' ]; then {yes_json}; else {no_json}; fi",
                pidfile.display()
            )
        } else {
            no_json.to_string()
        };
        let script = format!(
            r#"#!/bin/sh
case "$1" in
  -license)
    {license}
    ;;
  -list)
    {list}
    ;;
  -start)
    echo $$ > '{pidfile}'
    exec sleep 30
    ;;
  -stop)
    echo 'Stop emulator  "Pura 90"  failed, emulator is not exists.'
    ;;
esac
"#,
            license = license,
            list = list,
            pidfile = pidfile.display()
        );
        let bin = dir.join("Emulator");
        std::fs::write(&bin, script).unwrap();
        let mut perms = std::fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).unwrap();
        (bin, pidfile, dir)
    }

    #[cfg(unix)]
    fn pid_alive(pid: &str) -> bool {
        Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    #[test]
    fn start_returns_quickly_when_license_is_unaccepted_without_spawning() {
        let (bin, pidfile, dir) = fake_emulator(false, true);
        let result = start_emulator_with(
            &bin,
            "Pura 90",
            true,
            Duration::from_secs(2),
            Duration::from_millis(20),
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("hvolt emulator license"));
        assert!(
            !pidfile.exists(),
            "start must not spawn before license precheck"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn start_returns_running_without_waiting_for_emulator_exit() {
        let (bin, pidfile, dir) = fake_emulator(true, false);
        let result = start_emulator_with(
            &bin,
            "Pura 90",
            true,
            Duration::from_secs(3),
            Duration::from_millis(20),
        );
        assert!(result.is_ok(), "unexpected: {result:?}");
        assert!(pidfile.exists());
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        let _ = Command::new("kill").args(["-9", pid.trim()]).status();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn start_timeout_cleans_child_and_returns_error() {
        let (bin, pidfile, dir) = fake_emulator(false, false);
        let started = Instant::now();
        let result = start_emulator_with(
            &bin,
            "Pura 90",
            true,
            Duration::from_millis(250),
            Duration::from_millis(20),
        );
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        assert!(!pid_alive(pid.trim()), "timed-out child must be killed");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn stop_failure_text_returns_error() {
        let (bin, _pidfile, dir) = fake_emulator(false, false);
        let result = stop_emulator(&bin, "Pura 90");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_lowercase().contains("stop failed"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_kills_only_the_exact_started_instance() {
        use std::process::{Command as StdCommand, Stdio};
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("emulator-proc-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("Emulator");
        let source = dir.join("fake.c");
        std::fs::write(
            &source,
            "#include <unistd.h>\nint main(int argc, char **argv) { (void)argc; (void)argv; for (;;) sleep(30); }\n",
        )
        .unwrap();
        // A tiny real binary under the exact name is the most faithful fake: `ps`
        // sees `.../Emulator -start <name>`, not a shell wrapper.
        let compiled = StdCommand::new("cc")
            .args(["-O0", "-o", bin.to_str().unwrap(), source.to_str().unwrap()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !compiled.map(|s| s.success()).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(dir);
            return; // no C compiler in this environment; pure matcher covers it
        }
        let mut exact = StdCommand::new(&bin)
            .args(["-start", "Pura 90"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut prefix = StdCommand::new(&bin)
            .args(["-start", "Pura 90 Pro"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let result = cleanup_exact_start_process("Pura 90");
        if result.is_err() {
            let _ = exact.kill();
            let _ = prefix.kill();
            let _ = exact.wait();
            let _ = prefix.wait();
            let _ = std::fs::remove_dir_all(dir);
            return; // process listing unavailable in this environment; pure matcher covers it
        }
        assert!(result.unwrap(), "exact process should be found and killed");
        assert!(
            prefix.try_wait().unwrap().is_none(),
            "Pura 90 Pro must survive"
        );
        let mut gone = false;
        for _ in 0..50 {
            if exact.try_wait().unwrap().is_some() {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(gone, "exact process must be killed");
        let _ = prefix.kill();
        let _ = prefix.wait();
        let _ = std::fs::remove_dir_all(dir);
    }
}
