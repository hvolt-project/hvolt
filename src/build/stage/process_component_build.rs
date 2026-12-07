// process stage: `process_component_build.js` — a `build()` body becomes the runtime's view
// protocol.
//
// The reference walks the body's statements (`processComponentChild`,
// `process_component_build.js:150`) and dispatches on the component's kind
// (`getComponentType`): an inner component goes through `processInnerComponent` (`:310`) →
// `processNormalComponent` (`:320`) / `processItemComponent` (`:434`) /
// `processTabAndNav` (`:504`), a custom component goes to
// `process_custom_component.js`, `if` to `processIfStatement` (`:643`), `ForEach` to
// `processForEachComponentNew` (`:555`), `Repeat` to `processRepeatComponent` (`:354`).
//
// `createComponent(node, method, …)` (`:706`) is the one place the emitted method name is
// decided:
//
//   - the innermost identifier is `Button` and the method is not `pop` → the method becomes
//     `COMPONENT_CREATE_LABEL_FUNCTION` (`createWithLabel`), or stays
//     `COMPONENT_CREATE_CHILD_FUNCTION` (`createWithChild`) when that is what was asked for;
//   - `needPop` comes from `NEEDPOP_COMPONENT`, `isContainerComponent` from
//     `BUILDIN_CONTAINER_COMPONENT` (`checkContainer`, `:731`), and `pop()` is appended for
//     either (`processNormalComponent`, `:326`).
//
// `processNormalComponentBlock` (`:330`) is the block form: a `Button` with a block has the
// `create` statement it just emitted *replaced* by the `createWithChild` one — at `-2` when the
// preview/debug-line build added a statement, at `-1` otherwise. hvolt's equivalent decision is
// the one made in this module, so the two readings are compared rule by rule rather than by
// output.

//! Reading a `build()` body and rendering it as the runtime's view protocol.
//!
//! `build()` is a declarative tree: every call is a component, every child block is its
//! content, and `if` / `ForEach` / `LazyForEach` are control flow the runtime re-evaluates.
//! The compiled form is a flat sequence of `observeComponentCreation2` calls with explicit
//! `create()` / `pop()` pairs, which is what [`emit`] writes.
//!
//! The tree is read from the parsed body rather than from its text: a call's arguments and its
//! child block are AST nodes, so a nested block cannot be mistaken for a sibling one.

use crate::build::stage::pre_define;
use crate::build::stage::process_component_class::{FileFacts};
use crate::build::stage::process_custom_component::{rewrite_bindings, Binding, UPDATE_STATE_VARS_OF_CHIND_BY_ELMTID};
use crate::build::stage::utils::{
    collect_array_types, prepare_build_body, ComponentInfo, StructBuilderMethod,
};

use crate::build::ets::{Builder, ExtendFn, StyleFn};

#[allow(dead_code)]
// 过渡期豁免（用户裁定 A，R7C 债务）：直构只由等价门禁调用，R7C 接生产 + 删旧 emitter 后必须删除本 allow 与旧 emitter。
pub(crate) mod aim_build;

/// R7C: the class builder reads the direct `initialRender` body here.
pub(crate) use aim_build::initial_render_body;

/// R7C: the class builder reads the direct `@Builder` / `@LocalBuilder` method body here.
pub(crate) use aim_build::builder_method_body;

thread_local! {
    /// Whether the body being emitted belongs to a `@LocalBuilder`.
    ///
    /// The reference carries the same fact down as the `isBuilder` argument of
    /// `createComponentCreationStatement` / `createCustomComponent` and turns it into
    /// `createConditionParent(isBuilder)` (process_component_build.js), so a child
    /// construction inside the body is handed `parent ? parent : this`
    /// (process_custom_component.js `createCustomComponentNewExpression`) instead of `this`.
    static IN_LOCAL_BUILDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn in_local_builder() -> bool {
    IN_LOCAL_BUILDER.with(std::cell::Cell::get)
}

thread_local! {
    /// `projectConfig.bundleName` for the project being built.
    ///
    /// The reference reads it off its project config at the call site: `checkArguments`
    /// (`process_component_build.js`) builds `XComponent.create`'s second argument as
    /// `createStringLiteral(projectConfig.bundleName + "/" + projectConfig.moduleName)`. The
    /// lowering here is a text pass with no project config in scope, so the pipeline publishes
    /// the value first, next to the compatible SDK version
    /// (`deps/pipeline.rs`, `set_compatible_version`). Until it does there is no bundle, and the
    /// reference writes no second argument when the config has no bundle name either.
    static PROJECT_BUNDLE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Publish the project's bundle name (`hvolt.toml` `[app].bundle`).
pub(crate) fn set_project_bundle(bundle: &str) {
    PROJECT_BUNDLE.with(|slot| *slot.borrow_mut() = Some(bundle.to_string()));
}

fn project_bundle() -> Option<String> {
    PROJECT_BUNDLE.with(|slot| slot.borrow().clone())
}

/// The project's bundle name, for a reader that builds a node the text emitter spells with it
/// (`XComponent.create`'s module argument).
pub(crate) fn published_project_bundle() -> Option<String> {
    project_bundle()
}

thread_local! {
    /// `build()` bodies the typed render had no reading for while `syntax` builds emit.
    ///
    /// The typed render answers every struct that declares `build()` (`typed_ui::build_bodies_with`,
    /// matched by declaration offset); this counter is the gate's measure of the ones it did not,
    /// so a reader that starts refusing fails the C4 gate instead of silently taking the text
    /// path. It is a refusal count, not an error: the text path still renders the body.
    #[cfg(feature = "syntax")]
    static TYPED_RENDER_FALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// Whether the body being emitted belongs to a top-level `@Builder function`.
    ///
    /// `createComponentCreationStatement` takes its receiver from `isBuilder`, and a global
    /// builder's receiver is the `parent` argument it was handed:
    /// `(parent ? parent : this).observeComponentCreation2(…)` (measured: `PipManager.ts`,
    /// where every frame of `PipBackgroundBuilder` is written that way). A `@LocalBuilder`
    /// method keeps `this`.
    static IN_GLOBAL_BUILDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}



/// Holds the flag for the span of one `@LocalBuilder` body, restoring the previous value so a
/// nested ordinary builder keeps its own receiver.
///
/// A top-level `@Builder function` takes the same receiver without the `const parent` line: its
/// `parent` is a parameter.
pub(crate) struct LocalBuilderScope(bool);

impl LocalBuilderScope {
    pub(crate) fn enter() -> Self {
        Self(IN_LOCAL_BUILDER.with(|flag| flag.replace(true)))
    }
}

impl Drop for LocalBuilderScope {
    fn drop(&mut self) {
        IN_LOCAL_BUILDER.with(|flag| flag.set(self.0));
    }
}

/// One item of a `build()` body.
pub(crate) enum UiItem {
    /// A component construction with its attributes and children.
    Node(UiNode),
    /// `if` / `else if` / `else`, in source order.
    If(Vec<UiBranch>),
    /// `ForEach(source, item => …, key => …)`.
    ForEach(UiLoop),
    /// `LazyForEach(source, item => …, key => …)`.
    LazyForEach(UiLoop),
    /// `Repeat<T>(source).each(…)`: one frame, with the callback body expanded like any other
    /// build body (process_component_build.js `processRepeatComponent`).
    Repeat(UiRepeat),
    /// Anything else, kept as written (a plain statement inside a block).
    Raw(String),
}

/// `Repeat<T>(source).each(…)` — `processRepeatComponent` (process_component_build.js).
///
/// The expression is printed as written, with two edits the reference makes: the `Repeat` call
/// gains a trailing `this` (`recurseRepeatExpression` appends it to the argument list), and
/// `.render(isInitialRender)` is appended to the chain. The callback of `.each` (and of
/// `.template`) is the one part read as UI: its body is expanded into frames exactly like a
/// `ForEach` item body, which is what `processRepeatPropWithChild` does.
pub(crate) struct UiRepeat {
    /// `Repeat<T>(source, this)`, ready to print.
    pub call: String,
    /// The chained calls after it, in source order.
    pub links: Vec<UiRepeatLink>,
}

/// One link of a `Repeat` chain.
pub(crate) struct UiRepeatLink {
    pub name: String,
    /// `.each` / `.template`: the callback's parameter list as written, and its body.
    pub generator: Option<(String, Vec<UiItem>)>,
    /// Every other link: its arguments as written (`None` when it has none).
    pub args: Option<String>,
}

/// A component construction.
pub(crate) struct UiNode {
    pub component: String,
    /// Position of the component name in the source file (one-based).
    pub line: usize,
    pub col: usize,
    /// The arguments of `Component.create(…)`, as written. `None` when the call has none.
    pub create_args: Option<String>,
    /// The construction carries a trailing block: `Button('x') { Text('y') }`. The reference
    /// tests the same thing (`isBlock(u.etsComponentNode.body)`,
    /// `process_component_build.js:324`), which is why an empty block still counts.
    pub has_block: bool,
    /// Attribute calls on the node, in chain order.
    pub attributes: Vec<UiAttribute>,
    pub children: Vec<UiItem>,
    /// The comments written directly above the construction, in source order.
    ///
    /// The reference prints the whole block at each of the two positions a component's comment
    /// gets (`fixtures/comment-leading`: `BLOCK_ONE`/`BLOCK_TWO`, `BLOCK_A`/`BLOCK_B` and the
    /// three-line `TRIO_*` block all come out twice, one line each, in source order).
    pub comment: Vec<String>,
}

/// One attribute call: `.fontSize(16)` on the component the chain starts from.
pub(crate) struct UiAttribute {
    pub name: String,
    /// The argument list, as written; empty when the call takes none.
    pub args: String,
}

/// One branch of an `if`.
pub(crate) struct UiBranch {
    /// The comments written after the whole `if` inside its enclosing block — only the last
    /// branch carries them, and only the synthesized `else` reads them
    /// (`fixtures/comment-leading`, marker `IF_TAIL`).
    pub tail: Vec<String>,
    /// The comment written above this branch's `if` / `else if` / `else`, when there is one.
    ///
    /// Every branch carries its own block. The first one is printed between `If.create();` and
    /// the `if` (`fixtures/comment-leading`, marker `IF_START`); the others are printed on their
    /// own lines directly above `else if (…)` / `else {` (markers `BRANCH_ELSEIF`,
    /// `BRANCH_ELSE`, `BETWEEN_BRANCH`, measured 2026-11-07), which is a different position.
    pub comment: Vec<String>,
    /// The comment written after the `else` keyword on its own line
    /// (`else // X` + `\n {`), kept so the synthesized `else {` can print it back
    /// (measured: `fixtures/keyword-trailing-comment`, marker `ELSE_TRAILING`).
    pub keyword_trailing: Vec<String>,
    /// `None` for the final `else`.
    pub condition: Option<String>,
    pub body: Vec<UiItem>,
}

/// One iteration construct.
pub(crate) struct UiLoop {
    /// The comment written above the loop, when there is one.
    ///
    /// The reference prints it twice for a `ForEach` — at the start of the frame and above the
    /// `pop()` (`fixtures/comment-leading`, marker `FOREACH_START`; the same shape appears in
    /// `fixtures/configuration-page/golden/Index.ts:2013,2031`) — and once for a `LazyForEach`,
    /// above its `pop()` only (marker `LAZY_START`, measured 2026-11-07).
    pub comment: Vec<String>,
    /// The array expression, as written.
    pub source: String,
    /// The name the generator binds the item to.
    pub item: String,
    /// The key generator, as written, and whether it reads the index.
    pub key: Option<(String, bool)>,
    /// Whether the item generator reads the index.
    pub item_uses_index: bool,
    /// The attribute calls written on the loop itself (`ForEach(…).onMove(…)`).
    ///
    /// The reference keeps them inside the loop's frame, after `create()` and before the item
    /// generator (`HomePage.ts`: `ForEach.create(); ForEach.onMove(…); const
    /// forEachItemGenFunction = …`), so they belong to the loop, not to a component named after
    /// it.
    pub attributes: Vec<UiAttribute>,
    /// The source's own second parameter, as written (`i: number`).
    ///
    /// The reference copies that parameter node into the generator it emits
    /// (`process_component_build.js`: `getParameters` pushes `e.parameters[1]` unchanged after
    /// the `_item` it always writes), so the name — and whether it carries a type at all — is
    /// the file's, not ours.
    pub index_parameter: Option<String>,
    pub body: Vec<UiItem>,
}

/// The whole-line `//` comments written between two offsets.
fn comments_between(body: &str, from: usize, to: usize) -> Vec<String> {
    body.get(from..to)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("//"))
        .map(str::to_string)
        .collect()
}

/// A copied argument without the comments that share a line with code before them.
///
/// The reference rebuilds the object it forwards and drops a property's trailing comment
/// (`QRCodeParam: { // 二维码参数` comes out as `QRCodeParam: {`), while a comment written on
/// its own line above a property is kept (`fixtures/configuration-page`, where `// 排序按钮`
/// survives and the two trailing ones do not).
fn strip_trailing_line_comments(text: &str) -> String {
    strip_line_comments(text, |_| true)
}

/// Removes the `//` comments that share a line with code, when `strip` accepts their start.
///
/// The space in front of a removed comment goes with it.
fn strip_line_comments(text: &str, strip: impl Fn(usize) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for token in crate::build::lex::tokenize(text) {
        if token.kind != crate::build::lex::Kind::Comment
            || !text[token.start..token.end].starts_with("//")
        {
            continue;
        }
        let line_start = text[..token.start]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
        if text[line_start..token.start].trim().is_empty() || !strip(token.start) {
            continue;
        }
        out.push_str(&text[cursor..token.start]);
        // The space before the comment goes with it.
        while out.ends_with(' ') {
            out.pop();
        }
        cursor = token.end;
    }
    out.push_str(&text[cursor..]);
    out
}


















// The argument passes run in this order, and the order is load-bearing:
//
//   rewrite_backstores        the field name is fixed first (`this.count` → `this.__count`);
//   expand_dollar_bindings    `$$` expands into a `changeEvent` body that writes the final
//                             field name, so it must run after the backstore rewrite;
//   rewrite_builder_properties the `builder:` property form;
//   as_bound_builder          the whole-argument form, `{ builder: () => … }`.
//
// The two builder passes rewrite calls into `this.X.call(this, …)`; running them earlier would
// let the other passes walk over that generated text a second time.


// ---------------------------------------------------------------------------
// Builder spellings, decided on the AST
// ---------------------------------------------------------------------------
//
// `process_component_build.js` never asks what an expression's text looks like: it asks what
// node it is. A statement is a builder call when `getComponentType` sees a `CallExpression`
// whose callee names a builder; a value is a builder when `isBuilderChangeNode` sees a call, a
// `this.<name>` access, an identifier in `builderLikeCollection`, or a conditional whose arms
// are builders; a drag callback's `return` goes through the same decision (`checkStatement` →
// `processInitializer` → `parseBuilderNode`).
//
// The passes below read the same nodes. Each one keeps the layout by replacing source spans,
// so a node's position in the emitted source stays where the lowering put it.


/// The names one emission may spell as a builder: the struct's `@Builder` methods and
/// `@BuilderParam` fields (`builders`) plus the file's `@LocalBuilder` functions (`locals`).
///
/// `storedFileInfo.builderLikeCollection` (`process_component_class.js`) holds the same three
/// sets, and `isBuilderChangeNode` / `getComponentType` read every decision from it.
struct BuilderScope<'a> {
    builders: &'a [Builder],
    /// The file's `@LocalBuilder` names, when the emission knows them.
    locals: Option<&'a std::collections::BTreeSet<String>>,
}

