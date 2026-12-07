//! AIM direct construction of a component's `initialRender` body.
//!
//! The parent module's `emit_initial_render` renders the same body as staged TypeScript; this
//! module builds the identical statements as `aim::Statement` trees instead, reading every
//! source-derived payload (a construction's arguments today) off the typed tree through the
//! shared lowering (`ets2aim::frontend::lower_expression`), never by re-parsing text.
//!
//! # Transitional (registered R7C debt)
//!
//! The text emitter is still the production path. This module has no production caller until
//! R7C (`expand_*` returns `AimFile`); the equivalence gate in this file is its only caller, and
//! the `#[allow(dead_code)]` on the parent's `mod aim_build;` line is that transition, not a
//! placeholder. R7C wires [`initial_render_body`] into the class builder and deletes the emitter.
//!
//! # Coverage (measured by the gate, not claimed here)
//!
//! Supported: a built-in component frame (`observeComponentCreation2` + `create` + `pop`), its
//! children, plain attribute writes, `@Extend` helper calls, the `.animation` context, the
//! `@LocalBuilder` context-stack bracket, `if` / `else if` / `else` (with the compiler's
//! synthesized `else` and `If.canRetake` guards), `ForEach` (item generator, optional index
//! parameter, optional key generator), `TabContent` / `NavDestination` inline children with the
//! route coordinate, and statements kept as written (lowered through the shared statement
//! lowering, then the two node-level rewrites the reader applies to their text).
//!
//! Supported: a builder-reference attribute (`X.<name>.bind(this)(…)`) and an
//! `@AnimatableExtend` call (`name(args, elmtId, isInitialRender, this)`).
//!
//! Refused (the gate counts them; it never guesses): `@Reusable` guarded writes (their static /
//! dynamic split reads the reference's own token classifier), `ListItem`'s deep-render form,
//! `LazyForEach` / `Repeat`, `@Styles` bodies, `gesture` / `stateStyles` frames, a custom
//! component's `emit_child` shape (`meta_of`, absent from the gate's index), and the attribute
//! arguments the text emitter rewrites (`$$` two-way bindings and builder-property spellings).

use crate::aim::node as aim;
use crate::build::stage::process_component_class::FileFacts;
use crate::build::stage::utils::ComponentInfo;

use super::typed_ui;
use super::{create_method, in_local_builder};

/// `initialRender`'s body: the statements the text emitter writes between the method's braces.
pub(crate) fn initial_render_body(
    comp: &ComponentInfo,
    local: &FileFacts,
    source: &str,
) -> Result<Vec<aim::Statement>, String> {
    let Some(render) = comp.typed_render.as_ref() else {
        // A component without `build()` emits an empty `initialRender() {}`, exactly as the
        // text emitter does (`emit_initial_render` skips the body when `build_body` is None).
        // Only a component that *has* a build body but no typed reading is a real refusal.
        if comp.build_body.is_none() {
            return Ok(Vec::new());
        }
        return Err("no typed build() reading".to_string());
    };
    if in_local_builder() {
        return Err("emitted inside a @LocalBuilder body".to_string());
    }
    crate::build::ets_compile::set_reusable_component(comp.is_reusable);
    let mut payloads = Payloads::read(comp, local, source)?;
    let mut out = Vec::new();
    // `process_component_build.js` `processComponentBuild`: a file that declares a
    // `@LocalBuilder` brackets the body with the context stack.
    let bracketed = local.present
        && comp
            .build_body
            .as_deref()
            .is_some_and(|body| !body.trim().is_empty());
    if bracketed {
        out.push(context_stack_push());
    }
    let _classify = super::ClassifyScope::enter(super::ClassifyCtx::of(comp, local));
    let classify = super::ClassifyCtx::of(comp, local);
    out.extend(frames(
        &render.items,
        &mut payloads,
        &render.builders,
        &comp.extends,
        &comp.styles,
        &classify,
    )?);
    if bracketed {
        out.push(context_stack_pop());
    }
    Ok(out)
}

/// A struct `@Builder` method's body, built the way `initialRender`'s is.
///
/// The emitter renders a builder body with the same walker `build()` uses
/// (`process_component_build.rs:4734` `emit_struct_builder_method` → `emit_builder_body`), so
/// the direct construction reuses `frames()`/`node_frames` and therefore every attribute
/// rewrite: the builder spellings, the `$$` / `!!` two-way bindings and the `@Extend` /
/// `@AnimatableExtend` calls all come out of the same code as the build body.
///
/// `input` must be the typed input of the tree `block` belongs to; `builder_name` is the
/// method's name, read against the file's `@LocalBuilder` set the way the emitter reads it
/// (`process_component_build.rs:4742`).
pub(crate) fn builder_method_body(
    comp: &ComponentInfo,
    local: &FileFacts,
    source: &str,
    input: &TypedInputRef<'_>,
    block: &crate::syntax::ast::BlockStatement,
    builder_name: &str,
) -> Result<Vec<aim::Statement>, String> {
    crate::build::ets_compile::set_reusable_component(comp.is_reusable);
    let is_local = local.names.contains(builder_name);
    let _scope = is_local.then(super::LocalBuilderScope::enter);
    // A struct's own `@Builder` methods register as builder names for this emission only
    // (`process_component_build.rs:4753`).
    let mut builders = comp.builders.clone();
    for other in &comp.struct_builder_methods {
        let name = super::struct_builder_name(&other.signature);
        if !name.is_empty() && !builders.iter().any(|builder| builder.name == name) {
            super::push_builder_name(&mut builders, name);
        }
    }
    let _classify = super::ClassifyScope::enter(super::ClassifyCtx::of(comp, local));
    let context = typed_ui::read_context(comp, local);
    let items = typed_ui::block_items(block, source, &context);
    let mut payloads = Payloads::read_body(source, input, &context, block.items())?;
    let classify = super::ClassifyCtx::of(comp, local);
    // The `const parent = …` head is **not** written here: the class assembly owns it
    // (`ets_component::struct_builder_method_aim` unshifts `builder_parent_statement()` for a
    // `@LocalBuilder` property arrow, `process_component_build.rs:4781`), and writing it in both
    // places would emit the binding twice. What this body owns is the receiver rule below
    // (`frame_receiver`).
    let mut out = Vec::new();
    out.extend(frames(
        &items,
        &mut payloads,
        &builders,
        &comp.extends,
        &comp.styles,
        &classify,
    )?);
    Ok(out)
}

// ---------------------------------------------------------------------------
// The payloads the typed tree answers
// ---------------------------------------------------------------------------

type TypedInputRef<'a> = crate::build::lower::ets2aim::frontend::typed_input::TypedInput<'a>;
type FacadeExpr = crate::syntax::ast::Expr;
type FacadeArgument = crate::syntax::ast::Argument;

/// What the typed tree answers for one construction: its `create()` arguments (a spread stays an
/// `aim::Argument::Spread`) and, in chain order, each attribute link's argument list.
#[derive(Clone)]
struct NodePayload {
    create: Vec<aim::Argument>,
    attributes: Vec<Vec<aim::Argument>>,
}

/// One control-flow item's payload. `UiItem::If` / `UiItem::ForEach` carry no source position in
/// the reader's tree, so these are consumed in **document order**: the walk below visits the
/// typed statements in the same order the reader turns them into items.
enum ControlPayload {
    /// The conditions of an `if` / `else if` chain, one per branch; the final `else` is `None`.
    If {
        conditions: Vec<Option<aim::Expression>>,
    },
    /// A loop's array expression and optional key generator. Boxed: an `aim::Expression` is
    /// much larger than a condition list, and an enum pays for its largest variant.
    Loop {
        source: Box<aim::Expression>,
        key: Option<Box<aim::Expression>>,
        /// The loop's own attribute writes (`.onMove(…)`), one argument list per link: the
        /// reference keeps them inside the loop's frame, after `create()` and before the item
        /// generator (`process_component_build.rs:3155-3160`).
        attributes: Vec<Vec<aim::Argument>>,
    },
}

/// The source-derived payloads of one `build()` body.
///
/// The reader (`typed_ui`) classifies the body into `UiItem`s; this walk answers what those
/// items' arguments *are*, off the same typed tree, so no argument is ever carried as text into
/// the construction. Statements the reader keeps as written are lowered through the shared
/// statement lowering and then taken through the same two node-level rewrites the reader applies
/// to their text (`GetRawObject` around an object member read, and the builder `.bind(this)`
/// spelling).
pub(crate) struct Payloads {
    nodes: std::collections::HashMap<(usize, usize), NodePayload>,
    control: std::collections::VecDeque<ControlPayload>,
    raw: std::collections::VecDeque<aim::Statement>,
    /// The file's `@LocalBuilder` names: the third set of `builderLikeCollection`, which the
    /// builder spellings below read.
    locals: std::collections::BTreeSet<String>,
    /// `stateObjectCollection`: the `@Observed` / `@ObjectLink` object members whose reads the
    /// reference wraps when they are handed to a property-access call
    /// (`ObservedObject.GetRawObject(this.x)`); the text emitter applies the same pass over the
    /// whole body, so every payload expression goes through it once here.
    objects: std::collections::BTreeSet<String>,
    /// Each `@Styles` / `@Extend` / `@AnimatableExtend` declaration's attribute chain, by name:
    /// the AIM payload `ets2aim::payload::declarative_declarations` reads off the typed tree (an
    /// `@Styles` body is a chain, not a statement list).
    style_bodies: std::collections::HashMap<String, Vec<aim::FrameAttribute>>,
}

impl Payloads {
    fn read(comp: &ComponentInfo, local: &FileFacts, source: &str) -> Result<Payloads, String> {
        use crate::syntax::query::decl::Declarations;
        let tree = crate::syntax::ast::SyntaxTree::parse(source)
            .map_err(|error| format!("build() payloads: {error}"))?;
        let declarations = Declarations::of(&tree);
        let entry = declarations
            .entries()
            .iter()
            .find(|entry| {
                let start = entry
                    .decorators()
                    .next()
                    .map_or_else(|| entry.item().start(), |decorator| decorator.start());
                start == comp.declaration_offset
            })
            .ok_or_else(|| "build() payloads: no matching declaration".to_string())?;
        let mut bodies: Vec<_> = entry
            .members()
            .filter(|member| member.name().as_deref() == Some("build"))
            .filter_map(|member| member.block_body())
            .collect();
        // A struct may declare `build()` twice; the reader answers the **last** one
        // (`typed_ui::build_bodies_inner`).
        let body = bodies
            .pop()
            .ok_or_else(|| "build() payloads: no build() body".to_string())?;
        let input = crate::build::lower::ets2aim::frontend::typed_input::TypedInput::new(&tree);
        let context = typed_ui::read_context(comp, local);
        Self::read_body(source, &input, &context, body.items())
    }

    /// The payloads of one statement body, walked the way `build()`'s is. A `@Builder` method's
    /// block is read through here too ([`builder_method_body`]): the payload walk keys on the
    /// typed statements' own positions, so the body and the tree must be the caller's.
    pub(crate) fn read_body(
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
        items: crate::syntax::ast::Items,
    ) -> Result<Payloads, String> {
        let mut out = Payloads {
            nodes: std::collections::HashMap::new(),
            control: std::collections::VecDeque::new(),
            raw: std::collections::VecDeque::new(),
            locals: context.locals.clone(),
            objects: context.objects.clone(),
            style_bodies: crate::build::lower::ets2aim::payload::declarative_declarations(source)
                .into_iter()
                .filter(|declaration| !declaration.chain.is_empty())
                .map(|declaration| (declaration.name, declaration.chain))
                .collect(),
        };
        out.walk(items, source, input, context)?;
        // One pass over every **attribute** argument, the AIM counterpart of the text emitter's
        // `wrap_raw_object_reads` on the whole body (`process_component_build.rs`). `create(...)`
        // arguments are left to their own constructors: the reference does not wrap a
        // construction's own argument (`Navigation.create(this.pageInfos)` stays bare), only a
        // read handed to a property-access call.
        let objects = context.objects.clone();
        if !objects.is_empty() {
            for payload in out.nodes.values_mut() {
                // A construction's own argument is *not* wrapped at the top level
                // (`Navigation.create(this.pageInfos)` stays bare), but a read inside it is
                // wrapped when it is handed to a property-access call: `Text(\`${Object.keys(
                // this.options).length}\`)` becomes `Object.keys(ObservedObject.GetRawObject(
                // this.options))` (`fixtures/raw-object-argument` golden 83).
                payload.create = payload
                    .create
                    .drain(..)
                    .map(|argument| match argument {
                        aim::Argument::Expression(expression) => {
                            aim::Argument::Expression(wrap_raw_reads(expression, &objects))
                        }
                        aim::Argument::Spread(spread) => {
                            aim::Argument::Spread(aim::SpreadElement {
                                argument: Box::new(wrap_raw_reads(*spread.argument, &objects)),
                                span: spread.span,
                            })
                        }
                    })
                    .collect();
                payload.attributes = payload
                    .attributes
                    .drain(..)
                    .map(|arguments| {
                        arguments
                            .into_iter()
                            .map(|argument| wrap_argument(argument, &objects))
                            .collect()
                    })
                    .collect();
            }
        }
        Ok(out)
    }

    fn walk(
        &mut self,
        items: crate::syntax::ast::Items,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        for item in items {
            self.walk_item(&item, source, input, context)?;
        }
        Ok(())
    }

    fn walk_item(
        &mut self,
        item: &crate::syntax::ast::Item,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        use crate::syntax::ast::StatementShape;
        match item.statement_shape() {
            Some(StatementShape::Builder(statement)) => {
                let (start, _) = statement.span();
                let position = typed_ui::line_column_of(source, start);
                let written = statement.arguments();
                let create = lower_expressions(input, source, &written)?;
                let mut attributes = Vec::with_capacity(statement.attributes().len());
                for attribute in statement.attributes() {
                    let written = attribute.arguments();
                    if written.len() < attribute.argument_count() {
                        // A spread attribute argument has no `Expr` slot in this facade.
                        return Err("an attribute argument is a spread".to_string());
                    }
                    attributes.push(lower_expression_values(input, source, &written)?);
                }
                self.nodes
                    .insert(position, NodePayload { create, attributes });
                if let Some(block) = statement.block() {
                    self.walk(block.statements(), source, input, context)?;
                }
            }
            Some(StatementShape::Expression(statement)) => {
                let Some(expression) = statement.expression() else {
                    self.raw
                        .push_back(lower_kept_statement(item, source, input, context)?);
                    return Ok(());
                };
                if expression.identifier().as_deref() == Some("Repeat") {
                    // `Repeat` is a later slice; its UiItem is refused by `frames`, and the
                    // control queue must stay aligned, so nothing is pushed for it here.
                    return Ok(());
                }
                if let Some(chain) = typed_ui::component_chain(&expression, None) {
                    if chain.component == "ForEach" || chain.component == "LazyForEach" {
                        self.walk_loop(&chain, source, input, context)?;
                        return Ok(());
                    }
                    self.walk_chain(&chain, expression.clone(), source, input, context)?;
                    return Ok(());
                }
                self.raw
                    .push_back(lower_kept_statement(item, source, input, context)?);
            }
            Some(StatementShape::If(statement)) => {
                self.walk_if(&statement, source, input, context)?;
            }
            Some(StatementShape::Block(block)) => {
                self.walk(block.items(), source, input, context)?;
            }
            _ => self
                .raw
                .push_back(lower_kept_statement(item, source, input, context)?),
        }
        Ok(())
    }

    fn walk_chain(
        &mut self,
        chain: &typed_ui::Chain,
        expression: FacadeExpr,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        let position = typed_ui::line_column_of(source, chain.start);
        let written = &chain.arguments;
        let create = lower_arguments(input, source, written)?;
        let mut attributes = Vec::with_capacity(written.len());
        for arguments in &chain.attribute_arguments {
            attributes.push(lower_argument_values(input, source, arguments)?);
        }
        self.nodes
            .insert(position, NodePayload { create, attributes });
        for argument in written {
            self.walk_arrow(argument, source, input, context)?;
        }
        let _ = expression;
        Ok(())
    }

    /// `ForEach(source, item => …, key => …)`: the payload is the array expression and the key
    /// generator, and the item generator's body is walked like any other block.
    fn walk_loop(
        &mut self,
        chain: &typed_ui::Chain,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        let Some(first) = chain.arguments.first() else {
            return Err("a loop without a source".to_string());
        };
        let FacadeArgument::Expression(array) = first else {
            return Err("a loop source is a spread".to_string());
        };
        let source_expression = lower_one(input, source, array.clone())?;
        let key = match chain.arguments.get(2) {
            Some(FacadeArgument::Expression(expression)) => {
                Some(lower_one(input, source, expression.clone())?)
            }
            Some(FacadeArgument::Spread(_)) => return Err("a loop key is a spread".to_string()),
            None => None,
        };
        let mut attributes: Vec<Vec<aim::Argument>> = Vec::new();
        for arguments in &chain.attribute_arguments {
            let mut lowered = Vec::with_capacity(arguments.len());
            for argument in arguments {
                match argument {
                    FacadeArgument::Expression(expression) => {
                        lowered.push(aim::Argument::Expression(lower_one(
                            input,
                            source,
                            expression.clone(),
                        )?));
                    }
                    FacadeArgument::Spread(_) => {
                        return Err("a loop attribute spread".to_string());
                    }
                }
            }
            attributes.push(lowered);
        }
        self.control.push_back(ControlPayload::Loop {
            source: Box::new(source_expression),
            key: key.map(Box::new),
            attributes,
        });
        for argument in &chain.arguments {
            self.walk_arrow(argument, source, input, context)?;
        }
        Ok(())
    }

    /// An `if` / `else if` / `else` chain: its conditions in branch order, then both arms' items.
    fn walk_if(
        &mut self,
        statement: &crate::syntax::ast::IfStatement,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        let mut conditions = Vec::new();
        let mut current = Some(statement.clone());
        while let Some(branch) = current {
            let test = branch
                .test()
                .ok_or_else(|| "an if branch without a condition".to_string())?;
            conditions.push(Some(lower_one(input, source, test)?));
            let Some(alternate) = branch.alternate() else {
                break;
            };
            match alternate.statement_shape() {
                Some(crate::syntax::ast::StatementShape::If(nested)) => current = Some(nested),
                _ => {
                    conditions.push(None);
                    break;
                }
            }
        }
        self.control.push_back(ControlPayload::If { conditions });
        // Both arms' statements, so the nested constructions find their payloads.
        if let Some(consequent) = statement.consequent() {
            self.walk_item(&consequent, source, input, context)?;
        }
        let mut alternate = statement.alternate();
        while let Some(item) = alternate {
            match item.statement_shape() {
                Some(crate::syntax::ast::StatementShape::If(nested)) => {
                    if let Some(consequent) = nested.consequent() {
                        self.walk_item(&consequent, source, input, context)?;
                    }
                    alternate = nested.alternate();
                }
                _ => {
                    self.walk_item(&item, source, input, context)?;
                    alternate = None;
                }
            }
        }
        Ok(())
    }

    fn walk_arrow(
        &mut self,
        argument: &FacadeArgument,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        let FacadeArgument::Expression(expression) = argument else {
            return Ok(());
        };
        self.walk_nested_arrows(expression, source, input, context)
    }

    fn walk_nested_arrows(
        &mut self,
        expression: &FacadeExpr,
        source: &str,
        input: &TypedInputRef<'_>,
        context: &typed_ui::ReadCtx,
    ) -> Result<(), String> {
        if let Some(parts) = expression.tree().atom().and_then(|atom| atom.arrow_parts()) {
            let Some(body) = parts.body() else {
                return Ok(());
            };
            let Some(block) = body.block() else {
                return Ok(());
            };
            self.walk(block.items(), source, input, context)?;
        }
        Ok(())
    }
}

/// A statement the reader keeps as written, lowered through the shared statement lowering and
/// then taken through the same two rewrites the reader applies to its text.
fn lower_kept_statement(
    item: &crate::syntax::ast::Item,
    source: &str,
    input: &TypedInputRef<'_>,
    context: &typed_ui::ReadCtx,
) -> Result<aim::Statement, String> {
    use crate::build::lower::ets2aim::frontend::lower_statement;
    let statement = lower_statement(input, source, item.clone())
        .ok_or_else(|| "a statement kept as written is outside the shared lowering".to_string())?;
    // `typed_ui::wrap_text` first, `bind_statement` second: the order the reader runs them in.
    // The wrap is a statement-level transform (a declaration's initializer and a control
    // statement's operands can hold the same read); the builder binding is the statement form.
    match statement {
        aim::Statement::Expression(mut wrapped) => {
            wrapped.expression = wrap_raw_reads(wrapped.expression, &context.objects);
            wrapped.expression =
                bind_builder_statement(wrapped.expression, &context.builders, &context.locals)?;
            Ok(aim::Statement::Expression(wrapped))
        }
        other => Ok(wrap_raw_statement(other, &context.objects)),
    }
}

/// [`wrap_raw_reads`] for one payload argument (a spread keeps its own shape).
fn wrap_argument(
    argument: aim::Argument,
    objects: &std::collections::BTreeSet<String>,
) -> aim::Argument {
    match argument {
        aim::Argument::Expression(expression) => {
            aim::Argument::Expression(wrap_raw_argument(expression, objects))
        }
        aim::Argument::Spread(spread) => aim::Argument::Spread(aim::SpreadElement {
            argument: Box::new(wrap_raw_argument(*spread.argument, objects)),
            span: spread.span,
        }),
    }
}

