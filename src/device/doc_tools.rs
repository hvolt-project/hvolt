//! Read-only faces of the documented device tools: `param`, `toybox`, `power-shell`, `cem`,
//! `anm`, `atm`, `devicedebug`, `hiprofiler_cmd`, `uinput`, and `mediatool query`.
//!
//! Every command here is a verbatim device argv from the SDK's tool docs (`tools/param-tool.md`,
//! `tools/power-shell.md`, `tools/cem-tool.md`, `tools/anm-tool.md`, `tools/atm-tool.md`,
//! `tools/devicedebug-tool.md`, `tools/toybox.md`, `mediatool.md`) plus the device-side argv the
//! `DEV-15/16 profiler audit` and `DEV-26 media audit` recorded.
//!
//! `param set`/`param save`, `atm perm -g/-c/-r` and `cem publish` are the module's write
//! faces. Each is an explicit write the caller names: a mistyped `param` value is one
//! `param get` away, and an `atm perm` change is reversible by its opposite (`-g` ↔ `-c`) or
//! by `-r` for the `user_grant` state. The device answers both families in its own
//! vocabulary and exits 0 even when it refuses, so the answer text — not the exit status —
//! decides (see `check_write_answer`, `check_perm_answer`). `cem publish` is bounded: only
//! custom reverse-domain events pass its whitelist, never a system event. The remaining write
//! faces (`power-shell setmode/wakeup/suspend/timeout`, `anm setting`, `uinput -M/-m`) stay refused
//! by the CLI with the read-only alternative named, and are never generated as argv.
//! `devicedebug kill` is the one write face outside this module: its argv and its exit-status
//! mapping live in [`crate::device::devicedebug`].
//!
//! A tool command is run through the same non-interactive shell channel as `device shell`
//! (`shell::run_argv`), so argument boundaries stay intact and the exit status is the wrapper's
//! nonce record, not a guess. Some tools print their help and exit non-zero (`mediatool` exits
//! 255 on `--help`); those documented cases pass `ok_codes` explicitly instead of being
//! silently accepted.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd, ShellError};

/// Idle budget for one tool invocation; `param wait` raises it to cover its own timeout.
pub(crate) const TOOL_IDLE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolOutput {
    pub tool: String,
    pub argv: Vec<String>,
    pub end: ShellEnd,
    pub raw: String,
    pub remote_exit: Option<u8>,
}

#[derive(Debug)]
pub(crate) enum ToolError {
    /// The request itself is malformed; nothing was sent to the device.
    Usage(String),
    /// The device shell refused the command (`Permission denied`).
    Permission(String),
    /// The tool is not on this device (`inaccessible or not found`, exit 127).
    NotFound(String),
    /// The transport failed or the idle budget expired.
    Transport(String),
    /// The tool ran and reported its own failure.
    Remote(String),
    /// The tool ran and its output could not be parsed as the documented shape.
    Protocol(String),
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::Usage(text)
            | ToolError::Permission(text)
            | ToolError::NotFound(text)
            | ToolError::Transport(text)
            | ToolError::Remote(text)
            | ToolError::Protocol(text) => f.write_str(text),
        }
    }
}

impl From<ShellError> for ToolError {
    fn from(error: ShellError) -> Self {
        match error {
            ShellError::Transport(_) => ToolError::Transport(error.to_string()),
            _ => ToolError::Remote(error.to_string()),
        }
    }
}

/// Run one argv with no tolerance for a non-zero exit.
pub(crate) fn run(
    conn: &mut HdcConn,
    tool: &str,
    argv: &[String],
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    run_allow_exit(conn, tool, argv, idle, &[])
}

/// Run one argv, treating the listed exit codes as success.
///
/// The allow-list exists for documented behaviours only: `mediatool --help` exits 255 on the
/// device the DEV-26 audit recorded, and `toybox --version` exits 0. Anything else stays a
/// remote failure with the device's own text kept.
pub(crate) fn run_allow_exit(
    conn: &mut HdcConn,
    tool: &str,
    argv: &[String],
    idle: Duration,
    ok_codes: &[u8],
) -> Result<ToolOutput, ToolError> {
    if argv.is_empty() {
        return Err(ToolError::Usage("empty device argv".to_string()));
    }
    let stop = AtomicBool::new(false);
    let run = shell::run_argv(conn, argv, idle, &stop)?;
    let raw = String::from_utf8_lossy(&run.output).into_owned();
    let remote_exit = match run.end {
        ShellEnd::Exited(code) => Some(code),
        _ => None,
    };
    if let Some(code) = remote_exit {
        if code != 0 && !ok_codes.contains(&code) {
            return Err(classify(tool, code, &raw));
        }
    }
    match run.end {
        ShellEnd::Exited(_) => Ok(ToolOutput {
            tool: tool.to_string(),
            argv: argv.to_vec(),
            end: run.end,
            raw,
            remote_exit,
        }),
        ShellEnd::TimedOut => Err(ToolError::Transport(format!(
            "{tool} produced no output for {}s",
            idle.as_secs()
        ))),
        ShellEnd::TransportBroken => Err(ToolError::Transport(format!(
            "{tool}: the device closed the channel before an exit status"
        ))),
        ShellEnd::ExitUnknown => Err(ToolError::Remote(format!(
            "{tool}: the command ended without the exit record (exec or wrapper replaced)"
        ))),
    }
}

/// Map a non-zero exit to the contract's error family, keeping the device's own text.
fn classify(tool: &str, code: u8, raw: &str) -> ToolError {
    let text = raw.trim();
    let excerpt: String = text.chars().take(400).collect();
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("permission denied")
        || lowered.contains("operation not permitted")
        || lowered.contains("not allowed")
        || lowered.contains("forbid")
        // `param set`/`param save` refuse with this text; a device that also exits non-zero for
        // the same refusal keeps the same verdict.
        || lowered.contains("errnum is:1001")
    {
        return ToolError::Permission(format!("{tool} was refused: {excerpt}"));
    }
    if lowered.contains("inaccessible or not found") || code == 127 {
        return ToolError::NotFound(format!("{tool} is not available on this device: {excerpt}"));
    }
    ToolError::Remote(format!("{tool} exited {code}: {excerpt}"))
}

