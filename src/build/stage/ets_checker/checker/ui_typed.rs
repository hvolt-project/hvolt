//! C11 — the main entry's UI rules on the typed tree (`--features syntax`).
//!
//! Five helpers in `ets_checker.rs` used to answer from an `oxc` parse of the rewritten
//! [`UiView`] text: the child-count and `$name` rules, the five `log_message_collection`
//! validators, the `@Builder` arity and type rules, the spread / `@ObjectLink` /
//! `CustomDialogController` rules, and the `@Extend` group's builder half. Under this feature
//! they read one [`UiFile`] instead — the typed tree's own reading, so no callback text is
//! inserted, every offset is already a source offset, and nothing here needs a `UiView`.
//!
//! ## The two readings
//!
//! * **Declarations** come from [`SyntaxTree::items`]: each class-like declaration answers its
//!   decorators (`Item::decorators`), its fields and methods (`Item::members`), its heritage
//!   (`Item::super_class` / `Item::implements`) and its `build` block (`Member::block_body`),
//!   whose component tree is [`ui_tree`](super::ui_tree)'s.
//! * **Sites** come from the C0 walker ([`walk`]): every `EXPRESSION` event is read for calls
//!   (callee shape and arguments) and for `new` constructions, which is the same site set the
//!   `oxc` visitor enumerated over the whole `UiView` program — the view kept every body, so the
//!   typed reading must too. The walk is **not** mask-aware here: the mask mirrors what `oxc`
//!   saw of `parser_view`, and the UI rules were never judged on that view.
//!
//! Every message string and anchor is copied from the `oxc` arm it replaces
//! (`helpers/misc/{arkui_ast,other,decl_check}.rs`); the readings differ, the judgements do not.

use std::collections::{HashMap, HashSet};

use super::super::*;
use super::ui_tree::{argument_facts, nodes_of_block, ArgFacts, EntryFacts, UiNode};
use crate::syntax::ast::{
    AtomKind, ClassElementKind, ExprTree, Item, ItemKind, SuffixOp, SyntaxTree, Ty, TyForm,
};
use crate::syntax::query::walk::{walk, WalkClass, WalkNode, WalkStack, WalkVisitor};

/// One class-like declaration's UI facts.
#[derive(Default)]
struct UiStruct {
    /// Attached decorator names (`Component`, `ComponentV2`, `Reusable`, …).
    decorators: HashSet<String>,
    /// `@Computed` getters of the class.
    computed_getters: HashSet<String>,
    /// The reference's `getParentComponentType` answer: 0 = `@Component`, 1 = `@ComponentV2`,
    /// 2 = `@Component` + `@Reusable`, 3 = `@ComponentV2` + `@ReusableV2`.
    parent_type: Option<u8>,
    /// `static` properties without decorators (the reference's `regularStaticCollection`).
    statics: HashSet<String>,
    /// Field name → the primitive the field's annotation spells.
    field_types: HashMap<String, String>,
    /// The `build()` body's component tree, when the class declares one.
    build: Option<(usize, usize, Vec<UiNode>)>,
}

/// Every reading the five helpers take, collected once per file.
#[derive(Default)]
pub(crate) struct UiFile {
    structs: HashMap<String, UiStruct>,
    /// Struct name → field name → the primitive its annotation spells.
    pub(crate) field_types: HashMap<String, HashMap<String, String>>,
    /// Structs with an `extends` / `implements` clause (10905212's subjects).
    pub(crate) heritage: HashSet<String>,
    /// Free functions of the file that declare a rest parameter.
    pub(crate) rest_functions: HashSet<String>,
    /// Struct name → its undecorated `static` property names.
    pub(crate) statics: HashMap<String, HashSet<String>>,
    /// `(class, field, decorator)` for `@ObjectLink` / `@Link` fields.
    pub(crate) links: HashSet<(String, String, String)>,
    /// `(class, field)` for fields without a state-management decorator.
    pub(crate) regular: HashSet<(String, String)>,
    calls: Vec<CallFacts>,
    objects: Vec<ObjectFacts>,
    news: Vec<NewFacts>,
    /// The second argument of every `.template(…)` call: the `Repeat` template body.
    templates: Vec<(usize, usize)>,
}

