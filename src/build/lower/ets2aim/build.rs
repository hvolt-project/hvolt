//! The build pass: a component's `build()` body into `aim::Frame` nodes.
//!
//! `process_component_build.rs` flattens the body into a sequence of
//! `observeComponentCreation2` calls. AIM models one such call as a `Frame`: the component
//! being created, its construct parameters, its position, and its children.
//!
//! # The four parts of a frame, and where the reference writes them
//!
//! `emit_child` (`stage/process_component_build.rs:1338`) writes one frame as:
//!
//! ```text
//! this.observeComponentCreation2((elmtId, isInitialRender) => {            // frame  :1401
//!     let componentCall = new {head}{parent}, {construct_params}, undefined,
//!         elmtId, () => { }, { page: "{page}", line: {n}, col: {n} });      // call   :1406
//!     {view_class}.create(componentCall);                                  // create :1412
//!     componentCall.paramsGenerator_ = paramsLambda;                       // lambda :1435
//! });
//! ```
//!
//! | part | reference variable | AIM |
//! |---|---|---|
//! | frame, nesting | `observeComponentCreation2` (`:1401`), children emitted by `emit(&node.children, …)` (`:1459`) | `Frame`, `Frame::children` |
//! | component call | `node.component` through `child_construction_head` (`:1325`), `construct_params` from `child_params` (`:5588`), `node.line` / `node.col`, `page` (`:1373`) | `view_class`, `construct_params`, `line`, `column`, `page` |
//! | param generator | `paramsLambda` (`:1415`) assigned to `componentCall.paramsGenerator_` (`:1435`) | `param_generator` |
//! | creation | `{view_class}.create(componentCall)` (`:1412`), `view_class` = `ViewPU` / `ViewV2` from the declaring component's protocol (`:1376`) | the frame itself: a frame *is* a creation, so `aim2es` prints the `create` call from `view_class` plus the protocol the parent `Component` already carries |
//!
//! # Scope of this slice
//!
//! One frame, at the top of the body: its component call, its construct parameters and its
//! position. `Frame::children` is left empty. **Not read here**, and left to the slice that
//! adds them:
//!
//! * the frames of a child block (`emit(&node.children, …)`, `:1459`) — i.e. nesting;
//! * `if` / `else if` / `else` (`UiItem::If`);
//! * `ForEach` / `LazyForEach` (`UiItem::ForEach`, `UiItem::LazyForEach`) and `Repeat<T>().each(…)`
//!   (`UiItem::Repeat`);
//! * the `__Common__` frame an attribute chain on a child opens (`:1473`);
//! * the `@Reusable` / `@ReusableV2` call sites (`emit_recyclable_child` `:1538`,
//!   `emit_reuse_or_create_child`) — a reused child is `createRecycle`, not `create`;
//! * the `paramsLambda` body: it restates the same params through the members' *accessors*
//!   where the constructor spells them through their *backstores*, and the two spellings differ
//!   only for `@Link` members (`child_params`, `:5597`), whose set needs the component index's
//!   `link_fields`. The generator is recorded with `body: None` until that table is available.
//!
//! # Coordinates
//!
//! `line`, `column` and `span` are the file's: that is what the reference puts in
//! `{ page, line, col }`, and `anchor` (this module's) turns the parser's hint into a span the
//! same way the member pass does. The spans *inside* `construct_params` are offsets into the
//! `build()` body this pass was handed (`ComponentInfo::build_body`), not into the file: that
//! body carries the child-block callback `ets::children::rewrite_builders` inserted, so from the
//! first child block on its offsets differ from the file's. Translating them needs the per-line
//! insertion shifts (`ets_compile::column_shift`), the same machinery the nesting slice needs,
//! so it is deferred with it.
//!
//! # Reading the body: two bases, one answer
//!
//! P4's second half. The body arrives as text (`ComponentInfo::build_body`, already carrying the
//! child-block callback `ets::children::rewrite_builders` inserted), and two readings of that
//! **same text** are implemented here:
//!
//! * the typed reading (`all_construction_arguments_typed`), used when the `syntax` feature is
//!   on: `crate::syntax`'s tree, walked through the facade's expression trees, with every
//!   argument lowered by the **shared** lowering (`ets2aim::frontend::lower_expression`) the
//!   statement half uses;
//! * the `oxc` reading (`all_construction_arguments`), which is what this pass used before:
//!   `oxc_parser` + `impl oxc_ast_visit::Visit`, with arguments lowered by `aim::frontend`.
//!
//! Both are compiled: the `oxc` one is production with the feature off, and with it on it is the
//! oracle `tests::the_typed_walk_reads_the_calls_the_visit_one_reads` holds the typed reading
//! against, triple by triple, over every `build()` body in `fixtures/`. P7 removes the `oxc`
//! one; until then the two coexist by `cfg` rather than by a runtime branch.

#![allow(dead_code)] // `mod.rs` still passes `build: None`; this slice's caller is its tests.

use crate::aim::node as aim;
use crate::build::ets_compile::UiItem;
use crate::build::stage::utils::ComponentInfo;

// The `oxc` reading: the production path with the `syntax` feature off, and the differential
// oracle with it on (`tests::the_typed_walk_reads_the_calls_the_visit_one_reads`).
#[cfg(any(not(feature = "syntax"), test))]
use crate::build::lower::ets2aim::frontend::legacy::expression::lower_expression;
#[cfg(any(not(feature = "syntax"), test))]
use crate::build::lower::ets2aim::frontend::legacy::LowerCtx;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_allocator::Allocator;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_ast::ast as ox;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_parser::Parser;
#[cfg(any(not(feature = "syntax"), test))]
use oxc_span::SourceType;

// The typed reading (`syntax` feature): the facade, and the base that puts it behind
// `AstInput` so an argument is lowered by the same shared code the statement half uses.
#[cfg(feature = "syntax")]
use super::frontend::typed_input::TypedInput;
#[cfg(feature = "syntax")]
use super::frontend::AstInput as _;
#[cfg(feature = "syntax")]
use crate::syntax::ast::{
    Argument, ArrayElement, ArrowBody, Atom, AtomKind, ExprTree, Item, ItemKind, StatementShape,
    SuffixExpression, SuffixOp, SyntaxTree,
};

use super::{anchor, span_at};

/// The frame the body's first construction opens, or `None` when this slice cannot read one.
///
/// `None` is the answer for a struct without `build()`, for an empty body, for a body the
/// component reader cannot parse, and for a body whose first item is a control-flow statement
/// (see the module docs for what that leaves out).
///
/// With the `syntax` feature the reading is the **typed render** the emitter already holds
/// (`ComponentInfo::typed_render`, C4): the frame tree, its positions and its construct arguments
/// all come from the same source reading, so no widened text and no `column_shift` is involved.
/// A component the render has no reading for (only a file the grammar refused) keeps the masked
/// reading below, and the fallback is counted ([`take_frame_fallbacks`]) so a gate can see it.
pub(super) fn frame_of(info: &ComponentInfo, source: &str) -> Option<aim::Frame> {
    #[cfg(feature = "syntax")]
    {
        if let Some(render) = &info.typed_render {
            return frame_of_typed(info, source, render);
        }
        if info.build_body.is_some() {
            FRAME_FALLBACKS.with(|slot| slot.set(slot.get() + 1));
        }
    }
    frame_of_text(info, source)
}