/// The one JSON body every tool command prints: the exact argv, the end state, and the parsed
/// answer under `parsed`. The shared `device.tool.data` shape covers all of them.
pub(crate) fn data(
    schema: &str,
    run: &ToolOutput,
    parsed: serde_json::Value,
    truncated: bool,
) -> serde_json::Value {
    serde_json::json!({
        "schema": schema,
        "tool": run.tool,
        "argv": run.argv,
        "end": end_label(run.end),
        "remote_exit": run.remote_exit,
        "raw_text": run.raw,
        "raw_bytes": run.raw.len(),
        "truncated": truncated,
        "parsed": parsed,
    })
}

/// Human name of the shell end state, shared by every tool payload.
pub(crate) fn end_label(end: ShellEnd) -> &'static str {
    match end {
        ShellEnd::Exited(_) => "exited",
        ShellEnd::ExitUnknown => "exit_unknown",
        ShellEnd::TimedOut => "timed_out",
        ShellEnd::TransportBroken => "transport_broken",
    }
}

/// A tool's raw text printed when `--json` is not asked for.
pub(crate) fn print_raw(run: &ToolOutput) {
    print!("{}", run.raw);
    if !run.raw.ends_with('\n') && !run.raw.is_empty() {
        println!();
    }
}

/// The refusal every write/system-state subcommand answers with: the action is named, the
/// policy that keeps hvolt out of it, and the read-only face that is implemented instead.
pub(crate) fn refused_write(tool: &str, action: &str, read_only: &str) -> ToolError {
    ToolError::Permission(format!(
        "{tool} {action} changes device state; hvolt does not perform it (read-only face: {read_only})"
    ))
}

// ── param (DEV-20) ──────────────────────────────────────────────────────────────────────────

/// `param ls [-r] [name]`: list system parameters (optionally matching `name`).
pub(crate) fn param_list(
    conn: &mut HdcConn,
    recursive: bool,
    name: Option<&str>,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let mut argv = vec!["param".to_string(), "ls".to_string()];
    if recursive {
        argv.push("-r".to_string());
    }
    if let Some(name) = name {
        check_name(name)?;
        argv.push(name.to_string());
    }
    run(conn, "param", &argv, idle)
}

/// `param get [name]`: read one parameter (or every parameter when no name is given).
pub(crate) fn param_get(
    conn: &mut HdcConn,
    name: Option<&str>,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let mut argv = vec!["param".to_string(), "get".to_string()];
    if let Some(name) = name {
        check_name(name)?;
        argv.push(name.to_string());
    }
    run(conn, "param", &argv, idle)
}

/// `param wait name [value] [timeout]`: block until the parameter matches.
///
/// The idle budget is the requested timeout plus a margin, so the transport timeout never fires
/// before the device's own wait does.
pub(crate) fn param_wait(
    conn: &mut HdcConn,
    name: &str,
    value: Option<&str>,
    timeout_s: Option<u32>,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    check_name(name)?;
    if let Some(value) = value {
        check_name(value)?;
    }
    let seconds = timeout_s.unwrap_or(30);
    if seconds == 0 || seconds > 3600 {
        return Err(ToolError::Usage(
            "param wait timeout must be 1..=3600 seconds".to_string(),
        ));
    }
    let mut argv = vec!["param".to_string(), "wait".to_string(), name.to_string()];
    if let Some(value) = value {
        argv.push(value.to_string());
        argv.push(seconds.to_string());
    } else {
        // `param wait <name>` without a value needs the timeout slot skipped, but the device
        // grammar is positional (`name [value] [timeout]`), so an explicit value wildcard keeps
        // the timeout meaningful and is the documented "any value" form.
        argv.push("*".to_string());
        argv.push(seconds.to_string());
    }
    let budget = idle.max(Duration::from_secs(u64::from(seconds) + 10));
    run(conn, "param", &argv, budget)
}

/// `param set name value`: write one system parameter.
///
/// The only write face of this module. Both tokens are named by the caller, and the previous
/// value is one `param get` away, so a mistyped value is recoverable. The service answers in its
/// own words and exits 0 either way, so [`check_write_answer`] decides success.
pub(crate) fn param_set(
    conn: &mut HdcConn,
    name: &str,
    value: &str,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    check_name(name)?;
    check_value(value)?;
    let argv = vec![
        "param".to_string(),
        "set".to_string(),
        name.to_string(),
        value.to_string(),
    ];
    let output = run(conn, "param", &argv, idle)?;
    check_write_answer("set", &output.raw)?;
    Ok(output)
}

/// `param save`: persist the current parameter values (`param save`).
///
/// Same answer contract as `param set`; the success record is `Save persist parameters success`.
pub(crate) fn param_save(conn: &mut HdcConn, idle: Duration) -> Result<ToolOutput, ToolError> {
    let argv = vec!["param".to_string(), "save".to_string()];
    let output = run(conn, "param", &argv, idle)?;
    check_write_answer("save", &output.raw)?;
    Ok(output)
}

/// Validate one `param set` request before a session is opened (the CLI's pre-session gate).
pub(crate) fn check_param_write(name: &str, value: &str) -> Result<(), ToolError> {
    check_name(name)?;
    check_value(value)
}

/// A parameter value is one argv token. The shell channel quotes it, so spaces and punctuation
/// survive verbatim; an empty value, a control character, or an absurd length is refused before
/// the device sees it.
fn check_value(value: &str) -> Result<(), ToolError> {
    if value.is_empty() {
        return Err(ToolError::Usage(
            "param value must not be empty".to_string(),
        ));
    }
    if value.len() > 1024 {
        return Err(ToolError::Usage(
            "param value is longer than 1024 bytes".to_string(),
        ));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(ToolError::Usage(
            "param value contains a control character".to_string(),
        ));
    }
    Ok(())
}

