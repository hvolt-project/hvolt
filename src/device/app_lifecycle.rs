//! `device app start/force-stop/attach/detach/appdebug/send-memory-level`: controlled app
//! lifecycle and debugging over the device's own `aa` tool.
//!
//! Every form is the one `docs/tools/aa-tool.md` documents:
//!
//! - `aa start -a <ability> -b <bundle>`
//! - `aa force-stop <bundle>` (the app-level stop; there is no bundle-level `aa stop`)
//! - `aa attach -b <bundle>` / `aa detach -b <bundle>`
//! - `aa appdebug -b <bundle> [-p]` / `-c` / `-g`
//! - `aa send-memory-level -p <pid> -l <level>` (`AbilityConstant.MemoryLevel` 0/1/2)
//!
//! Every argument is passed as its own argv element, so a bundle or ability name can never be
//! re-parsed by the device shell. There is deliberately no `stop`: `aa` documents no
//! bundle-level stop, `aa force-stop` is the app-level one and `aa stop-service` is
//! service-scoped, so a bundle-level `aa stop` stays a Blocked row instead of a guess.

use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for one lifecycle command (the device answers quickly).
pub(crate) const LIFECYCLE_IDLE: Duration = Duration::from_secs(30);

/// What the caller asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LifecycleAction {
    Start,
    ForceStop,
    Attach,
    Detach,
    AppDebug,
    SendMemoryLevel,
}

impl LifecycleAction {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            LifecycleAction::Start => "start",
            LifecycleAction::ForceStop => "force-stop",
            LifecycleAction::Attach => "attach",
            LifecycleAction::Detach => "detach",
            LifecycleAction::AppDebug => "appdebug",
            LifecycleAction::SendMemoryLevel => "send-memory-level",
        }
    }
}

/// What `aa appdebug -g` reports: the bundle waiting for a debugger and the persistence flag.
///
/// The real device answers `bundle name : <bundle>, persist : true` (spaces before the colons),
/// while the tool's documentation writes `bundle name: <bundle>`. Both spellings are accepted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DebugState {
    pub bundle: Option<String>,
    pub persist: Option<bool>,
}

#[derive(Debug)]
pub(crate) enum LifecycleError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
}

impl std::fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LifecycleError::Usage(text)
            | LifecycleError::Transport(text)
            | LifecycleError::Remote(text)
            | LifecycleError::Permission(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for LifecycleError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => LifecycleError::Transport(error.to_string()),
            _ => LifecycleError::Remote(error.to_string()),
        }
    }
}

/// One lifecycle run: what was asked, the exact argv, and the device's own text.
#[derive(Debug, Clone)]
pub(crate) struct LifecycleRun {
    pub action: LifecycleAction,
    pub bundle: String,
    pub ability: Option<String>,
    pub argv: Vec<String>,
    pub output: String,
    /// `send-memory-level`: the process and the level it was sent.
    pub pid: Option<u32>,
    pub level: Option<u8>,
    /// `appdebug -g`: the parsed answer, when the device answered one.
    pub debug_state: Option<DebugState>,
}

/// Validate one bundle/ability/module name: identifiers only, so nothing can be parsed as a flag.
pub(crate) fn check_name(kind: &str, name: &str) -> Result<(), LifecycleError> {
    if name.is_empty() {
        return Err(LifecycleError::Usage(format!("{kind} name is empty")));
    }
    if name.starts_with('-')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    {
        return Err(LifecycleError::Usage(format!(
            "{kind} name must be letters/digits/._-, got {name:?}"
        )));
    }
    Ok(())
}

fn run(conn: &mut HdcConn, argv: &[&str], idle: Duration) -> Result<String, LifecycleError> {
    let owned: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &owned, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).into_owned();
    match run.end {
        ShellEnd::Exited(0) => Ok(output),
        ShellEnd::Exited(_) if is_permission(&output) => Err(LifecycleError::Permission(output)),
        ShellEnd::Exited(_) => Err(LifecycleError::Remote(output)),
        end => Err(LifecycleError::Transport(format!(
            "aa ended without an exit status ({end:?})"
        ))),
    }
}

/// The device text behind a successful run, or the refusal itself: `aa` prints its verdict and
/// the wrapper still exits 0 for some refusals, so the success line is the positive evidence.
fn expect(output: String, line: &str, argv: &[&str]) -> Result<String, LifecycleError> {
    if output.contains(line) {
        Ok(output)
    } else {
        Err(LifecycleError::Remote(if output.trim().is_empty() {
            format!("{} printed nothing", argv.join(" "))
        } else {
            output
        }))
    }
}

