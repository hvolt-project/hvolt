//! The declarative frame tree as the statements the view protocol runs: `FrameItem → Statement`.
//!
//! [`super::build`] reads a body into [`aim::FrameItem`] nodes; this module is the other half —
//! the statements `process_component_build::emit` writes for the same tree, built as AIM nodes
//! instead of text. It is what a direct `@Builder` function stands on (R7C: `emit_builder`).
//!
//! # What it reads
//!
//! | frame | statements |
//! |---|---|
//! | [`aim::Frame`] | `X.observeComponentCreation2((elmtId, isInitialRender) => { X.create(…); X.attr(…); }, X);` … `X.pop();` |
//! | [`aim::FrameIf`] | `If.create(); if (…) { receiver.ifElseBranchUpdateFunction(0, () => { … }); } …; If.pop();` |
//! | [`aim::FrameLoop`] | `ForEach.create(); const forEachItemGenFunction = (_item[, i]) => { … }; receiver.forEachUpdateFunction(…); ForEach.pop();` |
//! | [`aim::FrameItem::Statement`] | the statement as the shared lowering built it |
//!
//! The two tables an attribute link needs come from the file: an `@Extend(Comp)` declaration
//! names the free function a link calls (`__Comp__name(…)`), and an `@Styles` declaration is
//! inlined at its call site. Both are handed in as AIM payloads ([`super::payload`]), never as
//! the emitter's text.
//!
//! # What it refuses
//!
//! A shape whose answer is not in the node tree is refused instead of guessed, so the caller can
//! register the gap: a project-declared child (the component index is a project fact),
//! `LazyForEach`'s deep render, `Repeat` (no corpus), `Button` (its `create` variant is chosen
//! from the written block, which [`aim::Frame`] does not carry), a navigation / tab / XComponent
//! frame (a route coordinate and a module argument), `gesture` / `stateStyles` links (they open
//! frames of their own), the `attributeModifier` family (`.bind(this)`) and a builder call whose
//! only argument is one object literal (the proxy thunking).
//!
//! # The receiver
//!
//! A `@Builder` function's body renders into its caller's view stack: every frame opens on
//! `(parent ? parent : this)`, and a re-render branch updates through the same receiver
//! (`createIfBranchFunc` / `createComponentCreationStatement` read `isBuilder`). The
//! synthesized empty `else` is the one that stays on `this`, because `processElseStatement`
//! writes a bare `createThis()` and never reads the flag.

use super::span::synthetic_span;
use crate::aim::node as aim;
use crate::build::ets::{ExtendFn, StyleFn};
use crate::build::stage::process_component_class::{
    aim_call, aim_expr, aim_ident, aim_member, aim_string, aim_this,
};

/// A synthesized node's position: unique and construction-ordered, so the lexical model's
/// declaration-site identity (`abc/lexscope.rs::LexModel::slot_sites`) does not collapse. See
/// [`super::span`].
fn aim_span() -> aim::AimSpan {
    synthetic_span()
}

/// A synthesized block, with the allocator's span: a block's **entry position** is what
/// `block_declarations` records as the site of the names it declares.
///
/// The entry has to compare **before** every node the block holds: `abc/body/frame.rs::slot_named`
/// matches a reference only against a declaration site at or before the reference's position, and
/// `abc/body/walker/statement.rs` looks a declaration's own slot up by the declarator's position.
/// The allocator hands out increasing positions, and a block is built *after* its statements, so a
/// fresh span would sit above them and the block's own names would look undeclared. The block's
/// span is therefore the **earliest position inside it** -- the entry of a block precedes its
/// first statement, and a name declared in the block matches at or after that entry.
fn aim_block(statements: Vec<aim::Statement>) -> aim::Block {
    let span = block_span_for(&statements);
    aim::Block {
        directives: Vec::new(),
        statements,
        span,
    }
}

/// The span a block holding `statements` takes: the earliest position inside it.
///
/// This is shared with `aim_build`'s own `block()`: a block constructed **after** its statements
/// would otherwise take a later position than every node it holds, and a declaration inside it
/// would then look undeclared to `abc/body/walker/statement.rs`'s positional lookup.
pub(crate) fn block_span_for(statements: &[aim::Statement]) -> aim::AimSpan {
    match earliest_position(statements) {
        Some(start) => aim::AimSpan::new(start, start.saturating_add(1)),
        None => synthetic_span(),
    }
}

/// The smallest `AimSpan::start` any node in this statement list carries, nesting included.
fn earliest_position(statements: &[aim::Statement]) -> Option<u32> {
    statements.iter().filter_map(earliest_statement).min()
}

/// [`earliest_position`] for one statement.
fn earliest_statement(statement: &aim::Statement) -> Option<u32> {
    match statement {
        aim::Statement::Expression(statement) => earliest_expression(&statement.expression),
        aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
            let mut earliest = Some(declaration.span.start);
            for declarator in &declaration.declarations {
                let start = earliest.min(Some(declarator.span.start));
                earliest = start.min(
                    declarator
                        .init
                        .as_ref()
                        .and_then(earliest_expression)
                        .into_iter()
                        .chain(Some(declarator.span.start))
                        .min(),
                );
            }
            Some(earliest.unwrap_or(declaration.span.start)).filter(|start| *start > 0)
        }
        aim::Statement::Block(block) => earliest_position(&block.statements),
        aim::Statement::If(statement) => earliest_expression(&statement.test)
            .into_iter()
            .chain(earliest_statement(&statement.consequent))
            .chain(statement.alternate.as_deref().and_then(earliest_statement))
            .chain(Some(statement.span.start))
            .filter(|start| *start > 0)
            .min(),
        aim::Statement::Return(statement) => statement
            .argument
            .as_ref()
            .and_then(earliest_expression)
            .or(Some(statement.span.start))
            .filter(|start| *start > 0),
        _ => None,
    }
}

/// [`earliest_position`] for one expression.
fn earliest_expression(expression: &aim::Expression) -> Option<u32> {
    match expression {
        aim::Expression::Arrow(arrow) => match &arrow.body {
            aim::ArrowBody::Block(block) => earliest_position(&block.statements)
                .or(Some(arrow.span.start))
                .filter(|start| *start > 0),
            aim::ArrowBody::Expression(body) => earliest_expression(body)
                .or(Some(arrow.span.start))
                .filter(|start| *start > 0),
        },
        aim::Expression::Call(call) => earliest_expression(&call.callee)
            .into_iter()
            .chain(call.arguments.iter().filter_map(|argument| match argument {
                aim::Argument::Expression(expression) => earliest_expression(expression),
                _ => None,
            }))
            .chain(Some(call.span.start))
            .filter(|start| *start > 0)
            .min(),
        aim::Expression::Object(object) => object
            .properties
            .iter()
            .filter_map(|property| property.value.as_ref().and_then(earliest_expression))
            .chain(Some(object.span.start))
            .filter(|start| *start > 0)
            .min(),
        aim::Expression::New(new) => earliest_expression(&new.callee)
            .into_iter()
            .chain(new.arguments.iter().filter_map(earliest_expression))
            .chain(Some(new.span.start))
            .filter(|start| *start > 0)
            .min(),
        aim::Expression::Assignment(assignment) => earliest_expression(&assignment.right)
            .or(Some(assignment.span.start))
            .filter(|start| *start > 0),
        aim::Expression::StaticMember(member) => earliest_expression(&member.object)
            .or(Some(member.span.start))
            .filter(|start| *start > 0),
        _ => None,
    }
}

/// The file's declarative tables, as AIM payloads.
pub(crate) struct Tables<'a> {
    /// `@Extend(Comp) function name(…)`: a link calls `__Comp__name(…)`.
    pub(crate) extends: &'a [ExtendFn],
    /// The file-level `@Styles` declarations (a struct member is not one: a top-level
    /// `@Builder function` belongs to no struct).
    pub(crate) styles: &'a [StyleFn],
    /// The same declarations' bodies as AIM chains, keyed by name: the emitter's
    /// `StyleFn::body` is argument text, which a direct construction cannot read.
    pub(crate) style_bodies: &'a [StyleBody],
    /// `builderLikeCollection`: the struct's `@Builder`/`@LocalBuilder` methods, the file's
    /// `@Builder function`s and the `@BuilderParam` fields. A child's params object hands a
    /// builder over as `this.<name>.bind(this)`, so the set decides whether a bare spelling is
    /// re-pointed (`aim_build::rewrite_builder_position`).
    pub(crate) builders: &'a [String],
    /// `object_state_members(comp, local)`: the `@Observed`/`@ObjectLink` object fields. A
    /// property-access call that is handed one of them whole reads it through
    /// `ObservedObject.GetRawObject(this.<field>)` (`isNeedGetRawObject`), which
    /// `aim_build::wrap_raw_reads` applies to a typed tree. **Empty** until a caller with the
    /// typed context fills it: with no members named, no read is wrapped, which is exactly the
    /// unwrapped spelling and therefore a visible mismatch rather than a wrong wrap.
    pub(crate) objects: &'a [String],
}

/// One `@Styles` declaration's body, as AIM: the links are written on the calling component.
pub(crate) struct StyleBody {
    pub(crate) name: String,
    pub(crate) chain: Vec<aim::FrameAttribute>,
}

