//! The build pass: a component's `build()` body into `aim::FrameItem` nodes.
//!
//! `process_component_build.rs` turns a `build()` body into a nested sequence of
//! `observeComponentCreation2` calls: one frame per component construction, one
//! `If.create()`/`If.pop()` pair per `if`, one `ForEach`/`LazyForEach` pair per loop, the
//! `Repeat` frame, and the `__Common__` frame an attribute chain on a child opens. AIM models
//! those shapes as [`aim::FrameItem`], and a child block is the same list one level down -- a
//! tree, not a flattened sequence.
//!
//! # What the reference writes, and which AIM field holds it
//!
//! | the reference writes | the reference reads | AIM |
//! |---|---|---|
//! | `observeComponentCreation2(() => { … }, { name: "X" })` (`:1401`) | `emit_child` | [`aim::Frame`] |
//! | `let componentCall = new X(…, { page, line, col })` (`:1406`) | `child_construction_head`, `child_params`, `node.line`/`node.col`, `page` | `view_class`, `construct_params`, `page`, `line`, `column` |
//! | `__Common__.create(); __Common__.width(1); … __Common__.pop()` (`emit_common_frame`, `:1010-1043`) | the child's attribute chain | `attributes` ([`aim::FrameAttribute`]), chain order |
//! | `createRecycle(componentCall, group, reuseId)` (`emit_recyclable_child`, `:1051`) | the `.reuseId` / `.reuse` link | `reuse` |
//! | `If.create(); … If.pop()` (`emit_if`) | `UiItem::If` | [`aim::FrameIf`] |
//! | `ForEach.create(); … ForEach.pop()` / `LazyForEach…` (`emit_for_each`, `emit_lazy_for_each`) | `UiItem::ForEach` / `LazyForEach` | [`aim::FrameLoop`] |
//! | the `Repeat` frame (`emit_repeat`) | `UiItem::Repeat` | [`aim::FrameRepeat`] |
//! | `let paramsLambda = () => { return { … } }` (`:963`) | `child_params`' accessor spelling | `param_generator` |
//! | anything else the body holds | `UiItem::Raw` | [`aim::FrameItem::Statement`] |
//!
//! # Read here, and deliberately not read
//!
//! Every shape above except two is read from the tree. The two exceptions are registered
//! rather than guessed:
//!
//! * **the `paramsLambda` body.** The two spellings of the construct parameters differ only
//!   for `@Link` members: the constructor takes the parent's **backstore** and the lambda takes
//!   its **accessor** (`child_params`, `:5580-5600`, `rewrite_bindings`). Which members are
//!   `@Link` is the **component index**'s answer for the *constructed* component
//!   (`Meta::link_fields`), not this file's, and `ets2aim` holds no component index. The frame
//!   therefore keeps `params: Vec::new()` -- the lambda takes no parameters, which is the whole
//!   truth about its parameter list -- and `body: None`.
//! * **the attribute arguments.** The facade's attribute payload answers the name, the argument
//!   **count** and the range (`ast::shape:938-962`), not the argument expressions, so
//!   [`aim::FrameAttribute`] keeps the two it can answer. The expressions need a facade
//!   accessor beside `BuilderAttribute::argument_count` (`query::ui::Attribute` has the same
//!   limit, which is why rule #30 only asks about the count).
//!
//! # Coordinates
//!
//! Every frame's `line`/`column` is the construction name's position in `source`, which is what
//! the reference writes into `{ page, line, col }`. This pass parses `source` itself -- not the
//! masked or widened text -- so every span inside `construct_params` is the file's own and no
//! column shift applies (`process_component_build`'s `position_of` subtracts the shift the
//! masked reader needs, and the typed path publishes none).
//!
//! # One reading
//!
//! The typed tree is the only reader. The masked-text reading and the `oxc` visitor that stood
//! beside it are gone with X5, so a body the grammar cannot read answers no items instead of a
//! second spelling -- and a statement the shared lowering refuses is dropped rather than carried
//! as text (AIM has no text carrier for it; the item is outside the slice either way).

use crate::aim::node as aim;
use crate::build::stage::utils::ComponentInfo;
use crate::syntax::ast::{
    Argument, ArrowBody, BuilderStatement, Expr, ExprTail, ExprTailKind, IfStatement, Item, Items,
    StatementShape, SyntaxTree,
};
use crate::syntax::query::ui::{Attribute as ViewAttribute, UiViews, View};

use super::frontend::typed_input::TypedInput;
use super::frontend::AstInput as _;
use super::span_at;

/// A declarative body (`@Builder` function, an `if` arm, a struct member's builder body) as AIM
/// items -- the same reader [`build_body`] uses, for a caller that already holds the tree.
pub(crate) fn body_items(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    block: &crate::syntax::ast::BlockStatement,
) -> Vec<aim::FrameItem> {
    frame_items(input, source, views, block.items())
}

