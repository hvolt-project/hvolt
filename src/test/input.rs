//! Input steps: the only place that builds an injection argv, and every entry point takes
//! `&mut InputLicense`. Coordinates are validated against the focused window before the device
//! is called; text values come from the environment and never enter the result object.

use std::time::{Duration, Instant};

use crate::device::shell::{ShellEnd, ShellError};

use super::config::TestStep;
use super::license::InputLicense;
use super::run::Source;
use super::selector::Rect;
use super::{code, usage};

const INPUT_IDLE: Duration = Duration::from_secs(60);
const MIN_VELOCITY: u32 = 200;
const MAX_VELOCITY: u32 = 40_000;

/// The injection vocabulary this build executes.
pub(crate) const ACTIONS: &[&str] = &[
    "click",
    "double_click",
    "long_click",
    "swipe",
    "drag",
    "fling",
    "dirc_fling",
    "input_text",
    "text_focused",
    "key",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InputAction {
    Click {
        point: Option<[i64; 2]>,
    },
    DoubleClick {
        point: Option<[i64; 2]>,
    },
    LongClick {
        point: Option<[i64; 2]>,
    },
    Swipe {
        from: [i64; 2],
        to: [i64; 2],
        velocity: Option<u32>,
    },
    Drag {
        from: [i64; 2],
        to: [i64; 2],
        velocity: Option<u32>,
    },
    Fling {
        from: [i64; 2],
        to: [i64; 2],
        velocity: Option<u32>,
    },
    DircFling {
        direction: u32,
        velocity: Option<u32>,
    },
    InputText {
        text_env: String,
        point: Option<[i64; 2]>,
    },
    TextFocused {
        text_env: String,
    },
    Key {
        keys: Vec<String>,
    },
}

impl InputAction {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            InputAction::Click { .. } => "click",
            InputAction::DoubleClick { .. } => "double_click",
            InputAction::LongClick { .. } => "long_click",
            InputAction::Swipe { .. } => "swipe",
            InputAction::Drag { .. } => "drag",
            InputAction::Fling { .. } => "fling",
            InputAction::DircFling { .. } => "dirc_fling",
            InputAction::InputText { .. } => "input_text",
            InputAction::TextFocused { .. } => "text_focused",
            InputAction::Key { .. } => "key",
        }
    }

    /// Text steps carry a secret: the value is read from the environment and only its length is
    /// ever recorded.
    pub(crate) fn is_sensitive(&self) -> bool {
        matches!(
            self,
            InputAction::InputText { .. } | InputAction::TextFocused { .. }
        )
    }

    /// The literal point a click/text step carries, if it was not deferred to a selector.
    pub(crate) fn primary_point(&self) -> Option<[i64; 2]> {
        match self {
            InputAction::Click { point }
            | InputAction::DoubleClick { point }
            | InputAction::LongClick { point }
            | InputAction::InputText { point, .. } => *point,
            _ => None,
        }
    }

    /// The step needs a dump to resolve its selector into a point.
    pub(crate) fn needs_selector(&self) -> bool {
        match self {
            InputAction::Click { point }
            | InputAction::DoubleClick { point }
            | InputAction::LongClick { point }
            | InputAction::InputText { point, .. } => point.is_none(),
            _ => false,
        }
    }
}

