//! The allow-list. In this build only read-only assertions exist; everything else is refused
//! here, before the caller opens a device connection, so a refused step costs zero device calls.

use crate::support::result::Error;

use super::config::TestStep;
use super::{unsupported, usage};

/// Step actions this build actually executes.
pub(crate) const SUPPORTED_ACTIONS: &[&str] = &["assert_visible", "assert_not_visible"];

/// Actions that inject input. Refused with a message that names the missing licence path.
pub(crate) const INPUT_ACTIONS: &[&str] = &[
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    AssertVisible,
    AssertNotVisible,
}

impl Action {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Action::AssertVisible => "assert_visible",
            Action::AssertNotVisible => "assert_not_visible",
        }
    }
}

/// Validate one step and return the action it names.
///
/// Failures are deliberately ordered: the action decides first, so a `click` with no selector is
/// still refused as *unsupported* (it names the capability gap, not a config slip), and a
/// read-only action with a bad selector gets the precise usage message.
pub(crate) fn check(index: usize, step: &TestStep) -> Result<Action, Error> {
    let action = step.action.trim();
    if action.is_empty() {
        return Err(usage(format!("step {index}: action is required")));
    }
    let action = match action {
        "assert_visible" => Action::AssertVisible,
        "assert_not_visible" => Action::AssertNotVisible,
        other if INPUT_ACTIONS.contains(&other) => {
            return Err(unsupported(
                index,
                other,
                "input injection is not implemented in this build (there is no --allow-input and no device input path)",
            ))
        }
        other => {
            return Err(unsupported(
                index,
                other,
                &format!(
                    "this build supports only {}",
                    SUPPORTED_ACTIONS.join(" / ")
                ),
            ))
        }
    };

    if let Some(field) = extras(step).first() {
        return Err(usage(format!(
            "step {index} (`{action}`): read-only assertions take no `{field}`",
            action = action.as_str()
        )));
    }

    let selector = step.selector.as_ref().ok_or_else(|| {
        usage(format!(
            "step {index} (`{action}`): a selector is required",
            action = action.as_str()
        ))
    })?;
    if selector.is_empty() {
        return Err(usage(format!(
            "step {index} (`{action}`): the selector needs at least one of resource_id, text, text_contains, type",
            action = action.as_str()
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
    if let Some(timeout) = step.timeout_ms {
        if timeout == 0 || timeout > super::config::MAX_TIMEOUT_MS {
            return Err(usage(format!(
                "step {index}: timeout_ms must be 1..={}, got {timeout}",
                super::config::MAX_TIMEOUT_MS
            )));
        }
    }
    Ok(action)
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
pub(crate) fn check_all(steps: &[TestStep]) -> Result<Vec<Action>, Error> {
    let mut out = Vec::with_capacity(steps.len());
    for (index, step) in steps.iter().enumerate() {
        out.push(check(index, step)?);
    }
    Ok(out)
}
