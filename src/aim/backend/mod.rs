//! `aim2es`: print AIM back to the TypeScript that `es2abc` consumes.
//!
//! One file per node family, mirroring `frontend/`. The printed oxc `Program` is handed to
//! the existing `lower::ets_output::print_program`, which drives `oxc_codegen`.

pub(crate) mod component;
pub(crate) mod declaration;
pub(crate) mod expression;
pub(crate) mod statement;

use crate::aim::node as aim;
use oxc_allocator::Allocator;
use oxc_ast::ast as ox;
use oxc_span::Atom;

/// Print a whole file into an oxc `Program`.
pub(crate) fn print_program<'a>(alloc: &'a Allocator, file: &aim::AimFile) -> ox::Program<'a> {
    use oxc_allocator::Vec as ArenaVec;
    let mut body = ArenaVec::new_in(alloc);
    for stmt in &file.statements {
        body.push(statement::print_statement(alloc, stmt));
    }
    let mut comments = ArenaVec::new_in(alloc);
    for comment in &file.comments {
        let kind = if comment.block {
            ox::CommentKind::Block
        } else {
            ox::CommentKind::Line
        };
        comments.push(ox::Comment::new(
            comment.span.start,
            comment.span.end,
            kind,
        ));
    }

    let mut directives = ArenaVec::new_in(alloc);
    for directive in &file.directives {
        let atom = Atom::from(alloc.alloc_str(directive));
        directives.push(ox::Directive {
            span: oxc_span::SPAN,
            expression: ox::StringLiteral {
                span: oxc_span::SPAN,
                value: atom,
                raw: None,
                lone_surrogates: false,
            },
            directive: atom,
        });
    }

    ox::Program {
        span: oxc_span::SPAN,
        source_type: oxc_span::SourceType::ts(),
        source_text: "",
        comments,
        directives,
        hashbang: None,
        body,
        scope_id: std::cell::Cell::new(None),
    }
}
