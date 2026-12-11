// Device: wire-protocol exec, emulator, device registry, screenshot, UI dump, logs, files.
use crate::support::cli::{DevAction, EmuAction, UiAction};
use crate::support::result::{Envelope, Error};
use std::path::PathBuf;
use std::time::Duration;

/// Idle budget for one `device shell` invocation (the old top-level `shell` used the same).
const SHELL_IDLE: Duration = Duration::from_secs(90);
/// Connect budget for `device file push` (the old top-level `file send` used the same).
const FILE_PUSH_IDLE: Duration = Duration::from_secs(120);
/// Connect budget for `device file pull` (the old top-level `file recv` used the same).
const FILE_PULL_IDLE: Duration = Duration::from_secs(180);

pub(crate) fn emulator(action: EmuAction) {
    match action {
        crate::support::cli::EmuAction::List { details } => {
            emu(&crate::sdk::emulator::EmuCmd::List { details });
        }
        crate::support::cli::EmuAction::Start { name, no_window } => {
            emu(&crate::sdk::emulator::EmuCmd::Start { name, no_window });
        }
        crate::support::cli::EmuAction::Stop { name } => {
            emu(&crate::sdk::emulator::EmuCmd::Stop { name });
        }
        crate::support::cli::EmuAction::Create {
            name,
            r#type,
            os_version,
            memory,
        } => {
            emu(&crate::sdk::emulator::EmuCmd::Create {
                name,
                device_type: r#type,
                os_version,
                memory,
            });
        }
        crate::support::cli::EmuAction::Delete { name, force } => {
            emu(&crate::sdk::emulator::EmuCmd::Delete { name, force });
        }
        crate::support::cli::EmuAction::Images { action, downloaded } => {
            if downloaded
                && matches!(
                    action,
                    Some(crate::support::cli::ImagesAction::Download { .. })
                )
            {
                eprintln!("note: --downloaded is a list-mode filter; ignored with `download`");
            }
            let cmd = match action {
                Some(crate::support::cli::ImagesAction::Download { os_version, r#type }) => {
                    crate::sdk::emulator::EmuCmd::ImageInstall {
                        device_type: r#type,
                        os_version,
                        force: false,
                    }
                }
                None => crate::sdk::emulator::EmuCmd::Images {
                    downloaded_only: downloaded,
                },
            };
            emu(&cmd);
        }
        crate::support::cli::EmuAction::License => {
            emu(&crate::sdk::emulator::EmuCmd::AcceptLicense);
        }
    }
}

/// The device leaves answer with the contract's `Error`: the CLI boundary renders it and the
/// embedder receives it inside the envelope, so the process status and the JSON can never
/// disagree. The registry views keep their own exit path (they are not part of this slice).
pub(crate) fn device_dispatch(action: DevAction) -> Result<(), Error> {
    match action {
        crate::support::cli::DevAction::List { json, verbose } => device_list(json, verbose),
        crate::support::cli::DevAction::Connect { addr } => {
            crate::device::registry::connect(&addr);
            Ok(())
        }
        crate::support::cli::DevAction::Media { action } => media(action),
        crate::support::cli::DevAction::Diag {
            out,
            max_log_bytes,
            max_log_lines,
            json,
            device,
        } => diag(out, max_log_bytes, max_log_lines, json, device),
        crate::support::cli::DevAction::Capture { out, json, device } => capture(out, json, device),
        crate::support::cli::DevAction::Perf { action } => perf(action),
        crate::support::cli::DevAction::App { action } => app(action),
        crate::support::cli::DevAction::Ui { action } => device_ui(action),
        crate::support::cli::DevAction::Trace { action } => trace(action),
        crate::support::cli::DevAction::Info {
            services,
            cpu,
            memory,
            network,
            storage,
            ipc,
            json,
            device,
        } => info(
            crate::device::info::SectionSet {
                services,
                cpu,
                memory,
                network,
                storage,
                ipc,
            },
            json,
            device,
        ),
        crate::support::cli::DevAction::Process {
            filter,
            json,
            device,
        } => process(json, filter, device),
        crate::support::cli::DevAction::Shell { argv, json, device } => shell(argv, json, device),
        crate::support::cli::DevAction::File { action } => match action {
            crate::support::cli::DeviceFileAction::Push {
                local,
                remote,
                bundle,
                newer,
                json,
                device,
            } => file_push(local, remote, bundle, newer, json, device),
            crate::support::cli::DeviceFileAction::Pull {
                remote,
                local,
                newer,
                json,
                device,
            } => file_pull(remote, local, newer, json, device),
        },
        crate::support::cli::DevAction::Log {
            level,
            bundle,
            tag,
            domain,
            pid,
            keyword,
            crash,
            follow,
            tail,
            out,
            json,
            device,
        } => log_command(
            level, bundle, tag, domain, pid, keyword, crash, follow, tail, out, json, device,
        ),
        crate::support::cli::DevAction::Fault { action } => match action {
            crate::support::cli::DeviceFaultAction::List {
                process,
                since,
                until,
                limit,
                json,
                device,
            } => fault_list(process, since, until, limit, json, device),
            crate::support::cli::DeviceFaultAction::Show {
                target,
                json,
                device,
            } => fault_show(target, json, device),
            crate::support::cli::DeviceFaultAction::Export {
                target,
                out,
                json,
                device,
            } => fault_export(target, out, json, device),
        },
    }
}

pub(crate) fn screenshot(out: Option<PathBuf>, device: Option<String>) {
    if let Err(e) = crate::device::devtools::screenshot(device.as_deref(), out.as_deref()) {
        eprintln!("✗ {}", e);
        crate::support::cli_exit(1);
    }
}

pub(crate) fn ui(action: UiAction) {
    match action {
        crate::support::cli::UiAction::Dump { out, device, .. } => {
            if let Err(e) = crate::device::devtools::ui_dump(device.as_deref(), out.as_deref()) {
                eprintln!("✗ {}", e);
                crate::support::cli_exit(1);
            }
        }
    }
}

/// run an emulator action, propagating failure (the OFFICIAL CLI exits 0
/// even when it prints "Device create fail." — swallowing that made every
/// emulator failure look like success to scripts and CI)
fn emu(cmd: &crate::sdk::emulator::EmuCmd) {
    if let Err(e) = crate::sdk::emulator::run(cmd) {
        eprintln!("✗ {e}");
        crate::support::cli_exit(1);
    }
}

/// `hvolt start <bundle>[/<ability>]`: launch an already installed package.
pub(crate) fn start(target: String, device: Option<String>) {
    match crate::device::devtools::start(device.as_deref(), &target) {
        Ok(msg) => println!("{msg}"),
        Err(e) => {
            eprintln!("✗ {e}");
            crate::support::cli_exit(1);
        }
    }
}

// ─── device.shell ──────────────────────────────────────────────────

/// `hvolt device shell <ARGV…>`: run one command on the device, argument boundaries preserved.
///
/// The typed run reports how the command ended; `--json` answers with the result envelope. The
/// ruling separates three facts: `ok` is hvolt's verdict, `error.stage` says whether hvolt's
/// mechanism or the device failed, and `data.remote_exit` keeps the remote's true status. The
/// terminal `Error` goes back through `dispatch`, so the CLI boundary renders the ✗ and the
/// exit status from the same verdict the envelope carries.
pub(crate) fn shell(argv: Vec<String>, json: bool, device: Option<String>) -> Result<(), Error> {
    let started = std::time::Instant::now();
    match device_shell(&argv, device.as_deref()) {
        Ok(run) => {
            let envelope = shell_envelope(&run, elapsed_ms(&started));
            if json {
                print_envelope(&envelope);
            } else {
                print_raw(&run.output);
            }
            match envelope.error() {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        }
        Err(error) => Err(fail_with(error, "device.shell", &started, json)),
    }
}

/// The envelope a completed shell run answers with. A remote non-zero exit is an object
/// failure (`DEVICE.REMOTE.NONZERO`, exit 5) whose truth value stays in `data.remote_exit`;
/// the abnormal ends keep their own families and keep the partial output in `data`.
fn shell_envelope(run: &crate::device::shell::ShellRun, elapsed_ms: u64) -> Envelope {
    use crate::device::shell::ShellEnd;
    let mut envelope = Envelope::new("device.shell")
        .with_duration_ms(elapsed_ms)
        .with_data(shell_data(run));
    let failure = match run.end {
        ShellEnd::Exited(0) => None,
        ShellEnd::Exited(rc) => Some(Error::new(
            code("DEVICE.REMOTE.NONZERO"),
            format!("remote command exited {rc}"),
        )),
        end => Some(end_error(&end, &run.output)),
    };
    if let Some(error) = failure {
        envelope = envelope.fail(error);
    }
    envelope
}

fn device_shell(
    argv: &[String],
    device: Option<&str>,
) -> Result<crate::device::shell::ShellRun, Error> {
    let (_addr, mut conn) = open_session(device, SHELL_IDLE)?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    crate::device::shell::run_argv(&mut conn, argv, SHELL_IDLE, &stop)
        .map_err(|e| Error::new(code(shell_setup_code(&e)), e.to_string()))
}

/// The code family for a failure before the device reports any end state.
fn shell_setup_code(e: &crate::device::shell::ShellError) -> &'static str {
    use crate::device::shell::ShellError;
    match e {
        ShellError::Interrupted => "CLI.INTERRUPTED",
        ShellError::EmptyArgv | ShellError::NulInArg => "CLI.USAGE",
        ShellError::Transport(_) => "DEVICE.TRANSPORT",
    }
}

/// The error for a shell that ended without a clean exit record.
fn end_error(end: &crate::device::shell::ShellEnd, output: &[u8]) -> Error {
    use crate::device::shell::ShellEnd;
    let text = match end {
        ShellEnd::ExitUnknown => "DEVICE.REMOTE",
        ShellEnd::TimedOut => "DEVICE.TRANSPORT.TIMEOUT",
        ShellEnd::TransportBroken => "DEVICE.TRANSPORT",
        ShellEnd::Exited(_) => "HVOLT.INTERNAL", // unreachable here, kept total
    };
    Error::new(
        code(text),
        format!(
            "device shell ended without an exit status ({end:?}): {}",
            crate::device::devtools::preview(output)
        ),
    )
}

pub(crate) fn shell_data(run: &crate::device::shell::ShellRun) -> serde_json::Value {
    use crate::device::shell::ShellEnd;
    let (end, remote_exit) = match run.end {
        ShellEnd::Exited(rc) => ("exited", Some(rc as u64)),
        ShellEnd::ExitUnknown => ("exit_unknown", None),
        ShellEnd::TimedOut => ("timed_out", None),
        ShellEnd::TransportBroken => ("transport_broken", None),
    };
    serde_json::json!({
        "end": end,
        "remote_exit": remote_exit,
        "output": String::from_utf8_lossy(&run.output),
        "output_bytes": run.output.len(),
        "trailing_after_exit": run.trailing_after_exit,
    })
}

// ─── device.info ───────────────────────────────────────────────────

/// `hvolt device info`: real device fields, each naming the command that answered it.
pub(crate) fn info(
    sections: crate::device::info::SectionSet,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let (addr, mut conn) = open_session(device.as_deref(), crate::device::info::INFO_IDLE)?;
    let serial = if addr.contains(':') {
        None
    } else {
        Some(addr.clone())
    };
    match crate::device::info::collect(&mut conn, serial.as_deref(), crate::device::info::INFO_IDLE)
    {
        Ok(report) => {
            let views = if sections.any() {
                crate::device::info::collect_sections(
                    &mut conn,
                    sections,
                    crate::device::info::INFO_IDLE,
                )
                .map_err(|error| fail_with(info_error(error), "device.info", &started, json))?
            } else {
                Vec::new()
            };
            let envelope = Envelope::new("device.info")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(info_data(&report, &views));
            if json {
                print_envelope(&envelope);
            } else {
                for field in &report.fields {
                    println!("{:<22} {}", field.key, field.value);
                }
                for missing in &report.missing {
                    eprintln!("✗ {:<20} {}", missing.key, missing.reason);
                }
                for view in &views {
                    println!("[{0}] {1} ({2} bytes)", view.name, view.source, view.bytes);
                    if view.missing {
                        println!(
                            "  ! {}",
                            view.warning.as_deref().unwrap_or("view unavailable")
                        );
                    }
                    for line in view.raw.lines().take(40) {
                        println!("  {line}");
                    }
                    if view.raw.lines().count() > 40 {
                        println!("  … (full text in --json)");
                    }
                }
            }
            Ok(())
        }
        Err(error) => Err(fail_with(info_error(error), "device.info", &started, json)),
    }
}

pub(crate) fn info_data(
    report: &crate::device::info::InfoReport,
    sections: &[crate::device::info::InfoSection],
) -> serde_json::Value {
    let mut data = crate::device::info::report_json(report);
    data["sections"] = serde_json::Value::Array(crate::device::info::sections_json(sections));
    data
}

fn info_error(error: crate::device::info::InfoError) -> Error {
    use crate::device::info::InfoError;
    let text = match &error {
        InfoError::Transport(_) => "DEVICE.TRANSPORT",
        InfoError::Remote(_) => "DEVICE.REMOTE",
        InfoError::Permission(_) => "DEVICE.PERMISSION",
    };
    Error::new(code(text), error.to_string())
}

// ─── device.process ────────────────────────────────────────────────

/// `hvolt device process`: the device process table, read-only.
pub(crate) fn process(
    json: bool,
    filter: Option<String>,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let (_, mut conn) = open_session(device.as_deref(), crate::device::process::PROCESS_IDLE)?;
    match crate::device::process::list(&mut conn, crate::device::process::PROCESS_IDLE) {
        Ok(mut entries) => {
            if let Some(filter) = filter.as_deref() {
                entries = crate::device::process::filter_entries(entries, filter);
            }
            let envelope = Envelope::new("device.process")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(process_data(&entries));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "{:<8} {:<10} {:<6} {:>9}  ARGS",
                    "PID", "USER", "STAT", "RSS(kB)"
                );
                for entry in &entries {
                    println!(
                        "{:<8} {:<10} {:<6} {:>9}  {}",
                        entry.pid, entry.user, entry.stat, entry.rss_kb, entry.args
                    );
                }
                eprintln!("{} processes", entries.len());
            }
            Ok(())
        }
        Err(error) => Err(fail_with(
            process_error(error),
            "device.process",
            &started,
            json,
        )),
    }
}