/// The `build()` body of one component, item by item.
///
/// Empty for a struct without `build()`, for a file the grammar had to recover (a recovered
/// region has no semantic reading, `TYPED-AST-DESIGN` §2.4), and for a struct the query cannot
/// find at the offset the component reader reports.
pub(super) fn build_body(info: &ComponentInfo, source: &str) -> Vec<aim::FrameItem> {
    build_items(source, info.declaration_offset)
}

/// The same read keyed by the offset alone, which is what a gate walks the corpus with: the
/// component reader's `declaration_offset` is the only identity a body has.
fn build_items(source: &str, declaration_offset: usize) -> Vec<aim::FrameItem> {
    let Ok(tree) = SyntaxTree::parse(source) else {
        return Vec::new();
    };
    if !tree.errors().is_empty() {
        return Vec::new();
    }
    let Some(body) = crate::syntax::query::build::build_body(&tree, declaration_offset) else {
        return Vec::new();
    };
    let views = UiViews::of(&tree);
    let input = TypedInput::new(&tree);
    frame_items(&input, source, &views, body.items())
}

// ---------------------------------------------------------------------------
// One statement at a time
// ---------------------------------------------------------------------------

/// A block's statements as items: a body's own list and a nested block go through the same one.
fn frame_items(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    items: Items,
) -> Vec<aim::FrameItem> {
    let mut out = Vec::new();
    for item in items {
        out.extend(frame_item(input, source, views, &item));
    }
    out
}

/// One statement as the items it stands for.
///
/// A declarative statement is one item; anything else is the shared lowering's statement, which
/// is how a plain `this.method()` or a local declaration in a build body travels. A statement
/// that is neither is outside the slice and contributes nothing.
fn frame_item(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    item: &Item,
) -> Vec<aim::FrameItem> {
    if let Some(shape) = item.statement_shape() {
        match &shape {
            // `Column() { … }` -- the declarative spelling with a child block.
            StatementShape::Builder(statement) => {
                return frame_of_builder(input, source, views, statement)
                    .map(|frame| vec![aim::FrameItem::Frame(frame)])
                    .unwrap_or_default();
            }
            // `if (cond) { … } else …`.
            StatementShape::If(statement) => {
                let (start, end) = item.span();
                let span = span_at(start, end.saturating_sub(start));
                return vec![aim::FrameItem::If(frame_of_if(
                    input, source, views, statement, span,
                ))];
            }
            // A bare block: the reference emits its statements where it stands.
            StatementShape::Block(block) => {
                return frame_items(input, source, views, block.items());
            }
            // A call chain: a construction without a block, a loop, or `Repeat`.
            StatementShape::Expression(statement) => {
                if let Some(expression) = statement.expression() {
                    if let Some(looped) = frame_of_loop(input, source, views, &expression) {
                        return vec![looped];
                    }
                    if let Some(repeat) = frame_of_repeat(input, source, views, &expression) {
                        return vec![aim::FrameItem::Repeat(repeat)];
                    }
                    if let Some(frame) = frame_of_chain(input, source, views, &expression) {
                        return vec![aim::FrameItem::Frame(frame)];
                    }
                }
            }
            _ => {}
        }
    }
    super::frontend::lower_statement(input, source, item.clone())
        .map(aim::FrameItem::Statement)
        .into_iter()
        .collect()
}

// ---------------------------------------------------------------------------
// A construction: `Column() { … }` and `Text('x')`
// ---------------------------------------------------------------------------

/// A construction written **with** a child block -- the grammar's `builder_statement`.
fn frame_of_builder(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    statement: &BuilderStatement,
) -> Option<aim::Frame> {
    let name = statement.name()?;
    let (start, _) = statement.span();
    let children = statement
        .block()
        .map(|block| frame_items(input, source, views, block.statements()))
        .unwrap_or_default();
    Some(frame_at(
        input,
        source,
        name,
        start,
        lower_arguments(input, source, &statement.arguments()),
        view_at(views, start),
        children,
    ))
}

/// A construction written **without** a block (`Text('x')`, `ReusableChild().reuseId('a')`).
///
/// `None` for a call chain whose head is not a plain name (`this.foo()`, `a[i]()`): those are
/// method calls, never a child component. The same guard `query::ui`'s chain reader applies, and
/// the same reason: the declarative grammar's child is an identifier.
fn frame_of_chain(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    expression: &Expr,
) -> Option<aim::Frame> {
    let chain = Chain::of(expression)?;
    let written = chain.construct_arguments()?;
    // ArkUI's guarded spelling writes the child block as a trailing arrow
    // (`Column(() => { … })`) instead of a trailing block; the emitter rewrites that spelling
    // into a block before it reads the tree, so the AIM reader answers the same tree.
    let (written, children) =
        split_child_callback(input, source, views, &chain.component, written)?;
    let construct_params = lower_written(input, source, &written);
    let view = view_at(views, chain.start);
    Some(frame_at(
        input,
        source,
        chain.component,
        chain.start,
        construct_params,
        view,
        children,
    ))
}