/// `ObservedObject.GetRawObject(x)` around a read of an object-typed member that is handed, whole,
/// to a call whose callee is a property access (`typed_ui::wrap_text` / `collect_raw_object_wraps`,
/// the same rule `process_component_class.js` `isNeedGetRawObject` states).
fn wrap_raw_reads(
    expression: aim::Expression,
    objects: &std::collections::BTreeSet<String>,
) -> aim::Expression {
    use aim::Expression as E;
    match expression {
        E::Call(mut call) => {
            let property_callee = matches!(
                *call.callee,
                E::StaticMember(_) | E::ComputedMember(_) | E::PrivateField(_)
            );
            call.callee = Box::new(wrap_raw_reads(*call.callee, objects));
            call.arguments = call
                .arguments
                .into_iter()
                .map(|argument| match argument {
                    aim::Argument::Expression(inner) => {
                        aim::Argument::Expression(if property_callee {
                            wrap_raw_argument(inner, objects)
                        } else {
                            wrap_raw_reads(inner, objects)
                        })
                    }
                    aim::Argument::Spread(mut spread) => {
                        spread.argument = Box::new(wrap_raw_reads(*spread.argument, objects));
                        aim::Argument::Spread(spread)
                    }
                })
                .collect();
            E::Call(call)
        }
        E::New(mut new) => {
            new.callee = Box::new(wrap_raw_reads(*new.callee, objects));
            new.arguments = new
                .arguments
                .into_iter()
                .map(|argument| wrap_raw_reads(argument, objects))
                .collect();
            E::New(new)
        }
        E::Object(mut object) => {
            for property in &mut object.properties {
                if let Some(value) = property.value.take() {
                    property.value = Some(wrap_raw_reads(value, objects));
                }
            }
            E::Object(object)
        }
        E::Array(mut array) => {
            array.elements = array
                .elements
                .into_iter()
                .map(|element| match element {
                    aim::ArrayElement::Expression(inner) => {
                        aim::ArrayElement::Expression(wrap_raw_reads(inner, objects))
                    }
                    aim::ArrayElement::Spread(mut spread) => {
                        spread.argument = Box::new(wrap_raw_reads(*spread.argument, objects));
                        aim::ArrayElement::Spread(spread)
                    }
                    elision => elision,
                })
                .collect();
            E::Array(array)
        }
        E::Parenthesized(mut inner) => {
            inner.expression = Box::new(wrap_raw_reads(*inner.expression, objects));
            E::Parenthesized(inner)
        }
        E::Conditional(mut inner) => {
            inner.test = Box::new(wrap_raw_reads(*inner.test, objects));
            inner.consequent = Box::new(wrap_raw_reads(*inner.consequent, objects));
            inner.alternate = Box::new(wrap_raw_reads(*inner.alternate, objects));
            E::Conditional(inner)
        }
        E::Logical(mut inner) => {
            inner.left = Box::new(wrap_raw_reads(*inner.left, objects));
            inner.right = Box::new(wrap_raw_reads(*inner.right, objects));
            E::Logical(inner)
        }
        E::Binary(mut inner) => {
            inner.left = Box::new(wrap_raw_reads(*inner.left, objects));
            inner.right = Box::new(wrap_raw_reads(*inner.right, objects));
            E::Binary(inner)
        }
        E::Assignment(mut inner) => {
            inner.right = Box::new(wrap_raw_reads(*inner.right, objects));
            E::Assignment(inner)
        }
        E::Unary(mut inner) => {
            inner.argument = Box::new(wrap_raw_reads(*inner.argument, objects));
            E::Unary(inner)
        }
        E::Await(mut inner) => {
            inner.argument = Box::new(wrap_raw_reads(*inner.argument, objects));
            E::Await(inner)
        }
        E::Chain(mut inner) => {
            inner.expression = Box::new(wrap_raw_reads(*inner.expression, objects));
            E::Chain(inner)
        }
        E::Sequence(mut inner) => {
            inner.expressions = inner
                .expressions
                .into_iter()
                .map(|expression| wrap_raw_reads(expression, objects))
                .collect();
            E::Sequence(inner)
        }
        E::Template(mut inner) => {
            inner.expressions = inner
                .expressions
                .into_iter()
                .map(|expression| wrap_raw_reads(expression, objects))
                .collect();
            E::Template(inner)
        }
        E::StaticMember(mut inner) => {
            inner.object = Box::new(wrap_raw_reads(*inner.object, objects));
            E::StaticMember(inner)
        }
        E::ComputedMember(mut inner) => {
            inner.object = Box::new(wrap_raw_reads(*inner.object, objects));
            inner.expression = Box::new(wrap_raw_reads(*inner.expression, objects));
            E::ComputedMember(inner)
        }
        other => other,
    }
}

/// One argument in a property-access call: a whole `this.<member>` read of an object-typed member
/// is wrapped; anything else only has its nested calls visited.
fn wrap_raw_argument(
    expression: aim::Expression,
    objects: &std::collections::BTreeSet<String>,
) -> aim::Expression {
    if let aim::Expression::StaticMember(field) = &expression {
        if matches!(*field.object, aim::Expression::This(_)) && objects.contains(&field.property) {
            return call_of(
                member(ident("ObservedObject"), "GetRawObject"),
                vec![aim::Argument::Expression(expression)],
            );
        }
    }
    wrap_raw_reads(expression, objects)
}

/// `this.<builder>(…)` as a whole statement becomes `this.<builder>.bind(this)(…)`
/// (`typed_ui::bind_statement`). The one shape that also re-spells its argument (a lone object
/// literal, `makeBuilderParameterProxy`) is refused rather than approximated.
fn bind_builder_statement(
    expression: aim::Expression,
    builders: &[crate::build::ets::Builder],
    locals: &std::collections::BTreeSet<String>,
) -> Result<aim::Expression, String> {
    let aim::Expression::Call(call) = expression else {
        return Ok(expression);
    };
    let aim::Expression::StaticMember(callee) = (*call.callee).clone() else {
        return Ok(aim::Expression::Call(call));
    };
    if !matches!(*callee.object, aim::Expression::This(_)) {
        return Ok(aim::Expression::Call(call));
    }
    let name = callee.property.clone();
    if !super::in_builder_scope(&name, builders) && !locals.contains(&name) {
        return Ok(aim::Expression::Call(call));
    }
    let arguments = match call.arguments.as_slice() {
        [aim::Argument::Expression(aim::Expression::Object(object))] => {
            vec![aim::Argument::Expression(builder_parameter_proxy(
                &name,
                object.clone(),
            )?)]
        }
        _ => call.arguments,
    };
    let bound = call_of(
        member(aim::Expression::StaticMember(callee), "bind"),
        vec![aim::Argument::Expression(this_())],
    );
    Ok(aim::Expression::Call(aim::CallExpression {
        callee: Box::new(bound),
        arguments,
        optional: false,
        span: call.span,
    }))
}

fn is_arrow(expression: &FacadeExpr) -> bool {
    expression
        .tree()
        .atom()
        .and_then(|atom| atom.arrow_parts())
        .is_some()
}

/// The number of arguments after a trailing child-block arrow is dropped: the emitter's
/// `create_arguments` drops exactly that one.
fn trim_trailing_arrow(arguments: &[FacadeExpr]) -> usize {
    let mut count = arguments.len();
    if arguments.last().is_some_and(is_arrow) {
        count -= 1;
    }
    count
}

fn trim_trailing_arrow_arguments(arguments: &[FacadeArgument]) -> usize {
    let mut count = arguments.len();
    if let Some(FacadeArgument::Expression(last)) = arguments.last() {
        if is_arrow(last) {
            count -= 1;
        }
    }
    count
}

fn arrows_in(arguments: &[FacadeExpr]) -> usize {
    arguments
        .iter()
        .filter(|argument| is_arrow(argument))
        .count()
}

fn arrows_in_arguments(arguments: &[FacadeArgument]) -> usize {
    arguments
        .iter()
        .filter(|argument| matches!(argument, FacadeArgument::Expression(expression) if is_arrow(expression)))
        .count()
}

fn lower_one(
    input: &TypedInputRef<'_>,
    source: &str,
    expression: FacadeExpr,
) -> Result<aim::Expression, String> {
    use crate::build::lower::ets2aim::frontend::{lower_expression, AstInput};
    let inner = input
        .expression(expression)
        .ok_or_else(|| "an expression is outside the shared lowering".to_string())?;
    lower_expression(input, source, inner)
        .ok_or_else(|| "an expression is outside the shared lowering".to_string())
}

/// A construction's arguments: its **trailing** child-block arrow is dropped, a spread keeps its
/// slot. An arrow in any other position is a value (a callback argument), not the child block.
fn lower_expressions(
    input: &TypedInputRef<'_>,
    source: &str,
    expressions: &[FacadeExpr],
) -> Result<Vec<aim::Argument>, String> {
    let mut out = Vec::with_capacity(expressions.len());
    for (index, expression) in expressions.iter().enumerate() {
        if index + 1 == expressions.len() && is_arrow(expression) {
            continue;
        }
        out.push(aim::Argument::Expression(lower_one(
            input,
            source,
            expression.clone(),
        )?));
    }
    Ok(out)
}

/// An attribute link's arguments: every argument is a value (no child block is written here).
fn lower_expression_values(
    input: &TypedInputRef<'_>,
    source: &str,
    expressions: &[FacadeExpr],
) -> Result<Vec<aim::Argument>, String> {
    let mut out = Vec::with_capacity(expressions.len());
    for expression in expressions {
        out.push(aim::Argument::Expression(lower_one(
            input,
            source,
            expression.clone(),
        )?));
    }
    Ok(out)
}

/// An attribute link's arguments from a chain: every one is a value.
fn lower_argument_values(
    input: &TypedInputRef<'_>,
    source: &str,
    arguments: &[FacadeArgument],
) -> Result<Vec<aim::Argument>, String> {
    let mut out = Vec::with_capacity(arguments.len());
    for argument in arguments {
        match argument {
            FacadeArgument::Expression(expression) => out.push(aim::Argument::Expression(
                lower_one(input, source, expression.clone())?,
            )),
            FacadeArgument::Spread(spread) => {
                let expression = spread
                    .argument()
                    .ok_or_else(|| "a spread without an argument".to_string())?;
                out.push(aim::Argument::Spread(aim::SpreadElement {
                    argument: Box::new(lower_one(input, source, expression)?),
                    span: span(),
                }));
            }
        }
    }
    Ok(out)
}