/// What one body renders into.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Receiver {
    /// A `build()` body and a struct `@Builder` method: the frames run on `this`
    /// (`process_component_build.rs::frame_receiver`'s non-builder arm).
    #[default]
    This,
    /// A file-level `@Builder function`: it renders into its caller's stack, so every frame runs
    /// on `(parent ? parent : this)` -- parenthesised, or `parent ? parent : this.x()` parses the
    /// wrong way.
    ParentOrThis,
}

/// The layout one body is written in.
#[derive(Clone, Copy, Default)]
pub(crate) struct Layout<'a> {
    /// The single parameter a `@Builder` function captures (`parseGlobalBuilderParams`): every
    /// frame arrow takes it as a defaulted third parameter, and the body opens with
    /// `const __name__ = name;`.
    pub(crate) capture: Option<&'a str>,
    /// What the frames render into. [`Receiver::This`] for `build()` and struct builder
    /// methods, [`Receiver::ParentOrThis`] for a file-level `@Builder function`.
    pub(crate) receiver: Receiver,
}

/// A body's frames as statements.
pub(crate) fn body(
    items: &[aim::FrameItem],
    tables: &Tables<'_>,
    layout: Layout<'_>,
) -> Option<Vec<aim::Statement>> {
    body_in(items, tables, layout, false)
}

/// The same, with the "inside a loop's item generator" fact: a `ListItem` there is the deep
/// render form (`checkLazyCreate`), and nowhere else.
fn body_in(
    items: &[aim::FrameItem],
    tables: &Tables<'_>,
    layout: Layout<'_>,
    in_loop: bool,
) -> Option<Vec<aim::Statement>> {
    let mut out = Vec::new();
    for item in items {
        out.extend(item_statements(item, tables, layout, in_loop)?);
    }
    Some(out)
}

fn item_statements(
    item: &aim::FrameItem,
    tables: &Tables<'_>,
    layout: Layout<'_>,
    in_loop: bool,
) -> Option<Vec<aim::Statement>> {
    match item {
        aim::FrameItem::Frame(frame) => frame_statements(frame, tables, layout, in_loop),
        aim::FrameItem::If(branch) => if_statements(branch, tables, layout, in_loop),
        aim::FrameItem::Loop(loop_) => loop_statements(loop_, tables, layout),
        // `Repeat` carries a construction the emitter emits as one frame with the callbacks'
        // bodies expanded; no fixture writes one inside a `@Builder` body.
        aim::FrameItem::Repeat(_) => None,
        aim::FrameItem::Statement(statement) => Some(vec![statement.clone()]),
    }
}

// ---------------------------------------------------------------------------
// One construction
// ---------------------------------------------------------------------------

fn frame_statements(
    frame: &aim::Frame,
    tables: &Tables<'_>,
    layout: Layout<'_>,
    in_loop: bool,
) -> Option<Vec<aim::Statement>> {
    let name = frame.view_class.as_str();
    if crate::build::compile::component_index::is_builder(name) {
        // A `@Builder` call builds no view of its own: the caller's stack takes it, bound to the
        // component. A lone object literal argument travels as the proxy call, which is a
        // payload this walker does not construct.
        if is_object_argument(&frame.construct_params) {
            return None;
        }
        let callee = aim_call(aim_member(aim_ident(name), "bind"), vec![aim_this()]);
        return Some(vec![aim_expr(aim_call(
            callee,
            frame.construct_params.clone(),
        ))]);
    }
    let declared = name.rsplit('.').next().unwrap_or(name);
    // A project-declared child becomes an instance handed to the view stack (`emit_child`).
    if let Some(meta) = crate::build::compile::component_index::meta_of(declared) {
        return child_statements(frame, declared, meta, tables, layout, in_loop);
    }
    // `ListItem` renders through `itemCreation` / `itemCreation2` / `deepRenderFunction` when it
    // is the root of a loop's item generator (`checkLazyCreate`), and has no other form this
    // walker builds.
    if name == LIST_ITEM {
        if !in_loop {
            return None;
        }
        return list_item_deep_render(frame, tables, layout);
    }
    // `Button`'s `create` variant is `createWithLabel` or `createWithChild`
    // (`process_component_build.rs::create_method`), and the frame says which whenever the
    // construction carries a block: the block's statements are the frame's children. A `Button`
    // with **no** children is refused below, because an empty child list cannot tell `{}` from no
    // block at all, and the two differ in this decision.
    if name == COMPONENT_BUTTON && !frame.children.is_empty() {
        let mut inner = vec![aim_expr(aim_call(
            aim_member(aim_ident(name), COMPONENT_CREATE_CHILD_FUNCTION),
            frame.construct_params.clone(),
        ))];
        inner.extend(attribute_statements(name, &frame.attributes, tables)?);
        let mut out = vec![frame_statement(name, frame_arrow(inner, layout)?, layout)];
        out.extend(body_in(&frame.children, tables, layout, in_loop)?);
        out.push(pop_statement(name));
        return Some(out);
    }
    // `XComponent.create` takes the module it belongs to as a second argument
    // (`checkArguments`: `bundleName + "/" + moduleName`), and the component's own argument
    // decides whether it is a container that opens and closes a child frame
    // (`isXComponentContainer`): the surface form keeps its block and never pops.
    if name == XCOMPONENT {
        let container = xcomponent_is_container(&frame.construct_params);
        let mut params = frame.construct_params.clone();
        if let Some(module) = xcomponent_module_argument() {
            params.push(aim_string(&module));
        }
        let mut inner = vec![aim_expr(aim_call(
            aim_member(aim_ident(name), COMPONENT_CREATE_FUNCTION),
            params,
        ))];
        inner.extend(attribute_statements(name, &frame.attributes, tables)?);
        let mut out = vec![frame_statement(name, frame_arrow(inner, layout)?, layout)];
        out.extend(body_in(&frame.children, tables, layout, in_loop)?);
        if container {
            out.push(pop_statement(name));
        }
        return Some(out);
    }
    // A navigation / tab frame carries a route coordinate the frame does not hold.
    let builtin_unsupported = crate::build::stage::pre_define::in_tab_content_and_nav_destination(name)
        || crate::build::stage::pre_define::in_create_router_component_collect(name)
        || crate::build::stage::pre_define::equal_to_hidden_nav(name)
        || crate::build::stage::pre_define::equal_to_hidden_nav_des(name)
        || name == COMPONENT_NAVIGATION
        // `Button`'s `create` variant is `createWithLabel` or `createWithChild`, decided by the
        // written block the frame does not carry.
        || name == COMPONENT_BUTTON;
    if builtin_unsupported {
        return None;
    }
    let mut inner = vec![aim_expr(aim_call(
        aim_member(aim_ident(name), COMPONENT_CREATE_FUNCTION),
        frame.construct_params.clone(),
    ))];
    inner.extend(attribute_statements(name, &frame.attributes, tables)?);
    let mut out = vec![frame_statement(name, frame_arrow(inner, layout)?, layout)];
    out.extend(body_in(&frame.children, tables, layout, in_loop)?);
    // The reference pops only where a child stack exists: a non-atomic component always has
    // one, an atomic one never does, and `Blank`/`Search` still do.
    if !crate::build::ets::types::is_atomic_component(name) || matches!(name, "Blank" | "Search") {
        out.push(pop_statement(name));
    }
    Some(out)
}