struct CallFacts {
    /// The callee chain's first byte — the reference's `callee.getStart()`.
    start: usize,
    /// The member name's first byte, for `this.<name>(…)` anchors.
    member_anchor: usize,
    /// `Some((name, bare))`: a bare identifier call (`bare`) or a `this.<name>` call (`!bare`).
    callee: Option<(String, bool)>,
    args: Vec<ArgFacts>,
    /// The class-like declaration the call sits in, by name.
    class: Option<String>,
    /// The call sits inside that class's `build()` body.
    in_build: bool,
}

struct ObjectFacts {
    entries: Vec<EntryFacts>,
}

struct NewFacts {
    callee: Option<String>,
    /// `(key, key start, the value's spelled head)` per `key: value` entry.
    entries: Vec<(Option<String>, Option<usize>, String)>,
}

/// Read the whole file. `None` = the typed tree did not answer (parse failure or a non-empty
/// recovery list), which the caller must not read as "no violation".
pub(crate) fn collect(source: &str) -> Option<UiFile> {
    let tree = SyntaxTree::parse(source).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    let mut file = UiFile::default();
    let mut items: Vec<Item> = Vec::new();
    top_items(tree.items(), &mut items);
    for item in &items {
        file.declaration(source, item);
        file.rest_function(item);
    }
    let ranges: HashMap<String, (usize, usize)> = file
        .structs
        .iter()
        .filter_map(|(name, facts)| {
            facts
                .build
                .as_ref()
                .map(|build| (name.clone(), (build.0, build.1)))
        })
        .collect();
    let mut collector = Collector {
        source,
        file,
        ranges,
    };
    walk(&tree, &mut collector);
    Some(collector.file)
}

/// The top-level items, `export` wrappers unwrapped, namespaces opened.
fn top_items(items: crate::syntax::ast::Items, out: &mut Vec<Item>) {
    for item in items {
        let item = item.declaration().unwrap_or(item);
        match item.kind() {
            ItemKind::Class | ItemKind::Component | ItemKind::Struct => out.push(item),
            // C14: the free functions are here for `rest_function` only (`declaration()` answers
            // nothing for them). Without them `rest_functions` was empty for every file and
            // `spread_arguments` dropped `spread_argument_violations`' only case
            // (`withArgs(...numbers)`, measured on `fixtures/type-spread-argument`).
            ItemKind::Function | ItemKind::ArktsFunction => out.push(item),
            ItemKind::Namespace => top_items(item.block_items(), out),
            _ => {}
        }
    }
}

fn is_class_like(item: &Item) -> bool {
    matches!(
        item.kind(),
        ItemKind::Class | ItemKind::Component | ItemKind::Struct
    )
}

impl UiFile {
    /// One class-like declaration's facts.
    fn declaration(&mut self, source: &str, item: &Item) {
        if !is_class_like(item) {
            return;
        }
        let Some(name) = item.name() else {
            return;
        };
        let mut facts = UiStruct::default();
        for decorator in item.decorators() {
            if let Some(decorator) = decorator.name() {
                facts.decorators.insert(decorator);
            }
        }
        facts.parent_type = parent_type(&facts.decorators);
        let is_struct = matches!(item.kind(), ItemKind::Component | ItemKind::Struct);
        let heritage = item.super_class().is_some() || !item.implements().is_empty();
        for member in item.members() {
            match member.class_element_kind() {
                ClassElementKind::Getter => {
                    let computed = member
                        .decorators()
                        .any(|decorator| decorator.name().as_deref() == Some("Computed"));
                    if computed {
                        if let Some(getter) = member.name() {
                            facts.computed_getters.insert(getter);
                        }
                    }
                }
                ClassElementKind::Field => {
                    let Some(field) = member.name() else {
                        continue;
                    };
                    let decorators: Vec<String> =
                        member.decorators().filter_map(|item| item.name()).collect();
                    if member.is_static() && decorators.is_empty() {
                        facts.statics.insert(field.clone());
                    }
                    let link = decorators
                        .iter()
                        .find(|decorator| matches!(decorator.as_str(), "ObjectLink" | "Link"))
                        .cloned();
                    if let Some(decorator) = link {
                        self.links.insert((name.clone(), field.clone(), decorator));
                    } else if !decorators
                        .iter()
                        .any(|decorator| is_state_decorator(decorator))
                    {
                        self.regular.insert((name.clone(), field.clone()));
                    }
                    if is_struct {
                        if let Some(annotation) = member.type_annotation() {
                            if let Some(spelling) = primitive_spelling(&annotation) {
                                facts
                                    .field_types
                                    .insert(field.clone(), spelling.to_string());
                            }
                        }
                    }
                }
                ClassElementKind::Method => {
                    if member.name().as_deref() != Some("build") {
                        continue;
                    }
                    let Some(block) = member.block_body() else {
                        continue;
                    };
                    let nodes = nodes_of_block(source, &block);
                    facts.build = Some((block.span().0, block.span().1, nodes));
                }
                _ => {}
            }
        }
        if is_struct {
            if !facts.statics.is_empty() {
                self.statics.insert(name.clone(), facts.statics.clone());
            }
            if !facts.field_types.is_empty() {
                self.field_types
                    .insert(name.clone(), facts.field_types.clone());
            }
            if heritage {
                self.heritage.insert(name.clone());
            }
        }
        self.structs.insert(name, facts);
    }