fn lower_arguments(
    input: &TypedInputRef<'_>,
    source: &str,
    arguments: &[FacadeArgument],
) -> Result<Vec<aim::Argument>, String> {
    let mut out = Vec::with_capacity(arguments.len());
    for (index, argument) in arguments.iter().enumerate() {
        match argument {
            FacadeArgument::Expression(expression) => {
                if index + 1 == arguments.len() && is_arrow(expression) {
                    continue;
                }
                out.push(aim::Argument::Expression(lower_one(
                    input,
                    source,
                    expression.clone(),
                )?));
            }
            FacadeArgument::Spread(spread) => {
                let expression = spread
                    .argument()
                    .ok_or_else(|| "a spread without an argument".to_string())?;
                out.push(aim::Argument::Spread(aim::SpreadElement {
                    argument: Box::new(lower_one(input, source, expression)?),
                    span: span(),
                }));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Frames: `this.observeComponentCreation2((elmtId, isInitialRender) => { … }, X)`
// ---------------------------------------------------------------------------

/// The per-struct tables a frame construction reads. One bundle rather than five parameters on
/// every recursive call (the reference carries the same tables in a context object).
struct Tables<'a> {
    builders: &'a [crate::build::ets::Builder],
    extends: &'a [crate::build::ets::ExtendFn],
    styles: &'a [crate::build::ets::StyleFn],
    classify: &'a super::ClassifyCtx,
}

/// The two-parameter arrow a frame opens with.
fn frame_arrow(statements: Vec<aim::Statement>) -> aim::Expression {
    arrow(
        vec![parameter("elmtId"), parameter("isInitialRender")],
        statements,
    )
}

/// The frame's name as an expression: a dotted name (`console.info`, a namespace-imported
/// component's `Ns.Card`) is the **member chain** the reference writes, not one identifier
/// (`fixtures/ui-build-expr-stmt`: `observeComponentCreation2(…, console.info)`).
fn view_expression(view: &str) -> aim::Expression {
    let mut parts = view.split('.');
    let mut expression = ident(parts.next().unwrap_or(view));
    for part in parts {
        expression = member(expression, part);
    }
    expression
}

fn frame_statement(view: &str, arrow: aim::Expression) -> aim::Statement {
    expr_stmt(call_of(
        member(this_(), "observeComponentCreation2"),
        vec![
            aim::Argument::Expression(arrow),
            aim::Argument::Expression(view_expression(view)),
        ],
    ))
}

fn pop_statement(view: &str) -> aim::Statement {
    expr_stmt(call_of(member(view_expression(view), "pop"), Vec::new()))
}

fn frames(
    items: &[super::UiItem],
    payloads: &mut Payloads,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    let mut out = Vec::new();
    for item in items {
        match item {
            super::UiItem::Node(node) => out.extend(node_frames(
                node, payloads, builders, extends, styles, classify,
            )?),
            super::UiItem::If(branches) => out.extend(if_frames(
                branches, payloads, builders, extends, styles, classify,
            )?),
            super::UiItem::ForEach(loop_) => out.extend(for_each_frames(
                loop_, payloads, builders, extends, styles, classify,
            )?),
            super::UiItem::LazyForEach(loop_) => out.extend(lazy_for_each_frames(
                loop_, payloads, builders, extends, styles, classify,
            )?),
            super::UiItem::Repeat(_) => return Err("Repeat is not constructed yet".to_string()),
            super::UiItem::Raw(_) => out.push(
                payloads
                    .raw
                    .pop_front()
                    .ok_or_else(|| "a kept statement without a lowered payload".to_string())?,
            ),
        }
    }
    Ok(out)
}

/// `If.create(); if (…) { this.ifElseBranchUpdateFunction(i, () => { … }); } …; If.pop();`
fn if_frames(
    branches: &[super::UiBranch],
    payloads: &mut Payloads,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    let Some(ControlPayload::If { conditions }) = payloads.control.pop_front() else {
        return Err("an if without a lowered condition".to_string());
    };
    if conditions.len() != branches.len() {
        return Err(format!(
            "{} branch conditions against {} branches",
            conditions.len(),
            branches.len()
        ));
    }
    let mut inner = vec![expr_stmt(call_of(
        member(ident("If"), "create"),
        Vec::new(),
    ))];
    inner.push(build_if(
        branches,
        &conditions,
        0,
        payloads,
        &Tables {
            builders,
            extends,
            styles,
            classify,
        },
    )?);
    let mut out = vec![frame_statement("If", frame_arrow(inner))];
    out.push(pop_statement("If"));
    Ok(out)
}

fn build_if(
    branches: &[super::UiBranch],
    conditions: &[Option<aim::Expression>],
    index: usize,
    payloads: &mut Payloads,
    tables: &Tables<'_>,
) -> Result<aim::Statement, String> {
    let branch = &branches[index];
    let is_else = conditions[index].is_none();
    let mut branch_statements = Vec::new();
    for item in &branch.body {
        match item {
            super::UiItem::Node(node) => match super::retake_id(node) {
                Some(id) => {
                    // A branch statement carrying a literal `.id(…)` is guarded so a re-run does
                    // not take the element id twice (`If.canRetake`).
                    let guarded = if_statement(
                        aim::Expression::Unary(aim::UnaryExpression {
                            operator: "!".to_string(),
                            argument: Box::new(call_of(
                                member(ident("If"), "canRetake"),
                                vec![aim::Argument::Expression(aim::Expression::String(
                                    aim::StringLiteral {
                                        value: id,
                                        span: span(),
                                    },
                                ))],
                            )),
                            span: span(),
                        }),
                        block(node_frames(
                            node,
                            payloads,
                            tables.builders,
                            tables.extends,
                            tables.styles,
                            tables.classify,
                        )?),
                    );
                    branch_statements.push(guarded);
                }
                None => branch_statements.extend(node_frames(
                    node,
                    payloads,
                    tables.builders,
                    tables.extends,
                    tables.styles,
                    tables.classify,
                )?),
            },
            other => branch_statements.extend(frames(
                std::slice::from_ref(other),
                payloads,
                tables.builders,
                tables.extends,
                tables.styles,
                tables.classify,
            )?),
        }
    }
    let update = expr_stmt(call_of(
        member(this_(), "ifElseBranchUpdateFunction"),
        vec![
            aim::Argument::Expression(number(index)),
            aim::Argument::Expression(arrow(Vec::new(), branch_statements)),
        ],
    ));
    let consequent = block(vec![update]);
    if is_else {
        return Ok(aim::Statement::Block(consequent));
    }
    let alternate = if index + 1 < branches.len() {
        Some(Box::new(build_if(
            branches,
            conditions,
            index + 1,
            payloads,
            tables,
        )?))
    } else if conditions[index].is_some() {
        // The compiler always emits the pair: a bare `if` gets an empty `else`.
        Some(Box::new(else_statement(branches.len(), Vec::new())))
    } else {
        None
    };
    Ok(aim::Statement::If(aim::IfStatement {
        test: conditions[index]
            .clone()
            .ok_or_else(|| "an if branch without a condition".to_string())?,
        consequent: Box::new(aim::Statement::Block(consequent)),
        alternate,
        span: span(),
    }))
}

fn else_statement(index: usize, branch_statements: Vec<aim::Statement>) -> aim::Statement {
    let update = expr_stmt(call_of(
        member(this_(), "ifElseBranchUpdateFunction"),
        vec![
            aim::Argument::Expression(number(index)),
            aim::Argument::Expression(arrow(Vec::new(), branch_statements)),
        ],
    ));
    aim::Statement::Block(block(vec![update]))
}

fn if_statement(test: aim::Expression, consequent: aim::Block) -> aim::Statement {
    aim::Statement::If(aim::IfStatement {
        test,
        consequent: Box::new(aim::Statement::Block(consequent)),
        alternate: None,
        span: span(),
    })
}

/// `ForEach.create(); …; const forEachItemGenFunction = (_item) => { … };
/// this.forEachUpdateFunction(elmtId, source, forEachItemGenFunction[, key, flags]); ForEach.pop();`
fn for_each_frames(
    loop_: &super::UiLoop,
    payloads: &mut Payloads,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    let Some(ControlPayload::Loop {
        source,
        key,
        attributes,
    }) = payloads.control.pop_front()
    else {
        return Err("a loop without a lowered source".to_string());
    };
    let source = *source;
    let key = key.map(|key| *key);
    if attributes.len() != loop_.attributes.len() {
        return Err(format!(
            "{} loop attributes lowered against {}",
            attributes.len(),
            loop_.attributes.len()
        ));
    }
    if !is_identifier_text(&loop_.item) {
        return Err("a ForEach item that is not a plain name".to_string());
    }
    let mut body = Vec::new();
    body.extend(frames(
        &loop_.body,
        payloads,
        builders,
        extends,
        styles,
        classify,
    )?);
    let mut generator_body = vec![variable_const(&loop_.item, ident("_item"))];
    generator_body.extend(body);
    let mut parameters = vec![parameter("_item")];
    if let Some(index) = &loop_.index_parameter {
        parameters.push(index_parameter(index)?);
    }
    let generator = arrow(parameters, generator_body);
    let mut inner = vec![expr_stmt(call_of(
        member(ident("ForEach"), "create"),
        Vec::new(),
    ))];
    // `ForEach.onMove(…)`: the loop's own writes sit between `create()` and the generator.
    for (attribute, arguments) in loop_.attributes.iter().zip(&attributes) {
        inner.push(expr_stmt(call_of(
            member(ident("ForEach"), &attribute.name),
            arguments.clone(),
        )));
    }
    inner.push(variable_const("forEachItemGenFunction", generator));
    let mut call_arguments = vec![
        aim::Argument::Expression(ident("elmtId")),
        aim::Argument::Expression(source),
        aim::Argument::Expression(ident("forEachItemGenFunction")),
    ];
    // The two flags say which generator reads the index: the item generator first, the key
    // generator second (`process_component_build.rs:3188` `format!("{}, {}", item, key)`; the
    // reader records the key's own flag on `UiLoop::key`).
    let key_uses_index = loop_.key.as_ref().is_some_and(|(_, flag)| *flag);
    match (&key, loop_.key.is_some(), loop_.item_uses_index) {
        (Some(key), _, _) => {
            call_arguments.push(aim::Argument::Expression(key.clone()));
            call_arguments.push(aim::Argument::Expression(boolean(loop_.item_uses_index)));
            call_arguments.push(aim::Argument::Expression(boolean(key_uses_index)));
        }
        (None, false, true) => {
            call_arguments.push(aim::Argument::Expression(undefined()));
            call_arguments.push(aim::Argument::Expression(boolean(true)));
            call_arguments.push(aim::Argument::Expression(boolean(false)));
        }
        (None, _, false) => {}
        (None, true, _) => return Err("a ForEach key without a lowered key".to_string()),
    }
    inner.push(expr_stmt(call_of(
        member(this_(), "forEachUpdateFunction"),
        call_arguments,
    )));
    let mut out = vec![frame_statement("ForEach", frame_arrow(inner))];
    out.push(pop_statement("ForEach"));
    Ok(out)
}

fn is_identifier_text(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_' || first == '$')
        && characters
            .all(|character| character.is_alphanumeric() || character == '_' || character == '$')
}

fn node_frames(
    node: &super::UiNode,
    payloads: &mut Payloads,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    let name = &node.component;
    if crate::build::compile::component_index::is_builder(name) {
        return Err(format!("{name} is a builder call"));
    }
    let declared = name.rsplit('.').next().unwrap_or(name.as_str());
    if let Some(meta) = crate::build::compile::component_index::meta_of(declared) {
        return child_frames(
            node,
            name,
            meta,
            payloads,
            &Tables {
                builders,
                extends,
                styles,
                classify,
            },
        );
    }
    if name == super::LIST_ITEM && super::is_lazy_list_item(node) {
        return list_item_frames(node, payloads, builders, extends, styles, classify);
    }
    if !super::navigation_route(name, false).is_empty()
        || !super::navigation_route(name, true).is_empty()
    {
        return Err(format!("{name} carries a route coordinate"));
    }
    if !super::xcomponent_module_argument(name, create_method(name, node.has_block)).is_empty() {
        return Err(format!("{name} takes a module argument"));
    }
    let payload = payloads
        .nodes
        .get(&(node.line, node.col))
        .cloned()
        .ok_or_else(|| format!("{name}: no typed payload at its position"))?;
    if payload.attributes.len() != node.attributes.len() {
        return Err(format!(
            "{name}: {} typed attribute payloads against {} written",
            payload.attributes.len(),
            node.attributes.len()
        ));
    }
    let arguments = match &node.create_args {
        Some(written) => {
            let written_count = crate::build::lex::split_top_level_commas(written).len();
            if payload.create.len() != written_count {
                return Err(format!(
                    "{name}: {} typed arguments against {written_count} written",
                    payload.create.len()
                ));
            }
            payload.create.clone()
        }
        None => {
            if !payload.create.is_empty() {
                return Err(format!("{name}: typed arguments without written ones"));
            }
            // `Navigation` writes no arguments and the generated call still takes the stack
            // (`Navigation.create(new NavPathStack())`, `fixtures/navigation-empty`): the
            // reference's `None` branch supplies it, together with the route coordinate when
            // the page carries one.
            if name == crate::build::stage::pre_define::COMPONENT_NAVIGATION
                || crate::build::stage::pre_define::equal_to_hidden_nav(name)
            {
                navigation_create_arguments(name)
            } else {
                Vec::new()
            }
        }
    };
    // A name the component index does not know (`meta_of` is empty for a single-file lowering)
    // still arrives here with its call-site arguments, and the reference rewrites every `$name`
    // token of that text (`token_edits` -> `this.__name`) whether or not it knows the callee.
    // The direct construction reads the same arguments out of the typed tree, so the same reader
    // has to run on them (`rewrite_dollar_reads`); `rewrite_attribute_values` covers the
    // attribute side, this covers the `create(...)` side.
    // A built-in's `create(…)` argument is where the reference hands a child its params: a
    // builder **call** in the object's property values binds its arguments
    // (`fixtures/property-access-this` golden 235:
    // `ListItemGroup.create({ header: this.headerB.bind(this, row.name), … })`) and a bare
    // builder reference stays as written.
    let create_builder_names: std::collections::BTreeSet<String> = builders
        .iter()
        .map(|builder| builder.name.clone())
        .chain(payloads.locals.iter().cloned())
        .collect();
    let arguments: Vec<aim::Argument> = arguments
        .into_iter()
        .map(|argument| match argument {
            aim::Argument::Expression(expression) => {
                let expression = expand_exclamation_members(expression);
                let expression = rewrite_child_position(expression, &create_builder_names);
                aim::Argument::Expression(rewrite_two_way_bindings(rewrite_dollar_reads(
                    expression,
                    &std::collections::BTreeSet::new(),
                )))
            }
            spread => spread,
        })
        .collect();
    let create = create_method(name, node.has_block);
    // `processTabAndNav`: a component from `TabContentAndNavDestination` takes its children as
    // the argument of `create`, not as sibling nodes, and its attributes follow the call.
    let tab_and_nav = crate::build::stage::pre_define::in_tab_content_and_nav_destination(name);
    let inline_children = tab_and_nav && !node.children.is_empty();
    let empty_destination = tab_and_nav
        && (name == crate::build::stage::pre_define::COMPONENT_NAV_DESTINATION
            || crate::build::stage::pre_define::equal_to_hidden_nav_des(name))
        && node.children.is_empty();
    let creation = if inline_children {
        let children = frames(
            &node.children,
            payloads,
            builders,
            extends,
            styles,
            classify,
        )?;
        route_create(
            name,
            create,
            vec![aim::Argument::Expression(arrow(Vec::new(), children))],
        )
    } else if empty_destination {
        route_create(
            name,
            create,
            vec![aim::Argument::Expression(arrow(Vec::new(), Vec::new()))],
        )
    } else {
        expr_stmt(call_of(member(view_expression(name), create), arguments))
    };
    if std::env::var("PROBE_META").is_ok() {
        if let Some(meta) = crate::build::compile::component_index::meta_of(name) {
            eprintln!(
                "META {name} reusable={} reusable_v2={} protocol={:?}",
                meta.is_reusable, meta.is_reusable_v2, meta.protocol
            );
        } else {
            eprintln!("META {name} <no meta>");
        }
    }
    let mut inner = vec![creation];
    // `.animation(…)` opens a context for everything the component writes after it; an
    // `animation` written first has nothing to open for, so only the close is emitted.
    let animation_slot = node
        .attributes
        .iter()
        .position(|attribute| attribute.name == "animation");
    if crate::build::ets_compile::is_reusable_component() {
        // A `@Reusable` view splits its writes: the dynamic ones run on every render and the
        // static ones the first-render guard keeps (`emit_guarded_attribute_writes`).
        inner.extend(guarded_writes(
            node,
            &payload,
            builders,
            extends,
            styles,
            classify,
            &Scope {
                locals: &payloads.locals,
                style_bodies: &payloads.style_bodies,
            },
        )?);
    } else {
        let animation_open = animation_slot.is_some_and(|slot| slot > 0);
        let mut animation_closed = false;
        if animation_open {
            if let Some(arguments) = animation_slot.and_then(|slot| payload.attributes.get(slot)) {
                inner.push(context_animation(arguments.clone())?);
            }
        }
        for (attribute, arguments) in node.attributes.iter().zip(&payload.attributes) {
            if attribute.name == "animation" {
                if animation_slot.is_some() && !animation_closed {
                    inner.push(context_animation_null());
                    animation_closed = true;
                }
                continue;
            }
            // A gesture link opens a frame of its own (`emit_attribute_own_frame`): the chain is
            // the runtime's gesture context, not an attribute write. The frame statements come
            // from the same construction the shared typed walker uses
            // (`ets2aim::frames::gesture_statements`), so both paths emit one shape.
            if let Some(mode) = crate::build::lower::ets2aim::frames::gesture_mode(&attribute.name)
            {
                let mut lowered = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    match argument {
                        aim::Argument::Expression(expression) => lowered.push(expression.clone()),
                        aim::Argument::Spread(_) => {
                            return Err(format!(
                                "{name}.{}: a spread gesture argument",
                                attribute.name
                            ))
                        }
                    }
                }
                let frame_attribute = aim::FrameAttribute {
                    name: attribute.name.clone(),
                    argument_count: lowered.len(),
                    arguments: lowered,
                    span: span(),
                };
                let Some(statements) = crate::build::lower::ets2aim::frames::gesture_statements(
                    mode,
                    &frame_attribute,
                ) else {
                    return Err(format!(
                        "{name}.{}: the gesture chain did not read",
                        attribute.name
                    ));
                };
                inner.extend(statements);
                continue;
            }
            if let Some(extend) = extends
                .iter()
                .find(|extend| extend.name == attribute.name && extend.comp == *name)
            {
                // An `@Extend` helper is a free function: `__<Comp>__<name>(args)`.
                if arguments.len()
                    != crate::build::lex::split_top_level_commas(&attribute.args).len()
                {
                    return Err(format!(
                        "{name}.{}: its @Extend arguments did not lower",
                        attribute.name
                    ));
                }
                inner.push(expr_stmt(call_of(
                    ident(&format!("__{}__{}", extend.comp, extend.name)),
                    arguments.clone(),
                )));
                continue;
            }
            if styles.iter().any(|style| style.name == attribute.name) {
                let Some(chain) = payloads.style_bodies.get(&attribute.name) else {
                    return Err(format!(
                        "{name}.{} has no typed @Styles body",
                        attribute.name
                    ));
                };
                inner.extend(style_writes(name, &attribute.name, chain, name)?);
                continue;
            }
            if crate::build::stage::process_ui_syntax::is_animatable_extend(name, &attribute.name) {
                inner.push(animatable_statement(&attribute.name, arguments.clone()));
                continue;
            }
            // `.stateStyles({…})` is not an attribute write: each state opens a visual state,
            // writes its attributes on the component and closes it. A shape that is not a state
            // list keeps the ordinary write, as the text emitter does.
            if attribute.name == "stateStyles" {
                if let Some(statements) =
                    state_style_statements(name, arguments, &payloads.style_bodies)?
                {
                    inner.extend(statements);
                    continue;
                }
            }
            // A gesture link is not an attribute write: the reference expands the chain into
            // `globalThis.Gesture.create(GesturePriority.Low); G.create(…); G.onAction(…);
            // G.pop(); globalThis.Gesture.pop();` (`fixtures/configuration-page` golden
            // 1633-1645), which the gesture frame helper answers; a shape it does not consume
            // keeps the ordinary write.
            if let Some(mode) = crate::build::lower::ets2aim::frames::gesture_mode(&attribute.name)
            {
                let mut lowered = Vec::with_capacity(arguments.len());
                for argument in arguments.iter() {
                    match argument {
                        aim::Argument::Expression(expression) => lowered.push(expression.clone()),
                        aim::Argument::Spread(_) => {
                            inner.push(attribute_write_statement(
                                name,
                                attribute,
                                arguments.clone(),
                                builders,
                                &payloads.locals,
                            )?);
                            lowered.clear();
                            break;
                        }
                    }
                }
                if !lowered.is_empty() {
                    let frame_attribute = aim::FrameAttribute {
                        name: attribute.name.clone(),
                        argument_count: lowered.len(),
                        arguments: lowered,
                        span: span(),
                    };
                    match crate::build::lower::ets2aim::frames::gesture_statements(
                        mode,
                        &frame_attribute,
                    ) {
                        Some(statements) => {
                            inner.extend(statements);
                            continue;
                        }
                        None => {
                            inner.push(attribute_write_statement(
                                name,
                                attribute,
                                arguments.clone(),
                                builders,
                                &payloads.locals,
                            )?);
                            continue;
                        }
                    }
                }
                continue;
            }
            inner.push(attribute_write_statement(
                name,
                attribute,
                arguments.clone(),
                builders,
                &payloads.locals,
            )?);
        }
        if animation_slot.is_some() && !animation_closed {
            inner.push(context_animation_null());
        }
    }
    let mut out = vec![frame_statement(name, frame_arrow(inner))];
    if !inline_children {
        out.extend(frames(
            &node.children,
            payloads,
            builders,
            extends,
            styles,
            classify,
        )?);
    }
    // The reference pops only where a child stack exists: a non-atomic component always has
    // one, an atomic one never does, and `Blank`/`Search` still do. `XComponent`'s
    // container-ness is decided by its own first argument (`isXComponentContainer`): the
    // surface form is atomic and is never popped (`process_component_build.rs:838-843`).
    let xcomponent_is_container = name != "XComponent"
        || node
            .create_args
            .as_deref()
            .is_some_and(super::xcomponent_container);
    let pops = (!crate::build::ets::types::is_atomic_component(name)
        || matches!(name.as_str(), "Blank" | "Search"))
        && xcomponent_is_container;
    if pops {
        out.push(pop_statement(name));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// A project-declared child's call site (`emit_child`, process_component_build.rs)
// ---------------------------------------------------------------------------

/// Which of the two `@Link` spellings a params object is written in at this call site.
///
/// The text emitter decides it from source spans (`process_custom_component::Binding`); on the
/// node tree the same two forms are the constructor's arguments ([`ChildBinding::Backstore`])
/// and the `paramsLambda` body ([`ChildBinding::Accessor`]).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ChildBinding {
    /// `this.__field`
    Backstore,
    /// `this.field`
    Accessor,
}

/// The three objects a child's call site reads off the typed tree: the constructor's params,
/// the params lambda's body, and the object `updateStateVarsOfChildByElmtId` forwards.
/// A component the project declares: the construction, the creation frame around it, and the
/// re-render arm that forwards the child's state vars. Reuse protocols take their own entry
/// points instead (`@Reusable` / `@ReusableV2`).
fn child_frames(
    node: &super::UiNode,
    name: &str,
    meta: &'static crate::build::compile::component_index::Meta,
    payloads: &mut Payloads,
    tables: &Tables<'_>,
) -> Result<Vec<aim::Statement>, String> {
    let payload = payloads
        .nodes
        .get(&(node.line, node.col))
        .cloned()
        .ok_or_else(|| format!("{name}: no typed payload at its position"))?;
    #[cfg(test)]
    record_child("plain");
    if meta.is_reusable {
        #[cfg(test)]
        record_child("reusable");
        return recyclable_child_frames(node, name, meta, &payload, payloads, tables);
    }
    if meta.is_reusable_v2 {
        #[cfg(test)]
        record_child("reusable_v2");
        return reuse_or_create_child_frames(node, name, &payload);
    }
    let params = child_params(node, meta, &payload, payloads, tables)?;
    normal_child_frames(node, name, meta, &payload, payloads, tables, params)
}

// Which child-construction branches the gate has exercised.
//
// The gate compares one fixture at a time; a table that silently stops answering makes every
// body fall back to the built-in shape and the comparison still passes (it compares less, not
// wrongly). These counters are what the gate asserts on, so the child path cannot go vacuous
// without failing a test.
#[cfg(test)]
thread_local! {
    static CHILD_COVERAGE: std::cell::RefCell<std::collections::BTreeMap<&'static str, usize>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

#[cfg(test)]
fn record_child(branch: &'static str) {
    CHILD_COVERAGE.with(|coverage| {
        *coverage.borrow_mut().entry(branch).or_default() += 1;
    });
}

#[cfg(test)]
fn child_coverage() -> std::collections::BTreeMap<&'static str, usize> {
    CHILD_COVERAGE.with(|coverage| coverage.borrow().clone())
}

#[cfg(test)]
fn reset_child_coverage() {
    CHILD_COVERAGE.with(|coverage| coverage.borrow_mut().clear());
}

/// The ordinary child frame:
///
/// ```text
/// {
///     this.observeComponentCreation2((elmtId, isInitialRender) => {
///         if (isInitialRender) {
///             let componentCall = new Child(this, {…}, undefined, elmtId, () => { }, {…});
///             ViewPU.create(componentCall);
///             let paramsLambda = () => { return {…}; };
///             componentCall.paramsGenerator_ = paramsLambda;
///         }
///         else {
///             this.updateStateVarsOfChildByElmtId(elmtId, {…});
///         }
///     }, { name: "Child" });
///     …children…
/// }
/// ```
fn normal_child_frames(
    node: &super::UiNode,
    name: &str,
    meta: &crate::build::compile::component_index::Meta,
    payload: &NodePayload,
    payloads: &mut Payloads,
    tables: &Tables<'_>,
    params: ChildParams,
) -> Result<Vec<aim::Statement>, String> {
    let mut out = Vec::new();
    // An attribute chain on the construction is not a property of the child: the reference
    // opens a `__Common__` frame around it and closes it after the construction.
    let common = node
        .attributes
        .iter()
        .any(|attribute| attribute.name != "reuseId");
    if common {
        out.extend(common_frame(node, payload, tables)?);
    }
    let lambda = if crate::build::ets::api_available::uses_recycle_render_stack() {
        // A reused view's lambda forwards the constructor's spelling: the `@Link` argument is
        // the parent's backstore at the point release.
        params.construct.clone()
    } else {
        params.lambda.clone()
    };
    let initial = vec![
        variable_const(
            "componentCall",
            child_construction(node, name, &params.construct),
        ),
        expr_stmt(call_of(
            member(ident(child_view_class(meta)), "create"),
            vec![aim::Argument::Expression(ident("componentCall"))],
        )),
        variable_const(
            "paramsLambda",
            arrow(Vec::new(), vec![return_statement(lambda)]),
        ),
        expr_stmt(assignment(
            member(ident("componentCall"), "paramsGenerator_"),
            ident("paramsLambda"),
        )),
    ];
    let update = child_update_statement(&params.state);
    let frame = expr_stmt(call_of(
        member(this_(), "observeComponentCreation2"),
        vec![
            aim::Argument::Expression(arrow(
                vec![parameter("elmtId"), parameter("isInitialRender")],
                vec![aim::Statement::If(aim::IfStatement {
                    test: ident("isInitialRender"),
                    consequent: Box::new(aim::Statement::Block(block(initial))),
                    alternate: Some(Box::new(aim::Statement::Block(block(vec![update])))),
                    span: span(),
                })],
            )),
            aim::Argument::Expression(child_frame_name(name)),
        ],
    ));
    let mut statements = vec![frame];
    // A component with a `@BuilderParam` takes its children through that field; one without
    // takes them as ordinary child nodes after the creation call.
    if meta.builder_param.is_none() {
        statements.extend(frames(
            &node.children,
            payloads,
            tables.builders,
            tables.extends,
            tables.styles,
            tables.classify,
        )?);
    }
    out.push(aim::Statement::Block(block(statements)));
    if common {
        out.push(expr_stmt(call_of(
            member(ident("__Common__"), "pop"),
            Vec::new(),
        )));
    }
    Ok(out)
}

/// One `.stateStyles({ … })` write, as the reference writes it
/// (`process_component_build.rs::emit_state_styles`): per state a
/// `ViewStackProcessor.visualState("<state>")` open, the state's attributes, then a close.
///
/// The argument is one object literal whose members are either an inline attribute object
/// (`{ pressed: { opacity: 0.62 } }`) or a `@Styles` reference (`{ normal: this.normalStyle }`);
/// a shape other than those answers `None`, which leaves the ordinary write in place — the text
/// emitter's `false`.
fn state_style_statements(
    view: &str,
    arguments: &[aim::Argument],
    style_bodies: &std::collections::HashMap<String, Vec<aim::FrameAttribute>>,
) -> Result<Option<Vec<aim::Statement>>, String> {
    let [aim::Argument::Expression(aim::Expression::Object(states))] = arguments else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for state in &states.properties {
        if !matches!(state.kind, aim::PropertyKind::Init) || state.computed {
            return Ok(None);
        }
        let Some(key) = state.key.as_deref() else {
            return Ok(None);
        };
        let state_name = key.trim_matches(|c| c == '\'' || c == '"');
        out.push(visual_state_open(state_name));
        let Some(value) = state.value.as_ref() else {
            return Ok(None);
        };
        match value {
            // The mask turns a state body into an object literal of attributes.
            aim::Expression::Object(attributes) => {
                for attribute in &attributes.properties {
                    if !matches!(attribute.kind, aim::PropertyKind::Init) || attribute.computed {
                        return Ok(None);
                    }
                    let Some(inner_key) = attribute.key.as_deref() else {
                        return Ok(None);
                    };
                    let Some(inner_value) = attribute.value.clone() else {
                        return Ok(None);
                    };
                    out.push(expr_stmt(call_of(
                        member(ident(view), inner_key),
                        vec![aim::Argument::Expression(inner_value)],
                    )));
                }
            }
            // `{ normal: this.normalStyle }`: the `@Styles` body is inlined here.
            aim::Expression::StaticMember(member)
                if matches!(*member.object, aim::Expression::This(_)) =>
            {
                let Some(chain) = style_bodies.get(&member.property) else {
                    return Ok(None);
                };
                out.extend(style_writes(view, &member.property, chain, view)?);
            }
            _ => return Ok(None),
        }
        out.push(visual_state_close());
    }
    Ok(Some(out))
}

/// `ViewStackProcessor.visualState("<state>")`.
fn visual_state_open(state: &str) -> aim::Statement {
    expr_stmt(call_of(
        member(ident("ViewStackProcessor"), "visualState"),
        vec![aim::Argument::Expression(aim::Expression::String(
            aim::StringLiteral {
                value: state.to_string(),
                span: span(),
            },
        ))],
    ))
}

/// `ViewStackProcessor.visualState()`.
fn visual_state_close() -> aim::Statement {
    expr_stmt(call_of(
        member(ident("ViewStackProcessor"), "visualState"),
        Vec::new(),
    ))
}

/// The `__Common__` frame an attribute chain on a child construction opens.
fn common_frame(
    node: &super::UiNode,
    payload: &NodePayload,
    tables: &Tables<'_>,
) -> Result<Vec<aim::Statement>, String> {
    let no_locals = std::collections::BTreeSet::new();
    let mut wires = vec![expr_stmt(call_of(
        member(ident("__Common__"), "create"),
        Vec::new(),
    ))];
    for (attribute, arguments) in node.attributes.iter().zip(&payload.attributes) {
        if attribute.name == "animation" {
            continue;
        }
        // `.reuseId(x)` is not an attribute write on the component: it names the recycle key.
        if attribute.name == "reuseId" {
            continue;
        }
        // `bindComponentAttr` opens the same own frames a built-in's attribute chain does.
        if matches!(
            attribute.name.as_str(),
            "gesture" | "priorityGesture" | "parallelGesture" | "stateStyles"
        ) {
            return Err(format!(
                "{}.{} opens its own frame on a child's attribute chain",
                node.component, attribute.name
            ));
        }
        let values =
            rewrite_attribute_values(attribute, arguments.clone(), tables.builders, &no_locals)?;
        wires.push(expr_stmt(call_of(
            member(ident("__Common__"), &attribute.name),
            values,
        )));
    }
    Ok(vec![expr_stmt(call_of(
        member(this_(), "observeComponentCreation2"),
        vec![
            aim::Argument::Expression(arrow(
                vec![parameter("elmtId"), parameter("isInitialRender")],
                wires,
            )),
            aim::Argument::Expression(ident("__Common__")),
        ],
    ))])
}

/// The `@ReusableV2` call site: the recycle-or-create entry point takes the class and four
/// property readers instead of the create frame.
fn reuse_or_create_child_frames(
    node: &super::UiNode,
    name: &str,
    payload: &NodePayload,
) -> Result<Vec<aim::Statement>, String> {
    let page = crate::build::ets_compile::source_page().unwrap_or_default();
    let object = match payload.create.as_slice() {
        [] => aim::ObjectExpression {
            properties: Vec::new(),
            span: span(),
        },
        [aim::Argument::Expression(aim::Expression::Object(object))] => object.clone(),
        _ => {
            return Err(format!(
                "{name}: a reuse-v2 params argument that is not an object literal"
            ))
        }
    };
    let short = name.rsplit('.').next().unwrap_or(name);
    let (reuse_initializer, reuse_id) = reuse_attribute_key(node, payload);
    let api26_value =
        reuse_initializer.unwrap_or_else(|| arrow_expression(Vec::new(), string(short)));
    let legacy_key = if reuse_id.is_empty() {
        short.to_string()
    } else {
        reuse_id
    };
    let get_reuse_id = aim::Expression::Conditional(aim::ConditionalExpression {
        test: Box::new(api_target_version_at_least(26)),
        consequent: Box::new(api26_value),
        alternate: Box::new(arrow_expression(Vec::new(), string(&legacy_key))),
        span: span(),
    });
    let get_params = arrow_expression(
        Vec::new(),
        aim::Expression::Parenthesized(aim::ParenthesizedExpression {
            expression: Box::new(aim::Expression::Object(object)),
            span: span(),
        }),
    );
    let extra_info = page_object(node, &page);
    let call = expr_stmt(call_of(
        member(this_(), "reuseOrCreateNewComponent"),
        vec![aim::Argument::Expression(aim::Expression::Object(
            aim::ObjectExpression {
                properties: vec![
                    object_property("componentClass", component_name_expression(name)),
                    object_property("getParams", get_params),
                    object_property("getReuseId", get_reuse_id),
                    object_property("extraInfo", extra_info),
                ],
                span: span(),
            },
        ))],
    ));
    Ok(vec![aim::Statement::Block(block(vec![call]))])
}

/// The `@Reusable` call site: the recycle container, the reuse callback, and the create or
/// reuse arm. The render-stack frame and the `Reusable(…)` name arrive with the point release
/// (`uses_recycle_render_stack`), the pop guard one release earlier (`uses_recycle_pop`) — the
/// same two gates the text emitter reads.
fn recyclable_child_frames(
    node: &super::UiNode,
    name: &str,
    meta: &crate::build::compile::component_index::Meta,
    payload: &NodePayload,
    payloads: &mut Payloads,
    tables: &Tables<'_>,
) -> Result<Vec<aim::Statement>, String> {
    let params = child_params(node, meta, payload, payloads, tables)?;
    let api26 = crate::build::ets::api_available::uses_recycle_render_stack();
    let api_pop = crate::build::ets::api_available::uses_recycle_pop();
    let mut out = Vec::new();
    // The attribute chain of a reusable child opens its `__Common__` frame ahead of the
    // recycle container (`ProxyGroupItem.ts`, the `__Recycle__` shape).
    let common = !node.attributes.is_empty();
    if common {
        out.extend(common_frame(node, payload, tables)?);
    }
    out.push(recycle_container_frame());
    let reuse_key = reuse_key_expression(node, name, payload, tables)?;
    let initial =
        recycle_instance_statements(node, name, meta, &params, &reuse_key, api26, api_pop);
    let update = child_update_statement(&params.state);
    let mut container = Vec::new();
    if api26 {
        container.push(expr_stmt(call_of(
            ident("Reusable"),
            vec![aim::Argument::Expression(component_name_expression(name))],
        )));
    }
    let mut callback_params = vec![
        parameter("elmtId"),
        parameter("isInitialRender"),
        parameter_default("recycleNode", null_literal()),
    ];
    if api26 {
        callback_params.push(parameter_default("isPreRender", boolean(false)));
    }
    let callback = vec![
        expr_stmt(call_of(
            member(ident("ViewStackProcessor"), "StartGetAccessRecordingFor"),
            vec![aim::Argument::Expression(ident("elmtId"))],
        )),
        aim::Statement::If(aim::IfStatement {
            test: ident("isInitialRender"),
            consequent: Box::new(aim::Statement::Block(block(initial))),
            alternate: Some(Box::new(aim::Statement::Block(block(vec![update])))),
            span: span(),
        }),
        expr_stmt(call_of(
            member(ident("ViewStackProcessor"), "StopGetAccessRecording"),
            Vec::new(),
        )),
    ];
    let mut observe_arguments = vec![
        aim::Argument::Expression(reuse_key),
        aim::Argument::Expression(arrow(callback_params, callback)),
    ];
    if api26 {
        observe_arguments.push(aim::Argument::Expression(component_name_expression(name)));
    }
    container.push(expr_stmt(call_of(
        member(this_(), "observeRecycleComponentCreation"),
        observe_arguments,
    )));
    out.push(aim::Statement::Block(block(container)));
    if common {
        out.push(expr_stmt(call_of(
            member(ident("__Common__"), "pop"),
            Vec::new(),
        )));
    }
    out.push(expr_stmt(call_of(
        member(ident("__Recycle__"), "pop"),
        Vec::new(),
    )));
    Ok(out)
}

/// The `__Recycle__` frame every reusable child opens before its callback.
fn recycle_container_frame() -> aim::Statement {
    expr_stmt(call_of(
        member(this_(), "observeComponentCreation2"),
        vec![
            aim::Argument::Expression(arrow(
                vec![parameter("elmtId"), parameter("isInitialRender")],
                vec![expr_stmt(call_of(
                    member(ident("__Recycle__"), "create"),
                    Vec::new(),
                ))],
            )),
            aim::Argument::Expression(ident("__Recycle__")),
        ],
    ))
}

/// The first-render arm of a reusable child: build or reuse the instance, then hand it to the
/// recycle pool. At the point release the params lambda precedes the flag and the create call;
/// every earlier release appends it after `createRecycle`.
fn recycle_instance_statements(
    node: &super::UiNode,
    name: &str,
    meta: &crate::build::compile::component_index::Meta,
    params: &ChildParams,
    reuse_key: &aim::Expression,
    api26: bool,
    api_pop: bool,
) -> Vec<aim::Statement> {
    let mut initial = vec![variable_const(
        "componentCall",
        aim::Expression::Conditional(aim::ConditionalExpression {
            test: Box::new(ident("recycleNode")),
            consequent: Box::new(ident("recycleNode")),
            alternate: Box::new(child_construction(node, name, &params.construct)),
            span: span(),
        }),
    )];
    let mut tail = Vec::new();
    if api26 {
        tail.push(variable_const(
            "paramsLambda",
            arrow(Vec::new(), vec![return_statement(params.construct.clone())]),
        ));
        tail.push(expr_stmt(assignment(
            member(ident("componentCall"), "paramsGenerator_"),
            ident("paramsLambda"),
        )));
        tail.push(variable_const(
            "recycFlag",
            aim::Expression::Conditional(aim::ConditionalExpression {
                test: Box::new(ident("isPreRender")),
                consequent: Box::new(recycle_node_null_comparison("==")),
                alternate: Box::new(recycle_node_null_comparison("!==")),
                span: span(),
            }),
        ));
    }
    let recycle_flag = if api26 {
        ident("recycFlag")
    } else {
        recycle_node_null_comparison("!==")
    };
    let create_recycle = expr_stmt(call_of(
        member(ident(child_view_class(meta)), "createRecycle"),
        vec![
            aim::Argument::Expression(ident("componentCall")),
            aim::Argument::Expression(recycle_flag),
            aim::Argument::Expression(reuse_key.clone()),
            aim::Argument::Expression(arrow(
                Vec::new(),
                recycle_create_callback(params, api26, api_pop),
            )),
        ],
    ));
    if api26 {
        initial.extend(tail);
        initial.push(create_recycle);
    } else {
        initial.push(create_recycle);
        initial.extend(tail);
        // Below the point release the lambda is appended **after** `createRecycle`
        // (`process_component_build.rs:1223-1234`: "Below the point release the lambda is
        // appended after `createRecycle`; at 26 it was already written ahead of the flag"), so
        // the older `@Reusable` fixtures carry the same named method this branch had dropped.
        initial.push(variable_const(
            "paramsLambda",
            arrow(Vec::new(), vec![return_statement(params.lambda.clone())]),
        ));
        initial.push(expr_stmt(assignment(
            member(ident("componentCall"), "paramsGenerator_"),
            ident("paramsLambda"),
        )));
    }
    initial
}

/// `recycleNode <operator> null`.
fn recycle_node_null_comparison(operator: &str) -> aim::Expression {
    aim::Expression::Binary(aim::BinaryExpression {
        left: Box::new(ident("recycleNode")),
        operator: operator.to_string(),
        right: Box::new(null_literal()),
        span: span(),
    })
}

/// The `createRecycle` callback: an instance handed back to the pool re-reads its params, then
/// rerenders; every other shape rerenders alone.
fn recycle_create_callback(
    params: &ChildParams,
    api26: bool,
    api_pop: bool,
) -> Vec<aim::Statement> {
    let mut body = Vec::new();
    if api26 {
        body.push(render_stack_call(
            "___pushRecycleElmtIdToRenderStack",
            vec![aim::Argument::Expression(aim::Expression::Call(
                aim::CallExpression {
                    callee: Box::new(aim::Expression::StaticMember(aim::StaticMemberExpression {
                        object: Box::new(ident("recycleNode")),
                        property: "id__".to_string(),
                        optional: true,
                        span: span(),
                    })),
                    arguments: Vec::new(),
                    optional: true,
                    span: span(),
                },
            ))],
        ));
    }
    body.push(aim::Statement::If(aim::IfStatement {
        test: recycle_node_has("aboutToReuseInternal", ident("recycleNode")),
        consequent: Box::new(aim::Statement::Block(block(vec![expr_stmt(call_of(
            member(ident("recycleNode"), "aboutToReuseInternal"),
            Vec::new(),
        ))]))),
        alternate: Some(Box::new(aim::Statement::Block(block(vec![
            aim::Statement::If(aim::IfStatement {
                test: recycle_node_has(
                    "aboutToReuse",
                    member(ident("recycleNode"), "aboutToReuse"),
                ),
                consequent: Box::new(aim::Statement::Block(block(vec![expr_stmt(call_of(
                    member(ident("recycleNode"), "aboutToReuse"),
                    vec![aim::Argument::Expression(params.lambda.clone())],
                ))]))),
                alternate: None,
                span: span(),
            }),
            expr_stmt(call_of(
                member(ident("recycleNode"), "rerender"),
                Vec::new(),
            )),
        ])))),
        span: span(),
    }));
    if api_pop {
        body.push(render_stack_call(
            "___popRecycleElmtIdToRenderStack",
            Vec::new(),
        ));
    }
    body
}

/// `this.updateStateVarsOfChildByElmtId(elmtId, <state>)`: the re-render arm of every child
/// call site.
fn child_update_statement(state: &aim::Expression) -> aim::Statement {
    expr_stmt(call_of(
        member(
            this_(),
            crate::build::stage::process_custom_component::UPDATE_STATE_VARS_OF_CHIND_BY_ELMTID,
        ),
        vec![
            aim::Argument::Expression(ident("elmtId")),
            aim::Argument::Expression(state.clone()),
        ],
    ))
}

/// The two forms of a child's params: the constructor reads the parent's backstore, the params
/// lambda reads the same fields through their accessors.
/// The three params objects one child construction carries: the constructor's, the
/// `paramsLambda` body, and the `updateStateVarsOfChildByElmtId` re-send.
pub(crate) struct ChildParams {
    pub(crate) construct: aim::Expression,
    pub(crate) lambda: aim::Expression,
    pub(crate) state: aim::Expression,
}

/// The child params **on AIM alone** (`ets2aim::frames::child_statements` takes this): the
/// written params object, the child's `Meta`, the already-lowered `@BuilderParam` block (when the
/// call site wrote one) and the builder names the bare builder spellings read.
///
/// `construct_params` is `aim::Frame::construct_params`: one object literal, none at all, or a
/// shape this slice refuses (never guessed).
pub(crate) fn child_params_aim(
    view: &str,
    construct_params: &[aim::Expression],
    meta: &crate::build::compile::component_index::Meta,
    builder_children: Option<Vec<aim::Statement>>,
    builder_names: &std::collections::BTreeSet<String>,
) -> Result<ChildParams, String> {
    let written = child_object(construct_params)?;
    let mut construct = Vec::new();
    let mut lambda = Vec::new();
    let mut state = Vec::new();
    if let Some(object) = &written {
        for property in &object.properties {
            let Some(value) = &property.value else {
                return Err(format!("{view}: a params member without a value"));
            };
            let plain = matches!(property.kind, aim::PropertyKind::Init)
                && !property.computed
                && !property.shorthand
                && property.key.is_some();
            if !plain {
                // A shorthand or spread member carries no `key: value` pair for the link
                // rewrite to re-point (`fields_of` skips both), so only the `$` identifiers
                // inside its value are rewritten.
                construct.push(property_with_value(
                    property,
                    child_value(value, ChildBinding::Backstore, &meta.link_fields),
                ));
                lambda.push(property_with_value(
                    property,
                    child_value(value, ChildBinding::Accessor, &meta.link_fields),
                ));
                continue;
            }
            let key = property.key.clone().unwrap_or_default();
            let is_link = meta.link_fields.iter().any(|field| field == &key);
            #[cfg(test)]
            if is_link {
                record_child("link");
            }
            // A child's params object carries builder references as **bare** values
            // (`{ title: this.sheetTitle.bind(this) }` — `parseBuilderNode` at an object
            // property position, never the `{ builder: … }` wrapper a
            // `CUSTOM_BUILDER_PROPERTIES` write takes).
            let (backstore, accessor) = if is_link {
                match (
                    link_replacement(value, ChildBinding::Backstore),
                    link_replacement(value, ChildBinding::Accessor),
                ) {
                    (Some(backstore), Some(accessor)) => (backstore, accessor),
                    _ => (
                        child_value(value, ChildBinding::Backstore, &meta.link_fields),
                        child_value(value, ChildBinding::Accessor, &meta.link_fields),
                    ),
                }
            } else {
                (
                    child_value(value, ChildBinding::Backstore, &meta.link_fields),
                    child_value(value, ChildBinding::Accessor, &meta.link_fields),
                )
            };
            // A builder **call** takes its arguments bound (`this.headerB.bind(this, row.name)`,
            // `fixtures/property-access-this` golden 235) while a builder **reference** stays as
            // written (`{ header: this.footerB, label: 'x' }`, same golden 212): only the call
            // position binds, which is what `rewrite_child_position` applies.
            let backstore = rewrite_child_position(backstore, builder_names);
            let accessor = rewrite_child_position(accessor, builder_names);
            construct.push(object_property(&key, backstore));
            lambda.push(object_property(&key, accessor));
            // `updateStateVarsOfChildByElmtId` re-sends the fields the child owns
            // (`@Prop`/`@ObjectLink`/`@Param`), read back through their accessors.
            if meta.state_vars.iter().any(|name| name == &key) {
                #[cfg(test)]
                record_child("state_vars");
                state.push(object_property(
                    &key,
                    child_value(value, ChildBinding::Accessor, &meta.link_fields),
                ));
            }
        }
    }
    // A `@BuilderParam` field receives the call site's child block as an arrow function inside
    // the params object, in both spellings (the children themselves are not re-pointed).
    if let (Some(field), Some(children)) = (meta.builder_param.as_ref(), builder_children) {
        #[cfg(test)]
        record_child("builder_param");
        let entry = object_property(field, arrow(Vec::new(), children));
        construct.push(entry.clone());
        lambda.push(entry);
    }
    Ok(ChildParams {
        construct: object_expression(construct),
        lambda: object_expression(lambda),
        state: object_expression(state),
    })
}

/// The same for one reader node: takes the written object off the payload and lowers a
/// `@BuilderParam` block before handing over to [`child_params_aim`].
fn child_params(
    node: &super::UiNode,
    meta: &crate::build::compile::component_index::Meta,
    payload: &NodePayload,
    payloads: &mut Payloads,
    tables: &Tables<'_>,
) -> Result<ChildParams, String> {
    let construct_params: Vec<aim::Expression> = payload
        .create
        .iter()
        .map(|argument| match argument {
            aim::Argument::Expression(expression) => Ok(expression.clone()),
            _ => Err("a child params argument that is not an expression".to_string()),
        })
        .collect::<Result<_, String>>()?;
    let builder_names: std::collections::BTreeSet<String> = tables
        .builders
        .iter()
        .map(|builder| builder.name.clone())
        .collect();
    let builder_children = if node.has_block {
        Some(frames(
            &node.children,
            payloads,
            tables.builders,
            tables.extends,
            tables.styles,
            tables.classify,
        )?)
    } else {
        None
    };
    child_params_aim(
        &node.component,
        &construct_params,
        meta,
        builder_children,
        &builder_names,
    )
}

/// The written params object, or `None` when the construction wrote none (which the text
/// emitter spells `{}`).
fn child_object(
    construct_params: &[aim::Expression],
) -> Result<Option<aim::ObjectExpression>, String> {
    match construct_params {
        [] => Ok(None),
        [aim::Expression::Object(object)] => Ok(Some(object.clone())),
        [_] => Err("a child params argument that is not an object literal".to_string()),
        _ => Err("a child construction with more than one params argument".to_string()),
    }
}

/// The `$field` identifiers a params object carries, in the link target's spelling.
///
/// The reference rewrites every `$name` token of the params text whose name is a field of the
/// parent with a backstore (`token_edits`), not only the members a `@Link` names.
fn child_value(
    expression: &aim::Expression,
    binding: ChildBinding,
    links: &[String],
) -> aim::Expression {
    // The **backstore** spelling is `$x` in the source and `this.__x` in the generated text, and
    // it does not depend on this class's field list: the text emitter rewrites every `$` read it
    // sees (`expand_dollar_bindings`), including on the V2 route and on a child whose parent
    // fields the reader has not published yet. Asking `is_v1_field` here left `{total: $count}`
    // unrewritten in AIM (R7C `AIM-EXPAND` `child-params`/`link` cases), so the backstore form
    // goes through the unconditional reader (`rewrite_dollar_reads`) instead.
    if matches!(binding, ChildBinding::Backstore) {
        return rewrite_dollar_links(expression.clone(), links);
    }
    let mut expression = expression.clone();
    crate::aim::pass::assembly::walk_expression(&mut expression, &mut |node| {
        let name = match node {
            aim::Expression::Identifier(id) => {
                let Some(rest) = id.name.strip_prefix('$') else {
                    return;
                };
                if rest.starts_with('$') || !crate::build::ets_compile::is_v1_field(rest) {
                    #[cfg(test)]
                    eprintln!("CHILD-DOLLAR skip {rest}");
                    return;
                }
                rest.to_string()
            }
            _ => return,
        };
        *node = match binding {
            ChildBinding::Backstore => member(this_(), &format!("__{name}")),
            ChildBinding::Accessor => member(this_(), &name),
        };
    });
    expression
}

/// The parent property a `@Link` argument names, in the form the target side takes
/// (`process_custom_component::link_source`).
///
/// Only the three spellings the reference reduces to a property are re-pointed; anything else
/// keeps the expression it was written with instead of inventing a backstore for it.
pub(crate) fn link_replacement(
    expression: &aim::Expression,
    binding: ChildBinding,
) -> Option<aim::Expression> {
    let name = match expression {
        aim::Expression::Identifier(id) => {
            let rest = id.name.strip_prefix('$')?;
            if rest.starts_with('$') {
                return None;
            }
            rest.to_string()
        }
        aim::Expression::StaticMember(member) => {
            if !matches!(*member.object, aim::Expression::This(_)) {
                return None;
            }
            member
                .property
                .strip_prefix('$')
                .unwrap_or(&member.property)
                .to_string()
        }
        _ => return None,
    };
    let is_property = !name.is_empty()
        && !name.starts_with(|character: char| character.is_ascii_digit())
        && name
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_' || character == '$');
    if !is_property {
        return None;
    }
    Some(match binding {
        ChildBinding::Backstore => member(this_(), &format!("__{name}")),
        ChildBinding::Accessor => member(this_(), &name),
    })
}

/// `new <name>(this, <params>, undefined, elmtId, () => { }, { page, line, col })`.
fn child_construction(
    node: &super::UiNode,
    name: &str,
    params: &aim::Expression,
) -> aim::Expression {
    let page = crate::build::ets_compile::source_page().unwrap_or_default();
    aim::Expression::New(aim::NewExpression {
        callee: Box::new(component_name_expression(name)),
        arguments: vec![
            frame_receiver(),
            params.clone(),
            undefined(),
            ident("elmtId"),
            arrow(Vec::new(), Vec::new()),
            page_object(node, &page),
        ],
        span: span(),
    })
}

/// `{ page: "<page>", line: <line>, col: <col> }`: the construction's source coordinate.
fn page_object(node: &super::UiNode, page: &str) -> aim::Expression {
    aim::Expression::Object(aim::ObjectExpression {
        properties: vec![
            object_property("page", string(page)),
            object_property("line", number(node.line)),
            object_property("col", number(node.col)),
        ],
        span: span(),
    })
}

/// The frame's second argument: `{ name: "<innermost identifier>" }`.
///
/// A component reached through a namespace import constructs as `new Names.Card(…)` but
/// registers the frame as `{ name: "Card" }`.
fn child_frame_name(name: &str) -> aim::Expression {
    let frame_name = name.rsplit('.').next().unwrap_or(name);
    aim::Expression::Object(aim::ObjectExpression {
        properties: vec![object_property("name", string(frame_name))],
        span: span(),
    })
}

/// The class whose `create`/`createRecycle` call the child's frame emits.
fn child_view_class(meta: &crate::build::compile::component_index::Meta) -> &'static str {
    match meta.protocol {
        crate::build::compile::component_index::Protocol::V2 => "ViewV2",
        crate::build::compile::component_index::Protocol::V1 => "ViewPU",
    }
}

/// A component name as an expression: `Card` an identifier, `Names.Card` a member chain.
fn component_name_expression(name: &str) -> aim::Expression {
    let mut segments = name.split('.');
    let first = segments.next().unwrap_or(name);
    let mut expression = ident(first);
    for segment in segments {
        expression = member(expression, segment);
    }
    expression
}

/// The recycle key a `@Reusable` call site passes to
/// `observeRecycleComponentCreation`/`createRecycle`: the rewritten `.reuseId(…)` argument, or
/// the component's own name.
fn reuse_key_expression(
    node: &super::UiNode,
    name: &str,
    payload: &NodePayload,
    tables: &Tables<'_>,
) -> Result<aim::Expression, String> {
    let Some(index) = node
        .attributes
        .iter()
        .position(|attribute| attribute.name == "reuseId")
    else {
        return Ok(string(name));
    };
    let Some(arguments) = payload.attributes.get(index) else {
        return Err(format!(
            "{name}: the reuseId attribute has no typed payload"
        ));
    };
    let no_locals = std::collections::BTreeSet::new();
    let values = rewrite_attribute_values(
        &node.attributes[index],
        arguments.clone(),
        tables.builders,
        &no_locals,
    )?;
    match values.as_slice() {
        [aim::Argument::Expression(expression)] => Ok(expression.clone()),
        _ => Err(format!(
            "{name}: the reuseId attribute did not lower to one value"
        )),
    }
}

/// The `reuseId` a `.reuse({ reuseId: … })` attribute names, in the two forms the reference
/// keeps (`setReuseAttributeInfo`): the initializer itself, and — when that initializer is an
/// arrow function returning a string literal — that literal's text.
fn reuse_attribute_key(
    node: &super::UiNode,
    payload: &NodePayload,
) -> (Option<aim::Expression>, String) {
    let Some(index) = node
        .attributes
        .iter()
        .position(|attribute| attribute.name == "reuse")
    else {
        return (None, String::new());
    };
    let Some(arguments) = payload.attributes.get(index) else {
        return (None, String::new());
    };
    let [aim::Argument::Expression(aim::Expression::Object(object))] = arguments.as_slice() else {
        return (None, String::new());
    };
    let Some(initializer) = object_property_value(object, "reuseId") else {
        return (None, String::new());
    };
    let id = arrow_string_body(initializer).unwrap_or_default();
    (Some(initializer.clone()), id)
}

/// One property of an object literal by key, when it is written `key: value`.
fn object_property_value<'a>(
    object: &'a aim::ObjectExpression,
    key: &str,
) -> Option<&'a aim::Expression> {
    object
        .properties
        .iter()
        .find(|property| {
            matches!(property.kind, aim::PropertyKind::Init)
                && !property.computed
                && !property.shorthand
                && property.key.as_deref() == Some(key)
        })
        .and_then(|property| property.value.as_ref())
}