/// A builder call's only argument being an object literal: the reference wraps it as
/// `makeBuilderParameterProxy(…)`, a payload this walker does not build.
fn is_object_argument(arguments: &[aim::Expression]) -> bool {
    match arguments {
        [aim::Expression::Object(_)] => true,
        [aim::Expression::Parenthesized(parenthesized)] => {
            matches!(
                parenthesized.expression.as_ref(),
                aim::Expression::Object(_)
            )
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// `if` / `else if` / `else`
// ---------------------------------------------------------------------------

/// A project-declared child: the instance the view stack takes (`emit_child` in
/// `process_component_build.rs`).
///
/// ```text
/// {
///   receiver.observeComponentCreation2((elmtId, isInitialRender) => {
///     if (isInitialRender) {
///       let componentCall = new X(receiver, <construct>, undefined, elmtId, () => { },
///                                 { page: "<page>", line: <l>, col: <c> });
///       <ViewPU|ViewV2>.create(componentCall);
///       let paramsLambda = () => { return <lambda>; };
///       componentCall.paramsGenerator_ = paramsLambda;
///     } else {
///       receiver.updateStateVarsOfChildByElmtId(elmtId, <state>);
///     }
///   }, { name: "X" });
/// }
/// ```
///
/// The three params objects -- the constructor's, the params lambda's, and the state the
/// re-render arm forwards -- are `aim_build::child_params_aim`'s answer for the written
/// arguments and the component index's `@Link`/`@Prop`/`@BuilderParam` facts, so the `@Link`
/// backstore rewrite lives in one place. A `@BuilderParam` block at the call site becomes that
/// field's arrow. A dialog child takes the dialog arrow instead, which this walker does not
/// build, so it is refused rather than guessed.
fn child_statements(
    frame: &aim::Frame,
    name: &str,
    meta: &crate::build::compile::component_index::Meta,
    tables: &Tables<'_>,
    layout: Layout<'_>,
    in_loop: bool,
) -> Option<Vec<aim::Statement>> {
    if meta.is_dialog {
        return None;
    }
    // The trailing block is the `@BuilderParam` field's value: `() => { … }` inside the params
    // object, so its statements are lowered here and the child is refused when they do not build.
    let builder_children = if meta.builder_param.is_some() && !frame.children.is_empty() {
        Some(body_in(&frame.children, tables, layout, in_loop)?)
    } else {
        None
    };
    let builder_names: std::collections::BTreeSet<String> =
        tables.builders.iter().cloned().collect();
    let params = crate::build::stage::process_component_build::aim_build::child_params_aim(
        name,
        &frame.construct_params,
        meta,
        builder_children,
        &builder_names,
    )
    .ok()?;
    let view_class = match meta.protocol {
        crate::build::compile::component_index::Protocol::V2 => "ViewV2",
        crate::build::compile::component_index::Protocol::V1 => "ViewPU",
    };
    let construction = variable_const(
        "componentCall",
        aim::Expression::New(aim::NewExpression {
            callee: Box::new(aim_ident(name)),
            arguments: vec![
                layout.receiver(),
                params.construct,
                aim_ident("undefined"),
                aim_ident("elmtId"),
                arrow(Vec::new(), Vec::new()),
                coordinate(frame),
            ],
            span: synthetic_span(),
        }),
    );
    let create = expr_stmt(aim_call(
        aim_member(aim_ident(view_class), COMPONENT_CREATE_FUNCTION),
        vec![aim_ident("componentCall")],
    ));
    let params_lambda = variable_const(
        "paramsLambda",
        arrow(
            Vec::new(),
            vec![aim::Statement::Return(aim::ReturnStatement {
                argument: Some(params.lambda),
                span: synthetic_span(),
            })],
        ),
    );
    let generator = aim::Statement::Expression(aim::ExpressionStatement {
        expression: aim::Expression::Assignment(aim::AssignmentExpression {
            left: aim::AssignmentTarget::Expression(Box::new(aim_member(
                aim_ident("componentCall"),
                crate::build::stage::pre_define::COMPONENT_PARAMS_FUNCTION,
            ))),
            operator: "=".to_string(),
            right: Box::new(aim_ident("paramsLambda")),
            span: synthetic_span(),
        }),
        span: synthetic_span(),
    });
    let first_render = aim_block(vec![construction, create, params_lambda, generator]);
    let update = expr_stmt(aim_call(
        aim_member(layout.receiver(), "updateStateVarsOfChildByElmtId"),
        vec![aim_ident("elmtId"), params.state],
    ));
    // `if (isInitialRender) { … } else { … }`: the re-render arm is the arrow's `alternate`, not a
    // statement after the `if`, or every re-render would also run the construction.
    let branch = aim::Statement::If(aim::IfStatement {
        test: aim_ident("isInitialRender"),
        consequent: Box::new(aim::Statement::Block(first_render)),
        alternate: Some(Box::new(aim::Statement::Block(aim_block(vec![update])))),
        span: synthetic_span(),
    });
    let arrow = frame_arrow(vec![branch], layout)?;
    let observe = expr_stmt(aim_call(
        aim_member(layout.receiver(), "observeComponentCreation2"),
        vec![
            arrow,
            aim::Expression::Object(aim::ObjectExpression {
                properties: vec![aim::ObjectProperty {
                    kind: aim::PropertyKind::Init,
                    key: Some("name".to_string()),
                    computed: false,
                    value: Some(aim_string(name.rsplit('.').next().unwrap_or(name))),
                    method: false,
                    shorthand: false,
                    span: synthetic_span(),
                }],
                span: synthetic_span(),
            }),
        ],
    ));
    Some(vec![aim::Statement::Block(aim_block(vec![observe]))])
}

/// `{ page: "<page>", line: <line>, col: <column> }`: the coordinate a child construction records,
/// read straight off the frame.
fn coordinate(frame: &aim::Frame) -> aim::Expression {
    let property = |key: &str, value: aim::Expression| aim::ObjectProperty {
        kind: aim::PropertyKind::Init,
        key: Some(key.to_string()),
        computed: false,
        value: Some(value),
        method: false,
        shorthand: false,
        span: synthetic_span(),
    };
    aim::Expression::Object(aim::ObjectExpression {
        properties: vec![
            property(
                "page",
                aim_string(frame.page.as_deref().unwrap_or_default()),
            ),
            property("line", number(frame.line as usize)),
            property("col", number(frame.column as usize)),
        ],
        span: synthetic_span(),
    })
}

fn if_statements(
    branch: &aim::FrameIf,
    tables: &Tables<'_>,
    layout: Layout<'_>,
    in_loop: bool,
) -> Option<Vec<aim::Statement>> {
    let mut create = vec![aim_expr(aim_call(
        aim_member(aim_ident("If"), COMPONENT_CREATE_FUNCTION),
        Vec::new(),
    ))];
    create.push(build_if(&branch.branches, 0, tables, layout, in_loop)?);
    let mut out = vec![frame_statement("If", frame_arrow(create, layout)?, layout)];
    out.push(pop_statement("If"));
    Some(out)
}

fn build_if(
    branches: &[aim::FrameBranch],
    index: usize,
    tables: &Tables<'_>,
    layout: Layout<'_>,
    in_loop: bool,
) -> Option<aim::Statement> {
    let branch = branches.get(index)?;
    let mut branch_statements = Vec::new();
    for item in &branch.body {
        match item {
            aim::FrameItem::Frame(frame) => {
                if let Some(id) = retake_id(frame) {
                    let guarded = if_statement(
                        aim::Expression::Unary(aim::UnaryExpression {
                            operator: "!".to_string(),
                            argument: Box::new(aim_call(
                                aim_member(aim_ident("If"), "canRetake"),
                                vec![aim_string(&id)],
                            )),
                            span: aim_span(),
                        }),
                        aim_block(frame_statements(frame, tables, layout, in_loop)?),
                    );
                    branch_statements.push(guarded);
                } else {
                    branch_statements.extend(frame_statements(frame, tables, layout, in_loop)?);
                }
            }
            other => branch_statements.extend(item_statements(other, tables, layout, in_loop)?),
        }
    }
    let update = expr_stmt(aim_call(
        aim_member(layout.receiver(), "ifElseBranchUpdateFunction"),
        vec![number(index), arrow(Vec::new(), branch_statements)],
    ));
    let consequent = aim_block(vec![update]);
    if branch.condition.is_none() {
        return Some(aim::Statement::Block(consequent));
    }
    let alternate = if index + 1 < branches.len() {
        Some(Box::new(build_if(
            branches,
            index + 1,
            tables,
            layout,
            in_loop,
        )?))
    } else {
        // The compiler always emits the pair: a bare `if` gets an empty `else`, and that one
        // stays on `this` (`processElseStatement` never reads the builder flag).
        Some(Box::new(else_statement(branches.len())))
    };
    Some(aim::Statement::If(aim::IfStatement {
        test: branch.condition.clone()?,
        consequent: Box::new(aim::Statement::Block(consequent)),
        alternate,
        span: aim_span(),
    }))
}

fn else_statement(index: usize) -> aim::Statement {
    let update = expr_stmt(aim_call(
        aim_member(aim_this(), "ifElseBranchUpdateFunction"),
        vec![number(index), arrow(Vec::new(), Vec::new())],
    ));
    aim::Statement::Block(aim_block(vec![update]))
}

fn if_statement(test: aim::Expression, consequent: aim::Block) -> aim::Statement {
    aim::Statement::If(aim::IfStatement {
        test,
        consequent: Box::new(aim::Statement::Block(consequent)),
        alternate: None,
        span: aim_span(),
    })
}

/// The element id a `.id('literal')` link names: the guard `If.canRetake` needs so a re-run of
/// the branch does not take the id twice. Anything but a plain literal answers `None`, and the
/// node is not guarded (the same arm the emitter takes).
fn retake_id(frame: &aim::Frame) -> Option<String> {
    let attribute = frame.attributes.iter().find(|a| a.name == "id")?;
    match attribute.arguments.as_slice() {
        [aim::Expression::String(literal)] => {
            let value = literal.value.as_str();
            (!value.is_empty() && !value.contains('\\') && !value.contains('\n'))
                .then(|| value.to_string())
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// `ForEach` / `LazyForEach`
// ---------------------------------------------------------------------------

fn loop_statements(
    loop_: &aim::FrameLoop,
    tables: &Tables<'_>,
    layout: Layout<'_>,
) -> Option<Vec<aim::Statement>> {
    // `LazyForEach`'s deep render is the `ListItem` triple, which the frame does not describe.
    if loop_.kind == aim::FrameLoopKind::LazyForEach || !is_identifier(&loop_.item) {
        return None;
    }
    let mut body = body_in(&loop_.body, tables, layout, true)?;
    let mut generator_body = vec![variable_const(&loop_.item, aim_ident("_item"))];
    generator_body.append(&mut body);
    let mut parameters = vec![parameter("_item")];
    if let Some(index) = &loop_.index {
        if !is_identifier(index) {
            return None;
        }
        // The written parameter keeps its type: `(item: ConfigData, index: number) =>` is
        // emitted `(_item, index: number)` (`process_component_build.rs::generator_parameters`).
        let mut index_parameter = parameter(index);
        index_parameter.type_facts = loop_.index_type_facts.clone();
        parameters.push(index_parameter);
    }
    let generator = arrow(parameters, generator_body);
    let mut create = vec![aim_expr(aim_call(
        aim_member(aim_ident("ForEach"), COMPONENT_CREATE_FUNCTION),
        Vec::new(),
    ))];
    create.extend(attribute_statements("ForEach", &loop_.attributes, tables)?);
    create.push(variable_const("forEachItemGenFunction", generator));
    let mut call_arguments = vec![
        aim_ident("elmtId"),
        loop_.source.clone(),
        aim_ident("forEachItemGenFunction"),
    ];
    let item_uses_index = loop_.index.is_some();
    match (&loop_.key, item_uses_index) {
        (Some(key), _) => {
            // The two flags say which generator reads the index: the item generator first, the
            // key generator second (`emit_for_each`'s `item_uses_index, key_uses_index`). The key
            // side reads the index when its arrow declares a second parameter.
            call_arguments.push(key.clone());
            call_arguments.push(boolean(item_uses_index));
            call_arguments.push(boolean(key_uses_index(key)));
        }
        (None, true) => {
            call_arguments.push(aim::Expression::Identifier(aim::Identifier {
                name: "undefined".to_string(),
                span: aim_span(),
            }));
            call_arguments.push(boolean(true));
            call_arguments.push(boolean(false));
        }
        (None, false) => {}
    }
    create.push(aim_expr(aim_call(
        aim_member(layout.receiver(), "forEachUpdateFunction"),
        call_arguments,
    )));
    let mut out = vec![frame_statement(
        "ForEach",
        frame_arrow(create, layout)?,
        layout,
    )];
    out.push(pop_statement("ForEach"));
    Some(out)
}

/// Whether a key generator reads the index: `(item, index) => …` declares a second parameter.
fn key_uses_index(key: &aim::Expression) -> bool {
    matches!(key, aim::Expression::Arrow(arrow) if arrow.params.len() > 1)
}

fn is_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_' || first == '$')
        && characters
            .all(|character| character.is_alphanumeric() || character == '_' || character == '$')
}

// ---------------------------------------------------------------------------
// Attribute links
// ---------------------------------------------------------------------------

fn attribute_statements(
    view: &str,
    attributes: &[aim::FrameAttribute],
    tables: &Tables<'_>,
) -> Option<Vec<aim::Statement>> {
    if crate::build::ets_compile::is_reusable_component() && !attributes.is_empty() {
        // A `@Reusable` view splits its writes into a guarded group; the frame does not say
        // which links are static. A frame with **no** writes has nothing to split, so it is not
        // refused: every frame of a `@Reusable` body would otherwise refuse the whole body (the
        // `@Reusable` flag is on for the file, not only for the frame with the writes).
        return None;
    }
    let animation_slot = attributes.iter().position(|a| a.name == "animation");
    let animation_open = animation_slot.is_some_and(|slot| slot > 0);
    let mut out = Vec::new();
    let mut animation_closed = false;
    if animation_open {
        let arguments = arguments_of(&attributes[animation_slot?])?;
        out.push(aim_expr(aim_call(animation_receiver(), arguments)));
    }
    for attribute in attributes {
        if attribute.name == "animation" {
            // The close is emitted at the link's own slot whether or not the open was: an
            // `animation` written **first** has nothing to open for, and still closes before the
            // children (`aim_build.rs:1186-1240`, `:2580-2625`).
            if animation_slot.is_some() && !animation_closed {
                out.push(context_animation_null());
                animation_closed = true;
            }
            continue;
        }
        // A gesture link opens a frame of its own (`emit_attribute_own_frame`): the gesture's
        // chain is wrapped in the runtime's gesture context, not written as an attribute.
        if let Some(mode) = gesture_mode(&attribute.name) {
            out.extend(gesture_statements(mode, attribute)?);
            continue;
        }
        // `stateStyles` is the other own-frame link: each state opens with
        // `ViewStackProcessor.visualState("<state>")`, writes that state's attributes on the
        // component, and closes with `ViewStackProcessor.visualState()`
        // (`process_component_build.rs::emit_state_styles`). A state written as a `@Styles`
        // reference inlines that body at the call site, because a `@Styles` has no emitted
        // function.
        if attribute.name == "stateStyles" {
            // A `stateStyles` whose argument is not a state list is not consumed here: the text
            // emitter leaves it to the ordinary write too.
            if let Some(statements) = state_style_statements(view, attribute, tables) {
                out.extend(statements);
                continue;
            }
        }
        // The three modifier attributes are written `<component>.<attr>.bind(this)(…)`
        // (`process_component_build.rs::binds_attribute_function`): the attribute function is
        // bound to the component instance, which the frame carries as its own view name.
        if binds_attribute_function(&attribute.name) {
            let arguments = arguments_of(attribute)?;
            let callee = aim_call(
                aim_member(aim_member(aim_ident(view), &attribute.name), "bind"),
                vec![aim_this()],
            );
            out.push(aim_expr(aim_call(callee, arguments)));
            continue;
        }
        if let Some(extend) = tables
            .extends
            .iter()
            .find(|extend| extend.name == attribute.name && extend.comp == view)
        {
            let arguments = arguments_of(attribute)?;
            out.push(aim_expr(aim_call(
                aim_ident(&format!("__{}__{}", extend.comp, extend.name)),
                arguments,
            )));
            continue;
        }
        if let Some(style) = tables.styles.iter().find(|s| s.name == attribute.name) {
            let chain = tables
                .style_bodies
                .iter()
                .find(|body| body.name == style.name)
                .map(|body| body.chain.as_slice())?;
            out.extend(style_statements(view, chain)?);
            continue;
        }
        if crate::build::stage::process_ui_syntax::is_animatable_extend(view, &attribute.name) {
            let mut arguments = arguments_of(attribute)?;
            arguments.push(aim_ident("elmtId"));
            arguments.push(aim_ident("isInitialRender"));
            arguments.push(aim_this());
            out.push(aim_expr(aim_call(aim_ident(&attribute.name), arguments)));
            continue;
        }
        let arguments = arguments_of(attribute)?;
        out.push(aim_expr(aim_call(
            aim_member(aim_ident(view), &attribute.name),
            arguments,
        )));
    }
    if animation_slot.is_some() && !animation_closed {
        out.push(context_animation_null());
    }
    Some(out)
}

/// `ListItem`'s deep render: the triple `itemCreation` / `itemCreation2` / `deepRenderFunction`
/// and the observe frame around them (`aim_build.rs::list_item_frames`, `checkLazyCreate`).
///
/// ```text
/// {
///   const itemCreation = (elmtId, isInitialRender) => {
///     ViewStackProcessor.StartGetAccessRecordingFor(elmtId);
///     ListItem.create(deepRenderFunction, true);
///     if (!isInitialRender) { ListItem.pop(); }
///     ViewStackProcessor.StopGetAccessRecording();
///   };
///   const itemCreation2 = (elmtId, isInitialRender) => {
///     ListItem.create(deepRenderFunction, true);
///     <the chain's writes>;
///   };
///   const deepRenderFunction = (elmtId, isInitialRender) => {
///     itemCreation(elmtId, isInitialRender);
///     <the block's frames>;
///     ListItem.pop();
///   };
///   receiver.observeComponentCreation2(itemCreation2, ListItem);
///   ListItem.pop();
/// }
/// ```
fn list_item_deep_render(
    frame: &aim::Frame,
    tables: &Tables<'_>,
    layout: Layout<'_>,
) -> Option<Vec<aim::Statement>> {
    let create_call = |extra: &[aim::Expression]| {
        let mut arguments = vec![
            aim_ident("deepRenderFunction"),
            aim::Expression::Boolean(aim::BooleanLiteral {
                value: true,
                span: aim_span(),
            }),
        ];
        arguments.extend(extra.iter().cloned());
        aim_expr(aim_call(
            aim_member(aim_ident(LIST_ITEM), COMPONENT_CREATE_FUNCTION),
            arguments,
        ))
    };
    let start = aim_expr(aim_call(
        aim_member(
            aim_ident("ViewStackProcessor"),
            "StartGetAccessRecordingFor",
        ),
        vec![aim_ident("elmtId")],
    ));
    let stop = aim_expr(aim_call(
        aim_member(aim_ident("ViewStackProcessor"), "StopGetAccessRecording"),
        Vec::new(),
    ));
    let guarded_pop = if_statement(
        aim::Expression::Unary(aim::UnaryExpression {
            operator: "!".to_string(),
            argument: Box::new(aim_ident("isInitialRender")),
            span: aim_span(),
        }),
        aim_block(vec![pop_statement(LIST_ITEM)]),
    );
    let item_creation = variable_const(
        "itemCreation",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            vec![
                start,
                create_call(&frame.construct_params),
                guarded_pop,
                stop,
            ],
        ),
    );
    // `itemCreation2` is the observe frame's own arrow: the creation and the chain's writes.
    let mut creation_two = vec![create_call(&frame.construct_params)];
    creation_two.extend(attribute_statements(LIST_ITEM, &frame.attributes, tables)?);
    let item_creation_two = variable_const(
        "itemCreation2",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            creation_two,
        ),
    );
    let mut deep = vec![aim_expr(aim_call(
        aim_ident("itemCreation"),
        vec![aim_ident("elmtId"), aim_ident("isInitialRender")],
    ))];
    deep.extend(body_in(&frame.children, tables, layout, true)?);
    deep.push(pop_statement(LIST_ITEM));
    let deep_render = variable_const(
        "deepRenderFunction",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            deep,
        ),
    );
    let observe = frame_statement(LIST_ITEM, aim_ident("itemCreation2"), layout);
    Some(vec![aim::Statement::Block(aim_block(vec![
        item_creation,
        item_creation_two,
        deep_render,
        observe,
        pop_statement(LIST_ITEM),
    ]))])
}

/// `CHECK_XCOMPONENT`: whether the construction's first argument names the container form.
///
/// `container_type` accepts four spellings: `'component'`, `"component"`, the numeric literal `1`
/// and `XComponentType.COMPONENT`. The frame carries the lowered argument, so the same four
/// answers are read off the node.
fn xcomponent_is_container(create_arguments: &[aim::Expression]) -> bool {
    let Some(aim::Expression::Object(object)) = create_arguments.first() else {
        return false;
    };
    let Some(property) = object
        .properties
        .iter()
        .find(|property| property.key.as_deref() == Some("type"))
    else {
        return false;
    };
    match property.value.as_ref() {
        Some(aim::Expression::String(literal)) => literal.value == "component",
        Some(aim::Expression::Numeric(literal)) => literal.raw.trim() == "1",
        Some(aim::Expression::StaticMember(member)) => {
            member.property == "COMPONENT"
                && matches!(member.object.as_ref(), aim::Expression::Identifier(root) if root.name == "XComponentType")
        }
        _ => false,
    }
}

/// `XComponent.create`'s module argument: `"<bundleName>/<moduleName>"`.
///
/// Both halves come from the project config, and the reference writes no argument when either is
/// missing (`xcomponent_module_argument`). The module is the one this build compiles, falling
/// back to the lowered file's own module the way `navigation_route` does.
fn xcomponent_module_argument() -> Option<String> {
    let bundle = crate::build::stage::process_component_build::published_project_bundle()?;
    if bundle.is_empty() {
        return None;
    }
    let module = match crate::build::compile::abc_compile::assemble_module() {
        Some(module) => module.to_string(),
        None => crate::build::ets_compile::source_page()
            .and_then(|source| source.split('/').next().map(str::to_string))
            .unwrap_or_default(),
    };
    if module.is_empty() {
        return None;
    }
    Some(format!("{bundle}/{module}"))
}

/// The `GesturePriority` a gesture link opens with (`emit_attribute_own_frame`).
pub(crate) fn gesture_mode(name: &str) -> Option<&'static str> {
    match name {
        "priorityGesture" => Some("High"),
        "parallelGesture" => Some("Parallel"),
        "gesture" => Some("Low"),
        _ => None,
    }
}

/// `.gesture(G)`: the gesture's own chain, wrapped in the runtime's gesture context.
///
/// `emit_gesture` / `emit_gesture_chain` (`process_component_build.rs:2816`, `:2851`):
///
/// ```text
/// globalThis.Gesture.create(GesturePriority.<mode>);
/// <the chain's frames>
/// globalThis.Gesture.pop();
/// ```
///
/// A `GestureGroup(mode, child…)` carries its children as arguments and the reference expands
/// each into its own frame, with the group opening on its mode and closing after the last child
/// (`fixtures/gesture-group`).
pub(crate) fn gesture_statements(
    mode: &str,
    attribute: &aim::FrameAttribute,
) -> Option<Vec<aim::Statement>> {
    let [aim::Expression::Call(chain)] = attribute.arguments.as_slice() else {
        return None;
    };
    let mut out = vec![aim_expr(aim_call(
        aim_member(aim_member(aim_ident("globalThis"), "Gesture"), "create"),
        vec![aim_member(aim_ident("GesturePriority"), mode)],
    ))];
    if is_named(chain, "GestureGroup") && !chain.arguments.is_empty() {
        let mut arguments = chain.arguments.iter();
        let aim::Argument::Expression(group_mode) = arguments.next()? else {
            return None;
        };
        out.push(aim_expr(aim_call(
            aim_member(aim_ident("GestureGroup"), COMPONENT_CREATE_FUNCTION),
            vec![group_mode.clone()],
        )));
        for child in arguments {
            let aim::Argument::Expression(child) = child else {
                return None;
            };
            out.extend(gesture_chain_frame(child)?);
        }
        out.push(pop_statement("GestureGroup"));
    } else {
        out.extend(gesture_chain_frame(&aim::Expression::Call(chain.clone()))?);
    }
    out.push(aim_expr(aim_call(
        aim_member(aim_member(aim_ident("globalThis"), "Gesture"), "pop"),
        Vec::new(),
    )));
    Some(out)
}

/// One frame of a gesture chain: `X.create(…); X.attr(…); X.pop();`.
///
/// The chain is written innermost-first as nested calls — `TapGesture().onAction(…)` lowers to
/// `Call { callee: StaticMember { object: Call { callee: TapGesture }, property: "onAction" } }`
/// — so the links are collected down to the root create call and then written root-first.
fn gesture_chain_frame(expression: &aim::Expression) -> Option<Vec<aim::Statement>> {
    let mut links: Vec<(&str, &[aim::Argument])> = Vec::new();
    let mut current = expression;
    loop {
        let aim::Expression::Call(call) = current else {
            return None;
        };
        match call.callee.as_ref() {
            aim::Expression::Identifier(root) => {
                let mut out = vec![aim_expr(aim_call(
                    aim_member(aim_ident(&root.name), COMPONENT_CREATE_FUNCTION),
                    expressions_of(&call.arguments)?,
                ))];
                for (name, arguments) in links.iter().rev() {
                    out.push(aim_expr(aim_call(
                        aim_member(aim_ident(&root.name), name),
                        expressions_of(arguments)?,
                    )));
                }
                out.push(pop_statement(&root.name));
                return Some(out);
            }
            aim::Expression::StaticMember(member) => {
                links.push((member.property.as_str(), call.arguments.as_slice()));
                current = member.object.as_ref();
            }
            _ => return None,
        }
    }
}

/// A call's arguments as expressions; a spread has no slot in the gesture frame.
fn expressions_of(arguments: &[aim::Argument]) -> Option<Vec<aim::Expression>> {
    arguments
        .iter()
        .map(|argument| match argument {
            aim::Argument::Expression(expression) => Some(expression.clone()),
            aim::Argument::Spread(_) => None,
        })
        .collect()
}

/// `true` when the call's callee is the plain identifier `name`.
fn is_named(call: &aim::CallExpression, name: &str) -> bool {
    matches!(call.callee.as_ref(), aim::Expression::Identifier(identifier) if identifier.name == name)
}

/// One `@Styles` call inlined where it stood: the body's writes on the calling component, with
/// the body's own `animation` link opening and closing a context around the writes that follow
/// it (`emit_style_body`).
fn style_statements(view: &str, chain: &[aim::FrameAttribute]) -> Option<Vec<aim::Statement>> {
    let animation_slot = chain.iter().position(|a| a.name == "animation");
    let mut out = Vec::new();
    if let Some(slot) = animation_slot.filter(|slot| *slot > 0) {
        out.push(aim_expr(aim_call(
            animation_receiver(),
            arguments_of(&chain[slot])?,
        )));
    }
    for (index, attribute) in chain.iter().enumerate() {
        if Some(index) == animation_slot {
            out.push(context_animation_null());
            continue;
        }
        if binds_attribute_function(&attribute.name) {
            return None;
        }
        out.push(aim_expr(aim_call(
            aim_member(aim_ident(view), &attribute.name),
            arguments_of(attribute)?,
        )));
    }
    Some(out)
}

/// One `.stateStyles({ … })` write, as the reference writes it: per state, a `visualState`
/// open, the state's attributes, then a `visualState` close.
///
/// The argument is one object literal whose members are either an inline attribute object
/// (`{ pressed: { opacity: 0.62 } }`) or a `@Styles` reference (`{ normal: this.normalStyle }`);
/// anything else is refused rather than guessed.
fn state_style_statements(
    view: &str,
    attribute: &aim::FrameAttribute,
    tables: &Tables<'_>,
) -> Option<Vec<aim::Statement>> {
    state_style_statements_lookup(view, attribute, &|name| {
        tables
            .style_bodies
            .iter()
            .find(|body| body.name == name)
            .map(|body| body.chain.clone())
    })
}

/// [`state_style_statements`] for a caller whose `@Styles` bodies are a name-keyed map: the
/// `aim_build` construction path holds `Payloads::style_bodies` in that shape, and its `Tables` is
/// a different type from this module's.
///
/// `None` means the argument is not a state list, which leaves the generic attribute write to
/// print it -- the text emitter's own `false` answer.
pub(crate) fn state_style_statements_with(
    view: &str,
    attribute: &aim::FrameAttribute,
    style_bodies: &std::collections::HashMap<String, Vec<aim::FrameAttribute>>,
) -> Option<Vec<aim::Statement>> {
    state_style_statements_lookup(view, attribute, &|name| style_bodies.get(name).cloned())
}

/// The shared body of the two entry points: `style_body` answers a `@Styles` name with the body
/// to inline at the call site.
fn state_style_statements_lookup(
    view: &str,
    attribute: &aim::FrameAttribute,
    style_body: &dyn Fn(&str) -> Option<Vec<aim::FrameAttribute>>,
) -> Option<Vec<aim::Statement>> {
    let arguments = arguments_of(attribute)?;
    let [aim::Expression::Object(states)] = arguments.as_slice() else {
        return None;
    };
    let mut out = Vec::new();
    for state in &states.properties {
        let Some(name) = state.key.as_deref() else {
            return None;
        };
        if !matches!(state.kind, aim::PropertyKind::Init) || state.computed {
            return None;
        }
        let state_name = name.trim_matches(|c| c == '\'' || c == '"');
        out.push(visual_state_open(state_name));
        match state.value.as_ref()? {
            // The mask turns a state body into an object literal of attributes.
            aim::Expression::Object(attributes) => {
                for attribute in &attributes.properties {
                    if !matches!(attribute.kind, aim::PropertyKind::Init) || attribute.computed {
                        return None;
                    }
                    let key = attribute.key.as_deref()?;
                    out.push(aim_expr(aim_call(
                        aim_member(aim_ident(view), key),
                        vec![attribute.value.clone()?],
                    )));
                }
            }
            // `{ normal: this.normalStyle }`: the `@Styles` body is inlined here.
            aim::Expression::StaticMember(member)
                if matches!(*member.object, aim::Expression::This(_)) =>
            {
                let chain = style_body(&member.property)?;
                out.extend(style_statements(view, &chain)?);
            }
            _ => return None,
        }
        out.push(visual_state_close());
    }
    Some(out)
}

/// `ViewStackProcessor.visualState("<state>")`.
fn visual_state_open(state: &str) -> aim::Statement {
    aim_expr(aim_call(
        aim_member(aim_ident("ViewStackProcessor"), "visualState"),
        vec![aim_string(state)],
    ))
}

/// `ViewStackProcessor.visualState()`.
fn visual_state_close() -> aim::Statement {
    aim_expr(aim_call(
        aim_member(aim_ident("ViewStackProcessor"), "visualState"),
        Vec::new(),
    ))
}

fn arguments_of(attribute: &aim::FrameAttribute) -> Option<Vec<aim::Expression>> {
    (attribute.arguments.len() == attribute.argument_count).then(|| attribute.arguments.clone())
}

fn animation_receiver() -> aim::Expression {
    aim_member(aim_member(aim_ident("globalThis"), "Context"), "animation")
}

fn context_animation_null() -> aim::Statement {
    aim_expr(aim_call(
        animation_receiver(),
        vec![aim::Expression::Null(aim::NullLiteral { span: aim_span() })],
    ))
}

// ---------------------------------------------------------------------------
// The frame protocol
// ---------------------------------------------------------------------------

/// `(parent ? parent : this)`: the receiver a `@Builder` body renders into.
fn parent_or_this() -> aim::Expression {
    aim::Expression::Parenthesized(aim::ParenthesizedExpression {
        expression: Box::new(aim::Expression::Conditional(aim::ConditionalExpression {
            test: Box::new(aim_ident("parent")),
            consequent: Box::new(aim_ident("parent")),
            alternate: Box::new(aim_this()),
            span: aim_span(),
        })),
        span: aim_span(),
    })
}

impl Layout<'_> {
    fn receiver(&self) -> aim::Expression {
        match self.receiver {
            Receiver::ParentOrThis => parent_or_this(),
            Receiver::This => aim_this(),
        }
    }
}

