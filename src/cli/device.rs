// Device: wire-protocol exec, device registry, screenshot, UI dump, logs, files.
use crate::support::cli::{DevAction, DeviceLogArgs as LogArgs, UiAction};
use crate::support::result::{Artifact, Envelope, Error};
use std::path::PathBuf;
use std::time::Duration;

/// Idle budget for one `device shell` invocation (the old top-level `shell` used the same).
const SHELL_IDLE: Duration = Duration::from_secs(90);
/// Connect budget for `device file push` (the old top-level `file send` used the same).
const FILE_PUSH_IDLE: Duration = Duration::from_secs(120);
/// Connect budget for `device file pull` (the old top-level `file recv` used the same).
const FILE_PULL_IDLE: Duration = Duration::from_secs(180);

/// The device leaves answer with the contract's `Error`: the CLI boundary renders it and the
/// embedder receives it inside the envelope, so the process status and the JSON can never
/// disagree. The registry views keep their own exit path (they are not part of this slice).
pub(crate) fn device_dispatch(action: DevAction) -> Result<(), Error> {
    match action {
        crate::support::cli::DevAction::List {
            verbose,
            no_probe,
            scan,
            scan_timeout_ms,
        } => device_list(verbose, no_probe, scan, scan_timeout_ms),
        crate::support::cli::DevAction::Connect { addr } => {
            crate::device::registry::connect(&addr);
            Ok(())
        }
        crate::support::cli::DevAction::Tconn {
            addr,
            server,
            remove,
        } => tconn(addr, server, remove),
        crate::support::cli::DevAction::Checkserver { server } => checkserver(server),
        crate::support::cli::DevAction::Discover { port, timeout_s } => discover(port, timeout_s),
        crate::support::cli::DevAction::SpawnSub { serial, listen } => spawn_sub(serial, listen),
        crate::support::cli::DevAction::KillallSub {} => killall_sub(),
        crate::support::cli::DevAction::SubserverRun { serial, listen } => {
            crate::device::subserver::run_child(&serial, &listen)
                .map_err(|error| Error::new(code("DEVICE.SUB"), error))
        }
        crate::support::cli::DevAction::Media { action } => media(action),
        crate::support::cli::DevAction::Diag {
            out,
            max_log_bytes,
            max_log_lines,
            device,
        } => diag(out, max_log_bytes, max_log_lines, device),
        crate::support::cli::DevAction::Capture { out, device } => capture(out, device),
        crate::support::cli::DevAction::Perf { action } => perf(action),
        crate::support::cli::DevAction::App { action } => app(action),
        crate::support::cli::DevAction::Monkey {
            bundle,
            seed,
            iterations,
            duration,
            interval,
            screenshots,
            bw_check,
            allow_input,
            device,
        } => monkey(
            crate::device::wukong::MonkeySpec {
                bundle,
                seed,
                iterations,
                duration_s: duration,
                interval_ms: interval,
                screenshots,
                bw_check,
            },
            allow_input,
            device,
        ),
        crate::support::cli::DevAction::Ui { action } => device_ui(action),
        crate::support::cli::DevAction::Trace { action } => trace(action),
        crate::support::cli::DevAction::Info {
            services,
            cpu,
            memory,
            network,
            storage,
            ipc,
            cpufreq,
            sa,
            mem_smaps,
            zip,
            pid,
            list_clusters,
            clusters,
            cluster,
            prune,
            mem_jsheap,
            device,
        } => info(
            crate::device::info::SectionSet {
                services,
                cpu,
                memory,
                network,
                storage,
                ipc,
                cpufreq,
                sa,
                mem_smaps_pid: mem_smaps,
                zip,
                pid,
                list_clusters,
                all_clusters: clusters,
                cluster_labels: cluster,
                prune,
                mem_jsheap_pid: mem_jsheap,
            },
            device,
        ),
        crate::support::cli::DevAction::Process { filter, device } => process(filter, device),
        crate::support::cli::DevAction::Shell {
            argv,
            device,
            bundle,
        } => shell(argv, device, bundle),
        crate::support::cli::DevAction::File { action } => match action {
            crate::support::cli::DeviceFileAction::Push {
                local,
                remote,
                bundle,
                newer,
                preserve_timestamps,
                compress,
                preserve_mode,
                cwd,
                device,
            } => file_push(
                local,
                remote,
                FileFlags {
                    bundle: bundle.as_deref(),
                    hold_timestamp: preserve_timestamps,
                    compress,
                    mode_sync: preserve_mode,
                    cwd: cwd.as_deref(),
                },
                newer,
                device,
            ),
            crate::support::cli::DeviceFileAction::Pull {
                remote,
                local,
                newer,
                preserve_timestamps,
                compress,
                preserve_mode,
                cwd,
                device,
            } => file_pull(
                remote,
                local,
                FileFlags {
                    bundle: None,
                    hold_timestamp: preserve_timestamps,
                    compress,
                    mode_sync: preserve_mode,
                    cwd: cwd.as_deref(),
                },
                newer,
                device,
            ),
        },
        crate::support::cli::DevAction::Log(args) => log_command(*args),
        crate::support::cli::DevAction::Fault { action } => match action {
            crate::support::cli::DeviceFaultAction::List {
                process,
                since,
                until,
                limit,
                device,
            } => fault_list(process, since, until, limit, device),
            crate::support::cli::DeviceFaultAction::Show { target, device } => {
                fault_show(target, device)
            }
            crate::support::cli::DeviceFaultAction::Export {
                target,
                out,
                device,
            } => fault_export(target, out, device),
        },
        crate::support::cli::DevAction::Param(args) => param(*args),
        crate::support::cli::DevAction::Toybox {
            long,
            version,
            tool_help,
            device,
        } => toybox(long, version, tool_help, device),
        crate::support::cli::DevAction::Power {
            tool_help,
            setmode,
            wakeup,
            suspend,
            timeout,
            timeout_restore,
            device,
        } => power(
            tool_help,
            setmode,
            wakeup,
            suspend,
            timeout,
            timeout_restore,
            device,
        ),
        crate::support::cli::DevAction::Event {
            tool_help,
            dump,
            all,
            event,
            publish,
            data,
            device,
        } => device_event(tool_help, dump, all, event, publish, data, device),
        crate::support::cli::DevAction::Notification {
            tool_help,
            dump,
            active,
            recent,
            distributed,
            bundle,
            user_id,
            setting,
            device,
        } => notification(
            tool_help,
            dump,
            active,
            recent,
            distributed,
            bundle,
            user_id,
            setting,
            device,
        ),
        crate::support::cli::DevAction::Permission {
            tool_help,
            perm_help,
            dump,
            definitions,
            tokens,
            permission_name,
            token_id,
            bundle,
            process,
            grant,
            cancel,
            reset,
            device,
        } => permission(
            tool_help,
            perm_help,
            dump,
            definitions,
            tokens,
            permission_name,
            token_id,
            bundle,
            process,
            grant,
            cancel,
            reset,
            device,
        ),
        crate::support::cli::DevAction::Devicedebug {
            tool_help,
            kill,
            signal,
            device,
        } => devicedebug(tool_help, kill, signal, device),
        crate::support::cli::DevAction::Hiprofiler {
            list,
            get_port,
            capture,
            out,
            seconds,
            kill,
            device,
        } => hiprofiler(list, get_port, capture, out, seconds, kill, device),
        crate::support::cli::DevAction::Uinput {
            tool_help,
            device,
            mouse_move,
            mouse_click,
            mouse_down,
            mouse_up,
            key_down,
            key_up,
            key_text,
            touch_tap,
            touch_swipe,
            trace,
            smooth_time,
            keep_time,
            interval,
        } => uinput(
            tool_help,
            device,
            crate::device::uinput::UinputOptions {
                mouse_move,
                mouse_click,
                mouse_down,
                mouse_up,
                key_down,
                key_up,
                key_text,
                touch_tap,
                touch_swipe,
                trace,
                smooth_time,
                keep_time,
                interval,
            },
        ),
        crate::support::cli::DevAction::Jpid {
            track,
            all,
            tag,
            updates,
            timeout_s,
            device,
        } => jpid(track, all, tag, updates, timeout_s, device),
        crate::support::cli::DevAction::Bugreport { out, device } => bugreport(out, device),
        crate::support::cli::DevAction::Keygen { file, force } => keygen(file, force),
    }
}

/// `hvolt start <bundle>[/<ability>]`: launch an already installed package.
pub(crate) fn start(target: String, device: Option<String>) {
    let started = std::time::Instant::now();
    match crate::device::devtools::start(device.as_deref(), &target) {
        Ok(msg) => {
            if crate::support::cli::json_requested() {
                crate::support::cli::emit(
                    &Envelope::new("start")
                        .with_duration_ms(started.elapsed().as_millis() as u64)
                        .with_data(serde_json::json!({
                            "target": target,
                            "started": true,
                            "detail": msg,
                        })),
                );
            } else {
                println!("{msg}");
            }
        }
        Err(e) => crate::support::cli::fail("DEVICE.TRANSPORT", e),
    }
}

// ─── device.tconn / device.checkserver ─────────────────────────────

/// `hvolt device tconn <[ip:]port> [-r]`: connect for real and record it (hdc `tconn`), or drop
/// the record (hdc `tconn -remove`). `-s/--server` is the hdc `-s [ip:]port` slot: it names the
/// same address the positional argument would, so a script can pass exactly one of them.
pub(crate) fn tconn(
    addr: Option<String>,
    server: Option<String>,
    remove: bool,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = if remove {
        "device.tconn.remove"
    } else {
        "device.tconn"
    };
    match crate::device::tcp::tconn(addr.as_deref(), server.as_deref(), remove) {
        Ok(report) => {
            let envelope = Envelope::new(command)
                .with_duration_ms(elapsed_ms(&started))
                .with_data(tconn_data(&report));
            if json {
                print_envelope(&envelope);
            } else if remove {
                if report.removed {
                    println!("✓ removed {}", report.addr);
                } else {
                    println!("• {} was not connected", report.addr);
                }
            } else {
                println!("✓ connected {}", report.addr);
                if !report.version.is_empty() {
                    println!("  daemon: {}", report.version);
                }
            }
            if !json {
                if let Some(target) = &report.target {
                    println!("  install target: {target}");
                }
            }
            Ok(())
        }
        Err(error) => Err(fail_with(tcp_error(error), command, &started)),
    }
}

/// `hvolt device checkserver`: one opening frame to the daemon, no authentication. A service
/// that does not answer with the hdc banner is refused, so a random open port is not a device.
pub(crate) fn checkserver(server: Option<String>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match crate::device::tcp::checkserver(server.as_deref()) {
        Ok(check) => {
            let envelope = Envelope::new("device.checkserver")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(checkserver_data(&check));
            if json {
                print_envelope(&envelope);
            } else {
                let version = if check.probe.version.is_empty() {
                    "version unknown".to_string()
                } else {
                    check.probe.version.clone()
                };
                println!("✓ device daemon answered at {} ({version})", check.addr);
                println!("  banner: {}", check.probe.banner);
                println!(
                    "  auth_type: {} ({})",
                    check.probe.auth_type,
                    auth_name(check.probe.auth_type)
                );
            }
            Ok(())
        }
        Err(error) => Err(fail_with(tcp_error(error), "device.checkserver", &started)),
    }
}

fn auth_name(auth_type: u32) -> &'static str {
    match auth_type {
        0 => "AUTH_NONE",
        2 => "AUTH_SIGNATURE",
        3 => "AUTH_PUBLICKEY (device wants this host's key)",
        4 => "AUTH_OK (device already trusts this host)",
        _ => "unknown",
    }
}

pub(crate) fn tconn_data(report: &crate::device::tcp::TconnReport) -> serde_json::Value {
    serde_json::json!({
        "addr": report.addr,
        "removed": report.removed,
        "registered_before": report.already_registered,
        "version": report.version,
        "target": report.target,
    })
}

pub(crate) fn checkserver_data(check: &crate::device::tcp::ServerCheck) -> serde_json::Value {
    serde_json::json!({
        "addr": check.addr,
        "reachable": true,
        "version": check.probe.version,
        "banner": check.probe.banner,
        "auth_type": check.probe.auth_type,
        "connect_key": check.probe.connect_key,
    })
}

/// Address typos stay `CLI.USAGE`; registry IO and transport failures keep their own families.
fn tcp_error(error: String) -> Error {
    let family = if error.starts_with("no device address")
        || error.starts_with("device address is empty")
        || error.starts_with("two different addresses")
        || error.starts_with("address ")
        || error.starts_with("looks like a bare IPv6")
    {
        "CLI.USAGE"
    } else if error.starts_with("mkdir ")
        || error.starts_with("write ")
        || error.starts_with("rename ")
        || error.starts_with("encode registry")
    {
        "IO"
    } else {
        "DEVICE.TRANSPORT"
    };
    Error::new(code(family), error)
}

// ─── device.shell ──────────────────────────────────────────────────

/// `hvolt device shell <ARGV…>`: run one command on the device.
///
/// Two input forms are accepted, chosen by the element count. One element is a shell command
/// line sent verbatim to the device's `/bin/sh -c` (so `shell "echo hi"`, pipelines and `&&`
/// behave as in a shell). Two or more elements are an argv whose boundaries are preserved by
/// quoting each element (so `shell echo "a b"` prints `a b`), which real hdc cannot do.
///
/// The typed run reports how the command ended; `--json` answers with the result envelope. The
/// ruling separates three facts: `ok` is hvolt's verdict, `error.stage` says whether hvolt's
/// mechanism or the device failed, and `data.remote_exit` keeps the remote's true status.
///
/// The process exit status follows the code contract, not the remote status: a non-zero remote
/// exit is `DEVICE.REMOTE.NONZERO` (exit 5), never the remote's own number, because 0..255 are
/// hvolt's own codes (7 would read as a timeout, 3 as not-found). The remote's status stays
/// observable in the ✗ line and in `data.remote_exit`. The terminal `Error` goes back through
/// `dispatch`, so the CLI boundary renders the ✗ and the exit status from the same verdict the
/// envelope carries.
pub(crate) fn shell(
    argv: Vec<String>,
    device: Option<String>,
    bundle: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match device_shell(&argv, device.as_deref(), bundle.as_deref()) {
        Ok(run) => {
            let envelope = shell_envelope(&run, elapsed_ms(&started));
            if json {
                print_envelope(&envelope);
            } else {
                print_raw(&run.output);
                if !run.stderr.is_empty() {
                    eprint!("{}", String::from_utf8_lossy(&run.stderr));
                }
            }
            match envelope.error() {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        }
        Err(error) => Err(fail_with(error, "device.shell", &started)),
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
    let failure = if run.sandbox_failed {
        Some(Error::new(
            code("DEVICE.REMOTE"),
            format!(
                "bundle sandbox {} is not reachable on the device; the command did not run",
                run.sandbox.as_deref().unwrap_or("<bundle>")
            ),
        ))
    } else {
        match run.end {
            ShellEnd::Exited(0) => None,
            ShellEnd::Exited(rc) => Some(Error::new(
                code("DEVICE.REMOTE.NONZERO"),
                format!("remote command exited {rc}"),
            )),
            end => Some(end_error(&end, &run.output)),
        }
    };
    if let Some(error) = failure {
        envelope = envelope.fail(error);
    }
    envelope
}

fn device_shell(
    argv: &[String],
    device: Option<&str>,
    bundle: Option<&str>,
) -> Result<crate::device::shell::ShellRun, Error> {
    let (_addr, mut conn) = open_session(device, SHELL_IDLE)?;
    let stop = std::sync::atomic::AtomicBool::new(false);
    let options = crate::device::shell::ShellOptions {
        bundle,
        split_stderr: true,
    };
    crate::device::shell::run_cli_with(&mut conn, argv, options, SHELL_IDLE, &stop)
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
        "stdout": String::from_utf8_lossy(&run.output),
        "stderr": String::from_utf8_lossy(&run.stderr),
        "stdout_bytes": run.output.len(),
        "stderr_bytes": run.stderr.len(),
        // `output` is the historical key: in split mode it is stdout, which is what a caller
        // that ignored stderr always received before the streams were separated.
        "output": String::from_utf8_lossy(&run.output),
        "output_bytes": run.output.len(),
        "split": run.split,
        "sandbox": run.sandbox,
        "sandbox_failed": run.sandbox_failed,
        "trailing_after_exit": run.trailing_after_exit,
    })
}

// ─── device.info ───────────────────────────────────────────────────