// `build()` bodies the typed render had no reading for while `syntax` builds read frames.
#[cfg(feature = "syntax")]
thread_local! {
    static FRAME_FALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Take (and reset) this thread's count of bodies the frame reader fell back for. Test-only:
/// the gates read it, the product path has no reader for a refusal count yet.
#[cfg(all(feature = "syntax", test))]
pub(super) fn take_frame_fallbacks() -> usize {
    FRAME_FALLBACKS.with(|slot| slot.replace(0))
}

/// The frame tree off the typed render: the render's items name the components and carry the
/// **source** positions, and the whole file's typed tree — the grammar the render was read with —
/// answers the construct arguments.
///
/// The body is read here off the whole **file**, not off the `build()` text alone: a body's bytes
/// (`Column() { … }`) are an ArkTS builder statement only inside a component, so a fragment parse
/// would see `Column()` followed by a block statement, not a construction with children. Every
/// position is the file's, and so is every span inside `construct_params` (the masked reading's
/// spans are offsets into the body it was handed).
#[cfg(feature = "syntax")]
fn frame_of_typed(
    info: &ComponentInfo,
    source: &str,
    render: &crate::build::stage::utils::TypedRender,
) -> Option<aim::Frame> {
    let node = render.items.iter().find_map(|item| match item {
        UiItem::Node(node) => Some(node),
        _ => None,
    })?;
    let tree = SyntaxTree::parse(source).ok()?;
    // A file the grammar had to recover has no semantic reading (`TYPED-AST-DESIGN` §2.4):
    // refusing it is what the masked reading's `oxc` error check does.
    if !tree.errors().is_empty() {
        return None;
    }
    let input = TypedInput::new(&tree);
    let mut calls: Vec<((usize, usize), Vec<aim::Expression>)> = Vec::new();
    for entry in crate::syntax::query::decl::Declarations::of(&tree).entries() {
        let offset = entry
            .decorators()
            .next()
            .map_or_else(|| entry.item().start(), |decorator| decorator.start());
        if offset != info.declaration_offset {
            continue;
        }
        for member in entry.members() {
            if member.name().as_deref() != Some("build") {
                continue;
            }
            let Some(body) = member.block_body() else {
                continue;
            };
            // `body = source`, `start_line = 1`: `position_of` then answers the file's own
            // one-based line and column. The typed path publishes no column shifts
            // (`typed_file::read` sets the table empty), so nothing is taken off.
            for item in body.items() {
                walk_statement(&input, source, 1, &item, &mut calls);
            }
        }
    }
    let construct_params = calls
        .iter()
        .find(|(position, _)| *position == (node.line, node.col))
        .map(|(_, arguments)| arguments.clone())
        .unwrap_or_default();
    let span = name_span(source, info, node.line, node.col, &node.component);
    Some(aim::Frame {
        view_class: node.component.clone(),
        construct_params,
        page: crate::build::ets_compile::source_page(),
        line: node.line as u32,
        column: node.col as u32,
        param_generator: Some(aim::ParamGenerator {
            params: Vec::new(),
            body: None,
            span,
        }),
        children: node
            .children
            .iter()
            .filter_map(|item| match item {
                UiItem::Node(child) => Some(frame_of_node(child, source, &calls, info)),
                _ => None,
            })
            .collect(),
        span,
    })
}

/// The frame tree off the masked body: the `oxc`-read text `ComponentInfo::build_body` carries
/// (the widened, builder-bound form), which is the default build's production reading and the
/// oracle this module's gates hold the typed one against.
fn frame_of_text(info: &ComponentInfo, source: &str) -> Option<aim::Frame> {
    let body = info.build_body.as_deref()?;
    // The body the way `source_positions` (`stage/utils.rs:296`) reads it: a struct `@Builder`
    // call is bound before the walker sees it, so one statement shape does not appear as two.
    let (prepared, _builders) = crate::build::stage::utils::prepare_build_body(body, info);
    let types = crate::build::stage::utils::collect_array_types(info);
    // The body's first frame. `parse_build_at` is the one reader that knows what a build body
    // is: it names the component through the attribute chain (`component_chain`, `:494`), gives
    // the position the reference writes, and tells a frame from a loop or an `if`.
    let items =
        crate::build::ets_compile::parse_build_at(&prepared, &types, info.build_body_line).ok()?;
    let node = items.iter().find_map(|item| match item {
        UiItem::Node(node) => Some(node),
        _ => None,
    })?;

    // The body is parsed **once**, here, and both readings below share that parse: the frame's
    // own arguments and the child frames' arguments are two lookups into one reading of the
    // body. The typed tree is the base under `syntax` (the `.ets` path's own parser); with the
    // feature off the masked text still goes to `oxc`.
    let construct_params;
    let calls;
    #[cfg(feature = "syntax")]
    {
        let tree = SyntaxTree::parse(&prepared).ok()?;
        // A body the grammar had to recover has no semantic reading (`TYPED-AST-DESIGN` §2.4):
        // refusing it is what today's `oxc` error check does.
        if !tree.errors().is_empty() {
            return None;
        }
        construct_params = construction_arguments_typed(
            &tree,
            &prepared,
            node.line,
            node.col,
            info.build_body_line,
        );
        calls = all_construction_arguments_typed(&tree, &prepared, info.build_body_line);
    }
    #[cfg(not(feature = "syntax"))]
    {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &prepared, SourceType::ts()).parse();
        if parsed.panicked || !parsed.errors.is_empty() {
            return None;
        }
        // The walker reads the frame's identity but drops its argument nodes; the expressions are
        // what `construct_params` needs, so the same text is parsed again and the construction is
        // found by the position the walker reported.
        let context = LowerCtx::new(&prepared);
        construct_params = construction_arguments(
            &parsed.program,
            &prepared,
            node.line,
            node.col,
            info.build_body_line,
        )
        .iter()
        .map(|argument| lower_expression(&context, argument))
        .collect();
        calls =
            all_construction_arguments(&parsed.program, &prepared, info.build_body_line, &context);
    }

    let span = name_span(source, info, node.line, node.col, &node.component);
    Some(aim::Frame {
        view_class: node.component.clone(),
        construct_params,
        // `crate::build::ets_compile::source_page().unwrap_or_default()` in the reference: the
        // frame records the page path only when a compile is running.
        page: crate::build::ets_compile::source_page(),
        line: node.line as u32,
        column: node.col as u32,
        // `let paramsLambda = () => { … }` takes no parameters. Its body restates the params
        // through the members' accessors; see the module docs for why it is not read yet.
        param_generator: Some(aim::ParamGenerator {
            params: Vec::new(),
            body: None,
            span,
        }),
        // The child block's frames, in source order. `if` / ForEach / Repeat and attribute
        // chains are not frames of their own, so they are skipped here rather than flattened
        // into something that prints as a component.
        children: node
            .children
            .iter()
            .filter_map(|item| match item {
                UiItem::Node(child) => Some(frame_of_node(child, &prepared, &calls, info)),
                _ => None,
            })
            .collect(),
        span,
    })
}

/// The call that constructs the component: the innermost call of an attribute chain.
///
/// `Column()` is already it; `Column().width('100%')` reaches it through the chain's member
/// calls, which is the walk `component_chain` (`process_component_build.rs:494`) makes to name
/// the component. A namespace construction (`Names.Card()`) keeps its qualified callee here and
/// is the call itself.
#[cfg(any(not(feature = "syntax"), test))]
fn construction_call<'a, 'b>(
    expression: &'b ox::Expression<'a>,
) -> Option<&'b ox::CallExpression<'a>> {
    let ox::Expression::CallExpression(call) = expression else {
        return None;
    };
    let mut current = call;
    loop {
        let object = match &current.callee {
            ox::Expression::StaticMemberExpression(member) => &member.object,
            ox::Expression::ComputedMemberExpression(member) => &member.object,
            _ => return Some(current),
        };
        match object {
            ox::Expression::CallExpression(inner) => current = inner,
            _ => return Some(current),
        }
    }
}

/// The frame's construct arguments: the construction's arguments, without the child-block
/// callback or a spread (neither is an `aim::Expression` slot in `Frame::construct_params`).
///
/// The arguments are found by the position the walker reported for the frame, so a body whose
/// statements the walker classified differently (a loop, an `if`) yields none rather than the
/// wrong ones.
#[cfg(any(not(feature = "syntax"), test))]
fn construction_arguments<'a>(
    program: &'a ox::Program<'a>,
    body: &'a str,
    line: usize,
    column: usize,
    start_line: usize,
) -> Vec<&'a ox::Expression<'a>> {
    for statement in &program.body {
        let ox::Statement::ExpressionStatement(statement) = statement else {
            continue;
        };
        let Some(call) = construction_call(&statement.expression) else {
            continue;
        };
        if position_of(body, call.span.start as usize, start_line) != (line, column) {
            continue;
        }
        let count = call.arguments.len();
        return call
            .arguments
            .iter()
            .enumerate()
            .filter_map(|(index, argument)| {
                // The trailing arrow is the child block `ets::children::rewrite_builders`
                // wrapped into the argument list (`ets/children.rs:231`); it is the frame's
                // children, not a construct parameter — `create_arguments`
                // (`process_component_build.rs:555`) drops the same one.
                if index + 1 == count
                    && matches!(argument, ox::Argument::ArrowFunctionExpression(_))
                {
                    return None;
                }
                // A spread has no `Expression` slot in `Frame::construct_params` either
                // (`aim::NewExpression` records the same limit, `frontend/expression.rs:361`).
                argument.as_expression()
            })
            .collect();
    }
    Vec::new()
}

/// `(line, column)`, one-based, of a byte offset in `body` — in the *file's* coordinates.
///
/// This is the arithmetic `position_of` (`process_component_build.rs:945`) applies to a
/// component's own span, `column_shift` included: the child-block rewrite lengthens a line, and
/// the shift is what takes that length back off the column.
fn position_of(body: &str, offset: usize, start_line: usize) -> (usize, usize) {
    let offset = offset.min(body.len());
    let line = start_line + body[..offset].matches('\n').count();
    let column = offset - body[..offset].rfind('\n').map_or(0, |at| at + 1) + 1;
    (
        line,
        column.saturating_sub(crate::build::ets_compile::column_shift(line, column)),
    )
}

