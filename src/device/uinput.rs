//! `uinput` command face (DEV-17): one injected mouse, keyboard, or touch event.
//!
//! Device-side usage (SDK `dfx/uinput.md`): `uinput <option> <command> <arg>...`, with
//! `-M/--mouse`, `-K/--keyboard` and `-T/--touch` in scope here (`-S/--stylus` and
//! `-P/--touchpad` stay out). This module builds the exact device argv for the three in-scope
//! families and nothing else:
//!
//! * mouse: `-M -m <dx> <dy>`; `-M -m <dx1> <dy1> <dx2> <dy2> [smooth ms] --trace`;
//!   `-M -d|-u|-c <buttonId>`;
//! * keyboard: `-K -d|-u <keyCode>`; `-K -t <text>`;
//! * touch: `-T -c <dx> <dy> [interval ms]`; `-T -m <dx1> <dy1> <dx2> <dy2> [-k keep ms] [smooth ms]`.
//!
//! One invocation injects at most one event: [`argv`] can never chain a second action, and
//! [`action`] refuses two action flags at once. Injection is an explicit per-call act (the
//! capability matrix records DEV-17 as "单任务许可"); hvolt never schedules it or runs it on its
//! own.
//!
//! Illegal input is refused before the device is contacted ([`ToolError::Usage`]): the
//! documented coordinate/button/key-code/duration/text bounds are enforced here. A non-zero
//! device exit is mapped onto the CLI's error families by [`map_exit`], keeping the device's own
//! words.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::device::doc_tools::{ToolError, ToolOutput};
use crate::device::hdc_proto::HdcConn;
use crate::device::shell::{self, ShellEnd};

/// Base idle budget for one injected event; long holds extend it (see [`idle_for`]).
pub(crate) const UINPUT_IDLE: Duration = Duration::from_secs(30);
/// Largest coordinate accepted (device px). The screen decides the real bound; this cap only
/// rejects values no screen can address.
pub(crate) const MAX_COORD: u32 = 1_000_000;
/// Documented `--trace` smooth time and touch-move smooth time: 1..=15000 ms.
pub(crate) const MAX_SMOOTH_MS: u32 = 15_000;
/// Documented touch-move hold time (`-k`): 0..=60000 ms.
pub(crate) const MAX_KEEP_MS: u32 = 60_000;
/// Documented touch click interval: 1..=450 ms.
pub(crate) const MAX_INTERVAL_MS: u32 = 450;
/// Documented mouse button ids: 0..=7 (left, right, middle, side, extended, forward, back, task).
pub(crate) const MAX_BUTTON: u8 = 7;
/// Documented key code range: KEYCODE_FN = 0 ..= KEYCODE_XKEY = 3232 (API 26).
pub(crate) const MAX_KEYCODE: u32 = 3232;
/// `-K -t` accepts at most 2000 ASCII characters.
pub(crate) const MAX_TEXT: usize = 2000;

/// Which mouse-button edge an argv asks for (`-M -d`, `-M -u`, `-M -c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonAction {
    Down,
    Up,
    Click,
}

impl ButtonAction {
    fn flag(self) -> &'static str {
        match self {
            ButtonAction::Down => "-d",
            ButtonAction::Up => "-u",
            ButtonAction::Click => "-c",
        }
    }
}

/// Which keyboard edge an argv asks for (`-K -d`, `-K -u`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyAction {
    Down,
    Up,
}

impl KeyAction {
    fn flag(self) -> &'static str {
        match self {
            KeyAction::Down => "-d",
            KeyAction::Up => "-u",
        }
    }
}

/// One validated, in-scope device event. The help face stays in `doc_tools::uinput_help`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UinputAction {
    /// `-M -m ...`: two points move, four points trace (the traced form carries `--trace`).
    MouseMove {
        points: Vec<(u32, u32)>,
        smooth_ms: Option<u32>,
        trace: bool,
    },
    /// `-M -d|-u|-c <buttonId>`.
    MouseButton { button: u8, action: ButtonAction },
    /// `-K -d|-u <keyCode>`.
    Key { keycode: u32, action: KeyAction },
    /// `-K -t <text>`.
    KeyText { text: String },
    /// `-T -c <dx> <dy> [interval]`.
    TouchTap {
        x: u32,
        y: u32,
        interval_ms: Option<u32>,
    },
    /// `-T -m <dx1> <dy1> <dx2> <dy2> [-k keep] [smooth]`.
    TouchSwipe {
        from: (u32, u32),
        to: (u32, u32),
        keep_ms: Option<u32>,
        smooth_ms: Option<u32>,
    },
}