    /// Free functions with a rest parameter.
    fn rest_function(&mut self, item: &Item) {
        if !matches!(item.kind(), ItemKind::Function | ItemKind::ArktsFunction) {
            return;
        }
        if !item.parameters().any(|parameter| parameter.is_rest()) {
            return;
        }
        if let Some(name) = item.name() {
            self.rest_functions.insert(name);
        }
    }

    /// Every component construction in every `build()` body, at any depth.
    fn build_nodes(&self) -> impl Iterator<Item = (&UiStruct, &UiNode)> {
        self.structs
            .values()
            .filter_map(|facts| facts.build.as_ref().map(|build| (facts, &build.2)))
            .flat_map(|(facts, nodes)| flatten(nodes).into_iter().map(move |node| (facts, node)))
    }
}

fn flatten(nodes: &[UiNode]) -> Vec<&UiNode> {
    let mut out = Vec::new();
    fn walk_nodes<'a>(nodes: &'a [UiNode], out: &mut Vec<&'a UiNode>) {
        for node in nodes {
            out.push(node);
            walk_nodes(&node.children, out);
        }
    }
    walk_nodes(nodes, &mut out);
    out
}

fn parent_type(decorators: &HashSet<String>) -> Option<u8> {
    if decorators.contains("Component") && decorators.contains("Reusable") {
        Some(2)
    } else if decorators.contains("Component") && !decorators.contains("Reusable") {
        Some(0)
    } else if decorators.contains("ComponentV2") && decorators.contains("ReusableV2") {
        Some(3)
    } else if decorators.contains("ComponentV2") && !decorators.contains("ReusableV2") {
        Some(1)
    } else {
        None
    }
}

fn is_state_decorator(decorator: &str) -> bool {
    matches!(
        decorator,
        "State"
            | "Link"
            | "Prop"
            | "Provide"
            | "Consume"
            | "ObjectLink"
            | "StorageLink"
            | "StorageProp"
            | "Local"
            | "Param"
            | "Event"
            | "Monitor"
            | "Computed"
            | "Trace"
    )
}

/// The primitive a written annotation spells, when it is one.
fn primitive_spelling(ty: &Ty) -> Option<&'static str> {
    if ty.form() != TyForm::Predefined || !ty.tails().is_empty() {
        return None;
    }
    match ty.name().as_deref() {
        Some("number") => Some("number"),
        Some("string") => Some("string"),
        Some("boolean") => Some("boolean"),
        _ => None,
    }
}

/// The site pass: one `EXPRESSION` event is one written chain, so each call appears exactly once
/// (a call nested in an argument is its own event) — the same enumeration the `oxc` visitor made.
struct Collector<'a> {
    source: &'a str,
    file: UiFile,
    ranges: HashMap<String, (usize, usize)>,
}

impl WalkVisitor for Collector<'_> {
    fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        if node.class() != WalkClass::Expression {
            return;
        }
        let Some(expression) = node.expr() else {
            return;
        };
        let tree = expression.tree();
        let start = tree.span().0;
        let class = stack
            .enclosing_class()
            .and_then(|frame| frame.node().item())
            .filter(is_class_like)
            .and_then(|item| item.name());
        let in_build = class
            .as_ref()
            .and_then(|name| self.ranges.get(name))
            .is_some_and(|range| start >= range.0 && start < range.1);
        if let Some(entries) = super::ui_tree::object_entries_of(&tree) {
            self.file.objects.push(ObjectFacts { entries });
        }
        if let Some(atom) = tree.atom() {
            if atom.kind() == Some(AtomKind::New) {
                self.new_expression(&atom, self.source);
            }
        }
        for suffix in tree.suffixes() {
            if suffix.operator() != SuffixOp::Call {
                continue;
            }
            let base = suffix.base();
            let (callee, member, member_anchor, start) = callee_of(base, self.source);
            let args: Vec<ArgFacts> = suffix.arguments().iter().map(argument_facts).collect();
            if member.as_deref() == Some("template") && args.len() >= 2 {
                let second = &args[1];
                self.file.templates.push((second.start, second.end));
            }
            self.file.calls.push(CallFacts {
                start,
                member_anchor,
                callee,
                args,
                class: class.clone(),
                in_build,
            });
        }
    }
}