/// The frame's span: the component name where the file spells it.
///
/// The name is anchored rather than trusted outright, for the reason `component_of` anchors a
/// declaration: the position the body reader reports can be a byte or two off the file's own
/// text. `build_offset` is the fallback hint when the reported line cannot be located at all.
fn name_span(
    source: &str,
    info: &ComponentInfo,
    line: usize,
    column: usize,
    name: &str,
) -> aim::AimSpan {
    let head = name.split('.').next().unwrap_or(name);
    let hint = offset_at(source, line, column).unwrap_or(info.build_offset);
    span_at(anchor(source, hint, head), name.len())
}

/// The byte offset of a one-based `(line, column)` in `text`, when both are in range.
fn offset_at(text: &str, line: usize, column: usize) -> Option<usize> {
    if line == 0 || column == 0 {
        return None;
    }
    let mut start = 0usize;
    for _ in 1..line {
        start += text.get(start..)?.find('\n')? + 1;
    }
    let offset = start + column - 1;
    (offset <= text.len()).then_some(offset)
}

/// One node and its children, so the recursion has the same shape at every depth.
///
/// The arguments come from the reading of the body `frame_of` already made, looked up by the
/// **position** the walker reported: a child frame's arguments are not the first construction in
/// the body, so `construction_arguments` (which stops at the first match) would return the
/// parent's. An earlier version re-parsed the body once per node; the parent's parse had already
/// succeeded on the same text, so the second parse could not fail and this is the same answer
/// without the repetition.
fn frame_of_node(
    node: &crate::build::stage::process_component_build::UiNode,
    prepared: &str,
    calls: &[((usize, usize), Vec<aim::Expression>)],
    info: &ComponentInfo,
) -> aim::Frame {
    let construct_params = calls
        .iter()
        .find(|(position, _)| *position == (node.line, node.col))
        .map(|(_, arguments)| arguments.clone())
        .unwrap_or_default();
    let span = name_span(prepared, info, node.line, node.col, &node.component);
    aim::Frame {
        view_class: node.component.clone(),
        construct_params,
        page: crate::build::ets_compile::source_page(),
        line: node.line as u32,
        column: node.col as u32,
        param_generator: Some(aim::ParamGenerator {
            params: Vec::new(),
            body: None,
            span,
        }),
        children: node
            .children
            .iter()
            .filter_map(|item| match item {
                UiItem::Node(child) => Some(frame_of_node(child, prepared, calls, info)),
                _ => None,
            })
            .collect(),
        span,
    }
}

/// Every construction call in `body`, in source order, as `(line, column, arguments)`.
///
/// A child frame's position is reported by the build walker relative to the body it read, and
/// the same body is parsed once here, so the arguments are collected in one pass and looked up
/// by position instead of re-parsing per frame. Positions come from `position_of`, the same
/// reading `construction_arguments` uses.
///
/// This is the `oxc` reading: production with the `syntax` feature off, and the oracle the
/// typed reading is held against with it on.
#[cfg(any(not(feature = "syntax"), test))]
fn all_construction_arguments(
    program: &ox::Program<'_>,
    body: &str,
    start_line: usize,
    context: &LowerCtx<'_>,
) -> Vec<((usize, usize), Vec<aim::Expression>)> {
    // Every call, at every depth: a child frame sits inside the arrow function
    // `rewrite_builders` wrapped its block in, so walking only `program.body` would see the
    // parent and nothing else (measured: `Text.create()` printed empty for
    // `Column() { Text('x') }`).
    struct Calls<'ast, 'b> {
        body: &'b str,
        start_line: usize,
        context: &'b LowerCtx<'ast>,
        out: &'b mut Vec<((usize, usize), Vec<aim::Expression>)>,
    }
    impl<'ast, 'b> oxc_ast_visit::Visit<'ast> for Calls<'ast, 'b> {
        fn visit_call_expression(&mut self, call: &ox::CallExpression<'ast>) {
            // `&LowerCtx` is a thin reference, so copying it out keeps `self` free for `out`.
            let context = self.context;
            let name = match &call.callee {
                ox::Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                _ => None,
            };
            // A construction is a call on a bare name; `.width(…)` has a member callee and is
            // an attribute, not a frame.
            if name.is_some() {
                let position = position_of(self.body, call.span.start as usize, self.start_line);
                // `rewrite_builders` appends the child block as a trailing arrow argument, so
                // that one is the frame's children rather than a construct parameter. The
                // check is on the argument's own shape: an earlier version dropped the last
                // argument unconditionally and therefore erased `Text('x')`'s only parameter
                // (measured: every child frame printed `create()` with no arguments).
                let last_is_block = call.arguments.last().is_some_and(|argument| {
                    matches!(argument, ox::Argument::ArrowFunctionExpression(_))
                });
                let count = call.arguments.len();
                let arguments = call
                    .arguments
                    .iter()
                    .enumerate()
                    .filter_map(|(index, argument)| {
                        if last_is_block && index + 1 == count {
                            return None;
                        }
                        match argument {
                            ox::Argument::SpreadElement(_) => None,
                            _ => Some(argument.to_expression()),
                        }
                    })
                    .map(|argument| lower_expression(context, argument))
                    .collect();
                self.out.push((position, arguments));
            }
            oxc_ast_visit::walk::walk_call_expression(self, call);
        }
    }
    let mut out = Vec::new();
    let mut calls = Calls {
        body,
        start_line,
        context,
        out: &mut out,
    };
    oxc_ast_visit::Visit::visit_program(&mut calls, program);
    out
}

// ---------------------------------------------------------------------------
// The body's construction calls, read off the typed tree (`syntax` feature)
// ---------------------------------------------------------------------------
//
// This is the second half of P4: the `impl oxc_ast_visit::Visit` walker that used to answer
// "every construction call in this body" is replaced by a walk of the facade's expression
// trees, and each argument is lowered by the **shared** lowering
// (`super::frontend::lower_expression`) instead of `aim::frontend::expression`.
//
// The `oxc` walker is still compiled — as production when the feature is off, and as the
// oracle `tests::the_typed_walk_reads_the_calls_the_visit_one_reads` holds this reading
// against when it is on — because `src/syntax` only exists under the feature (P7 removes it).

/// Every construction call in `body`, in source order, as `(line, column, arguments)`.
///
/// One entry per call whose **callee is a bare name**, at every depth: the child-block rewrite
/// leaves each frame's construction as an argument or a statement of another one, so a reading
/// of the top-level statements alone would see the parent and nothing else. The typed tree says
/// where the statements are (`SyntaxTree::statement_items`, nested ones included) and what each
/// statement's expressions contain; positions come from `position_of`, the same reading
/// `construction_arguments_typed` uses.
#[cfg(feature = "syntax")]
fn all_construction_arguments_typed(
    tree: &SyntaxTree,
    body: &str,
    start_line: usize,
) -> Vec<((usize, usize), Vec<aim::Expression>)> {
    let input = TypedInput::new(tree);
    let mut calls: Vec<((usize, usize), Vec<aim::Expression>)> = Vec::new();
    for item in tree.body() {
        walk_statement(&input, body, start_line, &item, &mut calls);
    }
    calls
}

/// The frame's construct arguments: the construction's arguments, without the child-block
/// callback or a spread (neither is an `aim::Expression` slot in `Frame::construct_params`).
///
/// The construction is found by the position the walker reported, so a body whose statements the
/// walker classified differently (a loop, an `if`) yields none rather than the wrong ones. The
/// call is the **innermost** one of the attribute chain, which is the same call
/// `construction_call` reads: `Column()` in `Column().width('100%')`.
#[cfg(feature = "syntax")]
fn construction_arguments_typed(
    tree: &SyntaxTree,
    body: &str,
    line: usize,
    column: usize,
    start_line: usize,
) -> Vec<aim::Expression> {
    let input = TypedInput::new(tree);
    for item in tree.body() {
        let Some(StatementShape::Expression(statement)) = item.statement_shape() else {
            continue;
        };
        let Some(expression) = statement.expression() else {
            continue;
        };
        let expression_tree = expression.tree();
        let Some(call) = first_call(&expression_tree) else {
            continue;
        };
        if position_of(body, call.base().span().0, start_line) != (line, column) {
            continue;
        }
        return call_arguments(&input, body, call);
    }
    Vec::new()
}

/// The innermost call of an attribute chain: `Column()` in `Column().width('100%')`.
///
/// The chain nests left-recursively (`Suffix(Suffix(Atom, …), …)`), so "innermost" is the first
/// `Call` met walking the bases down.
#[cfg(feature = "syntax")]
fn first_call(tree: &ExprTree) -> Option<&SuffixExpression> {
    let ExprTree::Suffix(suffix) = tree else {
        return None;
    };
    if suffix.operator() != SuffixOp::Call {
        return first_call(suffix.base());
    }
    first_call(suffix.base()).or(Some(suffix))
}

