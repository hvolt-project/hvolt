//! M3 — **site enumeration** (L2): every place a name, or a type, is used.
//!
//! Three of the A2 rules are not "answer a question about this node" but "find
//! every node of a shape": #37 / #38 (a **bare `Sendable` in type position** —
//! the same finding, written twice) and #41 (`@Sendable function` whose body
//! captures a file-level binding), plus the second half of #39 (`declare global`
//! names used as types elsewhere in the file).
//!
//! Both S8 tables could only be *asked* before this module: `LiteTypes::type_lite`
//! answers one span, `Symbols::resolve` answers one occurrence. Enumerating is what
//! the text rules did with a line scan, and it is the one shape the tables were
//! missing. `Sites` is that enum set, over both tables of one file.
//!
//! ## What it answers
//!
//! ```text
//! Sites::of(&lite)                  one file, already parsed and typed
//!   .symbol_uses("Sendable")        every name occurrence with that spelling
//!   .uses_of(declaration_span)      every occurrence that resolves to that declaration
//!   .uses_in(range)                 every occurrence inside a byte range (#41)
//!   .type_uses("Sendable")          every **type** node whose answer names it (#37)
//!   .unbound_type_uses("Sendable")  the same, restricted to names with no binding
//! ```
//!
//! A [`Site`] carries its span, what it resolved to and which side of the language
//! it sits on ([`SiteKind::Value`] or [`SiteKind::Type`]), because a rule that
//! reports a diagnostic needs the position and a rule that decides "is this a
//! capture" needs the resolution.
//!
//! ## The coverage reading (`PURGE-A2-RESULT.md` §2.2)
//!
//! | # | rule | question | answer from here |
//! |---:|---|---|---|
//! | 37 | `sendable_bare_type_use_text` | a bare `Sendable` in type position | `unbound_type_uses("Sendable")` |
//! | 38 | `sendable_as_type_text` | identical to #37 (the duplicate) | same |
//! | 39 | `declare_global_text` | `declare global` names used as types elsewhere | `type_uses(name)` for each name the declaration index found inside the block |
//! | 41 | `sendable_function_capture_text` | a name in a function body that resolves to a **file-level** binding | `uses_in(function_span)` → `Site::resolves_to` + its declaration span |
//! | 42 | `sendable_function_property_text` | `f.x` on a `@Sendable` function named `f` | `symbol_uses("f")` |
//!
//! ## Why L2, and the oracle
//!
//! Enumeration is a query over the file's answer tables — it belongs above L1 for
//! the same reason the tables do: it computes on demand, and it is what the checker
//! asks. The tables live in `symbol` and `lite`; this module only adds the two
//! `*_spans` accessors to them and the queries on top.
//!
//! The oracle is the pair of **判据核** the A2 batch measured by hand
//! (`PURGE-A2-RESULT.md` §5), turned into assertions:
//!
//! * `lite.type_lite((14, 22))` on `function f(x: Sendable): Sendable { return x; }`
//!   is `Named("Sendable", args=0)` with no binding — and
//!   `unbound_type_uses("Sendable")` must contain **exactly** the two type spans of
//!   that source;
//! * `symbols.resolve` answers `Import` for an imported name and `Variable` (with
//!   the declaration's span) for a file-level `const` — and `symbol_uses` must find
//!   both occurrences with the same answers.

#![allow(dead_code)]

use crate::build::stage::semantic_types::LiteType;
use crate::syntax::query::lite::LiteTypes;
use crate::syntax::query::symbol::{DeclKind, Symbols};

/// A byte range, `(start, end)` — the typed AST's span spelling.
pub(crate) type SpanKey = (usize, usize);

/// Which side of the language a site sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SiteKind {
    /// A name occurrence (`x` in `x + 1`, or a member's name).
    Value,
    /// A type node (`Sendable` in `x: Sendable`).
    Type,
}

/// One place a name, or a type, is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Site {
    span: SpanKey,
    kind: SiteKind,
    /// What the name resolved to, when it resolved at all — the declaration's own
    /// span, which is what `symbols.resolve` answers with.
    resolved: Option<SpanKey>,
}

impl Site {
    pub(crate) fn span(&self) -> SpanKey {
        self.span
    }

    pub(crate) fn kind(&self) -> SiteKind {
        self.kind
    }

    /// The declaration this site resolves to, by span; `None` for a name this file
    /// does not bind (an SDK type like `Sendable`, a member used bare).
    pub(crate) fn resolved(&self) -> Option<SpanKey> {
        self.resolved
    }