fn owned(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|arg| arg.to_string()).collect()
}

/// `aa start -a <ability> -b <bundle>`.
pub(crate) fn start(
    conn: &mut HdcConn,
    bundle: &str,
    ability: &str,
    idle: Duration,
) -> Result<LifecycleRun, LifecycleError> {
    check_name("bundle", bundle)?;
    check_name("ability", ability)?;
    let argv = vec!["aa", "start", "-a", ability, "-b", bundle];
    let output = run(conn, &argv, idle)?;
    let output = expect(output, "start ability successfully", &argv)?;
    Ok(LifecycleRun {
        action: LifecycleAction::Start,
        bundle: bundle.to_string(),
        ability: Some(ability.to_string()),
        argv: owned(&argv),
        output,
        pid: None,
        level: None,
        debug_state: None,
    })
}

/// `aa force-stop <bundle>`.
pub(crate) fn force_stop(
    conn: &mut HdcConn,
    bundle: &str,
    idle: Duration,
) -> Result<LifecycleRun, LifecycleError> {
    check_name("bundle", bundle)?;
    let argv = vec!["aa", "force-stop", bundle];
    let output = run(conn, &argv, idle)?;
    Ok(LifecycleRun {
        action: LifecycleAction::ForceStop,
        bundle: bundle.to_string(),
        ability: None,
        argv: owned(&argv),
        output,
        pid: None,
        level: None,
        debug_state: None,
    })
}

/// The appdebug mode rules, split out so the CLI can refuse a bad combination before it opens a
/// connection (the device must never be contacted for a usage error).
pub(crate) fn check_appdebug(
    bundle: Option<&str>,
    persist: bool,
    cancel: bool,
    get: bool,
) -> Result<(), LifecycleError> {
    match (bundle, cancel, get) {
        (Some(_), true, _) | (Some(_), _, true) => {
            return Err(LifecycleError::Usage(
                "--bundle cannot be combined with --cancel or --get".to_string(),
            ))
        }
        (None, true, true) => {
            return Err(LifecycleError::Usage(
                "--cancel and --get are different appdebug queries".to_string(),
            ))
        }
        (None, false, false) => {
            return Err(LifecycleError::Usage(
                "appdebug needs --bundle <name>, --cancel or --get".to_string(),
            ))
        }
        (None, _, _) if persist => {
            return Err(LifecycleError::Usage(
                "--persist needs --bundle <name>".to_string(),
            ))
        }
        _ => {}
    }
    if let Some(bundle) = bundle {
        check_name("bundle", bundle)?;
    }
    Ok(())
}

/// `aa attach -b <bundle>`: put the app into debugging mode.
pub(crate) fn attach(
    conn: &mut HdcConn,
    bundle: &str,
    idle: Duration,
) -> Result<LifecycleRun, LifecycleError> {
    check_name("bundle", bundle)?;
    let argv = vec!["aa", "attach", "-b", bundle];
    let output = run(conn, &argv, idle)?;
    let output = expect(output, "attach app debug successfully", &argv)?;
    Ok(LifecycleRun {
        action: LifecycleAction::Attach,
        bundle: bundle.to_string(),
        ability: None,
        argv: owned(&argv),
        output,
        pid: None,
        level: None,
        debug_state: None,
    })
}

/// `aa detach -b <bundle>`: take the app out of debugging mode.
pub(crate) fn detach(
    conn: &mut HdcConn,
    bundle: &str,
    idle: Duration,
) -> Result<LifecycleRun, LifecycleError> {
    check_name("bundle", bundle)?;
    let argv = vec!["aa", "detach", "-b", bundle];
    let output = run(conn, &argv, idle)?;
    let output = expect(output, "detach app debug successfully", &argv)?;
    Ok(LifecycleRun {
        action: LifecycleAction::Detach,
        bundle: bundle.to_string(),
        ability: None,
        argv: owned(&argv),
        output,
        pid: None,
        level: None,
        debug_state: None,
    })
}