pub(crate) fn process_data(entries: &[crate::device::process::ProcessEntry]) -> serde_json::Value {
    crate::device::process::report_json(entries)
}

fn process_error(error: crate::device::process::ProcessError) -> Error {
    use crate::device::process::ProcessError;
    let text = match &error {
        ProcessError::Transport(_) => "DEVICE.TRANSPORT",
        ProcessError::Remote(_) => "DEVICE.REMOTE",
        ProcessError::Permission(_) => "DEVICE.PERMISSION",
        ProcessError::Protocol(_) => "DEVICE.REMOTE",
    };
    Error::new(code(text), error.to_string())
}

// ─── device.diag ───────────────────────────────────────────────────

/// `hvolt device diag`: one read-only archive, atomically committed, failures in the manifest.
pub(crate) fn diag(
    out: Option<String>,
    max_log_bytes: Option<usize>,
    max_log_lines: Option<usize>,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let (addr, mut conn) = open_session(device.as_deref(), crate::device::diag::DIAG_IDLE)?;
    let serial = if addr.contains(':') {
        None
    } else {
        Some(addr.clone())
    };
    let mut limits = crate::device::diag::DiagLimits::default();
    if let Some(bytes) = max_log_bytes {
        limits.max_log_bytes = bytes;
    }
    if let Some(lines) = max_log_lines {
        limits.max_log_lines = lines;
    }
    let path = match out {
        Some(path) => std::path::PathBuf::from(path),
        None => default_diag_path(serial.as_deref()),
    };
    match crate::device::diag::run(
        &mut conn,
        serial.as_deref(),
        &path,
        limits,
        crate::device::diag::DIAG_IDLE,
    ) {
        Ok(report) => {
            let envelope = Envelope::new("device.diag")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(diag_data(&report));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ {} ({} bytes)", report.path.display(), report.bytes);
                for section in &report.sections {
                    let flag = if section.truncated {
                        section.reason.as_deref().unwrap_or("truncated")
                    } else {
                        ""
                    };
                    println!(
                        "  {:<18} {:>9} B  {}{}",
                        section.name, section.bytes, section.sha256, flag
                    );
                }
                for failure in &report.failed {
                    eprintln!("✗ {:<18} {}", failure.section, failure.reason);
                }
            }
            Ok(())
        }
        Err(error) => Err(fail_with(diag_error(error), "device.diag", &started, json)),
    }
}

fn default_diag_path(serial: Option<&str>) -> std::path::PathBuf {
    let stamp = crate::device::diag::utc_string(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0),
    )
    .replace([':', '-'], "");
    std::path::PathBuf::from(format!(
        "hvolt-diag-{}-{stamp}.tar",
        serial.unwrap_or("device")
    ))
}

pub(crate) fn diag_data(report: &crate::device::diag::DiagReport) -> serde_json::Value {
    let sections: Vec<serde_json::Value> = report
        .sections
        .iter()
        .map(|section| {
            serde_json::json!({
                "name": section.name,
                "bytes": section.bytes,
                "sha256": section.sha256,
                "truncated": section.truncated,
                "reason": section.reason,
            })
        })
        .collect();
    let failed: Vec<serde_json::Value> = report
        .failed
        .iter()
        .map(|failure| serde_json::json!({"section": failure.section, "reason": failure.reason}))
        .collect();
    serde_json::json!({
        "path": report.path.display().to_string(),
        "bytes": report.bytes,
        "sha256": report.sha256,
        "serial": report.serial,
        "created_at": report.created_at,
        "created_at_utc": report.created_at_utc,
        "sections": sections,
        "failed": failed,
        "count": report.sections.len(),
        "failed_count": report.failed.len(),
        "limits": {
            "max_log_bytes": report.limits.max_log_bytes,
            "max_log_lines": report.limits.max_log_lines,
            "max_processes": report.limits.max_processes,
            "max_fault_records": report.limits.max_fault_records,
            "max_archive_bytes": report.limits.max_archive_bytes,
        },
    })
}

fn diag_error(error: crate::device::diag::DiagError) -> Error {
    use crate::device::diag::DiagError;
    let text = match &error {
        DiagError::Io(_) => "IO",
        DiagError::Usage(_) => "CLI.USAGE",
        DiagError::Archive(_) => "DEVICE.DIAG",
    };
    Error::new(code(text), error.to_string())
}

// ─── device.app ────────────────────────────────────────────────────

