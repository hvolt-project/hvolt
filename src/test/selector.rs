//! Selectors over the `uitest dumpLayout` tree.
//!
//! The tree is parsed from the **same bytes** `device ui dump` pulled from the device, so an
//! assertion and its saved artifact cannot describe different trees. Nothing here is
//! synthesised: a node without `bounds` simply cannot satisfy a visibility assertion.

use serde_json::Value;

use crate::support::result::Error;

use super::config::SelectorSpec;
use super::failure;

/// A rectangle in device pixels, as written in `attributes.bounds` (`[x,y][x2,y2]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x1: i64,
    pub(crate) y1: i64,
    pub(crate) x2: i64,
    pub(crate) y2: i64,
}

impl Rect {
    pub(crate) fn area(self) -> i64 {
        (self.x2 - self.x1).max(0) * (self.y2 - self.y1).max(0)
    }
}

/// One node of the flattened tree. `path` is the pre-order index chain (`0`, `0.2`, `0.2.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LayoutNode {
    pub(crate) path: String,
    pub(crate) node_type: Option<String>,
    pub(crate) bounds: Option<String>,
    pub(crate) text: Option<String>,
    pub(crate) resource_id: Option<String>,
    pub(crate) rect: Option<Rect>,
}

/// Parse the raw export into a pre-order list.
pub(crate) fn parse(bytes: &[u8]) -> Result<Vec<LayoutNode>, Error> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| failure(format!("layout is not JSON: {error}")))?;
    let mut out = Vec::new();
    walk(&value, "0", &mut out);
    if out.is_empty() {
        return Err(failure("layout has no nodes"));
    }
    Ok(out)
}

fn walk(value: &Value, path: &str, out: &mut Vec<LayoutNode>) {
    let attributes = value.get("attributes");
    let bounds = attr(attributes, &["bounds"]);
    out.push(LayoutNode {
        path: path.to_string(),
        node_type: attr(attributes, &["type"]),
        text: attr(attributes, &["text"]),
        // `id` is the key `ui.rs` already reads for the summary's siblings; `resourceId` and
        // `resource_id` are accepted because the exact key has not been observed on hardware.
        resource_id: attr(attributes, &["id", "resourceId", "resource_id"]),
        rect: bounds.as_deref().and_then(parse_rect),
        bounds,
    });
    if let Some(children) = value.get("children").and_then(Value::as_array) {
        for (index, child) in children.iter().enumerate() {
            walk(child, &format!("{path}.{index}"), out);
        }
    }
}

fn attr(attributes: Option<&Value>, keys: &[&str]) -> Option<String> {
    let attributes = attributes?;
    for key in keys {
        if let Some(text) = attributes.get(*key).and_then(Value::as_str) {
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// `[0,0][1316,2832]` -> rect. Anything that is not four integers has no rectangle.
pub(crate) fn parse_rect(bounds: &str) -> Option<Rect> {
    let mut numbers = Vec::with_capacity(4);
    let mut current = String::new();
    for ch in bounds.chars() {
        if ch.is_ascii_digit() || (ch == '-' && current.is_empty()) {
            current.push(ch);
        } else if !current.is_empty() {
            if let Ok(value) = current.parse::<i64>() {
                numbers.push(value);
            }
            current.clear();
        }
    }
    if !current.is_empty() {
        if let Ok(value) = current.parse::<i64>() {
            numbers.push(value);
        }
    }
    if numbers.len() != 4 {
        return None;
    }
    Some(Rect {
        x1: numbers[0],
        y1: numbers[1],
        x2: numbers[2],
        y2: numbers[3],
    })
}

/// Every node the selector accepts, in tree order.
pub(crate) fn matches<'a>(nodes: &'a [LayoutNode], selector: &SelectorSpec) -> Vec<&'a LayoutNode> {
    nodes
        .iter()
        .filter(|node| {
            selector
                .resource_id
                .as_ref()
                .is_none_or(|value| node.resource_id.as_deref() == Some(value.as_str()))
                && selector
                    .node_type
                    .as_ref()
                    .is_none_or(|value| node.node_type.as_deref() == Some(value.as_str()))
                && selector
                    .text
                    .as_ref()
                    .is_none_or(|value| node.text.as_deref() == Some(value.as_str()))
                && selector.text_contains.as_ref().is_none_or(|value| {
                    node.text
                        .as_deref()
                        .is_some_and(|text| text.contains(value.as_str()))
                })
        })
        .collect()
}

/// The match the assertion reports: the chosen node and how many the selector found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub(crate) node: LayoutNode,
    pub(crate) matches: usize,
}

/// Resolve `index` (or the single match). Ambiguity is an error, never "take the first one".
pub(crate) fn choose(
    nodes: &[LayoutNode],
    selector: &SelectorSpec,
) -> Result<Option<Chosen>, Error> {
    let hits = matches(nodes, selector);
    if hits.is_empty() {
        return Ok(None);
    }
    let total = hits.len();
    match selector.index {
        Some(index) => hits
            .get(index)
            .map(|node| {
                Some(Chosen {
                    node: (*node).clone(),
                    matches: total,
                })
            })
            .ok_or_else(|| {
                failure(format!(
                    "selector {} matched {total} node(s); index {index} is out of range",
                    selector.describe()
                ))
            }),
        None if total > 1 => Err(failure(format!(
            "selector {} matched {total} nodes; add index to pick one",
            selector.describe()
        ))),
        None => Ok(Some(Chosen {
            node: hits[0].clone(),
            matches: total,
        })),
    }
}
