//! `device app …`: the bundle-manager leaves of `bm`, the argv grammar and the text verdicts.
//!
//! Every form is the one the upstream shell tool builds
//! (`bundlemanager_bundle_tool/frameworks/src/bundle_command.cpp` and
//! `quick_fix_command.cpp`; the tree lived in `bundlemanager_bundle_framework/bundle_tool/`
//! up to OpenHarmony-3.2). The option strings are the ones in that file:
//!
//! - `bm clean [-c|-d] -n <bundle> [-u <userId>]` (`SHORT_OPTIONS` `hp:rn:m:a:cdu:w:s:i:`)
//! - `bm enable|disable -n <bundle> [-a <ability>] [-u <userId>]` (root-version commands)
//! - `bm dump-dependencies -n <bundle> -m <module>` (`"hn:m:"`; the tool refuses a missing `-m`)
//! - `bm dump-shared (-n <bundle> | -a)` (`"hn:a"`)
//! - `bm dump-overlay -b <bundle> [-m <module>] [-t <target-module>] [-u <userId>]` (`"hb:m:t:u:"`)
//! - `bm dump-target-overlay -b <bundle> [-m <module>] [-u <userId>]` (`"hb:m:u:"`)
//! - `bm compile -m <mode> <bundle>` | `bm compile -r <bundle>` | `bm compile -r -a` (`"hm:r:"`;
//!   `-r` takes the bundle as its own argument, and the literal `-a` there means "all bundles")
//! - `bm copy-ap (-n <bundle> | -a)` (`"hn:a"`)
//! - `bm quickfix -q|-r -b <bundle>` and `bm quickfix -a -f <file>… [-d] [-t <target>] [-o]`
//!   (hand-parsed in `RunAsQuickFixCommand`, not `getopt_long`)
//!
//! Two device facts shape the verdicts:
//!
//! 1. `main.cpp` ends with `std::cout << cmd.ExecCommand(); quick_exit(0);` — **`bm` exits 0 for
//!    every subcommand**, refusals included. The answer text, never the status, decides.
//! 2. A subcommand this ROM does not carry (user-version `enable`/`disable`, an older tool without
//!    `compile`) answers `bm: '<cmd>' is not a valid bm command. See 'bm help'.` That is reported
//!    as `DEVICE.NOT_FOUND` with the device's own line, not retried and not hidden.
//!
//! `enable`/`disable` are documented as root-version commands (the doc marks them `<!--DelRow-->`
//! system rows): a user-version device refuses them, and that refusal is reported as
//! `DEVICE.PERMISSION` with the device text instead of being retried or hidden.
//!
//! Each argument is passed as its own argv element; nothing here builds a shell line.

use std::time::Duration;

use crate::device::app_lifecycle::check_name;
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// The three `quickfix` shapes the tool parses by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuickfixAction {
    /// `bm quickfix -q -b <bundle>`
    Query,
    /// `bm quickfix -r -b <bundle>`
    Remove,
    /// `bm quickfix -a -f <file>… [-d] [-t <target>] [-o]`
    Apply {
        files: Vec<String>,
        target: Option<String>,
        debug: bool,
        overwrite: bool,
    },
}

/// One bm command with every flag this client exposes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BmAction {
    /// `bm clean`: clear the cache (default) or the data directory.
    Clean { data: bool },
    /// `bm enable`: enable the bundle, or one ability of it.
    Enable { ability: Option<String> },
    /// `bm disable`: disable the bundle, or one ability of it.
    Disable { ability: Option<String> },
    /// `bm dump-dependencies`: the shared libraries the bundle or one module depends on.
    DumpDependencies { module: Option<String> },
    /// `bm quickfix`: patch install/query/remove.
    Quickfix(QuickfixAction),
    /// `bm compile`: AOT compile one bundle (`-m <mode> <bundle>`) or reset it (`-r <bundle>`).
    Compile {
        mode: Option<String>,
        reset: bool,
        all: bool,
    },
    /// `bm copy-ap`: copy the bundle's `ap` files to `/data/local/pgo` (all bundles with `-a`).
    CopyAp { all: bool },
    /// `bm dump-shared`: inter-application shared library information (all with `-a`).
    DumpShared { all: bool },
    /// `bm dump-overlay`: overlay information of one overlay bundle (flag is `-b`, not `-n`).
    DumpOverlay {
        module: Option<String>,
        target_module: Option<String>,
    },
    /// `bm dump-target-overlay`: overlay information of one target bundle.
    DumpTargetOverlay { module: Option<String> },
}