/// Validate one input step and build its action. The selector (when used) is checked by `plan`.
pub(crate) fn from_step(
    index: usize,
    step: &TestStep,
) -> Result<InputAction, crate::support::result::Error> {
    let name = step.action.trim();
    let point = parse_point(step.point.as_deref())
        .map_err(|error| usage(format!("step {index}: {error}")))?;
    let from = parse_point(step.from.as_deref())
        .map_err(|error| usage(format!("step {index}: from {error}")))?;
    let to = parse_point(step.to.as_deref())
        .map_err(|error| usage(format!("step {index}: to {error}")))?;
    let velocity = match step.velocity {
        Some(value) if (MIN_VELOCITY..=MAX_VELOCITY).contains(&(value as u32)) => {
            Some(value as u32)
        }
        Some(value) => {
            return Err(usage(format!(
                "step {index}: velocity must be {MIN_VELOCITY}..={MAX_VELOCITY} px/s, got {value}"
            )))
        }
        None => None,
    };
    match name {
        "click" | "double_click" | "long_click" => {
            require_selector_or_point(index, step, point)?;
            Ok(match name {
                "click" => InputAction::Click { point },
                "double_click" => InputAction::DoubleClick { point },
                _ => InputAction::LongClick { point },
            })
        }
        "swipe" | "drag" | "fling" => {
            let (Some(from), Some(to)) = (from, to) else {
                return Err(usage(format!(
                    "step {index} (`{name}`): both from = [x, y] and to = [x, y] are required"
                )));
            };
            Ok(match name {
                "swipe" => InputAction::Swipe { from, to, velocity },
                "drag" => InputAction::Drag { from, to, velocity },
                _ => InputAction::Fling { from, to, velocity },
            })
        }
        "dirc_fling" => {
            let direction = step.direction.ok_or_else(|| {
                usage(format!(
                    "step {index} (`dirc_fling`): direction 0..=3 is required (0 left, 1 right, 2 up, 3 down)"
                ))
            })?;
            if !(0..=3).contains(&direction) {
                return Err(usage(format!(
                    "step {index}: direction must be 0..=3, got {direction}"
                )));
            }
            Ok(InputAction::DircFling {
                direction: direction as u32,
                velocity,
            })
        }
        "input_text" | "text_focused" => {
            if step.text.is_some() {
                return Err(usage(format!(
                    "step {index} (`{name}`): inline `text` is refused; put the value in an environment variable and name it with text_env"
                )));
            }
            let text_env = step.text_env.clone().filter(|name| !name.is_empty()).ok_or_else(|| {
                usage(format!(
                    "step {index} (`{name}`): text_env is required and must name an environment variable"
                ))
            })?;
            if name == "input_text" {
                require_selector_or_point(index, step, point)?;
                Ok(InputAction::InputText { text_env, point })
            } else {
                Ok(InputAction::TextFocused { text_env })
            }
        }
        "key" => {
            let raw = step.key.clone().unwrap_or_default();
            let keys: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
            if keys.is_empty() {
                return Err(usage(format!(
                    "step {index} (`key`): key = \"Back\" | \"Home\" | \"Power\" | \"<keycode> [<keycode> [<keycode>]]\""
                )));
            }
            let named = matches!(keys[0].as_str(), "Back" | "Home" | "Power");
            if named && keys.len() > 1 {
                return Err(usage(format!(
                    "step {index}: Back/Home/Power cannot be combined with another key"
                )));
            }
            if !named {
                if keys.len() > 3 {
                    return Err(usage(format!(
                        "step {index}: at most three keycodes, got {}",
                        keys.len()
                    )));
                }
                for key in &keys {
                    let value: u32 = key.parse().map_err(|_| {
                        usage(format!(
                            "step {index}: key {key:?} is neither Back/Home/Power nor a keycode"
                        ))
                    })?;
                    if value == 0 {
                        return Err(usage(format!("step {index}: keycode 0 is not a key")));
                    }
                }
            }
            Ok(InputAction::Key { keys })
        }
        other => Err(usage(format!(
            "step {index}: `{other}` is not an input action"
        ))),
    }
}

fn require_selector_or_point(
    index: usize,
    step: &TestStep,
    point: Option<[i64; 2]>,
) -> Result<(), crate::support::result::Error> {
    match (point, step.selector.as_ref()) {
        (Some(_), Some(_)) => Err(usage(format!(
            "step {index}: give either point or selector, not both"
        ))),
        (None, None) => Err(usage(format!(
            "step {index}: a selector or point = [x, y] is required"
        ))),
        _ => Ok(()),
    }
}

/// `[x, y]` with both values inside the signed device coordinate space.
fn parse_point(raw: Option<&[i64]>) -> Result<Option<[i64; 2]>, String> {
    match raw {
        None => Ok(None),
        Some(values) if values.len() == 2 => {
            let (x, y) = (values[0], values[1]);
            if !(0..=100_000).contains(&x) || !(0..=100_000).contains(&y) {
                return Err(format!("point [{x}, {y}] is outside 0..=100000"));
            }
            Ok(Some([x, y]))
        }
        Some(values) => Err(format!("expected [x, y], got {} value(s)", values.len())),
    }
}

/// Reject a point that is not inside the focused window rectangle.
pub(crate) fn in_window(window: Rect, point: [i64; 2]) -> bool {
    point[0] >= window.x1 && point[0] <= window.x2 && point[1] >= window.y1 && point[1] <= window.y2
}

/// What one injection did.
#[derive(Debug, Clone)]
pub(crate) struct InputOutcome {
    pub(crate) ops: u32,
    pub(crate) remote_exit: Option<i32>,
    pub(crate) text_chars: Option<u64>,
    pub(crate) sensitive: bool,
}