/// The string literal an arrow function returns, when its body is one.
fn arrow_string_body(expression: &aim::Expression) -> Option<String> {
    let aim::Expression::Arrow(arrow) = expression else {
        return None;
    };
    let aim::ArrowBody::Expression(body) = &arrow.body else {
        return None;
    };
    match &**body {
        aim::Expression::String(literal) => Some(literal.value.clone()),
        _ => None,
    }
}

/// An arrow function whose body is an expression: `() => <expression>`.
fn arrow_expression(params: Vec<aim::Parameter>, body: aim::Expression) -> aim::Expression {
    aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params,
        return_type_facts: aim::TypeFacts::none(),
        body: aim::ArrowBody::Expression(Box::new(body)),
        is_async: false,
        span: span(),
    })
}

/// `getUINativeModule().common.getApiTargetVersion() >= <level>`.
fn api_target_version_at_least(level: usize) -> aim::Expression {
    aim::Expression::Binary(aim::BinaryExpression {
        left: Box::new(call_of(
            member(
                member(call_of(ident("getUINativeModule"), Vec::new()), "common"),
                "getApiTargetVersion",
            ),
            Vec::new(),
        )),
        operator: ">=".to_string(),
        right: Box::new(number(level)),
        span: span(),
    })
}

/// `if (this.___pushRecycleElmtIdToRenderStack && typeof … === "function") { … }`: the
/// render-stack bracket a recycled render keeps.
fn render_stack_call(method: &str, arguments: Vec<aim::Argument>) -> aim::Statement {
    let member_expression = member(this_(), method);
    let existence = goal_binary(
        "&&",
        member_expression.clone(),
        goal_binary(
            "===",
            aim::Expression::Unary(aim::UnaryExpression {
                operator: "typeof".to_string(),
                argument: Box::new(member_expression.clone()),
                span: span(),
            }),
            string("function"),
        ),
    );
    aim::Statement::If(aim::IfStatement {
        test: existence,
        consequent: Box::new(aim::Statement::Block(block(vec![expr_stmt(call_of(
            member_expression,
            arguments,
        ))]))),
        alternate: None,
        span: span(),
    })
}

