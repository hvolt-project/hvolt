//! Structural paths: one `Seg` per step, and how a path is rendered for a report.
//!
//! Both walkers push the same `Seg` names and indices, which is what lets a divergence be
//! printed as one path per side instead of a count.

// ---------------------------------------------------------------------------
// Paths and records
// ---------------------------------------------------------------------------

/// `no index` marker for a slot that holds exactly one child.
pub(super) const SLOT: u32 = u32::MAX;

/// One step of a node's structural path: the field it hangs off, and its element index.
///
/// Both walkers build these with the same names and the same indices — the role names are
/// AIM's field names, which is why a mismatch renders as one path on each side.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Seg {
    pub(super) role: &'static str,
    pub(super) index: u32,
}

impl Seg {
    pub(super) const fn slot(role: &'static str) -> Self {
        Self { role, index: SLOT }
    }

    pub(super) const fn item(role: &'static str, index: u32) -> Self {
        Self { role, index }
    }
}

/// A path rendered for a human: `Program/statements[3]/expression/arguments[1]`.
pub(super) fn render(path: &[Seg]) -> String {
    let mut out = String::from("Program");
    for seg in path {
        out.push('/');
        out.push_str(seg.role);
        if seg.index != SLOT {
            out.push('[');
            out.push_str(&seg.index.to_string());
            out.push(']');
        }
    }
    out
}

/// A byte range as a report shows it.
pub(super) fn span_text(span: Option<(u32, u32)>) -> String {
    match span {
        Some((start, end)) => format!("{start}..{end}"),
        None => "<no span>".to_string(),
    }
}