/// Decide a `param set`/`param save` answer.
///
/// The tool prints `... success` or `... fail! errNum is:<n>!` and exits 0 either way (measured
/// on the 192.168.3.5 device: `param set const.build.type x` exits 0), so the exit status cannot
/// decide. `errNum 1001` is the service's refusal for a write it will not perform — an unknown
/// or undeclared name, a read-only parameter, or a caller without the parameter's permission —
/// and maps to `DEVICE.PERMISSION`; any other errNum stays a remote failure. The device's own
/// text is kept in both cases.
fn check_write_answer(action: &str, raw: &str) -> Result<(), ToolError> {
    let text = raw.trim();
    let excerpt: String = text.chars().take(400).collect();
    if text.ends_with("success") {
        return Ok(());
    }
    if text.contains("fail! errNum is:") {
        if text.contains("errNum is:1001") {
            return Err(ToolError::Permission(format!(
                "param {action} was refused: {excerpt} (errNum 1001: insufficient permission, read-only, or an unknown parameter name)"
            )));
        }
        return Err(ToolError::Remote(format!(
            "param {action} failed: {excerpt}"
        )));
    }
    Err(ToolError::Remote(format!(
        "param {action} returned neither a success record nor a refusal: {excerpt}"
    )))
}

/// Parameter names are single tokens on the device; a control character or a space would change
/// the argv the device sees.
fn check_name(name: &str) -> Result<(), ToolError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ToolError::Usage("param name must not be empty".to_string()));
    }
    if trimmed.len() > 256 {
        return Err(ToolError::Usage(
            "param name is longer than 256 bytes".to_string(),
        ));
    }
    if trimmed.chars().any(|c| c.is_control() || c == ' ') {
        return Err(ToolError::Usage(
            "param name contains a space or control character".to_string(),
        ));
    }
    Ok(())
}

/// Best-effort `name=value` / `name value` rows from `param ls`/`param get`. The raw text stays
/// authoritative; a line the parser cannot split is skipped, never invented.
pub(crate) fn parse_param_rows(text: &str) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (name, value) = if let Some((name, value)) = line.split_once('=') {
            (name.trim(), value.trim())
        } else {
            match line.split_once(char::is_whitespace) {
                Some((name, value)) => (name.trim(), value.trim()),
                None => (line, ""),
            }
        };
        if name.is_empty() {
            continue;
        }
        rows.push(serde_json::json!({ "name": name, "value": value }));
    }
    rows
}

// ── toybox (DEV-27) ─────────────────────────────────────────────────────────────────────────

/// The read-only `toybox` invocations: the bare command lists the utilities, `--long` lists
/// their paths, `--version` prints the version, `--help` the usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToyboxMode {
    List,
    Long,
    Version,
    Help,
}

impl ToyboxMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ToyboxMode::List => "list",
            ToyboxMode::Long => "long",
            ToyboxMode::Version => "version",
            ToyboxMode::Help => "help",
        }
    }
}

pub(crate) fn toybox(
    conn: &mut HdcConn,
    mode: ToyboxMode,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let argv: Vec<String> = match mode {
        ToyboxMode::List => vec!["toybox".to_string()],
        ToyboxMode::Long => vec!["toybox".to_string(), "--long".to_string()],
        ToyboxMode::Version => vec!["toybox".to_string(), "--version".to_string()],
        ToyboxMode::Help => vec!["toybox".to_string(), "--help".to_string()],
    };
    // `toybox` and `toybox --version` exit 0; `--help` on this family may exit non-zero, and the
    // listing itself is the evidence, so accept any exit and keep `remote_exit` in the payload.
    let mut output = run_allow_exit(conn, "toybox", &argv, idle, &[0, 1, 2, 255])?;
    output.end = ShellEnd::Exited(output.remote_exit.unwrap_or(0));
    Ok(output)
}

/// Toybox prints its utility table as whitespace-separated columns (wrapped at the terminal
/// width); the parsed face keeps the tokens that look like command names.
pub(crate) fn parse_toybox_names(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for token in text.split_whitespace() {
        let candidate =
            token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.');
        if candidate.len() < 2 || candidate.len() > 40 {
            continue;
        }
        if !candidate
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
        {
            continue;
        }
        // Header words from a help/usage block are not utilities.
        if matches!(
            candidate,
            "usage" | "commands" | "command" | "supported" | "available" | "options"
        ) {
            continue;
        }
        if names.iter().any(|existing| existing == candidate) {
            continue;
        }
        names.push(candidate.to_string());
    }
    names.sort();
    names
}

// ── power-shell / cem / anm / atm / devicedebug (DEV-21..24, 28) ────────────────────────────

/// `power-shell help` — the only read-only subcommand the tool documents.
pub(crate) fn power_help(conn: &mut HdcConn, idle: Duration) -> Result<ToolOutput, ToolError> {
    run_allow_exit(
        conn,
        "power-shell",
        &["power-shell".to_string(), "help".to_string()],
        idle,
        &[0, 255],
    )
}

/// `cem dump [-a|-e EVENT]`: print the public events the device recorded. User builds refuse
/// `dump` with `user version cannot use dump`; that text is kept and mapped to the device's own
/// refusal instead of a parse error.
pub(crate) fn cem_dump(
    conn: &mut HdcConn,
    all: bool,
    event: Option<&str>,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    if all && event.is_some() {
        return Err(ToolError::Usage(
            "cem dump takes either --all or --event, not both".to_string(),
        ));
    }
    let mut argv = vec!["cem".to_string(), "dump".to_string()];
    if all {
        argv.push("-a".to_string());
    }
    if let Some(event) = event {
        check_name(event)?;
        argv.push("-e".to_string());
        argv.push(event.to_string());
    }
    run(conn, "cem", &argv, idle)
}

/// `cem help`.
pub(crate) fn cem_help(conn: &mut HdcConn, idle: Duration) -> Result<ToolOutput, ToolError> {
    run_allow_exit(
        conn,
        "cem",
        &["cem".to_string(), "help".to_string()],
        idle,
        &[0, 255],
    )
}

// ── cem publish (DEV-22 write face) ────────────────────────────────────────────────────────
//
// Upstream: `notification_common_event_service/tools/cem/src/common_event_command.cpp`
// (`RunAsPublishCommand` -> `CommonEvent::PublishCommonEventAsUser`; `-e/--event` is required,
// `-d/--data` optional) and `tools/cem/include/common_event_command.h` for the answer strings.
//
// hvolt exposes only `publish <event> [--data]`. The option set is fixed here: the ordered/
// sticky/code/user-id options (`-o/-s/-c/-u`) stay unexposed, and the event name must be a
// custom reverse-domain action so a running subscriber is never woken by hvolt pretending to be
// the OS.