/// `hvolt device app`: read-only bundle facts. Write operations are out of scope here.
pub(crate) fn app(action: crate::support::cli::AppAction) -> Result<(), Error> {
    match action {
        crate::support::cli::AppAction::Info {
            bundle,
            user,
            json,
            device,
        } => {
            let started = std::time::Instant::now();
            let user = user.unwrap_or(crate::device::appinfo::DEFAULT_USER_ID);
            let idle = crate::device::appinfo::APP_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let info = crate::device::appinfo::info(&mut conn, &bundle, user, idle)
                .map_err(|error| fail_with(app_error(error), "device.app.info", &started, json))?;
            let envelope = Envelope::new("device.app.info")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_info_data(&info));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} {} (uid {})",
                    info.bundle,
                    info.version_name.as_deref().unwrap_or("?"),
                    info.uid
                        .map(|uid| uid.to_string())
                        .unwrap_or_else(|| "?".to_string())
                );
                for ability in &info.abilities {
                    println!(
                        "  {} ({})",
                        ability.name,
                        ability.module.as_deref().unwrap_or("-")
                    );
                }
            }
            Ok(())
        }
        crate::support::cli::AppAction::Start {
            bundle,
            ability,
            json,
            device,
        } => {
            let started = std::time::Instant::now();
            let ability = ability.unwrap_or_else(|| "EntryAbility".to_string());
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let run = crate::device::app_lifecycle::start(&mut conn, &bundle, &ability, idle)
                .map_err(|error| {
                    fail_with(lifecycle_error(error), "device.app.start", &started, json)
                })?;
            let envelope = Envelope::new("device.app.start")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_lifecycle_data(&run));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ started {}/{}",
                    run.bundle,
                    run.ability.as_deref().unwrap_or("-")
                );
            }
            Ok(())
        }
        crate::support::cli::AppAction::ForceStop {
            bundle,
            json,
            device,
        } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let run = crate::device::app_lifecycle::force_stop(&mut conn, &bundle, idle).map_err(
                |error| {
                    fail_with(
                        lifecycle_error(error),
                        "device.app.force-stop",
                        &started,
                        json,
                    )
                },
            )?;
            let envelope = Envelope::new("device.app.force-stop")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_lifecycle_data(&run));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ force-stopped {}", run.bundle);
            }
            Ok(())
        }
        crate::support::cli::AppAction::List { json, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::appinfo::APP_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let list = crate::device::appinfo::list(&mut conn, idle)
                .map_err(|error| fail_with(app_error(error), "device.app.list", &started, json))?;
            let envelope = Envelope::new("device.app.list")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_list_data(&list));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ {} bundles", list.bundles.len());
                for row in &list.bundles {
                    println!("  {}", row.bundle);
                }
            }
            Ok(())
        }
    }
}

pub(crate) fn app_info_data(info: &crate::device::appinfo::AppInfo) -> serde_json::Value {
    let abilities: Vec<serde_json::Value> = info
        .abilities
        .iter()
        .map(|ability| {
            serde_json::json!({
                "name": ability.name,
                "module": ability.module,
                "kind": ability.kind,
                "label": ability.label,
                "label_id": ability.label_id,
                "exported": ability.exported,
            })
        })
        .collect();
    serde_json::json!({
        "bundle": info.bundle,
        "version_name": info.version_name,
        "version_code": info.version_code,
        "uid": info.uid,
        "app_id": info.app_id,
        "code_path": info.code_path,
        "vendor": info.vendor,
        "description": info.description,
        "update_time": info.update_time,
        "first_install_time": info.first_install_time,
        "user_id": info.user_id,
        "modules": info.modules,
        "abilities": abilities,
        "ability_count": info.abilities.len(),
    })
}

pub(crate) fn app_lifecycle_data(
    run: &crate::device::app_lifecycle::LifecycleRun,
) -> serde_json::Value {
    serde_json::json!({
        "action": match run.action {
            crate::device::app_lifecycle::LifecycleAction::Start => "start",
            crate::device::app_lifecycle::LifecycleAction::ForceStop => "force-stop",
        },
        "bundle": run.bundle,
        "ability": run.ability,
        "argv": run.argv,
        "ok": true,
        "output": run.output,
    })
}

fn lifecycle_error(error: crate::device::app_lifecycle::LifecycleError) -> Error {
    use crate::device::app_lifecycle::LifecycleError;
    let code_name = match &error {
        LifecycleError::Permission(_) => "DEVICE.PERMISSION",
        LifecycleError::Transport(_) => "DEVICE.TRANSPORT",
        LifecycleError::Remote(_) => "DEVICE.REMOTE",
        LifecycleError::Usage(_) => "CLI.USAGE",
    };
    Error::new(code(code_name), error.to_string())
}

pub(crate) fn app_list_data(list: &crate::device::appinfo::AppList) -> serde_json::Value {
    let bundles: Vec<serde_json::Value> = list
        .bundles
        .iter()
        .map(|row| {
            serde_json::json!({
                "bundle": row.bundle,
                "version_code": row.version_code,
                "uid": row.uid,
            })
        })
        .collect();
    serde_json::json!({
        "count": bundles.len(),
        "bundles": bundles,
        "truncated": false,
    })
}

fn app_error(error: crate::device::appinfo::AppError) -> Error {
    use crate::device::appinfo::AppError;
    let code_name = match &error {
        AppError::Permission(_) => "DEVICE.PERMISSION",
        AppError::Transport(_) => "DEVICE.TRANSPORT",
        AppError::Remote(_) => "DEVICE.REMOTE",
        AppError::Usage(_) => "CLI.USAGE",
        AppError::Protocol(_) => "DEVICE.REMOTE",
    };
    Error::new(code(code_name), error.to_string())
}

// ─── device.list ───────────────────────────────────────────────────

/// `hvolt device list`: the legacy text listing (unchanged), `-v` detail, or the envelope.
pub(crate) fn device_list(json: bool, verbose: bool) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let list = crate::device::registry::list_state();
    if json {
        let envelope = Envelope::new("device.list")
            .with_duration_ms(elapsed_ms(&started))
            .with_data(list_data(&list));
        print_envelope(&envelope);
        return Ok(());
    }
    crate::device::registry::list();
    if verbose {
        for line in crate::device::registry::verbose_lines(&list) {
            println!("{line}");
        }
    }
    Ok(())
}

pub(crate) fn list_data(list: &crate::device::registry::DeviceList) -> serde_json::Value {
    let devices: Vec<serde_json::Value> = list
        .devices
        .iter()
        .map(|device| {
            serde_json::json!({
                "serial": device.serial,
                "state": device.state,
                "transport": device.transport,
                "connection": device.connection,
                "description": device.description,
                "source": device.source,
            })
        })
        .collect();
    let usb_count = list
        .devices
        .iter()
        .filter(|device| device.source == "usb")
        .count();
    serde_json::json!({
        "count": devices.len(),
        "usb_count": usb_count,
        "devices": devices,
        "target": list.target,
        "target_source": list.target.as_ref().map(|_| "config"),
        "truncated": false,
    })
}

// ─── device.capture ────────────────────────────────────────────────

/// `hvolt device capture`: one PNG screenshot, a manifest, never an overwrite.
pub(crate) fn capture(
    out: Option<std::path::PathBuf>,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let path = out.unwrap_or_else(default_capture_path);
    if path.exists() {
        let error = Error::new(
            code("CLI.USAGE"),
            format!("refusing to overwrite an existing file: {}", path.display()),
        );
        return Err(fail_with(error, "device.capture", &started, json));
    }
    let idle = crate::device::capture::CAPTURE_IDLE;
    let (addr, mut conn) = open_session(device.as_deref(), idle)?;
    let _ = addr;
    let remote = format!("/data/local/tmp/hvolt-cap-{}.png", std::process::id());
    let shot = crate::device::capture::capture(&mut conn, &remote, &path, idle)
        .map_err(|error| fail_with(capture_error(error), "device.capture", &started, json))?;
    let envelope = Envelope::new("device.capture")
        .with_duration_ms(elapsed_ms(&started))
        .with_data(capture_data(&shot));
    if json {
        print_envelope(&envelope);
    } else {
        println!(
            "✓ {} ({}x{}, {} bytes, sha256 {})",
            shot.path.display(),
            shot.width,
            shot.height,
            shot.bytes,
            &shot.sha256[..16.min(shot.sha256.len())]
        );
        println!("  manifest: {}", shot.manifest_path.display());
    }
    Ok(())
}

fn default_capture_path() -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "hvolt-capture-{}.png",
        crate::device::diag::utc_string(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0)
        )
        .replace([':', '-'], "")
    ))
}

pub(crate) fn capture_data(shot: &crate::device::capture::Capture) -> serde_json::Value {
    serde_json::json!({
        "path": shot.path.display().to_string(),
        "bytes": shot.bytes,
        "sha256": shot.sha256,
        "manifest_path": shot.manifest_path.display().to_string(),
        "manifest_sha256": shot.manifest_sha256,
        "width": shot.width,
        "height": shot.height,
        "mime": "image/png",
        "truncated": false,
    })
}

fn capture_error(error: crate::device::capture::CaptureError) -> Error {
    use crate::device::capture::CaptureError;
    let code_name = match &error {
        CaptureError::Permission(_) => "DEVICE.PERMISSION",
        CaptureError::Transport(_) => "DEVICE.TRANSPORT",
        CaptureError::Remote(_) => "DEVICE.REMOTE",
        CaptureError::Protocol(_) => "DEVICE.REMOTE",
        CaptureError::Usage(_) => "CLI.USAGE",
        CaptureError::Io(_) => "IO",
    };
    Error::new(code(code_name), error.to_string())
}