impl Collector<'_> {
    fn new_expression(&mut self, atom: &crate::syntax::ast::Atom, source: &str) {
        let Some(parts) = atom.new_parts() else {
            return;
        };
        let callee = parts
            .callee_chain()
            .and_then(|chain| chain.atom())
            .and_then(|atom| atom.identifier());
        let mut entries = Vec::new();
        if let Some(first) = parts.arguments().first() {
            if let Some(object) = argument_object(first) {
                for entry in object {
                    if entry.shorthand || entry.method || entry.spread {
                        continue;
                    }
                    let spelled = entry
                        .value
                        .as_ref()
                        .and_then(|value| source.get(value.start..value.end))
                        .map(|text| text.trim().to_string())
                        .unwrap_or_default();
                    let spelled = spelled.split('(').next().unwrap_or("").trim().to_string();
                    entries.push((entry.key, entry.key_start, spelled));
                }
            }
        }
        self.file.news.push(NewFacts { callee, entries });
    }
}

/// The callee of one call step: `(simple callee, member name, member anchor, chain start)`.
///
/// "Simple" is the two shapes the rules judge by name: a bare identifier (`f(…)`) and
/// `this.<name>(…)`. Any other receiver (`a.b(…)`) still answers its member name, so
/// `.template(…)` is reachable, but no rule keys a name on it.
fn callee_of(
    base: &ExprTree,
    source: &str,
) -> (Option<(String, bool)>, Option<String>, usize, usize) {
    let start = base.span().0;
    match base {
        ExprTree::Atom(_) => {
            let callee = base
                .atom()
                .and_then(|atom| atom.identifier())
                .map(|name| (name, true));
            (callee, None, start, start)
        }
        ExprTree::Suffix(suffix) if suffix.operator() == SuffixOp::Member => {
            let Some(name) = suffix.member_name() else {
                return (None, None, start, start);
            };
            let anchor = member_anchor(source, suffix.base().span().1, &name);
            let callee = match suffix.base().atom() {
                Some(atom) if atom.kind() == Some(AtomKind::This) => Some((name.clone(), false)),
                _ => None,
            };
            (callee, Some(name), anchor, start)
        }
        _ => (None, None, start, start),
    }
}

/// The member name's first byte: the `.` follows the receiver, so the name is the first thing
/// after the receiver's end (whitespace aside).
fn member_anchor(source: &str, from: usize, name: &str) -> usize {
    source
        .get(from..)
        .and_then(|text| text.find(name))
        .map(|found| from + found)
        .unwrap_or(from.saturating_add(1))
}

fn argument_object(argument: &crate::syntax::ast::Argument) -> Option<Vec<EntryFacts>> {
    match argument {
        crate::syntax::ast::Argument::Expression(expression) => {
            super::ui_tree::object_entries_of(&expression.tree())
        }
        crate::syntax::ast::Argument::Spread(_) => None,
    }
}

// ------------------------------------------------------------------ rules

/// `10905220` / `10905221` / `10905222` / `10905223`: an atomic component with a child, or a
/// single-child component with two.
pub(crate) fn child_count(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    for node in ui.build_nodes().map(|(_, node)| node) {
        let kind = if node.name == "Toggle" {
            toggle_kind(&node.args)
        } else {
            None
        };
        let atomic = ATOMIC_COMPONENTS.contains(&node.name.as_str())
            || matches!(kind.as_deref(), Some("Switch") | Some("Checkbox"));
        let single = SINGLE_CHILD_COMPONENTS.contains(&node.name.as_str())
            || matches!(kind.as_deref(), Some("Button"));
        if !atomic && !single {
            continue;
        }
        let children = node.children.iter().filter(|child| child.direct).count();
        let name = node.name.as_str();
        if atomic && children > 0 {
            let (code, message) = match kind.as_deref() {
                Some(kind) => (
                    "10905223",
                    format!(
                        "When the component '{name}' set 'type' as '{kind}', it can't have any child."
                    ),
                ),
                None => ("10905222", format!("The component '{name}' can't have any child.")),
            };
            found.push((node.start, code, message));
        } else if single && children > 1 {
            let (code, message) = match kind.as_deref() {
                Some(kind) => (
                    "10905221",
                    format!(
                        "When the component '{name}' set 'type' as '{kind}', it can only have a single child component."
                    ),
                ),
                None => (
                    "10905220",
                    format!("The '{name}' component can have only one child component."),
                ),
            };
            found.push((node.start, code, message));
        }
    }
    for (offset, code, message) in found {
        checker.push("ERROR", code, offset, message);
    }
}