/// Longest event action hvolt forwards; app-defined actions are far shorter.
pub(crate) const EVENT_NAME_MAX: usize = 255;
/// Longest `--data` payload hvolt forwards.
pub(crate) const EVENT_DATA_MAX: usize = 4096;

/// Roots a publishable event may start with: custom reverse-domain actions
/// (`com.example.app.EVENT`). The list is positive on purpose: system events live under
/// `usual.*`/`ohos.*`, and a deny-list would have to track every new OS namespace.
pub(crate) const EVENT_NAME_ROOTS: &[&str] = &[
    "com", "cn", "org", "net", "io", "edu", "gov", "test", "example",
];

/// OS namespaces refused even when a name would otherwise pass the whitelist, so a future
/// `usual.*`-style prefix can never become publishable by accident.
pub(crate) const RESERVED_EVENT_ROOTS: &[&str] = &[
    "usual",
    "ohos",
    "ace",
    "system",
    "device",
    "hdc",
    "common",
    "notification",
    "ability",
    "avsession",
];

/// Validate one publishable event name.
///
/// Malformed names are `Usage` (no device I/O happens). A system namespace or a root outside
/// [`EVENT_NAME_ROOTS`] is `Permission`: the request is well formed, the answer is hvolt's own
/// boundary.
pub(crate) fn check_event_name(name: &str) -> Result<(), ToolError> {
    if name.is_empty() {
        return Err(ToolError::Usage("event name must not be empty".to_string()));
    }
    if name.trim() != name {
        return Err(ToolError::Usage(
            "event name must not start or end with whitespace".to_string(),
        ));
    }
    if name.len() > EVENT_NAME_MAX {
        return Err(ToolError::Usage(format!(
            "event name is longer than {EVENT_NAME_MAX} bytes"
        )));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(ToolError::Usage(
            "event name may contain only ASCII letters, digits, '.', '_' and '-'".to_string(),
        ));
    }
    let labels: Vec<&str> = name.split('.').collect();
    if labels.len() < 3 || labels.iter().any(|label| label.is_empty()) {
        return Err(ToolError::Usage(
            "event name must be a reverse-domain action with at least three dot-separated \
             labels (e.g. com.example.app.EVENT)"
                .to_string(),
        ));
    }
    let root = labels[0].to_ascii_lowercase();
    if RESERVED_EVENT_ROOTS.contains(&root.as_str()) {
        return Err(ToolError::Permission(format!(
            "refusing to publish system event {name:?}: hvolt publishes custom events only \
             (reserved namespace {root:?})"
        )));
    }
    if !EVENT_NAME_ROOTS.contains(&root.as_str()) {
        return Err(ToolError::Permission(format!(
            "refusing to publish {name:?}: the event root {root:?} is not in hvolt's \
             custom-event whitelist ({})",
            EVENT_NAME_ROOTS.join(", ")
        )));
    }
    Ok(())
}

/// Validate the optional `--data` payload: bounded size and no NUL (the argv bridge refuses
/// NUL anyway, so it is rejected before the channel opens).
pub(crate) fn check_event_data(data: &str) -> Result<(), ToolError> {
    if data.len() > EVENT_DATA_MAX {
        return Err(ToolError::Usage(format!(
            "--data is longer than {EVENT_DATA_MAX} bytes"
        )));
    }
    if data.contains('\0') {
        return Err(ToolError::Usage("--data must not contain NUL".to_string()));
    }
    Ok(())
}

/// What the device said after `cem publish`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PublishAck {
    /// The device printed its documented success line.
    Acknowledged,
    /// The device printed nothing. This build's `main` calls `quick_exit(0)` before `std::cout`
    /// is flushed through a pipe, so the publish outcome is not observable; hvolt reports the
    /// dispatch instead of inventing a success.
    Unreported,
}

impl PublishAck {
    pub(crate) fn label(self) -> &'static str {
        match self {
            PublishAck::Acknowledged => "acknowledged",
            PublishAck::Unreported => "unreported",
        }
    }
}

/// One publish run: the argv/end/raw triple plus what the device said back.
#[derive(Debug)]
pub(crate) struct PublishReport {
    pub output: ToolOutput,
    pub ack: PublishAck,
}

/// `cem publish -e <event> [-d <data>]` -- the only device write DEV-22 performs.
///
/// Answer mapping (upstream `common_event_command.h` constants): the documented success line is
/// the only acknowledgement; `error: user version cannot publish common events.` is a device
/// permission refusal; `error: failed to publish the common event.` and the getopt
/// unknown/required-value lines are device-side failures; anything else is undocumented output.
pub(crate) fn cem_publish(
    conn: &mut HdcConn,
    event: &str,
    data: Option<&str>,
    idle: Duration,
) -> Result<PublishReport, ToolError> {
    check_event_name(event)?;
    if let Some(data) = data {
        check_event_data(data)?;
    }
    let mut argv = vec![
        "cem".to_string(),
        "publish".to_string(),
        "-e".to_string(),
        event.to_string(),
    ];
    if let Some(data) = data {
        argv.push("-d".to_string());
        argv.push(data.to_string());
    }
    let output = run(conn, "cem", &argv, idle)?;
    let text = output.raw.trim();
    if text.is_empty() {
        return Ok(PublishReport {
            output,
            ack: PublishAck::Unreported,
        });
    }
    let excerpt: String = text.chars().take(400).collect();
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("publish the common event successfully") {
        return Ok(PublishReport {
            output,
            ack: PublishAck::Acknowledged,
        });
    }
    if lowered.contains("user version cannot publish") {
        return Err(ToolError::Permission(format!(
            "cem publish was refused by this device build: {excerpt}"
        )));
    }
    if lowered.contains("failed to publish the common event") {
        return Err(ToolError::Remote(format!(
            "cem could not publish the event: {excerpt}"
        )));
    }
    if lowered.contains("requires a value") || lowered.contains("unknown option") {
        return Err(ToolError::Remote(format!(
            "cem publish rejected the documented argv: {excerpt}"
        )));
    }
    Err(ToolError::Protocol(format!(
        "cem publish printed an undocumented answer: {excerpt}"
    )))
}