impl BmAction {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            BmAction::Clean { .. } => "clear",
            BmAction::Enable { .. } => "enable",
            BmAction::Disable { .. } => "disable",
            BmAction::DumpDependencies { .. } => "dump-dependencies",
            BmAction::Quickfix(_) => "quickfix",
            BmAction::Compile { .. } => "compile",
            BmAction::CopyAp { .. } => "copy-ap",
            BmAction::DumpShared { .. } => "dump-shared",
            BmAction::DumpOverlay { .. } => "dump-overlay",
            BmAction::DumpTargetOverlay { .. } => "dump-target-overlay",
        }
    }

    /// Read-only: the command prints facts, it does not change the bundle or the device.
    pub(crate) fn is_read_only(&self) -> bool {
        matches!(
            self,
            BmAction::DumpDependencies { .. }
                | BmAction::DumpShared { .. }
                | BmAction::DumpOverlay { .. }
                | BmAction::DumpTargetOverlay { .. }
                | BmAction::Quickfix(QuickfixAction::Query)
        )
    }

    /// True when the command names one bundle on the command line (`-n`/`-b`); the `-a` forms and
    /// `quickfix -a -f` name none, so a bundle argument is neither validated nor emitted there.
    fn names_bundle(&self) -> bool {
        match self {
            BmAction::Clean { .. }
            | BmAction::Enable { .. }
            | BmAction::Disable { .. }
            | BmAction::DumpDependencies { .. }
            | BmAction::DumpOverlay { .. }
            | BmAction::DumpTargetOverlay { .. }
            | BmAction::Quickfix(QuickfixAction::Query)
            | BmAction::Quickfix(QuickfixAction::Remove) => true,
            BmAction::Quickfix(QuickfixAction::Apply { .. }) => false,
            BmAction::Compile { all, .. }
            | BmAction::CopyAp { all }
            | BmAction::DumpShared { all } => !*all,
        }
    }
}

#[derive(Debug)]
pub(crate) enum BmError {
    Usage(String),
    Transport(String),
    Remote(String),
    Permission(String),
    /// The device's `bm` does not carry this subcommand (user-version ROM, older tool).
    Unsupported(String),
}

impl std::fmt::Display for BmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BmError::Usage(text)
            | BmError::Transport(text)
            | BmError::Remote(text)
            | BmError::Permission(text)
            | BmError::Unsupported(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for BmError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => BmError::Transport(error.to_string()),
            _ => BmError::Remote(error.to_string()),
        }
    }
}

/// One bm invocation: the exact argv and the device's own text.
#[derive(Debug, Clone)]
pub(crate) struct BmRun {
    pub action: &'static str,
    pub bundle: String,
    pub argv: Vec<String>,
    pub output: String,
}