// ─── device.perf ───────────────────────────────────────────────────

/// `hvolt device perf sample`: one bounded read-only time series + manifest.
pub(crate) fn perf(action: crate::support::cli::PerfAction) -> Result<(), Error> {
    match action {
        crate::support::cli::PerfAction::Hlist { json, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::perf_hlist::HLIST_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let report = crate::device::perf_hlist::collect(&mut conn, idle).map_err(|error| {
                fail_with(hlist_error(error), "device.perf.hlist", &started, json)
            })?;
            let envelope = Envelope::new("device.perf.hlist")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(crate::device::perf_hlist::data(&report));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} ({} lines, {} categories)",
                    report.source,
                    report.raw_count,
                    report.categories.len()
                );
                for category in &report.categories {
                    println!("  {}: {} events", category.name, category.events.len());
                }
                if !report.unsupported.is_empty() {
                    println!("  unsupported: {}", report.unsupported.join(", "));
                }
            }
            Ok(())
        }
        crate::support::cli::PerfAction::Sp {
            samples,
            metrics,
            out,
            json,
            device,
        } => {
            let started = std::time::Instant::now();
            let request =
                crate::device::perf_sp::SpRequest::new(samples, &metrics).map_err(|error| {
                    fail_with(perf_sp_error(error), "device.perf.sp", &started, json)
                })?;
            let idle = crate::device::perf_sp::SP_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let path = out.unwrap_or_else(default_perf_sp_path);
            let series = crate::device::perf_sp::collect(&mut conn, &request, &path, idle)
                .map_err(|error| {
                    fail_with(perf_sp_error(error), "device.perf.sp", &started, json)
                })?;
            let envelope = Envelope::new("device.perf.sp")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(perf_sp_data(&series));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} ({} samples, {} bytes, sha256 {})",
                    series.path.display(),
                    series.samples.len(),
                    series.bytes,
                    &series.sha256[..16.min(series.sha256.len())]
                );
                println!(
                    "  tool: {} ({})",
                    series.tool_version,
                    series.argv.join(" ")
                );
                println!("  csv cleaned: {}", crate::device::perf_sp::SP_CSV);
            }
            Ok(())
        }
        crate::support::cli::PerfAction::Sample {
            duration,
            interval,
            out,
            csv,
            json,
            device,
        } => {
            let started = std::time::Instant::now();
            let request = crate::device::perf::PerfRequest::new(duration, interval)
                .map_err(|error| fail_with(perf_error(error), "device.perf", &started, json))?;
            let idle = request.idle();
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let path = out.unwrap_or_else(default_perf_path);
            let csv_path = csv.then(|| std::path::PathBuf::from(format!("{}.csv", path.display())));
            let series =
                crate::device::perf::run(&mut conn, &request, &path, csv_path.as_deref(), idle)
                    .map_err(|error| fail_with(perf_error(error), "device.perf", &started, json))?;
            let envelope = Envelope::new("device.perf")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(perf_data(&series));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} ({} samples, {} bytes, sha256 {})",
                    series.path.display(),
                    series.samples.len(),
                    series.bytes,
                    &series.sha256[..16.min(series.sha256.len())]
                );
                println!(
                    "  duration={}s interval={}ms cores={}",
                    series.request.duration_s,
                    series.request.interval_ms,
                    series.cores.len()
                );
                if let Some(path) = &series.csv_path {
                    println!("  csv: {}", path.display());
                }
                for boundary in &series.permission_boundaries {
                    println!("  ! {boundary}");
                }
                println!("  manifest: {}", series.manifest_path.display());
            }
            Ok(())
        }
    }
}

fn default_perf_path() -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "hvolt-perf-{}.json",
        crate::device::diag::utc_string(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0)
        )
        .replace([':', '-'], "")
    ))
}

pub(crate) fn perf_data(series: &crate::device::perf::PerfSeries) -> serde_json::Value {
    let samples: Vec<serde_json::Value> = series
        .samples
        .iter()
        .map(|sample| {
            serde_json::json!({
                "t_ms": sample.t_ms,
                "cpu_pct": sample.cpu_pct.map(|value| format!("{value:.2}")),
                "load1": sample.load1.map(|value| format!("{value:.2}")),
                "load5": sample.load5.map(|value| format!("{value:.2}")),
                "load15": sample.load15.map(|value| format!("{value:.2}")),
                "mem_total_kb": sample.mem_total_kb,
                "mem_available_kb": sample.mem_available_kb,
                "cores": sample.cores.iter().map(|core| serde_json::json!({
                    "core": core.core,
                    "pct": core.pct.map(|value| format!("{value:.2}")),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "path": series.path.display().to_string(),
        "bytes": series.bytes,
        "sha256": series.sha256,
        "manifest_path": series.manifest_path.display().to_string(),
        "manifest_sha256": series.manifest_sha256,
        "csv_path": series.csv_path.as_ref().map(|path| path.display().to_string()),
        "csv_sha256": series.csv_sha256,
        "duration_s": series.request.duration_s,
        "interval_ms": series.request.interval_ms,
        "samples": samples,
        "count": series.samples.len(),
        "cores": series.cores,
        "permission_boundaries": series.permission_boundaries,
        "truncated": false,
    })
}

fn default_perf_sp_path() -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "hvolt-perf-sp-{}.json",
        crate::device::diag::utc_string(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0)
        )
        .replace([':', '-'], "")
    ))
}

pub(crate) fn perf_sp_data(series: &crate::device::perf_sp::SpSeries) -> serde_json::Value {
    let samples: Vec<serde_json::Value> = series
        .samples
        .iter()
        .map(|sample| {
            let cores: Vec<serde_json::Value> = sample
                .cores
                .iter()
                .map(|core| {
                    serde_json::json!({
                        "id": core.id,
                        "freq_hz": core.freq_hz,
                        "pct": core.pct,
                    })
                })
                .collect();
            serde_json::json!({
                "index": sample.index,
                "ts_ms": sample.ts_ms,
                "cpu_total_pct": sample.total_pct,
                "cpu_cores": cores,
            })
        })
        .collect();
    serde_json::json!({
        "tool_version": series.tool_version,
        "argv": series.argv,
        "samples": samples,
        "count": series.samples.len(),
        "raw_keys": series.raw_keys,
        "boundaries": series.boundaries,
        "truncated": false,
        "path": series.path.display().to_string(),
        "bytes": series.bytes,
        "sha256": series.sha256,
        "manifest_path": series.manifest_path.display().to_string(),
        "manifest_sha256": series.manifest_sha256,
        "cleanup_verified": true,
    })
}

pub(crate) fn media(action: crate::support::cli::MediaAction) -> Result<(), Error> {
    match action {
        crate::support::cli::MediaAction::Ls { path, json, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::media_ls::MEDIA_IDLE;
            let path =
                path.unwrap_or_else(|| crate::device::media_ls::MEDIA_DEFAULT_PATH.to_string());
            let guarded = crate::device::media_ls::check_path(&path).map_err(|error| {
                fail_with(media_error(error), "device.media.ls", &started, json)
            })?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let listing =
                crate::device::media_ls::collect(&mut conn, &guarded, idle).map_err(|error| {
                    fail_with(media_error(error), "device.media.ls", &started, json)
                })?;
            let envelope = Envelope::new("device.media.ls")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(crate::device::media_ls::data(&listing));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ {} ({} entries)", listing.path, listing.entries.len());
                for entry in listing.entries.iter().take(20) {
                    println!(
                        "  {} {} {} {}",
                        if entry.is_dir { "d" } else { "-" },
                        entry.size,
                        entry.mtime,
                        entry.name
                    );
                }
                if listing.entries.len() > 20 {
                    println!("  … {} more", listing.entries.len() - 20);
                }
            }
            Ok(())
        }
    }
}

fn media_error(error: crate::device::media_ls::MediaError) -> Error {
    use crate::device::media_ls::MediaError;
    let code_name = match &error {
        MediaError::Permission(_) => "DEVICE.PERMISSION",
        MediaError::Transport(_) => "DEVICE.TRANSPORT",
        MediaError::Remote(_) => "DEVICE.REMOTE",
        MediaError::Usage(_) => "CLI.USAGE",
        MediaError::Protocol(_) => "DEVICE.PROTOCOL",
    };
    Error::new(code(code_name), error.to_string())
}

fn hlist_error(error: crate::device::perf_hlist::HlistError) -> Error {
    use crate::device::perf_hlist::HlistError;
    let code_name = match &error {
        HlistError::Permission(_) => "DEVICE.PERMISSION",
        HlistError::Transport(_) => "DEVICE.TRANSPORT",
        HlistError::Remote(_) => "DEVICE.REMOTE",
        HlistError::Protocol(_) => "DEVICE.PROTOCOL",
    };
    Error::new(code(code_name), error.to_string())
}

fn perf_sp_error(error: crate::device::perf_sp::SpError) -> Error {
    use crate::device::perf_sp::SpError;
    let code_name = match &error {
        SpError::Permission(_) => "DEVICE.PERMISSION",
        SpError::Transport(_) => "DEVICE.TRANSPORT",
        SpError::Remote(_) => "DEVICE.REMOTE",
        SpError::Usage(_) => "CLI.USAGE",
        SpError::Protocol(_) => "DEVICE.PROTOCOL",
        SpError::Io(_) => "IO",
    };
    Error::new(code(code_name), error.to_string())
}