/// `anm dump` selectors; the write face (`anm setting`) is refused by the CLI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AnmSelectors {
    pub active: bool,
    pub recent: bool,
    pub distributed: bool,
    pub bundle: Option<String>,
    pub user_id: Option<u32>,
}

pub(crate) fn anm_dump(
    conn: &mut HdcConn,
    selectors: &AnmSelectors,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let modes = [selectors.active, selectors.recent, selectors.distributed]
        .iter()
        .filter(|flag| **flag)
        .count();
    if modes > 1 {
        return Err(ToolError::Usage(
            "anm dump takes at most one of --active/--recent/--distributed".to_string(),
        ));
    }
    let mut argv = vec!["anm".to_string(), "dump".to_string()];
    if selectors.active {
        argv.push("-A".to_string());
    }
    if selectors.recent {
        argv.push("-R".to_string());
    }
    if selectors.distributed {
        argv.push("-D".to_string());
    }
    if let Some(bundle) = &selectors.bundle {
        check_name(bundle)?;
        argv.push("-b".to_string());
        argv.push(bundle.clone());
    }
    if let Some(user) = selectors.user_id {
        argv.push("-u".to_string());
        argv.push(user.to_string());
    }
    run(conn, "anm", &argv, idle)
}

/// `anm help`.
pub(crate) fn anm_help(conn: &mut HdcConn, idle: Duration) -> Result<ToolOutput, ToolError> {
    run_allow_exit(
        conn,
        "anm",
        &["anm".to_string(), "help".to_string()],
        idle,
        &[0, 255],
    )
}

/// `atm dump` selectors. `-d` and `-t` are the two documented required modes; the filters are
/// only valid with them and only one filter at a time (`tools/atm-tool.md`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AtmDumpRequest {
    pub definitions: bool,
    pub tokens: bool,
    pub permission: Option<String>,
    pub token_id: Option<u32>,
    pub bundle: Option<String>,
    pub process: Option<String>,
}

pub(crate) fn atm_dump(
    conn: &mut HdcConn,
    request: &AtmDumpRequest,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    if request.definitions == request.tokens {
        return Err(ToolError::Usage(
            "atm dump needs exactly one of --definitions (-d) or --tokens (-t)".to_string(),
        ));
    }
    let filters = [
        request.permission.is_some(),
        request.token_id.is_some(),
        request.bundle.is_some(),
        request.process.is_some(),
    ]
    .iter()
    .filter(|flag| **flag)
    .count();
    if filters > 1 {
        return Err(ToolError::Usage(
            "atm dump takes at most one filter (--permission/--token-id/--bundle/--process)"
                .to_string(),
        ));
    }
    if request.tokens && request.definitions {
        unreachable!("already refused");
    }
    let mut argv = vec!["atm".to_string(), "dump".to_string()];
    if request.definitions {
        argv.push("-d".to_string());
    } else {
        argv.push("-t".to_string());
    }
    if let Some(permission) = &request.permission {
        check_name(permission)?;
        argv.push("-p".to_string());
        argv.push(permission.clone());
    }
    if let Some(token) = request.token_id {
        if request.definitions {
            return Err(ToolError::Usage(
                "atm dump -d does not take --token-id".to_string(),
            ));
        }
        argv.push("-i".to_string());
        argv.push(token.to_string());
    }
    if let Some(bundle) = &request.bundle {
        if request.definitions {
            return Err(ToolError::Usage(
                "atm dump -d does not take --bundle".to_string(),
            ));
        }
        check_name(bundle)?;
        argv.push("-b".to_string());
        argv.push(bundle.clone());
    }
    if let Some(process) = &request.process {
        if request.definitions {
            return Err(ToolError::Usage(
                "atm dump -d does not take --process".to_string(),
            ));
        }
        check_name(process)?;
        argv.push("-n".to_string());
        argv.push(process.clone());
    }
    run(conn, "atm", &argv, idle)
}

/// `atm help` and `atm perm -h`: both are documented read-only help faces.
pub(crate) fn atm_help(
    conn: &mut HdcConn,
    permission: bool,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let argv: Vec<String> = if permission {
        vec!["atm".to_string(), "perm".to_string(), "-h".to_string()]
    } else {
        vec!["atm".to_string(), "help".to_string()]
    };
    run_allow_exit(conn, "atm", &argv, idle, &[0, 255])
}

/// `atm perm` operations: grant (`-g`), cancel (`-c`) and reset (`-r`).
///
/// The grammar is upstream's (`security_access_token/tools/accesstoken/src/atm_command.cpp`,
/// `ValidatePermParams`): `-g`/`-c` take `-i <token-id>` **and** `-p <permission-name>`; `-r`
/// takes exactly one of `-i <token-id>` or `-b <bundle-name>`; `-b` is only valid with `-r`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtmPermAction {
    Grant,
    Cancel,
    Reset,
}

impl AtmPermAction {
    /// The documented short flag (`SHORT_OPTIONS_PERM`).
    pub(crate) fn flag(self) -> &'static str {
        match self {
            AtmPermAction::Grant => "-g",
            AtmPermAction::Cancel => "-c",
            AtmPermAction::Reset => "-r",
        }
    }

    /// The name the payload and the human refusal carry.
    pub(crate) fn label(self) -> &'static str {
        match self {
            AtmPermAction::Grant => "grant",
            AtmPermAction::Cancel => "cancel",
            AtmPermAction::Reset => "reset",
        }
    }
}

/// One `atm perm` request. The selectors are the same two flags `atm dump` uses (`-i`/`-b`),
/// so the CLI fields are shared; the combination that is legal depends on the action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AtmPermRequest {
    pub action: AtmPermAction,
    pub token_id: Option<u32>,
    pub permission: Option<String>,
    pub bundle: Option<String>,
}