/// Build the argv for one action. Split out so the tests pin the order and the exact tokens
/// without a daemon.
pub(crate) fn argv(action: &BmAction, bundle: &str, user: Option<u32>) -> Vec<String> {
    let mut argv: Vec<String> = vec!["bm".to_string()];
    match action {
        BmAction::Clean { data } => {
            argv.push("clean".to_string());
            argv.push(if *data { "-d" } else { "-c" }.to_string());
            argv.push("-n".to_string());
            argv.push(bundle.to_string());
            push_user(&mut argv, user);
        }
        BmAction::Enable { ability } | BmAction::Disable { ability } => {
            argv.push(if matches!(action, BmAction::Enable { .. }) {
                "enable".to_string()
            } else {
                "disable".to_string()
            });
            argv.push("-n".to_string());
            argv.push(bundle.to_string());
            if let Some(ability) = ability {
                argv.push("-a".to_string());
                argv.push(ability.clone());
            }
            push_user(&mut argv, user);
        }
        BmAction::DumpDependencies { module } => {
            argv.push("dump-dependencies".to_string());
            argv.push("-n".to_string());
            argv.push(bundle.to_string());
            if let Some(module) = module {
                argv.push("-m".to_string());
                argv.push(module.clone());
            }
        }
        BmAction::Quickfix(quickfix) => {
            argv.push("quickfix".to_string());
            match quickfix {
                QuickfixAction::Query => {
                    argv.push("-q".to_string());
                    argv.push("-b".to_string());
                    argv.push(bundle.to_string());
                }
                QuickfixAction::Remove => {
                    argv.push("-r".to_string());
                    argv.push("-b".to_string());
                    argv.push(bundle.to_string());
                }
                QuickfixAction::Apply {
                    files,
                    target,
                    debug,
                    overwrite,
                } => {
                    // `RunAsQuickFixCommand` expects `-a` to be followed by `-f`, then the file
                    // list, then any `-d`/`-t`/`-o` switch.
                    argv.push("-a".to_string());
                    argv.push("-f".to_string());
                    argv.extend(files.iter().cloned());
                    if *debug {
                        argv.push("-d".to_string());
                    }
                    if let Some(target) = target {
                        argv.push("-t".to_string());
                        argv.push(target.clone());
                    }
                    if *overwrite {
                        argv.push("-o".to_string());
                    }
                }
            }
        }
        BmAction::Compile { mode, reset, all } => {
            argv.push("compile".to_string());
            if *all {
                // `-r` takes the bundle as its own argument; the literal `-a` there is "all".
                argv.push("-r".to_string());
                argv.push("-a".to_string());
            } else if *reset {
                argv.push("-r".to_string());
                argv.push(bundle.to_string());
            } else if let Some(mode) = mode {
                argv.push("-m".to_string());
                argv.push(mode.clone());
                // `argv_[optind + 1]`: the bundle name is the positional after `-m <mode>`.
                argv.push(bundle.to_string());
            }
        }
        BmAction::CopyAp { all } => {
            argv.push("copy-ap".to_string());
            push_bundle_or_all(&mut argv, bundle, *all);
        }
        BmAction::DumpShared { all } => {
            argv.push("dump-shared".to_string());
            push_bundle_or_all(&mut argv, bundle, *all);
        }
        BmAction::DumpOverlay {
            module,
            target_module,
        } => {
            argv.push("dump-overlay".to_string());
            argv.push("-b".to_string());
            argv.push(bundle.to_string());
            if let Some(module) = module {
                argv.push("-m".to_string());
                argv.push(module.clone());
            }
            if let Some(target_module) = target_module {
                argv.push("-t".to_string());
                argv.push(target_module.clone());
            }
            push_user(&mut argv, user);
        }
        BmAction::DumpTargetOverlay { module } => {
            argv.push("dump-target-overlay".to_string());
            argv.push("-b".to_string());
            argv.push(bundle.to_string());
            if let Some(module) = module {
                argv.push("-m".to_string());
                argv.push(module.clone());
            }
            push_user(&mut argv, user);
        }
    }
    argv
}

fn push_user(argv: &mut Vec<String>, user: Option<u32>) {
    if let Some(user) = user {
        argv.push("-u".to_string());
        argv.push(user.to_string());
    }
}

fn push_bundle_or_all(argv: &mut Vec<String>, bundle: &str, all: bool) {
    if all {
        argv.push("-a".to_string());
    } else {
        argv.push("-n".to_string());
        argv.push(bundle.to_string());
    }
}