impl BuilderScope<'_> {
    fn names(&self, name: &str) -> bool {
        in_builder_scope(name, self.builders)
            || self.locals.is_some_and(|locals| locals.contains(name))
    }
}



/// The bytes [`bind_builder_method_calls`] puts in front of the arguments it parses.
const EXPRESSION_WRAPPER: &str = "f(";

/// Which arm a residual expression read answers with, and the typed bodies of those reads.
///
/// Every function here is the typed answer to one `oxc` body above it; the `oxc` body stays as
/// the default build's implementation and as this arm's refusal fallback
/// (`utils::fall_back`). `None` means the text has no typed reading at all (a parse failure or a
/// recovered tree, counted by `utils::typed_parse`), never "read and found nothing": the
/// `Option<Option<…>>` reads distinguish the two.
#[cfg(feature = "syntax")]
mod typed_expr {
    use super::{BuilderScope, EXPRESSION_WRAPPER};
    use crate::build::ets::Builder;
    use crate::build::stage::utils::typed_core::{
        arguments_text, block_arrow, call_arguments, callee_identifier, callee_member_name,
        chain_suffixes, text_at, this_member_name, whole_call,
    };
    use crate::build::stage::utils::typed_parse;
    use crate::syntax::ast::{
        Argument, ArrowBody, ArrowParts, AtomKind, Expr, ExprTree, Items, LiteralValue,
        ObjectEntryKind, ObjectKey, StatementShape, SuffixExpression, SuffixOp,
    };
    use crate::syntax::query::walk::{
        walk as typed_walk, ContainerKind, WalkNode, WalkStack, WalkVisitor,
    };














    /// The collector `BuilderCallCollector` is: every call the walk reaches, `this.<builder>`
    /// ones recorded, arrows and recorded calls not entered.
    struct Collector<'a, 'b> {
        scope: &'b BuilderScope<'a>,
        /// The text the argument slices are cut from — the **unwrapped** text, exactly the
        /// `source` `BuilderCallCollector` carries (the spans are the wrapped text's, so the
        /// one-argument read takes the wrapper back off).
        source: &'b str,
        edits: Vec<(usize, usize, String)>,
    }

    impl WalkVisitor for Collector<'_, '_> {
        fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            // `visit_arrow_function_expression` is empty in the `oxc` collector: nothing inside
            // an arrow is read.
            if stack
                .containers()
                .any(|frame| frame.container() == Some(ContainerKind::Arrow))
            {
                return;
            }
            let Some(expression) = node.expr() else {
                return;
            };
            let (start, end) = expression.span();
            // A recorded call is not entered either (`visit_call_expression` records and
            // returns), so nothing inside its written range is read.
            if self
                .edits
                .iter()
                .any(|(recorded, recorded_end, _)| start >= *recorded && end <= *recorded_end)
            {
                return;
            }
            for (call, span) in chain_suffixes(&expression.tree()) {
                if call.operator() != SuffixOp::Call {
                    continue;
                }
                let Some(name) = this_member_name(call.base()) else {
                    continue;
                };
                if !self.scope.names(&name) {
                    continue;
                }
                let arguments = arguments_text(call, self.source, EXPRESSION_WRAPPER.len());
                let replacement = if arguments.is_empty() {
                    format!("this.{name}.bind(this)")
                } else {
                    format!("this.{name}.bind(this, {arguments})")
                };
                self.edits.push((span.0, span.1, replacement));
                // The outermost builder call of a chain is recorded first; the calls inside it
                // are inside this span and the guard above skips them.
                break;
            }
        }
    }



    /// `xcomponent_container_type`: the `type` initializer spellings `isXComponentContainer`
    /// accepts, compared as written.
    fn container_type(value: &ExprTree, source: &str) -> bool {
        let (start, end) = value.span();
        let text = source.get(start..end).unwrap_or_default().trim();
        match value {
            ExprTree::Atom(_) => match value.atom().and_then(|atom| atom.kind()) {
                Some(AtomKind::Literal(LiteralValue::String(_))) => {
                    text == "'component'" || text == "\"component\""
                }
                Some(AtomKind::Literal(LiteralValue::Number { .. })) => text == "1",
                _ => false,
            },
            ExprTree::Suffix(member) => {
                member.operator() == SuffixOp::Member && text == "XComponentType.COMPONENT"
            }
            _ => false,
        }
    }

    /// `xcomponent_container`: whether an `XComponent`'s first argument carries the `type`
    /// initializer that makes it a container.
    pub(super) fn xcomponent_container(create_args: &str) -> Option<bool> {
        let source = format!("f({create_args});");
        let tree = typed_parse(&source)?;
        let Some(item) = tree.items().next() else {
            return Some(false);
        };
        let Some(StatementShape::Expression(statement)) = item.statement_shape() else {
            return Some(false);
        };
        let Some(expression) = statement.expression() else {
            return Some(false);
        };
        let expression_tree = expression.tree();
        let Some(call) = whole_call(&expression_tree) else {
            return Some(false);
        };
        let arguments = call_arguments(call);
        let Some(Argument::Expression(first)) = arguments.first() else {
            return Some(false);
        };
        let value_tree = first.tree();
        let Some(atom) = value_tree.atom() else {
            return Some(false);
        };
        if atom.kind() != Some(AtomKind::Object) {
            return Some(false);
        }
        Some(atom.object_entries().iter().any(|entry| {
            if entry.kind() != ObjectEntryKind::Pair {
                return false;
            }
            let Some(ObjectKey::Identifier(key)) = entry.key() else {
                return false;
            };
            if key != super::XCOMPONENT_TYPE_PROPERTY {
                return false;
            }
            let Some(value) = entry.value() else {
                return false;
            };
            container_type(&value.tree(), &source)
        }))
    }
}





















/// Whether `component`'s `attribute` takes a builder reference (`CUSTOM_BUILDER_PROPERTIES`).
fn bind_object_property(attribute: &str) -> bool {
    crate::build::stage::pre_define::CUSTOM_BUILDER_PROPERTIES.contains(&attribute)
}