/// Walk one statement's expressions the order the `oxc` visitor walks them, so the two readings
/// produce the same list in the same order.
///
/// The order is the visitor's, not document order: a call is registered before its own arguments
/// are walked, and a block body's statements are walked where the visitor reaches the block — so
/// for `Column(() => { Text('x') }).gesture(G())` the list is `Column`, `Text`, `G`, which is
/// neither document order nor "one statement at a time".
#[cfg(feature = "syntax")]
fn walk_statement(
    input: &TypedInput<'_>,
    body: &str,
    start_line: usize,
    item: &Item,
    calls: &mut Vec<((usize, usize), Vec<aim::Expression>)>,
) {
    match item.kind() {
        ItemKind::LexicalDeclaration
        | ItemKind::VariableDeclaration
        | ItemKind::UsingDeclaration => {
            for declarator in item.declarators() {
                if let Some(initializer) = declarator.initializer() {
                    walk_expression(input, body, start_line, &initializer.tree(), calls);
                }
            }
            return;
        }
        // A function declaration's body is a block of statements, and the `oxc` visitor reads
        // them as part of the declaration.
        ItemKind::Function | ItemKind::ArktsFunction => {
            walk_block(input, body, start_line, item.block_body(), calls);
            return;
        }
        _ => {}
    }
    let Some(shape) = item.statement_shape() else {
        return;
    };
    match shape {
        StatementShape::Expression(statement) => {
            if let Some(expression) = statement.expression() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
        }
        StatementShape::Return(statement) => {
            if let Some(expression) = statement.argument() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
        }
        StatementShape::Throw(statement) => {
            if let Some(expression) = statement.argument() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
        }
        StatementShape::If(statement) => {
            if let Some(expression) = statement.test() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            if let Some(consequent) = statement.consequent() {
                walk_statement(input, body, start_line, &consequent, calls);
            }
            if let Some(alternate) = statement.alternate() {
                walk_statement(input, body, start_line, &alternate, calls);
            }
        }
        StatementShape::While(statement) => {
            if let Some(expression) = statement.test() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            if let Some(inner) = statement.body() {
                walk_statement(input, body, start_line, &inner, calls);
            }
        }
        StatementShape::DoWhile(statement) => {
            if let Some(inner) = statement.body() {
                walk_statement(input, body, start_line, &inner, calls);
            }
            if let Some(expression) = statement.test() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
        }
        StatementShape::For(statement) => {
            match statement.init() {
                Some(crate::syntax::ast::ForInit::Expression(expression)) => {
                    walk_expression(input, body, start_line, &expression.tree(), calls);
                }
                // `for (let i = 0; …)`: the clause is a whole declaration, and its initialisers
                // are expressions like any other.
                Some(crate::syntax::ast::ForInit::Declaration(declaration)) => {
                    walk_statement(input, body, start_line, &declaration, calls);
                }
                None => {}
            }
            if let Some(expression) = statement.test() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            if let Some(expression) = statement.update() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            if let Some(inner) = statement.body() {
                walk_statement(input, body, start_line, &inner, calls);
            }
        }
        StatementShape::ForIn(statement) => {
            if let Some(expression) = statement.iterable() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            if let Some(inner) = statement.body() {
                walk_statement(input, body, start_line, &inner, calls);
            }
        }
        StatementShape::Switch(statement) => {
            if let Some(expression) = statement.discriminant() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            for clause in statement.clauses() {
                if let Some(expression) = clause.test() {
                    walk_expression(input, body, start_line, &expression.tree(), calls);
                }
                for inner in clause.statements() {
                    walk_statement(input, body, start_line, &inner, calls);
                }
            }
        }
        StatementShape::Try(statement) => {
            if let Some(block) = statement.block() {
                walk_statement(input, body, start_line, &block, calls);
            }
            if let Some(handler) = statement.handler() {
                if let Some(block) = handler.body() {
                    walk_statement(input, body, start_line, &block, calls);
                }
            }
            if let Some(finalizer) = statement.finalizer() {
                walk_statement(input, body, start_line, &finalizer, calls);
            }
        }
        StatementShape::Labeled(statement) => {
            if let Some(inner) = statement.body() {
                walk_statement(input, body, start_line, &inner, calls);
            }
        }
        StatementShape::With(statement) => {
            if let Some(expression) = statement.object() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            if let Some(inner) = statement.body() {
                walk_statement(input, body, start_line, &inner, calls);
            }
        }
        StatementShape::Block(block) => {
            for inner in block.items() {
                walk_statement(input, body, start_line, &inner, calls);
            }
        }
        // A child construction **with a block** (`Column() { … }`) is a `builder_statement` in
        // the source grammar; the child-block rewrite turns it into a call with a trailing arrow
        // before the prepared text and the masked reading ever see it, so this arm is reached
        // only when the body is the source text ([`frame_of_typed`]).
        StatementShape::Builder(statement) => {
            if statement.name().is_none() {
                return;
            }
            let (start, _) = statement.span();
            let position = position_of(body, start, start_line);
            let mut lowered = Vec::new();
            for expression in statement.arguments() {
                // A construction written as an argument of another one is a call like any other,
                // so its own arguments are walked too.
                walk_expression(input, body, start_line, &expression.tree(), calls);
                if let Some(expression_in) = input.expression(expression) {
                    if let Some(lowered_expression) =
                        super::frontend::lower_expression(input, body, expression_in)
                    {
                        lowered.push(lowered_expression);
                    }
                }
            }
            calls.push((position, lowered));
            // The chain around the block (`.width(…)`, `.reuseId(…)`) is an attribute, not a
            // construction, so only the block's statements are walked.
            if let Some(block) = statement.block() {
                for inner in block.statements() {
                    walk_statement(input, body, start_line, &inner, calls);
                }
            }
        }
        // `if`-less shapes carry no expression of their own; `Builder` / `ExtendAttribute` do
        // not appear in a `prepared` body (the child-block rewrite removed the block form), and
        // a recovered region has no reading at all.
        _ => {}
    }
}

/// Walk a block body's statements, when the block is there.
#[cfg(feature = "syntax")]
fn walk_block(
    input: &TypedInput<'_>,
    body: &str,
    start_line: usize,
    block: Option<crate::syntax::ast::BlockStatement>,
    calls: &mut Vec<((usize, usize), Vec<aim::Expression>)>,
) {
    if let Some(block) = block {
        for inner in block.items() {
            walk_statement(input, body, start_line, &inner, calls);
        }
    }
}

/// Register every construction call inside one expression, and recurse into its operands.
#[cfg(feature = "syntax")]
fn walk_expression(
    input: &TypedInput<'_>,
    body: &str,
    start_line: usize,
    tree: &ExprTree,
    calls: &mut Vec<((usize, usize), Vec<aim::Expression>)>,
) {
    match tree {
        ExprTree::Atom(_) => {
            if let Some(atom) = tree.atom() {
                walk_atom(input, body, start_line, &atom, calls);
            }
        }
        ExprTree::Prefix(prefix) => {
            walk_expression(input, body, start_line, prefix.operand(), calls);
        }
        ExprTree::Suffix(suffix) => {
            // Registered before the base is walked, so the list is in the order the `oxc`
            // walker produces (the outer call first, its callee chain after it).
            if suffix.operator() == SuffixOp::Call && bare_callee(suffix.base()).is_some() {
                calls.push((
                    position_of(body, suffix.base().span().0, start_line),
                    call_arguments(input, body, suffix),
                ));
            }
            walk_expression(input, body, start_line, suffix.base(), calls);
            for argument in suffix.call_arguments() {
                walk_expression(input, body, start_line, &argument.tree(), calls);
            }
        }
        ExprTree::Binary(binary) => {
            walk_expression(input, body, start_line, binary.left(), calls);
            walk_expression(input, body, start_line, binary.right(), calls);
        }
        ExprTree::Assign(assignment) => {
            walk_expression(input, body, start_line, assignment.left(), calls);
            walk_expression(input, body, start_line, assignment.right(), calls);
        }
        ExprTree::Cast(cast) => {
            walk_expression(input, body, start_line, cast.operand(), calls);
        }
        ExprTree::Ternary(ternary) => {
            walk_expression(input, body, start_line, ternary.condition(), calls);
            walk_expression(input, body, start_line, ternary.consequence(), calls);
            walk_expression(input, body, start_line, ternary.alternative(), calls);
        }
    }
}