/// `Toggle({ type: ToggleType.X })` → `X`.
fn toggle_kind(args: &[ArgFacts]) -> Option<String> {
    let entries = args.first()?.object.as_ref()?;
    for entry in entries {
        let Some(value) = &entry.value else {
            continue;
        };
        let Some(chain) = &value.chain else {
            continue;
        };
        if chain.len() == 2 && chain[0] == "ToggleType" {
            return Some(chain[1].clone());
        }
    }
    None
}

/// `10505001` + `10905314`: a `$name` child argument that names nothing declared.
pub(crate) fn dollar_reference(
    checker: &mut Checker<'_>,
    source: &str,
    masked_source: &str,
    ui: &UiFile,
) {
    if !masked_source.contains('$') {
        return;
    }
    let masked = mask_literals(source);
    let mut found: Vec<(usize, String)> = Vec::new();
    for object in &ui.objects {
        for entry in &object.entries {
            if entry.shorthand {
                continue;
            }
            let Some(value) = &entry.value else {
                continue;
            };
            let Some(identifier) = &value.identifier else {
                continue;
            };
            let Some(bare) = identifier.strip_prefix('$') else {
                continue;
            };
            if bare.is_empty() {
                continue;
            }
            let declared = masked.match_indices(bare).any(|(at, _)| {
                let before = masked[..at].chars().next_back();
                let after = masked[at + bare.len()..].chars().next();
                let left_ok = before.is_none_or(|character| {
                    !(character.is_alphanumeric() || character == '_' || character == '$')
                });
                let right_ok = after
                    .is_none_or(|character| !(character.is_alphanumeric() || character == '_'));
                left_ok && right_ok
            });
            if declared {
                continue;
            }
            let Some(key_end) = entry.key_end else {
                continue;
            };
            let property: String = source[..key_end.min(source.len())]
                .chars()
                .rev()
                .take_while(|character| character.is_alphanumeric() || *character == '_')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if property.is_empty() {
                continue;
            }
            found.push((value.start, property));
        }
    }
    for (at, property) in found {
        let name: String = source[at + 1..]
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        checker.push(
            "ERROR",
            "10505001",
            at,
            format!("Cannot find name '${name}'."),
        );
        checker.push(
            "ERROR",
            "10905314",
            at,
            format!(
                "Property '{property}' cannot initialize using '$' to create a reference to a variable."
            ),
        );
    }
}

/// `log_message_collection.js`'s nested-component validator (`10905244/245/246` + one uncoded
/// WARN).
pub(crate) fn nested_components(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<(usize, &'static str, &'static str, String)> = Vec::new();
    for call in &ui.calls {
        if !call.in_build {
            continue;
        }
        let Some(class) = &call.class else {
            continue;
        };
        let Some(facts) = ui.structs.get(class) else {
            continue;
        };
        let Some(parent_type) = facts.parent_type else {
            continue;
        };
        let Some((name, bare)) = &call.callee else {
            continue;
        };
        if !bare {
            continue;
        }
        let Some(child) = ui.structs.get(name) else {
            continue;
        };
        let child_reusable = child.decorators.contains("Reusable");
        let child_reusable_v2 = child.decorators.contains("ReusableV2");
        let entry = match parent_type {
            0 if child_reusable_v2 => Some((
                "ERROR",
                "10905244",
                "A custom component decorated with '@Component' cannot contain child components decorated with '@ReusableV2'.",
            )),
            2 if child_reusable_v2 => Some((
                "ERROR",
                "10905245",
                "A custom component decorated with '@Reusable' cannot contain child components decorated with '@ReusableV2'.",
            )),
            3 if child_reusable => Some((
                "ERROR",
                "10905246",
                "A custom component decorated with '@ReusableV2' cannot contain child components decorated with '@Reusable'.",
            )),
            1 if child_reusable => Some((
                "WARN",
                "-",
                "When a custom component is decorated with '@ComponentV2' and contains a child decorated with '@Reusable', the child component will not create.",
            )),
            _ => None,
        };
        if let Some((severity, code, message)) = entry {
            found.push((call.start, severity, code, message.to_string()));
        }
    }
    for (at, severity, code, message) in found {
        checker.push(severity, code, at, message);
    }
}