/// `hvolt device info`: real device fields, each naming the command that answered it.
pub(crate) fn info(
    sections: crate::device::info::SectionSet,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let (addr, mut conn) = open_session(device.as_deref(), crate::device::info::INFO_IDLE)?;
    let serial = if addr.contains(':') {
        None
    } else {
        Some(addr.clone())
    };
    match crate::device::info::collect(&mut conn, serial.as_deref(), crate::device::info::INFO_IDLE)
    {
        Ok(mut report) => {
            let views = if sections.any() {
                crate::device::info::collect_sections(
                    &mut conn,
                    &sections,
                    crate::device::info::INFO_IDLE,
                )
                .map_err(|error| fail_with(info_error(error), "device.info", &started))?
            } else {
                Vec::new()
            };
            // The parsed readings live in the same `fields` array the base info uses, each
            // naming the hidumper command it came from; a section shape never carries invented
            // numbers, only its raw text.
            crate::device::info::apply_semantics(&mut report, &views);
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
                    if let Some(warning) = &view.warning {
                        println!("  ! {warning}");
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
        Err(error) => Err(fail_with(info_error(error), "device.info", &started)),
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
        InfoError::Usage(_) => "CLI.USAGE",
    };
    Error::new(code(text), error.to_string())
}

// ─── device.process ────────────────────────────────────────────────

/// `hvolt device process`: the device process table, read-only.
pub(crate) fn process(filter: Option<String>, device: Option<String>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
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
        Err(error) => Err(fail_with(process_error(error), "device.process", &started)),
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
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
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
        Err(error) => Err(fail_with(diag_error(error), "device.diag", &started)),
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
    let json = crate::support::cli::json_requested();
    match action {
        crate::support::cli::AppAction::Info {
            bundle,
            user,
            device,
        } => {
            let started = std::time::Instant::now();
            let user = user.unwrap_or(crate::device::appinfo::DEFAULT_USER_ID);
            let idle = crate::device::appinfo::APP_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let info = crate::device::appinfo::info(&mut conn, &bundle, user, idle)
                .map_err(|error| fail_with(app_error(error), "device.app.info", &started))?;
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
            device,
        } => {
            let started = std::time::Instant::now();
            let ability = ability.unwrap_or_else(|| "EntryAbility".to_string());
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let run = crate::device::app_lifecycle::start(&mut conn, &bundle, &ability, idle)
                .map_err(|error| fail_with(lifecycle_error(error), "device.app.start", &started))?;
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
        crate::support::cli::AppAction::ForceStop { bundle, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let run = crate::device::app_lifecycle::force_stop(&mut conn, &bundle, idle).map_err(
                |error| fail_with(lifecycle_error(error), "device.app.force-stop", &started),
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
        crate::support::cli::AppAction::List { device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::appinfo::APP_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let list = crate::device::appinfo::list(&mut conn, idle)
                .map_err(|error| fail_with(app_error(error), "device.app.list", &started))?;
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
        crate::support::cli::AppAction::Install {
            package,
            path,
            replace,
            shared,
            grant,
            user,
            device,
        } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_install::INSTALL_IDLE;
            let packages = crate::device::app_install::plan(package.as_deref(), path.as_deref())
                .map_err(|error| fail_with(install_error(error), "device.app.install", &started))?;
            let options = crate::device::app_install::InstallOptions {
                replace,
                shared,
                grant,
                user,
            };
            crate::device::app_install::check(&packages, &options)
                .map_err(|error| fail_with(install_error(error), "device.app.install", &started))?;
            for package in &packages {
                crate::device::app_install::check_signed(package).map_err(|error| {
                    fail_with(install_error(error), "device.app.install", &started)
                })?;
            }
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let report =
                crate::device::app_install::install(&mut conn, &addr, &packages, &options, idle)
                    .map_err(|error| {
                        fail_with(install_error(error), "device.app.install", &started)
                    })?;
            let envelope = Envelope::new("device.app.install")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_install_data(&report));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ installed {} package(s) on {}",
                    report.packages.len(),
                    report.device
                );
                if !report.options.is_empty() {
                    println!("  options: {}", report.options);
                }
                for (index, package) in report.packages.iter().enumerate() {
                    let digest: String = package.sha256.chars().take(12).collect();
                    println!(
                        "  {} {} bytes sha256={}",
                        package.path, package.bytes, digest
                    );
                    if let Some(output) = report.outputs.get(index) {
                        if !output.trim().is_empty() {
                            println!("  device: {}", output.trim());
                        }
                    }
                }
            }
            Ok(())
        }
        crate::support::cli::AppAction::Uninstall {
            bundle,
            keep_data,
            shared,
            module,
            version,
            user,
            yes,
            device,
        } => {
            let started = std::time::Instant::now();
            // Uninstalling is irreversible on the device (and without `-k` it takes the data
            // with it), so the same confirmation the other destructive leaves require applies
            // here instead of this leaf being the one that does not ask.
            if !yes {
                return Err(fail_with(
                    Error::new(
                        code("CLI.USAGE"),
                        "uninstalling removes the package (and its data, unless -k)",
                    )
                    .hint(crate::support::result::Hint::suggestion(
                        "pass --yes to confirm; -k keeps the bundle data",
                    )),
                    "device.app.uninstall",
                    &started,
                ));
            }
            let idle = crate::device::app_install::INSTALL_IDLE;
            let options = crate::device::app_install::UninstallOptions {
                keep_data,
                shared,
                module,
                version,
                user,
            };
            crate::device::app_install::check_uninstall(&bundle, &options).map_err(|error| {
                fail_with(install_error(error), "device.app.uninstall", &started)
            })?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let run =
                crate::device::app_install::uninstall(&mut conn, &addr, &bundle, &options, idle)
                    .map_err(|error| {
                        fail_with(install_error(error), "device.app.uninstall", &started)
                    })?;
            let envelope = Envelope::new("device.app.uninstall")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(action_data(
                    "uninstall",
                    &run.bundle,
                    None,
                    &run.argv,
                    &run.output,
                ));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ uninstalled {} from {}", run.bundle, run.device);
            }
            Ok(())
        }
        crate::support::cli::AppAction::Clear {
            bundle,
            data,
            user,
            yes,
            device,
        } => {
            // `--data` deletes the app's own directory; the cache clear (`bm clean` without -d)
            // does not, so only the data face asks.
            if data && !yes {
                let started = std::time::Instant::now();
                return Err(fail_with(
                    Error::new(
                        code("CLI.USAGE"),
                        "--data deletes the bundle's data directory",
                    )
                    .hint(crate::support::result::Hint::suggestion(
                        "pass --yes to confirm; without --data only the cache is cleared",
                    )),
                    "device.app.clear",
                    &started,
                ));
            }
            app_bm_leaf(
                crate::device::app_bm::BmAction::Clean { data },
                bundle,
                user,
                device,
            )
        }
        crate::support::cli::AppAction::Enable {
            bundle,
            ability,
            user,
            device,
        } => app_bm_leaf(
            crate::device::app_bm::BmAction::Enable { ability },
            bundle,
            user,
            device,
        ),
        crate::support::cli::AppAction::Disable {
            bundle,
            ability,
            user,
            device,
        } => app_bm_leaf(
            crate::device::app_bm::BmAction::Disable { ability },
            bundle,
            user,
            device,
        ),
        crate::support::cli::AppAction::DumpDependencies {
            bundle,
            module,
            device,
        } => app_bm_leaf(
            crate::device::app_bm::BmAction::DumpDependencies { module },
            bundle,
            None,
            device,
        ),
        crate::support::cli::AppAction::Quickfix {
            query,
            remove,
            bundle,
            files,
            debug,
            target,
            overwrite,
            device,
        } => app_bm_quickfix(
            query, remove, bundle, files, debug, target, overwrite, device,
        ),
        crate::support::cli::AppAction::Compile {
            mode,
            reset,
            all,
            bundle,
            device,
        } => {
            let bundle_text = bundle.unwrap_or_default();
            if !all && bundle_text.is_empty() {
                let error = crate::device::app_bm::BmError::Usage(
                    "device app compile needs <BUNDLE> or --all (with --reset)".to_string(),
                );
                let started = std::time::Instant::now();
                return Err(fail_with(bm_error(error), "device.app.compile", &started));
            }
            if mode.is_none() && !reset {
                let error = crate::device::app_bm::BmError::Usage(
                    "device app compile needs --mode <MODE> <BUNDLE> or --reset <BUNDLE>"
                        .to_string(),
                );
                let started = std::time::Instant::now();
                return Err(fail_with(bm_error(error), "device.app.compile", &started));
            }
            app_bm_leaf_named(
                "device.app.compile",
                crate::device::app_bm::BmAction::Compile { mode, reset, all },
                bundle_text,
                None,
                device,
            )
        }
        crate::support::cli::AppAction::CopyAp {
            bundle,
            all,
            device,
        } => {
            let bundle_text = bundle.unwrap_or_default();
            if !all && bundle_text.is_empty() {
                let error = crate::device::app_bm::BmError::Usage(
                    "device app copy-ap needs <BUNDLE> or --all".to_string(),
                );
                let started = std::time::Instant::now();
                return Err(fail_with(bm_error(error), "device.app.copy-ap", &started));
            }
            app_bm_leaf_named(
                "device.app.copy-ap",
                crate::device::app_bm::BmAction::CopyAp { all },
                bundle_text,
                None,
                device,
            )
        }
        crate::support::cli::AppAction::DumpShared {
            bundle,
            all,
            device,
        } => {
            let bundle_text = bundle.unwrap_or_default();
            if !all && bundle_text.is_empty() {
                let error = crate::device::app_bm::BmError::Usage(
                    "device app dump-shared needs <BUNDLE> or --all".to_string(),
                );
                let started = std::time::Instant::now();
                return Err(fail_with(
                    bm_error(error),
                    "device.app.dump-shared",
                    &started,
                ));
            }
            app_bm_leaf_named(
                "device.app.dump-shared",
                crate::device::app_bm::BmAction::DumpShared { all },
                bundle_text,
                None,
                device,
            )
        }
        crate::support::cli::AppAction::DumpOverlay {
            bundle,
            module,
            target_module,
            user,
            device,
        } => app_bm_leaf_named(
            "device.app.dump-overlay",
            crate::device::app_bm::BmAction::DumpOverlay {
                module,
                target_module,
            },
            bundle,
            user,
            device,
        ),
        crate::support::cli::AppAction::DumpTargetOverlay {
            bundle,
            module,
            user,
            device,
        } => app_bm_leaf_named(
            "device.app.dump-target-overlay",
            crate::device::app_bm::BmAction::DumpTargetOverlay { module },
            bundle,
            user,
            device,
        ),
        crate::support::cli::AppAction::Attach { bundle, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            crate::device::app_lifecycle::check_name("bundle", &bundle).map_err(|error| {
                fail_with(lifecycle_error(error), "device.app.attach", &started)
            })?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let run = crate::device::app_lifecycle::attach(&mut conn, &bundle, idle).map_err(
                |error| fail_with(lifecycle_error(error), "device.app.attach", &started),
            )?;
            let _ = addr;
            let envelope = Envelope::new("device.app.attach")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_lifecycle_data(&run));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ attached {} for debugging", run.bundle);
            }
            Ok(())
        }
        crate::support::cli::AppAction::Detach { bundle, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            crate::device::app_lifecycle::check_name("bundle", &bundle).map_err(|error| {
                fail_with(lifecycle_error(error), "device.app.detach", &started)
            })?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let run = crate::device::app_lifecycle::detach(&mut conn, &bundle, idle).map_err(
                |error| fail_with(lifecycle_error(error), "device.app.detach", &started),
            )?;
            let _ = addr;
            let envelope = Envelope::new("device.app.detach")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_lifecycle_data(&run));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ detached {} from debugging", run.bundle);
            }
            Ok(())
        }
        crate::support::cli::AppAction::AppDebug {
            bundle,
            persist,
            cancel,
            get,
            device,
        } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            crate::device::app_lifecycle::check_appdebug(bundle.as_deref(), persist, cancel, get)
                .map_err(|error| {
                fail_with(
                    lifecycle_error(error),
                    "device.app.appdebug",
                    &started,
                )
            })?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let run = crate::device::app_lifecycle::appdebug(
                &mut conn,
                bundle.as_deref(),
                persist,
                cancel,
                get,
                idle,
            )
            .map_err(|error| fail_with(lifecycle_error(error), "device.app.appdebug", &started))?;
            let _ = addr;
            let envelope = Envelope::new("device.app.appdebug")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_lifecycle_data(&run));
            if json {
                print_envelope(&envelope);
            } else if get {
                match run.debug_state {
                    Some(state) => println!(
                        "✓ appdebug waiting: bundle={} persist={}",
                        state.bundle.as_deref().unwrap_or("-"),
                        state
                            .persist
                            .map(|persist| persist.to_string())
                            .unwrap_or_else(|| "-".to_string())
                    ),
                    None => println!("{}", run.output.trim()),
                }
            } else if cancel {
                println!("✓ appdebug waiting state canceled");
            } else {
                println!("✓ appdebug set for {}", run.bundle);
            }
            Ok(())
        }
        crate::support::cli::AppAction::SendMemoryLevel { pid, level, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::app_lifecycle::LIFECYCLE_IDLE;
            crate::device::app_lifecycle::check_memory_level(level).map_err(|error| {
                fail_with(
                    lifecycle_error(error),
                    "device.app.send-memory-level",
                    &started,
                )
            })?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let run = crate::device::app_lifecycle::send_memory_level(&mut conn, pid, level, idle)
                .map_err(|error| {
                    fail_with(
                        lifecycle_error(error),
                        "device.app.send-memory-level",
                        &started,
                    )
                })?;
            let _ = addr;
            let envelope = Envelope::new("device.app.send-memory-level")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(app_lifecycle_data(&run));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ sent memory level {} to pid {}",
                    run.level.unwrap_or(level),
                    run.pid.unwrap_or(pid)
                );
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

/// The `device.app.lifecycle.data` payload every app action leaf answers with: what ran, the
/// exact argv and the device's own text.
pub(crate) fn action_data(
    action: &str,
    bundle: &str,
    ability: Option<&str>,
    argv: &[String],
    output: &str,
) -> serde_json::Value {
    serde_json::json!({
        "action": action,
        "bundle": bundle,
        "ability": ability,
        "argv": argv,
        "ok": true,
        "output": output,
    })
}

pub(crate) fn app_lifecycle_data(
    run: &crate::device::app_lifecycle::LifecycleRun,
) -> serde_json::Value {
    action_data(
        run.action.as_str(),
        &run.bundle,
        run.ability.as_deref(),
        &run.argv,
        &run.output,
    )
}

/// The `push.data` payload for `device.app.install`: install verdict, target and packages.
pub(crate) fn app_install_data(
    report: &crate::device::app_install::InstallReport,
) -> serde_json::Value {
    let packages: Vec<serde_json::Value> = report
        .packages
        .iter()
        .map(|package| {
            serde_json::json!({
                "path": package.path,
                "bytes": package.bytes,
                "sha256": package.sha256,
                "bundle": package.bundle,
                "version": serde_json::Value::Null,
            })
        })
        .collect();
    serde_json::json!({
        "installed": true,
        "device": report.device,
        "count": packages.len(),
        "bytes": report.total_bytes(),
        "packages": packages,
    })
}

/// One `bm` write/read leaf: run it, report the device text or the exact refusal.
fn app_bm_leaf(
    action: crate::device::app_bm::BmAction,
    bundle: String,
    user: Option<u32>,
    device: Option<String>,
) -> Result<(), Error> {
    app_bm_leaf_named("device.app.bm", action, bundle, user, device)
}

/// The same body under the leaf's own command id (`device.app.compile` etc.), so the envelope
/// and the registry row agree for the leaves added by DEV-19.
fn app_bm_leaf_named(
    command: &'static str,
    action: crate::device::app_bm::BmAction,
    bundle: String,
    user: Option<u32>,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let idle = crate::device::appinfo::APP_IDLE;
    crate::device::app_bm::validate(&action, &bundle)
        .map_err(|error| fail_with(bm_error(error), command, &started))?;
    let (addr, mut conn) = open_session(device.as_deref(), idle)?;
    let run = crate::device::app_bm::run(&mut conn, &action, &bundle, user, idle)
        .map_err(|error| fail_with(bm_error(error), command, &started))?;
    let _ = addr;
    let output_text = run.output.clone();
    let envelope = Envelope::new(command)
        .with_duration_ms(elapsed_ms(&started))
        .with_data(action_data(
            run.action,
            &run.bundle,
            None,
            &run.argv,
            &run.output,
        ));
    if json {
        print_envelope(&envelope);
    } else if action.is_read_only() {
        println!("{}", output_text.trim());
    } else if run.bundle.is_empty() {
        println!("✓ {}", run.action);
    } else {
        println!("✓ {} {}", run.action, run.bundle);
    }
    Ok(())
}

/// `device app quickfix`: one of the three hand-parsed shapes (`-q`, `-r`, `-a -f`).
#[allow(clippy::too_many_arguments)]
fn app_bm_quickfix(
    query: bool,
    remove: bool,
    bundle: Option<String>,
    files: Vec<String>,
    debug: bool,
    target: Option<String>,
    overwrite: bool,
    device: Option<String>,
) -> Result<(), Error> {
    use crate::device::app_bm::{BmAction, BmError, QuickfixAction};
    let started = std::time::Instant::now();
    let command = "device.app.quickfix";
    let modes = usize::from(query) + usize::from(remove) + usize::from(!files.is_empty());
    if modes != 1 {
        let error = BmError::Usage(
            "device app quickfix takes exactly one of --query, --remove or --file".to_string(),
        );
        return Err(fail_with(bm_error(error), command, &started));
    }
    let action = if query {
        QuickfixAction::Query
    } else if remove {
        QuickfixAction::Remove
    } else {
        QuickfixAction::Apply {
            files,
            target,
            debug,
            overwrite,
        }
    };
    let bundle = bundle.unwrap_or_default();
    if matches!(action, QuickfixAction::Query | QuickfixAction::Remove) && bundle.is_empty() {
        let error = BmError::Usage(
            "device app quickfix --query/--remove needs --bundle <BUNDLE>".to_string(),
        );
        return Err(fail_with(bm_error(error), command, &started));
    }
    app_bm_leaf_named(command, BmAction::Quickfix(action), bundle, None, device)
}

/// `device monkey …`: one bounded `wukong exec` run.
///
/// The injection licence is a value, not a flag read late: `plan` mints none by itself, so the
/// refusal below happens before `open_session` and therefore before any device contact.
#[allow(clippy::too_many_arguments)]
fn monkey(
    spec: crate::device::wukong::MonkeySpec,
    allow_input: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = "device.monkey";
    let mut grant = crate::device::wukong::InjectionGrant::from_flag(allow_input);
    let plan = match crate::device::wukong::plan(&spec, grant.as_ref()) {
        Ok(plan) => plan,
        Err(error) => return Err(fail_with(monkey_error(error), command, &started)),
    };
    let mut grant = match grant.take() {
        Some(grant) => grant,
        None => {
            let error = crate::device::wukong::MonkeyError::Refused(
                "wukong exec injects input; pass --allow-input to grant this one run".to_string(),
            );
            return Err(fail_with(monkey_error(error), command, &started));
        }
    };
    // The idle budget covers the run's own bound: the tool prints only when it finishes.
    let bound = plan
        .duration_s
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(1));
    let idle = Duration::from_secs(60).max(bound) + Duration::from_secs(60);
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let run = crate::device::wukong::execute(&mut conn, &plan, &mut grant, idle)
        .map_err(|error| fail_with(monkey_error(error), command, &started))?;
    let data = serde_json::json!({
        "schema": "hvolt.monkey/v1",
        "bundle": run.bundle,
        "argv": run.argv,
        "report_dir": run.report_dir,
        "ok": true,
        "output": run.output,
        "iterations": plan.iterations,
        "duration_s": plan.duration_s,
        "seed": plan.seed,
        "interval_ms": plan.interval_ms,
        "screenshots": plan.screenshots,
        "bw_check": plan.bw_check,
    });
    if json {
        let envelope = Envelope::new(command)
            .with_duration_ms(elapsed_ms(&started))
            .with_data(data);
        print_envelope(&envelope);
    } else {
        println!(
            "✓ monkey {} ({})",
            plan.bundle,
            plan.iterations
                .map(|iterations| format!("{iterations} iterations"))
                .unwrap_or_else(|| format!("{}s", plan.duration_s.unwrap_or(0)))
        );
        println!("  report: {}", run.report_dir);
    }
    Ok(())
}

fn monkey_error(error: crate::device::wukong::MonkeyError) -> Error {
    use crate::device::wukong::MonkeyError;
    let code_name = match &error {
        MonkeyError::Usage(_) => "CLI.USAGE",
        // A run without the explicit licence is refused at plan time; that is a usage boundary,
        // not a device failure.
        MonkeyError::Refused(_) => "CLI.USAGE",
        MonkeyError::Transport(_) => "DEVICE.TRANSPORT",
        MonkeyError::Remote(_) => "DEVICE.REMOTE",
        MonkeyError::Permission(_) => "DEVICE.PERMISSION",
    };
    Error::new(code(code_name), error.to_string())
}

fn install_error(error: crate::device::app_install::InstallError) -> Error {
    use crate::device::app_install::InstallError;
    let code_name = match &error {
        InstallError::Usage(_) => "CLI.USAGE",
        InstallError::NotFound(_) => "DEVICE.NOT_FOUND",
        InstallError::Transport(_) => "DEVICE.TRANSPORT",
        InstallError::Remote(_) => "DEVICE.REMOTE",
        InstallError::Permission(_) => "DEVICE.PERMISSION",
    };
    Error::new(code(code_name), error.to_string())
}