fn frame_statement(view: &str, arrow: aim::Expression, layout: Layout<'_>) -> aim::Statement {
    aim_expr(aim_call(
        aim_member(layout.receiver(), "observeComponentCreation2"),
        vec![arrow, aim_ident(view)],
    ))
}

fn pop_statement(view: &str) -> aim::Statement {
    aim_expr(aim_call(aim_member(aim_ident(view), "pop"), Vec::new()))
}

/// The arrow a frame opens with, plus the captured parameter a `@Builder` function adds
/// (`(elmtId, isInitialRender, text = __text__) =>`).
fn frame_arrow(statements: Vec<aim::Statement>, layout: Layout<'_>) -> Option<aim::Expression> {
    let mut params = vec![parameter("elmtId"), parameter("isInitialRender")];
    if let Some(capture) = layout.capture {
        let mut parameter = parameter(capture);
        parameter.default = Some(aim_ident(&format!("__{capture}__")));
        params.push(parameter);
    }
    Some(arrow(params, statements))
}

// ---------------------------------------------------------------------------
// Node constructors
// ---------------------------------------------------------------------------

fn parameter(name: &str) -> aim::Parameter {
    aim::Parameter {
        binding: aim::BindingPattern::Identifier(name.to_string()),
        type_facts: aim::TypeFacts::none(),
        default: None,
        rest: false,
        optional: false,
        accessibility: None,
        readonly: false,
        is_override: false,
        span: aim_span(),
    }
}

