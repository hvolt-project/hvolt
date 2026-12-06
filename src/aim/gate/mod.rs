//! The AIM structural gate: the three criteria of `PIPELINE.md` §2.4.5.
//!
//! The round-trip gate (`aim::roundtrip`) compares printed text. That comparison dies the
//! moment AIM stops carrying source types, because `before` keeps its annotations and
//! `after` cannot. This module is the replacement: structure is compared instead of text,
//! so it survives type deletion and keeps working after it.
//!
//! Three criteria, each a separate `#[test]`, all mechanically decidable. A fourth test
//! ([`gate_handles_shapes_the_corpus_lacks`]) runs the same three over inline sources for the
//! value shapes the fixture corpus has none of:
//!
//! | group | what it checks | what regression it catches |
//! |---|---|---|
//! | span完整性 | every AIM node's `AimSpan` is ordered, inside the source, and contained in its parent's span | a front end that mis-maps spans, a back end that synthesises drifting ones |
//! | 节点守恒 | the executable nodes of the oxc AST (class, method, field, statement, expression) and of AIM agree one for one, in document order | a node lowered twice, or silently dropped |
//! | 值保真 | every literal value, identifier name, operator and member-access step agrees | a value rewritten, an operator mis-read |
//!
//! Both trees are walked into the same flat record sequence ([`record::Rec`]): one record per
//! node, carrying its structural path ([`render::Seg`]), the node family (`Rec::kind`) and —
//! for group 3 — the node's *value key* (`AimWalk::leaf`). Group 2 compares families in
//! order, group 3 compares keys where either side has one. Comparing flat sequences instead
//! of two recursively walked trees is what lets a failure name one path: a divergence is the
//! first index whose `(path, kind)` differs, and both sides of that index are printed.
//!
//! # File layout
//!
//! | file | what lives there |
//! |---|---|
//! | `mod.rs` | the module contract, the env switches, and the `#[test]` entry points |
//! | `walk_aim.rs` / `walk_aim_expr.rs` | the AIM walk (span checks + records) |
//! | `walk_src.rs` / `walk_src_expr.rs` | the oxc walk that mirrors `frontend::lower_program` |
//! | `checks.rs` | the three checks, one fixture at a time |
//! | `census.rs` | what the corpus actually spells, counted |
//! | `shapes.rs` | value shapes the corpus has none of, as inline sources |
//! | `exemptions.rs` | every documented allowance, each with its reason |
//! | `record.rs` / `render.rs` | the flat record and its path rendering |
//! | `report.rs` | one line per failing fixture, then the first few in full |
//! | `corpus.rs` | the fixture walk, and the narrowing switch |
//! | `literals.rs` | the literal spellings AIM keeps, with the lowering's fallbacks |
//!
//! A failing test therefore points at one file: a wrong path is `render.rs`, a missing node is
//! one of the four walk files, a wrong allowance is `exemptions.rs`, a wrong expectation is
//! `checks.rs`.
//!
//! **Input scope** is the same as the round-trip gate: the `.ts` corpus under `fixtures/`.
//! `.ets` input carries ArkTS syntax `oxc_parser` cannot read, and `ets2aim` sits after
//! `ets_transpile`; see `aim/roundtrip.rs`'s module docs.
//!
//! # Not compared, on purpose
//!
//! AIM stores a few things as **text instead of nodes**, so there is no node to pair with
//! the oxc node that produced them. These are listed in [`TEXT_CARRIED`] with the reason;
//! group 3 still compares their spelling where a key can be formed. This is a property of
//! AIM's design (§2.4.5 "AIM 不存文本" is the goal, not the current state), not a relaxation
//! of the criterion: the node families in `PIPELINE.md` §2.4.5 — class, method, field,
//! statement, expression — are all compared node for node.
//!
//! One carrier is new and deliberately temporary: a **type-only declaration** (`interface` /
//! `type`) has no AIM node, so `frontend::lower_statements` keeps its source text in
//! `Statement::PendingDeclaration` (deprecated — see its docs for why and until when). The
//! mirror records the same statement as one `Statement::Raw` leaf, so conservation pairs them
//! one for one and the statement is not a blind spot: its **text** is carried, its subtree is
//! not walked (AIM has no node for the subtree either).
//!
//! # Bypass
//!
//! `HVOLT_AIM_GATE=off` (or `0`) turns the tests into a reported skip, matching the
//! `HVOLT_AIM=off` switch in `build/lower/aim_stage.rs`. `HVOLT_AIM_GATE_ONLY=<substring>`
//! narrows the corpus to fixtures whose path contains the substring, for working on one
//! failure at a time; it never changes the criteria.
//!
//! # Reading the gate
//!
//! ```sh
//! cargo test --lib aim::gate -- --nocapture          # all of it, ~2s, one report per group
//! cargo test --lib aim::gate::gate_nodes -- --nocapture
//! HVOLT_AIM_GATE_ONLY=arkts-for-in cargo test --lib aim::gate -- --nocapture
//! HVOLT_AIM_GATE=off cargo test --lib aim::gate -- --nocapture
//! ```
//!
//! Each run prints a fixture count, a node or value count, and — on failure — one line per
//! failing fixture followed by the full first-divergence block for the first few.
#![cfg(test)]