/// The raw CLI flags, before combination validation. One field per action flag; the shared
/// modifiers (`--trace`, `--smooth-time`, `--keep-time`, `--interval`) belong to exactly one
/// action each and are rejected elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UinputOptions {
    pub mouse_move: Option<Vec<u32>>,
    pub mouse_click: Option<u8>,
    pub mouse_down: Option<u8>,
    pub mouse_up: Option<u8>,
    pub key_down: Option<u32>,
    pub key_up: Option<u32>,
    pub key_text: Option<String>,
    pub touch_tap: Option<Vec<u32>>,
    pub touch_swipe: Option<Vec<u32>>,
    pub trace: bool,
    pub smooth_time: Option<u32>,
    pub keep_time: Option<u32>,
    pub interval: Option<u32>,
}

impl UinputOptions {
    /// True when no action was selected and no action modifier was given.
    pub(crate) fn is_empty(&self) -> bool {
        self.mouse_move.is_none()
            && self.mouse_click.is_none()
            && self.mouse_down.is_none()
            && self.mouse_up.is_none()
            && self.key_down.is_none()
            && self.key_up.is_none()
            && self.key_text.is_none()
            && self.touch_tap.is_none()
            && self.touch_swipe.is_none()
            && !self.trace
            && self.smooth_time.is_none()
            && self.keep_time.is_none()
            && self.interval.is_none()
    }

    /// The action flags that are set, in the order the help lists them.
    fn chosen(&self) -> Vec<&'static str> {
        let mut chosen = Vec::new();
        if self.mouse_move.is_some() {
            chosen.push("--mouse-move");
        }
        if self.mouse_click.is_some() {
            chosen.push("--mouse-click");
        }
        if self.mouse_down.is_some() {
            chosen.push("--mouse-down");
        }
        if self.mouse_up.is_some() {
            chosen.push("--mouse-up");
        }
        if self.key_down.is_some() {
            chosen.push("--key-down");
        }
        if self.key_up.is_some() {
            chosen.push("--key-up");
        }
        if self.key_text.is_some() {
            chosen.push("--key-text");
        }
        if self.touch_tap.is_some() {
            chosen.push("--touch-tap");
        }
        if self.touch_swipe.is_some() {
            chosen.push("--touch-swipe");
        }
        chosen
    }
}

/// Refuse modifier flags that do not belong to the selected action.
fn reject_stray(
    options: &UinputOptions,
    action: &str,
    trace: bool,
    smooth: bool,
    keep: bool,
    interval: bool,
) -> Result<(), ToolError> {
    let mut stray = Vec::new();
    if options.trace && !trace {
        stray.push("--trace");
    }
    if options.smooth_time.is_some() && !smooth {
        stray.push("--smooth-time");
    }
    if options.keep_time.is_some() && !keep {
        stray.push("--keep-time");
    }
    if options.interval.is_some() && !interval {
        stray.push("--interval");
    }
    if stray.is_empty() {
        Ok(())
    } else {
        Err(ToolError::Usage(format!(
            "{} cannot be used with {action}",
            stray.join(", ")
        )))
    }
}