/// Whether `name` is a builder the current struct can name.
///
/// `storedFileInfo.builderLikeCollection` (`process_component_class.js`) holds the current
/// struct's `@Builder` methods and `@BuilderParam` fields plus the global builder table, and
/// `parseBuilderNode` (`process_component_build.js`) rewrites an argument only when the name is
/// in it. The walked `builders` list carries the first two (a `@BuilderParam` field is added by
/// [`with_builder_params`]) and the third, so the two readings agree.
fn in_builder_scope(name: &str, builders: &[Builder]) -> bool {
    builders.iter().any(|builder| builder.name == name)
        || crate::build::compile::component_index::is_builder(name)
}

/// Register the struct's `@BuilderParam` fields as builder names.
///
/// A `@BuilderParam` field holds a builder, so `this.footer` standing where a builder reference
/// is expected has to take the `.bind(this)` form; the reference reaches the same names through
/// `builderParamObjectCollection` (`process_component_class.js`).
fn with_builder_params(mut builders: Vec<Builder>, comp: &ComponentInfo) -> Vec<Builder> {
    // `builderLikeCollection` holds the struct's `@Builder` methods as well as its
    // `@BuilderParam` fields; a method declared in this struct is a builder the call site can
    // name, and its name has to reach [`rewrite_arguments`] for the `.bind(this, …)` form
    // (measured: `fixtures/property-access-this`, `header: this.headerB(row.name)`).
    for method in &comp.struct_builder_methods {
        let name = method
            .signature
            .split('(')
            .next()
            .map(str::trim)
            .and_then(|head| head.split_whitespace().last())
            .unwrap_or_default()
            .to_string();
        if name.is_empty() || builders.iter().any(|builder| builder.name == name) {
            continue;
        }
        push_builder_name(&mut builders, name);
    }
    for field in &comp.fields {
        if !field.has("BuilderParam") || builders.iter().any(|builder| builder.name == field.name) {
            continue;
        }
        push_builder_name(&mut builders, field.name.clone());
    }
    builders
}

/// Register `name` as a plain builder: no parameters, no body, not exported.
fn push_builder_name(builders: &mut Vec<Builder>, name: String) {
    builders.push(Builder {
        name,
        params: Vec::new(),
        body: String::new(),
        is_export: false,
        order: 0,
        comment: Vec::new(),
    });
}





/// The trailing object a navigation component's `create` call carries.
///
/// `navigationOrNavDestinationCreateContent` (`process_component_build.js`) writes
/// `{ moduleName, pagePath }` from `projectConfig.moduleName` and the source file relative to
/// the project root without its extension. This build records that coordinate for the file
/// (`ets_compile::source_page`, `<module>/src/main/ets/<page>.ets`), so `pagePath` is the same
/// string with its extension stripped; `moduleName` is the module the task assembles, which is
/// not the module that owns the source file. A file with no coordinate — an unnamed source the
/// build never routed — names nothing and gets no argument.
///
/// A `NavDestination` writes the two keys and nothing else. A `Navigation` adds
/// `isUserCreateStack`: `true` when the source supplied the stack, `false` when
/// `navigationCreateParam` started one for it. The SDK's external components join on the
/// `Navigation` side or the `NavDestination` side according to
/// `equalToHiddenNav` / `equalToHiddenNavDes` — `HdsNavigation` takes the flag,
/// `HdsNavDestination` does not. Any other component takes no such argument
/// (`CREATE_ROUTER_COMPONENT_COLLECT`).
fn navigation_route(name: &str, caller_owns_stack: bool) -> String {
    let Some((module_name, page_path, _)) = navigation_route_parts(name, caller_owns_stack) else {
        return String::new();
    };
    route_object(name, &page_path, &module_name, caller_owns_stack)
}

/// The route coordinate's parts: `moduleName`, `pagePath` and the optional
/// `isUserCreateStack` flag. `None` when the component takes no coordinate. Split from
/// [`navigation_route`] so a node construction can build the object the text form spells.
pub(super) fn navigation_route_parts(
    name: &str,
    caller_owns_stack: bool,
) -> Option<(String, String, Option<bool>)> {
    if !pre_define::in_create_router_component_collect(name) {
        return None;
    }
    let source = crate::build::ets_compile::source_page()?;
    let page_path = source.strip_suffix(".ets").unwrap_or(&source);
    let page_module = page_path.split('/').next().unwrap_or("");
    if page_module.is_empty() {
        return None;
    }
    // `moduleName` is `projectConfig.moduleName`: the module this CompileArkTS task assembles,
    // not the module that owns the source file (measured on clashbox, whose `xb_components`
    // sources register under `entry`). The page's own module is the fallback for a single-file
    // CLI lowering — `compile-ets` has no assemble context — not a second normal path.
    let module = crate::build::compile::abc_compile::assemble_module()
        .unwrap_or_else(|| page_path.split('/').next().unwrap_or(""));
    // The reference writes `compileHar ? "" : relative(projectRoot, resourceFileName)`. Measured
    // on clashbox: the module's sources reach the reference as an entry dependency, where
    // `compileHar` is false, so the page path is written — keying off the module's own `type`
    // produced `differing` 123 → 123 with token 4,654 → 4,664 (worse), and the flag was
    // withdrawn from this path. It stays in the transpile context for a build that does compile
    // a HAR on its own.
    let is_user_create_stack = (name == pre_define::COMPONENT_NAVIGATION
        || pre_define::equal_to_hidden_nav(name))
    .then_some(caller_owns_stack);
    Some((
        module.to_string(),
        page_path.to_string(),
        is_user_create_stack,
    ))
}

/// The route argument itself, with the two module names kept apart.
///
/// Split from [`navigation_route`] so the emitted shape is testable without a build:
/// `page_path` is the recorded coordinate (the page's own module first), `module_name` the
/// module the task assembles.
fn route_object(name: &str, page_path: &str, module_name: &str, caller_owns_stack: bool) -> String {
    // `navigationOrNavDestinationCreateContent`: the flag is added for `Navigation` and for
    // `equalToHiddenNav`, not for `NavDestination` / `equalToHiddenNavDes`.
    if name == pre_define::COMPONENT_NAVIGATION || pre_define::equal_to_hidden_nav(name) {
        return format!(
            ", {{ moduleName: \"{module_name}\", pagePath: \"{page_path}\", isUserCreateStack: {caller_owns_stack} }}"
        );
    }
    format!(", {{ moduleName: \"{module_name}\", pagePath: \"{page_path}\" }}")
}

/// The method a component construction is emitted through.
///
/// Two branches of the reference decide it, and they are the only two:
///
/// * `createComponent` (`process_component_build.js`) — when the innermost identifier of the
///   chain is `COMPONENT_BUTTON` and the method is not `COMPONENT_POP_FUNCTION`, the method
///   becomes `COMPONENT_CREATE_LABEL_FUNCTION` (`createWithLabel`) instead of
///   `COMPONENT_CREATE_FUNCTION` (`create`). It keeps `COMPONENT_CREATE_CHILD_FUNCTION`
///   (`createWithChild`) when that is the method it was asked for. The decision reads the
///   component name and nothing else: the arguments — a label, an object literal, an
///   identifier, or none — do not take part in it;
/// * `processNormalComponentBlock` — when the construction carries a block, the `create`
///   statement is replaced by the `createWithChild` one, because that variant opens the child
///   frame the block's statements are emitted into. The replacement is the same
///   `createComponent` call, so `Button` and `createWithChild` compose: a `Button` with a block
///   is `createWithChild`, a `Button` without one is `createWithLabel`.
///
/// Every other component keeps `create`; a `Button` never emits it.
fn create_method(name: &str, has_block: bool) -> &'static str {
    match (name, has_block) {
        (pre_define::COMPONENT_BUTTON, true) => pre_define::COMPONENT_CREATE_CHILD_FUNCTION,
        (pre_define::COMPONENT_BUTTON, false) => pre_define::COMPONENT_CREATE_LABEL_FUNCTION,
        _ => pre_define::COMPONENT_CREATE_FUNCTION,
    }
}

/// `XComponent`. The reference has no `_pre_define` constant for the component's name either:
/// `checkArguments` and `checkContainer` compare the string `"XComponent"` itself.
const XCOMPONENT: &str = "XComponent";

/// `RESOURCE_NAME_TYPE` (`pre_define.js`): the property naming an `XComponent`'s form.
const XCOMPONENT_TYPE_PROPERTY: &str = "type";

/// The second argument an `XComponent.create(…)` carries: `"<bundleName>/<moduleName>"`.
///
/// `checkArguments` appends it to whatever arguments the source wrote, for every `XComponent`
/// `create` call — the `type` form never enters that test, so the container gate below does not
/// apply here. Both halves come from the project config; the reference appends nothing when
/// either is missing. An empty half would write `"/entry"`, which names no module, so a missing
/// or empty value leaves the call as it was. Measured: the five
/// `/tmp/r02-probe-xcomp-*` goldens all carry the argument (container and surface forms alike).
fn xcomponent_module_argument(name: &str, create: &str) -> String {
    if name != XCOMPONENT || create != pre_define::COMPONENT_CREATE_FUNCTION {
        return String::new();
    }
    let Some(bundle) = project_bundle() else {
        return String::new();
    };
    // `moduleName` is `projectConfig.moduleName`, i.e. the module this assemble task compiles;
    // a single-file CLI lowering has no assemble context and falls back to the lowered file's
    // own module, as `navigation_route` does.
    let module = match crate::build::compile::abc_compile::assemble_module() {
        Some(module) => module.to_string(),
        None => crate::build::ets_compile::source_page()
            .and_then(|source| source.split('/').next().map(str::to_string))
            .unwrap_or_default(),
    };
    if bundle.is_empty() || module.is_empty() {
        return String::new();
    }
    format!(", \"{bundle}/{module}\"")
}

/// `isXComponentContainer` (`process_component_build.js`): whether an `XComponent`'s first
/// argument carries the `type` initializer that makes it a container.
///
/// `checkContainer` asks this only for `XComponent`, and only after the argument is known to be
/// an object literal, so the children of the surface form are not a container's children. The
/// four accepted spellings are `'component'` (`XCOMPONENT_SINGLE_QUOTATION`), `"component"`
/// (`XCOMPONENT_DOUBLE_QUOTATION`), the numeric literal `1`, and `XComponentType.COMPONENT`
/// (`XCOMPONENTTYPE` + `XCOMPONENTTYPE_CONTAINER`). The reference compares the initializer's
/// *text*, which is why both quote styles are two separate constants there.
#[cfg(feature = "syntax")]
fn xcomponent_container(create_args: &str) -> bool {
    typed_expr::xcomponent_container(create_args).unwrap_or(false)
}