mod census;
mod checks;
mod corpus;
mod exemptions;
mod literals;
mod record;
mod render;
mod report;
mod shapes;
mod walk_aim;
mod walk_aim_expr;
mod walk_src;
mod walk_src_expr;

use std::collections::BTreeMap;

use census::SpellingCensus;
use checks::{compared_values, conservation_divergence, span_violations, value_divergences};
use corpus::{case_of, collect};
use exemptions::{is_type_kind, PREFIX_ATTACHED, ZERO_SPAN_EXEMPT};
use report::{bypassed_report, exemption_notes, report, Divergence};
use shapes::SHAPE_SOURCES;

// ---------------------------------------------------------------------------
// The two switches
// ---------------------------------------------------------------------------

/// Whether the type records take part in node conservation.
///
/// `true` again, and for the reason S9-3 broke: AIM keeps no type *node*, but it does keep the
/// type's **spelling** on the node that owns the position (`TypeFacts.spelling`, plus the five
/// list spellings `task-239` restored: a call's / construction's type arguments, the four
/// `Ts*` shells, `implements`, a function's type parameters). Both walks therefore emit one
/// `Type` leaf per spelling -- the oxc side from the source bytes, the AIM side from the bytes
/// the producer kept -- so group 2 counts them and group 3 compares the text.
///
/// It was `false` from step 2 of §2.4.6 until `task-239`: with the type nodes deleted, flipping
/// it to `true` without those spelling records would report every annotated fixture as short.
/// The eight red oracle fixtures (`ORACLE-8RED-PROVENANCE.md`) showed what the `false` setting
/// cost -- the erased text was invisible to all three groups -- so the records came back as
/// spellings and this switch rides them. [`is_type_kind`] still names the families the switch
/// would remove if it were ever turned off again.
const COUNT_TYPE_NODES: bool = true;

/// Environment variable that bypasses the gate, in the style of `HVOLT_AIM=off`.
const BYPASS_ENV: &str = "HVOLT_AIM_GATE";

/// Environment variable that narrows the corpus. Debugging aid, not a switch over criteria.
const ONLY_ENV: &str = "HVOLT_AIM_GATE_ONLY";

pub(crate) fn bypassed() -> bool {
    matches!(std::env::var(BYPASS_ENV).as_deref(), Ok("off") | Ok("0"))
}

fn only() -> Option<String> {
    std::env::var(ONLY_ENV)
        .ok()
        .filter(|value| !value.is_empty())
}

// ---------------------------------------------------------------------------
// Group 1: span completeness
// ---------------------------------------------------------------------------