/// Turn the raw flags into one action: exactly one action flag, and only the modifiers that
/// action documents. Range checks live in [`argv`], so this step never formats an argv.
pub(crate) fn action(options: &UinputOptions) -> Result<UinputAction, ToolError> {
    let chosen = options.chosen();
    if chosen.is_empty() {
        return Err(ToolError::Usage(
            "device uinput needs one action: --mouse-move/--mouse-click/--mouse-down/--mouse-up, \
             --key-down/--key-up/--key-text, or --touch-tap/--touch-swipe (--tool-help prints the \
             device usage)"
                .to_string(),
        ));
    }
    if chosen.len() > 1 {
        return Err(ToolError::Usage(format!(
            "device uinput injects one event per invocation; got {}",
            chosen.join(", ")
        )));
    }

    if let Some(flat) = &options.mouse_move {
        let count = flat.len();
        if count != 2 && count != 4 {
            return Err(ToolError::Usage(
                "--mouse-move takes coordinate pairs: DX DY, or DX1 DY1 DX2 DY2".to_string(),
            ));
        }
        let points: Vec<(u32, u32)> = flat
            .chunks_exact(2)
            .map(|pair| (pair[0], pair[1]))
            .collect();
        if count == 2 && options.trace {
            return Err(ToolError::Usage(
                "--trace needs the four-coordinate form (start and end point)".to_string(),
            ));
        }
        if count == 2 && options.smooth_time.is_some() {
            return Err(ToolError::Usage(
                "--smooth-time applies only to the four-coordinate traced move".to_string(),
            ));
        }
        if count == 4 && !options.trace {
            return Err(ToolError::Usage(
                "four coordinates describe a traced move; pass --trace".to_string(),
            ));
        }
        reject_stray(options, "a mouse move", true, true, false, false)?;
        return Ok(UinputAction::MouseMove {
            points,
            smooth_ms: options.smooth_time,
            trace: options.trace,
        });
    }
    if let Some(button) = options.mouse_click {
        reject_stray(options, "a mouse click", false, false, false, false)?;
        return Ok(UinputAction::MouseButton {
            button,
            action: ButtonAction::Click,
        });
    }
    if let Some(button) = options.mouse_down {
        reject_stray(options, "a mouse press", false, false, false, false)?;
        return Ok(UinputAction::MouseButton {
            button,
            action: ButtonAction::Down,
        });
    }
    if let Some(button) = options.mouse_up {
        reject_stray(options, "a mouse release", false, false, false, false)?;
        return Ok(UinputAction::MouseButton {
            button,
            action: ButtonAction::Up,
        });
    }
    if let Some(keycode) = options.key_down {
        reject_stray(options, "a key press", false, false, false, false)?;
        return Ok(UinputAction::Key {
            keycode,
            action: KeyAction::Down,
        });
    }
    if let Some(keycode) = options.key_up {
        reject_stray(options, "a key release", false, false, false, false)?;
        return Ok(UinputAction::Key {
            keycode,
            action: KeyAction::Up,
        });
    }
    if let Some(text) = &options.key_text {
        reject_stray(options, "keyboard text", false, false, false, false)?;
        return Ok(UinputAction::KeyText { text: text.clone() });
    }
    if let Some(point) = &options.touch_tap {
        if point.len() != 2 {
            return Err(ToolError::Usage(
                "--touch-tap takes exactly two coordinates: X Y".to_string(),
            ));
        }
        reject_stray(options, "a touch tap", false, false, false, true)?;
        return Ok(UinputAction::TouchTap {
            x: point[0],
            y: point[1],
            interval_ms: options.interval,
        });
    }
    if let Some(point) = &options.touch_swipe {
        if point.len() != 4 {
            return Err(ToolError::Usage(
                "--touch-swipe takes exactly four coordinates: X1 Y1 X2 Y2".to_string(),
            ));
        }
        reject_stray(options, "a touch swipe", false, true, true, false)?;
        return Ok(UinputAction::TouchSwipe {
            from: (point[0], point[1]),
            to: (point[2], point[3]),
            keep_ms: options.keep_time,
            smooth_ms: options.smooth_time,
        });
    }
    Err(ToolError::Usage(
        "device uinput: no action selected".to_string(),
    ))
}

fn check_coord(value: u32, name: &str) -> Result<(), ToolError> {
    if value > MAX_COORD {
        return Err(ToolError::Usage(format!(
            "{name} must be 0..={MAX_COORD} device px, got {value}"
        )));
    }
    Ok(())
}

fn check_ms(value: u32, min: u32, max: u32, name: &str) -> Result<(), ToolError> {
    if !(min..=max).contains(&value) {
        return Err(ToolError::Usage(format!(
            "{name} must be {min}..={max} ms, got {value}"
        )));
    }
    Ok(())
}

fn check_text(text: &str) -> Result<(), ToolError> {
    if text.is_empty() {
        return Err(ToolError::Usage("--key-text must not be empty".to_string()));
    }
    if text.chars().count() > MAX_TEXT {
        return Err(ToolError::Usage(format!(
            "--key-text is limited to {MAX_TEXT} characters"
        )));
    }
    if let Some(ch) = text
        .chars()
        .find(|ch| !ch.is_ascii() || ch.is_ascii_control())
    {
        return Err(ToolError::Usage(format!(
            "--key-text is printable ASCII only (uinput -K -t); {ch:?} is not"
        )));
    }
    Ok(())
}