/// The expressions an atom's own payload holds: an array's elements, an object's values, an
/// arrow's expression body, a `new`'s arguments, a parenthesised expression, a template's holes.
#[cfg(feature = "syntax")]
fn walk_atom(
    input: &TypedInput<'_>,
    body: &str,
    start_line: usize,
    atom: &Atom,
    calls: &mut Vec<((usize, usize), Vec<aim::Expression>)>,
) {
    match atom.kind() {
        Some(AtomKind::Array) => {
            for element in atom.array_elements() {
                match element {
                    ArrayElement::Expression(expression) => {
                        walk_expression(input, body, start_line, &expression.tree(), calls);
                    }
                    ArrayElement::Spread(spread) => {
                        if let Some(expression) = spread.argument() {
                            walk_expression(input, body, start_line, &expression.tree(), calls);
                        }
                    }
                    ArrayElement::Elision(_) => {}
                }
            }
        }
        Some(AtomKind::Object) => {
            for entry in atom.object_entries() {
                if let Some(value) = entry.value() {
                    walk_expression(input, body, start_line, &value.tree(), calls);
                }
                if let Some(parts) = entry.function_parts() {
                    walk_block(input, body, start_line, parts.body(), calls);
                }
            }
        }
        Some(AtomKind::ArrowFunction) => {
            if let Some(parts) = atom.arrow_parts() {
                match parts.body() {
                    Some(ArrowBody::Expression(expression)) => {
                        walk_expression(input, body, start_line, &expression.tree(), calls);
                    }
                    Some(ArrowBody::Block(block)) => {
                        for inner in block.items() {
                            walk_statement(input, body, start_line, &inner, calls);
                        }
                    }
                    None => {}
                }
            }
        }
        // `function () { … }` in expression position: the same body rule.
        Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
            if let Some(parts) = atom.function_parts() {
                walk_block(input, body, start_line, parts.body(), calls);
            }
        }
        Some(AtomKind::New) => {
            if let Some(parts) = atom.new_parts() {
                for argument in parts.arguments() {
                    if let Argument::Expression(expression) = argument {
                        walk_expression(input, body, start_line, &expression.tree(), calls);
                    }
                }
            }
        }
        Some(AtomKind::Parenthesized) => {
            if let Some(expression) = atom.parenthesized() {
                walk_expression(input, body, start_line, &expression.tree(), calls);
            }
            // `(a, b)` is a `SEQUENCE_EXPRESSION` under the same atom kind.
            if let Some(sequence) = atom.parenthesized_sequence() {
                if let Some(expressions) = sequence.expressions() {
                    for expression in expressions {
                        walk_expression(input, body, start_line, &expression.tree(), calls);
                    }
                }
            }
        }
        _ => {}
    }
    // A template's holes are expressions: `${this.label()}` holds a call like any other.
    if let Some(template) = atom.template_literal() {
        for hole in template.substitutions() {
            walk_expression(input, body, start_line, &hole.tree(), calls);
        }
    }
}

/// The callee's name when the call is on a **bare name** — `Column(…)` and not
/// `Text(…).width(…)`'s member half, `this.foo(…)` or `(f)(…)`.
#[cfg(feature = "syntax")]
fn bare_callee(tree: &ExprTree) -> Option<String> {
    let ExprTree::Atom(_) = tree else {
        return None;
    };
    let atom = tree.atom()?;
    if atom.is_parenthesized() {
        return None;
    }
    atom.identifier()
}

/// The written arguments of one call, as `aim::Expression`s: the trailing child-block arrow and
/// every spread dropped, the rest lowered by the shared lowering.
#[cfg(feature = "syntax")]
fn call_arguments(
    input: &TypedInput<'_>,
    body: &str,
    call: &SuffixExpression,
) -> Vec<aim::Expression> {
    let written = call.arguments();
    let count = written.len();
    let mut out = Vec::new();
    for (index, argument) in written.into_iter().enumerate() {
        // The trailing arrow is the child block `ets::children::rewrite_builders` wrapped into
        // the argument list (`ets/children.rs:231`); it is the frame's children, not a construct
        // parameter — `create_arguments` (`process_component_build.rs:555`) drops the same one.
        if index + 1 == count && is_arrow(&argument) {
            continue;
        }
        // A spread has no `Expression` slot in `Frame::construct_params` either
        // (`aim::NewExpression` records the same limit, `frontend/expression.rs:361`).
        let Argument::Expression(expression) = argument else {
            continue;
        };
        // Through the trait, then the shared builder: the same two calls
        // `frontend::lower_statement` makes for an operand of a statement, so a construct
        // parameter cannot be built by different code from a statement's expression.
        let Some(expression) = input.expression(expression) else {
            continue;
        };
        if let Some(lowered) = super::frontend::lower_expression(input, body, expression) {
            out.push(lowered);
        }
    }
    out
}

/// Is this written argument an arrow function — i.e. the child-block callback?
#[cfg(feature = "syntax")]
fn is_arrow(argument: &Argument) -> bool {
    match argument {
        Argument::Expression(expression) => expression
            .tree()
            .atom()
            .is_some_and(|atom| atom.kind() == Some(AtomKind::ArrowFunction)),
        Argument::Spread(_) => false,
    }
}

