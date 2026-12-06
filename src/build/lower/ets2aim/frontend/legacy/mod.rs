//! `ets2aim`: lower oxc AST nodes into AIM.
//!
//! Moved here from `aim::frontend` (S9-3); the crate-level `clippy::todo` allowance that
//! covered it under `aim` comes along.
#![allow(clippy::todo)]

//!
//! One file per node family. Every lowering takes a [`LowerCtx`] because two AIM fields
//! carry verbatim source: a `TypeAnnotation`'s `raw` and a `RawFragment`'s `raw`.

pub(crate) mod declaration;
pub(crate) mod expression;
pub(crate) mod statement;

use crate::aim::node as aim;
use oxc_ast::ast as ox;
use oxc_span::GetSpan;

/// What every lowering needs besides the node itself.
pub(crate) struct LowerCtx<'a> {
    pub(crate) source: &'a str,
}

impl<'a> LowerCtx<'a> {
    pub(crate) fn new(source: &'a str) -> Self {
        Self { source }
    }

    /// The source text a span covers — what a `TypeAnnotation` or `RawFragment` stores.
    pub(crate) fn text(&self, span: oxc_span::Span) -> &'a str {
        self.source
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
    }

    /// The source bytes between the first and the last of a written list of ranges.
    ///
    /// S9-3 deleted the type fields, so a type-argument list, a type-parameter list and an
    /// `implements` clause are kept as their source bytes: the printer rebuilds the syntax from
    /// them, and the range between the first and last entry carries the separators and spaces
    /// the source wrote.
    pub(crate) fn list_text(&self, spans: &[oxc_span::Span]) -> Option<String> {
        let first = spans.first()?;
        let last = spans.last()?;
        Some(
            self.text(oxc_span::Span::new(first.start, last.end))
                .to_string(),
        )
    }
}

/// The written type-argument list's source bytes between the angle brackets.
pub(crate) fn type_arguments_spelling(
    ctx: &LowerCtx<'_>,
    arguments: Option<&ox::TSTypeParameterInstantiation<'_>>,
) -> Option<String> {
    let spans: Vec<oxc_span::Span> = arguments?
        .params
        .iter()
        .map(|parameter| parameter.span())
        .collect();
    ctx.list_text(&spans)
}

/// The written type-parameter list's source bytes between the angle brackets.
pub(crate) fn type_parameters_spelling(
    ctx: &LowerCtx<'_>,
    parameters: Option<&ox::TSTypeParameterDeclaration<'_>>,
) -> Option<String> {
    let spans: Vec<oxc_span::Span> = parameters?
        .params
        .iter()
        .map(|parameter| parameter.span)
        .collect();
    ctx.list_text(&spans)
}