/// Validate an `atm perm` request with the rules the tool itself applies before it reaches the
/// token service (`ValidatePermParams`). Everything refused here is answered before a session
/// is opened, so a malformed request never touches the device.
pub(crate) fn check_atm_perm(request: &AtmPermRequest) -> Result<(), ToolError> {
    let flag = request.action.flag();
    match request.action {
        AtmPermAction::Grant | AtmPermAction::Cancel => {
            if request.bundle.is_some() {
                return Err(ToolError::Usage(format!(
                    "atm perm {flag} takes no --bundle (upstream accepts --bundle only with -r); \
                     read the bundle's token id from `atm dump -t` and pass --token-id instead"
                )));
            }
            let token = request
                .token_id
                .ok_or_else(|| ToolError::Usage(format!("atm perm {flag} needs --token-id")))?;
            check_token_id(token)?;
            let permission = request
                .permission
                .as_deref()
                .ok_or_else(|| ToolError::Usage(format!("atm perm {flag} needs --permission")))?;
            check_perm_identifier("permission name", permission, 256)?;
        }
        AtmPermAction::Reset => {
            if request.permission.is_some() {
                return Err(ToolError::Usage(
                    "atm perm -r takes no --permission (upstream rejects -p with -r)".to_string(),
                ));
            }
            match (request.token_id, request.bundle.as_deref()) {
                (Some(token), None) => check_token_id(token)?,
                (None, Some(bundle)) => check_bundle_name(bundle)?,
                (None, None) => {
                    return Err(ToolError::Usage(
                        "atm perm -r needs exactly one of --token-id or --bundle".to_string(),
                    ))
                }
                (Some(_), Some(_)) => {
                    return Err(ToolError::Usage(
                        "atm perm -r takes exactly one of --token-id or --bundle".to_string(),
                    ))
                }
            }
        }
    }
    Ok(())
}

/// `atm perm -g|-c|-r`: change one token's permission state.
///
/// The only write face of the atm family. `main.cpp` always exits 0, so [`check_perm_answer`]
/// reads the verdict from the text (`Success` / `Error: …` / `Failure`), never from the status.
pub(crate) fn atm_perm(
    conn: &mut HdcConn,
    request: &AtmPermRequest,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    check_atm_perm(request)?;
    let mut argv = vec![
        "atm".to_string(),
        "perm".to_string(),
        request.action.flag().to_string(),
    ];
    if let Some(token) = request.token_id {
        argv.push("-i".to_string());
        argv.push(token.to_string());
    }
    if let Some(permission) = &request.permission {
        argv.push("-p".to_string());
        argv.push(permission.clone());
    }
    if let Some(bundle) = &request.bundle {
        argv.push("-b".to_string());
        argv.push(bundle.clone());
    }
    let output = run(conn, "atm", &argv, idle)?;
    check_perm_answer(request.action, &output.raw)?;
    Ok(output)
}

/// Decide one `atm perm` answer.
///
/// `main.cpp` returns 0 unconditionally and `AtmCommand::AppendPermResult` prints the verdict,
/// so the text is the only evidence. `Success` is the one success sentence; a refusal the token
/// service explained keeps its own family (`Only debug hap token can be modified` is
/// `DEVICE.PERMISSION`, the three "does not exist" answers are `DEVICE.NOT_FOUND`), and any
/// other answer — including an empty one — is a remote failure, never a silent success.
pub(crate) fn check_perm_answer(action: AtmPermAction, raw: &str) -> Result<(), ToolError> {
    let text = raw.trim();
    if text.lines().any(|line| line.trim() == "Success") {
        return Ok(());
    }
    let label = action.label();
    let excerpt: String = text.chars().take(400).collect();
    if text.contains("Only debug hap token can be modified") {
        return Err(ToolError::Permission(format!(
            "atm perm {label} refused: {excerpt}"
        )));
    }
    if text.contains("does not exist") {
        return Err(ToolError::NotFound(format!("atm perm {label}: {excerpt}")));
    }
    Err(ToolError::Remote(if excerpt.is_empty() {
        format!("atm perm {label} printed no verdict")
    } else {
        format!("atm perm {label} was refused: {excerpt}")
    }))
}

/// A token id is an application access-token id: upstream refuses `0` before asking the service.
fn check_token_id(token: u32) -> Result<(), ToolError> {
    if token == 0 {
        return Err(ToolError::Usage(
            "atm perm --token-id must be a non-zero application token id".to_string(),
        ));
    }
    Ok(())
}

/// A bundle name is one argv token; the shape is checked here, whether the bundle exists is the
/// device's answer (`Error: BundleName does not exist.` → `DEVICE.NOT_FOUND`).
fn check_bundle_name(name: &str) -> Result<(), ToolError> {
    check_perm_identifier("bundle name", name, 128)?;
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Err(ToolError::Usage(format!(
            "bundle name {name:?} must start with an ASCII letter"
        )));
    }
    Ok(())
}

/// One token of the atm grammar that is an identifier, not a flag and not a free-form string.
fn check_perm_identifier(kind: &str, name: &str, max: usize) -> Result<(), ToolError> {
    if name.is_empty() {
        return Err(ToolError::Usage(format!("{kind} must not be empty")));
    }
    if name.len() > max {
        return Err(ToolError::Usage(format!(
            "{kind} is longer than {max} bytes"
        )));
    }
    if name.trim() != name {
        return Err(ToolError::Usage(format!(
            "{kind} must not start or end with whitespace"
        )));
    }
    if name.starts_with('-') {
        return Err(ToolError::Usage(format!(
            "{kind} must not start with '-' (it would parse as an option)"
        )));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(ToolError::Usage(format!(
            "{kind} may contain only ASCII letters, digits, '.', '_' and '-'"
        )));
    }
    Ok(())
}

/// `devicedebug help`: the read-only half of the tool. The write face (`devicedebug kill`) lives
/// in [`crate::device::devicedebug`].
pub(crate) fn devicedebug_help(
    conn: &mut HdcConn,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    run_allow_exit(
        conn,
        "devicedebug",
        &["devicedebug".to_string(), "help".to_string()],
        idle,
        &[0, 255],
    )
}

// ── hiprofiler / uinput (DEV-16, DEV-17) ────────────────────────────────────────────────────