/// **P4 batch 6 — `value_used_names` on the typed tree.**
///
/// `process_import::value_used_names` walks the `oxc` program: an identifier reference is a
/// value use, except inside a type (an annotation, a type argument, an interface body, a type
/// alias), in an `implements` clause, as a class member's property name, or as a bare object
/// literal key. The typed tree answers the same set here, so the whole-file reader no longer
/// needs an `oxc` parse to decide which import bindings stay value imports.
///
/// Interface heritage is the one place oxc walks a *type* position as a value
/// (`walk_ts_interface_heritage`), so `interface I extends rpc.Parcelable` keeps `rpc`; this
/// reads the first name of each heritage clause, the same name oxc's `StaticMemberExpression`
/// object answers. A decorator's name is a reference on the oxc side unless the masking pass
/// blanked it, so the five decorators the pass removes are skipped here and every other one is
/// counted.
#[cfg(feature = "syntax")]
pub(crate) fn value_used_names_typed(
    tree: &crate::syntax::ast::SyntaxTree,
) -> std::collections::HashSet<String> {
    use crate::syntax::generated::{SyntaxKind as K, SyntaxNode};

    fn is_name(kind: K) -> bool {
        matches!(kind, K::IDENTIFIER | K::TYPE_IDENTIFIER | K::UNDEFINED)
    }

    fn is_name_holder(kind: K) -> bool {
        matches!(
            kind,
            K::_TYPE_IDENTIFIER
                | K::_IDENTIFIER
                | K::_MODULE
                | K::NESTED_TYPE_IDENTIFIER
                | K::NESTED_IDENTIFIER
        )
    }

    /// The name a declaration node writes, by its token's byte start.
    fn name_token_start(node: &SyntaxNode) -> Option<usize> {
        for child in node.children_with_tokens() {
            match child {
                rowan::NodeOrToken::Token(token) => {
                    if is_name(token.kind()) {
                        return Some(u32::from(token.text_range().start()) as usize);
                    }
                }
                rowan::NodeOrToken::Node(inner) => {
                    if is_name_holder(inner.kind()) {
                        if let Some(start) = name_token_start(&inner) {
                            return Some(start);
                        }
                    }
                }
            }
        }
        None
    }

    fn is_declaration(kind: K) -> bool {
        matches!(
            kind,
            K::FUNCTION_DECLARATION
                | K::GENERATOR_FUNCTION_DECLARATION
                | K::ARKTS_FUNCTION_DECLARATION
                | K::CLASS_DECLARATION
                | K::ABSTRACT_CLASS_DECLARATION
                | K::STRUCT_DECLARATION
                | K::COMPONENT_DECLARATION
                | K::CLASS
                | K::ENUM_DECLARATION
                | K::METHOD_DEFINITION
                | K::METHOD_SIGNATURE
                | K::ABSTRACT_METHOD_SIGNATURE
                | K::PROPERTY_SIGNATURE
                | K::FIELD_DEFINITION
                | K::PUBLIC_FIELD_DEFINITION
                | K::INTERNAL_MODULE
                | K::MODULE
        )
    }

    struct Finder {
        names: std::collections::HashSet<String>,
        skip: std::collections::HashSet<usize>,
        /// Token starts whose previous code token is a `.`: a property name, not a reference.
        property: std::collections::HashSet<usize>,
    }

    impl Finder {
        fn token(&mut self, token: &crate::syntax::generated::SyntaxToken) {
            if !is_name(token.kind()) {
                return;
            }
            let start = u32::from(token.text_range().start()) as usize;
            if self.skip.contains(&start) || self.property.contains(&start) {
                return;
            }
            let text = token.text().to_owned();
            self.names.insert(text);
        }

        /// The first name inside a heritage clause's type, skipping type arguments.
        fn first_type_name(&mut self, node: &SyntaxNode) {
            for child in node.children_with_tokens() {
                match child {
                    rowan::NodeOrToken::Token(token) => {
                        if is_name(token.kind()) {
                            self.token(&token);
                            return;
                        }
                    }
                    rowan::NodeOrToken::Node(inner) => {
                        if inner.kind() == K::TYPE_ARGUMENTS {
                            continue;
                        }
                        let before = self.names.len();
                        self.first_type_name(&inner);
                        if self.names.len() != before {
                            return;
                        }
                    }
                }
            }
        }

        /// Record every name token in a subtree as a **binding**, not a reference.
        fn skip_subtree(&mut self, node: &SyntaxNode) {
            for child in node.children_with_tokens() {
                match child {
                    rowan::NodeOrToken::Token(token) => {
                        if is_name(token.kind()) {
                            self.skip
                                .insert(u32::from(token.text_range().start()) as usize);
                        }
                    }
                    rowan::NodeOrToken::Node(inner) => self.skip_subtree(&inner),
                }
            }
        }

        fn heritage(&mut self, node: &SyntaxNode) {
            for child in node.children() {
                if child.kind() == K::TYPE {
                    self.first_type_name(&child);
                }
            }
        }

        fn visit(&mut self, node: &SyntaxNode) {
            let kind = node.kind();
            match kind {
                // A type is erased at run time; nothing inside it keeps a binding alive.
                K::TYPE
                | K::TYPE_ANNOTATION
                | K::TYPE_ARGUMENTS
                | K::TYPE_PARAMETERS
                | K::TYPE_PARAMETER
                | K::IMPLEMENTS_CLAUSE
                | K::TYPE_ALIAS_DECLARATION
                | K::IMPORT_STATEMENT
                | K::IMPORT_ALIAS => return,
                // The heritage clause names values; the body only names types.
                K::INTERFACE_DECLARATION => {
                    for child in node.children() {
                        if child.kind() == K::EXTENDS_TYPE_CLAUSE {
                            self.heritage(&child);
                        }
                    }
                    return;
                }
                // A member / object literal key is not a reference (`{x: y}` names no `x`).
                K::PROPERTY_IDENTIFIER => return,
                K::_PROPERTY_NAME => {
                    for child in node.children() {
                        if child.kind() == K::COMPUTED_PROPERTY_NAME {
                            self.visit(&child);
                        }
                    }
                    return;
                }
                // An export clause names no value; `export default expr` is an expression.
                K::EXPORT_STATEMENT => {
                    // `export class C extends B {}` wraps the declaration in a `DECLARATION`
                    // node; `export default expr` carries `_EXPRESSIONS`; an export clause
                    // (`export { x }`) names no value.
                    for child in node.children() {
                        if child.kind() == K::DECLARATION
                            || child.kind() == K::_EXPRESSIONS
                            || is_declaration(child.kind())
                        {
                            self.visit(&child);
                        }
                    }
                    return;
                }
                _ => {}
            }
            if is_declaration(kind) {
                if let Some(start) = name_token_start(node) {
                    self.skip.insert(start);
                }
            }
            // A declarator / parameter writes its binding **first**: a bare identifier token,
            // or a pattern node whose names are bindings. The type and the default value follow
            // and are walked.
            if matches!(
                kind,
                K::VARIABLE_DECLARATOR
                    | K::REQUIRED_PARAMETER
                    | K::OPTIONAL_PARAMETER
                    | K::REQUIRED_PARAMETER_ALIAS
                    | K::OPTIONAL_PARAMETER_ALIAS
                    | K::REST_PATTERN
            ) {
                let mut first = true;
                for child in node.children_with_tokens() {
                    if let rowan::NodeOrToken::Node(inner) = &child {
                        if inner.kind().is_trivia() {
                            continue;
                        }
                    }
                    if first {
                        first = false;
                        match child {
                            rowan::NodeOrToken::Token(token) => {
                                if is_name(token.kind()) {
                                    self.skip
                                        .insert(u32::from(token.text_range().start()) as usize);
                                }
                            }
                            rowan::NodeOrToken::Node(inner) => self.skip_subtree(&inner),
                        }
                        continue;
                    }
                    match child {
                        rowan::NodeOrToken::Token(token) => self.token(&token),
                        rowan::NodeOrToken::Node(inner) => self.visit(&inner),
                    }
                }
                return;
            }
            for child in node.children_with_tokens() {
                match child {
                    rowan::NodeOrToken::Token(token) => self.token(&token),
                    rowan::NodeOrToken::Node(inner) => self.visit(&inner),
                }
            }
        }
    }

    // The property-name test is positional: the token the grammar writes after a `.` is a name
    // in the member expression, not a reference.
    let full = tree.root_node().text().to_string();
    let tokens = crate::build::lex::tokenize(&full);
    let mut property: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for pair in tokens.windows(2) {
        if pair[0].kind == crate::build::lex::Kind::Punct
            && (pair[0].text == "." || pair[0].text == "?.")
        {
            property.insert(pair[1].start);
        }
    }
    let mut finder = Finder {
        names: std::collections::HashSet::new(),
        skip: std::collections::HashSet::new(),
        property,
    };
    finder.visit(tree.root_node());
    finder.names
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `ComponentInfo` of the first struct in `source`, read the way `lower_components`
    /// reads it — including the column shifts `position_of` takes back off.
    fn first_component(source: &str) -> ComponentInfo {
        // With the `syntax` feature the component carries the typed render the emitter reads
        // (C4), so these tests exercise the typed arm; the masked reader is the fallback.
        #[cfg(feature = "syntax")]
        let file = crate::build::lower::ets_component::read_component_file_typed(source)
            .or_else(|_| crate::build::lower::ets_component::read_component_file(source, &[]))
            .expect("read the component file");
        #[cfg(not(feature = "syntax"))]
        let file = crate::build::lower::ets_component::read_component_file(source, &[])
            .expect("read the component file");
        file.components.into_iter().next().expect("one component")
    }

    // -----------------------------------------------------------------------
    // P4 件 4: the typed walk against the `oxc` visit
    // -----------------------------------------------------------------------

    /// Every `.ets` under `fixtures/`, in path order.
    #[cfg(feature = "syntax")]
    fn ets_files() -> Vec<std::path::PathBuf> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                // `symlink_metadata`, not `is_dir()`: the latter follows a link, and
                // `fixtures/configuration-page/project` holds one that points at itself (a
                // following walk reports 2519 files for the same 1759).
                let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk(&path, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|extension| extension.to_str()) == Some("ets")
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            &mut out,
        );
        out.sort();
        out
    }

    /// Construct parameters that hold a `$$` two-way binding
    /// (`fixtures/configuration-page`, the `Refresh({refreshing: $$this.isRefreshing, builder:
    /// this.LoadingBuilder()})` call; `fixtures/ui-missing-build`, the `TextInput({ text:
    /// $$this.text })` call): the typed base reads the node, and the shared lowering lowers it
    /// into the same AIM node the `oxc` base builds for those bytes
    /// (`ExprIn::DollarBinding` → `aim::Expression::Identifier { name: "$$this" }`), so the count
    /// is **0** — every construct argument in the corpus now comes out of both readings alike.
    /// It was 4 until the shared vocabulary gained the variant; the arm below is kept as the
    /// pin, so a shape that starts being refused again fails this gate instead of shrinking the
    /// compared corpus silently.
    #[cfg(feature = "syntax")]
    const RECORDED_DOLLAR_BINDING_DROPS: usize = 0;

    /// The typed reading must answer what the `oxc` visit answers: the same constructions, at
    /// the same `(line, column)`, with the same arguments in the same order.
    ///
    /// The unit is one `build()` body, and the population is every `.ets` under `fixtures/`: the
    /// same text goes to both readings (`prepared`, the body `prepare_build_body` hands this
    /// pass), so a difference is a difference of **reading**, not of input.
    #[cfg(feature = "syntax")]
    #[test]
    fn the_typed_walk_reads_the_calls_the_visit_one_reads() {
        let mut files = 0usize;
        let mut bodies = 0usize;
        let mut compared_calls = 0usize;
        let mut compared_arguments = 0usize;
        let mut skipped_oxc = 0usize;
        let mut skipped_typed = 0usize;
        let mut dollar_binding_drops = 0usize;
        let mut dollar_sites: Vec<String> = Vec::new();
        let mut differences: Vec<String> = Vec::new();
        for path in ets_files() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            files += 1;
            let Ok(component_file) =
                crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            for info in &component_file.components {
                let Some(body) = info.build_body.as_deref() else {
                    continue;
                };
                let (prepared, _builders) =
                    crate::build::stage::utils::prepare_build_body(body, info);
                let allocator = Allocator::default();
                let parsed = Parser::new(&allocator, &prepared, SourceType::ts()).parse();
                if parsed.panicked || !parsed.errors.is_empty() {
                    skipped_oxc += 1;
                    continue;
                }
                let tree = match SyntaxTree::parse(&prepared) {
                    Ok(tree) if tree.errors().is_empty() => tree,
                    _ => {
                        skipped_typed += 1;
                        continue;
                    }
                };
                bodies += 1;
                let context = LowerCtx::new(&prepared);
                let oxc_calls = all_construction_arguments(
                    &parsed.program,
                    &prepared,
                    info.build_body_line,
                    &context,
                );
                let typed_calls =
                    all_construction_arguments_typed(&tree, &prepared, info.build_body_line);
                if oxc_calls.len() != typed_calls.len() {
                    differences.push(format!(
                        "{} {}: oxc {} call(s), typed {}",
                        path.display(),
                        info.name,
                        oxc_calls.len(),
                        typed_calls.len()
                    ));
                    continue;
                }
                for (index, ((oxc_position, oxc_arguments), (typed_position, typed_arguments))) in
                    oxc_calls.iter().zip(typed_calls.iter()).enumerate()
                {
                    compared_calls += 1;
                    if oxc_position != typed_position {
                        differences.push(format!(
                            "{} {} call {}: position {oxc_position:?} vs {typed_position:?}",
                            path.display(),
                            info.name,
                            index
                        ));
                        continue;
                    }
                    // The argument **text** came from the AIM printer, which is retired
                    // (`PR-BODY-DELETE.md`); the count is the reading that survives.
                    let left = oxc_arguments.len();
                    let right = typed_arguments.len();
                    compared_arguments += left.min(right);
                    // An argument that holds a `$$` two-way binding
                    // (`{ refreshing: $$this.isRefreshing }`) used to be refused here: the typed
                    // tree read it (`AtomKind::DollarBinding`) but the shared lowering had no
                    // `ExprIn` for it, so the whole argument list came out empty where
                    // `aim::frontend` built a node. The vocabulary now carries the variant, so
                    // this count must stay 0; the branch is kept as the pin rather than deleted,
                    // so a re-refusal is counted and fails loudly.
                    if right == 0 && left > 0 && prepared.contains("$$") {
                        dollar_binding_drops += 1;
                        dollar_sites.push(format!(
                            "{} {} at {oxc_position:?}",
                            path.display(),
                            info.name
                        ));
                        continue;
                    }
                    if left != right {
                        differences.push(format!(
                            "{} {} call {} at {oxc_position:?}: {left} argument(s) vs {right}",
                            path.display(),
                            info.name,
                            index
                        ));
                    }
                }
            }
        }
        println!(
            "TYPED-CALLS files={files} bodies={bodies} calls={compared_calls} \
arguments={compared_arguments} skipped_oxc={skipped_oxc} skipped_typed={skipped_typed} \
dollar-binding-drops={dollar_binding_drops} differences={}",
            differences.len()
        );
        for site in &dollar_sites {
            println!("  DOLLAR-DROP {site}");
        }
        assert_eq!(
            dollar_binding_drops, RECORDED_DOLLAR_BINDING_DROPS,
            "arguments dropped for a `$$` two-way binding"
        );
        assert!(bodies > 500, "only {bodies} build bodies read");
        assert!(
            differences.is_empty(),
            "the typed walk does not read what the visit reads:\n{}",
            differences
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<String>>()
                .join("\n")
        );
    }

    #[test]
    fn a_child_block_becomes_one_frame_named_after_its_component() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {}
  }
}
";
        let info = first_component(source);
        let frame = frame_of(&info, source).expect("a frame");
        assert_eq!(frame.view_class, "Column");
        // Where the component's name stands — the coordinate the reference writes into
        // `{ page, line, col }` of the construction.
        assert_eq!((frame.line, frame.column), (4, 5));
        // `Column()` writes no construct parameter. The reference's `{}` default is applied by
        // the printer (`child_params`, `process_component_build.rs:5596`), not by this pass.
        assert!(frame.construct_params.is_empty());
        // Every frame hands its params over through `componentCall.paramsGenerator_ = …`.
        let generator = frame.param_generator.as_ref().expect("a param generator");
        assert!(
            generator.params.is_empty(),
            "the lambda takes no parameters"
        );
        assert!(
            generator.body.is_none(),
            "the lambda body is the next slice's"
        );
        // The child block inside `Column() {}` is empty, so no frame nests; no compile sets a
        // page in a unit test.
        assert!(frame.children.is_empty());
        assert_eq!(frame.page, None);
        // The frame's span is the name the file spells.
        assert_eq!(
            &source[frame.span.start as usize..frame.span.end as usize],
            "Column"
        );
    }

    #[test]
    fn a_construct_parameter_is_read_as_an_expression() {
        let source = "\
@Component
struct Probe {
  build() {
    Text('a')
  }
}
";
        let info = first_component(source);
        let frame = frame_of(&info, source).expect("a frame");
        assert_eq!(frame.view_class, "Text");
        assert_eq!((frame.line, frame.column), (4, 5));
        assert_eq!(frame.children.len(), 0);
        match frame.construct_params.as_slice() {
            [aim::Expression::String(literal)] => {
                assert_eq!(literal.value, "a");
                // A parameter's span is an offset into the text the reading was handed: the
                // widened body for the masked arm, the file itself for the typed one (C4).
                #[cfg(feature = "syntax")]
                let text = source;
                #[cfg(not(feature = "syntax"))]
                let text = info.build_body.as_deref().expect("a body");
                assert_eq!(
                    &text[literal.span.start as usize..literal.span.end as usize],
                    "'a'"
                );
            }
            other => panic!("one string parameter, got {}", other.len()),
        }
        // The trailing callback the child-block rewrite would add is not a parameter: this
        // source writes no block at all, so the argument list is just `'a'`.
        let frame = frame_of(&first_component(source), source).expect("a frame");
        assert_eq!(frame.construct_params.len(), 1);
    }

    #[test]
    fn a_member_read_is_a_construct_parameter() {
        let source = "\
@Component
struct Probe {
  build() {
    Text(this.greeting)
  }
}
";
        let info = first_component(source);
        let frame = frame_of(&info, source).expect("a frame");
        match frame.construct_params.as_slice() {
            [aim::Expression::StaticMember(member)] => {
                assert_eq!(member.property, "greeting");
                assert!(matches!(member.object.as_ref(), aim::Expression::This(_)));
            }
            other => panic!("one member read, got {}", other.len()),
        }
    }

    #[test]
    fn an_attribute_chain_is_not_a_construct_parameter() {
        let source = "\
@Component
struct Probe {
  build() {
    Column().width('100%')
  }
}
";
        let info = first_component(source);
        let frame = frame_of(&info, source).expect("a frame");
        // `.width(…)` is an attribute of the frame, not an argument of `new Column(…)`, and the
        // name is the chain's innermost call.
        assert_eq!(frame.view_class, "Column");
        assert!(frame.construct_params.is_empty());
    }

    #[test]
    fn a_component_reached_through_a_namespace_keeps_its_qualified_name() {
        let source = "\
@Component
struct Probe {
  build() {
    MyLib.Card()
  }
}
";
        let info = first_component(source);
        let frame = frame_of(&info, source).expect("a frame");
        assert_eq!(frame.view_class, "MyLib.Card");
        assert_eq!((frame.line, frame.column), (4, 5));
        assert_eq!(
            &source[frame.span.start as usize..frame.span.end as usize],
            "MyLib.Card"
        );
    }

    /// One struct, one `build()` body, at the indentation the other tests use.
    fn body_source(body: &str) -> String {
        format!("@Component\nstruct Probe {{\n  build() {{\n    {body}\n  }}\n}}\n")
    }

    #[test]
    fn control_flow_is_left_to_the_next_slice() {
        for body in [
            "if (this.flag) {\n      Column() {}\n    }",
            "ForEach(this.items, (item) => {\n      Text(item)\n    })",
            "LazyForEach(this.source, (item) => {\n      Text(item)\n    })",
        ] {
            let source = body_source(body);
            let info = first_component(&source);
            assert!(
                frame_of(&info, &source).is_none(),
                "no frame for {body:?}: a branch and a loop are not one frame"
            );
        }
    }

    #[test]
    fn the_first_frame_is_read_past_a_statement_that_is_not_one() {
        // A body may open with something that is not a construction; the frame is the body's
        // first *frame*, not necessarily its first statement.
        let source = body_source("const label = 'a';\n    Column() {}");
        let info = first_component(&source);
        let frame = frame_of(&info, &source).expect("a frame");
        assert_eq!(frame.view_class, "Column");
        assert_eq!(frame.line, 5);
    }

    #[test]
    fn a_body_without_a_construction_has_no_frame() {
        let source = body_source("const label = 'a';");
        let info = first_component(&source);
        assert!(frame_of(&info, &source).is_none());
    }

    #[test]
    fn a_struct_without_a_body_has_no_frame() {
        let source = "\
@Component
struct Probe {
  message: string = 'a';
}
";
        let info = first_component(source);
        assert!(info.build_body.is_none());
        assert!(frame_of(&info, source).is_none());

        let source = "\
@Component
struct Probe {
  build() {}
}
";
        let info = first_component(source);
        assert_eq!(info.build_body.as_deref(), Some(""));
        assert!(frame_of(&info, source).is_none());
    }

    #[test]
    fn the_body_is_read_at_its_own_line_in_the_file() {
        // The position comes from `build_body_line`, so a component whose body starts low keeps
        // the file's line rather than the body's.
        let source = "\
@Component
struct Probe {
  @State count: number = 0;

  aboutToAppear(): void {}

  build() {
    Text('x')
  }
}
";
        let info = first_component(source);
        let frame = frame_of(&info, source).expect("a frame");
        assert_eq!(frame.line, 8);
        assert_eq!(
            &source.lines().nth(7).unwrap()[frame.column as usize - 1..],
            "Text('x')"
        );
    }

    /// `$$x` — the ArkTS two-way-binding head (`dollar_binding_expression = dollar_dollar _
    /// primary_expression`, `typescript.abnf:1357`) — must lower to the AIM node the `oxc` base
    /// builds for the same bytes, and that node is an **identifier named after the spelling**:
    /// the 7.0 lexer reads `$` as an identifier character (`lexer.cpp:1522`/`:1555`), so `$$this`
    /// is one token there and `oxc` agrees. This is the shape `RECORDED_DOLLAR_BINDING_DROPS`
    /// counted four of before the shared vocabulary had a variant for it.
    #[cfg(feature = "syntax")]
    #[test]
    fn a_dollar_binding_lowers_to_the_identifier_both_readings_build() {
        let source = "const a = $$this.text;\n";
        let tree = SyntaxTree::parse(source).expect("typed parse");
        let input = TypedInput::new(&tree);
        let declarator = tree.declarators().next().expect("one declarator");
        let initializer = declarator.initializer().expect("an initializer");
        let neutral = input.expression(initializer).expect("a typed expression");
        let typed =
            crate::build::lower::ets2aim::frontend::lower_expression(&input, source, neutral)
                .expect("lowered");

        let aim::Expression::StaticMember(member) = &typed else {
            panic!("a member read on the binding");
        };
        assert_eq!(member.property, "text");
        let aim::Expression::Identifier(object) = member.object.as_ref() else {
            panic!("the binding is the identifier `$$this`");
        };
        assert_eq!(object.name, "$$this");
    }

    /// C4: the frame tree off the typed render against the frame tree off the masked text.
    ///
    /// Two readings of the same file: the masked arm parses `ComponentInfo::build_body` (the
    /// widened, builder-bound form), the typed arm reads the render's items and the file's typed
    /// tree. Three questions, three answers:
    ///
    /// * **structure** — the same component, the same construct arguments (rendered by the AIM
    ///   printer) and the same child nesting, for every `build()` body under `fixtures/`;
    /// * **anchors** — every typed frame position resolves in the **source** to the component's
    ///   own name token;
    /// * **coordinates** — the two arms answer different lines on `RECORDED_POSITION_SHIFTS`
    ///   components, and that is the switch's point: the masked arm reports the widened text's
    ///   lines, the typed arm the source's. `fixtures/animatable-extend-reusable/golden.ts:104`
    ///   settles which one the reference writes: `new Chip(…)` carries `{ line: 23, col: 7 }`,
    ///   the source's `Chip` line, where the masked reading answers 35.
    #[cfg(feature = "syntax")]
    #[test]
    fn the_typed_render_answers_the_masked_frames() {
        /// The masked reading's lines against the typed reading's, recorded: the masking pass
        /// rewrites `@AnimatableExtend` / `@Extend` bodies and comments before `oxc` sees the
        /// file, so its line numbering is the widened text's.
        const RECORDED_POSITION_SHIFTS: usize = 20;

        fn flatten(frame: &aim::Frame) -> String {
            let mut out = frame.view_class.clone();
            if !frame.construct_params.is_empty() {
                // The parameters' **text** came from the AIM printer, which is retired
                // (`PR-BODY-DELETE.md`); the count is the reading that survives.
                out.push('(');
                out.push_str(&frame.construct_params.len().to_string());
                out.push(')');
            }
            for child in &frame.children {
                out.push('[');
                out.push_str(&flatten(child));
                out.push(']');
            }
            out
        }

        fn positions(frame: &aim::Frame, out: &mut Vec<(u32, u32)>) {
            out.push((frame.line, frame.column));
            for child in &frame.children {
                positions(child, out);
            }
        }

        fn offset_at(text: &str, line: usize, column: usize) -> Option<usize> {
            if line == 0 || column == 0 {
                return None;
            }
            let mut start = 0usize;
            for _ in 1..line {
                start += text.get(start..)?.find('\n')? + 1;
            }
            let offset = start + column - 1;
            (offset <= text.len()).then_some(offset)
        }

        /// Every frame's position names its own component in `source`.
        fn anchored(source: &str, frame: &aim::Frame) -> bool {
            let head = frame
                .view_class
                .split('.')
                .next()
                .unwrap_or(&frame.view_class);
            let head_ok = offset_at(source, frame.line as usize, frame.column as usize)
                .is_some_and(|at| source[at..].starts_with(head));
            head_ok && frame.children.iter().all(|child| anchored(source, child))
        }

        let mut files = 0usize;
        let mut components = 0usize;
        let mut compared = 0usize;
        let mut typed_absent = 0usize;
        let mut both_absent = 0usize;
        let mut masked_missing = 0usize;
        let mut typed_missing = 0usize;
        let mut fallbacks = 0usize;
        let mut structure_differences = 0usize;
        let mut position_shifts = 0usize;
        let mut unanchored = 0usize;
        let mut examples: Vec<String> = Vec::new();
        for path in ets_files() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(masked) =
                crate::build::lower::ets_component::read_component_file_masked(&source)
            else {
                continue;
            };
            // The masked reader published this file's column shifts: read its frames now.
            let masked_frames: Vec<Option<aim::Frame>> = masked
                .components
                .iter()
                .map(|component| frame_of(component, &source))
                .collect();
            // The masked arm's own fallbacks are not the subject of the count.
            take_frame_fallbacks();
            let Ok(typed) = crate::build::lower::ets_component::read_component_file_typed(&source)
            else {
                continue;
            };
            files += 1;
            assert_eq!(
                typed.components.len(),
                masked_frames.len(),
                "{}: both readers report the same components",
                path.display()
            );
            for (index, component) in typed.components.iter().enumerate() {
                if component.build_body.is_none() {
                    continue;
                }
                components += 1;
                if component.typed_render.is_none() {
                    typed_absent += 1;
                    continue;
                }
                let typed_frame = frame_of(component, &source);
                fallbacks += take_frame_fallbacks();
                let masked_frame = masked_frames[index].as_ref();
                match (masked_frame, typed_frame.as_ref()) {
                    (None, None) => both_absent += 1,
                    // The masked arm has no frame for this body (`oxc` refuses it); the typed
                    // arm answering it is the reason the reader moved.
                    (None, Some(_)) => masked_missing += 1,
                    (Some(_), None) => {
                        typed_missing += 1;
                        if examples.len() < 20 {
                            examples.push(format!(
                                "{} / {}: the typed arm has no frame",
                                path.display(),
                                component.name
                            ));
                        }
                    }
                    (Some(masked_frame), Some(typed_frame)) => {
                        compared += 1;
                        let left = flatten(masked_frame);
                        let right = flatten(typed_frame);
                        if left != right {
                            structure_differences += 1;
                            if examples.len() < 20 {
                                examples.push(format!(
                                    "{} / {}: masked {}, typed {}",
                                    path.display(),
                                    component.name,
                                    left.replace('\n', "\\n"),
                                    right.replace('\n', "\\n")
                                ));
                            }
                            continue;
                        }
                        let mut masked_positions = Vec::new();
                        positions(masked_frame, &mut masked_positions);
                        let mut typed_positions = Vec::new();
                        positions(typed_frame, &mut typed_positions);
                        if masked_positions != typed_positions {
                            position_shifts += 1;
                        }
                        if !anchored(&source, typed_frame) {
                            unanchored += 1;
                            if examples.len() < 20 {
                                examples.push(format!(
                                    "{} / {}: a typed frame position does not name its component",
                                    path.display(),
                                    component.name
                                ));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "C4-FRAMES files={files} components={components} compared={compared} \
             typed-absent={typed_absent} both-absent={both_absent} masked-missing={masked_missing} \
             typed-missing={typed_missing} typed-fallbacks={fallbacks} \
             structure-differences={structure_differences} position-shifts={position_shifts} \
             unanchored={unanchored}"
        );
        for example in &examples {
            println!("  FRAME-DIFF {example}");
        }
        assert!(compared > 1300, "only {compared} frames compared");
        assert_eq!(typed_absent, 0, "a component without a typed render");
        assert_eq!(fallbacks, 0, "the typed render answers every frame");
        assert_eq!(
            masked_missing, 4,
            "the four bodies `oxc` refuses, which the typed render answers"
        );
        assert_eq!(typed_missing, 0, "a frame the typed reader cannot answer");
        assert_eq!(
            structure_differences, 0,
            "the two readings build different frames"
        );
        assert_eq!(
            position_shifts, RECORDED_POSITION_SHIFTS,
            "the frames are at the source's positions, not the widened text's"
        );
        assert_eq!(
            unanchored, 0,
            "a typed frame position does not name its component in the source"
        );
    }
}
