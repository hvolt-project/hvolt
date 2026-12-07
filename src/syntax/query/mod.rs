//! L2 — the query layer. Hand-written, filled in on demand.
//!
//! Holds the "compute a little, only when asked" jobs that today are spread
//! over `*_text` and `LiteType`: symbol ids, the `LiteType` supply, a
//! declaration index, constant folding. Nothing here is resident — that is the
//! point of the layer, and the reason it sits above L1 rather than inside it.
//!
//! Three modules, in the order they landed:
//!
//! * `facts` (S7) — the five structural facts one parsed file is judged by, so
//!   `tests/syntax_oracle.rs` can compare this tree with `oxc`'s on the
//!   1381-file corpus;
//! * `symbol` (S8) — the scope tree, and the declaration each name occurrence
//!   resolves to: the replacement for the one job `oxc_semantic::Scoping` did;
//! * `lite` (S8) — the `LiteType` supply on this base: the same eight variants,
//!   decided from the facade and `symbol`, keyed by byte range so a caller that
//!   holds `oxc` spans can ask the same questions.
//!
//! What is still missing here is the rest of what `*_text` and `LiteType` grew:
//! the declaration index, constant folding, the member/goal queries behind
//! `semantic_types`. S8 lands the two modules without switching the production
//! path — `build/stage/semantic_types.rs` keeps its `oxc` base and gains a
//! second entry beside it.

pub(crate) mod assembly;
pub(crate) mod build;
pub(crate) mod decl;
pub(crate) mod decorators;
pub(crate) mod facts;
pub(crate) mod lite;
pub(crate) mod names;
pub(crate) mod sites;
pub(crate) mod symbol;
pub(crate) mod ui;
pub(crate) mod values;
pub(crate) mod walk;