/// `10905129`: a `@Computed` getter fed to two-way syntax (`X: this.Y!!`).
pub(crate) fn two_way_computed(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<usize> = Vec::new();
    for call in &ui.calls {
        let Some(class) = &call.class else {
            continue;
        };
        let Some(facts) = ui.structs.get(class) else {
            continue;
        };
        if !facts.decorators.contains("ComponentV2")
            || facts.computed_getters.is_empty()
            || !call.in_build
        {
            continue;
        }
        let Some(first) = call.args.first() else {
            continue;
        };
        let Some(entries) = &first.object else {
            continue;
        };
        for entry in entries {
            let Some(value) = &entry.value else {
                continue;
            };
            let Some(name) = &value.this_double_non_null else {
                continue;
            };
            if !facts.computed_getters.contains(name) {
                continue;
            }
            found.push(value.start);
        }
    }
    for at in found {
        checker.push(
            "ERROR",
            "10905129",
            at,
            "A property decorated by '@Computed' cannot be used with two-bind syntax.".to_string(),
        );
    }
}

/// `10905358` (uncoded WARN in the reference is `10905358` here): a two-way `X!!` beside `$X` in
/// one object literal of a `@ComponentV2` parent's `build()` body.
pub(crate) fn dollar_event(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<(usize, String)> = Vec::new();
    for call in &ui.calls {
        let Some(class) = &call.class else {
            continue;
        };
        let Some(facts) = ui.structs.get(class) else {
            continue;
        };
        if !facts.decorators.contains("ComponentV2") || !call.in_build {
            continue;
        }
        let Some(first) = call.args.first() else {
            continue;
        };
        let Some(entries) = &first.object else {
            continue;
        };
        let mut double: Vec<String> = Vec::new();
        let mut dollars: Vec<String> = Vec::new();
        for entry in entries {
            let Some(key) = &entry.key else {
                continue;
            };
            if entry
                .value
                .as_ref()
                .is_some_and(|value| value.double_non_null)
            {
                double.push(key.clone());
            }
            if !entry.quoted && is_dollar_name(key) {
                dollars.push(key.clone());
            }
        }
        for name in &double {
            let dollar = format!("${name}");
            if !dollars.iter().any(|item| item == &dollar) {
                continue;
            }
            found.push((
                call.start,
                format!(
                    "When the two-way binding syntax is used, do not assign a value to '@Event' variable '{dollar}' because the framework generates the default assignment."
                ),
            ));
        }
    }
    for (at, message) in found {
        checker.push("ERROR", "10905358", at, message);
    }
}

/// `10905247`: a `@ReusableV2` struct constructed inside a `Repeat` `.template(…)` callback.
pub(crate) fn repeat_template(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<usize> = Vec::new();
    for call in &ui.calls {
        let Some((name, bare)) = &call.callee else {
            continue;
        };
        if !bare {
            continue;
        }
        let Some(child) = ui.structs.get(name) else {
            continue;
        };
        if !child.decorators.contains("ReusableV2") {
            continue;
        }
        if !ui
            .templates
            .iter()
            .any(|range| call.start >= range.0 && call.start < range.1)
        {
            continue;
        }
        found.push(call.start);
    }
    for at in found {
        checker.push(
            "ERROR",
            "10905247",
            at,
            "The template attribute of the Repeat component cannot contain any custom component decorated with '@ReusableV2'."
                .to_string(),
        );
    }
}

/// The reference's `checkIfAssignToStaticProps`: an uncoded WARN when a child construction's
/// argument object assigns a `static` property.
pub(crate) fn static_property(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<(usize, String)> = Vec::new();
    for call in &ui.calls {
        let Some((name, bare)) = &call.callee else {
            continue;
        };
        if !bare {
            continue;
        }
        let Some(statics) = ui.statics.get(name) else {
            continue;
        };
        if statics.is_empty() {
            continue;
        }
        let Some(first) = call.args.first() else {
            continue;
        };
        let Some(entries) = &first.object else {
            continue;
        };
        for entry in entries {
            if entry.method || entry.shorthand {
                continue;
            }
            let Some(key) = &entry.key else {
                continue;
            };
            if !statics.contains(key) {
                continue;
            }
            let Some(at) = entry.key_start else {
                continue;
            };
            found.push((
                at,
                format!(
                    "Static property '{key}' can not be initialized through the component constructor."
                ),
            ));
        }
    }
    for (at, message) in found {
        checker.push("WARN", "-", at, message);
    }
}

