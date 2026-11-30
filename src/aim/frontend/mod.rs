//! `ets2aim`: lower oxc AST nodes into AIM.
//!
//! One file per node family. Every lowering takes a [`LowerCtx`] because two AIM fields
//! carry verbatim source: a `TypeAnnotation`'s `raw` and a `RawFragment`'s `raw`.

pub(crate) mod declaration;
pub(crate) mod expression;
pub(crate) mod statement;

use crate::aim::node as aim;
use oxc_ast::ast as ox;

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
        statements: program
            .body
            .iter()
            .map(|s| statement::lower_statement(ctx, s))
            .collect(),
        // The TS front end never produces a component: a struct is not TypeScript. The Ets
        // front end (`build/lower/ets2aim`) fills this in.
        components: Vec::new(),
        comments: program
            .comments
            .iter()
            .map(|c| aim::AimComment {
                span: c.span,
                block: matches!(c.kind, oxc_ast::ast::CommentKind::Block),
            })
            .collect(),
    }
}