/// The exact device argv for one action, with every documented bound enforced. A caller that
/// only wants to validate never opens a connection.
pub(crate) fn argv(action: &UinputAction) -> Result<Vec<String>, ToolError> {
    match action {
        UinputAction::MouseMove {
            points,
            smooth_ms,
            trace,
        } => {
            let mut argv = vec!["uinput".to_string(), "-M".to_string(), "-m".to_string()];
            match points.as_slice() {
                [(x, y)] => {
                    check_coord(*x, "dx")?;
                    check_coord(*y, "dy")?;
                    argv.push(x.to_string());
                    argv.push(y.to_string());
                }
                [(x1, y1), (x2, y2)] => {
                    for (value, name) in [(*x1, "dx1"), (*y1, "dy1"), (*x2, "dx2"), (*y2, "dy2")] {
                        check_coord(value, name)?;
                    }
                    if !trace {
                        return Err(ToolError::Usage(
                            "four coordinates describe a traced move; pass --trace".to_string(),
                        ));
                    }
                    argv.extend([
                        x1.to_string(),
                        y1.to_string(),
                        x2.to_string(),
                        y2.to_string(),
                    ]);
                    if let Some(smooth) = smooth_ms {
                        check_ms(*smooth, 1, MAX_SMOOTH_MS, "--smooth-time")?;
                        argv.push(smooth.to_string());
                    }
                    argv.push("--trace".to_string());
                }
                _ => {
                    return Err(ToolError::Usage(
                        "--mouse-move takes two coordinates (dx dy) or four (dx1 dy1 dx2 dy2)"
                            .to_string(),
                    ))
                }
            }
            Ok(argv)
        }
        UinputAction::MouseButton { button, action } => {
            if *button > MAX_BUTTON {
                return Err(ToolError::Usage(format!(
                    "mouse button id must be 0..={MAX_BUTTON}, got {button}"
                )));
            }
            Ok(vec![
                "uinput".to_string(),
                "-M".to_string(),
                action.flag().to_string(),
                button.to_string(),
            ])
        }
        UinputAction::Key { keycode, action } => {
            if *keycode > MAX_KEYCODE {
                return Err(ToolError::Usage(format!(
                    "key code must be 0..={MAX_KEYCODE}, got {keycode}"
                )));
            }
            Ok(vec![
                "uinput".to_string(),
                "-K".to_string(),
                action.flag().to_string(),
                keycode.to_string(),
            ])
        }
        UinputAction::KeyText { text } => {
            check_text(text)?;
            Ok(vec![
                "uinput".to_string(),
                "-K".to_string(),
                "-t".to_string(),
                text.clone(),
            ])
        }
        UinputAction::TouchTap { x, y, interval_ms } => {
            check_coord(*x, "x")?;
            check_coord(*y, "y")?;
            let mut argv = vec![
                "uinput".to_string(),
                "-T".to_string(),
                "-c".to_string(),
                x.to_string(),
                y.to_string(),
            ];
            if let Some(interval) = interval_ms {
                check_ms(*interval, 1, MAX_INTERVAL_MS, "--interval")?;
                argv.push(interval.to_string());
            }
            Ok(argv)
        }
        UinputAction::TouchSwipe {
            from,
            to,
            keep_ms,
            smooth_ms,
        } => {
            for (value, name) in [
                (from.0, "dx1"),
                (from.1, "dy1"),
                (to.0, "dx2"),
                (to.1, "dy2"),
            ] {
                check_coord(value, name)?;
            }
            let mut argv = vec![
                "uinput".to_string(),
                "-T".to_string(),
                "-m".to_string(),
                from.0.to_string(),
                from.1.to_string(),
                to.0.to_string(),
                to.1.to_string(),
            ];
            if let Some(keep) = keep_ms {
                check_ms(*keep, 0, MAX_KEEP_MS, "--keep-time")?;
                argv.push("-k".to_string());
                argv.push(keep.to_string());
            }
            if let Some(smooth) = smooth_ms {
                check_ms(*smooth, 1, MAX_SMOOTH_MS, "--smooth-time")?;
                argv.push(smooth.to_string());
            }
            Ok(argv)
        }
    }
}

/// The head of the device's answer for an error message.
fn excerpt(raw: &str) -> String {
    raw.trim().chars().take(400).collect()
}