/// Validate the arguments before any device call.
pub(crate) fn validate(action: &BmAction, bundle: &str) -> Result<(), BmError> {
    if action.names_bundle() {
        check_name("bundle", bundle).map_err(|error| BmError::Usage(error.to_string()))?;
    }
    match action {
        BmAction::Enable { ability } | BmAction::Disable { ability } => {
            if let Some(ability) = ability {
                check_name("ability", ability)
                    .map_err(|error| BmError::Usage(error.to_string()))?;
            }
        }
        // `RunAsDumpSharedDependenciesCommand`: `bundleName.size() == 0 || moduleName.size() == 0`
        // is refused with `HELP_MSG_NO_REMOVABLE_OPTION`, so `-m` is not optional on the device.
        BmAction::DumpDependencies { module } => {
            let module = module.as_deref().ok_or_else(|| {
                BmError::Usage(
                    "bm dump-dependencies needs -m <module>: the tool refuses a bundle alone"
                        .to_string(),
                )
            })?;
            check_name("module", module).map_err(|error| BmError::Usage(error.to_string()))?;
        }
        BmAction::Quickfix(QuickfixAction::Query) | BmAction::Quickfix(QuickfixAction::Remove) => {}
        BmAction::Quickfix(QuickfixAction::Apply {
            files,
            target,
            debug,
            overwrite,
        }) => {
            if files.is_empty() {
                return Err(BmError::Usage(
                    "bm quickfix -a needs at least one -f <file> or <dir>".to_string(),
                ));
            }
            for file in files {
                check_device_path("quickfix file", file)?;
            }
            if let Some(target) = target {
                check_device_path("quickfix target", target)?;
            }
            if *debug && target.is_some() {
                return Err(BmError::Usage(
                    "bm quickfix: -d and -t name different deploy paths; give one".to_string(),
                ));
            }
            let _ = overwrite;
        }
        BmAction::Compile { mode, reset, all } => {
            if !*reset && *all {
                return Err(BmError::Usage(
                    "bm compile: -a only joins -r (`bm compile -r -a`)".to_string(),
                ));
            }
            if !*reset && mode.is_none() {
                return Err(BmError::Usage(
                    "bm compile needs -m <mode> <bundle> or -r <bundle>".to_string(),
                ));
            }
            if *reset && mode.is_some() {
                return Err(BmError::Usage(
                    "bm compile: -m and -r are different runs; give one".to_string(),
                ));
            }
            if let Some(mode) = mode {
                check_name("compile mode", mode)
                    .map_err(|error| BmError::Usage(error.to_string()))?;
            }
        }
        BmAction::CopyAp { .. } | BmAction::DumpShared { .. } => {}
        BmAction::DumpOverlay {
            module,
            target_module,
        } => {
            for (kind, value) in [("module", module), ("target module", target_module)] {
                if let Some(value) = value {
                    check_name(kind, value).map_err(|error| BmError::Usage(error.to_string()))?;
                }
            }
        }
        BmAction::DumpTargetOverlay { module } => {
            if let Some(module) = module {
                check_name("module", module).map_err(|error| BmError::Usage(error.to_string()))?;
            }
        }
        BmAction::Clean { .. } => {}
    }
    Ok(())
}

/// A device path this tool will accept as one argv element. `bm` runs it as an argument, not a
/// shell line, but a path is still the one place a caller could smuggle shell syntax into the
/// wrapper, so the set that may pass is spelled out.
fn check_device_path(kind: &str, path: &str) -> Result<(), BmError> {
    if path.is_empty() {
        return Err(BmError::Usage(format!("{kind} path is empty")));
    }
    if path.starts_with('-') {
        return Err(BmError::Usage(format!(
            "{kind} path {path:?} looks like an option"
        )));
    }
    if !path.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '?' | '=')
    }) {
        return Err(BmError::Usage(format!(
            "{kind} path {path:?} must be letters/digits//._-+:?="
        )));
    }
    Ok(())
}