/// `recycleNode && typeof recycleNode.<method> === "function"`.
/// `recycleNode.aboutToReuseInternal && typeof recycleNode.aboutToReuseInternal === "function"`,
/// or the `aboutToReuse` form.
///
/// The two guards differ in their **left** operand: the reference tests `recycleNode` itself for
/// `aboutToReuseInternal` but `recycleNode.aboutToReuse` for `aboutToReuse`
/// (`process_component_build.rs:1193-1204`), so the reader is a parameter rather than a constant.
fn recycle_node_has(method: &str, left: aim::Expression) -> aim::Expression {
    goal_binary(
        "&&",
        left,
        goal_binary(
            "===",
            aim::Expression::Unary(aim::UnaryExpression {
                operator: "typeof".to_string(),
                argument: Box::new(member(ident("recycleNode"), method)),
                span: span(),
            }),
            string("function"),
        ),
    )
}

fn goal_binary(operator: &str, left: aim::Expression, right: aim::Expression) -> aim::Expression {
    aim::Expression::Binary(aim::BinaryExpression {
        left: Box::new(left),
        operator: operator.to_string(),
        right: Box::new(right),
        span: span(),
    })
}

fn null_literal() -> aim::Expression {
    aim::Expression::Null(aim::NullLiteral { span: span() })
}

/// A parameter with a default value: `recycleNode = null`.
fn parameter_default(name: &str, default: aim::Expression) -> aim::Parameter {
    let mut parameter = parameter(name);
    parameter.default = Some(default);
    parameter
}

fn return_statement(argument: aim::Expression) -> aim::Statement {
    aim::Statement::Return(aim::ReturnStatement {
        argument: Some(argument),
        span: span(),
    })
}

fn object_expression(properties: Vec<aim::ObjectProperty>) -> aim::Expression {
    aim::Expression::Object(aim::ObjectExpression {
        properties,
        span: span(),
    })
}

fn property_with_value(
    property: &aim::ObjectProperty,
    value: aim::Expression,
) -> aim::ObjectProperty {
    let mut copy = property.clone();
    copy.value = Some(value);
    copy
}
/// `checkLazyCreate`'s deep form: a `ListItem` root is created with `create(() => { }, false)`
/// inside `itemCreation2`, and its children expand in `observedDeepRender`.
#[allow(clippy::too_many_arguments)] // source + key + root + three tables + classifier + names
pub(crate) fn lazy_for_each_deep(
    loop_: &super::UiLoop,
    payloads: &mut Payloads,
    root_node: Option<&super::UiNode>,
    source: aim::Expression,
    key: Option<aim::Expression>,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    let Some(root_node) = root_node else {
        return Err("a deep-render LazyForEach without a root node".to_string());
    };
    let root = root_node.component.clone();
    let root_payload = payloads
        .nodes
        .get(&(root_node.line, root_node.col))
        .cloned()
        .ok_or_else(|| format!("{root}: no typed payload at its position"))?;
    let mut creation_two = vec![expr_stmt(call_of(
        member(ident(&root), "create"),
        vec![
            aim::Argument::Expression(arrow(Vec::new(), Vec::new())),
            aim::Argument::Expression(boolean(false)),
        ],
    ))];
    creation_two.extend(frame_attributes_for(
        &root,
        root_node,
        &root_payload,
        &Tables {
            builders,
            extends,
            styles,
            classify,
        },
        &payloads.style_bodies,
        &payloads.locals,
    )?);
    let item_creation_two = variable_const(
        "itemCreation2",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            creation_two,
        ),
    );
    let mut observed = vec![expr_stmt(call_of(
        member(this_(), "observeComponentCreation2"),
        vec![
            aim::Argument::Expression(ident("itemCreation2")),
            aim::Argument::Expression(ident(&root)),
        ],
    ))];
    observed.extend(frames(
        &root_node.children,
        payloads,
        builders,
        extends,
        styles,
        classify,
    )?);
    observed.push(pop_statement(&root));
    let observed = variable_const("observedDeepRender", arrow(Vec::new(), observed));
    let mut body = vec![variable_const(&loop_.item, ident("_item"))];
    body.push(aim::Statement::Block(block(vec![
        item_creation_two,
        observed,
        expr_stmt(call_of(ident("observedDeepRender"), Vec::new())),
    ])));
    let mut parameters = vec![parameter("_item")];
    if let Some(index) = &loop_.index_parameter {
        parameters.push(index_parameter(index)?);
    }
    let mut out = vec![variable_const(
        "__lazyForEachItemGenFunction",
        arrow(parameters, body),
    )];
    let mut create = vec![
        aim::Argument::Expression(string("1")),
        aim::Argument::Expression(this_()),
        aim::Argument::Expression(source),
        aim::Argument::Expression(ident("__lazyForEachItemGenFunction")),
    ];
    if let Some(key) = key {
        out.push(variable_const("__lazyForEachItemIdFunc", key));
        create.push(aim::Argument::Expression(ident("__lazyForEachItemIdFunc")));
    }
    out.push(expr_stmt(call_of(
        member(ident("LazyForEach"), "create"),
        create,
    )));
    out.push(pop_statement("LazyForEach"));
    Ok(vec![aim::Statement::Block(block(out))])
}

/// `LazyForEach`: the item generator, then the `LazyForEach.create` frame and its pop. A
/// `ListItem` root takes the deep-render indirection (`checkLazyCreate`); that form is the
/// `emit_lazy_for_each` deep branch and is refused here.
fn lazy_for_each_frames(
    loop_: &super::UiLoop,
    payloads: &mut Payloads,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    let Some(ControlPayload::Loop { source, key, .. }) = payloads.control.pop_front() else {
        return Err("a LazyForEach without a lowered source".to_string());
    };
    if !loop_.attributes.is_empty() {
        return Err("LazyForEach attribute writes".to_string());
    }
    if !is_identifier_text(&loop_.item) {
        return Err("a LazyForEach item that is not a plain name".to_string());
    }
    let root_node = loop_.body.iter().find_map(|item| match item {
        super::UiItem::Node(node) => Some(node),
        _ => None,
    });
    if root_node.is_some_and(|node| super::needs_deep_render(&node.component)) {
        return lazy_for_each_deep(
            loop_,
            payloads,
            root_node,
            *source,
            key.map(|key| *key),
            builders,
            extends,
            styles,
            classify,
        );
    }
    let mut body = vec![variable_const(&loop_.item, ident("_item"))];
    body.extend(frames(
        &loop_.body,
        payloads,
        builders,
        extends,
        styles,
        classify,
    )?);
    let mut parameters = vec![parameter("_item")];
    if let Some(index) = &loop_.index_parameter {
        parameters.push(index_parameter(index)?);
    }
    let generator = variable_const("__lazyForEachItemGenFunction", arrow(parameters, body));
    let mut out = vec![generator];
    let source = *source;
    let mut create = vec![
        aim::Argument::Expression(string("1")),
        aim::Argument::Expression(this_()),
        aim::Argument::Expression(source),
        aim::Argument::Expression(ident("__lazyForEachItemGenFunction")),
    ];
    if let Some(key) = key {
        out.push(variable_const("__lazyForEachItemIdFunc", *key));
        create.push(aim::Argument::Expression(ident("__lazyForEachItemIdFunc")));
    }
    out.push(expr_stmt(call_of(
        member(ident("LazyForEach"), "create"),
        create,
    )));
    out.push(pop_statement("LazyForEach"));
    Ok(vec![aim::Statement::Block(block(out))])
}

/// `checkLazyCreate`: a `ListItem` gets the `itemCreation` / `itemCreation2` /
/// `deepRenderFunction` triple, and `create` takes the render function as its first argument.
pub(crate) fn list_item_frames(
    node: &super::UiNode,
    payloads: &mut Payloads,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
) -> Result<Vec<aim::Statement>, String> {
    if crate::build::ets_compile::is_reusable_component() {
        return Err("a reusable ListItem".to_string());
    }
    // The wrapper block's span is allocated **first**: `abc/lexscope.rs::slot_sites` matches a
    // declaration's site only when `site.start <=` the reference's position, so a block whose
    // span sorts after its contents cannot own them.
    let wrapper_span = span();
    let payload = payloads
        .nodes
        .get(&(node.line, node.col))
        .cloned()
        .ok_or_else(|| "ListItem: no typed payload at its position".to_string())?;
    let create_arguments = match &node.create_args {
        Some(written) => {
            if crate::build::lex::split_top_level_commas(written).len() != payload.create.len() {
                return Err("ListItem: its arguments did not lower".to_string());
            }
            let mut arguments = vec![
                aim::Argument::Expression(ident("deepRenderFunction")),
                aim::Argument::Expression(boolean(true)),
            ];
            arguments.extend(rewrite_backstores(&payload.create, classify));
            arguments
        }
        None => vec![
            aim::Argument::Expression(ident("deepRenderFunction")),
            aim::Argument::Expression(boolean(true)),
        ],
    };
    let create = || {
        expr_stmt(call_of(
            member(ident("ListItem"), "create"),
            create_arguments.clone(),
        ))
    };
    let start = expr_stmt(call_of(
        member(ident("ViewStackProcessor"), "StartGetAccessRecordingFor"),
        vec![aim::Argument::Expression(ident("elmtId"))],
    ));
    let stop = expr_stmt(call_of(
        member(ident("ViewStackProcessor"), "StopGetAccessRecording"),
        Vec::new(),
    ));
    let guarded_pop = if_statement(
        aim::Expression::Unary(aim::UnaryExpression {
            operator: "!".to_string(),
            argument: Box::new(ident("isInitialRender")),
            span: span(),
        }),
        block(vec![pop_statement("ListItem")]),
    );
    let item_creation = variable_const(
        "itemCreation",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            vec![start, create(), guarded_pop, stop],
        ),
    );
    // `itemCreation2` carries the creation and the attribute writes.
    let mut creation_two = vec![create()];
    creation_two.extend(frame_attributes_for(
        "ListItem",
        node,
        &payload,
        &Tables {
            builders,
            extends,
            styles,
            classify,
        },
        &payloads.style_bodies,
        &payloads.locals,
    )?);
    let item_creation_two = variable_const(
        "itemCreation2",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            creation_two,
        ),
    );
    let mut deep = vec![expr_stmt(call_of(
        ident("itemCreation"),
        vec![
            aim::Argument::Expression(ident("elmtId")),
            aim::Argument::Expression(ident("isInitialRender")),
        ],
    ))];
    deep.extend(frames(
        &node.children,
        payloads,
        builders,
        extends,
        styles,
        classify,
    )?);
    deep.push(pop_statement("ListItem"));
    let deep_render = variable_const(
        "deepRenderFunction",
        arrow(
            vec![parameter("elmtId"), parameter("isInitialRender")],
            deep,
        ),
    );
    let observe = expr_stmt(call_of(
        member(this_(), "observeComponentCreation2"),
        vec![
            aim::Argument::Expression(ident("itemCreation2")),
            aim::Argument::Expression(ident("ListItem")),
        ],
    ));
    Ok(vec![aim::Statement::Block(aim::Block {
        directives: Vec::new(),
        statements: vec![
            item_creation,
            item_creation_two,
            deep_render,
            observe,
            pop_statement("ListItem"),
        ],
        span: wrapper_span,
    })])
}

/// `itemCreation2`'s attribute writes: the ordinary order (animation context, `@Extend`,
/// `@AnimatableExtend`, plain writes) on the `ListItem` receiver.
fn frame_attributes_for(
    name: &str,
    node: &super::UiNode,
    payload: &NodePayload,
    tables: &Tables<'_>,
    style_bodies: &std::collections::HashMap<String, Vec<aim::FrameAttribute>>,
    locals: &std::collections::BTreeSet<String>,
) -> Result<Vec<aim::Statement>, String> {
    if crate::build::ets_compile::is_reusable_component() {
        return Err("a reusable ListItem".to_string());
    }
    let animation_slot = node
        .attributes
        .iter()
        .position(|attribute| attribute.name == "animation");
    let animation_open = animation_slot.is_some_and(|slot| slot > 0);
    let mut out = Vec::new();
    let mut animation_closed = false;
    if animation_open {
        if let Some(arguments) = animation_slot.and_then(|slot| payload.attributes.get(slot)) {
            out.push(context_animation(arguments.clone())?);
        }
    }
    for (attribute, arguments) in node.attributes.iter().zip(&payload.attributes) {
        if attribute.name == "animation" {
            if animation_slot.is_some() && !animation_closed {
                out.push(context_animation_null());
                animation_closed = true;
            }
            continue;
        }
        if let Some(extend) = tables
            .extends
            .iter()
            .find(|extend| extend.name == attribute.name && extend.comp == name)
        {
            out.push(expr_stmt(call_of(
                ident(&format!("__{}__{}", extend.comp, extend.name)),
                arguments.clone(),
            )));
            continue;
        }
        if tables
            .styles
            .iter()
            .any(|style| style.name == attribute.name)
        {
            let Some(chain) = style_bodies.get(&attribute.name) else {
                return Err(format!(
                    "{name}.{} has no typed @Styles body",
                    attribute.name
                ));
            };
            out.extend(style_writes(name, &attribute.name, chain, name)?);
            continue;
        }
        if crate::build::stage::process_ui_syntax::is_animatable_extend(name, &attribute.name) {
            out.push(animatable_statement(&attribute.name, arguments.clone()));
            continue;
        }
        // A gesture attribute is not a write: it opens the runtime's gesture context
        // (`globalThis.Gesture.create(GesturePriority.Low); … pop();`) and the statements come
        // from the same shared construction the typed walker uses
        // (`ets2aim::frames::gesture_statements`), so every path emits one shape
        // (`fixtures/configuration-page` golden 1633-1645).
        if let Some(mode) = crate::build::lower::ets2aim::frames::gesture_mode(&attribute.name) {
            let mut lowered = Vec::with_capacity(arguments.len());
            for argument in arguments {
                match argument {
                    aim::Argument::Expression(expression) => lowered.push(expression.clone()),
                    aim::Argument::Spread(_) => {
                        return Err(format!(
                            "{name}.{}: a spread gesture argument",
                            attribute.name
                        ))
                    }
                }
            }
            let frame_attribute = aim::FrameAttribute {
                name: attribute.name.clone(),
                argument_count: lowered.len(),
                arguments: lowered,
                span: span(),
            };
            let Some(statements) =
                crate::build::lower::ets2aim::frames::gesture_statements(mode, &frame_attribute)
            else {
                return Err(format!(
                    "{name}.{}: the gesture chain did not read",
                    attribute.name
                ));
            };
            out.extend(statements);
            continue;
        }
        out.push(attribute_write_statement(
            name,
            attribute,
            arguments.clone(),
            tables.builders,
            locals,
        )?);
    }
    if animation_slot.is_some() && !animation_closed {
        out.push(context_animation_null());
    }
    let _ = &tables.styles;
    let _ = &tables.classify;
    Ok(out)
}

/// The name sets one construction reads besides its tables.
struct Scope<'a> {
    locals: &'a std::collections::BTreeSet<String>,
    style_bodies: &'a std::collections::HashMap<String, Vec<aim::FrameAttribute>>,
}

/// An `@Styles` attribute name expands to its declared chain **in place of** the one write:
/// `Text("x").cardStyle()` becomes `Text.width(1)` (`fixtures/ui-styles-global`,
/// `fixtures/styles-extend`; the reference re-hands the body to `bindComponentAttr`).
fn style_writes(
    view: &str,
    attribute: &str,
    chain: &[aim::FrameAttribute],
    label: &str,
) -> Result<Vec<aim::Statement>, String> {
    let mut out = Vec::with_capacity(chain.len());
    for link in chain {
        if link.arguments.len() < link.argument_count {
            return Err(format!("{label}.{attribute}: a spread @Styles argument"));
        }
        out.push(plain_attribute_statement(
            view,
            &link.name,
            link.arguments
                .iter()
                .cloned()
                .map(aim::Argument::Expression)
                .collect(),
        ));
    }
    Ok(out)
}

/// A write whose arguments are already AIM: an `@Styles` body's links carry no source text.
fn plain_attribute_statement(
    node_name: &str,
    attribute: &str,
    arguments: Vec<aim::Argument>,
) -> aim::Statement {
    expr_stmt(call_of(member(ident(node_name), attribute), arguments))
}

/// A `@Reusable` view's inner writes: `@Extend` / `@AnimatableExtend` calls stay above the guard,
/// the dynamic writes run every render, and the static ones go inside the first-render guard.
fn guarded_writes(
    node: &super::UiNode,
    payload: &NodePayload,
    builders: &[crate::build::ets::Builder],
    extends: &[crate::build::ets::ExtendFn],
    styles: &[crate::build::ets::StyleFn],
    classify: &super::ClassifyCtx,
    scope: &Scope<'_>,
) -> Result<Vec<aim::Statement>, String> {
    let name = &node.component;
    let pairs: Vec<(&super::UiAttribute, &Vec<aim::Argument>)> =
        node.attributes.iter().zip(&payload.attributes).collect();
    let mut out = Vec::new();
    // An `@Extend` helper is a free function, so the reference emits it before the guard.
    for (attribute, arguments) in &pairs {
        if let Some(extend) = extends
            .iter()
            .find(|extend| extend.name == attribute.name && extend.comp == *name)
        {
            if arguments.len() != crate::build::lex::split_top_level_commas(&attribute.args).len() {
                return Err(format!(
                    "{name}.{}: its @Extend arguments did not lower",
                    attribute.name
                ));
            }
            out.push(expr_stmt(call_of(
                ident(&format!("__{}__{}", extend.comp, extend.name)),
                (*arguments).clone(),
            )));
        }
    }
    // An `@AnimatableExtend` call keeps the same position for the same reason.
    for (attribute, arguments) in &pairs {
        if crate::build::stage::process_ui_syntax::is_animatable_extend(name, &attribute.name) {
            out.push(animatable_statement(&attribute.name, (*arguments).clone()));
        }
    }
    let mut dynamic: Vec<aim::Statement> = Vec::new();
    let mut statics: Vec<aim::Statement> = Vec::new();
    for (attribute, arguments) in &pairs {
        if attribute.name == "animation" {
            continue;
        }
        // A gesture link opens a frame of its own, and in a `@Reusable` view the reference keeps
        // it in the **dynamic** half (`emit_guarded_attribute_writes`: `emit_attribute_own_frame`
        // → `dynamic.push`) — a gesture is re-created on every render, never first-render only.
        if let Some(mode) = crate::build::lower::ets2aim::frames::gesture_mode(&attribute.name) {
            let mut lowered = Vec::with_capacity(arguments.len());
            for argument in arguments.iter() {
                match argument {
                    aim::Argument::Expression(expression) => lowered.push(expression.clone()),
                    aim::Argument::Spread(_) => {
                        return Err(format!(
                            "{name}.{}: a spread gesture argument",
                            attribute.name
                        ))
                    }
                }
            }
            let frame_attribute = aim::FrameAttribute {
                name: attribute.name.clone(),
                argument_count: lowered.len(),
                arguments: lowered,
                span: span(),
            };
            let Some(statements) =
                crate::build::lower::ets2aim::frames::gesture_statements(mode, &frame_attribute)
            else {
                return Err(format!(
                    "{name}.{}: the gesture chain did not read",
                    attribute.name
                ));
            };
            dynamic.extend(statements);
            continue;
        }
        // `emit_guarded_attribute_writes` hands a `stateStyles` to `emit_attribute_own_frame`
        // and files the whole expansion with the **dynamic** writes, so the states are not
        // classified write by write here either.
        if attribute.name == "stateStyles" {
            if let Some(statements) = state_style_statements(name, arguments, scope.style_bodies)? {
                dynamic.extend(statements);
                continue;
            }
        }
        if extends
            .iter()
            .any(|extend| extend.name == attribute.name && extend.comp == *name)
        {
            continue;
        }
        if styles.iter().any(|style| style.name == attribute.name) {
            // An `@Styles` body is an attribute chain of its own, classified write by write: its
            // static writes are unshifted into the static set (heading it, in body order) and its
            // dynamic writes join the dynamic list (`emit_guarded_attribute_writes`).
            let Some(chain) = scope.style_bodies.get(&attribute.name) else {
                return Err(format!(
                    "{name}.{} has no typed @Styles body",
                    attribute.name
                ));
            };
            for link in chain {
                if link.arguments.len() < link.argument_count {
                    return Err(format!("{name}.{}: a spread @Styles argument", link.name));
                }
                let arguments: Vec<aim::Argument> = link
                    .arguments
                    .iter()
                    .cloned()
                    .map(aim::Argument::Expression)
                    .collect();
                let statement = plain_attribute_statement(name, &link.name, arguments.clone());
                if arguments_regular(&arguments, classify) {
                    statics.insert(0, statement);
                } else {
                    dynamic.push(statement);
                }
            }
            continue;
        }
        if crate::build::stage::process_ui_syntax::is_animatable_extend(name, &attribute.name) {
            continue;
        }
        let write = attribute_write_statement(
            name,
            attribute,
            (*arguments).clone(),
            builders,
            scope.locals,
        )?;
        if arguments_regular(arguments, classify) {
            statics.push(write);
        } else {
            dynamic.push(write);
        }
    }
    out.extend(dynamic);
    if !statics.is_empty() {
        out.push(if_statement(ident("isInitialRender"), block(statics)));
    }
    Ok(out)
}

/// One attribute write: `.bind(this)` for a builder-reference attribute, a plain call otherwise.

fn attribute_write_statement(
    node_name: &str,
    attribute: &super::UiAttribute,
    arguments: Vec<aim::Argument>,
    builders: &[crate::build::ets::Builder],
    locals: &std::collections::BTreeSet<String>,
) -> Result<aim::Statement, String> {
    if arguments.len() != crate::build::lex::split_top_level_commas(&attribute.args).len() {
        return Err(format!(
            "{node_name}.{}: its arguments did not lower",
            attribute.name
        ));
    }
    let arguments = rewrite_attribute_values(attribute, arguments, builders, locals)?;
    let callee = if super::binds_attribute_function(&attribute.name) {
        // A builder-reference attribute keeps its receiver as a partial application:
        // `X.<name>.bind(this)(args)`.
        call_of(
            member(member(ident(node_name), &attribute.name), "bind"),
            vec![aim::Argument::Expression(this_())],
        )
    } else {
        member(ident(node_name), &attribute.name)
    };
    Ok(expr_stmt(call_of(callee, arguments)))
}