/// The retake id of a node: the string literal it hands to `.id(…)`.
///
/// `ifRetakeId` (`process_component_build.js`) wraps a child's statements in
/// `if (!If.canRetake('<id>')) { … }`, and the id is the `id` attribute's literal. The guard is
/// only produced for a **direct child of an `if` branch** — a node nested deeper inside the
/// branch keeps its plain frame (`ConfigInfo.ets` writes `.id('text_input_auto_update_time')`
/// under a nested `if` and the reference emits no guard for it).
fn retake_id(node: &UiNode) -> Option<String> {
    let attribute = node.attributes.iter().find(|a| a.name == "id")?;
    let text = attribute.args.trim();
    let inner = text
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        .or_else(|| {
            text.strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
        })?;
    if inner.is_empty() || inner.contains('\'') || inner.contains('\\') || inner.contains('\n') {
        return None;
    }
    Some(inner.to_string())
}



/// The comments written above the `else` that introduces the branch starting at `at`.
///
/// The alternate of an `else if` is an `IfStatement` whose span starts at the nested `if`, and
/// the alternate of a plain `else` is the branch body, whose span starts at its `{`. The `else`
/// keyword is in neither span, so it is looked up before the statement. A comment written
/// between the closing `}` and the `else` (`} // BETWEEN_BRANCH \n else {`) belongs here too:
/// whitespace and whole comments are skipped on the way back.
fn else_branch_comments(text: &str, at: usize) -> Vec<String> {
    let start = if text[at..].starts_with("else") {
        at
    } else {
        else_keyword_before(text, at).unwrap_or(at)
    };
    crate::build::ets::comments::leading_comments_before(text, start)
}

/// The comment written on the `else` keyword's own line, after it (`else // X` + newline).
///
/// This is the other half of [`else_branch_comments`]: that one reads the block above the
/// keyword, this one reads what follows it on the same line. The reference prints it back
/// between `else` and `{` (measured: `fixtures/keyword-trailing-comment`, marker
/// `ELSE_TRAILING`, and `fixtures/proxy-group-item`'s `else //分割线`).
fn else_keyword_trailing_comment(text: &str, at: usize) -> Vec<String> {
    // The keyword is the last `else` before the branch body: `else_keyword_before` walks back
    // over the comments above the keyword too, so it stops at the previous statement when a
    // block comment sits between (`fixtures/proxy-group-item`'s `else //分割线`, preceded by a
    // commented-out `MenuItem(…)` block).
    let Some(start) = text[..at.min(text.len())].rfind("else") else {
        return Vec::new();
    };
    let after = start + "else".len();
    let line_end = text[after..]
        .find('\n')
        .map_or(text.len(), |offset| after + offset);
    let mut found = Vec::new();
    for token in crate::build::lex::tokenize(&text[after..line_end]) {
        if token.kind == crate::build::lex::Kind::Comment {
            found.push(
                text[after + token.start..after + token.end]
                    .trim()
                    .to_string(),
            );
        }
    }
    found
}

/// The offset of the `else` keyword that ends just before `at`, skipping the whitespace and the
/// comments between the two.
fn else_keyword_before(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = at.min(text.len());
    loop {
        while i > 0 && matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
            i -= 1;
        }
        // Byte comparisons, not string ones: `i` may sit right after a multi-byte character
        // (a Chinese comment line), and slicing the last two bytes of it would panic.
        if i >= 2 && &bytes[i - 2..i] == b"*/" {
            i = text[..i - 2].rfind("/*")?;
            continue;
        }
        let line_start = text[..i].rfind('\n').map_or(0, |p| p + 1);
        if let Some(offset) = text[line_start..i].find("//") {
            i = line_start + offset;
            continue;
        }
        break;
    }
    (i >= 4 && &bytes[i - 4..i] == b"else").then_some(i - 4)
}


























/// Whether an attribute is emitted as `<component>.<attr>.bind(this)(…)`.
///
/// The reference names exactly three of them in an `includes` list and passes them through the
/// `isStylesAttr` path, which binds the attribute function to the component instance; every other
/// attribute is a plain `X.attr(…)` (measured on
/// /tmp/hvroot/fixtures/{attribute,content,menu-item-content}-modifier/golden/Index.ts).
fn binds_attribute_function(name: &str) -> bool {
    matches!(
        name,
        "attributeModifier" | "contentModifier" | "menuItemContentModifier"
    )
}













/// The declaration facts one attribute write is classified against.
///
/// This stands in for the type checker `isRegularAttrNode` asks. Set once per struct while its
/// body is rendered; a component emitted without one classifies as if every name were external.
#[derive(Default)]
pub(crate) struct ClassifyCtx {
    enums: std::collections::BTreeSet<String>,
    classes: std::collections::BTreeSet<String>,
    namespaces: std::collections::BTreeSet<String>,
    vars: std::collections::BTreeSet<String>,
    /// The struct's fields that carry no decorator (`regularCollection` in
    /// `validate_ui_syntax.js::traversalComponentProps` only holds those).
    regulars: std::collections::BTreeSet<String>,
    /// Fields carrying a state decorator: a read of one inside a builder proxy object is
    /// written with the backstore fallback (`this["__x"] ? this["__x"] : this["x"]`).
    observed: std::collections::BTreeSet<String>,
}

/// The kinds `declared_kind` has to tell apart: only `Enum` is regular.
enum DeclKind {
    Enum,
    Class,
    Namespace,
    Var,
}

impl ClassifyCtx {
    pub(crate) fn of(comp: &ComponentInfo, local: &FileFacts) -> Self {
        Self {
            enums: local.enums.clone(),
            classes: local.classes.clone(),
            namespaces: local.namespaces.clone(),
            vars: local.vars.clone(),
            regulars: comp
                .fields
                .iter()
                .filter(|field| {
                    field
                        .decorators
                        .iter()
                        .all(|decorator| decorator == "Require")
                })
                .map(|field| field.name.clone())
                .collect(),
            observed: comp
                .fields
                .iter()
                .filter(|field| {
                    field
                        .decorators
                        .iter()
                        .any(|decorator| decorator != "Require")
                })
                .map(|field| field.name.clone())
                .collect(),
        }
    }

    fn declared_kind(&self, name: &str) -> Option<DeclKind> {
        if self.enums.contains(name) {
            return Some(DeclKind::Enum);
        }
        if self.classes.contains(name) {
            return Some(DeclKind::Class);
        }
        if self.namespaces.contains(name) {
            return Some(DeclKind::Namespace);
        }
        if self.vars.contains(name) {
            return Some(DeclKind::Var);
        }
        None
    }
}

thread_local! {
    /// The classification context of the struct whose body is being rendered. A file renders one
    /// struct at a time, and a test lowers files on its own threads.
    static CLASSIFY: std::cell::RefCell<Option<std::rc::Rc<ClassifyCtx>>> =
        const { std::cell::RefCell::new(None) };
}

/// Installs a classification context for one struct; dropping restores the previous one.
pub(crate) struct ClassifyScope(Option<std::rc::Rc<ClassifyCtx>>);

impl ClassifyScope {
    pub(crate) fn enter(ctx: ClassifyCtx) -> Self {
        Self(CLASSIFY.with(|slot| slot.replace(Some(std::rc::Rc::new(ctx)))))
    }
}

impl Drop for ClassifyScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        CLASSIFY.with(|slot| *slot.borrow_mut() = previous);
    }
}

/// The backstore fallback the reference writes for a read of a state-decorated field inside a
/// builder proxy object: `this["__x"] ? this["__x"] : this["x"]` (measured:
/// `fixtures/builder-param-proxy`, the member read inside the proxy object).
pub(crate) fn observed_backstore_read(name: &str) -> Option<String> {
    let ctx = classify_ctx()?;
    ctx.observed
        .contains(name)
        .then(|| format!("this[\"__{name}\"] ? this[\"__{name}\"] : this[\"{name}\"]"))
}

/// The context installed for the struct being rendered, if any.
fn classify_ctx() -> Option<std::rc::Rc<ClassifyCtx>> {
    CLASSIFY.with(|slot| slot.borrow().clone())
}



/// Whether `checkLazyCreate` sends this `ListItem` through the ordinary create form instead: a
/// first argument of the string literal `'false'` opts out.
fn is_lazy_list_item(node: &UiNode) -> bool {
    match &node.create_args {
        Some(args) => args.trim() != "'false'",
        None => true,
    }
}

/// `LIST_ITEM` (pre_define.js), the one component `checkLazyCreate`
/// (process_component_build.js) gives the `create(deepRenderFunction, true)` form to.
const LIST_ITEM: &str = "ListItem";

/// Whether the item generator's root takes the deep-render form.
fn needs_deep_render(name: &str) -> bool {
    name == LIST_ITEM
}


/// The declared name of a struct builder method (`private badge(text)` → `badge`).
fn struct_builder_name(signature: &str) -> String {
    signature
        .split('(')
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .last()
        .unwrap_or_default()
        .to_string()
}






/// One span of `text`, whose first byte sits at `base` in the body: the walk itself.
///
/// A template literal is one token, so the `${…}` substitutions are scanned on their own, with
/// their offsets shifted back into the body; a read written inside one is still a read the
/// reference wraps (measured: `fixtures/raw-object-argument`).
fn collect_raw_object_wraps(
    text: &str,
    objects: &std::collections::BTreeSet<String>,
    base: usize,
    edits: &mut Vec<(usize, usize, String)>,
) {
    let tokens = crate::build::lex::tokenize(text);
    for token in tokens
        .iter()
        .filter(|token| token.kind == crate::build::lex::Kind::Template)
    {
        for (start, end) in template_substitutions(token.text) {
            let from = token.start + start;
            let to = token.start + end;
            collect_raw_object_wraps(&text[from..to], objects, base + from, edits);
        }
    }
    let mut push = |start: usize, end: usize, text: &str| {
        edits.push((base + start, base + end, text.to_string()));
    };
    for index in 0..tokens.len() {
        if tokens[index].kind != crate::build::lex::Kind::Ident || tokens[index].text != "this" {
            continue;
        }
        if !tokens
            .get(index + 1)
            .is_some_and(|token| token.is_punct('.'))
        {
            continue;
        }
        let Some(name) = tokens.get(index + 2) else {
            continue;
        };
        if name.kind != crate::build::lex::Kind::Ident || !objects.contains(name.text) {
            continue;
        }
        // The read is the whole argument: `foo(this.x + 1)` and `foo(a ? b : this.x)` both keep
        // `this.x` as it stands, because there `e.parent` is not the call.
        let Some(after) = tokens.get(index + 3) else {
            continue;
        };
        if !(after.is_punct(',') || after.is_punct(')')) {
            continue;
        }
        let before = (0..index)
            .rev()
            .map(|at| &tokens[at])
            .find(|token| token.kind != crate::build::lex::Kind::Comment);
        if !before.is_some_and(|token| token.is_punct('(') || token.is_punct(',')) {
            continue;
        }
        let Some(open) = enclosing_call_paren(&tokens, index) else {
            continue;
        };
        if !is_property_access_callee(&tokens, open) {
            continue;
        }
        // `e.parent.expression.name !== GetRawObject`: a second wrap is never written.
        if open
            .checked_sub(1)
            .and_then(|at| tokens.get(at))
            .is_some_and(|token| token.text == "GetRawObject")
        {
            continue;
        }
        push(
            tokens[index].start,
            tokens[index].start,
            "ObservedObject.GetRawObject(",
        );
        push(name.end, name.end, ")");
    }
}