fn perf_error(error: crate::device::perf::PerfError) -> Error {
    use crate::device::perf::PerfError;
    let code_name = match &error {
        PerfError::Permission(_) => "DEVICE.PERMISSION",
        PerfError::Transport(_) => "DEVICE.TRANSPORT",
        PerfError::Remote(_) => "DEVICE.REMOTE",
        PerfError::Usage(_) => "CLI.USAGE",
        PerfError::Protocol(_) => "DEVICE.REMOTE",
        PerfError::Io(_) => "IO",
    };
    Error::new(code(code_name), error.to_string())
}

// ─── device.ui / device.trace ──────────────────────────────────────

/// `hvolt device ui dump`: structured layout summary + the raw uitest export.
pub(crate) fn device_ui(action: UiAction) -> Result<(), Error> {
    match action {
        UiAction::Dump { out, json, device } => {
            let started = std::time::Instant::now();
            let (addr, mut conn) = open_session(device.as_deref(), crate::device::ui::UI_IDLE)?;
            let _ = addr;
            let remote = format!("/data/local/tmp/hvolt-ui-{}.json", std::process::id());
            let path = out.unwrap_or_else(default_ui_path);
            let dump =
                crate::device::ui::dump(&mut conn, &remote, &path, crate::device::ui::UI_IDLE)
                    .map_err(|error| fail_with(ui_error(error), "device.ui", &started, json))?;
            let envelope = Envelope::new("device.ui")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(ui_data(&dump));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} ({} bytes, sha256 {})",
                    dump.raw_path.display(),
                    dump.bytes,
                    &dump.sha256[..16.min(dump.sha256.len())]
                );
                println!(
                    "  nodes={} depth={} root={} {}",
                    dump.summary.node_count,
                    dump.summary.depth,
                    dump.summary.root_type.as_deref().unwrap_or("-"),
                    dump.summary.root_bounds.as_deref().unwrap_or("")
                );
                let types: Vec<String> = dump
                    .summary
                    .types
                    .iter()
                    .take(8)
                    .map(|(kind, count)| format!("{kind}×{count}"))
                    .collect();
                println!("  types: {}", types.join(" "));
                if dump.summary.truncated {
                    println!(
                        "  (summary keeps the first {} nodes; the raw export keeps all)",
                        crate::device::ui::MAX_SUMMARY_NODES
                    );
                }
            }
            Ok(())
        }
    }
}

fn default_ui_path() -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "hvolt-ui-{}.json",
        crate::device::diag::utc_string(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0)
        )
        .replace([':', '-'], "")
    ))
}

pub(crate) fn ui_data(dump: &crate::device::ui::UiDump) -> serde_json::Value {
    let types: Vec<serde_json::Value> = dump
        .summary
        .types
        .iter()
        .map(|(kind, count)| serde_json::json!({"type": kind, "count": count}))
        .collect();
    let nodes: Vec<serde_json::Value> = dump
        .summary
        .nodes
        .iter()
        .map(|node| {
            serde_json::json!({
                "type": node.kind,
                "bounds": node.bounds,
                "text": node.text,
            })
        })
        .collect();
    serde_json::json!({
        "raw_path": dump.raw_path.display().to_string(),
        "bytes": dump.bytes,
        "sha256": dump.sha256,
        "node_count": dump.summary.node_count,
        "depth": dump.summary.depth,
        "root_type": dump.summary.root_type,
        "root_bounds": dump.summary.root_bounds,
        "types": types,
        "nodes": nodes,
        "truncated": dump.summary.truncated,
    })
}

/// `hvolt device trace record`: one bounded hitrace capture plus its manifest.
pub(crate) fn trace(action: crate::support::cli::TraceAction) -> Result<(), Error> {
    match action {
        crate::support::cli::TraceAction::Record {
            categories,
            seconds,
            buffer_kb,
            text,
            raw,
            trace_clock,
            file_size,
            total_size,
            overwrite,
            record,
            start_bgsrv,
            out,
            json,
            device,
        } => {
            let started = std::time::Instant::now();
            let options = crate::device::trace::TraceOptions {
                format: if text {
                    Some(crate::device::trace::TraceFormat::Text)
                } else if raw {
                    Some(crate::device::trace::TraceFormat::Raw)
                } else {
                    None
                },
                trace_clock,
                file_size_kb: file_size,
                total_size_kb: total_size,
                overwrite,
                record,
                start_bgsrv,
            };
            let request = crate::device::trace::TraceRequest::new_with_options(
                categories.as_deref(),
                seconds,
                buffer_kb,
                options,
            )
            .map_err(|error| fail_with(trace_error(error), "device.trace", &started, json))?;
            let idle = crate::device::trace::idle_for(request.seconds);
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let path = out.unwrap_or_else(default_trace_path);
            let remote = format!("/data/local/tmp/hvolt-trace-{}.ftrace", std::process::id());
            let record = crate::device::trace::record(&mut conn, &request, &remote, &path, idle)
                .map_err(|error| fail_with(trace_error(error), "device.trace", &started, json))?;
            let envelope = Envelope::new("device.trace")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(trace_data(&record));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} ({} bytes, sha256 {})",
                    record.path.display(),
                    record.bytes,
                    &record.sha256[..16.min(record.sha256.len())]
                );
                println!(
                    "  categories={} duration={}s buffer={}KB",
                    record.categories.join(","),
                    record.seconds,
                    record.buffer_kb
                );
                println!("  manifest: {}", record.manifest_path.display());
            }
            Ok(())
        }
        crate::support::cli::TraceAction::List { json, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::trace::idle_for(5);
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let catalog =
                crate::device::trace::list_categories(&mut conn, idle).map_err(|error| {
                    fail_with(trace_error(error), "device.trace.list", &started, json)
                })?;
            let envelope = Envelope::new("device.trace.list")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(trace_list_data(&catalog));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} categories (level: {})",
                    catalog.categories.len(),
                    catalog.level.as_deref().unwrap_or("unknown")
                );
                for category in &catalog.categories {
                    println!("  {}\t{}", category.tag, category.description);
                }
            }
            Ok(())
        }
    }
}

pub(crate) fn trace_list_data(catalog: &crate::device::trace::TraceCatalog) -> serde_json::Value {
    let categories: Vec<serde_json::Value> = catalog
        .categories
        .iter()
        .map(|category| {
            serde_json::json!({
                "tag": category.tag,
                "description": category.description,
            })
        })
        .collect();
    serde_json::json!({
        "count": categories.len(),
        "categories": categories,
        "level": catalog.level,
        "truncated": false,
    })
}

fn default_trace_path() -> std::path::PathBuf {
    std::path::PathBuf::from(format!(
        "hvolt-trace-{}.ftrace",
        crate::device::diag::utc_string(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0)
        )
        .replace([':', '-'], "")
    ))
}

pub(crate) fn trace_data(record: &crate::device::trace::TraceRecord) -> serde_json::Value {
    serde_json::json!({
        "path": record.path.display().to_string(),
        "bytes": record.bytes,
        "sha256": record.sha256,
        "manifest_path": record.manifest_path.display().to_string(),
        "manifest_sha256": record.manifest_sha256,
        "categories": record.categories,
        "duration_s": record.seconds,
        "buffer_kb": record.buffer_kb,
        "command": record.command,
        "created_at_utc": record.created_at_utc,
        "truncated": false,
    })
}

fn ui_error(error: crate::device::ui::UiError) -> Error {
    use crate::device::ui::UiError;
    let code_name = match &error {
        UiError::Permission(_) => "DEVICE.PERMISSION",
        UiError::Transport(_) => "DEVICE.TRANSPORT",
        UiError::Remote(_) => "DEVICE.REMOTE",
        UiError::Protocol(_) => "DEVICE.REMOTE",
        UiError::Io(_) => "IO",
    };
    Error::new(code(code_name), error.to_string())
}

fn trace_error(error: crate::device::trace::TraceError) -> Error {
    use crate::device::trace::TraceError;
    let code_name = match &error {
        TraceError::Permission(_) => "DEVICE.PERMISSION",
        TraceError::Transport(_) => "DEVICE.TRANSPORT",
        TraceError::Remote(_) => "DEVICE.REMOTE",
        TraceError::Usage(_) => "CLI.USAGE",
        TraceError::Protocol(_) => "DEVICE.REMOTE",
        TraceError::Io(_) => "IO",
    };
    Error::new(code(code_name), error.to_string())
}

// ─── device.log ────────────────────────────────────────────────────

