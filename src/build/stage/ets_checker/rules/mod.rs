// The type checker's rules, one module per family.
//
// `ets_checker.rs` keeps the framework — the [`ArktsRule`] trait, [`CheckCtx`], and the
// `RULES` / `ETS_RULES` dispatch order — and the rule bodies live here. A rule sees only what
// `CheckCtx` exposes. A helper that only one rule uses travels with that rule and stays private
// in its family; a helper more than one family needs, or that the framework itself calls, stays
// in the parent as `pub(in crate::build::stage::ets_checker)`, the same visibility a rule has.
//
// A rule never formats a diagnostic: it returns byte offsets plus `(severity, code, message)`,
// and `Checker::push` turns those into line and column. One implementation of that conversion is
// what keeps the console text identical to the reference's.
//
// Visibility: a rule is `pub(in crate::build::stage::ets_checker)`, and the re-export below is
// `pub(super) use <family>::*;`. `pub(super)` on the rule itself would stop at this module, and
// the re-export would fail to compile for lack of visibility.
//
// * [`arkts_syntax`] — the `arkts-no-*` syntax bans.
// * [`arkui_decl`] — component and decorator declarations.
// * [`heritage`] — class and interface declaration shape: `extends` / `implements`,
//   the members a declaration must spell out, and member access from outside.
// * [`sendable`] — the `@Sendable` rules.
// * [`ts_semantic`] — the `ts-*` rules, which the reference prints without an ArkTS rule name.

mod arkts_syntax;
mod arkui_decl;
mod heritage;
mod sendable;
mod ts_semantic;

pub(super) use arkts_syntax::*;
pub(super) use arkui_decl::*;
pub(super) use heritage::*;
pub(super) use sendable::*;
pub(super) use ts_semantic::*;