/// Group 1 of `PIPELINE.md` §2.4.5: every AIM node's span is ordered, inside the source, and
/// contained in its parent's span.
///
/// A node `ets2aim` *builds* rather than lowers has no source position, so `0..0` is legal for
/// it — but only for a family named in [`ZERO_SPAN_EXEMPT`] with a reason. The test prints how
/// many nodes used each exemption, so an exemption that starts being used silently becomes
/// visible rather than assumed.
#[test]
fn gate_spans_stay_inside_the_source() {
    if bypassed() {
        bypassed_report("gate_spans_stay_inside_the_source");
        return;
    }
    let (cases, skipped) = collect();
    assert!(!cases.is_empty(), "no .ts fixture was lowered");

    let mut nodes = 0usize;
    let mut exempt: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut attached: BTreeMap<&'static str, u32> = BTreeMap::new();
    let mut divergences: Vec<Divergence> = Vec::new();

    for case in &cases {
        nodes += case.aim.nodes;
        for (kind, count) in &case.aim.exempt {
            *exempt.entry(*kind).or_insert(0) += count;
        }
        for (kind, count) in &case.aim.attached {
            *attached.entry(*kind).or_insert(0) += count;
        }
        divergences.extend(span_violations(case));
    }

    println!(
        "group 1 spans: {} fixtures checked ({skipped} skipped, unparseable), {nodes} AIM nodes",
        cases.len()
    );
    println!(
        "zero-span exemptions used: {}",
        if exempt.is_empty() {
            "none".to_string()
        } else {
            exempt
                .iter()
                .map(|(kind, count)| format!("{kind} x{count}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!(
        "prefix-attached spans used (PREFIX_ATTACHED, bounded to `end <= parent.start`): {}",
        if attached.is_empty() {
            "none".to_string()
        } else {
            attached
                .iter()
                .map(|(kind, count)| format!("{kind} x{count}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!(
        "prefix-attached families declared (allowed to precede their owner, per PREFIX_ATTACHED): {}",
        PREFIX_ATTACHED
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "zero-span families declared (allowed a synthetic 0..0, per ZERO_SPAN_EXEMPT): {}",
        ZERO_SPAN_EXEMPT
            .iter()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("{} span violation(s)", divergences.len());
    report(20, &divergences);

    assert!(
        divergences.is_empty(),
        "{} AIM node(s) carry a span that is unordered, outside the source, or outside its \
         parent",
        divergences.len()
    );
}

/// All three groups over the whole corpus, as rendered failures.
///
/// `aim::roundtrip::aim_roundtrip_ts_corpus` used to compare printed text. It cannot any
/// more: AIM keeps no source types, so `before` carries annotations that `after` cannot. It
/// calls this instead, which keeps the corpus under *one* judging rule — the three groups
/// below — rather than two that would drift apart.
///
/// Returns `(fixtures checked, files skipped as unparseable, failures)`.
pub(crate) fn corpus_failures() -> (usize, usize, Vec<String>) {
    if bypassed() {
        return (0, 0, Vec::new());
    }
    let (cases, skipped) = corpus::collect();
    let mut failures = Vec::new();
    for case in &cases {
        let rendered = checks::span_violations(case)
            .into_iter()
            .chain(checks::conservation_divergence(case))
            .chain(checks::value_divergences(case));
        for divergence in rendered {
            failures.push(format!(
                "{}: {}: {}",
                divergence.fixture, divergence.file, divergence.what
            ));
        }
    }
    (cases.len(), skipped, failures)
}

// ---------------------------------------------------------------------------
// Group 2: node conservation
// ---------------------------------------------------------------------------

/// Group 2 of `PIPELINE.md` §2.4.5: the executable node families — class, method, field,
/// statement, expression — agree one for one between the oxc AST and AIM.
///
/// Both sides are flat record sequences in document order, so the report names the *first*
/// divergent record and its path on each side, instead of "3 short".
#[test]
fn gate_nodes_are_conserved() {
    if bypassed() {
        bypassed_report("gate_nodes_are_conserved");
        return;
    }
    let (cases, skipped) = collect();
    assert!(!cases.is_empty(), "no .ts fixture was lowered");

    let mut aim_total = 0usize;
    let mut directives = 0usize;
    let mut type_nodes: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut divergences: Vec<Divergence> = Vec::new();

    for case in &cases {
        for rec in case.aim.counted() {
            aim_total += 1;
            if rec.kind == "Directive" {
                directives += 1;
            }
            if is_type_kind(rec.kind) {
                *type_nodes.entry(rec.kind).or_default() += 1;
            }
        }
        divergences.extend(conservation_divergence(case));
    }

    println!(
        "group 2 conservation: {} fixtures checked ({skipped} skipped, unparseable), {aim_total} \
         executable AIM nodes, type families {}",
        cases.len(),
        if COUNT_TYPE_NODES {
            "counted"
        } else {
            "excluded"
        }
    );
    // 指令序言记的是 `Block.directives` / `AimFile.directives`（`walk_aim::block` 与
    // `walk_src::function_body` 两侧同发）：数量进报告，才能说这条覆盖是活的而不是空转。
    println!("directive prologue records (both sides): {directives}");
    let mut type_pairs: Vec<(&str, usize)> = type_nodes.iter().map(|(k, c)| (*k, *c)).collect();
    type_pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    println!(
        "type-family nodes: {} ({})",
        type_pairs.iter().map(|(_, count)| *count).sum::<usize>(),
        type_pairs
            .iter()
            .map(|(kind, count)| format!("{kind} {count}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut skipped_positions: BTreeMap<&'static str, usize> = BTreeMap::new();
    for case in &cases {
        for (what, count) in &case.src.skipped {
            *skipped_positions.entry(what).or_default() += count;
        }
    }
    println!(
        "value positions with no AIM node to pair with (mirror-skipped, counted so the blind \
         spots are measured instead of implied): {}",
        if skipped_positions.is_empty() {
            "none".to_string()
        } else {
            skipped_positions
                .iter()
                .map(|(what, count)| format!("{what} {count}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!("{} fixture(s) diverge", divergences.len());
    report(10, &divergences);

    assert!(
        divergences.is_empty(),
        "{} fixture(s) do not have the same executable node set in AIM and in the oxc AST",
        divergences.len()
    );
}

// ---------------------------------------------------------------------------
// Group 3: value fidelity
// ---------------------------------------------------------------------------

/// Group 3 of `PIPELINE.md` §2.4.5: every literal value, identifier name, operator and
/// member-access step agrees.
///
/// The comparison runs on the *keys* the two walks put on their records — a literal's value,
/// an identifier's name, an operator's token, a member's property name, a template's raw
/// quasis, a type slot's source text. Records where both sides say "no key" (a `null`
/// literal, a `this`) have nothing to compare beyond the family group 2 already checked.
///
/// Coverage is where the families are, not a list of shapes: a numeric literal arrives as
/// `Expression::Numeric` whether it was written `0x1f`, `0b101` or `1e3`, and the key is the
/// source spelling AIM keeps; `+ - * / % ** << >> >>> & | ^ ~ ! delete typeof void` arrive as
/// `Expression::Unary` / `Expression::Binary` / `Expression::Logical` with the operator token
/// as the key; `a.b.c` and `a[b]` arrive as nested `Expression::StaticMember` /
/// `Expression::ComputedMember` records with the property name on each step.
///
/// The census the test prints is the *evidence* for that claim: how many of each spelling the
/// corpus actually contains. Shapes the corpus does not contain are driven by
/// [`gate_handles_shapes_the_corpus_lacks`] instead.
#[test]
fn gate_values_are_faithful() {
    if bypassed() {
        bypassed_report("gate_values_are_faithful");
        return;
    }
    let (cases, skipped) = collect();
    assert!(!cases.is_empty(), "no .ts fixture was lowered");

    let mut keys = 0usize;
    let mut census = SpellingCensus::default();
    let mut divergences: Vec<Divergence> = Vec::new();

    for case in &cases {
        keys += compared_values(case);
        for rec in &case.aim.recs {
            census.see(rec, &case.source);
        }
        divergences.extend(value_divergences(case));
    }

    println!(
        "group 3 value fidelity: {} fixtures checked ({skipped} skipped, unparseable), {keys} \
         compared value(s)",
        cases.len()
    );
    println!("{}", census.report());
    println!("{} divergence(s)", divergences.len());
    println!("{}", exemption_notes());
    report(10, &divergences);

    assert!(
        divergences.is_empty(),
        "{} fixture(s) do not preserve every literal value, name, operator or member step",
        divergences.len()
    );
}

// ---------------------------------------------------------------------------
// The same three checks on shapes the corpus has no example of
// ---------------------------------------------------------------------------

/// Run all three checks over [`SHAPE_SOURCES`].
///
/// This is not a fourth criterion: it is the same three, on inputs the fixture corpus cannot
/// testify to. A red here means the criterion itself is wrong on that shape, or AIM is.
#[test]
fn gate_handles_shapes_the_corpus_lacks() {
    if bypassed() {
        bypassed_report("gate_handles_shapes_the_corpus_lacks");
        return;
    }
    let mut divergences: Vec<Divergence> = Vec::new();
    let mut shapes = 0usize;
    let mut keys = 0usize;

    for (shape, source) in SHAPE_SOURCES {
        let Some(case) = case_of(shape, shape, source) else {
            divergences.push(Divergence {
                fixture: (*shape).to_string(),
                file: "<inline>".to_string(),
                what: "does not parse".to_string(),
            });
            continue;
        };
        shapes += 1;
        let shape_keys = compared_values(&case);
        keys += shape_keys;
        // A snippet that lowered to nothing would pass all three checks vacuously; the count
        // is what rules that out.
        assert!(
            shape_keys > 0,
            "inline source {shape:?} produced no compared value at all"
        );
        println!(
            "  {shape}: {} AIM node(s), {shape_keys} compared value(s)",
            case.aim.nodes
        );
        divergences.extend(span_violations(&case));
        divergences.extend(conservation_divergence(&case));
        divergences.extend(value_divergences(&case));
    }

    println!(
        "shape coverage: {shapes}/{} inline sources, {keys} compared value(s)",
        SHAPE_SOURCES.len()
    );
    println!("{} divergence(s)", divergences.len());
    report(20, &divergences);

    assert!(
        divergences.is_empty(),
        "{} inline source(s) disagree on a shape the corpus has no example of",
        divergences.len()
    );
}