/// The `${…}` substitutions of one template literal, as byte ranges inside it.
fn template_substitutions(template: &str) -> Vec<(usize, usize)> {
    let bytes = template.as_bytes();
    let mut out = Vec::new();
    // The token's text opens with its own backtick.
    let mut at = 1usize;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => break,
            b'$' if at + 1 < bytes.len() && bytes[at + 1] == b'{' => {
                // The matching delimiter is read from the `{` itself: the scanner already knows
                // how to step over nested strings, templates and braces.
                let Some(close) = crate::build::lex::matching_delimiter(&template[at + 1..], 0)
                else {
                    break;
                };
                out.push((at + 2, at + 1 + close));
                at += close + 2;
            }
            _ => at += 1,
        }
    }
    out
}

/// The names one struct contributes to `stateObjectCollection`: its decorated members, minus a
/// `@BuilderParam`, whose declared type is not one of the four `simpleTypes` (`string`, `number`,
/// `boolean`, an enum).
///
/// This is the registration half only. The set the reference consults is the accumulation of
/// every struct processed so far, which [`object_state_members`] assembles.
pub(crate) fn own_object_members(
    comp: &ComponentInfo,
    facts: &FileFacts,
) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for field in &comp.fields {
        if field.decorators.is_empty() || field.has("BuilderParam") {
            continue;
        }
        let Some(text) = field.type_text.as_deref() else {
            continue;
        };
        if crate::build::stage::process_component_class::is_simple_type_text(Some(text), facts) {
            continue;
        }
        out.insert(field.name.clone());
    }
    out
}

/// The names `stateObjectCollection` holds when `comp` is emitted: every struct processed before
/// it (`FileFacts::object_members`) plus its own registrations.
///
/// The reference's set is keyed by name and never cleared, so a member the *reading* struct
/// declares as `string` is still wrapped when another struct registered that name as an object
/// (`isNeedGetRawObject` asks the Set, not the declaration). Measured on clashbox
/// `entry/components/Common/Common.ets`: `Nothing`'s `@State name: Resource` precedes
/// `skipRowList`'s `@State name: string`, and the reference wraps the later read.
fn object_state_members(
    comp: &ComponentInfo,
    facts: &FileFacts,
) -> std::collections::BTreeSet<String> {
    let mut out = own_object_members(comp, facts);
    if let Some(earlier) = facts.object_members.get(&comp.declaration_offset) {
        out.extend(earlier.iter().cloned());
    }
    out
}