    /// `true` when the name did not resolve to anything in this file.
    pub(crate) fn is_unbound(&self) -> bool {
        self.resolved.is_none()
    }
}

/// The site set of one file.
pub(crate) struct Sites<'a> {
    lite: &'a LiteTypes<'a>,
}

impl<'a> Sites<'a> {
    pub(crate) fn of(lite: &'a LiteTypes<'a>) -> Sites<'a> {
        Sites { lite }
    }

    /// Every **name** occurrence with this spelling, in source order.
    pub(crate) fn symbol_uses(&self, spelling: &str) -> Vec<Site> {
        let symbols: &Symbols = self.lite.symbols();
        let source = self.lite.source();
        let mut out: Vec<Site> = Vec::new();
        for span in symbols.occurrence_spans() {
            // The table records the spelling with the occurrence; compare through
            // the source slice so a query by name never has to trust a second copy.
            let Some(text) = source.get(span.0..span.1) else {
                continue;
            };
            if text != spelling {
                continue;
            }
            out.push(Site {
                span,
                kind: SiteKind::Value,
                resolved: symbols.resolve(span).map(|declaration| declaration.span),
            });
        }
        out
    }

    /// Every name occurrence that resolves to the declaration at `declaration`.
    pub(crate) fn uses_of(&self, declaration: SpanKey) -> Vec<Site> {
        let symbols: &Symbols = self.lite.symbols();
        let mut out: Vec<Site> = Vec::new();
        for span in symbols.occurrence_spans() {
            if symbols.resolve(span).map(|found| found.span) != Some(declaration) {
                continue;
            }
            out.push(Site {
                span,
                kind: SiteKind::Value,
                resolved: Some(declaration),
            });
        }
        out
    }

    /// Every name occurrence inside `range` — #41's "what does this function's body
    /// capture": ask for the body's span and read each site's resolution.
    pub(crate) fn uses_in(&self, range: SpanKey) -> Vec<Site> {
        let symbols: &Symbols = self.lite.symbols();
        let mut out: Vec<Site> = Vec::new();
        for (span, declaration) in symbols.occurrences_in(range) {
            out.push(Site {
                span,
                kind: SiteKind::Value,
                resolved: declaration.map(|found| found.span),
            });
        }
        out
    }

    /// Every **type** node whose answer names `name`, in source order (#37 / #38 /
    /// the second half of #39).
    pub(crate) fn type_uses(&self, name: &str) -> Vec<Site> {
        let mut out: Vec<Site> = Vec::new();
        for span in self.lite.type_spans() {
            let Some(answer) = self.lite.type_lite(span) else {
                continue;
            };
            if !names(answer.lite, name) {
                continue;
            }
            out.push(Site {
                span,
                kind: SiteKind::Type,
                resolved: answer.binding,
            });
        }
        out
    }

    /// The type-position uses of `name` that this file does **not** bind — #37's
    ///判据 exactly: "a bare `Sendable`" is `Named("Sendable", args=0)` with
    /// `binding == None`, because the name is the SDK's, not the file's.
    pub(crate) fn unbound_type_uses(&self, name: &str) -> Vec<Site> {
        self.type_uses(name)
            .into_iter()
            .filter(Site::is_unbound)
            .collect()
    }

    /// What this file binds `name` to, if anything — the counterpart of
    /// [`Sites::symbol_uses`] for rules that branch on the **kind** of declaration
    /// (`Import` vs a file-level `Variable` is A2 #41's judgement).
    pub(crate) fn declaration_kind(&self, name: &str) -> Option<DeclKind> {
        let symbols: &Symbols = self.lite.symbols();
        let source = self.lite.source();
        for span in symbols.occurrence_spans() {
            let Some(text) = source.get(span.0..span.1) else {
                continue;
            };
            if text != name {
                continue;
            }
            if let Some(declaration) = symbols.resolve(span) {
                return Some(declaration.kind);
            }
        }
        None
    }
}