/// Map the device tool's exit status onto the CLI's error families.
///
/// `None` means success. The device's own text is always kept: a refusal is still reported with
/// the words the tool printed. `0` is the only success status (the help face's tolerated
/// `1`/`255` belongs to `doc_tools::uinput_help`, not to injected events).
pub(crate) fn map_exit(code: u8, raw: &str) -> Option<ToolError> {
    if code == 0 {
        return None;
    }
    let text = excerpt(raw);
    let lowered = text.to_ascii_lowercase();
    if lowered.contains("permission denied") {
        return Some(ToolError::Permission(format!(
            "uinput was refused (exit {code}): {text}"
        )));
    }
    if lowered.contains("inaccessible or not found") || code == 127 {
        return Some(ToolError::NotFound(format!(
            "uinput is not available on this device (exit {code}): {text}"
        )));
    }
    if lowered.contains("usage:")
        || lowered.contains("unrecognized option")
        || lowered.contains("invalid option")
        || lowered.contains("invalid argument")
    {
        return Some(ToolError::Usage(format!(
            "the device rejected the uinput invocation (exit {code}): {text}"
        )));
    }
    Some(ToolError::Remote(format!("uinput exited {code}: {text}")))
}

/// Run one injected event and report its exact argv and end state.
pub(crate) fn run(
    conn: &mut HdcConn,
    action: &UinputAction,
    idle: Duration,
) -> Result<ToolOutput, ToolError> {
    let argv = argv(action)?;
    let stop = AtomicBool::new(false);
    let run = shell::run_argv(conn, &argv, idle, &stop)?;
    let raw = String::from_utf8_lossy(&run.output).into_owned();
    let remote_exit = match run.end {
        ShellEnd::Exited(code) => Some(code),
        _ => None,
    };
    if let Some(code) = remote_exit {
        if let Some(error) = map_exit(code, &raw) {
            return Err(error);
        }
    }
    match run.end {
        ShellEnd::Exited(_) => Ok(ToolOutput {
            tool: "uinput".to_string(),
            argv,
            end: run.end,
            raw,
            remote_exit,
        }),
        ShellEnd::TimedOut => Err(ToolError::Transport(format!(
            "uinput produced no output for {}s",
            idle.as_secs()
        ))),
        ShellEnd::TransportBroken => Err(ToolError::Transport(
            "uinput: the device closed the channel before an exit status".to_string(),
        )),
        ShellEnd::ExitUnknown => Err(ToolError::Remote(
            "uinput: the command ended without the exit record (exec or wrapper replaced)"
                .to_string(),
        )),
    }
}

/// The idle budget for one event: the base budget plus the documented hold/move times, so the
/// transport timeout never fires before the device finishes its own animation.
pub(crate) fn idle_for(action: &UinputAction) -> Duration {
    let mut extra = 0_u64;
    match action {
        UinputAction::MouseMove { smooth_ms, .. } => {
            extra += u64::from(smooth_ms.unwrap_or(0)) / 1000 + 1;
        }
        UinputAction::TouchSwipe {
            keep_ms, smooth_ms, ..
        } => {
            extra += u64::from(keep_ms.unwrap_or(0)) / 1000;
            extra += u64::from(smooth_ms.unwrap_or(0)) / 1000 + 1;
        }
        _ => {}
    }
    UINPUT_IDLE + Duration::from_secs(extra)
}

/// The `parsed.mode` label for one action.
pub(crate) fn label(action: &UinputAction) -> &'static str {
    match action {
        UinputAction::MouseMove { trace: true, .. } => "mouse_trace",
        UinputAction::MouseMove { .. } => "mouse_move",
        UinputAction::MouseButton { action, .. } => match action {
            ButtonAction::Down => "mouse_down",
            ButtonAction::Up => "mouse_up",
            ButtonAction::Click => "mouse_click",
        },
        UinputAction::Key { action, .. } => match action {
            KeyAction::Down => "key_down",
            KeyAction::Up => "key_up",
        },
        UinputAction::KeyText { .. } => "key_text",
        UinputAction::TouchTap { .. } => "touch_tap",
        UinputAction::TouchSwipe { .. } => "touch_swipe",
    }
}

/// The `device.uinput` `parsed` payload: which documented action ran.
pub(crate) fn data(action: &UinputAction) -> serde_json::Value {
    serde_json::json!({ "mode": label(action) })
}
