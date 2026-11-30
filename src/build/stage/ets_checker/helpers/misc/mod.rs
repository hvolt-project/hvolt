//! The rule bodies that have no home in the other families: one function per criterion,
//! from the component / builder shape checks through the `@Sendable`, `@Extend` and
//! `@Computed` families, plus the three remaining `pub(crate)` entry wrappers.
//!
//! A criterion takes `source: &str` and/or a `&Program` and returns byte offsets with
//! `(severity, code, message)`. `Checker::push` is still the only thing that turns those
//! into line and column, which is what keeps the console text the reference's.
//!
//! The drawer outgrew one file, so the criteria are filed by what they read:
//!
//! * `arkui_ast` — the UI-component AST detectors (component tree, decorator combinations,
//!   `$event` / `@ObjectLink` channels, `@Extend` target resolution).
//! * `text_scan` — the source-text scans (literal fields, initialization order, `$r` /
//!   `$rawfile` resources, the `build()`-body reads).
//! * `decl_check` — declarations and the types they spell out, plus the three entry wrappers.
//! * `other` — the rest (component tree shape, `@Computed` / `@Reuse`, `$name` references).
//!
//! Every function body moved verbatim; each one is still
//! `pub(in crate::build::stage::ets_checker)`, and the glob re-exports below are what keep
//! `helpers::misc::*` in `ets_checker.rs` naming exactly the same set as before the split.

pub(in crate::build::stage::ets_checker) mod other;

pub(in crate::build::stage::ets_checker) mod decl_check;

pub(in crate::build::stage::ets_checker) mod text_scan;

pub(in crate::build::stage::ets_checker) mod arkui_ast;

pub(in crate::build::stage::ets_checker) use other::*;

pub(in crate::build::stage::ets_checker) use decl_check::*;

pub(in crate::build::stage::ets_checker) use text_scan::*;

pub(in crate::build::stage::ets_checker) use arkui_ast::*;

pub(crate) use decl_check::check_with_imports;

#[cfg(test)]
pub(crate) use decl_check::{check_a_snippet, check_with_declarations};
