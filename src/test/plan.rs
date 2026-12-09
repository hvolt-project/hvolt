//! The allow-list: read-only assertions and the ten input actions this build implements.
//! Unknown actions are refused here — before the caller opens a device connection — while an
//! input action additionally needs the run's licence, which `run::prepare` checks in the same
//! pre-connection phase.

use crate::support::result::Error;

use super::config::TestStep;
use super::input::{self, InputAction};
use super::{unsupported, usage};

/// Step actions this build actually executes.
pub(crate) const SUPPORTED_ACTIONS: &[&str] = &["assert_visible", "assert_not_visible"];

/// Actions that inject input.
pub(crate) const INPUT_ACTIONS: &[&str] = input::ACTIONS;

/// What a step will do. Input steps carry the validated action, so the runner cannot invent one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StepAction {
    AssertVisible,
    AssertNotVisible,
    Input(InputAction),
}

impl StepAction {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            StepAction::AssertVisible => "assert_visible",
            StepAction::AssertNotVisible => "assert_not_visible",
            StepAction::Input(action) => action.name(),
        }
    }

    pub(crate) fn is_input(&self) -> bool {
        matches!(self, StepAction::Input(_))
    }
}

/// Validate one step and return the action it names.
///
/// Failures are deliberately ordered: the action decides first, so a `click` with no selector is
/// still refused as *unsupported* (it names the capability gap, not a config slip), and a
/// read-only action with a bad selector gets the precise usage message.
pub(crate) fn check(index: usize, step: &TestStep) -> Result<StepAction, Error> {
    let action = step.action.trim();
    if action.is_empty() {
        return Err(usage(format!("step {index}: action is required")));
    }
    let supported = format!(
        "{} and the input actions {}",
        SUPPORTED_ACTIONS.join(" / "),
        INPUT_ACTIONS.join(", ")
    );
    let checked = match action {
        "assert_visible" => StepAction::AssertVisible,
        "assert_not_visible" => StepAction::AssertNotVisible,
        other if INPUT_ACTIONS.contains(&other) => {
            StepAction::Input(input::from_step(index, step)?)
        }
        other => {
            return Err(unsupported(
                index,
                other,
                &format!("this build supports {supported}"),
            ))
        }
    };

    if matches!(&checked, StepAction::Input(_)) {
        // The input validator owns its own fields; only a selector, when present, is checked here.
        if let Some(selector) = step.selector.as_ref() {
            check_selector(index, checked.as_str(), selector)?;
        }
    } else {
        if let Some(field) = extras(step).first() {
            return Err(usage(format!(
                "step {index} (`{}`): read-only assertions take no `{field}`",
                checked.as_str()
            )));
        }
        let selector = step.selector.as_ref().ok_or_else(|| {
            usage(format!(
                "step {index} (`{}`): a selector is required",
                checked.as_str()
            ))
        })?;
        check_selector(index, checked.as_str(), selector)?;
    }

    if let Some(timeout) = step.timeout_ms {
        if timeout == 0 || timeout > super::config::MAX_TIMEOUT_MS {
            return Err(usage(format!(
                "step {index}: timeout_ms must be 1..={}, got {timeout}",
                super::config::MAX_TIMEOUT_MS
            )));
        }
    }
    Ok(checked)
}

fn check_selector(
    index: usize,
    action: &str,
    selector: &super::config::SelectorSpec,
) -> Result<(), Error> {
    if selector.is_empty() {
        return Err(usage(format!(
            "step {index} (`{action}`): the selector needs at least one of resource_id, text, text_contains, type"
        )));
    }
    for (field, value) in [
        ("resource_id", selector.resource_id.as_deref()),
        ("text", selector.text.as_deref()),
        ("text_contains", selector.text_contains.as_deref()),
        ("type", selector.node_type.as_deref()),
    ] {
        if value.is_some_and(str::is_empty) {
            return Err(usage(format!(
                "step {index}: selector.{field} must not be empty"
            )));
        }
    }
    Ok(())
}

/// The injection fields a step carries, if any. Used both to explain a refusal and to reject a
/// read-only step that quietly carries an input payload.
fn extras(step: &TestStep) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if step.point.is_some() {
        fields.push("point");
    }
    if step.from.is_some() {
        fields.push("from");
    }
    if step.to.is_some() {
        fields.push("to");
    }
    if step.text.is_some() {
        fields.push("text");
    }
    if step.text_env.is_some() {
        fields.push("text_env");
    }
    if step.key.is_some() {
        fields.push("key");
    }
    if step.direction.is_some() {
        fields.push("direction");
    }
    if step.velocity.is_some() {
        fields.push("velocity");
    }
    if step.ms.is_some() {
        fields.push("ms");
    }
    fields
}

/// The whole plan, validated in order; the first offending step wins.
pub(crate) fn check_all(steps: &[TestStep]) -> Result<Vec<StepAction>, Error> {
    let mut out = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter().enumerate() {
        out.push(check(index, step)?);
    }
    Ok(out)
}