fn arrow(params: Vec<aim::Parameter>, statements: Vec<aim::Statement>) -> aim::Expression {
    aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params,
        return_type_facts: aim::TypeFacts::none(),
        body: aim::ArrowBody::Block(aim_block(statements)),
        is_async: false,
        span: aim_span(),
    })
}

fn expr_stmt(expression: aim::Expression) -> aim::Statement {
    aim_expr(expression)
}

fn number(raw: usize) -> aim::Expression {
    aim::Expression::Numeric(aim::NumericLiteral {
        raw: raw.to_string(),
        span: aim_span(),
    })
}

fn boolean(value: bool) -> aim::Expression {
    aim::Expression::Boolean(aim::BooleanLiteral {
        value,
        span: aim_span(),
    })
}

fn variable_const(name: &str, init: aim::Expression) -> aim::Statement {
    aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
        kind: aim::VariableKind::Const,
        declarations: vec![aim::VariableDeclarator {
            binding: aim::BindingPattern::Identifier(name.to_string()),
            type_facts: aim::TypeFacts::none(),
            init: Some(init),
            definite: false,
            span: aim_span(),
        }],
        is_declare: false,
        span: aim_span(),
    }))
}

fn binds_attribute_function(name: &str) -> bool {
    matches!(
        name,
        "attributeModifier" | "contentModifier" | "menuItemContentModifier"
    )
}

