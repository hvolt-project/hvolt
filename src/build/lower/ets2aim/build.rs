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