/// `name(args, elmtId, isInitialRender, this)`: an `@AnimatableExtend` call site.
fn animatable_statement(name: &str, mut arguments: Vec<aim::Argument>) -> aim::Statement {
    arguments.push(aim::Argument::Expression(ident("elmtId")));
    arguments.push(aim::Argument::Expression(ident("isInitialRender")));
    arguments.push(aim::Argument::Expression(this_()));
    expr_stmt(call_of(ident(name), arguments))
}

// ---------------------------------------------------------------------------
// The static/dynamic split a `@Reusable` view's writes are classified by
// ---------------------------------------------------------------------------

/// `attribute_is_static`, on AIM arguments: a literal, an arrow, an `$r`/`$rawfile` call, an
/// object/array of regular values, an enum member (`Enum.Value`) or a plain `this.<field>` read.
fn arguments_regular(arguments: &[aim::Argument], classify: &super::ClassifyCtx) -> bool {
    arguments.iter().all(|argument| match argument {
        aim::Argument::Spread(_) => false,
        aim::Argument::Expression(expression) => expression_regular(expression, classify),
    })
}

fn expression_regular(expression: &aim::Expression, classify: &super::ClassifyCtx) -> bool {
    use aim::Expression as E;
    match expression {
        E::Parenthesized(inner) => expression_regular(&inner.expression, classify),
        E::Boolean(_) | E::Numeric(_) | E::BigInt(_) | E::RegExp(_) | E::String(_) => true,
        // An arrow (or a function) is a value whose body the reference does not look into.
        E::Arrow(_) | E::Function(_) => true,
        // `$r('app.…')` / `$rawfile('…')` read as the literal object the resource pass writes.
        E::Call(call) => {
            matches!(
                &*call.callee,
                E::Identifier(id) if (id.name == "$r" || id.name == "$rawfile")
            ) && call.arguments.len() == 1
        }
        E::Array(array) => array.elements.iter().all(|element| match element {
            aim::ArrayElement::Expression(inner) => expression_regular(inner, classify),
            _ => false,
        }),
        E::Object(object) => object.properties.iter().all(|property| {
            matches!(property.kind, aim::PropertyKind::Init)
                && !property.computed
                && !property.method
                && property.key.is_some()
                && property
                    .value
                    .as_ref()
                    .is_some_and(|value| expression_regular(value, classify))
        }),
        E::StaticMember(member) => match &*member.object {
            // `this.<field>` is regular when the member is one of the struct's undecorated
            // fields (`regularCollection` holds only those).
            E::This(_) => classify.regulars.contains(&member.property),
            // `X.Y` is regular only when `X` names an enum; an external name reads as a constant.
            E::Identifier(root) => match classify.declared_kind(&root.name) {
                Some(super::DeclKind::Enum) => true,
                Some(_) => false,
                None => true,
            },
            _ => false,
        },
        _ => false,
    }
}

/// `PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.push(this);` —
/// `process_component_class::CONTEXT_STACK_PUSH` as a node.
fn context_stack_push() -> aim::Statement {
    let stack = member(ident("PUV2ViewBase"), "contextStack");
    expr_stmt(aim::Expression::Logical(aim::LogicalExpression {
        left: Box::new(stack.clone()),
        operator: "&&".to_string(),
        right: Box::new(call_of(
            member(stack, "push"),
            vec![aim::Argument::Expression(this_())],
        )),
        span: span(),
    }))
}

/// `PUV2ViewBase.contextStack && PUV2ViewBase.contextStack.pop();`.
/// The receiver a child construction takes: inside a `@LocalBuilder` body it is
/// `parent ? parent : this` (`BUILDER_PARENT_EXPR`, `process_component_class.rs:118`), read off
/// the context stack the class assembly puts at the top of the property body; everywhere else it
/// is plain `this`.
fn frame_receiver() -> aim::Expression {
    if !super::in_local_builder() {
        return this_();
    }
    let parent = ident("parent");
    aim::Expression::Conditional(aim::ConditionalExpression {
        test: Box::new(parent.clone()),
        consequent: Box::new(parent),
        alternate: Box::new(this_()),
        span: span(),
    })
}

fn context_stack_pop() -> aim::Statement {
    let stack = member(ident("PUV2ViewBase"), "contextStack");
    expr_stmt(aim::Expression::Logical(aim::LogicalExpression {
        left: Box::new(stack.clone()),
        operator: "&&".to_string(),
        right: Box::new(call_of(member(stack, "pop"), Vec::new())),
        span: span(),
    }))
}

// ---------------------------------------------------------------------------
// Node constructors — the only place this module spells a node
// ---------------------------------------------------------------------------

fn span() -> aim::AimSpan {
    // The synthetic span allocator `ets2aim::span` answers: one monotonic, unique `(n, n+1)` per
    // node. `abc/lexscope.rs::slot_sites` keys a declaration's binding identity on its span, so
    // two hand-built nodes sharing `(0, 0)` would collapse into one site and the closure slots of
    // a `ListItem` triple in two sibling blocks would bind to the same declaration (measured:
    // `fixtures/list-item-comment`/`proxy-group-item`/`favorite-configuration`).
    crate::build::lower::ets2aim::span::synthetic_span()
}

fn ident(name: &str) -> aim::Expression {
    aim::Expression::Identifier(aim::Identifier {
        name: name.to_string(),
        span: span(),
    })
}

fn this_() -> aim::Expression {
    aim::Expression::This(aim::ThisExpression { span: span() })
}

fn member(object: aim::Expression, property: &str) -> aim::Expression {
    aim::Expression::StaticMember(aim::StaticMemberExpression {
        object: Box::new(object),
        property: property.to_string(),
        optional: false,
        span: span(),
    })
}

fn call_of(callee: aim::Expression, arguments: Vec<aim::Argument>) -> aim::Expression {
    aim::Expression::Call(aim::CallExpression {
        callee: Box::new(callee),
        arguments,
        optional: false,
        span: span(),
    })
}

fn expr_stmt(expression: aim::Expression) -> aim::Statement {
    aim::Statement::Expression(aim::ExpressionStatement {
        expression,
        span: span(),
    })
}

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
        span: span(),
    }
}

fn arrow(params: Vec<aim::Parameter>, statements: Vec<aim::Statement>) -> aim::Expression {
    aim::Expression::Arrow(aim::ArrowFunctionExpression {
        params,
        return_type_facts: aim::TypeFacts::none(),
        body: aim::ArrowBody::Block(aim::Block {
            directives: Vec::new(),
            statements,
            span: span(),
        }),
        is_async: false,
        span: span(),
    })
}
// ---------------------------------------------------------------------------
// The equivalence gate (transitional: the only caller until R7C)
// ---------------------------------------------------------------------------

fn number(raw: usize) -> aim::Expression {
    aim::Expression::Numeric(aim::NumericLiteral {
        raw: raw.to_string(),
        span: span(),
    })
}

fn boolean(value: bool) -> aim::Expression {
    aim::Expression::Boolean(aim::BooleanLiteral {
        value,
        span: span(),
    })
}

fn undefined() -> aim::Expression {
    ident("undefined")
}

fn block(statements: Vec<aim::Statement>) -> aim::Block {
    // The block's span must sort **before** every node it holds: `abc/lexscope.rs::slot_sites`
    // matches a declaration only when `site.start <=` its position, so an entry allocated after
    // the contents makes `variable_declaration` fail its `own_slot_at` lookup and the whole body
    // degrades (`proxy-group-item`). `frames::block_span_for` answers the earliest position
    // inside, which is what the writer's block entry has to be.
    aim::Block {
        directives: Vec::new(),
        span: crate::build::lower::ets2aim::frames::block_span_for(&statements),
        statements,
    }
}

/// `const <name> = <init>;`
fn variable_const(name: &str, init: aim::Expression) -> aim::Statement {
    aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
        kind: aim::VariableKind::Const,
        declarations: vec![aim::VariableDeclarator {
            binding: aim::BindingPattern::Identifier(name.to_string()),
            type_facts: aim::TypeFacts::none(),
            init: Some(init),
            definite: false,
            span: span(),
        }],
        is_declare: false,
        span: span(),
    }))
}

/// `makeBuilderParameterProxy("<builder>", { … })`: a builder call whose only argument is an
/// object literal thunks each top-level value (`a: 1` -> `a: () => 1`), and an object-literal
/// value is parenthesised inside its thunk (`b: {}` -> `b: () => ({})`). Every member the
/// reference's own scan refuses (a shorthand, a spread, an accessor, a method) is refused here
/// for the same reason (`process_custom_component::builder_param_proxy`).
fn builder_parameter_proxy(
    builder: &str,
    object: aim::ObjectExpression,
) -> Result<aim::Expression, String> {
    let mut thunked = Vec::with_capacity(object.properties.len());
    for property in object.properties {
        if !matches!(property.kind, aim::PropertyKind::Init)
            || property.computed
            || property.method
            || property.key.is_none()
        {
            return Err("a builder argument object member the proxy does not model".to_string());
        }
        let Some(value) = property.value else {
            return Err("a builder argument object member without a value".to_string());
        };
        let body = match value {
            aim::Expression::Object(nested) => {
                aim::Expression::Parenthesized(aim::ParenthesizedExpression {
                    expression: Box::new(aim::Expression::Object(nested)),
                    span: span(),
                })
            }
            other => other,
        };
        thunked.push(aim::ObjectProperty {
            kind: property.kind,
            key: property.key,
            computed: false,
            value: Some(aim::Expression::Arrow(aim::ArrowFunctionExpression {
                params: Vec::new(),
                return_type_facts: aim::TypeFacts::none(),
                body: aim::ArrowBody::Expression(Box::new(body)),
                is_async: false,
                span: span(),
            })),
            method: false,
            shorthand: false,
            span: property.span,
        });
    }
    Ok(call_of(
        ident("makeBuilderParameterProxy"),
        vec![
            aim::Argument::Expression(aim::Expression::String(aim::StringLiteral {
                value: builder.to_string(),
                span: span(),
            })),
            aim::Argument::Expression(aim::Expression::Object(aim::ObjectExpression {
                properties: thunked,
                span: span(),
            })),
        ],
    ))
}

/// The route coordinate `navigationCreateParam` appends: `, { moduleName: …, pagePath: … }`, with
/// `isUserCreateStack` for the names `navigationOrNavDestinationCreateContent` gates it on.
fn route_arguments(name: &str, caller_owns_stack: bool) -> Vec<aim::Argument> {
    let Some((module_name, page_path, is_user_create_stack)) =
        super::navigation_route_parts(name, caller_owns_stack)
    else {
        return Vec::new();
    };
    let mut properties = vec![
        object_property("moduleName", string(&module_name)),
        object_property("pagePath", string(&page_path)),
    ];
    if let Some(flag) = is_user_create_stack {
        properties.push(object_property("isUserCreateStack", boolean(flag)));
    }
    vec![aim::Argument::Expression(aim::Expression::Object(
        aim::ObjectExpression {
            properties,
            span: span(),
        },
    ))]
}

fn route_create(name: &str, create: &str, mut arguments: Vec<aim::Argument>) -> aim::Statement {
    // `processTabAndNav` appends the coordinate for the names
    // `CREATE_ROUTER_COMPONENT_COLLECT` names; a `TabContent` takes nothing.
    arguments.extend(route_arguments(name, false));
    expr_stmt(call_of(member(view_expression(name), create), arguments))
}

fn object_property(key: &str, value: aim::Expression) -> aim::ObjectProperty {
    aim::ObjectProperty {
        kind: aim::PropertyKind::Init,
        key: Some(key.to_string()),
        computed: false,
        value: Some(value),
        method: false,
        shorthand: false,
        span: span(),
    }
}

fn string(value: &str) -> aim::Expression {
    aim::Expression::String(aim::StringLiteral {
        value: value.to_string(),
        span: span(),
    })
}

/// The item generator's index parameter: `<name>` or `<name>: <type>`. The annotation is a type
/// position, and a lambda parameter is not a proto type, so the name is what a back end reads.
fn index_parameter(text: &str) -> Result<aim::Parameter, String> {
    let name = text.split(':').next().unwrap_or(text).trim();
    if !is_identifier_text(name) {
        return Err(format!("a ForEach index parameter (`{text}`)"));
    }
    Ok(parameter(name))
}

/// The statement form of [`wrap_raw_reads`]: every expression position a kept statement writes,
/// with the `GetRawObject` rule applied inside it.
fn wrap_raw_statement(
    statement: aim::Statement,
    objects: &std::collections::BTreeSet<String>,
) -> aim::Statement {
    use aim::Statement as S;
    match statement {
        S::Expression(mut wrapped) => {
            wrapped.expression = wrap_raw_reads(wrapped.expression, objects);
            S::Expression(wrapped)
        }
        S::Declaration(aim::Declaration::Variable(mut declaration)) => {
            for declarator in &mut declaration.declarations {
                if let Some(init) = declarator.init.take() {
                    declarator.init = Some(wrap_raw_reads(init, objects));
                }
            }
            S::Declaration(aim::Declaration::Variable(declaration))
        }
        S::Return(mut wrapped) => {
            if let Some(argument) = wrapped.argument.take() {
                wrapped.argument = Some(wrap_raw_reads(argument, objects));
            }
            S::Return(wrapped)
        }
        S::Throw(mut wrapped) => {
            wrapped.argument = wrap_raw_reads(wrapped.argument, objects);
            S::Throw(wrapped)
        }
        S::If(mut wrapped) => {
            wrapped.test = wrap_raw_reads(wrapped.test, objects);
            wrapped.consequent = Box::new(wrap_raw_statement(*wrapped.consequent, objects));
            if let Some(alternate) = wrapped.alternate.take() {
                wrapped.alternate = Some(Box::new(wrap_raw_statement(*alternate, objects)));
            }
            S::If(wrapped)
        }
        S::Block(mut wrapped) => {
            wrapped.statements = wrapped
                .statements
                .into_iter()
                .map(|statement| wrap_raw_statement(statement, objects))
                .collect();
            S::Block(wrapped)
        }
        S::For(mut wrapped) => {
            if let Some(init) = wrapped.init.take() {
                wrapped.init = Some(match init {
                    aim::ForInit::VariableDeclaration(mut declaration) => {
                        for declarator in &mut declaration.declarations {
                            if let Some(value) = declarator.init.take() {
                                declarator.init = Some(wrap_raw_reads(value, objects));
                            }
                        }
                        aim::ForInit::VariableDeclaration(declaration)
                    }
                    aim::ForInit::Expression(expression) => {
                        aim::ForInit::Expression(wrap_raw_reads(expression, objects))
                    }
                });
            }
            if let Some(test) = wrapped.test.take() {
                wrapped.test = Some(wrap_raw_reads(test, objects));
            }
            if let Some(update) = wrapped.update.take() {
                wrapped.update = Some(wrap_raw_reads(update, objects));
            }
            wrapped.body = Box::new(wrap_raw_statement(*wrapped.body, objects));
            S::For(wrapped)
        }
        S::ForOf(mut wrapped) => {
            wrapped.right = wrap_raw_reads(wrapped.right, objects);
            wrapped.body = Box::new(wrap_raw_statement(*wrapped.body, objects));
            S::ForOf(wrapped)
        }
        S::ForIn(mut wrapped) => {
            wrapped.right = wrap_raw_reads(wrapped.right, objects);
            wrapped.body = Box::new(wrap_raw_statement(*wrapped.body, objects));
            S::ForIn(wrapped)
        }
        S::While(mut wrapped) => {
            wrapped.test = wrap_raw_reads(wrapped.test, objects);
            wrapped.body = Box::new(wrap_raw_statement(*wrapped.body, objects));
            S::While(wrapped)
        }
        S::DoWhile(mut wrapped) => {
            wrapped.test = wrap_raw_reads(wrapped.test, objects);
            wrapped.body = Box::new(wrap_raw_statement(*wrapped.body, objects));
            S::DoWhile(wrapped)
        }
        S::Switch(mut wrapped) => {
            wrapped.discriminant = wrap_raw_reads(wrapped.discriminant, objects);
            for case in &mut wrapped.cases {
                if let Some(test) = case.test.take() {
                    case.test = Some(wrap_raw_reads(test, objects));
                }
                case.statements = case
                    .statements
                    .drain(..)
                    .map(|statement| wrap_raw_statement(statement, objects))
                    .collect();
            }
            S::Switch(wrapped)
        }
        S::Try(mut wrapped) => {
            wrapped.block = wrap_raw_block(wrapped.block, objects);
            if let Some(handler) = wrapped.handler.take() {
                let mut handler = handler;
                handler.body = wrap_raw_block(handler.body, objects);
                wrapped.handler = Some(handler);
            }
            if let Some(finalizer) = wrapped.finalizer.take() {
                wrapped.finalizer = Some(wrap_raw_block(finalizer, objects));
            }
            S::Try(wrapped)
        }
        S::Labeled(mut wrapped) => {
            wrapped.body = Box::new(wrap_raw_statement(*wrapped.body, objects));
            S::Labeled(wrapped)
        }
        other => other,
    }
}

fn wrap_raw_block(
    mut block: aim::Block,
    objects: &std::collections::BTreeSet<String>,
) -> aim::Block {
    block.statements = block
        .statements
        .into_iter()
        .map(|statement| wrap_raw_statement(statement, objects))
        .collect();
    block
}

/// `globalThis.Context.animation(<args>)`: the context the `.animation(…)` attribute opens.
fn context_animation(arguments: Vec<aim::Argument>) -> Result<aim::Statement, String> {
    Ok(expr_stmt(call_of(animation_receiver(), arguments)))
}

/// `globalThis.Context.animation(null)`: the close.
fn context_animation_null() -> aim::Statement {
    expr_stmt(call_of(
        animation_receiver(),
        vec![aim::Argument::Expression(aim::Expression::Null(
            aim::NullLiteral { span: span() },
        ))],
    ))
}

fn animation_receiver() -> aim::Expression {
    member(member(ident("globalThis"), "Context"), "animation")
}

// ---------------------------------------------------------------------------
// The argument rewrites the reference runs before an attribute write
// ---------------------------------------------------------------------------

/// `rewrite_arguments` / `bind_builder_method_calls`'s cases, on AIM values:
///
/// * `$$expr` as the first of two or more arguments is the two-way binding, written
///   `{ value: expr, changeEvent: newValue => { expr = newValue; } }`;
/// * `expr!!` as the first of two or more arguments of an `EXCLAMATION_ATTRIBUTES` write is the
///   `{ value: expr, $value: newValue => { expr = newValue; } }` pair;
/// * for a builder-valued attribute (`CUSTOM_BUILDER_PROPERTIES`), an argument whose node is a
///   builder is written `{ builder: <spelling> }`: a call becomes `() => { callee.call(this, …) }`,
///   a reference `callee.bind(this)`, and a conditional keeps both arms with the builder arms
///   rewritten.
fn rewrite_attribute_values(
    attribute: &super::UiAttribute,
    arguments: Vec<aim::Argument>,
    builders: &[crate::build::ets::Builder],
    locals: &std::collections::BTreeSet<String>,
) -> Result<Vec<aim::Argument>, String> {
    let mut values = Vec::with_capacity(arguments.len());
    for (index, argument) in arguments.into_iter().enumerate() {
        let mut expression = match argument {
            aim::Argument::Expression(expression) => expression,
            spread => {
                values.push(spread);
                continue;
            }
        };
        if index == 0
            && crate::build::stage::pre_define::EXCLAMATION_ATTRIBUTES
                .contains(&attribute.name.as_str())
        {
            if let Some(inner) = double_non_null(&expression) {
                let value = inner.clone();
                let assign = assignment(value.clone(), ident("newValue"));
                expression = binding_object(
                    "value",
                    value,
                    crate::build::stage::pre_define::EXCLAMATION_OBJECT_KEYS.1,
                    arrow(vec![parameter("newValue")], vec![expr_stmt(assign)]),
                );
            }
        }
        if index == 0 {
            if let Some(undollared) = undollar(&expression)? {
                let assign = assignment(undollared.clone(), ident("newValue"));
                expression = binding_object(
                    "value",
                    undollared,
                    "changeEvent",
                    arrow(vec![parameter("newValue")], vec![expr_stmt(assign)]),
                );
            }
        }
        // Only the **top-level** argument is a two-way binding position here: the reference
        // leaves a `!!`/`$$` inside a conditional arm alone
        // (`fixtures/double-exclamation` `:22`: `bindPopup(this.cond ? this.isShowMenu!! : null,
        // …)` keeps the arm), and a member value inside a `create` object is handled by the
        // create-argument chain (`node_frames`), which owns that recursion.
        // The builder positions of one argument (`rewrite_arguments`, `parseBuilderNode`):
        // * a `CUSTOM_BUILDER_PROPERTIES` write wraps its builder argument as `{ builder: … }`;
        // * `CUSTOM_BUILDER_PROPERTIES_WITHOUTKEY` (`showUnit`, `create`) keeps the same
        //   spelling **bare** (`TextInput.showUnit((p) => { this.Unit.call(this) })`);
        // * every other write is bare as well, and an object literal's own property values are
        //   always bare (`{ title: this.sheetTitle.bind(this) }` in a `bindSheet` argument).
        // `rewrite_builder_position(…, false)` carries the bare half (it recurses into a
        // conditional's arms and an object's property values) and is the same helper the child
        // params path uses.
        let builder_names: std::collections::BTreeSet<String> = builders
            .iter()
            .map(|builder| builder.name.clone())
            .chain(locals.iter().cloned())
            .collect();
        if super::bind_object_property(&attribute.name) {
            if crate::build::stage::pre_define::CUSTOM_BUILDER_PROPERTIES_WITHOUTKEY
                .contains(&attribute.name.as_str())
            {
                if let Some(rewritten) = builder_node(&expression, builders, locals) {
                    expression = rewritten;
                } else {
                    expression = rewrite_builder_position(expression, &builder_names, false);
                }
            } else if let Some(rewritten) = builder_node(&expression, builders, locals) {
                // A conditional `bind*` argument is wrapped **per branch**: the reference writes
                // `cond ? { builder: … } : null`, not `{ builder: cond ? … : null }`
                // (`fixtures/conditional-builder`, all ten `bind*` sites). `builder_node` already
                // resolved the conditional, so its branches are wrapped one by one and a `null`
                // branch stays `null`.
                expression = match expression {
                    aim::Expression::Conditional(conditional) => {
                        aim::Expression::Conditional(aim::ConditionalExpression {
                            test: conditional.test,
                            consequent: Box::new(bind_branch_object(
                                *conditional.consequent,
                                builders,
                                locals,
                            )),
                            alternate: Box::new(bind_branch_object(
                                *conditional.alternate,
                                builders,
                                locals,
                            )),
                            span: conditional.span,
                        })
                    }
                    _ => builder_object(rewritten),
                };
            } else {
                // The argument is an options object whose `builder:` member may hold a builder
                // **call** or **reference**: the reference wraps that member one level
                // (`{ builder: { builder: () => { PopupBuilder.call(this, …) } } }`,
                // `fixtures/bind-popup-global-builder` golden 86-93), while a member that already
                // is a user-written arrow stays as written
                // (`{ builder: () => { … } }`, `fixtures/configuration-page` golden 1343) —
                // `wrap_bind_builder` answers `None` for an arrow, so `wrap = true` covers both.
                expression = rewrite_builder_position(expression, &builder_names, true);
            }
        }
        values.push(aim::Argument::Expression(expression));
    }
    Ok(values)
}