const LIST_ITEM: &str = "ListItem";
const COMPONENT_NAVIGATION: &str = "Navigation";
const XCOMPONENT: &str = "XComponent";
const COMPONENT_BUTTON: &str = "Button";
const COMPONENT_CREATE_FUNCTION: &str = "create";
/// `Button`'s block-carrying create (`process_component_build.rs:2756-2764`).
const COMPONENT_CREATE_CHILD_FUNCTION: &str = "createWithChild";
#[cfg(test)]
mod tests {
    use super::*;

    /// Every `const` name in a statement list, nested blocks and arrows included.
    fn collect_const_names(statements: &[aim::Statement], out: &mut Vec<String>) {
        for statement in statements {
            match statement {
                aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
                    for declarator in &declaration.declarations {
                        if let aim::BindingPattern::Identifier(name) = &declarator.binding {
                            out.push(name.clone());
                        }
                        if let Some(init) = &declarator.init {
                            collect_const_names_in_expression(init, out);
                        }
                    }
                }
                aim::Statement::Block(block) => collect_const_names(&block.statements, out),
                aim::Statement::Expression(statement) => {
                    collect_const_names_in_expression(&statement.expression, out);
                }
                _ => {}
            }
        }
    }

    /// The statements a closure's body holds, for the walk above.
    fn collect_const_names_in_expression(expression: &aim::Expression, out: &mut Vec<String>) {
        match expression {
            aim::Expression::Arrow(arrow) => {
                if let aim::ArrowBody::Block(block) = &arrow.body {
                    collect_const_names(&block.statements, out);
                }
            }
            aim::Expression::Call(call) => {
                collect_const_names_in_expression(&call.callee, out);
                for argument in &call.arguments {
                    if let aim::Argument::Expression(argument) = argument {
                        collect_const_names_in_expression(argument, out);
                    }
                }
            }
            _ => {}
        }
    }

    /// A project-declared child written with no arguments is the instance the view stack takes:
    /// the construction, the coordinator's `create`, the params lambda, the generator assignment
    /// and the re-render arm in its `else` branch. A child with arguments would need the
    /// component index's link rewrite, and a dialog child takes the dialog arrow instead, so both
    /// are refused.
    #[test]
    fn a_child_without_arguments_is_the_instance_the_view_stack_takes() {
        let child = aim::Frame {
            view_class: "CreateNewConfig".to_string(),
            construct_params: Vec::new(),
            page: Some("entry/src/main/ets/pages/Index.ets".to_string()),
            line: 19,
            column: 3,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: Vec::new(),
            span: aim_span(),
        };
        let statements = child_statements(
            &child,
            "CreateNewConfig",
            &crate::build::compile::component_index::Meta::default(),
            &tables(&[], &[]),
            Layout::default(),
            false,
        )
        .expect("a child with no arguments is built");
        let aim::Statement::Block(block) = &statements[0] else {
            panic!("the call site is one block");
        };
        let aim::Statement::Expression(statement) = &block.statements[0] else {
            panic!("one observe statement");
        };
        let aim::Expression::Call(observe) = &statement.expression else {
            panic!("the observe call");
        };
        let aim::Expression::StaticMember(observe_member) = observe.callee.as_ref() else {
            panic!("a member call");
        };
        assert_eq!(observe_member.property, "observeComponentCreation2");
        // The second argument is the name object the runtime reports a violation at.
        let aim::Argument::Expression(aim::Expression::Object(name)) = &observe.arguments[1] else {
            panic!("the name object");
        };
        assert_eq!(name.properties[0].key.as_deref(), Some("name"));
        let aim::Argument::Expression(aim::Expression::Arrow(arrow)) = &observe.arguments[0] else {
            panic!("the creation arrow");
        };
        let aim::ArrowBody::Block(body) = &arrow.body else {
            panic!("a block body");
        };
        // `if (isInitialRender) { … } else { update }`: the else arm is the alternate, not a
        // statement after the `if`.
        let aim::Statement::If(branch) = &body.statements[0] else {
            panic!("the branch");
        };
        assert!(
            branch.alternate.is_some(),
            "the re-render arm is the else branch"
        );
        let aim::Statement::Block(consequent) = branch.consequent.as_ref() else {
            panic!("the consequent block");
        };
        let aim::Statement::Declaration(aim::Declaration::Variable(construction)) =
            &consequent.statements[0]
        else {
            panic!("the construction");
        };
        let mut consts = Vec::new();
        collect_const_names(&consequent.statements, &mut consts);
        assert!(
            consts.iter().any(|name| name == "componentCall")
                && consts.iter().any(|name| name == "paramsLambda"),
            "the construction and the params lambda are named: {consts:?}"
        );
        let Some(init) = &construction.declarations[0].init else {
            panic!("the construction has an initializer");
        };
        let aim::Expression::New(new) = init else {
            panic!("`new`");
        };
        assert_eq!(
            new.arguments.len(),
            6,
            "the construction takes six arguments"
        );
        // The coordinate carries the frame's page and position.
        let aim::Expression::Object(coordinate) = &new.arguments[5] else {
            panic!("the coordinate object");
        };
        assert_eq!(
            coordinate.properties[0].key.as_deref(),
            Some("page"),
            "the coordinate starts with the page"
        );
    }

    /// A child written with arguments needs the component index's link rewrite, and a dialog
    /// child takes the dialog arrow; both are refused rather than guessed.
    #[test]
    fn a_child_with_arguments_or_a_dialog_is_refused() {
        let child = aim::Frame {
            view_class: "CreateNewConfig".to_string(),
            construct_params: vec![aim_string("x")],
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: Vec::new(),
            span: aim_span(),
        };
        assert!(
            child_statements(
                &child,
                "CreateNewConfig",
                &crate::build::compile::component_index::Meta::default(),
                &tables(&[], &[]),
                Layout::default(),
                false
            )
            .is_none(),
            "a child with arguments is refused"
        );
        let dialog = crate::build::compile::component_index::Meta {
            is_dialog: true,
            ..Default::default()
        };
        assert!(
            child_statements(
                &aim::Frame {
                    construct_params: Vec::new(),
                    ..child.clone()
                },
                "CreateNewConfig",
                &dialog,
                &tables(&[], &[]),
                Layout::default(),
                false
            )
            .is_none(),
            "a dialog child is refused"
        );
    }

    /// The frame arrow's first statement's call: the `create` call of one construction.
    fn create_call(statements: &[aim::Statement]) -> &aim::CallExpression {
        let aim::Statement::Expression(statement) = &statements[0] else {
            panic!("a frame is one expression statement");
        };
        let aim::Expression::Call(frame) = &statement.expression else {
            panic!("the frame is a call");
        };
        let aim::Argument::Expression(aim::Expression::Arrow(arrow)) = &frame.arguments[0] else {
            panic!("the frame body is an arrow");
        };
        let aim::ArrowBody::Block(body) = &arrow.body else {
            panic!("a block body");
        };
        let aim::Statement::Expression(create) = &body.statements[0] else {
            panic!("the create call is an expression statement");
        };
        let aim::Expression::Call(call) = &create.expression else {
            panic!("the create is a call");
        };
        call
    }

    /// One of the two index flags on `forEachUpdateFunction`: a boolean literal, by value.
    fn flag_is(argument: &aim::Argument, expected: bool) -> bool {
        matches!(
            argument,
            aim::Argument::Expression(aim::Expression::Boolean(literal))
                if literal.value == expected
        )
    }

    fn tables<'a>(extends: &'a [ExtendFn], styles: &'a [StyleFn]) -> Tables<'a> {
        Tables {
            extends,
            styles,
            style_bodies: &[],
            builders: &[],
            objects: &[],
        }
    }

    /// One construction opens with `X.create(…)`, and the frame around it is
    /// `receiver.observeComponentCreation2((elmtId, isInitialRender, …) => { … }, X)`.
    #[test]
    fn a_frame_opens_with_the_create_member_call() {
        let frame = aim::Frame {
            view_class: "Column".to_string(),
            construct_params: Vec::new(),
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: vec![aim::FrameItem::Frame(aim::Frame {
                view_class: "Text".to_string(),
                construct_params: vec![aim_string("x")],
                page: None,
                line: 0,
                column: 0,
                param_generator: None,
                attributes: Vec::new(),
                reuse: None,
                children: Vec::new(),
                span: aim_span(),
            })],
            span: aim_span(),
        };
        let statements = frame_statements(&frame, &tables(&[], &[]), Layout::default(), false)
            .expect("a plain Column body is inside the slice");
        assert_eq!(
            statements.len(),
            4,
            "two frames, two pops: `Text` is not atomic in this table"
        );
        let aim::Statement::Expression(statement) = &statements[0] else {
            panic!("a frame is one expression statement");
        };
        let aim::Expression::Call(call) = &statement.expression else {
            panic!("the frame is a call");
        };
        let aim::Expression::StaticMember(member) = call.callee.as_ref() else {
            panic!("`observeComponentCreation2` is a member call");
        };
        assert_eq!(member.property, "observeComponentCreation2");
        let aim::Argument::Expression(aim::Expression::Arrow(arrow)) = &call.arguments[0] else {
            panic!("the frame body is an arrow");
        };
        let aim::ArrowBody::Block(body) = &arrow.body else {
            panic!("the arrow has a block body");
        };
        // `Column.create()` is a **member** call: the reference loads the component object and
        // calls `create` on it (`ldobjbyname "create"; callthis0withname "create"`), not a free
        // function call. Measured: `fixtures/builder-for-each`, whose `ForEach.create()` was the
        // one byte difference this batch fixed.
        let aim::Statement::Expression(first) = &body.statements[0] else {
            panic!("the first statement is an expression");
        };
        let aim::Expression::Call(create) = &first.expression else {
            panic!("`create` is a call");
        };
        let aim::Expression::StaticMember(create_member) = create.callee.as_ref() else {
            panic!("`Column.create` is a member call");
        };
        assert_eq!(create_member.property, "create");
        let aim::Expression::Identifier(target) = create_member.object.as_ref() else {
            panic!("the object is the component name");
        };
        assert_eq!(target.name, "Column");
    }

    /// Two shapes whose rule is read off the emitter rather than the corpus
    /// (`process_component_build.rs::create_method` / `::binds_attribute_function`), so the
    /// construction is pinned here where no fixture reaches it:
    ///
    /// * `Button { … }` opens with `Button.createWithChild(…)` and pops;
    /// * `contentModifier` / `attributeModifier` / `menuItemContentModifier` are written
    ///   `<component>.<attr>.bind(this)(…)`.
    #[test]
    fn a_button_block_and_a_bound_modifier_follow_the_emitter() {
        let button = aim::Frame {
            view_class: "Button".to_string(),
            construct_params: vec![aim_string("ok")],
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: vec![aim::FrameItem::Frame(aim::Frame {
                view_class: "Text".to_string(),
                construct_params: vec![aim_string("x")],
                page: None,
                line: 0,
                column: 0,
                param_generator: None,
                attributes: Vec::new(),
                reuse: None,
                children: Vec::new(),
                span: aim_span(),
            })],
            span: aim_span(),
        };
        let statements = frame_statements(&button, &tables(&[], &[]), Layout::default(), false)
            .expect("a block-carrying Button is inside the slice");
        let create = create_call(&statements);
        let aim::Expression::StaticMember(member) = create.callee.as_ref() else {
            panic!("`Button.createWithChild` is a member call");
        };
        assert_eq!(member.property, "createWithChild");
        assert!(statements.iter().any(|statement| matches!(
            statement,
            aim::Statement::Expression(statement)
                if matches!(&statement.expression, aim::Expression::Call(call)
                    if matches!(call.callee.as_ref(), aim::Expression::StaticMember(member)
                        if member.property == "pop"))
        )));

        // A `Button` with no children cannot tell `{}` from no block, and the two differ here.
        let childless = aim::Frame {
            children: Vec::new(),
            ..button.clone()
        };
        assert!(
            frame_statements(&childless, &tables(&[], &[]), Layout::default(), false).is_none(),
            "a childless Button is refused rather than guessed"
        );

        // `Text('x').contentModifier(this.m)`: the attribute function is bound to the instance.
        let modified = aim::Frame {
            view_class: "Text".to_string(),
            construct_params: vec![aim_string("x")],
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: vec![aim::FrameAttribute {
                name: "contentModifier".to_string(),
                argument_count: 1,
                arguments: vec![aim_member(aim_this(), "m")],
                span: aim_span(),
            }],
            reuse: None,
            children: Vec::new(),
            span: aim_span(),
        };
        let statements = frame_statements(&modified, &tables(&[], &[]), Layout::default(), false)
            .expect("the modifier family is inside the slice");
        let aim::Statement::Expression(statement) = &statements[0] else {
            panic!("the frame is one expression statement");
        };
        let aim::Expression::Call(frame_call) = &statement.expression else {
            panic!("the frame is a call");
        };
        let aim::Argument::Expression(aim::Expression::Arrow(arrow)) = &frame_call.arguments[0]
        else {
            panic!("the frame body is an arrow");
        };
        let aim::ArrowBody::Block(body) = &arrow.body else {
            panic!("a block body");
        };
        // The arrow's statements are the create call first, then the attribute writes.
        let bind = body
            .statements
            .iter()
            .find_map(|statement| match statement {
                aim::Statement::Expression(statement) => match &statement.expression {
                    aim::Expression::Call(bound) => match bound.callee.as_ref() {
                        aim::Expression::Call(bind) => Some(bind),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .expect("the bound attribute write");
        let aim::Expression::StaticMember(bind_member) = bind.callee.as_ref() else {
            panic!("`bind` is a member call");
        };
        assert_eq!(bind_member.property, "bind");
        assert!(
            matches!(
                &bind.arguments[..],
                [aim::Argument::Expression(aim::Expression::This(_))]
            ),
            "`bind(this)` binds the component instance"
        );
        assert!(matches!(
            bind_member.object.as_ref(),
            aim::Expression::StaticMember(member) if member.property == "contentModifier"
        ));
    }

    /// `XComponent` is the one component whose own argument decides its container-ness
    /// (`isXComponentContainer`): the container form opens and closes a child frame, the surface
    /// form keeps its block and never pops. Both forms also take the project module as a second
    /// `create` argument.
    #[test]
    fn an_xcomponent_reads_its_container_from_its_own_argument() {
        let frame = |kind: &str| aim::Frame {
            view_class: "XComponent".to_string(),
            construct_params: vec![aim::Expression::Object(aim::ObjectExpression {
                properties: vec![aim::ObjectProperty {
                    kind: aim::PropertyKind::Init,
                    key: Some("type".to_string()),
                    computed: false,
                    value: Some(aim_string(kind)),
                    method: false,
                    shorthand: false,
                    span: aim_span(),
                }],
                span: aim_span(),
            })],
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: Vec::new(),
            span: aim_span(),
        };
        let surface = frame_statements(
            &frame("surface"),
            &tables(&[], &[]),
            Layout::default(),
            false,
        )
        .expect("an XComponent surface is inside the slice");
        assert!(
            !surface.iter().any(|statement| matches!(
                statement,
                aim::Statement::Expression(statement)
                    if matches!(&statement.expression, aim::Expression::Call(call)
                        if matches!(call.callee.as_ref(), aim::Expression::StaticMember(member)
                            if member.property == "pop"))
            )),
            "the surface form is atomic and never pops"
        );
        let container = frame_statements(
            &frame("component"),
            &tables(&[], &[]),
            Layout::default(),
            false,
        )
        .expect("an XComponent container is inside the slice");
        assert!(
            container.iter().any(|statement| matches!(
                statement,
                aim::Statement::Expression(statement)
                    if matches!(&statement.expression, aim::Expression::Call(call)
                        if matches!(call.callee.as_ref(), aim::Expression::StaticMember(member)
                            if member.property == "pop"))
            )),
            "the container form closes the child frame it opens"
        );
    }

    /// A `ListItem` at the root of a loop's item generator is the deep render triple, and one
    /// outside a loop is refused (there is no other form this walker builds).
    #[test]
    fn a_list_item_inside_a_loop_is_the_deep_render_triple() {
        let list_item = aim::FrameItem::Frame(aim::Frame {
            view_class: "ListItem".to_string(),
            construct_params: Vec::new(),
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: vec![aim::FrameItem::Frame(aim::Frame {
                view_class: "Text".to_string(),
                construct_params: vec![aim_string("x")],
                page: None,
                line: 0,
                column: 0,
                param_generator: None,
                attributes: Vec::new(),
                reuse: None,
                children: Vec::new(),
                span: aim_span(),
            })],
            span: aim_span(),
        });
        let loop_ = aim::FrameLoop {
            kind: aim::FrameLoopKind::ForEach,
            source: aim_ident("items"),
            item: "item".to_string(),
            index: None,
            index_type_facts: aim::TypeFacts::none(),
            key: None,
            attributes: Vec::new(),
            body: vec![list_item.clone()],
            span: aim_span(),
        };
        let statements = loop_statements(&loop_, &tables(&[], &[]), Layout::default())
            .expect("a ListItem root is the deep render form");
        let aim::Statement::Expression(statement) = &statements[0] else {
            panic!("the loop frame is one expression statement");
        };
        let aim::Expression::Call(frame_call) = &statement.expression else {
            panic!("the loop frame is a call");
        };
        let aim::Argument::Expression(aim::Expression::Arrow(arrow)) = &frame_call.arguments[0]
        else {
            panic!("the frame body is an arrow");
        };
        let aim::ArrowBody::Block(body) = &arrow.body else {
            panic!("a block body");
        };
        // The triple sits inside the item generator's own block, so the names are collected
        // through the nested statements and arrows.
        let mut consts: Vec<String> = Vec::new();
        collect_const_names(&body.statements, &mut consts);
        assert!(
            consts.iter().any(|name| name == "itemCreation")
                && consts.iter().any(|name| name == "deepRenderFunction"),
            "the triple's arrows are declared: {consts:?}"
        );
        // Outside a loop the same frame has no form this walker builds.
        assert!(
            frame_statements(
                match &list_item {
                    aim::FrameItem::Frame(frame) => frame,
                    _ => unreachable!(),
                },
                &tables(&[], &[]),
                Layout::default(),
                false
            )
            .is_none(),
            "a childless ListItem outside a loop is refused"
        );
    }

    /// `build()` and a struct `@Builder` method render on `this`; only a file-level
    /// `@Builder function` renders into its caller's stack (`(parent ? parent : this)`).
    #[test]
    fn the_receiver_follows_the_body_it_belongs_to() {
        let frame = aim::Frame {
            view_class: "Column".to_string(),
            construct_params: Vec::new(),
            page: None,
            line: 0,
            column: 0,
            param_generator: None,
            attributes: Vec::new(),
            reuse: None,
            children: Vec::new(),
            span: aim_span(),
        };
        let frame_call = |layout: Layout<'_>| {
            let statements =
                frame_statements(&frame, &tables(&[], &[]), layout, false).expect("a plain Column");
            let aim::Statement::Expression(statement) = &statements[0] else {
                panic!("a frame is one expression statement");
            };
            let aim::Expression::Call(call) = &statement.expression else {
                panic!("the frame is a call");
            };
            let aim::Expression::StaticMember(member) = call.callee.as_ref() else {
                panic!("the observe call is a member call");
            };
            member.object.as_ref().clone()
        };
        // `build()` / struct builder method.
        assert!(matches!(
            frame_call(Layout::default()),
            aim::Expression::This(_)
        ));
        // File-level `@Builder function`.
        assert!(matches!(
            frame_call(Layout {
                capture: None,
                receiver: Receiver::ParentOrThis,
            }),
            aim::Expression::Parenthesized(_)
        ));
    }

    /// The key generator travels as the **arrow**, and the two flags after it say which side
    /// reads the index (`emit_for_each`'s `item_uses_index, key_uses_index`).
    #[test]
    fn the_key_generator_travels_as_the_arrow() {
        let key = aim::Expression::Arrow(aim::ArrowFunctionExpression {
            params: vec![parameter("item")],
            return_type_facts: aim::TypeFacts::none(),
            body: aim::ArrowBody::Expression(Box::new(aim_ident("item"))),
            is_async: false,
            span: aim_span(),
        });
        let loop_ = aim::FrameLoop {
            kind: aim::FrameLoopKind::ForEach,
            source: aim_ident("items"),
            item: "item".to_string(),
            index: None,
            index_type_facts: aim::TypeFacts::none(),
            key: Some(key),
            attributes: Vec::new(),
            body: Vec::new(),
            span: aim_span(),
        };
        let statements = loop_statements(&loop_, &tables(&[], &[]), Layout::default())
            .expect("a key generator with a plain arrow is inside the slice");
        let aim::Statement::Expression(statement) = &statements[0] else {
            panic!("the loop frame is one expression");
        };
        let aim::Expression::Call(frame_call) = &statement.expression else {
            panic!("the frame is a call");
        };
        let aim::Argument::Expression(aim::Expression::Arrow(arrow)) = &frame_call.arguments[0]
        else {
            panic!("the frame body is an arrow");
        };
        let aim::ArrowBody::Block(body) = &arrow.body else {
            panic!("a block body");
        };
        let update = body
            .statements
            .iter()
            .find_map(|statement| match statement {
                aim::Statement::Expression(statement) => match &statement.expression {
                    aim::Expression::Call(call) => match call.callee.as_ref() {
                        aim::Expression::StaticMember(member)
                            if member.property == "forEachUpdateFunction" =>
                        {
                            Some(call)
                        }
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .expect("the update call");
        let aim::Expression::StaticMember(member) = update.callee.as_ref() else {
            panic!("the update call is a member call");
        };
        assert_eq!(member.property, "forEachUpdateFunction");
        assert_eq!(
            update.arguments.len(),
            6,
            "elmtId, source, generator, key, two flags"
        );
        // The key is the arrow itself: its parameters are what make it a generator.
        let aim::Argument::Expression(aim::Expression::Arrow(key_arrow)) = &update.arguments[3]
        else {
            panic!("the key argument is the arrow");
        };
        assert_eq!(key_arrow.params.len(), 1);
        assert!(
            flag_is(&update.arguments[4], false),
            "the item generator declares no index"
        );
        assert!(
            flag_is(&update.arguments[5], false),
            "the key generator declares no index either"
        );
    }
}