/// Split a construction's written arguments at its **child callback**.
///
/// The guarded spelling of a child block is a trailing arrow — `Column(() => { … })`,
/// `List({ space: 4 }, () => { … })` — which the emitter's child-block rewrite turns into a block
/// before the tree is read. The arrow's block is therefore the frame's children and the arrow is
/// **not** one of the construction's arguments. A loop's callback is not a child block
/// (`ForEach(source, (item) => { … })` is the item generator) and `Repeat` has its own shape, so
/// both keep their arguments untouched.
fn split_child_callback(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    name: &str,
    written: Vec<Argument>,
) -> Option<(Vec<Argument>, Vec<aim::FrameItem>)> {
    if matches!(name, "ForEach" | "LazyForEach" | "Repeat") {
        return Some((written, Vec::new()));
    }
    let Some(Argument::Expression(last)) = written.last() else {
        return Some((written, Vec::new()));
    };
    let Some(parts) = last.tree().atom().and_then(|atom| atom.arrow_parts()) else {
        return Some((written, Vec::new()));
    };
    let Some(ArrowBody::Block(block)) = parts.body() else {
        return Some((written, Vec::new()));
    };
    let children = frame_items(input, source, views, block.items());
    let mut arguments = written;
    arguments.pop();
    Some((arguments, children))
}

/// Assemble the frame from the parts every construction spelling answers, so the two spellings
/// cannot produce different nodes from the same source.
fn frame_at(
    input: &TypedInput<'_>,
    source: &str,
    view_class: String,
    start: usize,
    construct_params: Vec<aim::Expression>,
    view: Option<&View>,
    children: Vec<aim::FrameItem>,
) -> aim::Frame {
    let (line, column) = position_of(source, start, 1);
    let span = span_at(start, view_class.len());
    let (attributes, reuse) = attributes_of(input, source, view);
    aim::Frame {
        view_class,
        construct_params,
        // `crate::build::ets_compile::source_page()` in the reference: the frame records the
        // page path only when a compile is running.
        page: crate::build::ets_compile::source_page(),
        line: line as u32,
        column: column as u32,
        // `let paramsLambda = () => { … }` takes no parameters; its body is the one payload this
        // pass does not read (see the module docs).
        param_generator: Some(aim::ParamGenerator {
            params: Vec::new(),
            body: None,
            span,
        }),
        attributes,
        reuse,
        children,
        span,
    }
}

/// Split a chain into the `__Common__` attributes and the recycle key.
///
/// `emit_common_frame` skips `reuseId` (it is the key the recycle container reports, not an
/// attribute write) and `animation` (the animation frame carries it); the list keeps the chain
/// in source order and leaves the routing decision -- `emit_attribute_own_frame` gives a
/// gesture / style link a frame of its own -- to the emitter that makes it.
fn attributes_of(
    input: &TypedInput<'_>,
    source: &str,
    view: Option<&View>,
) -> (Vec<aim::FrameAttribute>, Option<aim::FrameAttribute>) {
    let Some(view) = view else {
        return (Vec::new(), None);
    };
    let mut attributes: Vec<aim::FrameAttribute> = Vec::new();
    let mut reuse: Option<aim::FrameAttribute> = None;
    for attribute in view.attributes() {
        let node = frame_attribute(input, source, attribute);
        match attribute.name() {
            "reuseId" | "reuse" => reuse = Some(node),
            _ => attributes.push(node),
        }
    }
    (attributes, reuse)
}

/// One link of a chain as AIM's frame attribute: `query::ui` answers the name, the count and the
/// range, the façade answers the argument expressions, and `payload` lowers them -- the same
/// conversion an `@Extend` block uses.
fn frame_attribute(
    input: &TypedInput<'_>,
    source: &str,
    attribute: &ViewAttribute,
) -> aim::FrameAttribute {
    super::payload::attribute_of_view(input, source, attribute)
}

/// The `View` whose construction starts at `start`: `query::ui` already answers the chain of a
/// construction in both spellings, so this pass reads the names, counts and ranges from it
/// instead of pairing `Member`/`Call` steps a second time.
fn view_at(views: &UiViews, start: usize) -> Option<&View> {
    views.all().iter().find(|view| view.start() == start)
}

// ---------------------------------------------------------------------------
// `if` / `else if` / `else`
// ---------------------------------------------------------------------------

fn frame_of_if(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    statement: &IfStatement,
    span: aim::AimSpan,
) -> aim::FrameIf {
    let mut branches: Vec<aim::FrameBranch> = Vec::new();
    extend_branches(input, source, views, statement, span, &mut branches);
    aim::FrameIf { branches, span }
}

