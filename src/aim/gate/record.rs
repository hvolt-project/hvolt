//! The flat record both walkers produce: one entry per node, plus the two per-walk tallies
//! (span violations, and how often a documented allowance was used).

use std::collections::BTreeMap;

use super::exemptions::is_type_kind;
use super::render::Seg;
use super::COUNT_TYPE_NODES;

/// One node, flattened.
///
/// `span` is `Some` for both sides' real nodes and `None` for the AIM nodes that are a bare
/// name (an identifier binding has no range in AIM). `key` is the node's value fingerprint —
/// the literal's value, the identifier's name, the operator's token, the member's property —
/// which is what group 3 compares. Only group 2 filters on `kind`; only group 3 reads `key`.
pub(super) struct Rec {
    pub(super) path: Vec<Seg>,
    pub(super) kind: &'static str,
    pub(super) span: Option<(u32, u32)>,
    pub(super) key: Option<String>,
}

/// One span violation, with everything needed to find it.
pub(super) struct Bad {
    pub(super) path: String,
    pub(super) kind: &'static str,
    pub(super) span: (u32, u32),
    pub(super) what: String,
}

/// The key of one `TypeFacts` record (S9-0, `S9-DESIGN.md` section 3.3):
/// `descriptor|code:shape|references`, references sorted so the key ignores their order.
///
/// The record is the replacement for the `Type` leaf's text key once the type nodes are gone:
/// both sides emit it at the same slot, so group 2 counts it and group 3 compares it. That is
/// what catches a projection that got the root name set, the descriptor spelling or the field
/// code's four states wrong.
pub(super) fn encode_type_facts(
    facts: &crate::aim::node::TypeFacts,
    field_type: Option<crate::aim::node::FieldType>,
) -> String {
    let descriptor = match &facts.descriptor {
        Some(descriptor) => descriptor.as_str(),
        // Unreachable for a node that carries an annotation: a producer that leaves it empty
        // shows up as this marker rather than as an empty segment no one notices.
        None => "<none>",
    };
    let code = match field_type {
        Some(field_type) => format!("{:02x}:{}", field_type.code, shape_name(field_type.shape)),
        None => String::from("-"),
    };
    let mut references = facts.references.clone();
    references.sort();
    format!("{descriptor}|{code}|{}", references.join(","))
}

fn shape_name(shape: crate::aim::node::FieldTypeShape) -> &'static str {
    use crate::aim::node::FieldTypeShape;
    match shape {
        FieldTypeShape::Absent => "absent",
        FieldTypeShape::Primitive => "primitive",
        FieldTypeShape::VoidOnField => "void",
        FieldTypeShape::Reference => "reference",
    }
}

/// What one walk produced: the record sequence, the span violations, the exemption hits, and
/// the value positions the oxc walk had to skip because AIM holds no node for them.
pub(super) struct Walked {
    pub(super) recs: Vec<Rec>,
    pub(super) bad: Vec<Bad>,
    pub(super) exempt: BTreeMap<&'static str, u32>,
    pub(super) nodes: usize,
    /// Nodes allowed by [`PREFIX_ATTACHED`], and how often each used the allowance.
    pub(super) attached: BTreeMap<&'static str, u32>,
    /// oxc-side only: value positions with no AIM counterpart, and how often each occurs.
    pub(super) skipped: BTreeMap<&'static str, usize>,
}

impl Walked {
    pub(super) fn new() -> Self {
        Self {
            recs: Vec::new(),
            bad: Vec::new(),
            exempt: BTreeMap::new(),
            attached: BTreeMap::new(),
            nodes: 0,
            skipped: BTreeMap::new(),
        }
    }

    /// The records that take part in conservation, after [`COUNT_TYPE_NODES`].
    ///
    /// Every node either walk emits is compared; the one filter is the type-family switch,
    /// which is what step 2 of §2.4.6 flips.
    pub(super) fn counted(&self) -> impl Iterator<Item = &Rec> {
        self.recs
            .iter()
            .filter(move |rec| COUNT_TYPE_NODES || !is_type_kind(rec.kind))
    }
}