/// The `(` that opens the argument list `index` stands in, when that list belongs to a call.
fn enclosing_call_paren(tokens: &[crate::build::lex::Token<'_>], index: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut at = index;
    while at > 0 {
        at -= 1;
        let token = &tokens[at];
        if token.kind != crate::build::lex::Kind::Punct {
            continue;
        }
        match token.text {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" => {
                if depth == 0 {
                    return (token.text == "(").then_some(at);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// Whether the call opened at `open` is written `object.method(…)`, which is the callee shape
/// `isNeedGetRawObject` requires (`isPropertyAccessExpression(e.parent.expression)`).
fn is_property_access_callee(tokens: &[crate::build::lex::Token<'_>], open: usize) -> bool {
    let Some(name) = open.checked_sub(1).and_then(|at| tokens.get(at)) else {
        return false;
    };
    if name.kind != crate::build::lex::Kind::Ident {
        return false;
    }
    open.checked_sub(2)
        .and_then(|at| tokens.get(at))
        .is_some_and(|token| token.is_punct('.'))
}


#[cfg(test)]
mod tests {
    use super::rewrite_bindings;
    
    use crate::build::stage::process_custom_component::{construct_params, Binding};

    /// A `@Link` member is constructed from the parent's observed property, whichever way the
    /// source spelled it.
    #[test]
    fn link_members_are_constructed_from_the_backstore() {
        let link = vec!["linked".to_string()];
        for written in ["{ linked: $count }", "{ linked: this.count }"] {
            assert_eq!(
                rewrite_bindings(written, Binding::Backstore, &link),
                "{ linked: this.__count }",
                "{written}"
            );
        }
    }

    /// The params lambda reads the same member through its accessor.
    #[test]
    fn link_members_are_read_back_through_the_accessor() {
        let link = vec!["linked".to_string()];
        assert_eq!(
            rewrite_bindings("{ linked: $count }", Binding::Accessor, &link),
            "{ linked: this.count }"
        );
    }

    /// The shape follows the member's decorator, not the call site's spelling: a member that
    /// is not a link keeps the expression it was written with.
    #[test]
    fn non_link_members_keep_the_written_expression() {
        let link = vec!["linked".to_string()];
        assert_eq!(
            rewrite_bindings(
                "{ linked: $count, copied: this.flag }",
                Binding::Backstore,
                &link
            ),
            "{ linked: this.__count, copied: this.flag }"
        );
    }

    /// A resource call is not a parent property, so no backstore is invented for it.
    #[test]
    fn a_call_argument_is_not_turned_into_a_backstore() {
        let link = vec!["linked".to_string()];
        let written = "{ linked: $r('app.string.x') }";
        assert_eq!(
            rewrite_bindings(written, Binding::Backstore, &link),
            written
        );
    }

    /// An arrow body is an expression like any other: its own properties are not re-pointed.
    #[test]
    fn a_nested_expression_is_left_alone() {
        let link = vec!["linked".to_string()];
        let written = "{ onClick: () => { this.count = 1 } }";
        assert_eq!(
            rewrite_bindings(written, Binding::Backstore, &link),
            "{ onClick: () => { this.count = 1 } }"
        );
    }

    /// The dialog call site builds its params the way a `build()` call site does.
    #[test]
    fn the_constructor_form_is_the_dialog_call_sites_form() {
        assert_eq!(
            construct_params("{ linked: this.count }", &["linked".to_string()]),
            "{ linked: this.__count }"
        );
    }

    /// A params argument that is not an object literal has no fields to read.
    #[test]
    fn a_params_argument_that_is_not_an_object_is_kept() {
        let link = vec!["linked".to_string()];
        assert_eq!(
            rewrite_bindings("someParams", Binding::Backstore, &link),
            "someParams"
        );
    }


}

#[cfg(test)]
mod raw_object_tests {
    
    use crate::build::stage::process_component_class::{file_facts, FileFacts};
    use crate::build::stage::utils::ComponentInfo;

    fn facts_of(source: &str) -> (ComponentInfo, FileFacts) {
        (
            crate::build::lower::ets_component::parse_components(source, &[])
                .expect("component source parses")
                .remove(0),
            file_facts(source),
        )
    }

    const V1: &str = "@Component\nstruct A {\n  @State options: Options = {}\n  @State size: number = 1\n  @State tag: string = ''\n  private untyped = {}\n  build() {\n    Text('x')\n  }\n}\n";








    /// The comments above an `else if` / `else` sit before the `else` keyword, which is outside
    /// the alternate's own span — and a line comment may end on a multi-byte character, so the
    /// backward scan must not slice it in the middle.
    #[test]
    fn an_else_branch_comment_is_found_before_the_keyword() {
        use super::else_branch_comments;
        // `else if (…)`: the alternate starts at its `if`.
        let text = "if (a) {\n} // 分支\nelse if (b) {\n}";
        let at = text.find("if (b)").unwrap();
        assert_eq!(else_branch_comments(text, at), vec!["// 分支".to_string()]);
        // A plain `else {`: the alternate starts at its `{`.
        let text = "if (a) {\n}\n// BETWEEN\nelse {\n}";
        let at = text.find("else {").unwrap() + "else ".len();
        assert_eq!(
            else_branch_comments(text, at),
            vec!["// BETWEEN".to_string()]
        );
        // No comment above the branch: nothing is carried.
        let text = "if (a) {\n} else {\n}";
        let at = text.find("else {").unwrap() + "else ".len();
        assert!(else_branch_comments(text, at).is_empty());
    }




}

#[cfg(test)]
mod ast_builder_tests {
    use super::{BuilderScope};
    use crate::build::ets_compile::Builder;

    fn builder(name: &str) -> Builder {
        Builder {
            name: name.to_string(),
            params: Vec::new(),
            body: String::new(),
            is_export: false,
            order: 0,
            comment: Vec::new(),
        }
    }

    fn builders(names: &[&str]) -> Vec<Builder> {
        names.iter().map(|name| builder(name)).collect()
    }










}

#[cfg(test)]
mod route_object_tests {
    use super::*;

    /// A `NavDestination` names the module the task assembles while `pagePath` keeps the
    /// coordinate of the module that owns the source file — the reference shape measured on
    /// clashbox: `{ moduleName: "entry", pagePath: "xb_components/src/main/ets/view/Xb_Studio" }`.
    #[test]
    fn a_destination_names_the_assembled_module_and_its_own_page_path() {
        assert_eq!(
            route_object(
                pre_define::COMPONENT_NAV_DESTINATION,
                "xb_components/src/main/ets/view/Xb_Studio",
                "entry",
                false
            ),
            ", { moduleName: \"entry\", pagePath: \"xb_components/src/main/ets/view/Xb_Studio\" }"
        );
    }

    /// A `Navigation` adds its `isUserCreateStack` flag to the same two keys.
    #[test]
    fn a_navigation_adds_the_stack_flag_after_the_two_keys() {
        assert_eq!(
            route_object(
                pre_define::COMPONENT_NAVIGATION,
                "xb_components/src/main/ets/components/Settings/Settings",
                "entry",
                true
            ),
            ", { moduleName: \"entry\", pagePath: \"xb_components/src/main/ets/components/Settings/Settings\", isUserCreateStack: true }"
        );
    }

    /// The SDK's external pair splits the same way `equalToHiddenNav` / `equalToHiddenNavDes`
    /// do: the navigation takes the flag, the destination keeps the two keys. Both predicates
    /// need the white list *and* a compatible version of 20 or more, so the test publishes both
    /// and clears them again.
    #[test]
    fn the_hidden_navigation_takes_the_stack_flag_and_its_destination_does_not() {
        pre_define::set_ext_white_list(vec![
            pre_define::HDS_NAVIGATION.to_string(),
            pre_define::HDS_NAV_DESTINATION.to_string(),
        ]);
        crate::build::ets::api_available::set_compatible_version("6.0.0(20)");
        assert_eq!(
            route_object(
                pre_define::HDS_NAVIGATION,
                "entry/src/main/ets/pages/Index",
                "entry",
                true
            ),
            ", { moduleName: \"entry\", pagePath: \"entry/src/main/ets/pages/Index\", isUserCreateStack: true }"
        );
        assert_eq!(
            route_object(
                pre_define::HDS_NAV_DESTINATION,
                "entry/src/main/ets/pages/Index",
                "entry",
                false
            ),
            ", { moduleName: \"entry\", pagePath: \"entry/src/main/ets/pages/Index\" }"
        );
        pre_define::set_ext_white_list(Vec::new());
        crate::build::ets::api_available::set_compatible_version("5.0.5(17)");
    }
}

#[cfg(test)]
mod child_component_tests {
    use super::{UiNode};
    use crate::build::compile::component_index::{Meta, Protocol};

    fn child(component: &str, create_args: &str) -> UiNode {
        UiNode {
            component: component.to_string(),
            line: 7,
            col: 9,
            create_args: Some(create_args.to_string()),
            has_block: false,
            attributes: Vec::new(),
            children: Vec::new(),
            comment: Vec::new(),
        }
    }


}

// ── the typed build-body reader (P4 batch 3; wired into the emitter in batch 4) ──────
//
// `parse` (`:294`) reads a `build()` body with `oxc`, and the text it is handed is the
// **masked and widened** one: `mask_builder_decorators_with_locals` blanks the declarations a
// TypeScript parser rejects, `preprocess` spells `struct` `class`, and
// `rewrite_builders_with_shifts` spells every declarative child `Column(...) { … }` as the
// trailing arrow callback `oxc` accepts. That last rewrite is not a detail of the text: the
// child construction is a rule of the typed grammar (`builder_statement`,
// `typescript.abnf:1314`), and the arrow callback exists only because nothing upstream of this
// file could say so.
//
// This reader says it. It walks the same body off the typed tree (`Item::statement_shape`,
// `BuilderStatement`), cuts every text field from the **source** (so no blanking and no
// widening is involved) and reports every position in source coordinates — which is also what
// `parse` reports once `column_shift` takes the widening back.
//
// Two of the three text rewrites that run on the body *before* `parse` are answered here as
// **operations on the tree**, not as edits to the body text (batch 3 measured both against the
// production path, batch 4 wired them in):
//
// * `wrap_raw_object_reads` → [`wrap_text`], applied to the text field that owns the read
//   (`create_args`, an attribute's arguments, a `Repeat` link, a statement kept as written);
// * `utils::prepare_build_body` + `bind_component_builders` → [`bind_statement`], applied to a
//   statement kept as written when the tree says the statement is `this.<builder>(…)`;
// * `rewrite_builders_with_shifts` needs no answer at all: the child block is a
//   `BuilderStatement`, so the reader never sees the widened spelling.
//
// `read_context` supplies what those two operations read: the members
// `ObservedObject.GetRawObject` wraps (`stateObjectCollection`) and the names a statement-level
// call binds (`builderLikeCollection`, plus the file's `@LocalBuilder` names).
#[cfg(feature = "syntax")]
#[allow(dead_code)] // `build_bodies` (the context-free read) is read by the gate only
pub(crate) mod typed_ui {
    use super::{
        comments_between, strip_trailing_line_comments, UiAttribute, UiBranch, UiItem, UiLoop,
        UiNode, UiRepeat, UiRepeatLink,
    };
    use crate::build::ets_compile::Builder;
    use crate::build::lex::Kind;
    use crate::build::stage::process_component_class::FileFacts;
    use crate::build::stage::utils::ComponentInfo;
    use crate::syntax::ast::{
        Argument, ArrowParts, BuilderAttribute, BuilderStatement, Expr, ExprTail, ExprTailKind,
        IfStatement, Item, ItemKind, Items, StatementShape, SyntaxTree,
    };
    use crate::syntax::query::decl::Declarations;
    use std::collections::{BTreeMap, BTreeSet};

    /// What one struct's body reading needs beyond the tree itself.
    pub(crate) struct ReadCtx {
        /// `stateObjectCollection` when this struct is emitted ([`super::object_state_members`]).
        pub(crate) objects: BTreeSet<String>,
        /// The builder table the emission reads, registered the way
        /// [`super::bind_component_builders`] registers it (`@Builder` functions, the struct's
        /// own `@Builder` methods, its `@BuilderParam` fields).
        pub(crate) builders: Vec<Builder>,
        /// The file's `@LocalBuilder` names (`storedFileInfo.builderLikeCollection`'s third set).
        pub(crate) locals: BTreeSet<String>,
    }

    /// The reading context for one struct.
    pub(crate) fn read_context(comp: &ComponentInfo, local: &FileFacts) -> ReadCtx {
        ReadCtx {
            objects: super::object_state_members(comp, local),
            builders: super::with_builder_params(comp.builders.clone(), comp),
            locals: local.names.clone(),
        }
    }

    /// One component's `build()` body, as the typed tree spells it.
    pub(crate) struct TypedBuild {
        /// The struct's declaration start in the source (decorators included), the same offset
        /// `ComponentInfo::declaration_offset` carries. The readers match a body to its struct by
        /// this position, not by name: `fixtures/struct-unnamed` declares a `struct` without one,
        /// and a name-keyed table cannot hold it.
        pub(crate) offset: usize,
        /// The struct's name (`""` for the anonymous `struct`).
        pub(crate) name: String,
        pub(crate) items: Vec<UiItem>,
        /// The body's own bytes, cut the way the component reader cuts
        /// `ComponentInfo::build_body` (braces and surrounding trivia off). The gate compares
        /// the two to count the bodies the masking pass moved.
        pub(crate) body_text: String,
        /// The builder table this reading was made under, empty for a context-free read.
        pub(crate) builders: Vec<Builder>,
    }

    /// Every top-level component's `build()` body in `source`, in declaration order, read
    /// **without** a struct's tables: no `GetRawObject` wrap and no builder binding.
    ///
    /// A file the grammar cannot read without recovery answers an empty list: the reader then
    /// stays on the masked text, the same way it already refuses such a file there.
    pub(crate) fn build_bodies(source: &str) -> Vec<TypedBuild> {
        build_bodies_inner(source, None)
    }

    /// The same read with each struct's context, i.e. the bodies `emit_initial_render` emits.
    pub(crate) fn build_bodies_with(
        source: &str,
        contexts: &BTreeMap<usize, ReadCtx>,
    ) -> Vec<TypedBuild> {
        build_bodies_inner(source, Some(contexts))
    }

    fn build_bodies_inner(
        source: &str,
        contexts: Option<&BTreeMap<usize, ReadCtx>>,
    ) -> Vec<TypedBuild> {
        let Ok(tree) = SyntaxTree::parse(source) else {
            return Vec::new();
        };
        if !tree.errors().is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for entry in Declarations::of(&tree).entries() {
            if entry.kind() != ItemKind::Component || entry.depth() != 0 {
                continue;
            }
            // A struct without a name still has a `build()` body (`fixtures/struct-unnamed`);
            // its declaration offset is what both readers identify it by.
            let offset = entry
                .decorators()
                .next()
                .map_or_else(|| entry.item().start(), |decorator| decorator.start());
            let name = entry.name().unwrap_or_default();
            let ctx = contexts.and_then(|map| map.get(&offset));
            for member in entry.members() {
                if member.name().as_deref() != Some("build") {
                    continue;
                }
                let Some(body) = member.block_body() else {
                    continue;
                };
                let (_, end) = body.span();
                let text = body.text();
                let inner = text
                    .trim()
                    .strip_prefix('{')
                    .and_then(|inner| inner.strip_suffix('}'))
                    .unwrap_or(text.trim())
                    .to_string();
                let build = TypedBuild {
                    offset,
                    name: name.to_string(),
                    items: read_items(body.items(), source, end, ctx),
                    body_text: inner,
                    builders: ctx.map(|ctx| ctx.builders.clone()).unwrap_or_default(),
                };
                // A struct may declare `build()` twice (`fixtures/ui-build-duplicate`,
                // `fixtures/ui-two-build-methods`); the reader that walks `oxc`'s class body
                // overwrites its `build_body` as it goes, so the **last** one is the body it
                // answers. Same rule here: the entry is replaced, not appended.
                match out
                    .iter_mut()
                    .find(|existing: &&mut TypedBuild| existing.offset == build.offset)
                {
                    Some(existing) => *existing = build,
                    None => out.push(build),
                }
            }
        }
        out
    }

    /// `ObservedObject.GetRawObject(…)` around a read of an object-typed member handed to a
    /// method call, applied to **one text field of the tree**.
    ///
    /// `wrap_raw_object_reads` runs the same scan over the whole body; here the scan is bounded
    /// by the field that owns the read, so no byte outside the node is touched. `whole` says the
    /// field's own bytes are a complete argument list of a call whose callee is a property
    /// access (`isPropertyAccessExpression(e.parent.expression)`): that call is not part of the
    /// field, so the scan is handed a synthetic callee. The closing paren sits on a new line so a
    /// trailing `//` comment in the field cannot swallow it.
    fn wrap_text(text: &str, whole: bool, ctx: Option<&ReadCtx>) -> String {
        let Some(ctx) = ctx else {
            return text.to_string();
        };
        if ctx.objects.is_empty() {
            return text.to_string();
        }
        if !whole {
            let mut edits = Vec::new();
            super::collect_raw_object_wraps(text, &ctx.objects, 0, &mut edits);
            return crate::build::ets_assemble::apply_replacements(text, &edits);
        }
        let prefix = "x.y(";
        let wrapped = format!("{prefix}{text}\n)");
        let mut edits = Vec::new();
        super::collect_raw_object_wraps(&wrapped, &ctx.objects, 0, &mut edits);
        // Every edit is an insertion (the wrap adds two `)`/`(` pairs and removes nothing), and
        // only the ones inside the field belong to it.
        let shifted: Vec<(usize, usize, String)> = edits
            .into_iter()
            .filter(|(start, end, _)| *start >= prefix.len() && *end <= prefix.len() + text.len())
            .map(|(start, end, replacement)| {
                (start - prefix.len(), end - prefix.len(), replacement)
            })
            .collect();
        crate::build::ets_assemble::apply_replacements(text, &shifted)
    }

    /// `this.<builder>(…)` written as a whole statement: the bound form the reference writes,
    /// `this.<builder>.bind(this)(…)`, with a lone object-literal argument carried as the
    /// reference's proxy call (`makeBuilderParameterProxy`).
    ///
    /// `bind_ui_builder_statements` decides this on the `oxc` statement walk. Here the decision
    /// is read off the statement's own bytes, because a statement kept as written is a
    /// `UiItem::Raw`: the whole text is `this . <name> ( … )` and `<name>` is in the scope
    /// `builderLikeCollection` names. The spec's `.bind(this)` insertion point is the callee's
    /// end (`call.callee.span().end`), which is the name token's end here.
    fn bind_statement(text: &str, ctx: Option<&ReadCtx>) -> String {
        let Some(ctx) = ctx else {
            return text.to_string();
        };
        let trimmed = text.trim_end();
        let tokens = crate::build::lex::tokenize(trimmed);
        if tokens.len() < 5 {
            return text.to_string();
        }
        let (this, dot, name, open) = (&tokens[0], &tokens[1], &tokens[2], &tokens[3]);
        if this.kind != Kind::Ident || this.text != "this" || !dot.is_punct('.') {
            return text.to_string();
        }
        if name.kind != Kind::Ident || !open.is_punct('(') {
            return text.to_string();
        }
        if !super::in_builder_scope(name.text, &ctx.builders) && !ctx.locals.contains(name.text) {
            return text.to_string();
        }
        let Some(close) = crate::build::lex::matching_delimiter(trimmed, open.start) else {
            return text.to_string();
        };
        // The statement is the call and nothing else: `this.<name>(…)` (a chain suffix, a second
        // statement or a terminator puts bytes after the `)`).
        if close + 1 != trimmed.len() {
            return text.to_string();
        }
        let inner = &trimmed[open.start + 1..close];
        let arguments =
            crate::build::stage::process_custom_component::builder_param_proxy(name.text, inner)
                .unwrap_or_else(|| inner.to_string());
        let mut out = String::with_capacity(text.len() + 12);
        out.push_str(&trimmed[..name.end]);
        out.push_str(".bind(this)");
        out.push('(');
        out.push_str(&arguments);
        out.push(')');
        out
    }

    /// One statement list, with the comments a last-standing `if` carries after it.
    fn read_items(items: Items, source: &str, end: usize, ctx: Option<&ReadCtx>) -> Vec<UiItem> {
        let statements: Vec<Item> = items.collect();
        let mut out: Vec<UiItem> = statements
            .iter()
            .map(|statement| read_statement(statement, source, ctx))
            .collect();
        if let (Some(last), Some(UiItem::If(branches))) = (statements.last(), out.last_mut()) {
            let tail = comments_between(source, last.span().1, end);
            if let Some(branch) = branches.last_mut() {
                branch.tail = tail;
            }
        }
        out
    }

    /// A `@Builder` method's block, read the way a `build()` body is read: with this struct's
    /// context, so a construction inside it resolves its arguments and its builder references
    /// exactly as the build body does.
    pub(crate) fn block_items(
        block: &crate::syntax::ast::BlockStatement,
        source: &str,
        ctx: &ReadCtx,
    ) -> Vec<UiItem> {
        read_items(block.items(), source, block.span().1, Some(ctx))
    }

    /// A body of statements read into UI items, the way a `build()` body is read from its file.
    ///
    /// The text is parsed as a program: a `build()` body and a `@Builder` method body are both
    /// statement lists. `start_line` is the one-based line the body's first line has in its
    /// file (1 when the body is handed in on its own); the reader reports every position in
    /// those coordinates, which is what a frame's `line`/`col` arguments carry.
    pub(crate) fn body_items(body: &str, start_line: usize) -> Option<Vec<UiItem>> {
        let prefix = "\n".repeat(start_line.saturating_sub(1));
        let source = format!("{prefix}{body}");
        let tree = SyntaxTree::parse(&source).ok()?;
        if !tree.errors().is_empty() {
            return None;
        }
        Some(read_items(tree.body(), &source, source.len(), None))
    }

    fn read_block(item: &Item, source: &str, ctx: Option<&ReadCtx>) -> Vec<UiItem> {
        match item.statement_shape() {
            Some(StatementShape::Block(block)) => {
                read_items(block.items(), source, block.span().1, ctx)
            }
            _ => vec![read_statement(item, source, ctx)],
        }
    }

    fn read_statement(item: &Item, source: &str, ctx: Option<&ReadCtx>) -> UiItem {
        match item.statement_shape() {
            Some(StatementShape::If(statement)) => read_if(&statement, item.start(), source, ctx),
            Some(StatementShape::Expression(statement)) => {
                let Some(expression) = statement.expression() else {
                    return UiItem::Raw(wrap_text(&item.text(), false, ctx));
                };
                let start = item.start();
                match read_expression(&expression, source, ctx) {
                    UiItem::Raw(text) => {
                        // The wrapped read comes first and the binding second, the order the
                        // production path runs them in: a `this.<builder>(this.member)` body has
                        // to read `this.<builder>.bind(this)(ObservedObject.GetRawObject(…))`,
                        // and the bound callee is not a property access the wrap would take.
                        let text = bind_statement(&text, ctx);
                        let comment = leading_comments(source, start);
                        if comment.is_empty() {
                            UiItem::Raw(text)
                        } else {
                            UiItem::Raw(format!("{}\n{text}", comment.join("\n")))
                        }
                    }
                    other => other,
                }
            }
            Some(StatementShape::Builder(statement)) => read_builder(&statement, item, source, ctx),
            _ => UiItem::Raw(wrap_text(&item.text(), false, ctx)),
        }
    }

    fn read_if(
        statement: &IfStatement,
        start: usize,
        source: &str,
        ctx: Option<&ReadCtx>,
    ) -> UiItem {
        let mut branches = Vec::new();
        read_if_branch(
            statement,
            leading_comments(source, start),
            source,
            ctx,
            &mut branches,
        );
        UiItem::If(branches)
    }

    fn read_if_branch(
        statement: &IfStatement,
        comment: Vec<String>,
        source: &str,
        ctx: Option<&ReadCtx>,
        branches: &mut Vec<UiBranch>,
    ) {
        let condition = statement
            .test()
            .map(|test| wrap_text(test.text().trim(), false, ctx));
        let body = statement
            .consequent()
            .map(|consequent| read_block(&consequent, source, ctx))
            .unwrap_or_default();
        branches.push(UiBranch {
            tail: Vec::new(),
            keyword_trailing: Vec::new(),
            comment,
            condition,
            body,
        });
        let Some(alternate) = statement.alternate() else {
            return;
        };
        // `else if (…)`: the alternate is the nested `if` statement itself.
        if let Some(StatementShape::If(nested)) = alternate.statement_shape() {
            let comment = super::else_branch_comments(source, alternate.start());
            read_if_branch(&nested, comment, source, ctx, branches);
            return;
        }
        let start = alternate.start();
        branches.push(UiBranch {
            tail: Vec::new(),
            keyword_trailing: super::else_keyword_trailing_comment(source, start),
            comment: super::else_branch_comments(source, start),
            condition: None,
            body: read_block(&alternate, source, ctx),
        });
    }

    fn read_builder(
        statement: &BuilderStatement,
        item: &Item,
        source: &str,
        ctx: Option<&ReadCtx>,
    ) -> UiItem {
        let Some(component) = statement.name() else {
            return UiItem::Raw(wrap_text(&item.text(), false, ctx));
        };
        let (start, _) = statement.span();
        let (line, col) = line_column_of(source, start);
        let attributes = statement
            .attributes()
            .iter()
            .map(|attribute| UiAttribute {
                name: attribute.name().to_string(),
                args: attribute_arguments(source, attribute, ctx),
            })
            .collect();
        let create_args =
            create_arguments_of_expressions(&statement.arguments(), component.contains('.'), ctx);
        let (has_block, children) = match statement.block() {
            Some(block) => (
                true,
                read_items(block.statements(), source, block.span().1, ctx),
            ),
            None => (false, Vec::new()),
        };
        UiItem::Node(UiNode {
            component,
            line,
            col,
            create_args,
            has_block,
            attributes,
            children,
            comment: leading_comments(source, start),
        })
    }

    /// One expression statement: a `Repeat` chain, a loop, a construction without a block, or
    /// text kept as written.
    fn read_expression(expression: &Expr, source: &str, ctx: Option<&ReadCtx>) -> UiItem {
        if let Some(repeat_) = read_repeat(expression, source, ctx) {
            return UiItem::Repeat(repeat_);
        }
        let Some(chain) = component_chain(expression, ctx) else {
            return UiItem::Raw(wrap_text(&expression.text(), false, ctx));
        };
        match chain.component.as_str() {
            "ForEach" => read_loop(chain, false, source, ctx),
            "LazyForEach" => read_loop(chain, true, source, ctx),
            _ => {
                let (line, col) = line_column_of(source, chain.start);
                // A construction written **without** a block is an expression statement, so
                // the block-shaped answer of the masked text (a trailing arrow) is read here
                // off the expression's own last argument.
                let generator = chain.arguments.last().and_then(arrow_of);
                let has_block = generator
                    .as_ref()
                    .is_some_and(|parts| body_block(parts).is_some());
                let children = match &generator {
                    Some(parts) => arrow_items(parts, source, ctx),
                    None => Vec::new(),
                };
                UiItem::Node(UiNode {
                    component: chain.component,
                    line,
                    col,
                    create_args: create_arguments(&chain.arguments, false, ctx),
                    has_block,
                    attributes: chain.attributes,
                    children,
                    comment: leading_comments(source, chain.start),
                })
            }
        }
    }

    /// A call chain, read the way `component_chain` reads the `oxc` one: outward-in from the
    /// last call, each `.name(args)` link an attribute, the innermost callee the component.
    pub(super) struct Chain {
        pub(super) component: String,
        /// The root call's own arguments, in source order.
        pub(super) arguments: Vec<Argument>,
        attributes: Vec<UiAttribute>,
        /// Each attribute link's argument expressions, parallel to `attributes`.
        pub(super) attribute_arguments: Vec<Vec<Argument>>,
        /// Byte offset of the head — the position the reference reports for the construction.
        pub(super) start: usize,
        /// Byte offset just past the root call's `)`, for the one answer that reports a call's
        /// own text.
        end: usize,
    }

    pub(super) fn component_chain(expression: &Expr, ctx: Option<&ReadCtx>) -> Option<Chain> {
        let tails = expression.tails();
        let start = expression.start();
        let head = expression.identifier();
        let mut attributes: Vec<UiAttribute> = Vec::new();
        let mut attribute_arguments: Vec<Vec<Argument>> = Vec::new();
        let mut index = tails.len();
        loop {
            if index == 0 {
                return None;
            }
            // `.name(args)`: a member call. Its own argument list belongs to the attribute
            // unless it turns out to be the root call.
            if index >= 2 && tails[index - 2].kind() == ExprTailKind::Member {
                let call = &tails[index - 1];
                if call.kind() != ExprTailKind::Call {
                    return None;
                }
                let property = tails[index - 2].member_name()?;
                if attributes.is_empty() && index == 2 {
                    // `Names.Card({ … })`: a child reached through a namespace import. The
                    // qualified name is the component and the call is the construction
                    // (`fixtures/_namespace-import-child`).
                    return Some(Chain {
                        component: format!("{}.{}", head?, property),
                        arguments: call.arguments(),
                        attributes,
                        attribute_arguments,
                        start,
                        end: call_end(call, expression),
                    });
                }
                attributes.push(UiAttribute {
                    name: property,
                    args: arguments_text(call, ctx),
                });
                attribute_arguments.push(call.arguments());
                index -= 2;
                continue;
            }
            if index == 1 {
                let call = &tails[0];
                if call.kind() != ExprTailKind::Call {
                    return None;
                }
                attributes.reverse();
                attribute_arguments.reverse();
                return Some(Chain {
                    component: head?,
                    arguments: call.arguments(),
                    attributes,
                    attribute_arguments,
                    start,
                    end: call_end(call, expression),
                });
            }
            return None;
        }
    }

    /// A `.gesture(…)` argument, read as the construction chain it holds.
    ///
    /// `emit_gesture` writes the chain as the gesture context's frames: the component's own
    /// creation, its attribute writes and, for a `GestureGroup`, each child construction (a
    /// child is one of the group's arguments). The reference walks the same nodes
    /// (`processGestureType`), so the reading is `component_chain`'s.
    pub(super) struct GestureChain {
        pub(super) component: String,
        /// Each argument of the root call: its written text and, when it is a construction
        /// itself, the chain it holds (`GestureGroup(GestureMode.Parallel, TapGesture()…)`).
        pub(super) arguments: Vec<(String, Option<GestureChain>)>,
        pub(super) attributes: Vec<UiAttribute>,
        /// The root call's arguments as one text ([`create_arguments`]).
        pub(super) create_arguments: String,
    }

    /// The chain a `.gesture(…)` call's argument holds, or `None` when it is not a construction.
    pub(super) fn gesture_chain(text: &str) -> Option<GestureChain> {
        let source = format!("{text};");
        let tree = SyntaxTree::parse(&source).ok()?;
        if !tree.errors().is_empty() {
            return None;
        }
        let item = tree.items().next()?;
        let StatementShape::Expression(statement) = item.statement_shape()? else {
            return None;
        };
        gesture_chain_of(&statement.expression()?)
    }

    fn gesture_chain_of(expression: &Expr) -> Option<GestureChain> {
        let chain = component_chain(expression, None)?;
        let create_arguments = create_arguments(&chain.arguments, false, None).unwrap_or_default();
        let mut arguments = Vec::with_capacity(chain.arguments.len());
        for argument in &chain.arguments {
            let Argument::Expression(expression) = argument else {
                return None;
            };
            arguments.push((argument_text(argument), gesture_chain_of(expression)));
        }
        Some(GestureChain {
            component: chain.component,
            arguments,
            attributes: chain.attributes,
            create_arguments,
        })
    }

    fn call_end(call: &ExprTail, expression: &Expr) -> usize {
        call.call_arguments_node()
            .map(|node| usize::from(node.text_range().end()))
            .unwrap_or_else(|| expression.span().1)
    }

    fn arguments_text(call: &ExprTail, ctx: Option<&ReadCtx>) -> String {
        let text = call
            .arguments()
            .iter()
            .map(argument_text)
            .collect::<Vec<_>>()
            .join(", ");
        wrap_text(&text, true, ctx)
    }

    fn argument_text(argument: &Argument) -> String {
        match argument {
            Argument::Expression(expression) => expression.text().trim().to_string(),
            Argument::Spread(spread) => spread.text().trim().to_string(),
        }
    }

    /// The `create(…)` arguments of a construction written **with** a block
    /// (`BuilderStatement::arguments` answers expressions: a spread is not one).
    fn create_arguments_of_expressions(
        arguments: &[Expr],
        qualified: bool,
        ctx: Option<&ReadCtx>,
    ) -> Option<String> {
        let mut parts = Vec::new();
        for (index, argument) in arguments.iter().enumerate() {
            let is_last = index + 1 == arguments.len();
            if is_last && arrow_of_expression(argument).is_some() {
                continue;
            }
            parts.push(strip_trailing_line_comments(argument.text().trim()));
        }
        if parts.is_empty() {
            None
        } else {
            Some(wrap_text(&parts.join(", "), qualified, ctx))
        }
    }

    /// The `create(…)` arguments of a call chain: every argument but a trailing callback.
    fn create_arguments(
        arguments: &[Argument],
        qualified: bool,
        ctx: Option<&ReadCtx>,
    ) -> Option<String> {
        let mut parts = Vec::new();
        for (index, argument) in arguments.iter().enumerate() {
            let is_last = index + 1 == arguments.len();
            if is_last && arrow_of(argument).is_some() {
                continue;
            }
            parts.push(strip_trailing_line_comments(&argument_text(argument)));
        }
        if parts.is_empty() {
            None
        } else {
            Some(wrap_text(&parts.join(", "), qualified, ctx))
        }
    }

    fn arrow_of(argument: &Argument) -> Option<ArrowParts> {
        match argument {
            Argument::Expression(expression) => arrow_of_expression(expression),
            Argument::Spread(_) => None,
        }
    }

    /// A function expression's arrow parts: `f(x => …)` and `x => …` both answer, through the
    /// restored tree's leaf (the facade keeps the arrow as a rule, not a chain suffix).
    fn arrow_of_expression(expression: &Expr) -> Option<ArrowParts> {
        expression.tree().atom().and_then(|atom| atom.arrow_parts())
    }

    fn body_block(parts: &ArrowParts) -> Option<()> {
        parts.body().and_then(|body| body.block().map(|_| ()))
    }

    fn arrow_items(parts: &ArrowParts, source: &str, ctx: Option<&ReadCtx>) -> Vec<UiItem> {
        let Some(body) = parts.body() else {
            return Vec::new();
        };
        let Some(block) = body.block() else {
            return Vec::new();
        };
        read_items(block.items(), source, block.span().1, ctx)
    }

    fn arrow_params_text(parts: &ArrowParts, source: &str) -> String {
        let params = parts.params();
        let (Some(first), Some(last)) = (params.first(), params.last()) else {
            return String::new();
        };
        source
            .get(first.span().0..last.span().1)
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    /// `ForEach` / `LazyForEach`: source array, item generator, optional key generator.
    fn read_loop(chain: Chain, lazy: bool, source: &str, ctx: Option<&ReadCtx>) -> UiItem {
        let source_text = chain
            .arguments
            .first()
            .map(|argument| wrap_text(&argument_text(argument), false, ctx))
            .unwrap_or_default();
        let generator = chain.arguments.iter().find_map(arrow_of);
        let Some(generator) = generator else {
            return UiItem::Raw(wrap_text(
                source
                    .get(chain.start..chain.end)
                    .unwrap_or_default()
                    .trim(),
                false,
                ctx,
            ));
        };
        let params = generator.params();
        let item = params
            .first()
            .map(|param| {
                param
                    .name()
                    .unwrap_or_else(|| param.text().trim().to_string())
            })
            .unwrap_or_else(|| "_item".to_string());
        let item_uses_index = params.len() > 1;
        let index_parameter = params.get(1).map(|param| param.text().trim().to_string());
        let key = chain.arguments.get(2).map(|argument| {
            let uses_index = arrow_of(argument).is_some_and(|parts| parts.params().len() > 1);
            (wrap_text(&argument_text(argument), false, ctx), uses_index)
        });
        let body = arrow_items(&generator, source, ctx);
        let loop_ = UiLoop {
            comment: leading_comments(source, chain.start),
            source: source_text,
            item,
            key,
            item_uses_index,
            attributes: chain.attributes,
            index_parameter,
            body,
        };
        if lazy {
            UiItem::LazyForEach(loop_)
        } else {
            UiItem::ForEach(loop_)
        }
    }

    /// `Repeat<T>(source).each(…)`: the head call gains `this`, and `.each` / `.template` have
    /// their callback body read as a build body.
    fn read_repeat(expression: &Expr, source: &str, ctx: Option<&ReadCtx>) -> Option<UiRepeat> {
        if expression.identifier().as_deref() != Some("Repeat") {
            return None;
        }
        let tails = expression.tails();
        if tails.first().map(ExprTail::kind) != Some(ExprTailKind::Call) {
            return None;
        }
        let mut links: Vec<(String, Vec<Argument>)> = Vec::new();
        let mut index = 1usize;
        while index < tails.len() {
            if tails[index].kind() != ExprTailKind::Member {
                return None;
            }
            let name = tails[index].member_name()?;
            let call = tails.get(index + 1)?;
            if call.kind() != ExprTailKind::Call {
                return None;
            }
            links.push((name, call.arguments()));
            index += 2;
        }
        let head_arguments = tails[0].arguments();
        let head_end = head_arguments
            .first()
            .map(|argument| match argument {
                Argument::Expression(expression) => expression.start(),
                Argument::Spread(spread) => spread.span().0,
            })
            .unwrap_or_else(|| call_end(&tails[0], expression));
        let head = source
            .get(expression.start()..head_end)
            .unwrap_or_default()
            .trim()
            .to_string();
        let call = match head_arguments.last() {
            Some(last) => format!(
                "{head}{}, this)",
                wrap_text(&argument_text(last), false, ctx)
            ),
            None => format!("{head}this)"),
        };
        let mut out_links = Vec::new();
        for (name, arguments) in links {
            let generator = if name == "each" || name == "template" {
                match arguments.last().and_then(arrow_of) {
                    Some(parts) if body_block(&parts).is_some() => {
                        let params = arrow_params_text(&parts, source);
                        let body = arrow_items(&parts, source, ctx);
                        Some((params, body))
                    }
                    _ => None,
                }
            } else {
                None
            };
            let args = if generator.is_some() {
                None
            } else {
                let text = arguments
                    .iter()
                    .map(argument_text)
                    .collect::<Vec<_>>()
                    .join(", ");
                (!text.trim().is_empty()).then(|| wrap_text(&text, true, ctx))
            };
            out_links.push(UiRepeatLink {
                name,
                generator,
                args,
            });
        }
        Some(UiRepeat {
            call,
            links: out_links,
        })
    }

    /// One attribute link's argument list, split the way `call_arguments` splits a call's.
    ///
    /// The link is written `.name(…)`, a call whose callee is a property access, so the field's
    /// own bytes are an argument list of such a call and the wrap is told `whole`.
    fn attribute_arguments(
        source: &str,
        attribute: &BuilderAttribute,
        ctx: Option<&ReadCtx>,
    ) -> String {
        let (start, end) = attribute.span();
        let Some(text) = source.get(start..end) else {
            return String::new();
        };
        let Some(offset) = text.find('(') else {
            return String::new();
        };
        let open = start + offset;
        let Some(close) = crate::build::lex::matching_delimiter(source, open) else {
            return String::new();
        };
        let joined = crate::build::lex::split_top_level_commas(&source[open + 1..close])
            .into_iter()
            .map(|argument| argument.trim().to_string())
            .filter(|argument| !argument.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        wrap_text(&joined, true, ctx)
    }

    fn leading_comments(source: &str, offset: usize) -> Vec<String> {
        crate::build::ets::comments::leading_comments_before(source, offset)
    }

    /// One-based line and column in the **source**, with no shift to take back: nothing was
    /// inserted before the offset.
    pub(super) fn line_column_of(source: &str, offset: usize) -> (usize, usize) {
        let position = crate::build::compile::ets_source_map::line_column(source, offset);
        (position.line, position.column)
    }
}