/// One branch, then the alternate: another `if` is the next `else if` branch, anything else is
/// the final `else` (`process_component_build`'s `UiBranch` list keeps the same order).
fn extend_branches(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    statement: &IfStatement,
    if_span: aim::AimSpan,
    branches: &mut Vec<aim::FrameBranch>,
) {
    let condition = statement
        .test()
        .and_then(|test| lower_expression(input, source, &test));
    let body = statement
        .consequent()
        .map_or_else(Vec::new, |item| frame_item(input, source, views, &item));
    let span = statement
        .test()
        .map_or(if_span, |test| span_of_pair(test.span()));
    branches.push(aim::FrameBranch {
        condition,
        body,
        span,
    });
    let Some(alternate) = statement.alternate() else {
        return;
    };
    match alternate.statement_shape() {
        Some(StatementShape::If(next)) => {
            extend_branches(input, source, views, &next, if_span, branches);
        }
        _ => {
            let (start, end) = alternate.span();
            let span = span_at(start, end.saturating_sub(start));
            branches.push(aim::FrameBranch {
                condition: None,
                body: frame_item(input, source, views, &alternate),
                span,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// `ForEach` / `LazyForEach`
// ---------------------------------------------------------------------------

/// `ForEach(source, (item, index) => { … }, (item, index) => key)` and the `LazyForEach`
/// spelling. `None` for any other call chain.
fn frame_of_loop(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    expression: &Expr,
) -> Option<aim::FrameItem> {
    let chain = Chain::of(expression)?;
    let kind = match chain.component.as_str() {
        "ForEach" => aim::FrameLoopKind::ForEach,
        "LazyForEach" => aim::FrameLoopKind::LazyForEach,
        _ => return None,
    };
    let written = chain.construct_arguments()?;
    let source_expression = match written.first()? {
        Argument::Expression(expression) => lower_expression(input, source, expression)?,
        Argument::Spread(_) => return None,
    };
    let (item, index, index_type_facts, body) =
        loop_generator(input, source, views, written.get(1)?)?;
    let key = match written.get(2) {
        Some(Argument::Expression(expression)) => key_generator(input, source, expression),
        _ => None,
    };
    let span = span_at(chain.start, chain.component.len());
    Some(aim::FrameItem::Loop(aim::FrameLoop {
        kind,
        source: source_expression,
        item,
        index,
        key,
        index_type_facts,
        // The loop's own attribute calls (`ForEach(…).onMove(…)`) stay inside its frame: the
        // reference writes them after `ForEach.create()` and before the item generator.
        attributes: attributes_of(input, source, view_at(views, chain.start)).0,
        body,
        span,
    }))
}

/// The item generator's binding names and body: `(item, index) => { … }`.
fn loop_generator(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    written: &Argument,
) -> Option<(String, Option<String>, aim::TypeFacts, Vec<aim::FrameItem>)> {
    let Argument::Expression(expression) = written else {
        return None;
    };
    let parts = expression.tree().atom()?.arrow_parts()?;
    let params = parts.params();
    let item = params.first()?.name()?;
    let index = params.get(1).and_then(|param| param.name());
    // The annotation the source wrote (`index: number`), as facts: the descriptor is that
    // function's answer for the same bytes, the same conversion the parameter lists use
    // (`frontend::typed_input::type_facts_of_ty`).
    let index_type_facts = match params.get(1).and_then(|param| param.type_annotation()) {
        Some(ty) => aim::TypeFacts {
            descriptor: Some(crate::aim::types::descriptor_from_text(&ty.text())),
            references: ty.qualified_roots(),
        },
        None => aim::TypeFacts::none(),
    };
    let ArrowBody::Block(block) = parts.body()? else {
        return None;
    };
    Some((
        item,
        index,
        index_type_facts,
        frame_items(input, source, views, block.items()),
    ))
}

/// The key generator's expression: `(item, index) => item.id`.
///
/// The **arrow**, not its body: the reference hands the generator to
/// `forEachUpdateFunction`/`forEachUpdateFunction`'s key slot as a closure (`definefunc`), and its
/// parameters are what say whether the key side reads the index. Lowering only the body would
/// leave `item.id` referring to a binding the call site does not have.
fn key_generator(
    input: &TypedInput<'_>,
    source: &str,
    expression: &Expr,
) -> Option<aim::Expression> {
    expression.tree().atom()?.arrow_parts()?;
    lower_expression(input, source, expression)
}

// ---------------------------------------------------------------------------
// `Repeat<T>(source).each(…)`
// ---------------------------------------------------------------------------

/// `Repeat<T>(source).each((item, index) => { … })` -- the reference's `processRepeatComponent`:
/// one frame whose `each` / `template` callback bodies are build bodies.
fn frame_of_repeat(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    expression: &Expr,
) -> Option<aim::FrameRepeat> {
    let chain = Chain::of(expression)?;
    if chain.component != "Repeat" {
        return None;
    }
    let source_arguments = chain
        .construct_arguments()?
        .iter()
        .filter_map(|argument| match argument {
            Argument::Expression(expression) => lower_expression(input, source, expression),
            Argument::Spread(_) => None,
        })
        .collect();
    Some(aim::FrameRepeat {
        source: source_arguments,
        links: repeat_links(input, source, views, &chain),
        span: span_at(chain.start, chain.component.len()),
    })
}

/// The `Member` + `Call` pairs after the `Repeat(…)` call, in source order. A callback body is a
/// build body; every other link keeps its lowered arguments.
fn repeat_links(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    chain: &Chain,
) -> Vec<aim::FrameRepeatLink> {
    let mut links: Vec<aim::FrameRepeatLink> = Vec::new();
    let mut index = chain.call_index + 1;
    while index + 1 < chain.tails.len() {
        let member = &chain.tails[index];
        if member.kind() != ExprTailKind::Member {
            break;
        }
        let Some(name) = member.member_name() else {
            break;
        };
        let call = &chain.tails[index + 1];
        if call.kind() != ExprTailKind::Call {
            break;
        }
        let body = if name == "each" || name == "template" {
            callback_body(input, source, views, call)
        } else {
            None
        };
        let arguments = if body.is_some() {
            Vec::new()
        } else {
            call.call_arguments()
                .iter()
                .filter_map(|argument| lower_expression(input, source, argument))
                .collect()
        };
        links.push(aim::FrameRepeatLink {
            name,
            body,
            arguments,
            // The link's own range: the `.` through the end of its arguments (`query::ui`'s
            // `Attribute::span` is the same pair for an attribute).
            span: aim::AimSpan::new(member.node().start() as u32, call.node().end() as u32),
        });
        index += 2;
    }
    links
}

/// A `Repeat` callback's body: `(item, index) => { … }` as build items.
fn callback_body(
    input: &TypedInput<'_>,
    source: &str,
    views: &UiViews,
    call: &ExprTail,
) -> Option<Vec<aim::FrameItem>> {
    let written = call.arguments();
    let Argument::Expression(expression) = written.first()? else {
        return None;
    };
    let parts = expression.tree().atom()?.arrow_parts()?;
    let ArrowBody::Block(block) = parts.body()? else {
        return None;
    };
    // A `Repeat` callback body is a build body one level down: the same reader, the same file's
    // views (a construction in the callback is a construction of this file).
    Some(frame_items(input, source, views, block.items()))
}

// ---------------------------------------------------------------------------
// Shared: chain reading, argument lowering, positions
// ---------------------------------------------------------------------------

/// A call chain whose head is an identifier: the construction (`A(…)`, `Names.Card(…)`), its
/// written arguments, and every step after them.
///
/// The structure is the emitter's own chain rule (`process_component_build::typed_ui::
/// component_chain`), which is what makes the frame tree and the emitter's `UiItem` tree agree:
///
/// * `head ( args )` -- the construction;
/// * `head ( args ) .name ( args ) …` -- the links after it are attributes;
/// * `head . property ( args )` -- a namespace-qualified child: the qualified name is the
///   component and the call is the construction (`fixtures/_namespace-import-child`). A chain
///   with anything after that call is outside the rule, exactly as the emitter's reader has it;
/// * anything else (`this.foo()`, `a[i]()`, `(f)()`) is **not** a construction: the head is not
///   an identifier, so the statement is a plain statement.
struct Chain {
    /// The component's name as the construction spells it: `Column`, `Names.Card`, `console.info`.
    component: String,
    /// The construction name's byte offset, which is the frame's anchor.
    start: usize,
    /// Which tail is the construction's own call: `0`, or `1` for the qualified spelling
    /// (`head . property ( args )`).
    call_index: usize,
    tails: Vec<ExprTail>,
}

impl Chain {
    fn of(expression: &Expr) -> Option<Chain> {
        let head = expression.identifier()?;
        let start = expression.start();
        let tails = expression.tails();
        if tails.len() == 2 && tails[0].kind() == ExprTailKind::Member {
            let property = tails[0].member_name()?;
            if tails[1].kind() != ExprTailKind::Call {
                return None;
            }
            return Some(Chain {
                component: format!("{head}.{property}"),
                start,
                call_index: 1,
                tails,
            });
        }
        if tails.first()?.kind() != ExprTailKind::Call {
            return None;
        }
        Some(Chain {
            component: head,
            start,
            call_index: 0,
            tails,
        })
    }

    /// The construction's own arguments, spreads included (the lowering drops them one by one).
    fn construct_arguments(&self) -> Option<Vec<Argument>> {
        Some(self.tails.get(self.call_index)?.arguments())
    }
}

/// The expressions a written argument list carries, lowered by the **shared** lowering the
/// statement half uses, so a construct parameter cannot be built by different code from a
/// statement's expression. A spread has no `aim::Expression` slot in
/// `Frame::construct_params` (`aim::NewExpression` records the same limit) and is skipped.
fn lower_arguments(input: &TypedInput<'_>, source: &str, written: &[Expr]) -> Vec<aim::Expression> {
    written
        .iter()
        .filter_map(|argument| lower_expression(input, source, argument))
        .collect()
}

/// The same for a written `Argument` list, which is how a call's arguments arrive: a spread is
/// skipped (it is not an `Expr` and `Frame::construct_params` has no slot for one -- the same
/// limit `aim::NewExpression` records).
fn lower_written(
    input: &TypedInput<'_>,
    source: &str,
    written: &[Argument],
) -> Vec<aim::Expression> {
    written
        .iter()
        .filter_map(|argument| match argument {
            Argument::Expression(expression) => lower_expression(input, source, expression),
            Argument::Spread(_) => None,
        })
        .collect()
}

fn lower_expression(
    input: &TypedInput<'_>,
    source: &str,
    expression: &Expr,
) -> Option<aim::Expression> {
    let payload = input.expression(expression.clone())?;
    super::frontend::lower_expression(input, source, payload)
}

fn span_of_pair(pair: (usize, usize)) -> aim::AimSpan {
    aim::AimSpan::new(pair.0 as u32, pair.1 as u32)
}

/// `(line, column)`, one-based, of a byte offset in `text` -- in the *file's* coordinates.
///
/// The shift is the masking pass's: a `.ets` line the child-block rewrite widened is longer than
/// the source's, and `column_shift` takes that length back off. The typed path publishes an empty
/// table (`typed_file::read`), so the same arithmetic answers the file's own column for the
/// source this pass reads.
fn position_of(text: &str, offset: usize, start_line: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let line = start_line + text[..offset].matches('\n').count();
    let column = offset - text[..offset].rfind('\n').map_or(0, |at| at + 1) + 1;
    (
        line,
        column.saturating_sub(crate::build::ets_compile::column_shift(line, column)),
    )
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
    use crate::build::stage::process_component_build::{typed_ui, UiItem};

    // -----------------------------------------------------------------------
    // One shape at a time
    // -----------------------------------------------------------------------

    /// One component's build items, by declaration offset -- the entry the gates use.
    ///
    /// The query identifies a struct by the offset its **decorator run** starts at, so the anchor
    /// is the first decorator (`@Entry` when there is one), not `@Component`.
    fn items_of(source: &str) -> Vec<aim::FrameItem> {
        let offset = source
            .find('@')
            .unwrap_or_else(|| panic!("no decorated component in {source:?}"));
        build_items(source, offset)
    }

    fn frame_of_first(source: &str) -> aim::Frame {
        match items_of(source).into_iter().next() {
            Some(aim::FrameItem::Frame(frame)) => frame,
            other => panic!("expected a frame, got {}", describe(&other)),
        }
    }

    fn describe(item: &Option<aim::FrameItem>) -> &'static str {
        match item {
            Some(aim::FrameItem::Frame(_)) => "a frame",
            Some(aim::FrameItem::If(_)) => "an if",
            Some(aim::FrameItem::Loop(_)) => "a loop",
            Some(aim::FrameItem::Repeat(_)) => "a repeat",
            Some(aim::FrameItem::Statement(_)) => "a statement",
            None => "nothing",
        }
    }

    #[test]
    fn a_construction_carries_its_arguments_children_and_position() {
        let source = "\
@Component
struct Probe {
  build() {
    Column('a', 1) {
      Text('x')
    }
  }
}
";
        let column = frame_of_first(source);
        assert_eq!(column.view_class, "Column");
        assert_eq!(column.construct_params.len(), 2, "two written arguments");
        assert_eq!(column.children.len(), 1, "one child");
        // The position is the file's own: `Column` stands on line 4, column 5.
        assert_eq!((column.line, column.column), (4, 5));
        let text = match &column.children[0] {
            aim::FrameItem::Frame(child) => child,
            other => panic!(
                "expected a child frame, got {}",
                describe(&Some(other.clone()))
            ),
        };
        assert_eq!(text.view_class, "Text");
        assert!(text.children.is_empty(), "a block-less child has none");
        assert_eq!(text.construct_params.len(), 1);
    }

    /// The attribute chain is the `__Common__` frame: everything but the recycle key, in chain
    /// order, with the count the facade answers.
    #[test]
    fn a_child_carries_its_attribute_chain_and_recycle_key() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {
      Text('x').fontSize(16).width('100%').reuseId('key')
    }
  }
}
";
        let column = frame_of_first(source);
        let aim::FrameItem::Frame(text) = &column.children[0] else {
            panic!("expected a child frame");
        };
        let names: Vec<&str> = text.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["fontSize", "width"]);
        assert_eq!(text.attributes[0].argument_count, 1);
        let reuse = text.reuse.as_ref().expect("a recycle key");
        assert_eq!(reuse.name, "reuseId");
        assert_eq!(reuse.argument_count, 1);
    }

    /// `if` / `else if` / `else` is one node with a branch list, conditions lowered to AIM
    /// expressions -- not three flattened frames.
    #[test]
    fn an_if_carries_its_branches_conditions_and_bodies() {
        let source = "\
@Component
struct Probe {
  @State ready: boolean = true;
  build() {
    Column() {
      if (this.ready) {
        Text('a')
      } else if (this.ready == false) {
        Text('b')
      } else {
        Text('c')
      }
    }
  }
}
";
        let column = frame_of_first(source);
        let aim::FrameItem::If(branching) = &column.children[0] else {
            panic!(
                "expected an if, got {}",
                describe(&Some(column.children[0].clone()))
            );
        };
        assert_eq!(branching.branches.len(), 3, "if / else if / else");
        assert!(branching.branches[0].condition.is_some());
        assert!(branching.branches[1].condition.is_some());
        assert!(
            branching.branches[2].condition.is_none(),
            "the final else has none"
        );
        for branch in &branching.branches {
            assert_eq!(branch.body.len(), 1, "one frame per branch");
        }
    }

    /// `ForEach(source, (item, index) => { … }, (item, index) => key)`.
    #[test]
    fn a_foreach_carries_its_source_item_index_key_and_body() {
        let source = "\
@Component
struct Probe {
  @State items: string[] = [];
  build() {
    Column() {
      ForEach(this.items, (item: string, index: number) => {
        Text(item)
      }, (item: string, index: number) => item + index)
    }
  }
}
";
        let column = frame_of_first(source);
        let aim::FrameItem::Loop(looped) = &column.children[0] else {
            panic!(
                "expected a loop, got {}",
                describe(&Some(column.children[0].clone()))
            );
        };
        assert!(matches!(looped.kind, aim::FrameLoopKind::ForEach));
        assert_eq!(looped.item, "item");
        assert_eq!(looped.index.as_deref(), Some("index"));
        assert!(looped.key.is_some(), "a key generator");
        assert_eq!(looped.body.len(), 1, "one frame in the item body");
    }

    /// `LazyForEach` is the same node with the other frame kind.
    #[test]
    fn a_lazy_foreach_is_the_same_shape_with_its_own_kind() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {
      LazyForEach(this.dataSource, (item: string) => {
        Text(item)
      }, (item: string) => item)
    }
  }
}
";
        let column = frame_of_first(source);
        let aim::FrameItem::Loop(looped) = &column.children[0] else {
            panic!("expected a loop");
        };
        assert!(matches!(looped.kind, aim::FrameLoopKind::LazyForEach));
    }

    /// `Repeat<T>(source).each(…)`: one frame whose callback body is a build body.
    #[test]
    fn a_repeat_carries_its_source_links_and_callback_body() {
        let source = "\
@Component
struct Probe {
  build() {
    Column() {
      Repeat<string>(this.items).each((item: string) => {
        Text(item)
      })
    }
  }
}
";
        let column = frame_of_first(source);
        let aim::FrameItem::Repeat(repeat) = &column.children[0] else {
            panic!(
                "expected a repeat, got {}",
                describe(&Some(column.children[0].clone()))
            );
        };
        assert_eq!(repeat.source.len(), 1, "one written source argument");
        let each = repeat
            .links
            .iter()
            .find(|link| link.name == "each")
            .expect("the each link");
        let body = each.body.as_ref().expect("the callback body");
        assert_eq!(body.len(), 1, "one frame in the callback");
    }

    /// A child reached through a namespace import: the qualified name is the component
    /// (`fixtures/_namespace-import-child`, where the reference emits the frame as `Card`).
    #[test]
    fn a_qualified_construction_is_a_frame_named_the_way_the_source_spells_it() {
        let source = "\
import * as Names from '../common/Card';

@Entry
@Component
struct Qualified {
  build() {
    Column() {
      Names.Card({ title: 'qualified' })
    }
  }
}
";
        let column = frame_of_first(source);
        let aim::FrameItem::Frame(card) = &column.children[0] else {
            panic!("expected a child frame");
        };
        assert_eq!(card.view_class, "Names.Card");
        assert_eq!(card.construct_params.len(), 1);
    }

    /// A bare **call statement** is a frame, including a member call: the reference emits
    /// `console.info.create('done'); … console.info.pop();` for one
    /// (`fixtures/ui-build-expr-stmt`), so the reading keeps it rather than flattening it into a
    /// statement.
    #[test]
    fn a_bare_call_statement_is_a_frame_not_a_statement() {
        let source = "\
@Entry
@Component
struct Probe {
  build() {
    Column() {
      Text('x')
    }
    console.info('done');
  }
}
";
        let items = items_of(source);
        assert_eq!(items.len(), 2, "the column and the call");
        let aim::FrameItem::Frame(call) = &items[1] else {
            panic!(
                "expected a frame, got {}",
                describe(&Some(items[1].clone()))
            );
        };
        assert_eq!(call.view_class, "console.info");
        assert_eq!(call.construct_params.len(), 1);
    }

    /// A plain statement of the body is the shared lowering's node, not text. `this.helper()` is
    /// the case that says the boundary is the **head kind**, not "is it a call": a member call on
    /// `this` is a statement the emitter keeps as written (`UiItem::Raw`), with no frame.
    #[test]
    fn a_plain_statement_travels_as_the_shared_lowering_built_it() {
        let source = "\
@Component
struct Probe {
  helper(): void {}
  build() {
    Column() {}
    this.helper();
  }
}
";
        let items = items_of(source);
        assert_eq!(items.len(), 2, "a frame and a statement");
        match &items[1] {
            aim::FrameItem::Statement(aim::Statement::Expression(statement)) => {
                assert!(matches!(statement.expression, aim::Expression::Call(_)));
            }
            other => panic!(
                "expected a statement, got {}",
                describe(&Some(other.clone()))
            ),
        }
    }

    // -----------------------------------------------------------------------
    // The corpus gate
    // -----------------------------------------------------------------------

    /// The shapes the reference emitter sees, counted. `UiItem` is the reading the production
    /// text emitter walks, so holding the AIM frame tree against it says whether this pass drops
    /// a declarative shape -- the failure mode the slice used to have (children only, `if`s and
    /// loops dropped on the floor).
    #[derive(Default, PartialEq, Eq, Debug)]
    struct Counts {
        frames: usize,
        ifs: usize,
        branches: usize,
        foreach: usize,
        lazy_for_each: usize,
        repeats: usize,
    }

    fn count_frames(items: &[aim::FrameItem], counts: &mut Counts) {
        for item in items {
            match item {
                aim::FrameItem::Frame(frame) => {
                    counts.frames += 1;
                    count_frames(&frame.children, counts);
                }
                aim::FrameItem::If(branching) => {
                    counts.ifs += 1;
                    counts.branches += branching.branches.len();
                    for branch in &branching.branches {
                        count_frames(&branch.body, counts);
                    }
                }
                aim::FrameItem::Loop(looped) => {
                    match looped.kind {
                        aim::FrameLoopKind::ForEach => counts.foreach += 1,
                        aim::FrameLoopKind::LazyForEach => counts.lazy_for_each += 1,
                    }
                    count_frames(&looped.body, counts);
                }
                aim::FrameItem::Repeat(repeat) => {
                    counts.repeats += 1;
                    for link in &repeat.links {
                        if let Some(body) = &link.body {
                            count_frames(body, counts);
                        }
                    }
                }
                aim::FrameItem::Statement(_) => {}
            }
        }
    }

    fn count_views(items: &[UiItem], counts: &mut Counts) {
        for item in items {
            match item {
                UiItem::Node(node) => {
                    counts.frames += 1;
                    count_views(&node.children, counts);
                }
                UiItem::If(branches) => {
                    counts.ifs += 1;
                    counts.branches += branches.len();
                    for branch in branches {
                        count_views(&branch.body, counts);
                    }
                }
                UiItem::ForEach(looped) => {
                    counts.foreach += 1;
                    count_views(&looped.body, counts);
                }
                UiItem::LazyForEach(looped) => {
                    counts.lazy_for_each += 1;
                    count_views(&looped.body, counts);
                }
                UiItem::Repeat(repeat) => {
                    counts.repeats += 1;
                    for link in &repeat.links {
                        if let Some((_, body)) = &link.generator {
                            count_views(body, counts);
                        }
                    }
                }
                UiItem::Raw(_) => {}
            }
        }
    }

    fn fixture_sources() -> Vec<(std::path::PathBuf, String)> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                // A fixture carries hvigor's self-referential links; `file_type()` does not
                // follow them, the same reason the other corpus walkers use it.
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if file_type.is_dir() {
                    walk(&path, out);
                } else if path.extension().and_then(|extension| extension.to_str()) == Some("ets") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            &mut files,
        );
        let mut sources = Vec::new();
        for path in files {
            if let Ok(text) = std::fs::read_to_string(&path) {
                sources.push((path, text));
            }
        }
        sources
    }

    /// Every `build()` body in the `fixtures/` corpus, read twice: as AIM frames by this pass,
    /// and as `UiItem`s by the production text emitter's reader. The declarative shapes must
    /// agree one for one -- a frame, an `if` per `if`, a branch per arm, a loop per loop, a
    /// `Repeat` per `Repeat` -- at every depth, because a shape one reading sees and the other
    /// drops is exactly the coverage this pass exists to close.
    #[test]
    fn the_frame_tree_reads_the_shapes_the_emitters_reader_sees() {
        let mut compared = 0usize;
        let mut differing: Vec<String> = Vec::new();
        for (path, source) in fixture_sources() {
            let renders = typed_ui::build_bodies(&source);
            if renders.is_empty() {
                continue;
            }
            for render in renders {
                let mut reference = Counts::default();
                count_views(&render.items, &mut reference);
                let mut ours = Counts::default();
                count_frames(&build_items(&source, render.offset), &mut ours);
                compared += 1;
                if ours != reference {
                    differing.push(format!(
                        "{} :: {} @{} reference {:?} ours {:?}",
                        path.display(),
                        render.name,
                        render.offset,
                        reference,
                        ours
                    ));
                }
            }
        }
        println!(
            "FRAME-SHAPES bodies={compared} differing={}",
            differing.len()
        );
        assert!(
            differing.is_empty(),
            "{} of {compared} bodies disagree:\n{}",
            differing.len(),
            differing.join("\n")
        );
        assert!(
            compared > 100,
            "the corpus walk found only {compared} bodies"
        );
    }
}