fn bm_error(error: crate::device::app_bm::BmError) -> Error {
    use crate::device::app_bm::BmError;
    let code_name = match &error {
        BmError::Usage(_) => "CLI.USAGE",
        BmError::Transport(_) => "DEVICE.TRANSPORT",
        BmError::Remote(_) => "DEVICE.REMOTE",
        BmError::Permission(_) => "DEVICE.PERMISSION",
        // The device's `bm` does not carry the subcommand (user-version ROM, older tool); the
        // device's own sentence travels in the message.
        BmError::Unsupported(_) => "DEVICE.NOT_FOUND",
    };
    Error::new(code(code_name), error.to_string())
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
            // Only the fields the device actually listed: a key that is absent says "the
            // listing did not carry it", which a null cannot say any better.
            let mut row_out = serde_json::Map::new();
            row_out.insert("bundle".to_string(), serde_json::json!(row.bundle));
            if let Some(version_code) = row.version_code {
                row_out.insert("version_code".to_string(), serde_json::json!(version_code));
            }
            if let Some(uid) = row.uid {
                row_out.insert("uid".to_string(), serde_json::json!(uid));
            }
            serde_json::Value::Object(row_out)
        })
        .collect();
    serde_json::json!({
        "count": bundles.len(),
        "bundles": bundles,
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
pub(crate) fn device_list(
    verbose: bool,
    no_probe: bool,
    scan: Option<String>,
    scan_timeout_ms: Option<u64>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    // The scan plan is validated before the registry is even read: a /8 typo is a usage error,
    // not sixteen million probes.
    let scan_plan = match &scan {
        Some(spec) => Some(
            crate::device::tcp::parse_scan(spec, crate::device::tcp::DEFAULT_PORT)
                .map_err(|text| Error::new(code("CLI.USAGE"), text))?,
        ),
        None => None,
    };
    let list = crate::device::registry::list_state_with_probe(!no_probe);
    let scan_report = match &scan_plan {
        Some(plan) => {
            let budget = scan_timeout_ms
                .map(Duration::from_millis)
                .unwrap_or(crate::device::tcp::SCAN_BUDGET);
            Some((*plan, budget, crate::device::tcp::scan_subnet(plan, budget)))
        }
        None => None,
    };
    if json {
        let mut data = list_data(&list);
        if let Some((plan, budget, hits)) = &scan_report {
            data["scan"] = scan_data(plan, *budget, hits);
        }
        let envelope = Envelope::new("device.list")
            .with_duration_ms(elapsed_ms(&started))
            .with_data(data);
        print_envelope(&envelope);
        return Ok(());
    }
    crate::device::registry::list_text(&list);
    if verbose {
        for line in crate::device::registry::verbose_lines(&list) {
            println!("{line}");
        }
    }
    if let Some((_, _, hits)) = &scan_report {
        println!("scan: {} daemon(s)", hits.len());
        for hit in hits {
            println!(
                "{}\t{}",
                hit.addr,
                if hit.version.is_empty() {
                    "hdc daemon (version not reported)"
                } else {
                    hit.version.as_str()
                }
            );
        }
    }
    Ok(())
}

/// The `device.list.data.scan` object: what the scan covered and the daemons it found.
fn scan_data(
    plan: &crate::device::tcp::ScanPlan,
    budget: Duration,
    hits: &[crate::device::tcp::ScanHit],
) -> serde_json::Value {
    serde_json::json!({
        "network": format!("{}/{}", plan.network, plan.prefix),
        "port": plan.port,
        "budget_ms": budget.as_millis() as u64,
        "count": hits.len(),
        "devices": hits
            .iter()
            .map(|hit| serde_json::json!({ "addr": hit.addr, "version": hit.version }))
            .collect::<Vec<serde_json::Value>>(),
    })
}

pub(crate) fn list_data(list: &crate::device::registry::DeviceList) -> serde_json::Value {
    let devices: Vec<serde_json::Value> = list
        .devices
        .iter()
        .map(|device| {
            serde_json::json!({
                // The address the transport dials (`192.168.3.5:8710`, or a USB serial). The
                // hardware serial number is `device.info.data.serial`; one name for one fact.
                "address": device.serial,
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
    let tcp_count = list
        .devices
        .iter()
        .filter(|device| device.source == "tcp")
        .count();
    serde_json::json!({
        "count": devices.len(),
        "usb_count": usb_count,
        "tcp_count": tcp_count,
        "devices": devices,
        "target": list.target,
        "target_source": list.target.as_ref().map(|_| "config"),
    })
}

// ─── device.capture ────────────────────────────────────────────────

/// `hvolt device capture`: one PNG screenshot, a manifest, never an overwrite.
pub(crate) fn capture(
    out: Option<std::path::PathBuf>,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let path = out.unwrap_or_else(default_capture_path);
    if path.exists() {
        let error = Error::new(
            code("CLI.USAGE"),
            format!("refusing to overwrite an existing file: {}", path.display()),
        );
        return Err(fail_with(error, "device.capture", &started));
    }
    let idle = crate::device::capture::CAPTURE_IDLE;
    let (addr, mut conn) = open_session(device.as_deref(), idle)?;
    let _ = addr;
    let remote = format!("/data/local/tmp/hvolt-cap-{}.png", std::process::id());
    let shot = crate::device::capture::capture(&mut conn, &remote, &path, idle)
        .map_err(|error| fail_with(capture_error(error), "device.capture", &started))?;
    // A capture writes two files; the envelope names both as artifacts so a consumer does not
    // have to read `data` to find out what landed on disk.
    let envelope = Envelope::new("device.capture")
        .with_duration_ms(elapsed_ms(&started))
        .with_data(capture_data(&shot))
        .with_artifact(Artifact::new(shot.path.display().to_string(), shot.bytes))
        .with_artifact(Artifact::new(
            shot.manifest_path.display().to_string(),
            std::fs::metadata(&shot.manifest_path)
                .map(|meta| meta.len())
                .unwrap_or(0),
        ));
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
    let json = crate::support::cli::json_requested();
    match action {
        crate::support::cli::PerfAction::Hlist {
            device,
            record,
            stat,
            dump,
            report,
            app,
            pid,
            duration,
            events,
            file,
            compress,
            out,
            system_wide,
            control,
        } => {
            let started = std::time::Instant::now();
            let op = if record {
                crate::device::perf_hiperf::HiperfOp::Record
            } else if stat {
                crate::device::perf_hiperf::HiperfOp::Stat
            } else if dump.is_some() {
                crate::device::perf_hiperf::HiperfOp::Dump
            } else if report.is_some() {
                crate::device::perf_hiperf::HiperfOp::Report
            } else {
                crate::device::perf_hiperf::HiperfOp::List
            };
            // `--dump FILE` / `--report FILE` are the file slots; the rest needs no file.
            let device_file = dump.or(report).or(file);
            if op == crate::device::perf_hiperf::HiperfOp::List
                && app.is_none()
                && pid.is_none()
                && duration.is_none()
                && events.is_none()
                && device_file.is_none()
                && !compress
                && out.is_none()
                && !system_wide
                && control.is_none()
            {
                // The plain enumeration keeps its original code path and payload byte for byte.
                let idle = crate::device::perf_hlist::HLIST_IDLE;
                let (addr, mut conn) = open_session(device.as_deref(), idle)?;
                let _ = addr;
                let report =
                    crate::device::perf_hlist::collect(&mut conn, idle).map_err(|error| {
                        fail_with(hlist_error(error), "device.perf.hlist", &started)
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
                return Ok(());
            }
            let request = crate::device::perf_hiperf::HiperfRequest::validate_with(
                crate::device::perf_hiperf::HiperfInputs {
                    op,
                    app,
                    pid,
                    duration_s: duration,
                    events,
                    file: device_file,
                    compress,
                    out,
                },
                system_wide,
                control,
            )
            .map_err(|error| fail_with(hiperf_error(error), "device.perf.hlist", &started))?;
            let idle = crate::device::perf_hiperf::HIPERF_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let mut progress = |sent: u64, total: u64| {
                eprintln!("{}", progress_line("pulling perf.data", sent, total));
            };
            let report =
                crate::device::perf_hiperf::collect(&mut conn, &request, idle, &mut progress)
                    .map_err(|error| {
                        fail_with(hiperf_error(error), "device.perf.hlist", &started)
                    })?;
            let envelope = Envelope::new("device.perf.hlist")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(hiperf_data(&report));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ {} ({})", report.source, report.argv.join(" "));
                for category in &report.groups {
                    println!("  [{}]", category.name);
                    for line in &category.lines {
                        println!("    {line}");
                    }
                }
                if !report.unsupported.is_empty() {
                    for warning in &report.unsupported {
                        println!("  ! {warning}");
                    }
                }
                if report.op == crate::device::perf_hiperf::HiperfOp::Stat
                    && crate::device::perf_hiperf::all_counters_zero(&report)
                {
                    eprintln!(
                        "! every counter read 0: this is not a usable sample (see DEV-15 audit)"
                    );
                }
                if report.op == crate::device::perf_hiperf::HiperfOp::List
                    || report.op == crate::device::perf_hiperf::HiperfOp::Dump
                    || report.op == crate::device::perf_hiperf::HiperfOp::Report
                {
                    for line in report.raw_text.lines().take(40) {
                        println!("  {line}");
                    }
                    if report.raw_text.lines().count() > 40 {
                        println!("  … (full text in --json)");
                    }
                }
                if let Some(recorded) = &report.recorded {
                    println!(
                        "  {} {} bytes, removed from the device: {}",
                        recorded.device_path, recorded.bytes, recorded.removed
                    );
                    if let Some(path) = &recorded.local_path {
                        println!("  local: {}", path.display());
                    }
                }
            }
            Ok(())
        }
        crate::support::cli::PerfAction::Sp {
            samples,
            metrics,
            bundle,
            out,
            device,
        } => {
            let started = std::time::Instant::now();
            let request =
                crate::device::perf_sp::SpRequest::new(samples, &metrics, bundle.as_deref())
                    .map_err(|error| fail_with(perf_sp_error(error), "device.perf.sp", &started))?;
            let idle = crate::device::perf_sp::SP_IDLE;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let path = out.unwrap_or_else(default_perf_sp_path);
            let series = crate::device::perf_sp::collect(&mut conn, &request, &path, idle)
                .map_err(|error| fail_with(perf_sp_error(error), "device.perf.sp", &started))?;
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
                println!(
                    "  metrics: {}{}",
                    request.metric_names().join(","),
                    request
                        .bundle
                        .as_deref()
                        .map(|bundle| format!(" (bundle {bundle})"))
                        .unwrap_or_default()
                );
                // Every per-metric reading is in the series file (`path`); the envelope keeps the
                // frozen `device.perf.sp.data` shape, whose samples carry the CPU slice only.
                println!("  series keys: {}", series.raw_keys.join(","));
                println!("  csv cleaned: {}", crate::device::perf_sp::SP_CSV);
            }
            Ok(())
        }
        crate::support::cli::PerfAction::Sample {
            duration,
            interval,
            out,
            csv,
            device,
        } => {
            let started = std::time::Instant::now();
            let request = crate::device::perf::PerfRequest::new(duration, interval)
                .map_err(|error| fail_with(perf_error(error), "device.perf", &started))?;
            let idle = request.idle();
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let path = out.unwrap_or_else(default_perf_path);
            let csv_path = csv.then(|| std::path::PathBuf::from(format!("{}.csv", path.display())));
            let series =
                crate::device::perf::run(&mut conn, &request, &path, csv_path.as_deref(), idle)
                    .map_err(|error| fail_with(perf_error(error), "device.perf", &started))?;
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
        "path": series.path.display().to_string(),
        "bytes": series.bytes,
        "sha256": series.sha256,
        "manifest_path": series.manifest_path.display().to_string(),
        "manifest_sha256": series.manifest_sha256,
        "cleanup_verified": true,
    })
}

pub(crate) fn media(action: crate::support::cli::MediaAction) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    match action {
        crate::support::cli::MediaAction::Ls { path, device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::media_ls::MEDIA_IDLE;
            let path =
                path.unwrap_or_else(|| crate::device::media_ls::MEDIA_DEFAULT_PATH.to_string());
            let guarded = crate::device::media_ls::check_path(&path)
                .map_err(|error| fail_with(media_error(error), "device.media.ls", &started))?;
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let listing = crate::device::media_ls::collect(&mut conn, &guarded, idle)
                .map_err(|error| fail_with(media_error(error), "device.media.ls", &started))?;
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
        crate::support::cli::MediaAction::Query {
            display_name,
            path,
            uri,
            device,
        } => media_query(display_name, path, uri, device),
        crate::support::cli::MediaAction::Delete { uri, device } => media_delete(uri, device),
        crate::support::cli::MediaAction::Export {
            target,
            dest,
            device,
        } => media_export(target, dest, device),
        crate::support::cli::MediaAction::Import {
            local,
            album,
            uid,
            device,
        } => media_import(local, album, uid, device),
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

/// `device media delete <URI>`: delete one asset by its library uri (`mediatool delete`).
fn media_delete(uri: String, device: Option<String>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = "device.media.delete";
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let guarded = crate::device::media_ops::check_asset_uri(&uri)
        .map_err(|error| tool_failure(error, command, &started))?;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let result = crate::device::media_ops::delete(&mut conn, &guarded, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    let envelope = Envelope::new(command)
        .with_duration_ms(elapsed_ms(&started))
        .with_data(crate::device::media_ops::delete_data(&result));
    if json {
        print_envelope(&envelope);
    } else {
        println!("✓ deleted {}", result.uri);
        println!("  {}", result.answer);
    }
    Ok(())
}

/// `device media export <MEDIA-TARGET> <DEST>`: export one asset to `/data/local/tmp`.
fn media_export(target: String, dest: String, device: Option<String>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = "device.media.export";
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let target = crate::device::media_ops::check_export_target(&target)
        .map_err(|error| tool_failure(error, command, &started))?;
    let dest = crate::device::media_ops::check_export_dest(&dest)
        .map_err(|error| tool_failure(error, command, &started))?;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let result = crate::device::media_ops::export(&mut conn, &target, &dest, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    let envelope = Envelope::new(command)
        .with_duration_ms(elapsed_ms(&started))
        .with_data(crate::device::media_ops::export_data(&result));
    if json {
        print_envelope(&envelope);
    } else {
        println!(
            "✓ exported {} → {} ({} file{})",
            result.target,
            result.dest,
            result.files.len(),
            if result.files.len() == 1 { "" } else { "s" }
        );
        for file in &result.files {
            println!("  {file}");
        }
    }
    Ok(())
}

/// `device media import <LOCAL>`: the documented media-library import channel
/// (`hdc file send` into `/mnt/data/<uid>/media_fuse/Photo/`), then the registration query.
fn media_import(
    local: String,
    album: Option<String>,
    uid: Option<u32>,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = "device.media.import";
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let local = local.trim().to_string();
    let path = std::path::Path::new(&local);
    let metadata = std::fs::metadata(path).map_err(|error| {
        fail_with(
            Error::new(code("IO"), format!("stat {local}: {error}")),
            command,
            &started,
        )
    })?;
    if !metadata.is_file() {
        return Err(fail_with(
            Error::new(code("CLI.USAGE"), format!("not a regular file: {local}")),
            command,
            &started,
        ));
    }
    if metadata.len() == 0 {
        return Err(fail_with(
            Error::new(
                code("CLI.USAGE"),
                format!("refusing to import an empty file: {local}"),
            ),
            command,
            &started,
        ));
    }
    let filename = crate::device::media_ops::check_import_name(&local)
        .map_err(|error| tool_failure(error, command, &started))?;
    let album = crate::device::media_ops::check_album(album.as_deref())
        .map_err(|error| tool_failure(error, command, &started))?;
    let (_, mut conn) = open_session(device.as_deref(), FILE_PUSH_IDLE)?;
    let root = crate::device::media_ops::resolve_media_root(&mut conn, uid, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    let remote = crate::device::media_ops::import_remote_path(&root, album.as_deref(), &filename);
    let options = crate::device::file::PushOptions {
        bundle: None,
        hold_timestamp: false,
        compress: false,
        mode_sync: false,
        client_cwd: None,
        verify_size: true,
    };
    let mut progress = ProgressPrinter::new(&filename, !json);
    let mut update = |sent: u64, total: u64| progress.update(sent, total);
    let report = crate::device::file::push(&mut conn, path, &remote, &options, &mut update)
        .map_err(file_error)?;
    progress.finish();
    // Registration is the second half of the documented import: confirm the library indexed the
    // display name. A miss is reported, not turned into a failed transfer.
    let (registered, uri, query_note) = match crate::device::doc_tools::media_query(
        &mut conn,
        &filename,
        crate::device::doc_tools::MediaQueryMode::Uri,
        idle,
    ) {
        Ok(result) => (true, result.uris.first().cloned(), None),
        Err(error) => (false, None, Some(error.to_string())),
    };
    let import = crate::device::media_ops::MediaImport {
        local,
        filename: filename.clone(),
        album: album.clone(),
        root: root.clone(),
        remote: remote.clone(),
        bytes: report.bytes,
        sha256: report.sha256.clone(),
        registered,
        uri: uri.clone(),
        query_note: query_note.clone(),
    };
    let envelope = Envelope::new(command)
        .with_duration_ms(elapsed_ms(&started))
        .with_data(crate::device::media_ops::import_data(&import));
    if json {
        print_envelope(&envelope);
    } else {
        println!(
            "✓ imported {} → {remote} ({} bytes)",
            import.local, report.bytes
        );
        if registered {
            match &uri {
                Some(uri) => println!("  registered: {uri}"),
                None => println!("  registered: yes"),
            }
        } else {
            println!(
                "  registered: no ({})",
                query_note.as_deref().unwrap_or("query miss")
            );
            println!(
                "  the file was transferred; re-check with `device media query {filename} -u`"
            );
        }
    }
    Ok(())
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

/// The payload for one non-list `hiperf` operation. It keeps the frozen
/// `device.perf.hlist.data` shape (no new shape this batch): `source`/`argv`/`raw_text` carry the
/// device's own answer, and a parsed table becomes one category whose `events` are its rows.
pub(crate) fn hiperf_data(report: &crate::device::perf_hiperf::HiperfReport) -> serde_json::Value {
    let categories: Vec<serde_json::Value> = report
        .groups
        .iter()
        .map(|group| {
            serde_json::json!({
                "name": group.name,
                "count": group.lines.len(),
                "events": group.lines,
            })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.perf.hiperf/v1",
        "source": report.source,
        "argv": report.argv,
        "raw_count": report.raw_count,
        "categories": categories,
        "unsupported": report.unsupported,
        "truncated": report.truncated,
        "raw_text": report.raw_text,
    })
}

fn hiperf_error(error: crate::device::perf_hiperf::HiperfError) -> Error {
    use crate::device::perf_hiperf::HiperfError;
    let code_name = match &error {
        HiperfError::Usage(_) => "CLI.USAGE",
        HiperfError::Transport(_) => "DEVICE.TRANSPORT",
        HiperfError::Remote(_) => "DEVICE.REMOTE",
        HiperfError::Permission(_) => "DEVICE.PERMISSION",
        HiperfError::Protocol(_) => "DEVICE.REMOTE",
        HiperfError::Io(_) => "IO",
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
    let json = crate::support::cli::json_requested();
    match action {
        UiAction::Dump {
            out,
            device,
            bundle,
            window,
        } => {
            let started = std::time::Instant::now();
            let (addr, mut conn) = open_session(device.as_deref(), crate::device::ui::UI_IDLE)?;
            let _ = addr;
            let remote = format!("/data/local/tmp/hvolt-ui-{}.json", std::process::id());
            let path = out.unwrap_or_else(default_ui_path);
            let target = ui_target(bundle, window);
            let dump = crate::device::ui::dump_targeted(
                &mut conn,
                &remote,
                &path,
                crate::device::ui::UI_IDLE,
                &target,
            )
            .map_err(|error| fail_with(ui_error(error), "device.ui", &started))?;
            let envelope = Envelope::new("device.ui")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(ui_data(&dump))
                .with_artifact(Artifact::new(
                    dump.raw_path.display().to_string(),
                    dump.bytes,
                ));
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
                if !target.is_focused() {
                    println!("  target: {}", ui_target_label(&target));
                }
                if dump.summary.truncated {
                    println!(
                        "  (summary keeps the first {} nodes; the raw export keeps all)",
                        crate::device::ui::MAX_SUMMARY_NODES
                    );
                }
            }
            Ok(())
        }
        UiAction::Test {
            text,
            node_type,
            resource_id,
            exists,
            absent,
            out,
            device,
            assertions,
            match_mode,
            timeout_ms,
            interval_ms,
            bundle,
            window,
        } => {
            let started = std::time::Instant::now();
            let command = "device.ui.test";
            let target = ui_target(bundle, window);
            let mode = match match_mode.as_deref() {
                None => crate::device::ui_assert::TextMode::Contains,
                Some(text) => match crate::device::ui_assert::TextMode::parse(text) {
                    Some(mode) => mode,
                    None => {
                        return Err(fail_with(
                            Error::new(
                                code("CLI.USAGE"),
                                format!("unknown --match {text:?}: use contains|exact|regex"),
                            ),
                            command,
                            &started,
                        ))
                    }
                },
            };
            let timeout = Duration::from_millis(timeout_ms.unwrap_or(0));
            let interval = Duration::from_millis(
                interval_ms
                    .unwrap_or(crate::device::ui_assert::DEFAULT_INTERVAL.as_millis() as u64),
            );
            // The plan is fixed before the device is touched: a suite that names an action is
            // refused here, so nothing can reach the input face even on a later step.
            let (plan, single) = match assertions {
                Some(path) => {
                    let bytes = std::fs::read(&path).map_err(|error| {
                        fail_with(
                            Error::new(
                                code("IO"),
                                format!("read suite {}: {error}", path.display()),
                            ),
                            command,
                            &started,
                        )
                    })?;
                    let suite = crate::device::ui_assert::parse_suite(
                        &bytes,
                        crate::device::ui_assert::SuiteFormat::of(&path),
                    )
                    .map_err(|error| {
                        fail_with(
                            Error::new(code(error.code), error.to_string()),
                            command,
                            &started,
                        )
                    })?;
                    let plan = suite.plan().map_err(|error| {
                        fail_with(
                            Error::new(code(error.code), error.to_string()),
                            command,
                            &started,
                        )
                    })?;
                    (plan, None)
                }
                None => {
                    let query = crate::device::ui::UiQuery {
                        text,
                        node_type,
                        resource_id,
                    };
                    if query.is_empty() {
                        return Err(fail_with(
                            Error::new(
                                code("CLI.USAGE"),
                                "device ui test needs at least one of --text/--type/--resource-id, or --assertions FILE",
                            ),
                            command,
                            &started,
                        ));
                    }
                    if exists && absent {
                        return Err(fail_with(
                            Error::new(
                                code("CLI.USAGE"),
                                "--exists and --absent are different assertions; pass one",
                            ),
                            command,
                            &started,
                        ));
                    }
                    let selector =
                        crate::device::ui_assert::Selector::new(query, mode).map_err(|error| {
                            fail_with(
                                Error::new(code(error.code), error.to_string()),
                                command,
                                &started,
                            )
                        })?;
                    let (assertion, name) = if exists {
                        (
                            crate::device::ui_assert::Assertion::Exists { selector },
                            "exists",
                        )
                    } else if absent {
                        (
                            crate::device::ui_assert::Assertion::Absent { selector },
                            "absent",
                        )
                    } else {
                        (
                            crate::device::ui_assert::Assertion::Report { selector },
                            "report",
                        )
                    };
                    let step = crate::device::ui_assert::AssertionStep {
                        assertion,
                        timeout: timeout_ms.map(Duration::from_millis),
                        interval: interval_ms.map(Duration::from_millis),
                        label: None,
                    };
                    (vec![step], Some(name))
                }
            };
            let (_addr, mut conn) = open_session(device.as_deref(), crate::device::ui::UI_IDLE)?;
            let remote = format!("/data/local/tmp/hvolt-ui-test-{}.json", std::process::id());
            let path = out.unwrap_or_else(|| {
                std::env::temp_dir().join(format!("hvolt-ui-test-{}.json", std::process::id()))
            });
            let mut source = DeviceLayout {
                conn: &mut conn,
                remote,
                path,
                target,
                last: None,
            };
            let options = crate::device::ui_assert::RunOptions { timeout, interval };
            let report = crate::device::ui_assert::run(
                &mut source,
                &plan,
                &options,
                &mut crate::device::ui_assert::RealClock::new(),
            );
            let last = source.last.take();
            let assertion = single.unwrap_or("suite");
            let rows: &[crate::device::ui::UiMatch] = report
                .steps
                .last()
                .map(|step| step.rows.as_slice())
                .unwrap_or(&[]);
            let query = plan
                .first()
                .map(|step| ui_query_data(step.assertion.selector().query()))
                .unwrap_or_else(|| ui_query_data(&crate::device::ui::UiQuery::default()));
            let data = serde_json::json!({
                "raw_path": last
                    .as_ref()
                    .map(|dump| dump.raw_path.display().to_string())
                    .unwrap_or_default(),
                "bytes": last.as_ref().map(|dump| dump.bytes).unwrap_or(0),
                "sha256": last
                    .as_ref()
                    .map(|dump| dump.sha256.clone())
                    .unwrap_or_default(),
                "node_count": last
                    .as_ref()
                    .map(|dump| dump.summary.node_count)
                    .unwrap_or(0),
                "query": query,
                "assertion": assertion,
                "passed": report.passed(),
                "matched": rows.len(),
                "matches": rows.iter().map(ui_match_data).collect::<Vec<_>>(),
                "steps": report.steps.iter().map(|step| step.data()).collect::<Vec<_>>(),
                "failed_step": report.failed().map(|step| step.index),
                "total": report.total,
            });
            if !json {
                print_ui_rows(rows);
                if single.is_none() {
                    print_ui_steps(&report);
                }
            }
            match report.failed() {
                None => {
                    if json {
                        let envelope = Envelope::new(command)
                            .with_duration_ms(elapsed_ms(&started))
                            .with_data(data);
                        print_envelope(&envelope);
                    } else if single.is_some() {
                        println!(
                            "✓ {} match(es); assertion={assertion} passed=true",
                            rows.len()
                        );
                    } else {
                        println!("✓ {}/{} step(s) passed", report.steps.len(), report.total);
                    }
                    Ok(())
                }
                Some(failed) => {
                    let message = format!(
                        "ui test failed at step {}/{}: {} — {} [{}]",
                        failed.index,
                        report.total,
                        failed.label,
                        failed.message,
                        failed.code.unwrap_or("HVOLT.INTERNAL")
                    );
                    Err(fail_with_data(
                        Error::new(code(failed.code.unwrap_or("HVOLT.INTERNAL")), message),
                        command,
                        &started,
                        Some(data),
                    ))
                }
            }
        }
    }
}

/// The layout source for one `device ui test` run: one dump per attempt through its own file
/// channel, keeping the last dump so the envelope can name the bytes it read.
struct DeviceLayout<'a> {
    conn: &'a mut crate::device::hdc_proto::HdcConn,
    remote: String,
    path: std::path::PathBuf,
    target: crate::device::ui::UiTarget,
    last: Option<crate::device::ui::UiDump>,
}

impl crate::device::ui_assert::LayoutSource for DeviceLayout<'_> {
    fn fetch(&mut self) -> Result<Vec<u8>, crate::device::ui::UiError> {
        let dump = crate::device::ui::dump_targeted(
            self.conn,
            &self.remote,
            &self.path,
            crate::device::ui::UI_IDLE,
            &self.target,
        )?;
        let bytes = std::fs::read(&dump.raw_path).map_err(|error| {
            crate::device::ui::UiError::Io(format!("read {}: {error}", dump.raw_path.display()))
        })?;
        self.last = Some(dump);
        Ok(bytes)
    }
}

/// The window one `device ui` run reads: the focused window, one bundle's, or one window id.
fn ui_target(bundle: Option<String>, window: Option<String>) -> crate::device::ui::UiTarget {
    crate::device::ui::UiTarget { bundle, window }
}

fn ui_target_label(target: &crate::device::ui::UiTarget) -> String {
    match (&target.bundle, &target.window) {
        (Some(bundle), None) => format!("bundle {bundle}"),
        (None, Some(window)) => format!("window {window}"),
        _ => "focused window".to_string(),
    }
}

fn ui_query_data(query: &crate::device::ui::UiQuery) -> serde_json::Value {
    serde_json::json!({
        "text": query.text,
        "type": query.node_type,
        "resource_id": query.resource_id,
    })
}

fn ui_match_data(row: &crate::device::ui::UiMatch) -> serde_json::Value {
    serde_json::json!({
        "type": row.kind,
        "bounds": row.bounds,
        "text": row.text,
        "resource_id": row.resource_id,
    })
}

fn print_ui_rows(rows: &[crate::device::ui::UiMatch]) {
    for row in rows {
        println!(
            "  {}{}{}",
            row.kind,
            row.text
                .as_deref()
                .map(|text| format!(" text={text:?}"))
                .unwrap_or_default(),
            row.bounds
                .as_deref()
                .map(|bounds| format!(" {bounds}"))
                .unwrap_or_default()
        );
    }
}

fn print_ui_steps(report: &crate::device::ui_assert::SuiteReport) {
    for step in &report.steps {
        println!(
            "  {} {}/{} {} matched={} attempts={} ({} ms){}",
            if step.passed { "✓" } else { "✗" },
            step.index,
            report.total,
            step.label,
            step.rows.len(),
            step.attempts,
            step.elapsed.as_millis(),
            if step.timed_out { " timed out" } else { "" }
        );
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
    let json = crate::support::cli::json_requested();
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
            compress,
            dump_bgsrv,
            stop_bgsrv,
            trace_level,
            out,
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
                dump_bgsrv,
                stop_bgsrv,
                compress,
                trace_level,
            };
            let request = crate::device::trace::TraceRequest::new_with_options(
                categories.as_deref(),
                seconds,
                buffer_kb,
                options,
            )
            .map_err(|error| fail_with(trace_error(error), "device.trace", &started))?;
            let idle = crate::device::trace::idle_for(request.seconds);
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let path = out.unwrap_or_else(default_trace_path);
            let remote = format!("/data/local/tmp/hvolt-trace-{}.ftrace", std::process::id());
            let record = crate::device::trace::record(&mut conn, &request, &remote, &path, idle)
                .map_err(|error| fail_with(trace_error(error), "device.trace", &started))?;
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
                    "  categories={} duration={}s buffer={}KB{}",
                    record.categories.join(","),
                    record.seconds,
                    record.buffer_kb,
                    if record.command.iter().any(|arg| arg == "-z") {
                        " (compressed)"
                    } else {
                        ""
                    }
                );
                println!("  manifest: {}", record.manifest_path.display());
            }
            Ok(())
        }
        crate::support::cli::TraceAction::List { device } => {
            let started = std::time::Instant::now();
            let idle = crate::device::trace::idle_for(5);
            let (addr, mut conn) = open_session(device.as_deref(), idle)?;
            let _ = addr;
            let catalog = crate::device::trace::list_categories(&mut conn, idle)
                .map_err(|error| fail_with(trace_error(error), "device.trace.list", &started))?;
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
        TraceError::Refused(_) => "DEVICE.PERMISSION",
        TraceError::Protocol(_) => "DEVICE.REMOTE",
        TraceError::Io(_) => "IO",
    };
    Error::new(code(code_name), error.to_string())
}

// ─── device.log ────────────────────────────────────────────────────

/// `hvolt device log`: one hilog dump (or management command) with the raw text and the event
/// each line encodes.
pub(crate) fn log_command(args: LogArgs) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let flush = match args.flush.as_deref() {
        None => None,
        Some(control) => match parse_flush_control(control) {
            Some(control) => Some(control),
            None => {
                return Err(fail_with(
                    Error::new(
                        code("CLI.USAGE"),
                        format!("unknown --flush {control:?}: use query|start|stop|refresh|clear"),
                    ),
                    "device.log",
                    &started,
                ))
            }
        },
    };
    let stream = match args.flush_stream.as_deref() {
        None => None,
        Some("none") => Some(crate::device::log::StreamMode::None),
        Some("zlib") => Some(crate::device::log::StreamMode::Zlib),
        Some(other) => {
            return Err(fail_with(
                Error::new(
                    code("CLI.USAGE"),
                    format!("unknown --stream {other:?}: use none|zlib (zlib writes .gz files)"),
                ),
                "device.log",
                &started,
            ))
        }
    };
    let extra = crate::device::log::LogExtra {
        log_type: args.log_type,
        regex: args.regex,
        format: args.format,
        clear: args.clear,
        baselevel: args.baselevel,
        persist: args.persist,
        flush,
        file: args.flush_file,
        length: args.flush_length,
        number: args.flush_number,
        stream,
        jobid: args.flush_job,
        buffer_query: args.buffer_size,
        set_buffer_size: args.set_buffer_size,
        statistics: args.statistics,
        clear_statistics: args.clear_statistics,
        privacy: args.privacy,
        kmsg: args.kmsg,
        flow_control: args.flow_control,
    };
    let filter = match crate::device::log::LogFilter::from_cli(
        args.level.as_deref(),
        args.bundle.as_deref(),
        args.tag.as_deref(),
        args.domain.as_deref(),
        args.pid,
        &args.keyword,
        args.crash,
        args.tail,
        extra,
    ) {
        Ok(filter) => filter,
        Err(text) => {
            return Err(fail_with(
                Error::new(code("CLI.USAGE"), text),
                "device.log",
                &started,
            ))
        }
    };
    if args.follow {
        // A follower has no end state and therefore no envelope to close: refuse --json rather
        // than print an envelope that never completes.
        if crate::support::cli::json_requested() {
            return Err(fail_with(
                Error::new(
                    code("CLI.USAGE"),
                    "device log --follow streams until interrupted; --json is not supported (use --out to capture the raw stream)",
                ),
                "device.log",
                &started,
            ));
        }
        if filter.mode() != crate::device::log::LogMode::Dump {
            return Err(fail_with(
                Error::new(
                    code("CLI.USAGE"),
                    "--follow reads a stream; --clear/--flush/--baselevel are one-shot device commands",
                ),
                "device.log",
                &started,
            ));
        }
        return follow_log(&filter, args.out.as_deref(), args.device.as_deref());
    }
    match device_log(&filter, args.device.as_deref()) {
        Ok(run) => {
            if let Some(path) = &args.out {
                if let Err(error) = std::fs::write(path, &run.raw) {
                    return Err(fail_with(
                        Error::new(code("IO"), format!("write {path}: {error}")),
                        "device.log",
                        &started,
                    ));
                }
            }
            let envelope = Envelope::new("device.log")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(log_data(&filter, &run));
            if crate::support::cli::json_requested() {
                print_envelope(&envelope);
            } else {
                for entry in &run.entries {
                    println!("{}", entry.raw);
                }
                if filter.mode() == crate::device::log::LogMode::Dump {
                    if let Some(path) = &args.out {
                        eprintln!(
                            "✓ {} lines kept, raw stream {} bytes → {path}",
                            run.entries.len(),
                            run.raw.len()
                        );
                    }
                } else {
                    eprintln!(
                        "✓ {} ({} lines, {} bytes){}",
                        filter
                            .control_argv()
                            .map(|argv| argv.join(" "))
                            .unwrap_or_default(),
                        run.entries.len(),
                        run.raw.len(),
                        if args.out.is_some() {
                            " — raw text written to --out"
                        } else {
                            ""
                        }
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
                Some(log_data(&filter, &run)),
            ))
        }
        Err(error) => Err(fail_with(log_error(error), "device.log", &started)),
    }
}

fn parse_flush_control(text: &str) -> Option<crate::device::log::FlushControl> {
    use crate::device::log::FlushControl;
    match text.trim() {
        "query" => Some(FlushControl::Query),
        "start" => Some(FlushControl::Start),
        "stop" => Some(FlushControl::Stop),
        "refresh" => Some(FlushControl::Refresh),
        "clear" => Some(FlushControl::Clear),
        _ => None,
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
        Err(error) => Err(fail_with(log_error(error), "device.log", &started)),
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
        "filter": log_filter_echo(filter, run),
    })
}

/// The filter that was asked for, with the unset switches left out.
///
/// Echoing the whole flag table put fifteen nulls and `false`s around the two values that were
/// actually set. A key's absence is the honest spelling of "this switch was not given".
fn log_filter_echo(
    filter: &crate::device::log::LogFilter,
    run: &crate::device::log::LogRun,
) -> serde_json::Value {
    let mut echo = serde_json::Map::new();
    if !filter.levels.is_empty() {
        let levels: Vec<String> = filter
            .levels
            .iter()
            .map(|letter| letter.to_string())
            .collect();
        echo.insert("level".to_string(), serde_json::json!(levels.join(",")));
    }
    if !filter.tags.is_empty() {
        echo.insert("tag".to_string(), serde_json::json!(filter.tags.join(",")));
    }
    if !filter.domains.is_empty() {
        echo.insert(
            "domain".to_string(),
            serde_json::json!(filter.domains.join(",")),
        );
    }
    if let Some(bundle) = &filter.bundle {
        echo.insert("bundle".to_string(), serde_json::json!(bundle));
    }
    if let Some(pid) = run.pid {
        echo.insert("pid".to_string(), serde_json::json!(pid));
    }
    if filter.crash {
        echo.insert("crash".to_string(), serde_json::json!(true));
    }
    if !filter.keywords.is_empty() {
        echo.insert("keywords".to_string(), serde_json::json!(filter.keywords));
    }
    if let Some(tail) = filter.tail {
        echo.insert("tail".to_string(), serde_json::json!(tail));
    }
    if let Some(log_type) = &filter.log_type {
        echo.insert("type".to_string(), serde_json::json!(log_type));
    }
    if let Some(regex) = &filter.regex {
        echo.insert("regex".to_string(), serde_json::json!(regex));
    }
    if let Some(format) = &filter.format {
        echo.insert("format".to_string(), serde_json::json!(format));
    }
    if filter.clear {
        echo.insert("clear".to_string(), serde_json::json!(true));
    }
    if let Some(baselevel) = filter.baselevel {
        echo.insert(
            "baselevel".to_string(),
            serde_json::json!(baselevel.to_string()),
        );
    }
    if filter.persist {
        echo.insert("persist".to_string(), serde_json::json!(true));
    }
    echo.insert(
        "operation".to_string(),
        serde_json::json!(match filter.mode() {
            crate::device::log::LogMode::Dump => "dump",
            crate::device::log::LogMode::ClearBuffer => "clear",
            crate::device::log::LogMode::WriteTask => "flush",
            crate::device::log::LogMode::SetBaseLevel => "baselevel",
            crate::device::log::LogMode::QueryBuffer => "buffer-size",
            crate::device::log::LogMode::SetBufferSize => "set-buffer-size",
            crate::device::log::LogMode::Statistics => "statistics",
            crate::device::log::LogMode::ClearStatistics => "clear-statistics",
            crate::device::log::LogMode::SetPrivacy => "privacy",
            crate::device::log::LogMode::SetKmsg => "kmsg",
            crate::device::log::LogMode::SetFlowControl => "flow-control",
        }),
    );
    if let Some(flush) = &filter.flush {
        echo.insert(
            "flush".to_string(),
            serde_json::json!({
                "control": flush.control.as_str(),
                "file": flush.file,
                "length": flush.length,
                "number": flush.number,
                "stream": flush.stream.map(|mode| mode.as_str()),
                "jobid": flush.jobid,
            }),
        );
    }
    echo.insert(
        "argv".to_string(),
        serde_json::json!(filter
            .control_argv()
            .unwrap_or_else(|| crate::device::log::hilog_argv(filter, run.pid))),
    );
    serde_json::Value::Object(echo)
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
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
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
        )),
        Ok((choice, records)) => {
            let backend = choice.backend;
            let truncated = limit.is_some_and(|limit| records.len() == limit);
            let envelope = Envelope::new("device.fault.list")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(fault_list_data(backend, &records, truncated));
            if json {
                print_envelope(&envelope);
            } else {
                eprintln!("backend: {} ({})", backend.as_str(), choice.reason());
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
        Err(error) => Err(fail_with(fault_error(error), "device.fault.list", &started)),
    }
}

/// `hvolt device fault show <latest|id|name>`: print one record's body.
pub(crate) fn fault_show(target: String, device: Option<String>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let target = match crate::device::fault::FaultTarget::parse(&target) {
        Ok(target) => target,
        Err(error) => return Err(fail_with(fault_error(error), "device.fault.show", &started)),
    };
    match device_fault_show(&target, device.as_deref()) {
        Ok((choice, record, body)) => {
            let backend = choice.backend;
            let envelope = Envelope::new("device.fault.show")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(fault_show_data(backend, &record, &body));
            if json {
                print_envelope(&envelope);
            } else {
                print!("{body}");
            }
            Ok(())
        }
        Err(error) => Err(fail_with(fault_error(error), "device.fault.show", &started)),
    }
}

/// `hvolt device fault export <latest|id|name> -o PATH`: copy the record, atomically.
pub(crate) fn fault_export(
    target: String,
    out: String,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let target = match crate::device::fault::FaultTarget::parse(&target) {
        Ok(target) => target,
        Err(error) => {
            return Err(fail_with(
                fault_error(error),
                "device.fault.export",
                &started,
            ))
        }
    };
    match device_fault_export(&target, &out, device.as_deref()) {
        Ok((choice, report)) => {
            let backend = choice.backend;
            let envelope = Envelope::new("device.fault.export")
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
            "device.fault.export",
            &started,
        )),
    }
}

fn device_fault_backend(
    device: Option<&str>,
) -> Result<
    (
        crate::device::hdc_proto::HdcConn,
        crate::device::fault::BackendChoice,
    ),
    crate::device::fault::FaultError,
> {
    let (_, mut conn) = open_session_for_device(device, crate::device::fault::FAULT_IDLE)
        .map_err(|error| crate::device::fault::FaultError::Transport(error.to_string()))?;
    // The choice is driven by the official `hidumper -e --list` exit status; the evidence travels
    // with it so a support report can quote why this backend answered.
    let choice =
        crate::device::fault::probe_with_evidence(&mut conn, crate::device::fault::FAULT_IDLE)?;
    Ok((conn, choice))
}

fn device_fault_list(
    filter: &crate::device::fault::FaultFilter,
    device: Option<&str>,
) -> Result<
    (
        crate::device::fault::BackendChoice,
        Vec<crate::device::fault::FaultRecord>,
    ),
    crate::device::fault::FaultError,
> {
    let (mut conn, choice) = device_fault_backend(device)?;
    let records = crate::device::fault::list(
        &mut conn,
        choice.backend,
        filter,
        crate::device::fault::FAULT_IDLE,
    )?;
    Ok((choice, records))
}

fn device_fault_show(
    target: &crate::device::fault::FaultTarget,
    device: Option<&str>,
) -> Result<
    (
        crate::device::fault::BackendChoice,
        crate::device::fault::FaultRecord,
        String,
    ),
    crate::device::fault::FaultError,
> {
    let (mut conn, choice) = device_fault_backend(device)?;
    let (record, body) = crate::device::fault::show(
        &mut conn,
        choice.backend,
        target,
        &crate::device::fault::FaultFilter::default(),
        crate::device::fault::FAULT_IDLE,
    )?;
    Ok((choice, record, body))
}

fn device_fault_export(
    target: &crate::device::fault::FaultTarget,
    local: &str,
    device: Option<&str>,
) -> Result<
    (
        crate::device::fault::BackendChoice,
        crate::device::fault::ExportReport,
    ),
    crate::device::fault::FaultError,
> {
    let (mut conn, choice) = device_fault_backend(device)?;
    let report = crate::device::fault::export(
        &mut conn,
        choice.backend,
        target,
        &crate::device::fault::FaultFilter::default(),
        std::path::Path::new(local),
        crate::device::fault::FAULT_IDLE,
    )?;
    Ok((choice, report))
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
    // The transport error already names the address (`connect <addr>: …`); prefixing it again
    // printed the address twice.
    let conn = crate::device::hdc_proto::open_session(&addr, "Ver: 3.2.0", &identity, idle)
        .map_err(|error| error.to_string())?;
    Ok((addr, conn))
}

// ─── device file push / pull ───────────────────────────────────────

// ─── transfer progress ─────────────────────────────────────────────

/// At most one progress line per this interval, so a fast transfer does not flood stderr.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// `1.4 MiB` style sizes: transfer progress stays readable at any magnitude.
fn human_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.1} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// One progress line: percent plus the two byte counts. Pure, so the format is unit-tested.
pub(crate) fn progress_line(label: &str, sent: u64, total: u64) -> String {
    let percent = sent.saturating_mul(100).checked_div(total).unwrap_or(100);
    format!(
        "\r  {label}: {percent:>3}% ({}/{})",
        human_bytes(sent),
        human_bytes(total)
    )
}

/// Draws progress on stderr; stdout stays the transfer's result.
struct ProgressPrinter {
    label: String,
    enabled: bool,
    last_emit: Option<std::time::Instant>,
    last_percent: u64,
}

impl ProgressPrinter {
    fn new(label: &str, enabled: bool) -> Self {
        Self {
            label: label.to_string(),
            enabled,
            last_emit: None,
            last_percent: u64::MAX,
        }
    }

    fn set_label(&mut self, label: &str) {
        self.label = label.to_string();
    }

    fn update(&mut self, sent: u64, total: u64) {
        if !self.enabled || total == 0 {
            return;
        }
        let percent = sent.saturating_mul(100) / total;
        if let Some(last) = self.last_emit {
            if percent == self.last_percent || last.elapsed() < PROGRESS_INTERVAL {
                return;
            }
        }
        self.last_emit = Some(std::time::Instant::now());
        self.last_percent = percent;
        eprint!("{}", progress_line(&self.label, sent, total));
    }

    fn finish(&mut self) {
        if self.last_emit.take().is_some() {
            eprintln!();
        }
    }
}

/// The label a single-file transfer shows: the file's own name.
fn transfer_label(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// `hvolt device file push <LOCAL> <REMOTE>`: stream a file onto the device.
pub(crate) fn file_push(
    local: String,
    remote: String,
    flags: FileFlags<'_>,
    newer: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match device_file_push(&local, &remote, flags, newer, device.as_deref(), !json) {
        Ok((addr, PushOutcome::File(report))) => {
            let envelope = Envelope::new("device.file.push")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(push_data(&local, &remote, flags.bundle, &report));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ sent {local} → {addr}:{remote}");
            }
            Ok(())
        }
        Ok((addr, PushOutcome::Skipped(reason))) => {
            let envelope = Envelope::new("device.file.push")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(serde_json::json!({
                    "kind": "file",
                    "local": local,
                    "remote": remote,
                    "bytes": 0,
                    "sha256": "",
                    "device_message": serde_json::Value::Null,
                    "bundle": flags.bundle,
                    "skipped": 1,
                    "reason": reason,
                }));
            if json {
                print_envelope(&envelope);
            } else {
                println!("✓ skip {local} → {addr}:{remote} ({reason})");
            }
            Ok(())
        }
        Ok((addr, PushOutcome::Dir(report))) => {
            let mut envelope = Envelope::new("device.file.push")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(dir_data(&local, &remote, flags.bundle, &report));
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
        Err(error) => Err(fail_with(error, "device.file.push", &started)),
    }
}

/// The documented transfer switches, in the order the wire request uses them.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FileFlags<'a> {
    bundle: Option<&'a str>,
    hold_timestamp: bool,
    compress: bool,
    mode_sync: bool,
    cwd: Option<&'a str>,
}

enum PushOutcome {
    File(crate::device::file::TransferReport),
    Dir(crate::device::file_dir::DirReport),
    /// `--newer` found the device copy already up to date; nothing was sent.
    Skipped(String),
}

fn device_file_push(
    local: &str,
    remote: &str,
    flags: FileFlags<'_>,
    newer: bool,
    device: Option<&str>,
    show_progress: bool,
) -> Result<(String, PushOutcome), Error> {
    let path = std::path::Path::new(local);
    let metadata = std::fs::metadata(path)
        .map_err(|error| Error::new(code("IO"), format!("stat {local}: {error}")))?;
    let (addr, mut conn) = open_session(device, FILE_PUSH_IDLE)?;
    let options = crate::device::file::PushOptions {
        bundle: flags.bundle,
        hold_timestamp: flags.hold_timestamp,
        compress: flags.compress,
        mode_sync: flags.mode_sync,
        client_cwd: flags.cwd,
        verify_size: true,
    };
    if metadata.is_dir() {
        let mut progress = ProgressPrinter::new("directory", show_progress);
        let report = crate::device::file_dir::push_dir(
            &mut conn,
            path,
            remote,
            &options,
            newer,
            FILE_PUSH_IDLE,
            |relative, sent, total| {
                progress.set_label(relative);
                progress.update(sent, total);
            },
        )
        .map_err(file_error)?;
        progress.finish();
        Ok((addr, PushOutcome::Dir(report)))
    } else {
        if newer {
            let local_mtime = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|delta| delta.as_secs() as i64);
            let current = crate::device::file_dir::remote_stat(&mut conn, remote, FILE_PUSH_IDLE)
                .map_err(file_error)?;
            if newer_skips(metadata.len(), local_mtime, current.as_ref()) {
                return Ok((
                    addr,
                    PushOutcome::Skipped("device copy is not older".to_string()),
                ));
            }
        }
        let mut progress = ProgressPrinter::new(&transfer_label(local), show_progress);
        let mut update = |sent: u64, total: u64| progress.update(sent, total);
        let report = crate::device::file::push(&mut conn, path, remote, &options, &mut update)
            .map_err(file_error)?;
        progress.finish();
        Ok((addr, PushOutcome::File(report)))
    }
}

/// The single-file half of `--newer`: skip when the device copy exists, has the same size, and
/// is not older than the local source — the same rule [`crate::device::file_dir`] applies per
/// directory entry. A missing device copy or an unknown mtime means "send it".
fn newer_skips(
    local_size: u64,
    local_mtime: Option<i64>,
    current: Option<&crate::device::file_dir::DirEntry>,
) -> bool {
    match current {
        Some(current) if !current.is_dir => {
            current.size == local_size
                && match (current.mtime, local_mtime) {
                    (Some(remote), Some(local)) => remote >= local,
                    _ => false,
                }
        }
        _ => false,
    }
}

/// `hvolt device file pull <REMOTE> <LOCAL>`: stream a device file or tree down, atomically.
pub(crate) fn file_pull(
    remote: String,
    local: String,
    flags: FileFlags<'_>,
    newer: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match device_file_pull(&remote, &local, flags, newer, device.as_deref(), !json) {
        Ok((addr, destination, PushOutcome::File(report))) => {
            let envelope = Envelope::new("device.file.pull")
                .with_duration_ms(elapsed_ms(&started))
                .with_data(pull_data(&remote, &destination, &report));
            if json {
                print_envelope(&envelope);
            } else {
                println!(
                    "✓ recv {addr}:{remote} → {destination} ({} bytes)",
                    report.bytes
                );
            }
            Ok(())
        }
        Ok((addr, _, PushOutcome::Dir(report))) => {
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
        // A pull has no `--newer` skip; the variant only exists for the push half.
        Ok((_, _, PushOutcome::Skipped(_))) => unreachable!("a pull never skips a file"),
        Err(error) => Err(fail_with(error, "device.file.pull", &started)),
    }
}

/// The local path a single device file lands on: `hdc file recv` treats an existing local
/// directory as the destination directory, so the file keeps its own name inside it. The file
/// primitive renames onto the exact path, so the CLI resolves the directory case first.
fn pull_destination(remote: &str, local: &str) -> PathBuf {
    let path = PathBuf::from(local);
    if path.is_dir() {
        let name = remote
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("file");
        path.join(name)
    } else {
        path
    }
}

/// Returns `(address, local destination, outcome)`; the destination is the resolved path a
/// single-file pull wrote, which differs from the argument when that argument is a directory.
fn device_file_pull(
    remote: &str,
    local: &str,
    flags: FileFlags<'_>,
    newer: bool,
    device: Option<&str>,
    show_progress: bool,
) -> Result<(String, String, PushOutcome), Error> {
    let (addr, mut conn) = open_session(device, FILE_PULL_IDLE)?;
    let options = crate::device::file::PullOptions {
        hold_timestamp: flags.hold_timestamp,
        compress: flags.compress,
        mode_sync: flags.mode_sync,
        client_cwd: flags.cwd,
    };
    // `test -d` follows symlinks; the entry kind must be the entry's own type so a device
    // symlink (to a file or a directory) is refused instead of silently materialised.
    let kind =
        crate::device::file::remote_kind(&mut conn, remote, FILE_PULL_IDLE).map_err(file_error)?;
    if kind == "directory" {
        let mut progress = ProgressPrinter::new("directory", show_progress);
        let report = crate::device::file_dir::pull_dir_with(
            &mut conn,
            remote,
            std::path::Path::new(local),
            newer,
            FILE_PULL_IDLE,
            &options,
            |relative, sent, total| {
                progress.set_label(relative);
                progress.update(sent, total);
            },
        )
        .map_err(file_error)?;
        progress.finish();
        Ok((addr, local.to_string(), PushOutcome::Dir(report)))
    } else if matches!(kind.as_str(), "regular file" | "regular empty file") {
        let destination = pull_destination(remote, local);
        let mut progress = ProgressPrinter::new(
            &transfer_label(&destination.to_string_lossy()),
            show_progress,
        );
        let mut update = |sent: u64, total: u64| progress.update(sent, total);
        let report = crate::device::file::pull_checked_with(
            &mut conn,
            remote,
            &destination,
            FILE_PULL_IDLE,
            &options,
            &mut update,
        )
        .map_err(file_error)?;
        progress.finish();
        Ok((
            addr,
            destination.display().to_string(),
            PushOutcome::File(report),
        ))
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

// ─── device discover / spawn-sub / killall-sub ─────────────────────

/// `device discover`: broadcast the hdc UDP probe on the local subnets and list the daemons that
/// answer. Read-only: nothing is added to the registry.
fn discover(port: u16, timeout_s: u64) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    if !(1..=60).contains(&timeout_s) {
        return Err(Error::new(
            code("CLI.USAGE"),
            format!("--timeout must be 1..=60 seconds, got {timeout_s}"),
        ));
    }
    let found = crate::device::tcp::discover_lan(port, Duration::from_secs(timeout_s))
        .map_err(|error| Error::new(code("DEVICE.TRANSPORT"), error))?;
    let devices: Vec<serde_json::Value> = found
        .iter()
        .map(|device| serde_json::json!({"addr": device.addr, "port": device.port}))
        .collect();
    let data = serde_json::json!({
        "port": port,
        "timeout_ms": timeout_s.saturating_mul(1000),
        "count": found.len(),
        "devices": devices,
        "addresses": found.iter().map(|device| device.addr.clone()).collect::<Vec<_>>(),
    });
    let envelope = Envelope::new("device.discover")
        .with_duration_ms(elapsed_ms(&started))
        .with_data(data);
    if json {
        print_envelope(&envelope);
    } else {
        for device in &found {
            println!("{}", device.addr);
        }
        eprintln!(
            "✓ {} device(s) answered the LAN broadcast on port {port} within {timeout_s}s",
            found.len()
        );
    }
    Ok(())
}

/// `device spawn-sub`: start the subserver child and record it.
fn spawn_sub(serial: String, listen: String) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let (state, path) = crate::device::subserver::spawn(&serial, &listen)
        .map_err(|error| Error::new(code("CLI.USAGE"), error))?;
    let data = serde_json::json!({
        "pid": state.pid,
        "serial": state.serial,
        "listen": state.listen,
        "state_path": path.display().to_string(),
    });
    let envelope = Envelope::new("device.spawn-sub")
        .with_duration_ms(elapsed_ms(&started))
        .with_data(data);
    if json {
        print_envelope(&envelope);
    } else {
        println!("✓ subserver pid {} listens on {}", state.pid, state.listen);
        println!("  serial: {}", state.serial);
        println!("  state: {}", path.display());
    }
    Ok(())
}

/// `device killall-sub`: stop every subserver this user started.
fn killall_sub() -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let killed =
        crate::device::subserver::kill_all().map_err(|error| Error::new(code("IO"), error))?;
    let rows: Vec<serde_json::Value> = killed
        .iter()
        .map(|state| {
            serde_json::json!({"pid": state.pid, "serial": state.serial, "listen": state.listen})
        })
        .collect();
    let data = serde_json::json!({"count": killed.len(), "subservers": rows});
    let envelope = Envelope::new("device.killall-sub")
        .with_duration_ms(elapsed_ms(&started))
        .with_data(data);
    if json {
        print_envelope(&envelope);
    } else {
        for state in &killed {
            println!("✓ killed pid {} ({})", state.pid, state.listen);
        }
        eprintln!("{} subserver(s) stopped", killed.len());
    }
    Ok(())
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
        .map_err(|e| Error::new(code("DEVICE.TRANSPORT"), e))?;
    Ok((addr, conn))
}

/// One registered code, by its literal (the registry covers every text used here).
fn code(text: &str) -> crate::support::result::Code {
    crate::support::result::Code::new(text).expect("registered family")
}

/// The result envelope printed for `--json`; the contract serialises it, nothing else.
fn print_envelope(envelope: &Envelope) {
    crate::support::cli::emit(envelope);
}

/// Print a failure the way the command answers — the envelope under `--json` — and hand the
/// terminal error back: the CLI boundary renders the ✗ line and the exit status from the same
/// verdict, and the embedder receives it inside the envelope.
fn fail_with(error: Error, command: &str, started: &std::time::Instant) -> Error {
    fail_with_data(error, command, started, None)
}

/// The same answer with the data the run managed to produce before it failed; an envelope may
/// carry both, so a timeout's partial output is not reduced to a preview.
fn fail_with_data(
    error: Error,
    command: &str,
    started: &std::time::Instant,
    data: Option<serde_json::Value>,
) -> Error {
    let json = crate::support::cli::json_requested();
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
            stderr: Vec::new(),
            trailing_after_exit: false,
            split: false,
            sandbox: None,
            sandbox_failed: false,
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

    /// A sandbox that could not be entered never ran the command: its own object failure.
    #[test]
    fn a_sandbox_that_cannot_be_entered_is_an_object_failure() {
        let mut run = run(
            ShellEnd::Exited(crate::device::shell::SANDBOX_FAILED_EXIT),
            b"",
        );
        run.sandbox = Some("com.example.demo".to_string());
        run.sandbox_failed = true;
        let envelope = shell_envelope(&run, 5);
        assert_eq!(envelope.exit_code(), 5);
        let value = value(&envelope);
        assert_eq!(value["error"]["code"], "DEVICE.REMOTE");
        assert_eq!(value["data"]["sandbox_failed"], true);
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
mod param_contract_tests {
    use super::tool_failure;
    use crate::device::doc_tools::ToolError;

    /// The registry vocabulary survives the CLI: a device refusal is `DEVICE.PERMISSION`
    /// (exit 4) and a malformed request is `CLI.USAGE` (exit 2), so a caller can tell a
    /// permission problem from a typo before retrying.
    #[test]
    fn a_param_write_refusal_keeps_its_exit_code() {
        let started = std::time::Instant::now();
        let permission = tool_failure(
            ToolError::Permission("param set was refused".to_string()),
            "device.param",
            &started,
        );
        assert_eq!(permission.diagnostic().code().as_str(), "DEVICE.PERMISSION");
        assert_eq!(permission.diagnostic().code().exit().as_i32(), 4);

        let usage = tool_failure(
            ToolError::Usage("param set needs a value (--set-value VALUE)".to_string()),
            "device.param",
            &started,
        );
        assert_eq!(usage.diagnostic().code().as_str(), "CLI.USAGE");
        assert_eq!(usage.diagnostic().code().exit().as_i32(), 2);
    }

    /// `device param --set NAME --set-value VALUE` keeps both tokens; a value-less `--set` still
    /// parses so the CLI can answer that usage error before opening a session.
    #[test]
    fn param_write_argv_parses_from_the_command_line() {
        use crate::support::cli::{Args, Command, DevAction};
        use clap::Parser;

        let args = Args::try_parse_from([
            "hvolt",
            "device",
            "param",
            "--set",
            "debug.graphic.cloudpushrestart",
            "--set-value",
            "0",
        ])
        .expect("param --set parses");
        let Command::Device { action } = args.command else {
            panic!("expected a device command");
        };
        let DevAction::Param(flags) = action else {
            panic!("expected a param leaf");
        };
        assert_eq!(flags.set.as_deref(), Some("debug.graphic.cloudpushrestart"));
        assert_eq!(flags.set_value.as_deref(), Some("0"));

        let args = Args::try_parse_from(["hvolt", "device", "param", "--set", "debug.x"])
            .expect("a value-less --set parses so the CLI can report it as usage");
        let Command::Device {
            action: DevAction::Param(flags),
        } = args.command
        else {
            panic!("expected a param leaf");
        };
        assert_eq!(flags.set.as_deref(), Some("debug.x"));
        assert!(flags.set_value.is_none());
    }
}

#[cfg(test)]
mod device_channel_tests {
    use super::{checkserver_data, progress_line, shell_data, tconn_data, tcp_error};
    use crate::device::hdc_proto::ServerProbe;
    use crate::device::shell::{ShellEnd, ShellRun};
    use crate::device::tcp::{ServerCheck, TconnReport};

    #[test]
    fn single_file_newer_sync_skips_only_an_equal_or_newer_device_copy() {
        use crate::device::file_dir::DirEntry;
        let entry = |size: u64, mtime: Option<i64>, is_dir: bool| DirEntry {
            relative: "x.bin".to_string(),
            is_dir,
            size,
            mode: Some(0o644),
            mtime,
        };
        // Same size, device mtime equal or newer: nothing to send.
        assert!(super::newer_skips(
            10,
            Some(100),
            Some(&entry(10, Some(100), false))
        ));
        assert!(super::newer_skips(
            10,
            Some(100),
            Some(&entry(10, Some(160), false))
        ));
        // Device copy older, different size, a directory, or no stat answer: send.
        assert!(!super::newer_skips(
            10,
            Some(100),
            Some(&entry(10, Some(90), false))
        ));
        assert!(!super::newer_skips(
            10,
            Some(100),
            Some(&entry(11, Some(160), false))
        ));
        assert!(!super::newer_skips(
            10,
            Some(100),
            Some(&entry(10, Some(160), true))
        ));
        assert!(!super::newer_skips(10, Some(100), None));
        // An unknown mtime on either side cannot prove "not older".
        assert!(!super::newer_skips(
            10,
            None,
            Some(&entry(10, Some(160), false))
        ));
        assert!(!super::newer_skips(
            10,
            Some(100),
            Some(&entry(10, None, false))
        ));
    }

    #[test]
    fn a_pull_into_an_existing_directory_keeps_the_device_file_name() {
        let base = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("target"))
            .join("device-tests")
            .join(format!("pull-dest-{}", std::process::id()));
        std::fs::create_dir_all(&base).expect("create test directory");
        let dir = base.join("dest-dir");
        std::fs::create_dir_all(&dir).expect("create destination directory");
        assert_eq!(
            super::pull_destination("/data/local/tmp/app.bin", dir.to_str().expect("utf-8")),
            dir.join("app.bin")
        );
        let file = base.join("plain.bin");
        assert_eq!(
            super::pull_destination("/data/local/tmp/app.bin", file.to_str().expect("utf-8")),
            file
        );
        // A trailing slash names the directory just the same.
        assert_eq!(
            super::pull_destination("/data/local/tmp/app.bin", &format!("{}/", dir.display())),
            dir.join("app.bin")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn progress_line_reports_percent_and_amounts() {
        assert_eq!(
            progress_line("app.hap", 0, 1024 * 1024),
            "\r  app.hap:   0% (0 B/1.0 MiB)"
        );
        assert_eq!(
            progress_line("app.hap", 1024 * 1024, 1024 * 1024),
            "\r  app.hap: 100% (1.0 MiB/1.0 MiB)"
        );
        assert_eq!(progress_line("x", 512, 0), "\r  x: 100% (512 B/0 B)");
    }

    #[test]
    fn a_connected_report_keeps_the_daemon_version() {
        let report = TconnReport {
            addr: "10.0.0.2:8710".to_string(),
            removed: false,
            already_registered: true,
            version: "Ver: 3.2.0".to_string(),
            target: Some("10.0.0.2:8710".to_string()),
        };
        let value = tconn_data(&report);
        assert_eq!(value["addr"], "10.0.0.2:8710");
        assert_eq!(value["version"], "Ver: 3.2.0");
        assert_eq!(value["registered_before"], true);
        assert_eq!(value["target"], "10.0.0.2:8710");
    }

    #[test]
    fn checkserver_data_reports_the_banner_and_auth_state() {
        let check = ServerCheck {
            addr: "10.0.0.2:8710".to_string(),
            probe: ServerProbe {
                version: "Ver: 3.2.0".to_string(),
                auth_type: 3,
                banner: "OHOS HDC".to_string(),
                connect_key: "10.0.0.2:8710".to_string(),
            },
        };
        let value = checkserver_data(&check);
        assert_eq!(value["reachable"], true);
        assert_eq!(value["auth_type"], 3);
        assert_eq!(value["banner"], "OHOS HDC");
    }

    #[test]
    fn tcp_errors_keep_usage_and_transport_families_apart() {
        assert_eq!(
            tcp_error("device address is empty".to_string())
                .diagnostic()
                .code()
                .as_str(),
            "CLI.USAGE"
        );
        assert_eq!(
            tcp_error("connect 10.0.0.2:8710: refused".to_string())
                .diagnostic()
                .code()
                .exit()
                .as_i32(),
            6
        );
        assert_eq!(
            tcp_error("write /home/u/.hvolt/tcp-targets.json: denied".to_string())
                .diagnostic()
                .code()
                .as_str(),
            "IO"
        );
    }

    #[test]
    fn split_shell_data_keeps_stdout_and_stderr_apart() {
        let run = ShellRun {
            end: ShellEnd::Exited(3),
            output: b"out\n".to_vec(),
            stderr: b"warn\n".to_vec(),
            trailing_after_exit: false,
            split: true,
            sandbox: Some("com.example".to_string()),
            sandbox_failed: false,
        };
        let value = shell_data(&run);
        assert_eq!(value["stdout"], "out\n");
        assert_eq!(value["stderr"], "warn\n");
        assert_eq!(value["stdout_bytes"], 4);
        assert_eq!(value["stderr_bytes"], 5);
        assert_eq!(value["split"], true);
        assert_eq!(value["sandbox"], "com.example");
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

// ─── documented read-only device tools (DEV-08/09/10/16/17/20/21/22/23/24/26/27/28) ────────
//
// Every leaf below runs one documented device argv and answers with the shared
// `device.tool.data` payload (schema `hvolt.<tool>/v1`). Write/system-state subcommands are
// refused with `DEVICE.PERMISSION` and the read-only alternative named; they are never sent,
// except `device param --set/--save`: the explicitly authorized write faces, validated before a
// session is opened and decided by the device's own success/refusal record.

fn tool_failure(
    error: crate::device::doc_tools::ToolError,
    command: &str,
    started: &std::time::Instant,
) -> Error {
    use crate::device::doc_tools::ToolError;
    let code_name = match &error {
        ToolError::Usage(_) => "CLI.USAGE",
        ToolError::Permission(_) => "DEVICE.PERMISSION",
        ToolError::NotFound(_) => "DEVICE.NOT_FOUND",
        ToolError::Transport(_) => "DEVICE.TRANSPORT",
        ToolError::Remote(_) => "DEVICE.REMOTE",
        ToolError::Protocol(_) => "DEVICE.PROTOCOL",
    };
    fail_with(
        Error::new(code(code_name), error.to_string()),
        command,
        started,
    )
}

/// Print one tool answer: the device's own text, or the envelope with the shared tool payload.
fn emit_tool(
    command: &str,
    started: &std::time::Instant,
    output: &crate::device::doc_tools::ToolOutput,
    parsed: serde_json::Value,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let schema = tool_schema(command);
    let data = crate::device::doc_tools::data(schema, output, parsed, false);
    if json {
        let envelope = Envelope::new(command)
            .with_duration_ms(elapsed_ms(started))
            .with_data(data);
        print_envelope(&envelope);
    } else {
        crate::device::doc_tools::print_raw(output);
    }
    Ok(())
}

/// The schema string each tool payload carries (declared in its own `parsed` object; the
/// registry shape `device.tool.data` covers the envelope fields themselves).
fn tool_schema(command: &str) -> &'static str {
    match command {
        "device.param" => "hvolt.param/v1",
        "device.toybox" => "hvolt.toybox/v1",
        "device.power" => "hvolt.power/v1",
        "device.event" => "hvolt.event/v1",
        "device.notification" => "hvolt.notification/v1",
        "device.permission" => "hvolt.permission/v1",
        "device.devicedebug" => "hvolt.devicedebug/v1",
        "device.hiprofiler" => "hvolt.hiprofiler/v1",
        "device.uinput" => "hvolt.uinput/v1",
        "device.bugreport" => "hvolt.bugreport/v1",
        "device.jpid" => "hvolt.jpid/v1",
        _ => "hvolt.tool/v1",
    }
}

/// `device param …`: system parameter reads plus the two write faces (`set`, `save`).
fn param(args: crate::support::cli::ParamArgs) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.param";
    // Both write faces validate before a session is opened: a malformed request must not reach
    // the device, and a `set` without a value is a usage error, not a write of "".
    let write: Option<(&str, &str)> = match (&args.set, &args.set_value) {
        (Some(name), Some(value)) => {
            if let Err(error) = crate::device::doc_tools::check_param_write(name, value) {
                return Err(tool_failure(error, command, &started));
            }
            Some((name.as_str(), value.as_str()))
        }
        (Some(_), None) => {
            let error = crate::device::doc_tools::ToolError::Usage(
                "param set needs a value (--set-value VALUE)".to_string(),
            );
            return Err(tool_failure(error, command, &started));
        }
        (None, _) => None,
    };
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let (_, mut conn) = open_session(args.device.as_deref(), idle)?;
    let (output, parsed) = if let Some((name, value)) = write {
        let output = crate::device::doc_tools::param_set(&mut conn, name, value, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        let parsed = serde_json::json!({
            "mode": "set",
            "name": name,
            "value": value,
            "entries": [],
            "count": 0,
        });
        (output, parsed)
    } else if args.save {
        let output = crate::device::doc_tools::param_save(&mut conn, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        (
            output,
            serde_json::json!({ "mode": "save", "entries": [], "count": 0 }),
        )
    } else if let Some(name) = &args.wait {
        let output = crate::device::doc_tools::param_wait(
            &mut conn,
            name,
            args.wait_value.as_deref(),
            args.wait_timeout,
            idle,
        )
        .map_err(|error| tool_failure(error, command, &started))?;
        let rows = crate::device::doc_tools::parse_param_rows(&output.raw);
        (
            output,
            serde_json::json!({ "mode": "wait", "entries": rows, "count": rows.len() }),
        )
    } else {
        let output = if let Some(name) = &args.get {
            crate::device::doc_tools::param_get(&mut conn, Some(name), idle)
        } else if args.get_all {
            crate::device::doc_tools::param_get(&mut conn, None, idle)
        } else {
            crate::device::doc_tools::param_list(
                &mut conn,
                args.recursive,
                args.name.as_deref(),
                idle,
            )
        }
        .map_err(|error| tool_failure(error, command, &started))?;
        let rows = crate::device::doc_tools::parse_param_rows(&output.raw);
        let mode = if args.get.is_some() || args.get_all {
            "get"
        } else {
            "ls"
        };
        (
            output,
            serde_json::json!({ "mode": mode, "entries": rows, "count": rows.len() }),
        )
    };
    emit_tool(command, &started, &output, parsed)
}

/// `device toybox …`: the read-only faces of the device's busybox-style tool set.
fn toybox(long: bool, version: bool, help: bool, device: Option<String>) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.toybox";
    let mode = if long {
        crate::device::doc_tools::ToyboxMode::Long
    } else if version {
        crate::device::doc_tools::ToyboxMode::Version
    } else if help {
        crate::device::doc_tools::ToyboxMode::Help
    } else {
        crate::device::doc_tools::ToyboxMode::List
    };
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let output = crate::device::doc_tools::toybox(&mut conn, mode, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    let names = if mode == crate::device::doc_tools::ToyboxMode::List {
        crate::device::doc_tools::parse_toybox_names(&output.raw)
    } else {
        Vec::new()
    };
    let parsed = serde_json::json!({
        "mode": mode.as_str(),
        "commands": names,
        "count": names.len(),
    });
    emit_tool(command, &started, &output, parsed)
}

/// `device power …`: `help` is the read-only face; `setmode`/`wakeup`/`suspend`/`timeout` are the
/// four documented `power-shell` state changes. Arguments are validated before a session opens.
#[allow(clippy::too_many_arguments)]
fn power(
    help: bool,
    setmode: Option<u16>,
    wakeup: bool,
    suspend: bool,
    timeout: Option<String>,
    timeout_restore: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.power";
    let selected = [
        setmode.is_some(),
        wakeup,
        suspend,
        timeout.is_some(),
        timeout_restore,
    ]
    .iter()
    .filter(|chosen| **chosen)
    .count();
    if selected > 1 {
        let error = crate::device::doc_tools::ToolError::Usage(
            "device power runs one state change per invocation (--setmode/--wakeup/--suspend/--timeout/--timeout-restore)"
                .to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    if selected == 1 && help {
        let error = crate::device::doc_tools::ToolError::Usage(
            "device power takes either --tool-help or one state change, not both".to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    let action = if let Some(value) = setmode {
        Some(crate::device::power::PowerAction::SetMode(value))
    } else if wakeup {
        Some(crate::device::power::PowerAction::Wakeup)
    } else if suspend {
        Some(crate::device::power::PowerAction::Suspend)
    } else if let Some(spec) = &timeout {
        Some(crate::device::power::PowerAction::TimeoutOverride(
            spec.clone(),
        ))
    } else if timeout_restore {
        Some(crate::device::power::PowerAction::TimeoutRestore)
    } else {
        None
    };
    let idle = crate::device::doc_tools::TOOL_IDLE;
    if let Some(action) = action {
        // The mode range and the timeout value are checked here: a malformed request must not
        // cost a connection or a frame.
        action
            .validate()
            .map_err(|error| tool_failure(error, command, &started))?;
        let (_, mut conn) = open_session(device.as_deref(), idle)?;
        let output = action
            .execute(&mut conn, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        let parsed = action.payload(&output);
        return emit_tool(command, &started, &output, parsed);
    }
    if !help {
        let error = crate::device::doc_tools::ToolError::Usage(
            "device power needs --tool-help or one state change (--setmode/--wakeup/--suspend/--timeout/--timeout-restore)"
                .to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let output = crate::device::doc_tools::power_help(&mut conn, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    emit_tool(
        command,
        &started,
        &output,
        serde_json::json!({ "mode": "help" }),
    )
}

/// The validated `device event` request; argument combinations are checked before any device
/// I/O so a bad invocation never opens a channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EventFace {
    Help,
    Dump { all: bool, event: Option<String> },
    Publish { event: String, data: Option<String> },
}

/// The note a publish carries when the device build printed nothing back.
pub(crate) const EVENT_UNREPORTED_NOTE: &str = "the device printed nothing; this cem build calls quick_exit(0) before stdout is flushed through a pipe, so the publish outcome is not observable";

/// Validate the `device event` face and pick its one action.
///
/// `--publish` is the bounded write face DEV-22 exposes: its event name must pass
/// [`crate::device::doc_tools::check_event_name`] (custom reverse-domain actions only, never a
/// system event), and `--data` belongs to it alone.
pub(crate) fn event_face(
    help: bool,
    dump: bool,
    all: bool,
    event: Option<String>,
    publish: bool,
    data: Option<String>,
) -> Result<EventFace, crate::device::doc_tools::ToolError> {
    use crate::device::doc_tools::ToolError;
    let faces = [help, dump, publish].iter().filter(|face| **face).count();
    if faces == 0 {
        return Err(ToolError::Usage(
            "device event needs --help, --dump or --publish".to_string(),
        ));
    }
    if faces > 1 {
        return Err(ToolError::Usage(
            "device event takes exactly one of --help/--dump/--publish".to_string(),
        ));
    }
    if help {
        if all || event.is_some() || data.is_some() {
            return Err(ToolError::Usage("cem help takes no options".to_string()));
        }
        return Ok(EventFace::Help);
    }
    if dump {
        if data.is_some() {
            return Err(ToolError::Usage(
                "--data belongs to --publish, not to --dump".to_string(),
            ));
        }
        return Ok(EventFace::Dump { all, event });
    }
    if all {
        return Err(ToolError::Usage(
            "--all is a cem dump selector and cannot be combined with --publish".to_string(),
        ));
    }
    let event = event
        .ok_or_else(|| ToolError::Usage("cem publish requires --event <EVENT>".to_string()))?;
    crate::device::doc_tools::check_event_name(&event)?;
    if let Some(data) = &data {
        crate::device::doc_tools::check_event_data(data)?;
    }
    Ok(EventFace::Publish { event, data })
}

/// `device event …` (cem): `help`/`dump` are read-only; `publish` is the one bounded write
/// face (custom reverse-domain events only, never a system event).
#[allow(clippy::too_many_arguments)]
fn device_event(
    help: bool,
    dump: bool,
    all: bool,
    event: Option<String>,
    publish: bool,
    data: Option<String>,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = "device.event";
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let face = event_face(help, dump, all, event, publish, data)
        .map_err(|error| tool_failure(error, command, &started))?;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    match face {
        EventFace::Help => {
            let output = crate::device::doc_tools::cem_help(&mut conn, idle)
                .map_err(|error| tool_failure(error, command, &started))?;
            emit_tool(
                command,
                &started,
                &output,
                serde_json::json!({ "mode": "help" }),
            )
        }
        EventFace::Dump { all, event } => {
            let output = crate::device::doc_tools::cem_dump(&mut conn, all, event.as_deref(), idle)
                .map_err(|error| tool_failure(error, command, &started))?;
            emit_tool(
                command,
                &started,
                &output,
                serde_json::json!({ "mode": "dump" }),
            )
        }
        EventFace::Publish { event, data } => {
            let data_bytes = data.as_ref().map(|payload| payload.len());
            let report =
                crate::device::doc_tools::cem_publish(&mut conn, &event, data.as_deref(), idle)
                    .map_err(|error| tool_failure(error, command, &started))?;
            let ack = report.ack;
            let mut parsed = serde_json::json!({
                "mode": "publish",
                "event": event,
                "data_bytes": data_bytes,
                "outcome": ack.label(),
            });
            if ack == crate::device::doc_tools::PublishAck::Unreported {
                parsed["note"] = serde_json::Value::String(EVENT_UNREPORTED_NOTE.to_string());
            }
            if json {
                return emit_tool(command, &started, &report.output, parsed);
            }
            if report.output.raw.trim().is_empty() {
                println!(
                    "cem publish dispatched (no device answer: this cem build does not flush stdout and always exits 0)"
                );
                return Ok(());
            }
            crate::device::doc_tools::print_raw(&report.output);
            Ok(())
        }
    }
}

/// `device notification …` (anm): `help`/`dump` are read-only; `setting` is refused.
#[allow(clippy::too_many_arguments)]
fn notification(
    help: bool,
    dump: bool,
    active: bool,
    recent: bool,
    distributed: bool,
    bundle: Option<String>,
    user_id: Option<u32>,
    setting: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.notification";
    if setting {
        let error = crate::device::doc_tools::refused_write("anm", "setting", "anm help/dump");
        return Err(tool_failure(error, command, &started));
    }
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let (output, mode) = if dump {
        let selectors = crate::device::doc_tools::AnmSelectors {
            active,
            recent,
            distributed,
            bundle,
            user_id,
        };
        (
            crate::device::doc_tools::anm_dump(&mut conn, &selectors, idle)
                .map_err(|error| tool_failure(error, command, &started))?,
            "dump",
        )
    } else if help {
        (
            crate::device::doc_tools::anm_help(&mut conn, idle)
                .map_err(|error| tool_failure(error, command, &started))?,
            "help",
        )
    } else {
        let error = crate::device::doc_tools::ToolError::Usage(
            "device notification needs --dump or --help (setting is refused)".to_string(),
        );
        return Err(tool_failure(error, command, &started));
    };
    emit_tool(
        command,
        &started,
        &output,
        serde_json::json!({ "mode": mode }),
    )
}

/// `device permission …` (atm): `help`, `perm -h` and `dump` are read-only; `--grant`,
/// `--cancel` and `--reset` are the atm write face (`doc_tools::atm_perm`), each one refused by
/// the device itself unless the token belongs to a debug HAP.
#[allow(clippy::too_many_arguments)]
fn permission(
    help: bool,
    perm_help: bool,
    dump: bool,
    definitions: bool,
    tokens: bool,
    permission_name: Option<String>,
    token_id: Option<u32>,
    bundle: Option<String>,
    process: Option<String>,
    grant: bool,
    cancel: bool,
    reset: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.permission";
    let action = if grant {
        Some(crate::device::doc_tools::AtmPermAction::Grant)
    } else if cancel {
        Some(crate::device::doc_tools::AtmPermAction::Cancel)
    } else if reset {
        Some(crate::device::doc_tools::AtmPermAction::Reset)
    } else {
        None
    };
    if let Some(action) = action {
        // One face per invocation: the dump selectors and the write action never travel together,
        // and the dump-only selectors are refused before a session exists.
        if dump || help || perm_help {
            let error = crate::device::doc_tools::ToolError::Usage(
                "device permission takes one face per invocation: --grant/--cancel/--reset, \
                 --dump, --perm-help or --help"
                    .to_string(),
            );
            return Err(tool_failure(error, command, &started));
        }
        if definitions || tokens || process.is_some() {
            let error = crate::device::doc_tools::ToolError::Usage(
                "--definitions/--tokens/--process are atm dump selectors and do not travel with \
                 --grant/--cancel/--reset"
                    .to_string(),
            );
            return Err(tool_failure(error, command, &started));
        }
        let request = crate::device::doc_tools::AtmPermRequest {
            action,
            token_id,
            permission: permission_name,
            bundle,
        };
        // The same checks the tool applies are answered before a session is opened, so a
        // malformed request never reaches the device.
        crate::device::doc_tools::check_atm_perm(&request)
            .map_err(|error| tool_failure(error, command, &started))?;
        let idle = crate::device::doc_tools::TOOL_IDLE;
        let (_, mut conn) = open_session(device.as_deref(), idle)?;
        let output = crate::device::doc_tools::atm_perm(&mut conn, &request, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        let parsed = serde_json::json!({
            "mode": action.label(),
            "action": action.flag(),
            "token_id": request.token_id,
            "permission": request.permission,
            "bundle": request.bundle,
            "answer": output.raw.trim().to_string(),
        });
        return emit_tool(command, &started, &output, parsed);
    }
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let (output, mode) = if dump {
        let request = crate::device::doc_tools::AtmDumpRequest {
            definitions,
            tokens,
            permission: permission_name,
            token_id,
            bundle,
            process,
        };
        (
            crate::device::doc_tools::atm_dump(&mut conn, &request, idle)
                .map_err(|error| tool_failure(error, command, &started))?,
            "dump",
        )
    } else if perm_help {
        (
            crate::device::doc_tools::atm_help(&mut conn, true, idle)
                .map_err(|error| tool_failure(error, command, &started))?,
            "perm-help",
        )
    } else if help {
        (
            crate::device::doc_tools::atm_help(&mut conn, false, idle)
                .map_err(|error| tool_failure(error, command, &started))?,
            "help",
        )
    } else {
        let error = crate::device::doc_tools::ToolError::Usage(
            "device permission needs one of --dump, --perm-help, --help, --grant, --cancel or --reset"
                .to_string(),
        );
        return Err(tool_failure(error, command, &started));
    };
    emit_tool(
        command,
        &started,
        &output,
        serde_json::json!({ "mode": mode }),
    )
}

/// `device devicedebug …`: the two documented subcommands.
///
/// `help` is the read-only face; `kill` is the write face. The device argv is
/// `devicedebug kill -<signal> <pid>` and the device answers through its exit status, mapped by
/// `device::devicedebug` to `DEVICE.NOT_FOUND` (no such app process), `DEVICE.PERMISSION` (not a
/// debuggable app, developer mode off) or `CLI.USAGE` (argv rejected). A pid or signal that
/// cannot be a valid request is refused here, before any session is opened.
fn devicedebug(
    help: bool,
    kill: Option<u32>,
    signal: Option<u8>,
    device: Option<String>,
) -> Result<(), Error> {
    use crate::device::devicedebug::{KillRequest, DEFAULT_SIGNAL, SIGNAL_MAX, SIGNAL_MIN};
    let started = std::time::Instant::now();
    let command = "device.devicedebug";
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let usage = |text: String| {
        let error = crate::device::doc_tools::ToolError::Usage(text);
        tool_failure(error, command, &started)
    };
    match (help, kill) {
        (true, None) => {
            if signal.is_some() {
                return Err(usage(
                    "device devicedebug --signal only belongs to --kill <PID>".to_string(),
                ));
            }
            let (_, mut conn) = open_session(device.as_deref(), idle)?;
            let output = crate::device::doc_tools::devicedebug_help(&mut conn, idle)
                .map_err(|error| tool_failure(error, command, &started))?;
            emit_tool(
                command,
                &started,
                &output,
                serde_json::json!({ "mode": "help" }),
            )
        }
        (false, Some(pid)) => {
            let request = KillRequest::check(Some(pid), signal)
                .map_err(|error| tool_failure(error, command, &started))?;
            let (_, mut conn) = open_session(device.as_deref(), idle)?;
            let output = crate::device::devicedebug::kill(&mut conn, &request, idle)
                .map_err(|error| tool_failure(error, command, &started))?;
            emit_tool(
                command,
                &started,
                &output,
                serde_json::json!({
                    "mode": "kill",
                    "pid": request.pid,
                    "signal": request.signal,
                    "verdict": "signalled",
                }),
            )
        }
        (true, Some(_)) => Err(usage(
            "device devicedebug takes --help or --kill <PID>, not both".to_string(),
        )),
        (false, None) => match signal {
            Some(signal) => Err(usage(format!(
                "device devicedebug --signal {signal} needs --kill <PID>"
            ))),
            None => Err(usage(format!(
                "device devicedebug needs --help or --kill <PID> (signal {SIGNAL_MIN}..={SIGNAL_MAX}, default {DEFAULT_SIGNAL})"
            ))),
        },
    }
}

#[cfg(test)]
mod devicedebug_contract_tests {
    use super::devicedebug as devicedebug_command;

    fn usage_code(result: Result<(), super::Error>) -> (String, i32) {
        let error = result.expect_err("expected a usage refusal");
        (
            error.diagnostic().code().as_str().to_string(),
            error.diagnostic().code().exit().as_i32(),
        )
    }

    /// Every malformed request is answered as `CLI.USAGE` (exit 2) before a session opens, so a
    /// typo never reaches the device.
    #[test]
    fn malformed_devicedebug_requests_answer_before_a_session() {
        for result in [
            devicedebug_command(false, None, None, None),
            devicedebug_command(false, Some(0), None, None),
            devicedebug_command(false, Some(42), Some(0), None),
            devicedebug_command(false, Some(42), Some(65), None),
            devicedebug_command(false, None, Some(9), None),
            devicedebug_command(true, Some(42), None, None),
            devicedebug_command(true, None, Some(9), None),
            // u32::MAX passes the flag parser but is not a pid_t.
            devicedebug_command(false, Some(u32::MAX), None, None),
        ] {
            assert_eq!(usage_code(result), ("CLI.USAGE".to_string(), 2));
        }
    }

    /// The write face parses as `device devicedebug --kill PID [--signal N]`.
    #[test]
    fn devicedebug_kill_flags_parse_from_the_command_line() {
        use crate::support::cli::{Args, Command, DevAction};
        use clap::Parser;

        let args = Args::try_parse_from([
            "hvolt",
            "device",
            "devicedebug",
            "--kill",
            "4242",
            "--signal",
            "9",
            "--json",
        ])
        .expect("devicedebug --kill parses");
        let Command::Device { action } = args.command else {
            panic!("expected a device command");
        };
        let DevAction::Devicedebug {
            tool_help,
            kill,
            signal,
            ..
        } = action
        else {
            panic!("expected a devicedebug leaf");
        };
        assert!(!tool_help);
        assert_eq!(kill, Some(4242));
        assert_eq!(signal, Some(9));
        // `--json` is one global flag now, so the parse result carries it beside the command.
        assert!(args.json);
    }
}

/// `device hiprofiler …`: the read-only `--list`/`--getport` queries plus the capture write face
/// (`-c`/`-o`/`-t`) and the stack stop (`-k`). Exactly one mode per call.
#[allow(clippy::too_many_arguments)]
fn hiprofiler(
    list: bool,
    get_port: bool,
    capture: Option<String>,
    out: Option<String>,
    seconds: Option<u32>,
    kill: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.hiprofiler";
    let modes = usize::from(list)
        + usize::from(get_port)
        + usize::from(capture.is_some())
        + usize::from(kill);
    if modes != 1 {
        let error = crate::device::doc_tools::ToolError::Usage(
            "device hiprofiler needs exactly one of --list, --get-port, --capture or --kill"
                .to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    let idle = crate::device::doc_tools::TOOL_IDLE;
    if let Some(config) = capture {
        let capture = crate::device::doc_tools::HiprofilerCapture {
            config,
            out,
            seconds,
        };
        // The config/output/time rules are checked before a session is opened: a bare path would
        // otherwise be a device-side failure after the plugin list was already uploaded.
        crate::device::doc_tools::validate_capture(&capture)
            .map_err(|error| tool_failure(error, command, &started))?;
        let (_, mut conn) = open_session(device.as_deref(), idle)?;
        let output = crate::device::doc_tools::hiprofiler_capture(&mut conn, &capture, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        return emit_tool(
            command,
            &started,
            &output,
            serde_json::json!({
                "mode": "capture",
                "config": crate::device::doc_tools::hiprofiler_config_path(&capture.config),
                "out": capture.out,
            }),
        );
    }
    if kill {
        if out.is_some() || seconds.is_some() {
            let error = crate::device::doc_tools::ToolError::Usage(
                "device hiprofiler --kill takes no --out/--seconds".to_string(),
            );
            return Err(tool_failure(error, command, &started));
        }
        let (_, mut conn) = open_session(device.as_deref(), idle)?;
        let output = crate::device::doc_tools::hiprofiler_kill(&mut conn, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        return emit_tool(
            command,
            &started,
            &output,
            serde_json::json!({ "mode": "kill" }),
        );
    }
    let query = if list {
        crate::device::doc_tools::HiprofilerQuery::List
    } else {
        crate::device::doc_tools::HiprofilerQuery::GetPort
    };
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let output = crate::device::doc_tools::hiprofiler(&mut conn, query, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    emit_tool(
        command,
        &started,
        &output,
        serde_json::json!({ "mode": query.as_str() }),
    )
}

/// `device uinput …`: one documented mouse/keyboard/touch event, or the help face.
///
/// The device argv is built in `device::uinput`; this function only turns the flags into one
/// action, opens the session with the event's idle budget, and prints the shared tool payload.
fn uinput(
    tool_help: bool,
    device: Option<String>,
    options: crate::device::uinput::UinputOptions,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    let command = "device.uinput";
    if tool_help {
        if !options.is_empty() {
            let error = crate::device::doc_tools::ToolError::Usage(
                "--tool-help cannot be combined with an input action".to_string(),
            );
            return Err(tool_failure(error, command, &started));
        }
        let idle = crate::device::doc_tools::TOOL_IDLE;
        let (_, mut conn) = open_session(device.as_deref(), idle)?;
        let output = crate::device::doc_tools::uinput_help(&mut conn, idle)
            .map_err(|error| tool_failure(error, command, &started))?;
        return emit_tool(
            command,
            &started,
            &output,
            serde_json::json!({ "mode": "help" }),
        );
    }
    let action = crate::device::uinput::action(&options)
        .map_err(|error| tool_failure(error, command, &started))?;
    let idle = crate::device::uinput::idle_for(&action);
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let output = crate::device::uinput::run(&mut conn, &action, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    emit_tool(
        command,
        &started,
        &output,
        crate::device::uinput::data(&action),
    )
}

/// The `device.jpid` payload for one snapshot (`parsed` carries the pids and rows).
pub(crate) fn jpid_data(list: &crate::device::jdwp::JpidList) -> serde_json::Value {
    let entries: Vec<serde_json::Value> = list
        .entries
        .iter()
        .map(|entry| {
            serde_json::json!({
                "pid": entry.pid,
                "process": entry.process,
                "tag": entry.tag,
            })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.jpid/v1",
        "tool": "jpid",
        "argv": ["jpid"],
        "end": "closed",
        "remote_exit": 0,
        "raw_text": list.raw,
        "raw_bytes": list.raw.len(),
        // One snapshot is a fixed-size answer, so it never truncates.
        "truncated": false,
        "parsed": {
            "mode": "snapshot",
            "count": list.pids.len(),
            "pids": list.pids,
            "entries": entries,
        },
    })
}

/// The `device.jpid` payload for the bounded tracked stream.
fn track_data(report: &crate::device::jdwp::TrackReport) -> serde_json::Value {
    let snapshots: Vec<serde_json::Value> = report
        .snapshots
        .iter()
        .map(|snapshot| {
            let entries: Vec<serde_json::Value> = snapshot
                .entries
                .iter()
                .map(|entry| {
                    serde_json::json!({
                        "pid": entry.pid,
                        "process": entry.process,
                        "tag": entry.tag,
                    })
                })
                .collect();
            serde_json::json!({ "entries": entries, "raw_text": snapshot.raw })
        })
        .collect();
    serde_json::json!({
        "schema": "hvolt.jpid/v1",
        "tool": "jpid",
        "argv": ["track-jpid"],
        "end": report.end.as_str(),
        "remote_exit": 0,
        "raw_text": report.snapshots.last().map(|snapshot| snapshot.raw.clone()).unwrap_or_default(),
        "raw_bytes": report.snapshots.last().map(|snapshot| snapshot.raw.len()).unwrap_or(0),
        "parsed": {
            "mode": report.mode,
            "count": report.snapshots.len(),
            "snapshots": snapshots,
        },
    })
}

/// `device jpid [--track]`: the JDWP pids (snapshot) or the tracked stream (bounded).
#[allow(clippy::too_many_arguments)]
fn jpid(
    track: bool,
    all: bool,
    tag: bool,
    updates: usize,
    timeout_s: u64,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    use crate::device::jdwp::{self, JdwpError, TrackMode};
    let command = "device.jpid";
    if tag && !track {
        let error = crate::device::doc_tools::ToolError::Usage(
            "`--tag` describes tracked rows; pass it with --track".to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    if !(1..=100).contains(&updates) {
        let error =
            crate::device::doc_tools::ToolError::Usage("--updates must be 1..=100".to_string());
        return Err(tool_failure(error, command, &started));
    }
    if timeout_s == 0 || timeout_s > 3600 {
        let error = crate::device::doc_tools::ToolError::Usage(
            "--timeout must be 1..=3600 seconds".to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    let idle = crate::device::jdwp::JDWP_IDLE;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let jdwp_failure = |error: JdwpError| -> Error {
        let code_name = match &error {
            JdwpError::Transport(_) => "DEVICE.TRANSPORT",
            JdwpError::Remote(_) => "DEVICE.REMOTE",
            JdwpError::Protocol(_) => "DEVICE.PROTOCOL",
        };
        fail_with(
            Error::new(code(code_name), error.to_string()),
            command,
            &started,
        )
    };
    if track {
        let mode = if tag {
            TrackMode::AllWithTag
        } else if all {
            TrackMode::All
        } else {
            TrackMode::DebugOnly
        };
        let report = jdwp::track(
            &mut conn,
            mode,
            updates,
            std::time::Duration::from_secs(timeout_s),
        )
        .map_err(jdwp_failure)?;
        let data = track_data(&report);
        if json {
            let envelope = Envelope::new(command)
                .with_duration_ms(elapsed_ms(&started))
                .with_data(data);
            print_envelope(&envelope);
        } else {
            for (index, snapshot) in report.snapshots.iter().enumerate() {
                if index > 0 {
                    println!("--- update {} ---", index + 1);
                }
                for entry in &snapshot.entries {
                    match &entry.tag {
                        Some(tag) => println!("{} {} {}", entry.pid, entry.process, tag),
                        None => println!("{} {}", entry.pid, entry.process),
                    }
                }
            }
        }
        return Ok(());
    }
    let list = jdwp::list(&mut conn, idle).map_err(jdwp_failure)?;
    let data = jpid_data(&list);
    if json {
        let envelope = Envelope::new(command)
            .with_duration_ms(elapsed_ms(&started))
            .with_data(data);
        print_envelope(&envelope);
    } else if list.pids.is_empty() {
        println!("[Empty]");
    } else {
        for pid in &list.pids {
            println!("{pid}");
        }
    }
    Ok(())
}

/// `device bugreport [FILE]`: the device's hidumper report, optionally written to FILE.
fn bugreport(out: Option<std::path::PathBuf>, device: Option<String>) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    use crate::device::bugreport::{BugreportError, BUGREPORT_IDLE};
    let command = "device.bugreport";
    let (_, mut conn) = open_session(device.as_deref(), BUGREPORT_IDLE)?;
    let mut run =
        crate::device::bugreport::collect(&mut conn, BUGREPORT_IDLE).map_err(|error| {
            let code_name = match &error {
                BugreportError::Transport(_) => "DEVICE.TRANSPORT",
                BugreportError::Remote(_) => "DEVICE.REMOTE",
                BugreportError::Io(_) => "IO",
            };
            fail_with(
                Error::new(code(code_name), error.to_string()),
                command,
                &started,
            )
        })?;
    if let Some(path) = &out {
        crate::device::bugreport::write_file(&mut run, path).map_err(|error| {
            let code_name = match &error {
                BugreportError::Io(_) => "IO",
                _ => "DEVICE.TRANSPORT",
            };
            fail_with(
                Error::new(code(code_name), error.to_string()),
                command,
                &started,
            )
        })?;
    }
    let data = crate::device::bugreport::data(&run);
    if json {
        let envelope = Envelope::new(command)
            .with_duration_ms(elapsed_ms(&started))
            .with_data(data);
        print_envelope(&envelope);
    } else {
        print!("{}", run.text);
        if !run.text.ends_with('\n') {
            println!();
        }
        if let Some(path) = &run.path {
            eprintln!("✓ bugreport: {} bytes → {path}", run.bytes);
        }
    }
    Ok(())
}

/// `device keygen FILE`: mint the host RSA-3072 pair (`FILE` + `FILE.pub`).
fn keygen(file: String, force: bool) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    use crate::device::keygen::KeygenError;
    let command = "device.keygen";
    let report =
        crate::device::keygen::generate(std::path::Path::new(&file), force).map_err(|error| {
            let code_name = match &error {
                KeygenError::Usage(_) => "CLI.USAGE",
                KeygenError::Io(_) => "IO",
                KeygenError::Crypto(_) => "IO",
            };
            fail_with(
                Error::new(code(code_name), error.to_string()),
                command,
                &started,
            )
        })?;
    if json {
        let envelope = Envelope::new(command)
            .with_duration_ms(elapsed_ms(&started))
            .with_data(crate::device::keygen::data(&report));
        print_envelope(&envelope);
    } else {
        println!("✓ {} (RSA-{})", report.path, report.bits);
        println!("  public: {}", report.public_path);
    }
    Ok(())
}

/// The `device.media.query` payload, shared with the media module's own tests.
pub(crate) fn media_query_data(
    result: &crate::device::doc_tools::MediaQueryResult,
) -> serde_json::Value {
    crate::device::doc_tools::media_query_data(result)
}

/// A shape-valid sample of the shared tool payload, used by the registry conformance test.
#[cfg(test)]
pub(crate) fn tool_sample_data(schema: &str) -> serde_json::Value {
    let output = crate::device::doc_tools::ToolOutput {
        tool: "param".to_string(),
        argv: vec!["param".to_string(), "ls".to_string()],
        end: crate::device::shell::ShellEnd::Exited(0),
        raw: "const.build.type = default\n".to_string(),
        remote_exit: Some(0),
    };
    crate::device::doc_tools::data(schema, &output, serde_json::json!({ "count": 1 }), false)
}

/// A shape-valid sample of the `device.monkey` payload, used by the registry conformance test.
#[cfg(test)]
pub(crate) fn sample_monkey_data() -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.monkey/v1",
        "bundle": "com.example.demo",
        "argv": [
            "wukong", "exec", "-b", "com.example.demo", "-s", "12345", "-c", "50", "-i", "200"
        ],
        "report_dir": crate::device::wukong::REPORT_DIR,
        "ok": true,
        "output": "exit main\n",
        "iterations": 50,
        "duration_s": serde_json::Value::Null,
        "seed": 12345,
        "interval_ms": 200,
        "screenshots": false,
        "bw_check": false,
    })
}

/// A shape-valid sample of the media query payload, used by the registry conformance test.
#[cfg(test)]
pub(crate) fn media_query_sample_data() -> serde_json::Value {
    media_query_data(&crate::device::doc_tools::MediaQueryResult {
        display_name: "IMG_1.heic".to_string(),
        mode: "uri".to_string(),
        argv: vec![
            "mediatool".to_string(),
            "query".to_string(),
            "IMG_1.heic".to_string(),
            "-u".to_string(),
        ],
        found: 1,
        paths: Vec::new(),
        uris: vec!["file://media/Photo/2/IMG_1.heic".to_string()],
        raw_text: "find 1 result\n".to_string(),
    })
}
/// `device media query`: read-only display-name lookup (`mediatool query`, DEV-26).
fn media_query(
    display_name: String,
    path: bool,
    uri: bool,
    device: Option<String>,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let command = "device.media.query";
    if path && uri {
        let error = crate::device::doc_tools::ToolError::Usage(
            "--path and --uri are mutually exclusive".to_string(),
        );
        return Err(tool_failure(error, command, &started));
    }
    let mode = if path {
        crate::device::doc_tools::MediaQueryMode::Path
    } else if uri {
        crate::device::doc_tools::MediaQueryMode::Uri
    } else {
        crate::device::doc_tools::MediaQueryMode::Default
    };
    let idle = crate::device::doc_tools::TOOL_IDLE;
    let (_, mut conn) = open_session(device.as_deref(), idle)?;
    let result = crate::device::doc_tools::media_query(&mut conn, &display_name, mode, idle)
        .map_err(|error| tool_failure(error, command, &started))?;
    if json {
        let envelope = Envelope::new(command)
            .with_duration_ms(elapsed_ms(&started))
            .with_data(media_query_data(&result));
        print_envelope(&envelope);
    } else {
        println!(
            "✓ {} ({} match{})",
            result.display_name,
            result.found,
            if result.found == 1 { "" } else { "es" }
        );
        for path in &result.paths {
            println!("  path: {path}");
        }
        for uri in &result.uris {
            println!("  uri: {uri}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod uinput_contract_tests {
    use crate::support::cli::{Args, Command, DevAction};
    use clap::Parser;

    fn uinput_flags(argv: &[&str]) -> DevAction {
        let mut full = vec!["hvolt", "device", "uinput"];
        full.extend_from_slice(argv);
        let args = Args::try_parse_from(full).expect("the uinput flags parse");
        let Command::Device { action } = args.command else {
            panic!("expected a device command");
        };
        action
    }

    /// Each action flag keeps its documented operands, and the shared modifiers stay separate.
    #[test]
    fn the_input_actions_parse_from_the_command_line() {
        let DevAction::Uinput {
            tool_help,
            mouse_move,
            touch_swipe,
            keep_time,
            smooth_time,
            ..
        } = uinput_flags(&[
            "--touch-swipe",
            "100",
            "1000",
            "100",
            "2000",
            "--keep-time",
            "1000",
            "--smooth-time",
            "200",
            "--json",
        ])
        else {
            panic!("expected the uinput leaf");
        };
        assert!(!tool_help);
        // `--json` is parsed as the one global flag (covered by the devicedebug parse test).
        assert!(mouse_move.is_none());
        assert_eq!(touch_swipe, Some(vec![100, 1000, 100, 2000]));
        assert_eq!(keep_time, Some(1000));
        assert_eq!(smooth_time, Some(200));

        let DevAction::Uinput {
            mouse_move,
            trace,
            key_text,
            ..
        } = uinput_flags(&[
            "--mouse-move",
            "100",
            "100",
            "200",
            "200",
            "--trace",
            "--key-text",
            "hello",
        ])
        else {
            panic!("expected the uinput leaf");
        };
        assert_eq!(mouse_move, Some(vec![100, 100, 200, 200]));
        assert!(trace);
        assert_eq!(key_text.as_deref(), Some("hello"));

        let DevAction::Uinput { tool_help, .. } = uinput_flags(&["--tool-help"]) else {
            panic!("expected the uinput leaf");
        };
        assert!(tool_help);
    }

    /// Malformed operand counts and out-of-range scalar types are clap's usage error (exit 2),
    /// before the CLI or a device session is reached.
    #[test]
    fn malformed_input_flags_are_a_usage_error() {
        for argv in [
            vec!["hvolt", "device", "uinput", "--mouse-move", "100"],
            vec!["hvolt", "device", "uinput", "--touch-tap", "100"],
            vec!["hvolt", "device", "uinput", "--mouse-click", "300"],
            vec!["hvolt", "device", "uinput", "--key-down", "not-a-code"],
        ] {
            assert!(
                Args::try_parse_from(argv.clone()).is_err(),
                "{argv:?} should not parse"
            );
        }
    }
}

#[cfg(test)]
mod dev_longtail_cli_tests {
    use super::{device_list, monkey};
    use crate::support::cli::{AppAction, Args, Command, DevAction};
    use clap::Parser;

    fn device_action(argv: &[&str]) -> DevAction {
        let mut full = vec!["hvolt", "device"];
        full.extend_from_slice(argv);
        let args = Args::try_parse_from(full).expect("the device leaf parses");
        let Command::Device { action } = args.command else {
            panic!("expected a device command");
        };
        action
    }

    fn app_action(argv: &[&str]) -> AppAction {
        let action = device_action(argv);
        let DevAction::App { action } = action else {
            panic!("expected a device app leaf, got another device leaf");
        };
        action
    }

    /// The six bm leaves DEV-19 added parse with the operands the registry example names.
    #[test]
    fn the_six_bm_leaves_parse_from_the_command_line() {
        let AppAction::Compile {
            mode,
            reset,
            all,
            bundle,
            ..
        } = app_action(&[
            "app",
            "compile",
            "com.example.demo",
            "--mode",
            "partial",
            "--json",
        ])
        else {
            panic!("expected compile");
        };
        assert_eq!(mode.as_deref(), Some("partial"));
        assert_eq!(bundle.as_deref(), Some("com.example.demo"));
        assert!(!reset && !all);

        // `--reset --all` is the `bm compile -r -a` form and names no bundle.
        let AppAction::Compile {
            mode,
            reset,
            all,
            bundle,
            ..
        } = app_action(&["app", "compile", "--reset", "--all"])
        else {
            panic!("expected compile");
        };
        assert!(mode.is_none() && reset && all && bundle.is_none());

        let AppAction::Quickfix {
            query,
            remove,
            bundle,
            files,
            target,
            overwrite,
            ..
        } = app_action(&["app", "quickfix", "--bundle", "com.example.demo", "--query"])
        else {
            panic!("expected quickfix");
        };
        assert!(query && !remove && files.is_empty());
        assert_eq!(bundle.as_deref(), Some("com.example.demo"));
        assert!(target.is_none() && !overwrite);

        let AppAction::Quickfix { query, files, .. } = app_action(&[
            "app",
            "quickfix",
            "--file",
            "/data/local/tmp/a.hqf",
            "--file",
            "/data/local/tmp/b.hqf",
        ]) else {
            panic!("expected quickfix");
        };
        assert!(!query);
        assert_eq!(
            files,
            vec![
                "/data/local/tmp/a.hqf".to_string(),
                "/data/local/tmp/b.hqf".to_string()
            ]
        );

        assert!(matches!(
            app_action(&["app", "copy-ap", "com.example.demo"]),
            AppAction::CopyAp { all: false, .. }
        ));
        assert!(matches!(
            app_action(&["app", "dump-shared", "--all"]),
            AppAction::DumpShared {
                all: true,
                bundle: None,
                ..
            }
        ));
        let AppAction::DumpOverlay {
            bundle,
            module,
            target_module,
            ..
        } = app_action(&[
            "app",
            "dump-overlay",
            "com.example.overlay",
            "--module",
            "entry",
            "--target-module",
            "feature",
        ])
        else {
            panic!("expected dump-overlay");
        };
        assert_eq!(bundle, "com.example.overlay");
        assert_eq!(module.as_deref(), Some("entry"));
        assert_eq!(target_module.as_deref(), Some("feature"));
        assert!(matches!(
            app_action(&["app", "dump-target-overlay", "com.example.demo"]),
            AppAction::DumpTargetOverlay { .. }
        ));
    }

    /// `device monkey` parses with a default interval and without a licence; the licence flag is
    /// the only thing that can turn it on.
    #[test]
    fn the_monkey_leaf_parses_and_its_licence_defaults_off() {
        let DevAction::Monkey {
            bundle,
            iterations,
            duration,
            interval,
            screenshots,
            bw_check,
            allow_input,
            ..
        } = device_action(&["monkey", "com.example.demo", "--iterations", "50"])
        else {
            panic!("expected a monkey leaf");
        };
        assert_eq!(bundle, "com.example.demo");
        assert_eq!(iterations, Some(50));
        assert!(duration.is_none());
        assert_eq!(interval, 200, "the documented default");
        assert!(!screenshots && !bw_check);
        assert!(!allow_input, "the licence is never implicit");

        assert!(matches!(
            device_action(&[
                "monkey",
                "com.example.demo",
                "--duration",
                "120",
                "--screenshots",
                "--bw-check",
                "--allow-input"
            ]),
            DevAction::Monkey {
                iterations: None,
                duration: Some(120),
                screenshots: true,
                bw_check: true,
                allow_input: true,
                ..
            }
        ));
    }

    /// Without `--allow-input` the run is refused before any session: the CLI reports a usage
    /// error, and no configuration or daemon is touched.
    #[test]
    fn a_monkey_run_without_the_licence_is_a_usage_error_before_the_device() {
        let error = monkey(
            crate::device::wukong::MonkeySpec {
                bundle: "com.example.demo".to_string(),
                seed: None,
                iterations: Some(5),
                duration_s: None,
                interval_ms: 200,
                screenshots: false,
                bw_check: false,
            },
            false,
            None,
        )
        .expect_err("a run without the licence must not start");
        assert_eq!(error.diagnostic().code().as_str(), "CLI.USAGE");
        assert!(error.to_string().contains("--allow-input"), "{error}");
    }

    /// `device list --scan` parses both flags, and a prefix wider than /24 is refused as a usage
    /// error before the registry is read or a socket is opened.
    #[test]
    fn the_scan_flags_parse_and_an_unbounded_prefix_is_refused_here() {
        let DevAction::List {
            scan,
            scan_timeout_ms,
            ..
        } = device_action(&[
            "list",
            "--scan",
            "192.168.3.0/24",
            "--scan-timeout-ms",
            "5000",
        ])
        else {
            panic!("expected a list leaf");
        };
        assert_eq!(scan.as_deref(), Some("192.168.3.0/24"));
        assert_eq!(scan_timeout_ms, Some(5000));
        let error = device_list(false, false, Some("10.0.0.0/8".to_string()), None)
            .expect_err("a /8 scan is refused");
        assert_eq!(error.diagnostic().code().as_str(), "CLI.USAGE");
        assert!(error.to_string().contains("/24"), "{error}");
    }

    /// The hiprofiler write face parses next to the two queries, and `--capture` carries the
    /// three operands the upstream tool reads.
    #[test]
    fn the_hiprofiler_write_face_parses() {
        let DevAction::Hiprofiler {
            list,
            get_port,
            capture,
            out,
            seconds,
            kill,
            ..
        } = device_action(&[
            "hiprofiler",
            "--capture",
            "trace.json",
            "--out",
            "/data/local/tmp/trace.htrace",
            "--seconds",
            "10",
        ])
        else {
            panic!("expected a hiprofiler leaf");
        };
        assert!(!list && !get_port && !kill);
        assert_eq!(capture.as_deref(), Some("trace.json"));
        assert_eq!(out.as_deref(), Some("/data/local/tmp/trace.htrace"));
        assert_eq!(seconds, Some(10));
        assert!(matches!(
            device_action(&["hiprofiler", "--kill"]),
            DevAction::Hiprofiler { kill: true, .. }
        ));
    }
}