/// `aa appdebug`: set (`-b <bundle> [-p]`), cancel (`-c`) or read (`-g`) the
/// waiting-for-debugging state.
///
/// Exactly one mode is accepted. `-p` only makes sense with `-b`; `-c` and `-g` are queries of
/// their own, so mixing them is refused before the device is called.
pub(crate) fn appdebug(
    conn: &mut HdcConn,
    bundle: Option<&str>,
    persist: bool,
    cancel: bool,
    get: bool,
    idle: Duration,
) -> Result<LifecycleRun, LifecycleError> {
    check_appdebug(bundle, persist, cancel, get)?;
    let (argv, bundle_name): (Vec<String>, String) = if let Some(bundle) = bundle {
        let mut argv = vec![
            "aa".to_string(),
            "appdebug".to_string(),
            "-b".to_string(),
            bundle.to_string(),
        ];
        if persist {
            argv.push("-p".to_string());
        }
        (argv, bundle.to_string())
    } else if cancel {
        (
            vec!["aa".to_string(), "appdebug".to_string(), "-c".to_string()],
            String::new(),
        )
    } else {
        (
            vec!["aa".to_string(), "appdebug".to_string(), "-g".to_string()],
            String::new(),
        )
    };
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    let output = run(conn, &refs, idle)?;
    let debug_state = if get {
        let state = parse_debug_state(&output);
        if state.bundle.is_none() && state.persist.is_none() && output.trim().is_empty() {
            return Err(LifecycleError::Remote(
                "appdebug -g printed nothing".to_string(),
            ));
        }
        Some(state)
    } else {
        let output = expect(output, "app debug successfully", &refs)?;
        return Ok(LifecycleRun {
            action: LifecycleAction::AppDebug,
            bundle: bundle_name,
            ability: None,
            argv,
            output,
            pid: None,
            level: None,
            debug_state: None,
        });
    };
    Ok(LifecycleRun {
        action: LifecycleAction::AppDebug,
        bundle: bundle_name,
        ability: None,
        argv,
        output,
        pid: None,
        level: None,
        debug_state,
    })
}

/// The `bundle name: X, persist: false` line `aa appdebug -g` prints.
fn parse_debug_state(text: &str) -> DebugState {
    let mut state = DebugState::default();
    let flattened = text.replace(['\n', '\r'], ",");
    for segment in flattened.split(',') {
        let segment = segment.trim();
        if let Some(rest) = segment.strip_prefix("bundle name") {
            if let Some(value) = rest.trim_start().strip_prefix(':') {
                let value = value.trim();
                if !value.is_empty() {
                    state.bundle = Some(value.to_string());
                }
            }
        } else if let Some(rest) = segment.strip_prefix("persist") {
            if let Some(value) = rest.trim_start().strip_prefix(':') {
                state.persist = value.trim().parse().ok();
            }
        }
    }
    state
}

/// The documented `AbilityConstant.MemoryLevel` range, split out for the CLI's pre-connect check.
pub(crate) fn check_memory_level(level: u8) -> Result<(), LifecycleError> {
    if level > 2 {
        return Err(LifecycleError::Usage(format!(
            "memory level must be 0 (moderate), 1 (low) or 2 (critical), got {level}"
        )));
    }
    Ok(())
}

/// `aa send-memory-level -p <pid> -l <level>`: trigger `onMemoryLevel` for one process.
///
/// The level is `AbilityConstant.MemoryLevel`: 0 moderate, 1 low, 2 critical. The device answers
/// `send memory level successfully.`; a bad pid/level is `error: failed to send memory level.`
pub(crate) fn send_memory_level(
    conn: &mut HdcConn,
    pid: u32,
    level: u8,
    idle: Duration,
) -> Result<LifecycleRun, LifecycleError> {
    check_memory_level(level)?;
    let pid_text = pid.to_string();
    let level_text = level.to_string();
    let argv = vec![
        "aa",
        "send-memory-level",
        "-p",
        pid_text.as_str(),
        "-l",
        level_text.as_str(),
    ];
    let output = run(conn, &argv, idle)?;
    let output = expect(output, "send memory level successfully", &argv)?;
    Ok(LifecycleRun {
        action: LifecycleAction::SendMemoryLevel,
        bundle: String::new(),
        ability: None,
        argv: owned(&argv),
        output,
        pid: Some(pid),
        level: Some(level),
        debug_state: None,
    })
}

/// The commands the `aa` tool documents (`docs/tools/aa-tool.md` §aa Commands).
///
/// The list is here so the Blocked verdict for a bundle-level `stop` is pinned to the source
/// rather than to memory: `stop` is absent, `force-stop` is the app-level stop and
/// `stop-service` is service-scoped.
#[cfg(test)]
pub(crate) const AA_DOCUMENTED_COMMANDS: &[&str] = &[
    "help",
    "start",
    "stop-service",
    "dump",
    "force-stop",
    "test",
    "attach",
    "detach",
    "appdebug",
    "process",
    "send-memory-level",
];

/// Why `device.app.stop` stays Blocked.
#[cfg(test)]
pub(crate) fn bundle_stop_blocked_reason() -> &'static str {
    "aa documents no bundle-level `stop`; the app-level stop is `aa force-stop` \
     (device.app.force-stop) and `aa stop-service` is service-scoped"
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}