/// Charge the licence and run the injection. `point` is the resolved coordinate (selector
/// centre or the literal point); `window` is the focused window rectangle for validation.
pub(crate) fn execute(
    action: &InputAction,
    license: &mut InputLicense,
    source: &mut dyn Source,
    step_index: usize,
    point: Option<[i64; 2]>,
    window: Rect,
    now: Instant,
) -> Result<InputOutcome, crate::support::result::Error> {
    let sensitive = action.is_sensitive();
    // Every coordinate that will reach the device is checked against the window first.
    let mut coordinates: Vec<[i64; 2]> = Vec::new();
    if let Some(point) = point {
        coordinates.push(point);
    }
    match action {
        InputAction::Swipe { from, to, .. }
        | InputAction::Drag { from, to, .. }
        | InputAction::Fling { from, to, .. } => {
            coordinates.push(*from);
            coordinates.push(*to);
        }
        _ => {}
    }
    for coordinate in &coordinates {
        if !in_window(window, *coordinate) {
            return Err(crate::support::result::Error::new(
                code("TEST.BOUNDARY.COORD"),
                format!(
                    "point [{}, {}] is outside the focused window [{},{}][{},{}]",
                    coordinate[0], coordinate[1], window.x1, window.y1, window.x2, window.y2
                ),
            ));
        }
    }

    let (text, text_chars) = match action {
        InputAction::InputText { text_env, .. } | InputAction::TextFocused { text_env } => {
            let value = std::env::var(text_env).map_err(|_| {
                usage(format!(
                    "step {step_index}: environment variable {text_env} is not set (the value is never read from the declaration)"
                ))
            })?;
            if value.is_empty() {
                return Err(usage(format!(
                    "step {step_index}: environment variable {text_env} is empty"
                )));
            }
            let chars = value.chars().count() as u64;
            (Some(value), Some(chars))
        }
        _ => (None, None),
    };

    let ops = license.charge(sensitive, now)?;
    let argv = build_argv(
        action,
        point,
        text.as_deref(),
        license.task_id(),
        step_index,
    );
    let run = source
        .shell(&argv, INPUT_IDLE)
        .map_err(|error| shell_error(error, &argv))?;
    let remote_exit = match run.end {
        ShellEnd::Exited(0) => None,
        ShellEnd::Exited(status) => {
            return Err(crate::support::result::Error::new(
                code("TEST.INPUT"),
                format!(
                    "`{}` exited {status}: {}",
                    argv.join(" "),
                    String::from_utf8_lossy(&run.output).trim()
                ),
            ))
        }
        other => {
            return Err(crate::support::result::Error::new(
                code("TEST.INPUT"),
                format!(
                    "`{}` ended without a remote status ({other:?})",
                    argv.join(" ")
                ),
            ))
        }
    };

    Ok(InputOutcome {
        ops,
        remote_exit,
        text_chars,
        sensitive,
    })
}

fn shell_error(error: ShellError, argv: &[String]) -> crate::support::result::Error {
    crate::support::result::Error::new(
        code("DEVICE.TRANSPORT"),
        format!("`{}`: {error}", argv.join(" ")),
    )
}

/// The device argv for one action. The task token travels in the environment of the very
/// process that injects, so every child of the run is attributable on the device.
pub(crate) fn build_argv(
    action: &InputAction,
    point: Option<[i64; 2]>,
    text: Option<&str>,
    task_id: &str,
    step_index: usize,
) -> Vec<String> {
    let mut argv: Vec<String> = vec![
        "env".to_string(),
        format!("HVOLT_TEST_TASK={task_id}"),
        format!("HVOLT_TEST_STEP={step_index}"),
        "uitest".to_string(),
        "uiInput".to_string(),
    ];
    let push_point = |argv: &mut Vec<String>, point: [i64; 2]| {
        argv.push(point[0].to_string());
        argv.push(point[1].to_string());
    };
    match action {
        InputAction::Click { .. } => {
            argv.push("click".to_string());
            push_point(&mut argv, point.unwrap_or([0, 0]));
        }
        InputAction::DoubleClick { .. } => {
            argv.push("doubleClick".to_string());
            push_point(&mut argv, point.unwrap_or([0, 0]));
        }
        InputAction::LongClick { .. } => {
            argv.push("longClick".to_string());
            push_point(&mut argv, point.unwrap_or([0, 0]));
        }
        InputAction::Swipe { from, to, velocity } => {
            argv.push("swipe".to_string());
            push_point(&mut argv, *from);
            push_point(&mut argv, *to);
            if let Some(velocity) = velocity {
                argv.push(velocity.to_string());
            }
        }
        InputAction::Drag { from, to, velocity } => {
            argv.push("drag".to_string());
            push_point(&mut argv, *from);
            push_point(&mut argv, *to);
            if let Some(velocity) = velocity {
                argv.push(velocity.to_string());
            }
        }
        InputAction::Fling { from, to, velocity } => {
            argv.push("fling".to_string());
            push_point(&mut argv, *from);
            push_point(&mut argv, *to);
            if let Some(velocity) = velocity {
                argv.push(velocity.to_string());
            }
        }
        InputAction::DircFling {
            direction,
            velocity,
        } => {
            argv.push("dircFling".to_string());
            argv.push(direction.to_string());
            if let Some(velocity) = velocity {
                argv.push(velocity.to_string());
            }
        }
        InputAction::InputText { .. } => {
            argv.push("inputText".to_string());
            push_point(&mut argv, point.unwrap_or([0, 0]));
            argv.push(text.unwrap_or_default().to_string());
        }
        InputAction::TextFocused { .. } => {
            argv.push("text".to_string());
            argv.push(text.unwrap_or_default().to_string());
        }
        InputAction::Key { keys } => {
            argv.push("keyEvent".to_string());
            argv.extend(keys.iter().cloned());
        }
    }
    argv
}