/// The two read-only `hiprofiler_cmd` queries. Both need `hiprofilerd` running; on a device
/// where it is not, the tool answers `Service not started` and that is reported as such.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HiprofilerQuery {
    List,
    GetPort,
}

impl HiprofilerQuery {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HiprofilerQuery::List => "list",
            HiprofilerQuery::GetPort => "getport",
        }
    }
}

pub(crate) fn hiprofiler(
    conn: &mut HdcConn,
    query: HiprofilerQuery,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let flag = match query {
        HiprofilerQuery::List => "--list",
        HiprofilerQuery::GetPort => "--getport",
    };
    let argv = vec!["hiprofiler_cmd".to_string(), flag.to_string()];
    let output = run_allow_exit(conn, "hiprofiler_cmd", &argv, idle, &[0, 255])?;
    if output.raw.contains("Service not started") {
        return Err(ToolError::NotFound(
            "hiprofilerd is not running (device answer: Service not started)".to_string(),
        ));
    }
    Ok(output)
}

/// `uinput --help`: the only read-only face this build exposes. The PIPELINE rule is explicit
/// that hvolt never injects input on the user's behalf, so `-M/-m/--trace` are not generated.
pub(crate) fn uinput_help(conn: &mut HdcConn, idle: Duration) -> Result<ToolOutput, ToolError> {
    run_allow_exit(
        conn,
        "uinput",
        &["uinput".to_string(), "--help".to_string()],
        idle,
        &[0, 1, 255],
    )
}

// ── mediatool query (DEV-26) ────────────────────────────────────────────────────────────────

/// What `mediatool query` should return for the display name (`-p` path, `-u` uri, neither for
/// the documented default of the real source path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaQueryMode {
    Default,
    Path,
    Uri,
}

impl MediaQueryMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            MediaQueryMode::Default => "default",
            MediaQueryMode::Path => "path",
            MediaQueryMode::Uri => "uri",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MediaQueryResult {
    pub display_name: String,
    pub mode: String,
    pub argv: Vec<String>,
    /// The number the device printed in `find N result` (0 for a miss).
    pub found: u32,
    pub paths: Vec<String>,
    pub uris: Vec<String>,
    pub raw_text: String,
}

pub(crate) fn media_query(
    conn: &mut HdcConn,
    display_name: &str,
    mode: MediaQueryMode,
    idle: Duration,
) -> Result<MediaQueryResult, ToolError> {
    let name = display_name.trim();
    if name.is_empty() {
        return Err(ToolError::Usage(
            "--display-name must not be empty".to_string(),
        ));
    }
    if name.contains(['\0', '\n', '\r']) {
        return Err(ToolError::Usage(
            "--display-name contains a control character".to_string(),
        ));
    }
    let mut argv = vec![
        "mediatool".to_string(),
        "query".to_string(),
        name.to_string(),
    ];
    match mode {
        MediaQueryMode::Default => {}
        MediaQueryMode::Path => argv.push("-p".to_string()),
        MediaQueryMode::Uri => argv.push("-u".to_string()),
    }
    // A miss is exit 255 with `find 0 result`; that is the documented answer, not a transport
    // failure, so the exit is captured and judged by the parsed body below.
    let output = run_allow_exit(conn, "mediatool", &argv, idle, &[0, 255])?;
    if output.raw.contains("displayName format is not correct") {
        return Err(ToolError::Usage(format!(
            "the device rejected display name {name:?} (device answer: The displayName format is not correct!)"
        )));
    }
    let (found, paths, uris) = parse_media_query(&output.raw).ok_or_else(|| {
        ToolError::Protocol(format!(
            "mediatool query printed no parseable answer: {}",
            output.raw.trim().chars().take(200).collect::<String>()
        ))
    })?;
    if found == 0 {
        return Err(ToolError::NotFound(format!(
            "no media asset matches display name {name:?} (device answer: find 0 result)"
        )));
    }
    if paths.is_empty() && uris.is_empty() {
        return Err(ToolError::Protocol(format!(
            "mediatool query reported {found} result(s) but printed no path/uri row: {}",
            output.raw.trim().chars().take(200).collect::<String>()
        )));
    }
    Ok(MediaQueryResult {
        display_name: name.to_string(),
        mode: mode.as_str().to_string(),
        argv: output.argv,
        found,
        paths,
        uris,
        raw_text: output.raw,
    })
}

/// Parse the documented answer. `mediatool.md` shows
///
/// ```text
/// find 1 result:
/// path
/// /storage/cloud/100/files/Photo/2/IMG_1.jpg
/// ```
///
/// and the device also prints the header without the colon (`find 1 result`) and the uri quoted
/// (`"file://media/Photo/..."`); both are accepted. The older single-line `path: <value>` form
/// is still read because the DEV-26 audit recorded it, but it is not what the device answers.
pub(crate) fn parse_media_query(text: &str) -> Option<(u32, Vec<String>, Vec<String>)> {
    #[derive(Clone, Copy)]
    enum Slot {
        Path,
        Uri,
    }
    let mut found = None;
    let mut paths = Vec::new();
    let mut uris = Vec::new();
    let mut slot: Option<Slot> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("find ") {
            if let Some(number) = rest.split_whitespace().next() {
                if let Ok(value) = number.parse::<u32>() {
                    found = Some(value);
                    slot = None;
                    continue;
                }
            }
        }
        if line.starts_with("The displayName format is not correct") {
            return Some((0, paths, uris));
        }
        match line {
            "path" => {
                slot = Some(Slot::Path);
                continue;
            }
            "uri" => {
                slot = Some(Slot::Uri);
                continue;
            }
            _ => {}
        }
        if let Some(path) = line.strip_prefix("path:") {
            paths.push(path.trim().to_string());
            continue;
        }
        if let Some(uri) = line.strip_prefix("uri:") {
            uris.push(uri.trim().to_string());
            continue;
        }
        let value = unquote(line);
        match slot {
            Some(Slot::Path) => paths.push(value),
            Some(Slot::Uri) => uris.push(value),
            None => {}
        }
    }
    found.map(|found| (found, paths, uris))
}

/// The library prints the uri quoted (`"file://media/Photo/..."`).
fn unquote(line: &str) -> String {
    let trimmed = line.trim();
    let bytes = trimmed.as_bytes();
    if trimmed.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    trimmed.to_string()
}

