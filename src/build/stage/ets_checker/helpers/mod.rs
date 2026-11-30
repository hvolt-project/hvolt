//! The rule bodies behind the checker's framework.
//!
//! `ets_checker.rs` keeps the machinery — [`ArktsRule`], [`CheckCtx`], [`Checker`], the
//! `RULES` / `ETS_RULES` dispatch order, [`Diagnostic`] and the three entry points — and the
//! functions that decide *what* is wrong live here, one family per file:
//!
//! * [`line_text`] — byte offsets, brace matching, literal masking, top-level splitting.
//! * [`decl`] — what a declaration spells out and what an annotation denotes.
//! * [`ast_walk`] — collectors that walk a `&Program` and gather one kind of fact.
//! * [`messages`] — the code/message mapping and the diagnostic builders.
//! * [`state`] — the module-global tables and their readers and writers.
//! * [`misc`] — the remaining criteria, one function per rule body.
//!
//! A file that leaves this module is a file that decides nothing; the format of a diagnostic
//! stays in the parent, in one place, so the console text is still the reference's.
//!
//! Visibility: every one of these was private to `ets_checker.rs`. The ones the framework,
//! another family, or `rules/` / `text/` still calls are
//! `pub(in crate::build::stage::ets_checker)`; the ones nothing outside their own file calls
//! stayed private. The `pub(crate)` ones were already the module's facade for
//! `program.rs` and friends, and the parent re-exports them under their original names.

pub(in crate::build::stage::ets_checker) mod ast_walk;

pub(in crate::build::stage::ets_checker) mod decl;

pub(in crate::build::stage::ets_checker) mod line_text;

pub(in crate::build::stage::ets_checker) mod messages;

pub(in crate::build::stage::ets_checker) mod misc;

pub(in crate::build::stage::ets_checker) mod state;