/// `10905315` / `10905364` / the WARN beside them: a regular field bound to a child's
/// `@ObjectLink`, and a link source nested deeper than two levels.
pub(crate) fn object_link(checker: &mut Checker<'_>, ui: &UiFile, owner: Option<&str>) {
    let Some(owner) = owner else {
        return;
    };
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    for call in &ui.calls {
        let Some((child, bare)) = &call.callee else {
            continue;
        };
        if !bare || !checker.structs.contains(child) {
            continue;
        }
        let Some(first) = call.args.first() else {
            continue;
        };
        let Some(entries) = &first.object else {
            continue;
        };
        for entry in entries {
            if entry.method || entry.shorthand {
                continue;
            }
            let Some(field) = &entry.key else {
                continue;
            };
            let Some(decorator) = ui
                .links
                .iter()
                .find(|(owner, linked, _)| owner == child && linked == field)
                .map(|(_, _, decorator)| decorator.clone())
            else {
                continue;
            };
            let Some(value) = &entry.value else {
                continue;
            };
            let Some(local) = &value.this_path else {
                continue;
            };
            let depth = local.matches('.').count() + 1;
            if depth > 2 {
                found.push((
                    value.start,
                    "10905364",
                    format!(
                        "The type of the parent component's state variable initializing the '@{decorator}' variable '{field}' must match the '@{decorator}' variable's declared type."
                    ),
                ));
                found.push((
                    value.start + 1,
                    "10905315-WARN",
                    format!(
                        "The 'regular' property '{field}' cannot be assigned to the '@{decorator}' property '{field}'."
                    ),
                ));
            }
            if !ui.regular.contains(&(owner.to_string(), local.clone())) {
                continue;
            }
            found.push((
                value.start,
                "10905315",
                format!(
                    "The 'regular' property '{local}' cannot be assigned to the '@{decorator}' property '{field}'."
                ),
            ));
        }
    }
    for (at, code, message) in found {
        if code == "10905315-WARN" {
            checker.push("WARN", "-", at, message);
            if let Some(last) = checker.out.last_mut() {
                last.column = last.column.saturating_sub(1);
            }
            continue;
        }
        checker.push("ERROR", code, at, message);
        if code == "10905364" {
            if let Some(last) = checker.out.last_mut() {
                last.column = last.column.saturating_sub(3);
            }
        }
    }
}

/// `10505001`: a `CustomDialogController` option object with a key the SDK does not declare.
pub(crate) fn dialog_options(checker: &mut Checker<'_>, ui: &UiFile) {
    let Some(names) = DIALOG_OPTIONS.with(|cell| cell.borrow().clone()) else {
        return;
    };
    let mut found: Vec<(usize, String)> = Vec::new();
    for new in &ui.news {
        if new.callee.as_deref() != Some(CUSTOM_DIALOG_CONTROLLER) {
            continue;
        }
        for (key, key_start, spelled) in &new.entries {
            let (Some(key), Some(key_start)) = (key, key_start) else {
                continue;
            };
            if key.is_empty() || names.contains(key.as_str()) {
                continue;
            }
            found.push((
                *key_start,
                format!(
                    "Argument of type '{{ {key}: {spelled}; }}' is not assignable to parameter of type 'CustomDialogControllerOptions'. Object literal may only specify known properties, and '{key}' does not exist in type 'CustomDialogControllerOptions'."
                ),
            ));
        }
    }
    found.sort_unstable();
    found.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    for (at, message) in found {
        checker.push("ERROR", "10505001", at, message);
    }
}

/// The spread-argument rule: a spread handed to a function that declares a rest parameter.
pub(crate) fn spread_arguments(checker: &mut Checker<'_>, ui: &UiFile) {
    let mut found: Vec<(usize, String)> = Vec::new();
    for call in &ui.calls {
        let Some((name, bare)) = &call.callee else {
            continue;
        };
        if !bare || !ui.rest_functions.contains(name) {
            continue;
        }
        for argument in &call.args {
            if !argument.spread {
                continue;
            }
            found.push((
                argument.start,
                "A spread argument must either have a tuple type or be passed to a rest parameter."
                    .to_string(),
            ));
        }
    }
    found.sort_unstable();
    for (at, message) in found {
        checker.push("ERROR", "10505001", at, message);
    }
}