/// The `device.media.query.data` payload.
pub(crate) fn media_query_data(result: &MediaQueryResult) -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.media.query/v1",
        "display_name": result.display_name,
        "mode": result.mode,
        "argv": result.argv,
        "found": result.found,
        "paths": result.paths,
        "uris": result.uris,
        "raw_text": result.raw_text,
    })
}

// ── hiprofiler_cmd write face (DEV-16) ──────────────────────────────────────────────────────
//
// Grammar source: `developtools_profiler/device/cmds/src/main.cpp` — the getopt string
// `"c:t:o:qhlsk"` and `ParseCmdline`'s switches. The tool has **no plugin start/stop/dump
// verbs**: the plugin set is the config JSON `-c <file>` names, a session starts by running with
// `-c` (its own `-t <sec>` bound or the config's duration), `-k` kills the profiler stack
// (`hiviewdfx.hiprofiler.*.start=0`), and `-l` lists the plugins. `ParseConfig` also fixes the
// two argument rules this client enforces before any device call:
//
// - a bare file name is read under `/data/local/tmp/`; an explicit path must stay under it
//   (`validPaths`), otherwise the device answers `Read <file> fail, please place it under …`;
// - `-c -` reads the config from stdin, which this client cannot deliver over `hdc shell`, so it
//   is refused as a usage error instead of silently hanging the wrapper.
//
// `main()` also returns -1 (255) before anything else when the device is not in developer mode
// (`COMMON::GetDeveloperMode()`), so an empty 255 is that precondition, not a capture failure.

/// One online capture: the plugin config, the output file and the session's own time bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HiprofilerCapture {
    /// `-c <config>`: the plugin list. A bare name is resolved under `/data/local/tmp/`.
    pub config: String,
    /// `-o <file>`: where the session writes its trace on the device.
    pub out: Option<String>,
    /// `-t <sec>`: the session's own duration; without it the config decides.
    pub seconds: Option<u32>,
}

/// The config path the device will read: a bare name lives under `/data/local/tmp/`.
pub(crate) fn hiprofiler_config_path(config: &str) -> String {
    if config.contains('/') {
        config.to_string()
    } else {
        format!("/data/local/tmp/{config}")
    }
}

/// `hiprofiler_cmd -c <config> [-o <file>] [-t <sec>]`.
pub(crate) fn hiprofiler_capture_argv(capture: &HiprofilerCapture) -> Vec<String> {
    let mut argv = vec![
        "hiprofiler_cmd".to_string(),
        "-c".to_string(),
        capture.config.clone(),
    ];
    if let Some(out) = &capture.out {
        argv.push("-o".to_string());
        argv.push(out.clone());
    }
    if let Some(seconds) = capture.seconds {
        argv.push("-t".to_string());
        argv.push(seconds.to_string());
    }
    argv
}

/// Start one capture session. The device runs it to the end and prints `DONE`.
pub(crate) fn hiprofiler_capture(
    conn: &mut HdcConn,
    capture: &HiprofilerCapture,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    validate_capture(capture)?;
    let argv = hiprofiler_capture_argv(capture);
    let output = run_allow_exit(conn, "hiprofiler_cmd", &argv, idle, &[0])?;
    let raw = output.raw.clone();
    if raw.contains("Service not started") {
        return Err(ToolError::NotFound(
            "hiprofilerd is not running (device answer: Service not started)".to_string(),
        ));
    }
    if !raw.contains("DONE") {
        return Err(ToolError::Protocol(format!(
            "hiprofiler_cmd printed no DONE line: {}",
            raw.trim()
        )));
    }
    Ok(output)
}

/// `hiprofiler_cmd -k`: kill the profiler stack (`profilerd`, `plugins`, `native_memoryd`).
pub(crate) fn hiprofiler_kill(conn: &mut HdcConn, idle: Duration) -> Result<ToolOutput, ToolError> {
    let argv = vec!["hiprofiler_cmd".to_string(), "-k".to_string()];
    run_allow_exit(conn, "hiprofiler_cmd", &argv, idle, &[0])
}

/// The two argument rules `ParseConfig`/`ReadFile` enforce on the device, plus the stdin form this
/// client cannot carry.
pub(crate) fn validate_capture(capture: &HiprofilerCapture) -> Result<(), ToolError> {
    if capture.config.is_empty() {
        return Err(ToolError::Usage(
            "hiprofiler_cmd needs -c <config>: the plugin list lives in that JSON".to_string(),
        ));
    }
    if capture.config == "-" {
        return Err(ToolError::Usage(
            "hiprofiler_cmd -c - reads the config from stdin, which `hdc shell` cannot carry; pass a file under /data/local/tmp/"
                .to_string(),
        ));
    }
    let path = hiprofiler_config_path(&capture.config);
    check_device_path("config", &path)?;
    if !path.starts_with("/data/local/tmp/") {
        return Err(ToolError::Usage(format!(
            "hiprofiler_cmd reads its config only under /data/local/tmp/ (got {path}); copy it there first"
        )));
    }
    if let Some(out) = &capture.out {
        check_device_path("output", out)?;
        if !out.starts_with('/') {
            return Err(ToolError::Usage(format!(
                "hiprofiler_cmd -o takes a device absolute path (got {out})"
            )));
        }
    }
    if let Some(seconds) = capture.seconds {
        if seconds == 0 || seconds > 3600 {
            return Err(ToolError::Usage(format!(
                "hiprofiler_cmd -t is 1..=3600 seconds (got {seconds})"
            )));
        }
    }
    Ok(())
}

fn check_device_path(kind: &str, path: &str) -> Result<(), ToolError> {
    if path.is_empty() {
        return Err(ToolError::Usage(format!("{kind} path is empty")));
    }
    if path.contains("..") || path.starts_with('-') {
        return Err(ToolError::Usage(format!(
            "{kind} path {path:?} must not contain `..` or start with `-`"
        )));
    }
    if !path.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '=' | ',')
    }) {
        return Err(ToolError::Usage(format!(
            "{kind} path {path:?} must be letters/digits//._-+:=,"
        )));
    }
    Ok(())
}