/// `hvolt device log`: one hilog dump with the raw text and the event each line encodes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn log_command(
    level: Option<String>,
    bundle: Option<String>,
    tag: Option<String>,
    domain: Option<String>,
    pid: Option<u32>,
    keyword: Vec<String>,
    crash: bool,
    follow: bool,
    tail: Option<usize>,
    out: Option<String>,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let filter = match crate::device::log::LogFilter::from_cli(
        level.as_deref(),
        bundle.as_deref(),
        tag.as_deref(),
        domain.as_deref(),
        pid,
        &keyword,
        crash,
        tail,
    ) {
        Ok(filter) => filter,
        Err(text) => {
            return Err(fail_with(
                Error::new(code("CLI.USAGE"), text),
                "device.log",
                &started,
                json,
            ))
        }
    };
    if follow {
        // A follower has no end state and therefore no envelope to close: refuse --json rather
        // than print an envelope that never completes.
        if json {
            return Err(fail_with(
                Error::new(
                    code("CLI.USAGE"),
                    "device log --follow streams until interrupted; --json is not supported (use --out to capture the raw stream)",
                ),
                "device.log",
                &started,
                json,
            ));
        }
        return follow_log(&filter, out.as_deref(), device.as_deref());
    }
    match device_log(&filter, device.as_deref()) {
        Ok(run) => {
            if let Some(path) = &out {
                if let Err(error) = std::fs::write(path, &run.raw) {
                    return Err(fail_with(
                        Error::new(code("IO"), format!("write {path}: {error}")),
                        "device.log",
                        &started,
                        json,
                    ));
                }
            }
            let envelope = Envelope::new("device.log")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(log_data(&filter, &run));
            if json {
                print_envelope(&envelope);
            } else {
                for entry in &run.entries {
                    println!("{}", entry.raw);
                }
                if let Some(path) = &out {
                    eprintln!(
                        "✓ {} lines kept, raw stream {} bytes → {path}",
                        run.entries.len(),
                        run.raw.len()
                    );
                }
            }
            Ok(())
        }
        Err(crate::device::log::LogError::Truncated { message, run }) => {
            // The bytes that did arrive are still the answer; the error says why they stopped.
            Err(fail_with_data(
                Error::new(code("DEVICE.LOG.TRUNCATED"), message),
                "device.log",
                &started,
                json,
                Some(log_data(&filter, &run)),
            ))
        }
        Err(error) => Err(fail_with(log_error(error), "device.log", &started, json)),
    }
}

fn device_log(
    filter: &crate::device::log::LogFilter,
    device: Option<&str>,
) -> Result<crate::device::log::LogRun, crate::device::log::LogError> {
    let (_, mut conn) = open_session_for_device(device, crate::device::log::LOG_IDLE)
        .map_err(|error| crate::device::log::LogError::Transport(error.to_string()))?;
    crate::device::log::run(&mut conn, filter, crate::device::log::LOG_IDLE)
}

/// Follow the stream: raw lines on stdout, line-buffered; the raw stream goes to `--out` too.
fn follow_log(
    filter: &crate::device::log::LogFilter,
    out: Option<&str>,
    device: Option<&str>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let addr = match crate::device::devtools::target_addr_for(device) {
        Ok(addr) => addr,
        Err(text) => {
            return Err(fail_with(
                Error::new(code("DEVICE.NOT_CONFIGURED"), text),
                "device.log",
                &started,
                false,
            ))
        }
    };
    let identity = match crate::device::devtools::host_identity() {
        Ok(identity) => identity,
        Err(text) => {
            return Err(fail_with(
                Error::new(code("DEVICE.TRANSPORT"), format!("device key: {text}")),
                "device.log",
                &started,
                false,
            ))
        }
    };
    let mut sink = out.and_then(|path| std::fs::File::create(path).ok());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let result = crate::device::log::follow(
        &addr,
        &identity,
        filter,
        crate::device::log::LOG_IDLE,
        &stop,
        |line| {
            if let Some(file) = sink.as_mut() {
                use std::io::Write;
                let _ = writeln!(file, "{line}");
            }
            println!("{line}");
        },
    );
    match result {
        Ok(()) => Ok(()),
        Err(error) => Err(fail_with(log_error(error), "device.log", &started, false)),
    }
}

fn log_data(
    filter: &crate::device::log::LogFilter,
    run: &crate::device::log::LogRun,
) -> serde_json::Value {
    let lines: Vec<serde_json::Value> = run
        .entries
        .iter()
        .map(|entry| {
            let event = entry.event.as_ref().map(|event| {
                serde_json::json!({
                    "ts": event.ts,
                    "pid": event.pid,
                    "tid": event.tid,
                    "level": event.level.to_string(),
                    "domain": event.domain,
                    "process": event.process,
                    "tag": event.tag,
                    "message": event.message,
                })
            });
            serde_json::json!({"raw": entry.raw, "event": event})
        })
        .collect();
    serde_json::json!({
        "lines": lines,
        "count": run.entries.len(),
        "unparsed": run.entries.iter().filter(|entry| entry.event.is_none()).count(),
        "raw_bytes": run.raw.len(),
        "filter": {
            "level": filter.levels.iter().map(|letter| letter.to_string()).collect::<Vec<_>>().join(","),
            "tag": filter.tags.join(","),
            "domain": filter.domains.join(","),
            "bundle": filter.bundle,
            "pid": run.pid,
            "crash": filter.crash,
            "keywords": filter.keywords,
            "tail": filter.tail,
        },
    })
}

fn log_error(error: crate::device::log::LogError) -> Error {
    use crate::device::log::LogError;
    let text = match error {
        LogError::Usage(_) => "CLI.USAGE",
        LogError::Transport(_) => "DEVICE.TRANSPORT",
        LogError::Remote(_) => "DEVICE.REMOTE",
        LogError::Truncated { .. } => "DEVICE.LOG.TRUNCATED",
    };
    Error::new(code(text), error.to_string())
}

// ─── device.fault ──────────────────────────────────────────────────

/// `hvolt device fault list`: enumerate the records through the device's dump interface.
pub(crate) fn fault_list(
    process: Option<String>,
    since: Option<String>,
    until: Option<String>,
    limit: Option<usize>,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let filter = crate::device::fault::FaultFilter {
        process,
        since,
        until,
        limit,
    };
    match device_fault_list(&filter, device.as_deref()) {
        Ok((_backend, records)) if records.is_empty() => Err(fail_with(
            Error::new(code("DEVICE.NOT_FOUND"), "no fault record on the device"),
            "device.fault",
            &started,
            json,
        )),
        Ok((backend, records)) => {
            let truncated = limit.is_some_and(|limit| records.len() == limit);
            let envelope = Envelope::new("device.fault")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(fault_list_data(backend, &records, truncated));
            if json {
                print_envelope(&envelope);
            } else {
                for record in &records {
                    println!(
                        "{:<22} {:<8} {:<22} {}",
                        record
                            .record_id
                            .as_deref()
                            .or(record.name.as_deref())
                            .unwrap_or("-"),
                        record.time.as_deref().unwrap_or("-"),
                        record.process.as_deref().unwrap_or("-"),
                        record.reason.as_deref().unwrap_or("-"),
                    );
                }
            }
            Ok(())
        }
        Err(error) => Err(fail_with(
            fault_error(error),
            "device.fault",
            &started,
            json,
        )),
    }
}

/// `hvolt device fault show <latest|id|name>`: print one record's body.
pub(crate) fn fault_show(target: String, json: bool, device: Option<String>) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let target = match crate::device::fault::FaultTarget::parse(&target) {
        Ok(target) => target,
        Err(error) => {
            return Err(fail_with(
                fault_error(error),
                "device.fault",
                &started,
                json,
            ))
        }
    };
    match device_fault_show(&target, device.as_deref()) {
        Ok((backend, record, body)) => {
            let envelope = Envelope::new("device.fault")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(fault_show_data(backend, &record, &body));
            if json {
                print_envelope(&envelope);
            } else {
                print!("{body}");
            }
            Ok(())
        }
        Err(error) => Err(fail_with(
            fault_error(error),
            "device.fault",
            &started,
            json,
        )),
    }
}

/// `hvolt device fault export <latest|id|name> -o PATH`: copy the record, atomically.
pub(crate) fn fault_export(
    target: String,
    out: String,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let target = match crate::device::fault::FaultTarget::parse(&target) {
        Ok(target) => target,
        Err(error) => {
            return Err(fail_with(
                fault_error(error),
                "device.fault",
                &started,
                json,
            ))
        }
    };
    match device_fault_export(&target, &out, device.as_deref()) {
        Ok((backend, report)) => {
            let envelope = Envelope::new("device.fault")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(fault_export_data(backend, &report, &out));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ {} → {out} ({} bytes, {}, sha256 {})",
                    report
                        .record
                        .record_id
                        .as_deref()
                        .or(report.record.name.as_deref())
                        .unwrap_or("record"),
                    report.bytes,
                    report.bytes_from,
                    report.sha256
                );
            }
            Ok(())
        }
        Err(error) => Err(fail_with(
            fault_error(error),
            "device.fault",
            &started,
            json,
        )),
    }
}

fn device_fault_backend(
    device: Option<&str>,
) -> Result<
    (
        crate::device::hdc_proto::HdcConn,
        crate::device::fault::Backend,
    ),
    crate::device::fault::FaultError,
> {
    let (_, mut conn) = open_session_for_device(device, crate::device::fault::FAULT_IDLE)
        .map_err(|error| crate::device::fault::FaultError::Transport(error.to_string()))?;
    let backend = crate::device::fault::probe(&mut conn, crate::device::fault::FAULT_IDLE)?;
    Ok((conn, backend))
}

fn device_fault_list(
    filter: &crate::device::fault::FaultFilter,
    device: Option<&str>,
) -> Result<
    (
        crate::device::fault::Backend,
        Vec<crate::device::fault::FaultRecord>,
    ),
    crate::device::fault::FaultError,
> {
    let (mut conn, backend) = device_fault_backend(device)?;
    let records =
        crate::device::fault::list(&mut conn, backend, filter, crate::device::fault::FAULT_IDLE)?;
    Ok((backend, records))
}

fn device_fault_show(
    target: &crate::device::fault::FaultTarget,
    device: Option<&str>,
) -> Result<
    (
        crate::device::fault::Backend,
        crate::device::fault::FaultRecord,
        String,
    ),
    crate::device::fault::FaultError,
