//! The documented allowances: which node families may carry a synthetic `0..0` span, which
//! may sit just before their owner's span, which families are type families, and which value
//! positions AIM keeps as text instead of as nodes.
//!
//! Every entry carries its reason. The gate prints how often each allowance was used, so an
//! exemption that starts being leaned on is a reading, not an assumption.

// ---------------------------------------------------------------------------
// Node families
// ---------------------------------------------------------------------------

/// The families of `AIM-TYPES-AUDIT.md` §2: 11 structs plus 10 enum variants.
///
/// These are the families [`COUNT_TYPE_NODES`] removes. `Expression::TsNonNull` is *not*
/// here: `x!` carries no type and stays after step 2 (audit §2.2's note).
pub(super) fn is_type_kind(kind: &str) -> bool {
    matches!(
        kind,
        "Type"
            | "TypeParameter"
            | "Declaration::Interface"
            | "Declaration::TypeAlias"
            | "ClassElement::IndexSignature"
            | "ClassElement::CallSignature"
            | "ClassElement::ConstructSignature"
            | "Expression::TsAs"
            | "Expression::TsSatisfies"
            | "Expression::TsTypeAssertion"
            | "Expression::TsInstantiation"
    )
}

/// Node families with no counterpart node on the oxc side, with the reason and the stand-in.
///
/// Each entry means: the oxc construct is *value-carrying*, AIM keeps its spelling as text,
/// and a node-for-node comparison is therefore not defined. The gate phases these out with
/// `COUNT_TYPE_NODES=false` where they are type families. There is no text comparison left to
/// fall back on: `aim::roundtrip` delegates to these three groups.
pub(super) const TEXT_CARRIED: &[(&str, &str)] = &[
    (
        "TypeParameter::constraint/default, and every Type annotation",
        "AIM stores a type only as its `TypeFacts` projection (`descriptor` + `references`); \
         the spelling carrier is gone (PR batch). The oxc side has a whole `TSType` subtree, \
         so the gate compares one `TypeFacts` record against one type *slot* and never \
         descends into the subtree. The type text itself is covered by the abc/artifacts \
         readings now that the prepared text -- not the printer -- is what the product \
         consumes.",
    ),
    (
        "PropertyKey of a computed object property (`{ [k]: v }`)",
        "AIM keeps `computed: true` plus the key's source text; the key expression has no \
         node. Group 3 compares that text against the source spelling.",
    ),
    (
        "class heritage type arguments (`class A extends B<T>`)",
        "AIM has no field for `super_type_arguments`; they are erased before `es2abc` sees \
         the program, which is why `ets_output::without_new_type_arguments` exists.",
    ),
    (
        "`this` parameter (`function f(this: T)`)",
        "AIM's `Parameter` list has no slot for it; it is a type-only position.",
    ),
    (
        "keys inside a binding pattern (`const { a: b } = x`)",
        "AIM stores the key as a bare name next to the binding, with no node and no computed \
         flag, so a key-only change is invisible to node comparison. Nothing else covers it \
         either — the round-trip text comparison is gone (AIM keeps no types, so printed text \
         cannot match the source), which makes this a real, named gap. `Binding::Identifier` \
         *names* are compared by group 3.",
    ),
    (
        "import / export specifiers",
        "AIM stores them as `(String, String)` name pairs, not nodes; names are compared as \
         declaration keys, the trees are not.",
    ),
    (
        "the callee shape of a decorator (`@ns.Dec` vs `@Dec`)",
        "AIM lowers a decorator expression into `Decorator { name, arguments, is_call }` \
         (`frontend/declaration.rs::lower_decorator`): the name is the callee's source text \
         and the arguments are ordinary expression nodes. The arguments *are* walked and \
         compared; only the callee's shape survives as text, compared as the name key.",
    ),
    (
        "decorators on a formal parameter",
        "`aim::Parameter` has no decorators slot; `FormalParameter.decorators` is dropped by \
         the lowering.",
    ),
];

/// Node families that may carry the synthetic span `0..0`, with the reason.
///
/// These are the nodes `ets2aim` **builds** rather than lowers — the component skeleton that
/// has no source position because no source language wrote it. `backend/component.rs`'
/// `generated_oxc()` family is the same idea on the printing side: a node with nothing in
/// the source behind it.
///
/// No node in today's corpus needs the exemption: `frontend::lower_program` gives every node
/// an oxc span, and it produces no components. The list is the contract for when `ets2aim`'s
/// output is fed in — [`AimWalk::file`] asserts today's file has no components, so the day
/// one appears the walker has to grow to cover them instead of silently skipping them.
pub(super) const ZERO_SPAN_EXEMPT: &[(&str, &str)] = &[
    (
        "Component",
        "`ets2aim` builds the `@Component` struct's AIM node from a decorator plus a class, \
         not from a source construct with a range.",
    ),
    (
        "StateField",
        "A decorated struct member: the AIM node is built from the field plus its decorators.",
    ),
    (
        "Backstore",
        "The `ObservedProperty*` backing field does not exist in the source at all.",
    ),
    (
        "Accessor",
        "The getter/setter pair behind a backstore is generated, not written.",
    ),
    (
        "LifecycleMember",
        "One of the 11 protocol members: `ets2aim` decides which ones exist, the source does \
         not name them.",
    ),
    (
        "Frame",
        "One `observeComponentCreation2` frame: the build frame tree is generated from the \
         declarative component calls.",
    ),
    (
        "ParamGenerator",
        "The `paramsLambda` behind a component frame is generated.",
    ),
];

/// Families whose span may sit **just before** their owner's span instead of inside it, with
/// the reason.
///
/// `oxc`'s `Class.span` starts at the `class` keyword, so `@Dec class C {}` gives the class a
/// span that does *not* cover its decorator: the decorator is attached to the class, not
/// contained in it. AIM copies both spans faithfully, so the containment rule in §2.4.5 does
/// not hold for exactly this pairing.
///
/// The allowance is bounded, not blanket: the child must end at or before the parent's
/// `start` ([`AimWalk::check`]). A decorator span that drifts *into* the class is still a
/// violation, and the test prints how many nodes used the allowance so it cannot grow unseen.
///
/// Measured on the 1381-file corpus: 12 nodes, all of them a class decorator on one of 4
/// fixtures (`map-type-args`, `observed-export-class`, `plain-observed-file`,
/// `v2-reusable-class`); member decorators fall inside their member's span and are not
/// affected.
pub(super) const PREFIX_ATTACHED: &[(&str, &str)] = &[(
    "Decorator",
    "`@Dec class C {}`: oxc's `Class.span` starts at the `class` keyword, so the decorator \
     precedes its owner's span.",
)];

pub(super) fn prefix_attached(kind: &str) -> bool {
    PREFIX_ATTACHED.iter().any(|(family, _)| *family == kind)
}

pub(super) fn zero_span_exempt(kind: &str) -> bool {
    ZERO_SPAN_EXEMPT.iter().any(|(exempt, _)| *exempt == kind)
}
