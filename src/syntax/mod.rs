//! Grammar-driven syntax tree and typed AST: hvolt's own parser front end.
//!
//! Behind the `syntax` feature, **off by default**. With the feature off this
//! module is not compiled at all and `rowan` / `peg` / `char-classes` /
//! `rowan-peg-utils` stay out of the dependency graph, so the default build is
//! byte-for-byte what it was before this module existed (TYPED-AST-DESIGN
//! §4.1, in `work/migrate-align/`).
//!
//! Three layers, one boundary:
//!
//! | layer | module | writer | job |
//! |---|---|---|---|
//! | L0 generated | `generated` | `rowan-peg` (machine) | `SyntaxKind` (418 variants), 237 `AstNode` impls, 1245 accessors, `Lang`. Never hand-edited |
//! | L1 facade | `ast` | hand | turn syntax shape into semantic shape: drop wrapper nodes, restore the flattened operator chains, three-state `Semicolon`. The only namespace consumers see |
//! | L2 query | `query` | hand, on demand | the "compute a little when asked" work that today sits in `*_text` / `LiteType` |
//!
//! Two rules hold for everything under here:
//!
//! 1. **L0 is `pub(crate)` and stays behind the facade.** A `SyntaxKind` may be
//!    `match`ed, but no module outside `ast` refers to an L0 type directly.
//! 2. **No string-shaped kind checks.** Structure is decided by the enum (Rust
//!    forces the `match` to be exhaustive), never by comparing a kind against a
//!    string literal (TYPED-AST-DESIGN §1.5). `kind::is_token` / `kind::is_node` /
//!    `kind::is_trivia` are the one place where a kind is classified, and `tests`
//!    fails the build if a string comparison appears anywhere under `src/syntax`.
//!
//! ## Status
//!
//! * **S0 — done.** `generated/grammar.rs` is in the repo; regenerating it from
//!   the `.abnf` (generate + normalise, both mechanical) reproduces it byte for
//!   byte. See `generated/mod.rs` for the two sha256 values and the recipe.
//! * **S1 — done.** Feature switch, module tree and `ast`/`query` skeletons are
//!   in place; the default build is untouchable from here (`cargo tree`
//!   identical, `.text` byte-identical, test count unchanged) and
//!   `cargo build --features syntax` compiles.
//! * **S2 — done.** `kind` holds the 180-token / 236-node classification, derived
//!   from `decl_is_token` rather than from discriminants, and `tests` pins it
//!   against the generated `decl_ast_node!` set. S1's module tree was declared
//!   but never wired into `mod.rs`, so `generated` starts being compiled here;
//!   the default build still does not see any of it.
//! * **S3 / S4 — done.** The facade sits on top of `kind`: wrapper nodes are
//!   looked through (`ast::mod`), the flattened operator chains are restored
//!   with a shunting-yard fold (`ast::prec`, `ast::expr`, `ast::ty`).
//! * **S5 — done.** `_ws` split into `_WS_NL` / `_WS_SP`, so ASI's line-terminator
//!   condition is a kind comparison; `ast::Semicolon` exposes
//!   `Present` / `Inserted` / `Missing`.
//! * **S7 — done.** `query::facts` reads the five structural facts (statement
//!   count, declaration kinds, identifier names, literal values and radices,
//!   operator skeletons from the S4 restoration) off one tree, and
//!   `tests/syntax_oracle.rs` compares them with `oxc` on the 1381-file `.ts`
//!   corpus. The result is the gate S8 must not start without:
//!   `work/migrate-align/SYNTAX-S7.md` and `SYNTAX-KNOWN-DIFF.md`.
//! * **S6 — done.** Two halves. (a) `_sp`, the no-line-terminator trivia: it
//!   makes `return\nx` an ASI break instead of a returned expression, and stops
//!   a postfix `++` / `--` from crossing a line break; `kind::is_trivia` covers
//!   both trivia kinds. (b) error recovery: `error_statement` is the last
//!   alternative at three recovery points, so a file the grammar cannot fully
//!   place still yields a lossless tree with `ERROR_STATEMENT` regions instead
//!   of no tree at all — see `error::ErrorNode`, [`ast::SyntaxTree::errors`].
//!
//! The generated file is edition-2024 output and had to be normalised for this
//! edition-2021 crate (53 return-position `impl Iterator` signatures); that
//! rewrite is a scripted step, not an edit — `scripts/syntax-postprocess.py`.

pub(crate) mod ast;
pub(crate) mod error;
pub(crate) mod generated;
pub(crate) mod kind;
pub(crate) mod query;

// The one public name this layer offers outside the crate so far: the S7
// structural facts, consumed by `tests/syntax_oracle.rs`. Everything else stays
// `pub(crate)`; the fact type is plain owned data, so no L0 type escapes.
pub use self::query::facts::{facts_of, Facts};

#[cfg(test)]
mod tests;
