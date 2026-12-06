//! The `impl` blocks of `Checker`, one file per rule family.
//!
//! Rust allows one type's inherent `impl` blocks to live in different files, so the
//! struct stays in `ets_checker.rs` and only its methods moved. A trait, though, has
//! exactly one impl per type: `oxc_ast_visit::Visit` cannot be split, so `dispatch.rs`
//! keeps that one block and forwards each `visit_*` to the `r_visit_*` body in the
//! family file that owns the rule.
//!
//! Every file re-imports its parent's scope (`use super::super::*;`) exactly like the
//! existing `helpers/`, `rules/` and `text/` families do.

// CMIG-3 (2026-12-06, task-263): the six rule-family modules below plus `dispatch` are
// the `oxc` reference arm. They are reached only through `dispatch.rs`'s `r_visit_*`
// forwards, which are now test/reference-only; the default production build is typed-only
// (`checker::entry_typed`). `inference.rs` stays unconditional: it also holds methods the
// typed runner calls (`unannotated_binding_at`, `class_as_object`, `scan_call_sites`).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(crate) mod class_rules;
#[cfg(any(test, not(feature = "typed-checker")))]
pub(crate) mod declaration_rules;
pub(crate) mod derived_tables;
pub(crate) mod diagnostics;
#[cfg(any(test, not(feature = "typed-checker")))]
mod dispatch;
#[cfg(feature = "syntax")]
pub(crate) mod entry_typed;
#[cfg(any(test, not(feature = "typed-checker")))]
pub(crate) mod expression_rules;
#[cfg(any(test, not(feature = "typed-checker")))]
pub(crate) mod imports;
pub(crate) mod inference;
#[cfg(any(test, not(feature = "typed-checker")))]
pub(crate) mod member_rules;
#[cfg(any(test, not(feature = "typed-checker")))]
pub(crate) mod type_rules;
#[cfg(feature = "syntax")]
pub(crate) mod typed_walk;
#[cfg(feature = "syntax")]
pub(crate) mod ui_tree;
#[cfg(feature = "syntax")]
pub(crate) mod ui_typed;