/// Run one bm action on the open session.
pub(crate) fn run(
    conn: &mut HdcConn,
    action: &BmAction,
    bundle: &str,
    user: Option<u32>,
    idle: Duration,
) -> Result<BmRun, BmError> {
    validate(action, bundle)?;
    let argv = argv(action, bundle, user);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let output = String::from_utf8_lossy(&run.output).into_owned();
    let finish = |output: String| BmRun {
        action: action.name(),
        bundle: bundle.to_string(),
        argv: argv.clone(),
        output,
    };
    match run.end {
        // `bm` answers 0 for every subcommand (main.cpp `quick_exit(0)`), so both read-only and
        // write leaves take their verdict from the text.
        ShellEnd::Exited(0) => {
            verdict(action, &output)?;
            Ok(finish(output))
        }
        ShellEnd::Exited(_) if is_permission(&output) => Err(BmError::Permission(output)),
        ShellEnd::Exited(_) if is_unsupported(&output) => Err(BmError::Unsupported(output)),
        ShellEnd::Exited(_) => Err(BmError::Remote(output)),
        end => Err(BmError::Transport(format!(
            "{} ended without an exit status ({end:?})",
            action.name()
        ))),
    }
}

/// The device text decides: the tool's own success line is the positive evidence, and its
/// documented failure sentences are the refusal. The texts are the ones in `bundle_command.h`
/// (`COMPILE_SUCCESS_OK`, `COMPILE_RESET`, `STRING_DUMP_OVERLAY_OK`, `HELP_MSG_*_FAILED`) and in
/// `quick_fix_command.cpp`.
fn verdict(action: &BmAction, text: &str) -> Result<(), BmError> {
    if is_unsupported(text) {
        return Err(BmError::Unsupported(text.to_string()));
    }
    if is_permission(text) {
        return Err(BmError::Permission(text.to_string()));
    }
    if printed_error(text) {
        return Err(BmError::Remote(text.to_string()));
    }
    let lowered = text.to_ascii_lowercase();
    let accepted = match action {
        BmAction::Clean { .. } => lowered.contains("success"),
        BmAction::Enable { .. } => lowered.contains("success") && lowered.contains("enable"),
        BmAction::Disable { .. } => lowered.contains("success") && lowered.contains("disable"),
        BmAction::DumpDependencies { .. } | BmAction::DumpShared { .. } => !text.trim().is_empty(),
        BmAction::Quickfix(QuickfixAction::Query) => text.contains("ApplicationQuickFixInfo"),
        BmAction::Quickfix(QuickfixAction::Remove) => {
            lowered.contains("delete quick fix successfully")
        }
        BmAction::Quickfix(QuickfixAction::Apply { .. }) => {
            lowered.contains("apply quickfix succeed")
        }
        BmAction::Compile { reset, .. } => {
            if *reset {
                lowered.contains("reset aot success")
            } else {
                lowered.contains("compile aot success")
            }
        }
        // `CopyAp` prints one `\t<result>` line per bundle and nothing at all when it declines.
        BmAction::CopyAp { .. } => text.lines().any(|line| line.starts_with('\t')),
        BmAction::DumpOverlay { .. } => text.contains("overlay info is:"),
        BmAction::DumpTargetOverlay { .. } => text.contains("target overlay info is:"),
    };
    if accepted {
        Ok(())
    } else {
        Err(BmError::Remote(if text.trim().is_empty() {
            format!("{} printed no success line", action.name())
        } else {
            text.to_string()
        }))
    }
}

/// `bm` failures this ROM reports with exit 0: every one starts with `error:` on stdout.
fn printed_error(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("error:") || trimmed.starts_with("error ")
}

fn is_permission(text: &str) -> bool {
    text.contains("Permission denied")
        || text.contains("not permitted")
        || text.contains("only root")
        || text.contains("Permission")
}

/// `ShellCommand::GetCommandErrorMsg` (`bm: '<cmd>' is not a valid bm command. See 'bm help'.`)
/// and `MSG_ERR_BUNDLEMANAGER_OVERLAY_FEATURE_IS_NOT_SUPPORTED` (`feature is not supported.`).
fn is_unsupported(text: &str) -> bool {
    text.contains("is not a valid bm command") || text.contains("not supported")
}