> {
    let (mut conn, backend) = device_fault_backend(device)?;
    let (record, body) = crate::device::fault::show(
        &mut conn,
        backend,
        target,
        &crate::device::fault::FaultFilter::default(),
        crate::device::fault::FAULT_IDLE,
    )?;
    Ok((backend, record, body))
}

fn device_fault_export(
    target: &crate::device::fault::FaultTarget,
    local: &str,
    device: Option<&str>,
) -> Result<
    (
        crate::device::fault::Backend,
        crate::device::fault::ExportReport,
    ),
    crate::device::fault::FaultError,
> {
    let (mut conn, backend) = device_fault_backend(device)?;
    let report = crate::device::fault::export(
        &mut conn,
        backend,
        target,
        &crate::device::fault::FaultFilter::default(),
        std::path::Path::new(local),
        crate::device::fault::FAULT_IDLE,
    )?;
    Ok((backend, report))
}

fn fault_record_data(record: &crate::device::fault::FaultRecord) -> serde_json::Value {
    serde_json::json!({
        "record_id": record.record_id,
        "name": record.name,
        "time": record.time,
        "foreground": record.foreground,
        "reason": record.reason,
        "process": record.process,
        "fault_type": record.fault_type,
        "path": record.path,
    })
}

fn fault_list_data(
    backend: crate::device::fault::Backend,
    records: &[crate::device::fault::FaultRecord],
    truncated: bool,
) -> serde_json::Value {
    let records: Vec<serde_json::Value> = records.iter().map(fault_record_data).collect();
    serde_json::json!({
        "action": "list",
        "backend": backend.as_str(),
        "records": records,
        "count": records.len(),
        "truncated": truncated,
    })
}

fn fault_show_data(
    backend: crate::device::fault::Backend,
    record: &crate::device::fault::FaultRecord,
    body: &str,
) -> serde_json::Value {
    serde_json::json!({
        "action": "show",
        "backend": backend.as_str(),
        "record": fault_record_data(record),
        "body": body,
    })
}

fn fault_export_data(
    backend: crate::device::fault::Backend,
    report: &crate::device::fault::ExportReport,
    local: &str,
) -> serde_json::Value {
    serde_json::json!({
        "action": "export",
        "backend": backend.as_str(),
        "record": fault_record_data(&report.record),
        "bytes": report.bytes,
        "sha256": report.sha256,
        "bytes_from": report.bytes_from,
        "local": local,
    })
}

fn fault_error(error: crate::device::fault::FaultError) -> Error {
    use crate::device::fault::FaultError;
    let text = match &error {
        FaultError::Usage(_) => "CLI.USAGE",
        FaultError::Unsupported(_) => "DEVICE.FAULT.UNSUPPORTED",
        FaultError::Permission(_) => "DEVICE.PERMISSION",
        FaultError::Expired(_) => "DEVICE.FAULT.EXPIRED",
        FaultError::Transport(_) => "DEVICE.TRANSPORT",
        FaultError::Remote(_) => "DEVICE.REMOTE",
        FaultError::Io(_) => "IO",
        FaultError::Protocol(_) => "DEVICE.FAULT",
    };
    Error::new(code(text), error.to_string())
}

/// Resolve the target and open an authenticated connection, keeping the error text.
fn open_session_for_device(
    device: Option<&str>,
    idle: Duration,
) -> Result<(String, crate::device::hdc_proto::HdcConn), String> {
    let addr = crate::device::devtools::target_addr_for(device)?;
    let identity = crate::device::devtools::host_identity()?;
    let conn = crate::device::hdc_proto::open_session(&addr, "Ver: 3.2.0", &identity, idle)
        .map_err(|error| format!("{addr}: {error}"))?;
    Ok((addr, conn))
}

// ─── device file push / pull ───────────────────────────────────────

/// `hvolt device file push <LOCAL> <REMOTE>`: stream a file onto the device.
pub(crate) fn file_push(
    local: String,
    remote: String,
    bundle: Option<String>,
    newer: bool,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    match device_file_push(&local, &remote, bundle.as_deref(), newer, device.as_deref()) {
        Ok((addr, PushOutcome::File(report))) => {
            let envelope = Envelope::new("device.file.push")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(push_data(&local, &remote, bundle.as_deref(), &report));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ sent {local} → {addr}:{remote}");
            }
            Ok(())
        }
        Ok((addr, PushOutcome::Dir(report))) => {
            let mut envelope = Envelope::new("device.file.push")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(dir_data(&local, &remote, bundle.as_deref(), &report));
            if report.failed > 0 {
                envelope = envelope.fail(Error::new(
                    code("DEVICE.FILE.PARTIAL"),
                    format!(
                        "{} of {} files failed; the manifest lists each one",
                        report.failed,
                        report.files.len()
                    ),
                ));
            }
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ {local} → {addr}:{remote}");
                println!("  {}", crate::device::file_dir::summarize(&report));
                for file in report.files.iter().filter(|file| file.status == "failed") {
                    eprintln!(
                        "  ✗ {}: {}",
                        file.relative,
                        file.reason.as_deref().unwrap_or("failed")
                    );
                }
            }
            if !envelope.ok() {
                return Err(envelope.error().expect("partial").clone());
            }
            Ok(())
        }
        Err(error) => Err(fail_with(error, "device.file.push", &started, json)),
    }
}

enum PushOutcome {
    File(crate::device::file::TransferReport),
    Dir(crate::device::file_dir::DirReport),
}

fn device_file_push(
    local: &str,
    remote: &str,
    bundle: Option<&str>,
    newer: bool,
    device: Option<&str>,
) -> Result<(String, PushOutcome), Error> {
    let path = std::path::Path::new(local);
    let metadata = std::fs::metadata(path)
        .map_err(|error| Error::new(code("IO"), format!("stat {local}: {error}")))?;
    let (addr, mut conn) = open_session(device, FILE_PUSH_IDLE)?;
    let options = crate::device::file::PushOptions { bundle };
    if metadata.is_dir() {
        let report = crate::device::file_dir::push_dir(
            &mut conn,
            path,
            remote,
            &options,
            newer,
            FILE_PUSH_IDLE,
            |_relative, _sent, _total| {},
        )
        .map_err(file_error)?;
        Ok((addr, PushOutcome::Dir(report)))
    } else {
        let mut progress = |_sent: u64, _total: u64| {};
        let report = crate::device::file::push(&mut conn, path, remote, &options, &mut progress)
            .map_err(file_error)?;
        Ok((addr, PushOutcome::File(report)))
    }
}

/// `hvolt device file pull <REMOTE> <LOCAL>`: stream a device file or tree down, atomically.
pub(crate) fn file_pull(
    remote: String,
    local: String,
    newer: bool,
    json: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    match device_file_pull(&remote, &local, newer, device.as_deref()) {
        Ok((addr, PushOutcome::File(report))) => {
            let envelope = Envelope::new("device.file.pull")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(pull_data(&remote, &local, &report));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ recv {addr}:{remote} → {local} ({} bytes)", report.bytes);
            }
            Ok(())
        }
        Ok((addr, PushOutcome::Dir(report))) => {
            let mut envelope = Envelope::new("device.file.pull")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(dir_data(&local, &remote, None, &report));
            if report.failed > 0 {
                envelope = envelope.fail(Error::new(
                    code("DEVICE.FILE.PARTIAL"),
                    format!(
                        "{} of {} files failed; the manifest lists each one",
                        report.failed,
                        report.files.len()
                    ),
                ));
            }
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ recv {addr}:{remote} → {local}");
                println!("  {}", crate::device::file_dir::summarize(&report));
                for file in report.files.iter().filter(|file| file.status == "failed") {
                    eprintln!(
                        "  ✗ {}: {}",
                        file.relative,
                        file.reason.as_deref().unwrap_or("failed")
                    );
                }
            }
            if !envelope.ok() {
                return Err(envelope.error().expect("partial").clone());
            }
            Ok(())
        }
        Err(error) => Err(fail_with(error, "device.file.pull", &started, json)),
    }
}

fn device_file_pull(
    remote: &str,
    local: &str,
    newer: bool,
    device: Option<&str>,
) -> Result<(String, PushOutcome), Error> {
    let (addr, mut conn) = open_session(device, FILE_PULL_IDLE)?;
    // `test -d` follows symlinks; the entry kind must be the entry's own type so a device
    // symlink (to a file or a directory) is refused instead of silently materialised.
    let kind =
        crate::device::file::remote_kind(&mut conn, remote, FILE_PULL_IDLE).map_err(file_error)?;
    if kind == "directory" {
        let report = crate::device::file_dir::pull_dir(
            &mut conn,
            remote,
            std::path::Path::new(local),
            newer,
            FILE_PULL_IDLE,
            |_relative, _sent, _total| {},
        )
        .map_err(file_error)?;
        Ok((addr, PushOutcome::Dir(report)))
    } else if matches!(kind.as_str(), "regular file" | "regular empty file") {
        let mut progress = |_sent: u64, _total: u64| {};
        let report = crate::device::file::pull_checked(
            &mut conn,
            remote,
            std::path::Path::new(local),
            FILE_PULL_IDLE,
            &mut progress,
        )
        .map_err(file_error)?;
        Ok((addr, PushOutcome::File(report)))
    } else {
        Err(file_error(crate::device::file::FileError::Unsupported(format!(
            "device entry is a {kind} at {remote}: only regular files and directories are transferred (symlinks are not followed)"
        ))))
    }
}