/// `generateObjectForExclamation` on a `create(…)` argument: a member written `e!!` becomes
/// `{ <key>: e, $value: (newValue) => { e = newValue; } }` on the object it sits in
/// (`fixtures/double-exclamation`: `Slider({ value: this.value!! })` expands to
/// `Slider.create({ value: this.value, $value: (newValue) => { this.value = newValue; } })`).
///
/// The attribute position already runs the same expansion ([`rewrite_attribute_values`]); this
/// is the `create(...)` side, which the text emitter reaches through `rewrite_arguments`.
fn expand_exclamation_members(expression: aim::Expression) -> aim::Expression {
    let aim::Expression::Object(mut object) = expression else {
        return expression;
    };
    let mut expanded: Vec<aim::ObjectProperty> = Vec::new();
    for property in &mut object.properties {
        let Some(value) = property.value.take() else {
            continue;
        };
        match double_non_null(&value) {
            Some(inner) => {
                property.value = Some(inner.clone());
                expanded.push(object_property(
                    crate::build::stage::pre_define::EXCLAMATION_OBJECT_KEYS.1,
                    arrow(
                        vec![parameter("newValue")],
                        vec![expr_stmt(assignment(inner, ident("newValue")))],
                    ),
                ));
            }
            None => property.value = Some(value),
        }
    }
    object.properties.extend(expanded);
    aim::Expression::Object(object)
}

/// `{ <value key>: <value>, <event key>: <arrow> }`.
fn binding_object(
    value_key: &str,
    value: aim::Expression,
    event_key: &str,
    event: aim::Expression,
) -> aim::Expression {
    aim::Expression::Object(aim::ObjectExpression {
        properties: vec![
            object_property(value_key, value),
            object_property(event_key, event),
        ],
        span: span(),
    })
}

/// `{ builder: <spelling> }`.
/// The `builder:` member of a bind option object, wrapped the way the reference writes it:
/// `X()` → `{ builder: () => { X.call(this) } }`, `this.actions` → `{ builder:
/// this.actions.bind(this) }`, and a conditional wraps only its builder arms
/// (`fixtures/conditional-builder` golden 207-217).
///
/// `None` means the value names no builder, which leaves the ordinary rewrite in place.
fn wrap_bind_builder(
    value: aim::Expression,
    builder_names: &std::collections::BTreeSet<String>,
) -> Option<aim::Expression> {
    use aim::Expression as E;
    match value {
        E::Conditional(conditional) => {
            let consequent = wrap_bind_builder(*conditional.consequent.clone(), builder_names);
            let alternate = wrap_bind_builder(*conditional.alternate.clone(), builder_names);
            if consequent.is_none() && alternate.is_none() {
                return None;
            }
            Some(E::Conditional(aim::ConditionalExpression {
                test: conditional.test,
                consequent: Box::new(
                    consequent.unwrap_or_else(|| (*conditional.consequent).clone()),
                ),
                alternate: Box::new(alternate.unwrap_or_else(|| (*conditional.alternate).clone())),
                span: conditional.span,
            }))
        }
        E::Call(call) => {
            let name = callee_builder_name(&call.callee)?;
            if !builder_names.contains(&name) {
                return None;
            }
            let mut arguments = vec![aim::Argument::Expression(this_())];
            arguments.extend(call.arguments.iter().cloned());
            let forwarded = call_of(member((*call.callee).clone(), "call"), arguments);
            // The name this arrow takes is decided by its **direct parent** (`abc/mangle.rs`
            // 1284-1293 / `GetName`): an object property value's arrow is named after the
            // constant key (`#builder`), which is what the reference produces for
            // `{ builder: () => { … } }`. Spans play no part, so none is fabricated here.
            Some(builder_object(arrow(vec![], vec![expr_stmt(forwarded)])))
        }
        other => {
            let name = reference_builder_name(&other)?;
            if !builder_names.contains(&name) {
                return None;
            }
            let spelling = call_of(
                member(other, "bind"),
                vec![aim::Argument::Expression(this_())],
            );
            Some(builder_object(spelling))
        }
    }
}

/// `{ builder: <spelling> }`: one wrapper object per **call site**.

/// One branch of a `bind*` conditional argument: a resolvable builder value takes the
/// `{ builder: … }` wrapper, anything else (a `null`) stays as written.
fn bind_branch_object(
    value: aim::Expression,
    builders: &[crate::build::ets::Builder],
    locals: &std::collections::BTreeSet<String>,
) -> aim::Expression {
    // A **nested** conditional (`cond ? MyMenu() : OtherMenu()`) is wrapped arm by arm as well:
    // wrapping the inner conditional as a whole would put a `{builder: …}` object around a
    // conditional the reference keeps plain, adding one single-key `{builder}` literal
    // (`fixtures/conditional-builder`: text 34 literals ↔ direct 35 before this fix).
    if let aim::Expression::Conditional(conditional) = value {
        return aim::Expression::Conditional(aim::ConditionalExpression {
            test: conditional.test,
            consequent: Box::new(bind_branch_object(
                *conditional.consequent,
                builders,
                locals,
            )),
            alternate: Box::new(bind_branch_object(*conditional.alternate, builders, locals)),
            span: conditional.span,
        });
    }
    let original = value.clone();
    match builder_node(&original, builders, locals) {
        Some(spelling) => builder_object(spelling),
        None => value,
    }
}

fn builder_object(spelling: aim::Expression) -> aim::Expression {
    aim::Expression::Object(aim::ObjectExpression {
        properties: vec![object_property("builder", spelling)],
        span: span(),
    })
}

fn assignment(left: aim::Expression, right: aim::Expression) -> aim::Expression {
    aim::Expression::Assignment(aim::AssignmentExpression {
        left: aim::AssignmentTarget::Expression(Box::new(left)),
        operator: "=".to_string(),
        right: Box::new(right),
        span: span(),
    })
}

/// `expr!!` -> `expr` (the double non-null assertion `generateObjectForExclamation` reads).
fn double_non_null(expression: &aim::Expression) -> Option<aim::Expression> {
    let aim::Expression::TsNonNull(outer) = expression else {
        return None;
    };
    let aim::Expression::TsNonNull(inner) = &*outer.expression else {
        return None;
    };
    Some((*inner.expression).clone())
}

/// `$$expr` -> `expr`: the two-way-binding head lowers to an identifier named `$$…`, and the
/// reference reads the binding's meaning from that prefix (`expand_dollar_bindings`).
fn undollar(expression: &aim::Expression) -> Result<Option<aim::Expression>, String> {
    fn inner(expression: &aim::Expression) -> Option<aim::Expression> {
        use aim::Expression as E;
        match expression {
            E::Identifier(id) if id.name.starts_with("$$") => {
                let rest = &id.name[2..];
                Some(if rest == "this" { this_() } else { ident(rest) })
            }
            E::StaticMember(member) => {
                let object = inner(&member.object)?;
                Some(E::StaticMember(aim::StaticMemberExpression {
                    object: Box::new(object),
                    property: member.property.clone(),
                    optional: member.optional,
                    span: member.span,
                }))
            }
            E::ComputedMember(member) => {
                let object = inner(&member.object)?;
                Some(E::ComputedMember(aim::ComputedMemberExpression {
                    object: Box::new(object),
                    expression: member.expression.clone(),
                    optional: member.optional,
                    span: member.span,
                }))
            }
            _ => None,
        }
    }
    Ok(inner(expression))
}

/// `parseBuilderNode` on one AIM value: a builder call, a builder reference, or a conditional
/// whose arm is one.
fn builder_node(
    expression: &aim::Expression,
    builders: &[crate::build::ets::Builder],
    locals: &std::collections::BTreeSet<String>,
) -> Option<aim::Expression> {
    use aim::Expression as E;
    if let E::Conditional(conditional) = expression {
        let consequent = builder_node(&conditional.consequent, builders, locals);
        let alternate = builder_node(&conditional.alternate, builders, locals);
        if consequent.is_none() && alternate.is_none() {
            return None;
        }
        return Some(E::Conditional(aim::ConditionalExpression {
            test: conditional.test.clone(),
            consequent: Box::new(consequent.unwrap_or_else(|| (*conditional.consequent).clone())),
            alternate: Box::new(alternate.unwrap_or_else(|| (*conditional.alternate).clone())),
            span: conditional.span,
        }));
    }
    if let E::Call(call) = expression {
        if let Some(name) = callee_builder_name(&call.callee) {
            if in_scope(&name, builders, locals) {
                let mut arguments = vec![aim::Argument::Expression(this_())];
                arguments.extend(call.arguments.iter().cloned());
                let forwarded = call_of(member((*call.callee).clone(), "call"), arguments);
                return Some(arrow(vec![], vec![expr_stmt(forwarded)]));
            }
        }
        return None;
    }
    if let Some(name) = reference_builder_name(expression) {
        if in_scope(&name, builders, locals) {
            return Some(call_of(
                member(expression.clone(), "bind"),
                vec![aim::Argument::Expression(this_())],
            ));
        }
    }
    None
}