/// `@Builder` calls whose argument count disagrees with the declared one.
pub(crate) fn builder_arity(
    checker: &mut Checker<'_>,
    ui: &UiFile,
    builders: &HashMap<String, usize>,
) {
    let mut found: Vec<(usize, String)> = Vec::new();
    for call in &ui.calls {
        let Some((name, bare)) = &call.callee else {
            continue;
        };
        if *bare {
            continue;
        }
        let Some(expected) = builders.get(name) else {
            continue;
        };
        let got = call.args.len();
        if got < *expected {
            found.push((
                call.member_anchor,
                format!("Expected {expected} arguments, but got {got}."),
            ));
        } else if got > *expected {
            let extra = &call.args[*expected];
            found.push((
                extra.start,
                format!("Expected {expected} arguments, but got {got}."),
            ));
        }
    }
    found.sort_unstable();
    for (at, message) in found {
        checker.push("ERROR", "10505001", at, message);
    }
}

/// `@Builder` calls whose literal argument disagrees with the declared parameter spelling.
pub(crate) fn builder_type(
    checker: &mut Checker<'_>,
    ui: &UiFile,
    builders: &HashMap<String, (bool, Vec<String>)>,
) {
    let mut found: Vec<(usize, String)> = Vec::new();
    for call in &ui.calls {
        let Some((name, bare)) = &call.callee else {
            continue;
        };
        let Some((declared_bare, spellings)) = builders.get(name) else {
            continue;
        };
        if *declared_bare != *bare {
            continue;
        }
        for (index, argument) in call.args.iter().enumerate() {
            let Some(expected) = spellings.get(index) else {
                continue;
            };
            if expected == "_" {
                continue;
            }
            let Some(spelled) = argument.literal else {
                continue;
            };
            if spelled == expected {
                continue;
            }
            found.push((
                argument.start,
                format!(
                    "Argument of type '{spelled}' is not assignable to parameter of type '{expected}'."
                ),
            ));
        }
    }
    found.sort_unstable();
    for (at, message) in found {
        checker.push("ERROR", "10505001", at, message);
    }
}

// ------------------------------------------------------------------ entry points

/// The two `UiView` rules of `check_ui_body_text_rules`: child counts and `$name` references.
pub(crate) fn body_text(
    checker: &mut Checker<'_>,
    source: &str,
    masked_source: &str,
    ui: Option<&UiFile>,
) {
    let Some(ui) = ui else {
        return;
    };
    child_count(checker, ui);
    dollar_reference(checker, source, masked_source, ui);
}

/// The five `log_message_collection` validators of `check_ui_log_message_rules`, plus the
/// text-only `reuse` attribute rule that shared the block.
pub(crate) fn log_message(checker: &mut Checker<'_>, source: &str, ui: Option<&UiFile>) {
    let Some(ui) = ui else {
        return;
    };
    nested_components(checker, ui);
    for (at, code, message) in reuse_attribute_violations(source) {
        checker.push("ERROR", code, at, message);
    }
    two_way_computed(checker, ui);
    dollar_event(checker, ui);
    repeat_template(checker, ui);
    static_property(checker, ui);
}

/// The UI-node rules of `run_page_ui_node_rules`: spread arguments, `@ObjectLink` sources and
/// `CustomDialogController` option keys (the last one covers the whole file, which is why the
/// `oxc` arm's two passes are replaced by one).
pub(crate) fn ui_node(checker: &mut Checker<'_>, source: &str, ui: Option<&UiFile>) {
    let Some(ui) = ui else {
        return;
    };
    spread_arguments(checker, ui);
    let owner = enclosing_declaration(source, source.len().saturating_sub(1));
    object_link(checker, ui, owner.as_deref());
    dialog_options(checker, ui);
}

/// The `@Builder` arity rule of `run_page_struct_member_rules`.
pub(crate) fn builder_arity_rule(checker: &mut Checker<'_>, source: &str, ui: Option<&UiFile>) {
    let Some(ui) = ui else {
        return;
    };
    let builders = builder_arities(source);
    builder_arity(checker, ui, &builders);
}

/// The `@Builder` parameter-type rule of `run_page_builder_and_extend_rules`.
pub(crate) fn builder_type_rule(checker: &mut Checker<'_>, source: &str, ui: Option<&UiFile>) {
    let Some(ui) = ui else {
        return;
    };
    let builders = builder_param_spellings(source);
    builder_type(checker, ui, &builders);
}
