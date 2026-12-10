//! `device app start/force-stop`: controlled app lifecycle over the device's own `aa` tool.
//!
//! `aa start -a <ability> -b <bundle>` and `aa force-stop <bundle>` are the real device forms
//! (measured in this repo's M3/M4 runs). Every argument is passed as its own argv element, so a
//! bundle or ability name can never be re-parsed by the device shell. There is deliberately no
//! `stop` here: the device's stop-for-an-app operation is `aa force-stop`; `aa stop-service` is
//! service-scoped, and no evidence of a bundle-level `aa stop` exists — it stays a blocked row.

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
}

/// Validate one bundle/ability name: identifiers only, so nothing can be parsed as a flag.
fn check_name(kind: &str, name: &str) -> Result<(), LifecycleError> {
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
    if !output.contains("start ability successfully") {
        return Err(LifecycleError::Remote(if output.trim().is_empty() {
            "aa start printed nothing".to_string()
        } else {
            output
        }));
    }
    Ok(LifecycleRun {
        action: LifecycleAction::Start,
        bundle: bundle.to_string(),
        ability: Some(ability.to_string()),
        argv: argv.iter().map(|arg| arg.to_string()).collect(),
        output,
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
        argv: argv.iter().map(|arg| arg.to_string()).collect(),
        output,
    })
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("Permission")
}