/// The payload a directory transfer answers with: per-file facts first, counters as a summary.
fn dir_data(
    local: &str,
    remote: &str,
    bundle: Option<&str>,
    report: &crate::device::file_dir::DirReport,
) -> serde_json::Value {
    let files: Vec<serde_json::Value> = report
        .files
        .iter()
        .map(|file| {
            serde_json::json!({
                "path": file.relative,
                "status": file.status,
                "bytes": file.bytes,
                "sha256": file.sha256,
                "reason": file.reason,
            })
        })
        .collect();
    serde_json::json!({
        "kind": "directory",
        "local": local,
        "remote": remote,
        "bundle": bundle,
        "bytes": report.bytes,
        "sha256": serde_json::Value::Null,
        "device_message": serde_json::Value::Null,
        "files": files,
        "dirs": report.dirs,
        "transferred": report.transferred,
        "skipped": report.skipped,
        "failed": report.failed,
    })
}

pub(crate) fn push_data(
    local: &str,
    remote: &str,
    bundle: Option<&str>,
    report: &crate::device::file::TransferReport,
) -> serde_json::Value {
    serde_json::json!({
        "kind": "file",
        "local": local,
        "remote": remote,
        "bytes": report.bytes,
        "sha256": report.sha256,
        "device_message": report.device_message,
        "bundle": bundle,
    })
}

pub(crate) fn pull_data(
    remote: &str,
    local: &str,
    report: &crate::device::file::TransferReport,
) -> serde_json::Value {
    serde_json::json!({
        "kind": "file",
        "remote": remote,
        "local": local,
        "bytes": report.bytes,
        "sha256": report.sha256,
        "device_message": report.device_message,
    })
}

/// The code family for a transfer failure.
fn file_error(e: crate::device::file::FileError) -> Error {
    use crate::device::file::FileError;
    let text = match e {
        FileError::LocalIo(_) => "IO",
        FileError::Device(_) => "DEVICE.REMOTE",
        FileError::Protocol(_)
        | FileError::Unsupported(_)
        | FileError::SizeMismatch { .. }
        | FileError::FrameGap { .. } => "DEVICE.FILE",
        FileError::Transport(_) => "DEVICE.TRANSPORT",
        FileError::Timeout => "DEVICE.TRANSPORT.TIMEOUT",
        FileError::InvalidArgument(_) => "CLI.USAGE",
    };
    Error::new(code(text), e.to_string())
}

// ─── shared result-contract helpers ────────────────────────────────

/// Resolve the target and open an authenticated connection.
fn open_session(
    device: Option<&str>,
    idle: Duration,
) -> Result<(String, crate::device::hdc_proto::HdcConn), Error> {
    let addr = crate::device::devtools::target_addr_for(device)
        .map_err(|e| Error::new(code("DEVICE.NOT_CONFIGURED"), e))?;
    let identity = crate::device::devtools::host_identity()
        .map_err(|e| Error::new(code("DEVICE.TRANSPORT"), format!("device key: {e}")))?;
    let conn = crate::device::hdc_proto::open_session(&addr, "Ver: 3.2.0", &identity, idle)
        .map_err(|e| Error::new(code("DEVICE.TRANSPORT"), format!("{addr}: {e}")))?;
    Ok((addr, conn))
}

/// One registered code, by its literal (the registry covers every text used here).
fn code(text: &str) -> crate::support::result::Code {
    crate::support::result::Code::new(text).expect("registered family")
}

/// The result envelope printed for `--json`; the contract serialises it, nothing else.
fn print_envelope(envelope: &Envelope) {
    println!(
        "{}",
        serde_json::to_string_pretty(envelope).expect("envelope serialises")
    );
}

/// Print a failure the way the command answers — the envelope under `--json` — and hand the
/// terminal error back: the CLI boundary renders the ✗ line and the exit status from the same
/// verdict, and the embedder receives it inside the envelope.
fn fail_with(error: Error, command: &str, started: &std::time::Instant, json: bool) -> Error {
    fail_with_data(error, command, started, json, None)
}

/// The same answer with the data the run managed to produce before it failed; an envelope may
/// carry both, so a timeout's partial output is not reduced to a preview.
fn fail_with_data(
    error: Error,
    command: &str,
    started: &std::time::Instant,
    json: bool,
    data: Option<serde_json::Value>,
) -> Error {
    let mut envelope = Envelope::new(command).with_duration_ms(elapsed_ms(started));
    if let Some(data) = data {
        envelope = envelope.with_data(data);
    }
    let envelope = envelope.fail(error);
    if json {
        print_envelope(&envelope);
    }
    envelope.error().expect("failed").clone()
}

fn elapsed_ms(started: &std::time::Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

/// The raw command output, exactly what the old top-level `shell` printed.
fn print_raw(output: &[u8]) {
    let text = String::from_utf8_lossy(output);
    print!("{text}");
    if !text.ends_with('\n') {
        println!();
    }
}

#[cfg(test)]
mod envelope_tests {
    use super::{shell_envelope, Envelope};
    use crate::device::shell::{ShellEnd, ShellRun};

    fn run(end: ShellEnd, output: &[u8]) -> ShellRun {
        ShellRun {
            end,
            output: output.to_vec(),
            trailing_after_exit: false,
        }
    }

    fn value(envelope: &Envelope) -> serde_json::Value {
        serde_json::to_value(envelope).expect("envelope serialises")
    }

    /// The ruling's three facts each carry one thing: a remote rc=6 is an object failure
    /// (exit 5) whose truth value stays in `data.remote_exit`, and the process exit status is
    /// the envelope's, never the remote's.
    #[test]
    fn a_remote_nonzero_exit_is_an_object_failure() {
        let envelope = shell_envelope(&run(ShellEnd::Exited(6), b""), 12);
        assert!(!envelope.ok());
        assert_eq!(envelope.exit_code(), 5);
        let value = value(&envelope);
        assert_eq!(value["error"]["code"], "DEVICE.REMOTE.NONZERO");
        assert_eq!(value["error"]["stage"], "remote");
        assert_eq!(value["data"]["remote_exit"], 6);
        assert_eq!(value["data"]["end"], "exited");
    }

    /// A remote zero stays a success, with the remote status visible in the data.
    #[test]
    fn a_remote_zero_exit_is_a_success() {
        let envelope = shell_envelope(&run(ShellEnd::Exited(0), b"ok\n"), 12);
        assert!(envelope.ok());
        assert_eq!(envelope.exit_code(), 0);
        assert_eq!(value(&envelope)["data"]["remote_exit"], 0);
    }

    /// A timeout keeps the partial output in its data and exits 7 — the debugging
    /// scene is not reduced to a 200-character preview.
    #[test]
    fn a_timeout_keeps_the_partial_output_in_its_data() {
        let envelope = shell_envelope(&run(ShellEnd::TimedOut, b"partial"), 12);
        assert!(!envelope.ok());
        assert_eq!(envelope.exit_code(), 7);
        let value = value(&envelope);
        assert_eq!(value["error"]["code"], "DEVICE.TRANSPORT.TIMEOUT");
        assert_eq!(value["data"]["end"], "timed_out");
        assert_eq!(value["data"]["output"], "partial");
        assert_eq!(value["data"]["output_bytes"], 7);
        assert_eq!(value["data"]["remote_exit"], serde_json::Value::Null);
    }

    /// The other two abnormal ends keep their own families, never merged.
    #[test]
    fn each_abnormal_end_keeps_its_own_family() {
        let unknown = shell_envelope(&run(ShellEnd::ExitUnknown, b""), 12);
        assert_eq!(unknown.exit_code(), 5);
        assert_eq!(value(&unknown)["error"]["code"], "DEVICE.REMOTE");
        assert_eq!(value(&unknown)["data"]["end"], "exit_unknown");

        let broken = shell_envelope(&run(ShellEnd::TransportBroken, b""), 12);
        assert_eq!(broken.exit_code(), 6);
        assert_eq!(value(&broken)["error"]["code"], "DEVICE.TRANSPORT");
        assert_eq!(value(&broken)["data"]["end"], "transport_broken");
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::{fault_error, log_error};
    use crate::device::fault::FaultError;
    use crate::device::log::LogError;

    /// The retired top-level paths map onto the same registry the leaves answer with, so a
    /// script that migrates from `hvolt log` to `hvolt device log` sees one code vocabulary.
    #[test]
    fn a_log_error_keeps_its_registry_family() {
        assert_eq!(
            log_error(LogError::Usage("bad level".into()))
                .diagnostic()
                .code()
                .as_str(),
            "CLI.USAGE"
        );
        assert_eq!(
            log_error(LogError::Transport("eof".into()))
                .diagnostic()
                .code()
                .exit()
                .as_i32(),
            6
        );
        assert_eq!(
            log_error(LogError::Remote("hilog exited 9".into()))
                .diagnostic()
                .code()
                .as_str(),
            "DEVICE.REMOTE"
        );
    }

    #[test]
    fn a_fault_error_keeps_its_registry_family() {
        assert_eq!(
            fault_error(FaultError::Permission("uid refused".into()))
                .diagnostic()
                .code()
                .as_str(),
            "DEVICE.PERMISSION"
        );
        assert_eq!(
            fault_error(FaultError::Expired("rotated away".into()))
                .diagnostic()
                .code()
                .as_str(),
            "DEVICE.FAULT.EXPIRED"
        );
        assert_eq!(
            fault_error(FaultError::Io("read".into()))
                .diagnostic()
                .code()
                .exit()
                .as_i32(),
            4
        );
    }
}
