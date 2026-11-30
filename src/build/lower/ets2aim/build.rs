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

#![allow(dead_code)] // `mod.rs` still passes `build: None`; this slice's caller is its tests.

use crate::aim::frontend::expression::lower_expression;
use crate::aim::frontend::LowerCtx;
use crate::aim::node as aim;
use crate::build::ets_compile::UiItem;
use crate::build::stage::utils::ComponentInfo;
use oxc_allocator::Allocator;
use oxc_ast::ast as ox;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::{anchor, span_at};

/// The frame the body's first construction opens, or `None` when this slice cannot read one.
///
/// `None` is the answer for a struct without `build()`, for an empty body, for a body the
/// component reader cannot parse, and for a body whose first item is a control-flow statement
/// (see the module docs for what that leaves out).
pub(super) fn frame_of(info: &ComponentInfo, source: &str) -> Option<aim::Frame> {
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

    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &prepared, SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return None;
    }
    // The walker reads the frame's identity but drops its argument nodes; the expressions are
    // what `construct_params` needs, so the same text is parsed again and the construction is
    // found by the position the walker reported.
    let context = LowerCtx::new(&prepared);
    let construct_params = construction_arguments(
        &parsed.program,
        &prepared,
        node.line,
        node.col,
        info.build_body_line,
    )
    .iter()
    .map(|argument| lower_expression(&context, argument))
    .collect();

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
                UiItem::Node(child) => Some(frame_of_node(child, &prepared, &context, info)),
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
fn frame_of_node(
    node: &crate::build::stage::process_component_build::UiNode,
    prepared: &str,
    context: &LowerCtx<'_>,
    info: &ComponentInfo,
) -> aim::Frame {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, prepared, SourceType::ts()).parse();
    let construct_params = if parsed.panicked || !parsed.errors.is_empty() {
        Vec::new()
    } else {
        // Looked up by the position the walker reported: a child frame's arguments are not the
        // first construction in the body, so `construction_arguments` (which stops at the first
        // match) would return the parent's.
        all_construction_arguments(&parsed.program, prepared, info.build_body_line, context)
            .into_iter()
            .find(|(position, _)| *position == (node.line, node.col))
            .map(|(_, arguments)| arguments)
            .unwrap_or_default()
    };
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
                UiItem::Node(child) => Some(frame_of_node(child, prepared, context, info)),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The `ComponentInfo` of the first struct in `source`, read the way `lower_components`
    /// reads it — including the column shifts `position_of` takes back off.
    fn first_component(source: &str) -> ComponentInfo {
        let file = crate::build::lower::ets_component::read_component_file(source, &[])
            .expect("read the component file");
        file.components.into_iter().next().expect("one component")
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
                // A parameter's span is an offset into the body this pass was handed.
                let body = info.build_body.as_deref().expect("a body");
                assert_eq!(
                    &body[literal.span.start as usize..literal.span.end as usize],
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
}