/// Does this `LiteType` name `name`? A one-line question, spelled once, so the
/// enumeration and any future caller agree on what "the answer names X" means.
fn names(lite: LiteType<'_>, name: &str) -> bool {
    match lite {
        LiteType::Named { name: written, .. } => written == name,
        LiteType::Array { name: written } => written == name,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `check` with a `Sites` over `source`.
    fn with_sites(source: &str, check: impl FnOnce(&Sites<'_>)) {
        let lite = LiteTypes::new(source).unwrap_or_else(|error| panic!("{error}"));
        check(&Sites::of(&lite));
    }

    /// **判据核 ①** from `PURGE-A2-RESULT.md` §5.1, as an assertion:
    /// `type_lite((14, 22))` is `Named("Sendable", args=0)`, and the enumeration
    /// finds exactly the two type-position uses of that name.
    #[test]
    fn the_sendable_type_positions_the_a2_batch_measured_by_hand() {
        let source = "function f(x: Sendable): Sendable {\n  return x;\n}\n";
        with_sites(source, |sites| {
            // The hand-measured span from the A2 report.
            let answer = sites
                .lite
                .type_lite((14, 22))
                .expect("(14,22) is a type node");
            // `LiteType` has no `Debug` (it lives in `build/stage/semantic_types.rs`,
            // outside this layer), so the shape is asserted, not printed.
            match &answer.lite {
                LiteType::Named {
                    name: written,
                    args,
                    ..
                } => {
                    assert_eq!(written, "Sendable");
                    assert_eq!(*args, 0);
                }
                _ => panic!("(14,22) is not `Named`"),
            }
            assert_eq!(answer.binding, None);

            let uses = sites.unbound_type_uses("Sendable");
            let spans: Vec<SpanKey> = uses.iter().map(|site| site.span()).collect();
            assert_eq!(
                spans,
                [(14, 22), (25, 33)],
                "both type positions, in source order"
            );
            assert!(uses.iter().all(|site| site.kind() == SiteKind::Type));
        });
    }

    /// **判据核 ②** from `PURGE-A2-RESULT.md` §5.2: `resolve` answers `Import` for
    /// an imported name and `Variable` for a file-level `const`, with the
    /// declaration's span; the enumeration reports the same thing per site.
    #[test]
    fn an_imported_name_and_a_local_const_resolve_to_different_kinds() {
        let source = "import { imported } from 'x';\nconst local = 1;\nfunction f() {\n  return imported + local;\n}\n";
        with_sites(source, |sites| {
            let imported = sites.symbol_uses("imported");
            assert_eq!(imported.len(), 2, "the import and the use: {imported:?}");
            assert_eq!(sites.declaration_kind("imported"), Some(DeclKind::Import));

            let local = sites.symbol_uses("local");
            assert_eq!(local.len(), 2, "the declarator and the use");
            assert_eq!(sites.declaration_kind("local"), Some(DeclKind::Variable));
            assert!(
                local.iter().any(|site| site.resolved().is_some()),
                "a file-level const resolves to its declarator"
            );
        });
    }

    /// #41's shape: every use inside a function body, with what it resolves to, so
    /// "captures a file-level binding" is a filter over the sites rather than a
    /// line scan of the body.
    #[test]
    fn uses_inside_a_range_carry_their_resolution() {
        let source = "import { remote } from 'x';\nconst captured = 1;\nfunction f() {\n  const own = 2;\n  return captured + own;\n}\n";
        with_sites(source, |sites| {
            let statement = "return captured + own;";
            let body = source.find(statement).expect("the body");
            let sites_in_body = sites.uses_in((body, body + statement.len()));
            let names: Vec<String> = sites_in_body
                .iter()
                .map(|site| source[site.span().0..site.span().1].to_string())
                .collect();
            assert_eq!(names, ["captured", "own"]);
            // `captured` resolves to the file-level `const`; `own` to the local one.
            let captured_declaration = sites_in_body[0].resolved().expect("captured resolves");
            let own_declaration = sites_in_body[1].resolved().expect("own resolves");
            assert_ne!(captured_declaration, own_declaration);
            assert!(captured_declaration.0 < own_declaration.0);
        });
    }

    /// Every enumeration is in source order — a rule that reports diagnostics needs
    /// the positions in order, and a HashSet-ordered answer would make the
    /// diagnostic order unstable.
    #[test]
    fn enumerations_are_in_source_order() {
        let source = "const a = 1;\nconst b = a + a;\nconst c = a;\n";
        with_sites(source, |sites| {
            let uses = sites.symbol_uses("a");
            let mut spans: Vec<SpanKey> = uses.iter().map(|site| site.span()).collect();
            assert_eq!(spans.len(), 4, "declarator + three uses: {spans:?}");
            let sorted = {
                let mut copy = spans.clone();
                copy.sort();
                copy
            };
            assert_eq!(spans, sorted);
            spans.dedup();
            assert_eq!(spans.len(), 4);
        });
    }
}