/// The written `implements` clause's source bytes from its first entry to its last.
pub(crate) fn implements_spelling(
    ctx: &LowerCtx<'_>,
    implements: &[ox::TSClassImplements<'_>],
) -> Option<String> {
    let spans: Vec<oxc_span::Span> = implements
        .iter()
        .map(|implementation| implementation.span)
        .collect();
    ctx.list_text(&spans)
}

// ---------------------------------------------------------------------------
// Type facts (S9-0)
// ---------------------------------------------------------------------------

/// One type position's [`aim::TypeFacts`], from the `oxc` node itself.
///
/// `descriptor` is `abc/lower.rs::type_name`'s answer for the type's own bytes, `spelling` is
/// those bytes themselves (the printer's copy), and `references` is the binder's set of
/// dotted-chain roots (`binder/binder.cpp:317-345`):
/// every `TSQualifiedName` in the type subtree contributes its leftmost identifier, a bare
/// `TSTypeReference` contributes nothing (the binder skips that case), and duplicates are
/// dropped keeping the first occurrence.
pub(crate) fn type_facts_from_oxc(source: &str, ty: &ox::TSType<'_>) -> aim::TypeFacts {
    use oxc_span::GetSpan;
    // `ty.span()` is an offset into the whole file, so `source` must be the whole file. A
    // caller that hands in `source[ty.span()]` (already the type's bytes) slices twice and
    // every descriptor silently becomes `L;` -- which is exactly the S9-3 defect this guard
    // keeps from coming back.
    debug_assert!(
        ty.span().end as usize <= source.len(),
        "type_facts_from_oxc must be handed the whole file: the type's span is {}..{} but \
         the source is {} bytes",
        ty.span().start,
        ty.span().end,
        source.len()
    );
    let bytes = source
        .get(ty.span().start as usize..ty.span().end as usize)
        .unwrap_or("");
    aim::TypeFacts {
        descriptor: Some(crate::aim::types::descriptor_from_text(bytes)),
        references: qualified_roots_of_oxc(ty),
    }
}

/// The `oxc` side of [`Ty::qualified_roots`](crate::syntax::ast::Ty).
fn qualified_roots_of_oxc(ty: &ox::TSType<'_>) -> Vec<String> {
    struct Roots(Vec<String>);

    impl<'a> oxc_ast_visit::Visit<'a> for Roots {
        fn visit_ts_qualified_name(&mut self, it: &ox::TSQualifiedName<'a>) {
            // `A.B.C` parses as a left-nested `TSQualifiedName` chain; only its leftmost
            // identifier is the reference (`parser/parserImpl.cpp:1207-1218`).
            let mut left = &it.left;
            loop {
                match left {
                    ox::TSTypeName::IdentifierReference(identifier) => {
                        let name = identifier.name.to_string();
                        if !self.0.iter().any(|seen| seen == &name) {
                            self.0.push(name);
                        }
                        break;
                    }
                    ox::TSTypeName::QualifiedName(inner) => left = &inner.left,
                }
            }
            oxc_ast_visit::walk::walk_ts_qualified_name(self, it);
        }
    }

    let mut roots = Roots(Vec::new());
    oxc_ast_visit::Visit::visit_ts_type(&mut roots, ty);
    roots.0
}

// ---------------------------------------------------------------------------
// The oxc boundary (lowering side)
// ---------------------------------------------------------------------------

/// An oxc span as the AIM span the node set stores.
///
/// This impl and its `backend` twin are the only places `aim` learns that oxc has a span
/// type. When oxc is removed, both impls go and nothing else in `aim` changes: the node set
/// keeps [`crate::aim::span::AimSpan`], which is oxc-free by construction.
impl From<oxc_span::Span> for crate::aim::span::AimSpan {
    fn from(span: oxc_span::Span) -> Self {
        Self::new(span.start, span.end)
    }
}

/// Lower a whole file.
pub(crate) fn lower_program(ctx: &LowerCtx<'_>, program: &ox::Program<'_>) -> aim::AimFile {
    aim::AimFile {
        // `Directive.directive` holds the text *inside* the quotes (the parser strips
        // them), which is exactly what codegen re-wraps — do not use `ctx.text(span)`.
        directives: program
            .directives
            .iter()
            .map(|d| d.directive.to_string())
            .collect(),
        statements: statement::lower_statements(ctx, &program.body),
        // The TS front end never produces a component: a struct is not TypeScript. The Ets
        // front end (`build/lower/ets2aim`) fills this in.
        components: Vec::new(),
        // Every attachment field is copied: `oxc_codegen` prints a comment only at the node
        // whose start equals `attached_to`, and only when the comment is leading. Keeping just
        // `span` and `block` lowers a comment the printer then drops.
        comments: program
            .comments
            .iter()
            .map(|c| aim::AimComment {
                span: c.span.into(),
                block: matches!(c.kind, oxc_ast::ast::CommentKind::Block),
                attached_to: c.attached_to,
                // Copied, not normalised. A comment the parser marked `Trailing` carries no
                // token of its own (`attached_to: 0`, the parser does not compute trailing
                // attachment), and the printer has no trailing slot — so forcing it to
                // `Leading` only piles such comments up at offset 0, at the top of the file.
                // Left as `Trailing` the printer skips them, the bridge sees the file lost
                // them, and the transpiled text is kept.
                position: match c.position {
                    oxc_ast::ast::CommentPosition::Leading => aim::CommentPosition::Leading,
                    oxc_ast::ast::CommentPosition::Trailing => aim::CommentPosition::Trailing,
                },
                newlines: aim::CommentNewlines {
                    before: c.newlines.contains(oxc_ast::ast::CommentNewlines::Leading),
                    after: c.newlines.contains(oxc_ast::ast::CommentNewlines::Trailing),
                },
            })
            .collect(),
    }
}