fn callee_builder_name(callee: &aim::Expression) -> Option<String> {
    match callee {
        aim::Expression::Identifier(id) => Some(id.name.clone()),
        aim::Expression::StaticMember(member) => match &*member.object {
            aim::Expression::This(_) => Some(member.property.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn reference_builder_name(expression: &aim::Expression) -> Option<String> {
    match expression {
        aim::Expression::Identifier(id) => Some(id.name.clone()),
        aim::Expression::StaticMember(member) => match &*member.object {
            aim::Expression::This(_) => Some(member.property.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn in_scope(
    name: &str,
    builders: &[crate::build::ets::Builder],
    locals: &std::collections::BTreeSet<String>,
) -> bool {
    super::in_builder_scope(name, builders) || locals.contains(name)
}

/// `rewrite_backstores`: a read of a state-decorated field is written through its backstore,
/// `this.<name>` -> `this.__<name>` (`process_custom_component::rewrite_bindings`'s
/// `Binding::Backstore`, which the reference applies to a `ListItem`'s construct arguments).
fn rewrite_backstores(
    arguments: &[aim::Argument],
    classify: &super::ClassifyCtx,
) -> Vec<aim::Argument> {
    arguments
        .iter()
        .map(|argument| match argument {
            aim::Argument::Expression(expression) => {
                aim::Argument::Expression(backstore_expression(expression, classify))
            }
            spread => spread.clone(),
        })
        .collect()
}

fn backstore_expression(
    expression: &aim::Expression,
    classify: &super::ClassifyCtx,
) -> aim::Expression {
    use aim::Expression as E;
    match expression {
        E::StaticMember(member) => {
            let object = backstore_expression(&member.object, classify);
            let property = if matches!(*member.object, E::This(_))
                && classify.observed.contains(&member.property)
            {
                format!("__{}", member.property)
            } else {
                member.property.clone()
            };
            E::StaticMember(aim::StaticMemberExpression {
                object: Box::new(object),
                property,
                optional: member.optional,
                span: member.span,
            })
        }
        other => other.clone(),
    }
}

// ---------------------------------------------------------------------------
// `@Reusable`: the static/dynamic split of one view's attribute writes
// ---------------------------------------------------------------------------

/// `attribute_is_static` on AIM arguments (`process_component_build.rs` `isRegularAttrNode`):
/// `true` when every argument is a regular value — a literal, an arrow, a `$r` / `$rawfile` call,
/// an object / array of regular values, an enum member (`Enum.Value`), or a read of one of the
/// struct's undecorated fields.
///
/// A `false` write runs on every render; a `true` one belongs inside the first-render guard.
pub(crate) fn attribute_is_static(
    arguments: &[aim::Argument],
    classify: &super::ClassifyCtx,
) -> bool {
    arguments_regular(arguments, classify)
}

/// The `@Reusable` write plan, in written order: the dynamic indices (every render) and the
/// static ones (inside `if (isInitialRender)`, emitted after the dynamic writes).
///
/// The caller keeps its own statement spellings — `@Extend` / `@AnimatableExtend` calls stay
/// **before** the guard, and an `@Styles` body is classified link by link, its static links
/// unshifted into the static set so they head it in body order.
pub(crate) fn guarded_write_plan(
    writes: &[Vec<aim::Argument>],
    classify: &super::ClassifyCtx,
) -> (Vec<usize>, Vec<usize>) {
    let mut dynamic = Vec::new();
    let mut statics = Vec::new();
    for (index, arguments) in writes.iter().enumerate() {
        if attribute_is_static(arguments, classify) {
            statics.push(index);
        } else {
            dynamic.push(index);
        }
    }
    (dynamic, statics)
}

/// `if (isInitialRender) { … }`: the first-render guard a `@Reusable` view's static writes go in
/// (`emit_guarded_attribute_writes`).
pub(crate) fn initial_render_guard(statics: Vec<aim::Statement>) -> aim::Statement {
    if_statement(ident("isInitialRender"), block(statics))
}

// ---------------------------------------------------------------------------
// The same rewrites as an AIM-to-AIM step (the direct expansion path)
// ---------------------------------------------------------------------------
//
// `ets_component::aim_expand` and `ets2aim::frames` build `aim::FrameAttribute`s from the typed
// tree instead of the `UiAttribute` text payloads the construction above reads, so the three
// text passes (`rewrite_arguments` / `expand_dollar_bindings` / `bind_builder_method_calls`) are
// stated here on nodes. Every function is pure: same input, same output, no tables of its own
// beyond the name set the caller hands over.

/// The `create(…)` arguments of a `Navigation` written without one: `new NavPathStack()` and the
/// route coordinate `navigationCreateParam` appends (`process_component_build.rs:741-786`, the
/// `None` + `COMPONENT_NAVIGATION` / hidden-nav branch). The coordinate travels with the stack in
/// the same branch, so it is always appended here.
pub(crate) fn navigation_create_arguments(name: &str) -> Vec<aim::Argument> {
    let mut arguments = vec![aim::Argument::Expression(aim::Expression::New(
        aim::NewExpression {
            callee: Box::new(ident("NavPathStack")),
            arguments: Vec::new(),
            span: span(),
        },
    ))];
    arguments.extend(route_arguments(name, false));
    arguments
}

/// `Context.animateTo(…)`: a bare `animateTo` / `animateToImmediately` used as a **statement**
/// takes the `Context.` receiver (`pre_define::ATTRIBUTE_ANIMATETO_SET`;
/// `process_ui_syntax.rs:452` rewrites the same position). A call used as a value keeps its
/// spelling, so this takes the statement, not the expression.
pub(crate) fn rewrite_animate_to_statement(statement: aim::Statement) -> aim::Statement {
    let aim::Statement::Expression(mut statement) = statement else {
        return statement;
    };
    let name = match &statement.expression {
        aim::Expression::Call(call) => match &*call.callee {
            aim::Expression::Identifier(identifier)
                if crate::build::stage::pre_define::ATTRIBUTE_ANIMATETO_SET
                    .contains(&identifier.name.as_str()) =>
            {
                Some(identifier.name.clone())
            }
            _ => None,
        },
        _ => None,
    };
    let Some(name) = name else {
        return aim::Statement::Expression(statement);
    };
    if let aim::Expression::Call(call) = &mut statement.expression {
        *call.callee = member(ident("Context"), &name);
    }
    aim::Statement::Expression(statement)
}

/// The two-way bindings a **create argument** carries: `expr!!` becomes
/// `{ value: expr, $value: newValue => { expr = newValue } }` and a `$$expr` head becomes
/// `{ value: expr, changeEvent: … }`. The reference runs `expand_dollar_bindings` over the whole
/// call, not only over attribute links (measured: `fixtures/double-exclamation`, whose
/// `Slider({ value: this.value!! })` becomes the `{ value, $value }` pair in `create`).
fn rewrite_two_way_bindings(expression: aim::Expression) -> aim::Expression {
    if let Some(inner) = double_non_null(&expression) {
        let assign = assignment(inner.clone(), ident("newValue"));
        return binding_object(
            "value",
            inner,
            crate::build::stage::pre_define::EXCLAMATION_OBJECT_KEYS.1,
            arrow(vec![parameter("newValue")], vec![expr_stmt(assign)]),
        );
    }
    if let Ok(Some(undollared)) = undollar(&expression) {
        let assign = assignment(undollared.clone(), ident("newValue"));
        return binding_object(
            "value",
            undollared,
            "changeEvent",
            arrow(vec![parameter("newValue")], vec![expr_stmt(assign)]),
        );
    }
    // A binding written as an object member's value expands there too
    // (`fixtures/configuration-page` golden 1544:
    // `Refresh.create({ refreshing: { value: this.isRefreshing, changeEvent: newValue => … }, … })`).
    use aim::Expression as E;
    match expression {
        E::Object(mut object) => {
            // An object that already **is** a binding does not recurse: its members are the
            // binding's own `value` / `$value`|`changeEvent`, and re-entering would wrap them a
            // second time (`fixtures/double-exclamation` regressed when this pass was applied to
            // the output of the top-level `!!`/`$$` branches above).
            let exclamation_key = crate::build::stage::pre_define::EXCLAMATION_OBJECT_KEYS.1;
            let already_bound = object.properties.iter().any(|property| {
                matches!(property.kind, aim::PropertyKind::Init)
                    && !property.computed
                    && (property.key.as_deref() == Some("changeEvent")
                        || property.key.as_deref() == Some(exclamation_key))
            });
            if already_bound {
                return E::Object(object);
            }
            for property in &mut object.properties {
                if let Some(value) = property.value.take() {
                    property.value = Some(rewrite_two_way_bindings(value));
                }
            }
            E::Object(object)
        }
        E::Array(mut array) => {
            array.elements = array
                .elements
                .into_iter()
                .map(|element| match element {
                    aim::ArrayElement::Expression(inner) => {
                        aim::ArrayElement::Expression(rewrite_two_way_bindings(inner))
                    }
                    other => other,
                })
                .collect();
            E::Array(array)
        }
        // A conditional's arms are **not** rewritten: the reference keeps
        // `bindPopup(this.cond ? this.isShowMenu!! : null, …)`'s arms as written
        // (`fixtures/double-exclamation` measured), and the create-argument chain only needs
        // object members and array elements expanded.
        E::Conditional(conditional) => E::Conditional(conditional),
        E::Parenthesized(mut paren) => {
            paren.expression = Box::new(rewrite_two_way_bindings(*paren.expression));
            E::Parenthesized(paren)
        }
        other => other,
    }
}

/// One attribute write's argument, rewritten the way `rewrite_arguments` rewrites its text.
///
/// * a first argument of an `EXCLAMATION_ATTRIBUTES` write spelled `expr!!` becomes
///   `{ value: expr, $value: newValue => { expr = newValue } }`;
/// * a first argument headed `$$` becomes
///   `{ value: expr, changeEvent: newValue => { expr = newValue } }`;
/// * a `CUSTOM_BUILDER_PROPERTIES` write's builder-valued argument is `{ builder: <spelling> }`,
///   a conditional's arms are wrapped one by one (`bindMenu(cond ? {builder: …} : null)`), and
///   every other write keeps the spelling bare (`showUnit(this.Unit.bind(this))`);
/// * an object literal's property values are rewritten **bare** either way
///   (`{ title: this.sheetTitle.bind(this) }`).
///
/// `builder_names` is `builderLikeCollection`: the struct's `@Builder`s, its `@LocalBuilder`s and
/// the project builders — the same set `parseBuilderNode` reads. `index` is the written position
/// because the `$$`/`!!` passes only look at the first argument.
pub(crate) fn rewrite_attribute_argument(
    attribute: &str,
    index: usize,
    expression: aim::Expression,
    builder_names: &std::collections::BTreeSet<String>,
) -> Result<aim::Expression, String> {
    let mut expression = expression;
    if index == 0 {
        if crate::build::stage::pre_define::EXCLAMATION_ATTRIBUTES.contains(&attribute) {
            if let Some(inner) = double_non_null(&expression) {
                let assign = assignment(inner.clone(), ident("newValue"));
                expression = binding_object(
                    "value",
                    inner,
                    crate::build::stage::pre_define::EXCLAMATION_OBJECT_KEYS.1,
                    arrow(vec![parameter("newValue")], vec![expr_stmt(assign)]),
                );
            }
        }
        if let Some(undollared) = undollar(&expression)? {
            let assign = assignment(undollared.clone(), ident("newValue"));
            expression = binding_object(
                "value",
                undollared,
                "changeEvent",
                arrow(vec![parameter("newValue")], vec![expr_stmt(assign)]),
            );
        }
    }
    let wrap = super::bind_object_property(attribute);
    Ok(rewrite_builder_position(expression, builder_names, wrap))
}

/// The builder-like names one struct's construction reads (`builderLikeCollection`): the
/// struct's own `@Builder` methods, its `@BuilderParam`-less `struct_builder_methods` entries and
/// the `@Builder function`s the file declared. A project-wide `@Builder function` declared in
/// another file is answered by `component_index::is_builder(name)` at the call site; a
/// `@BuilderParam` **field** is not a name in this set (it travels as `Meta::builder_param`).
pub(crate) fn builder_names(comp: &ComponentInfo) -> std::collections::BTreeSet<String> {
    let mut names: std::collections::BTreeSet<String> = comp
        .builders
        .iter()
        .map(|builder| builder.name.clone())
        .collect();
    for method in &comp.struct_builder_methods {
        let name = super::struct_builder_name(&method.signature);
        if !name.is_empty() {
            names.insert(name);
        }
    }
    names
}

/// The `$` reads a construct argument carries, as AIM: `$x` -> `this.__x` and
/// `this.$x` -> `this.this.__x` (`process_custom_component::rewrite_bindings`'s backstore
/// rewrite, which the reference applies to a child's construct arguments).
/// [`rewrite_dollar_reads`] restricted to the child's `@Link` fields: the reference rewrites a
/// `$name` token only when `name` names a field the link shares, and leaves an unresolvable
/// `$name` as written (`fixtures/child-dollar-arg`: `ChildDollar({ received: $missing })` keeps
/// `$missing`, measured through the writer's string events).
fn rewrite_dollar_links(expression: aim::Expression, links: &[String]) -> aim::Expression {
    let mut expression = expression;
    if links.is_empty() {
        return expression;
    }
    crate::aim::pass::assembly::walk_expression(&mut expression, &mut |node| {
        let name = match node {
            aim::Expression::Identifier(id) => {
                let Some(rest) = id.name.strip_prefix('$') else {
                    return;
                };
                if rest.starts_with('$') || !links.iter().any(|link| link == rest) {
                    return;
                }
                rest.to_string()
            }
            _ => return,
        };
        *node = member(this_(), &format!("__{name}"));
    });
    expression
}

pub(crate) fn rewrite_dollar_reads(
    expression: aim::Expression,
    _observed: &std::collections::BTreeSet<String>,
) -> aim::Expression {
    fn walk(expression: aim::Expression) -> aim::Expression {
        use aim::Expression as E;
        match expression {
            E::Identifier(identifier) => match identifier.name.strip_prefix('$') {
                Some(rest) if !rest.is_empty() && !rest.starts_with('$') => {
                    member(this_(), &format!("__{rest}"))
                }
                _ => E::Identifier(identifier),
            },
            E::StaticMember(node) => {
                let object = walk(*node.object);
                // `this.$x`: the reference keeps the written receiver and prefixes the
                // backstore, so the read is `this.this.__x` (measured: `fixtures/link-dollar-arg`).
                if matches!(&object, E::This(_)) {
                    if let Some(rest) = node.property.strip_prefix('$') {
                        return member(member(this_(), "this"), &format!("__{rest}"));
                    }
                }
                E::StaticMember(aim::StaticMemberExpression {
                    object: Box::new(object),
                    property: node.property,
                    optional: node.optional,
                    span: node.span,
                })
            }
            E::Object(node) => E::Object(aim::ObjectExpression {
                properties: node
                    .properties
                    .into_iter()
                    .map(|mut property| {
                        if let Some(value) = property.value.take() {
                            property.value = Some(walk(value));
                        }
                        property
                    })
                    .collect(),
                span: node.span,
            }),
            E::Array(node) => E::Array(aim::ArrayExpression {
                elements: node
                    .elements
                    .into_iter()
                    .map(|element| match element {
                        aim::ArrayElement::Expression(inner) => {
                            aim::ArrayElement::Expression(walk(inner))
                        }
                        other => other,
                    })
                    .collect(),
                span: node.span,
            }),
            other => other,
        }
    }
    walk(expression)
}

/// The `bound_global_builder_member` form: a builder **call returned as a value** is written
/// `this.X.bind(this)(args…)` rather than as an arrow (`this.Badge.bind(this)()`; measured on
/// `fixtures/builder-calls-builder`).
///
/// `None` when the callee does not name a builder in `builder_names`, so a caller can fall back
/// to the plain call it built.
pub(crate) fn builder_call_value(
    callee: aim::Expression,
    arguments: Vec<aim::Argument>,
    builder_names: &std::collections::BTreeSet<String>,
) -> Option<aim::Expression> {
    let name = builder_callee_name(&callee)?;
    if !builder_names.contains(&name) {
        return None;
    }
    let bound = call_of(
        member(callee, "bind"),
        vec![aim::Argument::Expression(this_())],
    );
    Some(call_of(bound, arguments))
}

/// `parseBuilderNode` at one position: `wrap` is true for a `CUSTOM_BUILDER_PROPERTIES` write's
/// argument (the `{ builder: … }` object) and false everywhere else — an object literal's own
/// property values and an ordinary write stay bare.
pub(crate) fn rewrite_builder_position(
    expression: aim::Expression,
    builder_names: &std::collections::BTreeSet<String>,
    wrap: bool,
) -> aim::Expression {
    use aim::Expression as E;
    match expression {
        E::Conditional(conditional) => E::Conditional(aim::ConditionalExpression {
            test: conditional.test,
            consequent: Box::new(rewrite_builder_position(
                *conditional.consequent,
                builder_names,
                wrap,
            )),
            alternate: Box::new(rewrite_builder_position(
                *conditional.alternate,
                builder_names,
                wrap,
            )),
            span: conditional.span,
        }),
        E::Object(node) => E::Object(aim::ObjectExpression {
            properties: node
                .properties
                .into_iter()
                .map(|mut property| {
                    if let Some(value) = property.value.take() {
                        // A bind option object's `builder:` member is wrapped one level deeper:
                        // `{ builder: this.actions, onWillDismiss: false }` becomes
                        // `{ builder: { builder: this.actions.bind(this) }, … }`, and a builder
                        // **call** becomes `{ builder: { builder: () => { X.call(this) } } }`
                        // (`fixtures/conditional-builder` golden 207-217, `bind-popup-global-builder`).
                        let wrapped = if wrap
                            && !property.computed
                            && property.key.as_deref() == Some("builder")
                        {
                            wrap_bind_builder(value.clone(), builder_names)
                        } else {
                            None
                        };
                        property.value = Some(wrapped.unwrap_or_else(|| {
                            rewrite_builder_position(value, builder_names, false)
                        }));
                    }
                    property
                })
                .collect(),
            span: node.span,
        }),
        E::Parenthesized(node) => E::Parenthesized(aim::ParenthesizedExpression {
            expression: Box::new(rewrite_builder_position(
                *node.expression,
                builder_names,
                wrap,
            )),
            span: node.span,
        }),
        other => match builder_spelling(&other, builder_names) {
            Some(spelling) if wrap => builder_object(spelling),
            Some(spelling) => spelling,
            None => other,
        },
    }
}

/// A builder value inside a child's **construct params object**: the reference stays bare and a
/// call binds its arguments (`fixtures/property-access-this` golden 212/235:
/// `{ header: this.footerB, label: 'x' }` and
/// `ListItemGroup.create({ header: this.headerB.bind(this, row.name), … })`).
///
/// This is not [`rewrite_builder_position`]'s rule: an attribute position (a `bind*` option
/// object's `builder:` member) wraps its value, and even a bare attribute reference takes
/// `.bind(this)` (`fixtures/bind-sheet-title`: `{ title: this.sheetTitle.bind(this) }`).
pub(crate) fn rewrite_child_position(
    expression: aim::Expression,
    builder_names: &std::collections::BTreeSet<String>,
) -> aim::Expression {
    use aim::Expression as E;
    match expression {
        E::Conditional(conditional) => E::Conditional(aim::ConditionalExpression {
            test: conditional.test,
            consequent: Box::new(rewrite_child_position(
                *conditional.consequent,
                builder_names,
            )),
            alternate: Box::new(rewrite_child_position(
                *conditional.alternate,
                builder_names,
            )),
            span: conditional.span,
        }),
        E::Object(node) => E::Object(aim::ObjectExpression {
            properties: node
                .properties
                .into_iter()
                .map(|mut property| {
                    if let Some(value) = property.value.take() {
                        property.value = Some(rewrite_child_position(value, builder_names));
                    }
                    property
                })
                .collect(),
            span: node.span,
        }),
        E::Parenthesized(node) => E::Parenthesized(aim::ParenthesizedExpression {
            expression: Box::new(rewrite_child_position(*node.expression, builder_names)),
            span: node.span,
        }),
        // A call binds its arguments onto the builder; a bare reference stays as written.
        other => match &other {
            E::Call(_) => child_builder_spelling(&other, builder_names).unwrap_or(other),
            _ => other,
        },
    }
}

/// How one builder is written as a value: a call `this.X(args…)` becomes
/// `() => { this.X.call(this, args…) }`, and a reference `this.X` becomes `this.X.bind(this)`.
/// A builder written as a child's construct-property value: the reference spells a call
/// `this.X.bind(this, <args…>)` and a reference `this.X.bind(this)`
/// (`fixtures/property-access-this` golden 235: `header: this.headerB.bind(this, row.name)`),
/// not the `() => { X.call(this, …) }` arrow an `@Builder`-typed *attribute* takes.
fn child_builder_spelling(
    expression: &aim::Expression,
    builder_names: &std::collections::BTreeSet<String>,
) -> Option<aim::Expression> {
    use aim::Expression as E;
    let (name, arguments) = match expression {
        E::Call(call) => {
            let name = builder_callee_name(&call.callee)?;
            (name, Some(((*call.callee).clone(), call.arguments.clone())))
        }
        // An object the call site already wrote as `{ builder: … }` is **not** wrapped again:
        // `bindContextMenu(cond, this.isPXSecScreen ? null : { builder: () => { … } })` keeps
        // that object as written (`fixtures/configuration-page` golden 1614), and wrapping it a
        // second time puts a stray `{builder}` literal and a `#builder` method name in the class
        // (`GetName` names the inner arrow after its parent key).
        E::Object(object) => {
            let written = object
                .properties
                .iter()
                .any(|property| !property.computed && property.key.as_deref() == Some("builder"));
            if written {
                return None;
            }
            return None;
        }
        // A **reference** stays as written: the reference spells a child params member
        // `header: this.footerB` bare (`fixtures/property-access-this` golden 212) and only a
        // **call** takes the `.bind(this, …)` spelling (golden 235).
        _ => return None,
    };
    // A project-level `@Builder function` is not in `builder_names` (that table is
    // `builderLikeCollection` for this struct); the reference still wraps it
    // (`fixtures/conditional-builder` golden 207-217: `MyMenu.call(this)`), so the file-level
    // table answers as well.
    if !builder_names.contains(&name) && !crate::build::compile::component_index::is_builder(&name)
    {
        return None;
    }
    let (callee, extra) = match arguments {
        Some((callee, extra)) => (callee, extra),
        None => (expression.clone(), Vec::new()),
    };
    let mut arguments = vec![aim::Argument::Expression(this_())];
    arguments.extend(extra);
    Some(call_of(member(callee, "bind"), arguments))
}

fn builder_spelling(
    expression: &aim::Expression,
    builder_names: &std::collections::BTreeSet<String>,
) -> Option<aim::Expression> {
    use aim::Expression as E;
    // A file-level / project-level `@Builder function` is not in `builderLikeCollection` for
    // this struct but is still a builder value (`fixtures/bind-popup-global-builder`: the
    // options object's member is `{ builder: { builder: popupContent('hello') } }`), so the
    // file table answers as well.
    let known = |name: &str| {
        builder_names.contains(name) || crate::build::compile::component_index::is_builder(name)
    };
    if let E::Call(call) = expression {
        let name = builder_callee_name(&call.callee)?;
        if !known(&name) {
            return None;
        }
        let mut arguments = vec![aim::Argument::Expression(this_())];
        arguments.extend(call.arguments.iter().cloned());
        let forwarded = call_of(member((*call.callee).clone(), "call"), arguments);
        return Some(arrow(Vec::new(), vec![expr_stmt(forwarded)]));
    }
    let name = builder_reference_name(expression)?;
    if !known(&name) {
        return None;
    }
    Some(call_of(
        member(expression.clone(), "bind"),
        vec![aim::Argument::Expression(this_())],
    ))
}

fn builder_callee_name(callee: &aim::Expression) -> Option<String> {
    use aim::Expression as E;
    match callee {
        E::Identifier(identifier) => Some(identifier.name.clone()),
        E::StaticMember(node) => match &*node.object {
            E::This(_) => Some(node.property.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn builder_reference_name(expression: &aim::Expression) -> Option<String> {
    builder_callee_name(expression)
}

#[cfg(test)]
mod gate {
    use super::*;
    use crate::aim::node as aim;
    use crate::build::lower::ets2aim::frontend::typed_input::TypedInput;
    use crate::build::stage::utils::TypedRender;
    use crate::syntax::ast::SyntaxTree;

    type SkeletonProgram = crate::aim::backend::abc::writer::SkeletonProgram;

    /// The source key a fixture's components are registered under. A fixture is its own
    /// project, so the path inside that project is the same for every fixture.
    const FIXTURE_SOURCE: &str = "input";

    /// The owner key a fixture's components are registered under: the fixture's own directory
    /// name, so two fixtures never see each other's components.
    fn fixture_owner(path: &std::path::Path) -> String {
        path.parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("fixture")
            .to_string()
    }

    fn fixture_inputs() -> Vec<std::path::PathBuf> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(root) else {
            return out;
        };
        for entry in entries.flatten() {
            let input = entry.path().join("input.ets");
            if input.is_file() {
                out.push(input);
            }
        }
        out.sort();
        out
    }

    /// The `class __Gate { … }` a method's text parses into, and that method's body.
    ///
    /// The text path is the authority the gate compares against: it is what the product
    /// lowers today, through the same shared lowering (`aim_stage::lower_typed`).
    fn text_method(method_text: &str) -> Option<(aim::AimFile, Vec<aim::Statement>)> {
        let source = format!("class __Gate {{\n{method_text}}}\n");
        let tree = SyntaxTree::parse(&source).ok()?;
        let input = TypedInput::new(&tree);
        let file = crate::build::lower::ets2aim::frontend::lower_program(&input, &source)?;
        let body = file
            .statements
            .iter()
            .find_map(|statement| match statement {
                aim::Statement::Declaration(aim::Declaration::Class(class)) => {
                    class.members.iter().find_map(|member| match member {
                        aim::ClassElement::Method(method) if method.key == "initialRender" => {
                            method.body.as_ref().map(|block| block.statements.clone())
                        }
                        _ => None,
                    })
                }
                _ => None,
            })?;
        Some((file, body))
    }

    /// The same file with the `initialRender` body replaced.
    fn with_body(mut file: aim::AimFile, body: &[aim::Statement]) -> aim::AimFile {
        for statement in &mut file.statements {
            let aim::Statement::Declaration(aim::Declaration::Class(class)) = statement else {
                continue;
            };
            for member in &mut class.members {
                let aim::ClassElement::Method(method) = member else {
                    continue;
                };
                if method.key != "initialRender" {
                    continue;
                }
                match &mut method.body {
                    Some(block) => block.statements = body.to_vec(),
                    None => {
                        method.body = Some(aim::Block {
                            directives: Vec::new(),
                            statements: body.to_vec(),
                            span: aim::AimSpan::default(),
                        })
                    }
                }
            }
        }
        file
    }

    /// The lowered program and the reasons its bodies were degraded (`abc/lower.rs:174`): a
    /// body that lowered to `ldundefined; return undefined` still compares equal as an AIM tree,
    /// so the gate has to read the writer's own report to see it.
    fn lowered(
        file: &aim::AimFile,
    ) -> Option<(
        SkeletonProgram,
        std::collections::BTreeMap<&'static str, usize>,
    )> {
        let lowered =
            crate::aim::backend::abc::lower::lower_program_for_record(file, "L__Gate;").ok()?;
        let degraded = lowered.report.body_degraded.clone();
        let mut program = lowered.program;
        // The debug carrier (line/col, LNPS, local names) is exempt by the 2026-12-04 ruling:
        // the runtime-critical projection is what has to agree.
        for class in &mut program.classes {
            for method in &mut class.methods {
                if let Some(code) = &mut method.code {
                    code.debug = None;
                }
            }
        }
        Some((program, degraded))
    }

    /// The first runtime-critical difference between two lowered programs, compactly.
    fn first_difference(text: &SkeletonProgram, direct: &SkeletonProgram) -> Option<String> {
        if text.classes.len() != direct.classes.len() {
            return Some(format!(
                "class count {} vs {}",
                text.classes.len(),
                direct.classes.len()
            ));
        }
        for (left, right) in text.classes.iter().zip(&direct.classes) {
            if left.name != right.name {
                return Some(format!("class name {} vs {}", left.name, right.name));
            }
            if left.methods.len() != right.methods.len() {
                return Some(format!(
                    "{}: method count {} vs {}",
                    left.name,
                    left.methods.len(),
                    right.methods.len()
                ));
            }
            for (left, right) in left.methods.iter().zip(&right.methods) {
                if left.name != right.name {
                    return Some(format!("method {} vs {}", left.name, right.name));
                }
                match (&left.code, &right.code) {
                    (None, None) => {}
                    (Some(_), None) | (None, Some(_)) => {
                        return Some(format!("{}.{}: one side has code", left.name, right.name))
                    }
                    (Some(left_code), Some(right_code)) => {
                        if left_code.num_vregs != right_code.num_vregs {
                            return Some(format!(
                                "{}.{}: num_vregs {} vs {}",
                                left.name, right.name, left_code.num_vregs, right_code.num_vregs
                            ));
                        }
                        if left_code.num_args != right_code.num_args {
                            return Some(format!(
                                "{}.{}: num_args {} vs {}",
                                left.name, right.name, left_code.num_args, right_code.num_args
                            ));
                        }
                        if left_code.instructions != right_code.instructions {
                            return Some(format!(
                                "{}.{}: instructions\n  text:   {}\n  direct: {}",
                                left.name,
                                right.name,
                                hex(&left_code.instructions),
                                hex(&right_code.instructions)
                            ));
                        }
                        if left_code.id_patches != right_code.id_patches {
                            return Some(format!(
                                "{}.{}: id patches {:?} vs {:?}",
                                left.name,
                                right.name,
                                left_code.id_patches.len(),
                                right_code.id_patches.len()
                            ));
                        }
                        if left_code.tries != right_code.tries {
                            return Some(format!(
                                "{}.{}: try blocks differ",
                                left.name, right.name
                            ));
                        }
                    }
                }
            }
        }
        if text.literals != direct.literals {
            return Some("literal tables differ".to_string());
        }
        if text.units != direct.units {
            return Some("units differ".to_string());
        }
        None
    }

    fn hex(bytes: &[u8]) -> String {
        let shown: Vec<String> = bytes
            .iter()
            .take(48)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if bytes.len() > 48 {
            format!("{}… ({} bytes)", shown.join(" "), bytes.len())
        } else {
            shown.join(" ")
        }
    }

    /// The direct construction produces the statements the text emitter produces, lowered to
    /// the same runtime-critical abc program.
    ///
    /// Refusals are coverage, not failure: every refused body is counted with its reason so the
    /// next slice can pick them up. A **constructed** body that differs is a defect.
    #[test]
    fn the_direct_construction_matches_the_text_emitter() {
        let mut compared = 0usize;
        let mut compared_nonempty = 0usize;
        let mut mismatched = 0usize;
        let mut refused: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut examples: Vec<String> = Vec::new();
        let mut degraded: Vec<(
            String,
            String,
            std::collections::BTreeMap<&'static str, usize>,
        )> = Vec::new();
        reset_child_coverage();
        for path in fixture_inputs() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            // A fixture is compared as its own project: drop the previous fixture's table
            // before this one's declarations are read, so a fixture that declares nothing is
            // compared with no table rather than with the previous fixture's names.
            crate::build::compile::component_index::clear_gate_index();
            crate::build::compile::component_index::restore_source(None);
            // This fixture's own structs, from its own source, are the components its call
            // sites can name. Registering them is what makes a `Child({…})` go through
            // `emit_child` in both arms instead of the built-in `create()` path; before this
            // the gate's table was empty and no fixture body exercised a child construction.
            let owner = fixture_owner(&path);
            let declarations = crate::build::compile::component_index::scan_declarations(
                &owner,
                FIXTURE_SOURCE,
                &source,
            );
            if !declarations.is_empty() {
                let mut table = Default::default();
                crate::build::compile::component_index::record(
                    &mut table,
                    &owner,
                    FIXTURE_SOURCE,
                    declarations,
                );
                crate::build::compile::component_index::set_gate_index(table);
                crate::build::compile::component_index::set_current_source(&owner, FIXTURE_SOURCE);
            }
            let Ok(mut file) =
                crate::build::lower::ets_component::read_component_file(&source, &[])
            else {
                continue;
            };
            let mut local = crate::build::stage::process_component_class::file_facts(&source);
            crate::build::lower::ets_component::accumulate_object_members(
                &file.components,
                &mut local,
            );
            let contexts: std::collections::BTreeMap<usize, typed_ui::ReadCtx> = file
                .components
                .iter()
                .map(|component| {
                    (
                        component.declaration_offset,
                        typed_ui::read_context(component, &local),
                    )
                })
                .collect();
            let mut bodies = typed_ui::build_bodies_with(&source, &contexts);
            for component in &mut file.components {
                if let Some(index) = bodies
                    .iter()
                    .position(|build| build.offset == component.declaration_offset)
                {
                    let build = bodies.swap_remove(index);
                    component.typed_render = Some(TypedRender {
                        items: build.items,
                        builders: build.builders,
                    });
                }
            }
            for component in &file.components {
                if component.typed_render.is_none() || component.build_body.is_none() {
                    continue;
                }
                let mut method_text = String::new();
                if super::super::emit_initial_render(&mut method_text, component, &local).is_err() {
                    *refused
                        .entry("the text emitter refused the body".to_string())
                        .or_default() += 1;
                    continue;
                }
                let Some((parsed, text_body)) = text_method(&method_text) else {
                    *refused
                        .entry("the text body does not lower".to_string())
                        .or_default() += 1;
                    continue;
                };
                let direct = match initial_render_body(component, &local, &source) {
                    Ok(direct) => direct,
                    Err(reason) => {
                        *refused.entry(reason).or_default() += 1;
                        continue;
                    }
                };
                let Some((text_program, _)) = lowered(&with_body(parsed.clone(), &text_body))
                else {
                    *refused
                        .entry("the text body does not lower to abc".to_string())
                        .or_default() += 1;
                    continue;
                };
                let Some((direct_program, direct_degraded)) = lowered(&with_body(parsed, &direct))
                else {
                    *refused
                        .entry("the direct body does not lower to abc".to_string())
                        .or_default() += 1;
                    continue;
                };
                compared += 1;
                if !direct.is_empty() {
                    compared_nonempty += 1;
                }
                // A body the writer degraded is a defect the tree comparison cannot see
                // (`list-item-comment`: the direct arm degraded `identifier` twice while the
                // text arm degraded nothing).
                if !direct_degraded.is_empty() {
                    degraded.push((
                        path.display().to_string(),
                        component.name.clone(),
                        direct_degraded,
                    ));
                }
                if let Some(difference) = first_difference(&text_program, &direct_program) {
                    mismatched += 1;
                    if examples.len() < 5 {
                        examples.push(format!(
                            "{} {}: {difference}",
                            path.display(),
                            component.name
                        ));
                    }
                }
            }
            crate::build::compile::component_index::clear_gate_index();
            crate::build::compile::component_index::restore_source(None);
        }
        let coverage = child_coverage();
        println!(
            "AIM direct construction: compared={compared} compared_nonempty={compared_nonempty} \
             mismatched={mismatched} fixtures={} refused={refused:?} child={coverage:?}",
            fixture_inputs().len()
        );
        for example in &examples {
            println!("  MISMATCH {example}");
        }
        for (path, name, reasons) in &degraded {
            println!("  DEGRADED {path} {name}: {reasons:?}");
        }
        assert!(
            degraded.is_empty(),
            "{} direct bodies were degraded by the writer: {:?}",
            degraded.len(),
            degraded.iter().take(5).collect::<Vec<_>>()
        );
        assert!(compared > 0, "no fixture body was constructible");
        // The fixture corpus declares projects whose bodies construct their own children; every
        // `emit_child` branch has an example there. A branch count of zero means the gate
        // stopped reaching that branch (or the branch stopped being constructed), and the
        // comparison below would then pass on less rather than on the child shape.
        for branch in [
            "plain",
            "reusable",
            "reusable_v2",
            "link",
            "state_vars",
            "builder_param",
        ] {
            assert!(
                coverage.get(branch).copied().unwrap_or(0) > 0,
                "the gate never constructed a child's {branch} branch: {coverage:?}"
            );
        }
        assert_eq!(
            mismatched, 0,
            "constructed bodies differ from the text path"
        );
    }
}
