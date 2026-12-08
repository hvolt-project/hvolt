//! C9 — the typed base of [`DerivedTables`] (`--features syntax`).
//!
//! Every table is answered from the typed tree, through the facade
//! (`Item` / `Member` / `Parameter` / `Ty` / `ExprTree`) and the C0 walker
//! ([`walk`]); nothing here reads the source text, and nothing here knows an `oxc` type.
//!
//! ## The shape of one walk
//!
//! One walk collects every declaration, member and signature fact into the tables and into
//! three small intermediate lists (`functions`, `merges`, interface names). A second walk fills
//! `DeclaredShapes::{values,fields}`, because those are read from a **complete** type table: the
//! `oxc` base reads type names in one pass and values in a second, and the two bases must agree
//! field for field.
//!
//! ## The view: same bytes as the `oxc` base
//!
//! The `oxc` arm parses `parser_view(source)` — the loader's decorator shorthand masked to
//! spaces, `struct` rewritten to `class ` — so a declaration whose text the mask blanks (`@Builder`
//! / `@Extend` / `@Styles` / `@AnimatableExtend` functions and members) is simply not in its
//! program. The typed arm parses the **original** source (the facade reads the loader's own
//! syntax), so it sees those declarations. To keep the two bases answering about the same file,
//! the typed arm skips every node whose start byte the mask blanked — a byte comparison against
//! `parser_view`, not a name or text test. `struct` detection is the original source's own
//! `ItemKind` (`Component` / `Struct`), which the mask would have erased.
//!
//! ## Interface `extends`
//!
//! `members` and `member_types` carry interface `extends` inheritance in
//! `helpers/ast_walk.rs` (`interface Derived extends Base` inherits `Base`'s members, eight
//! rounds). The typed base reads the parents through the facade's
//! [`Item::extends_type_clause`] (`EXTENDS_TYPE_CLAUSE`, `typescript.abnf:969-970`): an
//! interface heritage is a list of type *references*, and `Item::super_class` reads
//! `CLASS_HERITAGE` (`EXTENDS_CLAUSE`, an expression), which an interface never writes. The
//! eight rounds themselves run in [`Collector::finish`], with the same snapshot, union and
//! `or_insert` rules as the two `oxc` helpers (`helpers/ast_walk.rs:644-681`, `:917-938`).

use std::collections::{BTreeSet, HashMap, HashSet};

use super::super::inference::{DeclaredShapes, TypeShape};
use super::DerivedTables;
use crate::syntax::ast::{
    atom_of_node, cook_string_body, Accessibility, AtomKind, BindingKind, CastOp, ClassElementKind,
    Expr, ExprTree, ForInTarget, Item, ItemKind, LiteralClass, Member, Parameter, StatementShape,
    SyntaxTree, Ty, TyForm, TyTree,
};
use crate::syntax::generated::SyntaxKind;
use crate::syntax::query::walk::{
    walk, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
};

/// Parse once and answer every table; `None` when the tree is unavailable (parse failure or a
/// non-empty recovery-region list). A `None` answer is never read as "no declarations".
pub(super) fn tables_from_tree(source: &str, view: &str) -> Option<DerivedTables> {
    let tree = SyntaxTree::parse(source).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    let mask = MaskView::new(source, view);
    let mut collector = Collector::new(source, &mask);
    walk(&tree, &mut collector);
    let mut tables = collector.finish();
    // C10: the type-reading table is the typed base's answer too (the `oxc` base's
    // `declared_shapes` is only the comparison arm in the syntax build now).
    tables.shapes = shapes_from_tree(&tree, source, &mask);
    Some(tables)
}

/// Which declarations `parser_view` blanked, as a prefix-sum membership test.
///
/// `parser_view`'s edits preserve every offset (`Growth::Forbidden`), so "the view has a space
/// where the original has a non-whitespace byte" is a byte fact with no parsing in it. The mask
/// also blanks *parts* of declarations (`@Builder function tag()` keeps the function and blanks
/// the decorator), so the question the syntax arm asks is not "is this node's first byte blanked"
/// but "is every non-whitespace byte of this node blanked": only then does the `oxc` program not
/// contain it at all. A length change (which the checker's view does not produce) answers
/// "nothing blanked", i.e. the original source's own answer.
pub(in crate::build::stage::ets_checker) struct MaskView {
    blanked: Vec<usize>,
    tokens: Vec<usize>,
    /// Per byte: is it whitespace in the original (false) or not (true)?
    token_byte: Vec<bool>,
    /// Per byte: is it a non-whitespace original byte the view blanked?
    blanked_byte: Vec<bool>,
}

impl MaskView {
    pub(in crate::build::stage::ets_checker) fn new(source: &str, view: &str) -> MaskView {
        let source_bytes = source.as_bytes();
        let view_bytes = view.as_bytes();
        let mut blanked = Vec::with_capacity(source_bytes.len() + 1);
        let mut tokens = Vec::with_capacity(source_bytes.len() + 1);
        let mut token_byte = vec![false; source_bytes.len()];
        let mut blanked_byte = vec![false; source_bytes.len()];
        blanked.push(0);
        tokens.push(0);
        if source_bytes.len() == view_bytes.len() {
            for index in 0..source_bytes.len() {
                token_byte[index] = !source_bytes[index].is_ascii_whitespace();
                blanked_byte[index] = token_byte[index] && view_bytes[index] == b' ';
                let token = usize::from(token_byte[index]);
                let blank = usize::from(blanked_byte[index]);
                blanked.push(blanked[index] + blank);
                tokens.push(tokens[index] + token);
            }
        } else {
            blanked.resize(source_bytes.len() + 1, 0);
            tokens.resize(source_bytes.len() + 1, 0);
        }
        MaskView {
            blanked,
            tokens,
            token_byte,
            blanked_byte,
        }
    }

    /// The first byte of `span` the view kept. A masked decorator in front of a function is
    /// blanked while the `function` keyword is kept, so this is the offset an `oxc` node that
    /// starts after the decorator has.
    fn first_kept(&self, span: (usize, usize)) -> Option<usize> {
        let end = self.token_byte.len().min(span.1);
        (span.0.min(end)..end).find(|&index| self.token_byte[index] && !self.blanked_byte[index])
    }

    /// Is every non-whitespace byte of `span` blanked in the view? The empty span answers `false`
    /// (nothing to decide).
    pub(in crate::build::stage::ets_checker) fn fully_blanked(&self, span: (usize, usize)) -> bool {
        let end = self.tokens.len() - 1;
        let start = span.0.min(end);
        let end = span.1.min(end);
        if end <= start {
            return false;
        }
        let tokens = self.tokens[end] - self.tokens[start];
        tokens > 0 && (self.blanked[end] - self.blanked[start]) == tokens
    }
}

/// One member, as the member tables need it.
struct MemberFacts {
    name: Option<String>,
    span: (usize, usize),
    kind: ClassElementKind,
    is_static: bool,
    accessibility: Option<Accessibility>,
    type_ann: Option<Ty>,
    params: Vec<ParamFacts>,
}

/// One parameter, as the signature tables need it.
struct ParamFacts {
    type_ann: Option<Ty>,
    optional: bool,
    rest: bool,
    has_default: bool,
}

/// One function declaration or named function expression.
struct FunctionFacts {
    name: String,
    params: Vec<ParamFacts>,
    return_ann: Option<Ty>,
    type_params: Vec<(String, Option<Ty>)>,
}

struct Collector<'a> {
    /// The file's own bytes: a member's key spelling (string / numeric literal) is read from
    /// here — see [`member_key_name`].
    source: &'a str,
    /// What `parser_view` blanked; see [`MaskView`].
    mask: &'a MaskView,
    class_names: BTreeSet<String>,
    instances: HashMap<String, String>,
    extended_classes: HashSet<String>,
    class_member_types: HashMap<String, HashMap<String, String>>,
    member_types: HashMap<String, HashMap<String, String>>,
    optional_members: HashMap<String, HashSet<String>>,
    array_elements: HashMap<String, String>,
    enums: HashSet<String>,
    any_locals: HashSet<String>,
    method_parameter_types: HashMap<String, Vec<String>>,
    members: HashMap<String, HashSet<String>>,
    statics: HashMap<String, HashSet<String>>,
    entries: HashSet<String>,
    structs: HashSet<String>,
    v2_classes: HashSet<String>,
    observed_v2_classes: HashSet<String>,
    module_functions: HashSet<usize>,
    private_members: HashMap<String, HashSet<String>>,
    protected_members: HashMap<String, HashSet<String>>,
    functions: Vec<FunctionFacts>,
    merges: Vec<(String, usize)>,
    interface_names: HashSet<String>,
    /// `interface … extends` parents, keyed by the interface's own name. Only interfaces that
    /// extend something are in here (the `oxc` helpers insert on `!names.is_empty()`), and a
    /// redeclaration replaces the list — both facts are part of the table equality.
    interface_parents: HashMap<String, Vec<String>>,
}

impl<'a> Collector<'a> {
    fn new(source: &'a str, mask: &'a MaskView) -> Collector<'a> {
        Collector {
            source,
            mask,
            class_names: BTreeSet::new(),
            instances: HashMap::new(),
            extended_classes: HashSet::new(),
            class_member_types: HashMap::new(),
            member_types: HashMap::new(),
            optional_members: HashMap::new(),
            array_elements: HashMap::new(),
            enums: HashSet::new(),
            any_locals: HashSet::new(),
            method_parameter_types: HashMap::new(),
            members: HashMap::new(),
            statics: HashMap::new(),
            entries: HashSet::new(),
            structs: HashSet::new(),
            v2_classes: HashSet::new(),
            observed_v2_classes: HashSet::new(),
            module_functions: HashSet::new(),
            private_members: HashMap::new(),
            protected_members: HashMap::new(),
            functions: Vec::new(),
            merges: Vec::new(),
            interface_names: HashSet::new(),
            interface_parents: HashMap::new(),
        }
    }
}

impl Collector<'_> {
    /// Did the checker's view blank this node's first byte? Then the `oxc` arm never parses it.
    fn masked(&self, node: &WalkNode) -> bool {
        self.mask.fully_blanked(node.content_span())
    }

    /// A class declaration **or a class expression** (`CLASS` is an `ItemKind::Class` item).
    fn class_item(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        self.class_names.insert(name.clone());
        if item.super_class().is_some() {
            self.extended_classes.insert(name.clone());
        }
        let decorations: Vec<(String, bool)> = item
            .decorators()
            .filter_map(|decorator| decorator.name().map(|name| (name, decorator.is_call())))
            .collect();
        let bare = |wanted: &str| {
            decorations
                .iter()
                .any(|(spelled, call)| !*call && spelled == wanted)
        };
        if bare("Entry") {
            self.entries.insert(name.clone());
        }
        if bare("ComponentV2") {
            self.v2_classes.insert(name.clone());
        }
        if bare("ObservedV2") {
            self.observed_v2_classes.insert(name.clone());
        }
        if matches!(item.kind(), ItemKind::Component | ItemKind::Struct) {
            self.structs.insert(name.clone());
        }
        // `class_members` / `static_members` / `class_member_types` / `private_members` all open
        // their entry with `entry(name).or_default()` for **every** class the `oxc` visitor
        // meets, so a class with no members still has one (empty) entry. Keeping that shape is
        // part of the table equality, not just of the values.
        self.class_member_types.entry(name.clone()).or_default();
        self.statics.entry(name.clone()).or_default();
        self.members.entry(name.clone()).or_default();
        self.private_members.entry(name.clone()).or_default();
        self.merges.push((name.clone(), item.start()));

        let members: Vec<MemberFacts> = item
            .members()
            .map(|member| member_facts(&member, self.source))
            .collect();
        for member in &members {
            // A member whose whole text the view blanked (`@Styles styled() {}`) is not in the
            // `oxc` program at all.
            if self.mask.fully_blanked(member.span) {
                continue;
            }
            let Some(member_name) = &member.name else {
                continue;
            };
            if matches!(
                member.kind,
                ClassElementKind::Field
                    | ClassElementKind::Method
                    | ClassElementKind::Constructor
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
            ) {
                self.members
                    .entry(name.clone())
                    .or_default()
                    .insert(member_name.clone());
                match member.accessibility {
                    Some(Accessibility::Private) => {
                        self.private_members
                            .entry(name.clone())
                            .or_default()
                            .insert(member_name.clone());
                    }
                    Some(Accessibility::Protected) => {
                        self.protected_members
                            .entry(name.clone())
                            .or_default()
                            .insert(member_name.clone());
                    }
                    _ => {}
                }
            }
            if member.kind == ClassElementKind::Field {
                if member.is_static {
                    self.statics
                        .entry(name.clone())
                        .or_default()
                        .insert(member_name.clone());
                }
                if let Some(annotation) = &member.type_ann {
                    if let Some(spelling) = class_member_type_spelling(annotation) {
                        self.class_member_types
                            .entry(name.clone())
                            .or_default()
                            .insert(member_name.clone(), spelling);
                    }
                }
            }
            if matches!(
                member.kind,
                ClassElementKind::Method
                    | ClassElementKind::Constructor
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
            ) {
                let spelled: Vec<String> = member
                    .params
                    .iter()
                    .filter(|parameter| !parameter.rest)
                    // `port: number = 0`: `oxc` hangs the annotation on the *assignment
                    // pattern's* left binding, so `FormalParameter.pattern.type_annotation` is
                    // `None` and the helper reports `"_"`. Same reading here.
                    .map(|parameter| {
                        if parameter.has_default {
                            return "_".to_string();
                        }
                        parameter
                            .type_ann
                            .as_ref()
                            .and_then(primitive_spelling)
                            .map(str::to_string)
                            .unwrap_or_else(|| "_".to_string())
                    })
                    .collect();
                if spelled.iter().any(|spelling| spelling != "_") {
                    self.method_parameter_types
                        .insert(format!("{name}.{member_name}"), spelled);
                }
            }
        }
    }

    fn interface_item(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        self.merges.push((name.clone(), item.start()));
        self.interface_names.insert(name.clone());
        let mut member_names: HashSet<String> = HashSet::new();
        let mut types: HashMap<String, String> = HashMap::new();
        let mut optional: HashSet<String> = HashSet::new();
        for member in item.members() {
            if self.mask.fully_blanked(member.span()) {
                continue;
            }
            // `new (): T` in an interface is the `construct_signature` rule: the keyword is not a
            // member name, and `oxc` reports it as a `TSConstructSignatureDeclaration` that the
            // `oxc` helpers do not count as a member. This grammar's `object_type` member order
            // reaches it as a `PROPERTY_SIGNATURE` named `new` plus a following `CALL_SIGNATURE`,
            // which `members_in` joins into one method — so the keyword is read off the name,
            // and `new` can never be an ordinary interface member name (`interface I { new(): T }`
            // *is* the construct signature; a method literally named `new` has to be quoted).
            if member.is_method() && member.name().as_deref() == Some("new") {
                continue;
            }
            let kind = member.class_element_kind();
            let Some(member_name) = interface_member_key(&member) else {
                continue;
            };
            match kind {
                ClassElementKind::Method => {
                    member_names.insert(member_name.clone());
                    types.insert(member_name, "object".to_string());
                }
                ClassElementKind::Field => {
                    member_names.insert(member_name.clone());
                    if member.is_optional() {
                        optional.insert(member_name.clone());
                    }
                    if let Some(annotation) = member.type_annotation() {
                        let spelling = primitive_spelling(&annotation).unwrap_or("object");
                        types.insert(member_name, spelling.to_string());
                    }
                }
                _ => {}
            }
        }
        // `class_members` merges into whatever is already under the name (an interface
        // redeclared in the same file is the union), `interface_member_types` replaces.
        self.members
            .entry(name.clone())
            .or_default()
            .extend(member_names);
        // `interface Derived extends Base` inherits `Base`'s members
        // (`helpers/ast_walk.rs:644-675` for `member_types`, `:917-933` for `members`). The
        // parents are the facade's `extends_type_clause` entries; a qualified parent
        // (`extends ns.Base`) is kept under its full dotted name and therefore matches no
        // interface declared in this file — the same answer the `oxc` helper gives, because it
        // only takes `Expression::Identifier` as a parent.
        let parents: Vec<String> = item
            .extends_type_clause()
            .iter()
            .filter_map(|parent| parent.name())
            .collect();
        if !parents.is_empty() {
            self.interface_parents.insert(name.clone(), parents);
        }
        self.member_types.insert(name.clone(), types);
        if !optional.is_empty() {
            self.optional_members.insert(name, optional);
        }
    }

    fn enum_item(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        self.enums.insert(name);
    }

    fn type_alias_item(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        self.merges.push((name, item.start()));
    }

    fn function_declaration(&mut self, item: &Item, stack: &WalkStack<'_>) {
        let Some(name) = item.name() else {
            return;
        };
        // `module_scope_function_declarations`: the `oxc` base reports the function
        // declarations whose **direct** parent is the program or a namespace `ModuleBlock`.
        // On the stack that is the immediate non-trivia parent: the `PROGRAM` root, or the
        // statement block that *is* a namespace body (its own parent frame is the namespace).
        // A function inside a block, a function body or a method body is not module scope — the
        // nearest-container answer would say "Program" for `namespace N { { function f() {} } }`
        // too, which `oxc` rejects.
        // The nearest container frame decides, and the frame above it tells a namespace's own
        // body block from a nested block inside that namespace: `namespace N { function f() {} }`
        // has the namespace as the block's parent, `namespace N { { function f() {} } }` has the
        // body block as the nested block's parent.
        let frames = stack.frames();
        let module_scope = frames
            .iter()
            .rposition(|frame| frame.container().is_some())
            .is_some_and(|index| match frames[index].container() {
                Some(ContainerKind::Program) => true,
                // A namespace's own body block: the previous *container* above it is the
                // namespace. (Ancestor frames include non-container wrappers such as `_MODULE`,
                // so the previous frame index is not the previous container.)
                Some(ContainerKind::Block) => {
                    frames[..index]
                        .iter()
                        .rev()
                        .find(|frame| frame.container().is_some())
                        .and_then(|frame| frame.container())
                        == Some(ContainerKind::Namespace)
                }
                _ => false,
            });
        if module_scope {
            // The `oxc` set holds the function node's start. Two spellings move it relative to
            // this item's node: a masked decorator (`@Builder function tag()`) is blanked while
            // the keyword is kept, and `export declare function f()` is one `oxc` node whose span
            // starts at `declare` while this grammar writes an `AMBIENT_DECLARATION` wrapper
            // around a `FUNCTION_DECLARATION`. Read the wrapper's start in the second case, the
            // first kept byte in the first.
            let declared_at = stack.frames().iter().rev().find_map(|frame| {
                let node = frame.node();
                if node.class() != WalkClass::Declaration {
                    return None;
                }
                let item = node.item()?;
                (item.kind() == ItemKind::AmbientDeclaration).then(|| node.content_span().0)
            });
            let start = declared_at
                .or_else(|| self.mask.first_kept(item.span()))
                .unwrap_or_else(|| item.start());
            self.module_functions.insert(start);
        }
        self.functions.push(FunctionFacts {
            name,
            params: item
                .parameters()
                .map(|parameter| param_facts(&parameter))
                .collect(),
            return_ann: item.return_type(),
            type_params: item
                .type_parameters()
                .filter_map(|parameter| parameter.name().map(|name| (name, parameter.constraint())))
                .collect(),
        });
    }

    /// A named function expression: `const f = function inner() { … }`.
    fn function_expression(&mut self, node: &WalkNode) {
        let Some(atom) = node.atom() else {
            return;
        };
        if !matches!(
            atom.kind(),
            Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction)
        ) {
            return;
        }
        let Some(parts) = atom.function_parts() else {
            return;
        };
        let Some(name) = parts.name() else {
            return;
        };
        self.functions.push(FunctionFacts {
            name,
            params: parts
                .parameters()
                .map(|parameter| param_facts(&parameter))
                .collect(),
            return_ann: parts.return_type(),
            // `FunctionParts` exposes no type-parameter list; a generic function
            // *expression* is one the grammar does not let write one.
            type_params: Vec::new(),
        });
    }

    /// A `let` / `const` / `var` / `using` declaration's declarators.
    fn declarations(&mut self, item: &Item) {
        for declarator in item.declarators() {
            let Some(name) = declarator
                .binding()
                .and_then(|binding| binding.identifier_name().map(str::to_owned))
            else {
                continue;
            };
            let annotation = declarator.type_annotation();
            if annotation.as_ref().is_some_and(is_any_or_unknown) {
                self.any_locals.insert(name.clone());
            }
            if let Some(spelling) = annotation.as_ref().and_then(array_element_spelling) {
                self.array_elements
                    .insert(name.clone(), spelling.to_string());
            }
            match declarator.initializer() {
                None => {}
                Some(initializer) => {
                    if is_as_any_or_unknown(&initializer) {
                        self.any_locals.insert(name.clone());
                    }
                    match new_callee(&initializer) {
                        // Not a `new` expression: an earlier binding of this name no longer
                        // describes this local (`instance_bindings`'s removal rule).
                        NewCallee::NotNew => {
                            self.instances.remove(&name);
                        }
                        // A `new` whose callee is not a bare identifier: keep what was there.
                        NewCallee::Other => {}
                        NewCallee::Identifier(class) => match self.instances.get(&name) {
                            Some(existing) if *existing != class => {
                                self.instances.remove(&name);
                            }
                            _ => {
                                self.instances.insert(name, class);
                            }
                        },
                    }
                }
            }
        }
    }

    fn finish(mut self) -> DerivedTables {
        // The interface `extends` closure: the `oxc` helpers run eight rounds over the file-local
        // parent map (`helpers/ast_walk.rs:669-681` for `members`, `:927-938` for
        // `member_types`), each round taking a snapshot and merging every parent's members into
        // the child. Members merge as a union; `member_types` keeps the child's own spelling
        // (`or_insert`) and creates the entry when the parent is known. Same rounds, same order.
        let parents = self.interface_parents.clone();
        for _ in 0..8 {
            let members = self.members.clone();
            for (name, list) in &parents {
                for parent in list {
                    let Some(inherited) = members.get(parent) else {
                        continue;
                    };
                    let entry = self.members.entry(name.clone()).or_default();
                    for member in inherited {
                        entry.insert(member.clone());
                    }
                }
            }
            let types = self.member_types.clone();
            for (name, list) in &parents {
                for parent in list {
                    let Some(inherited) = types.get(parent) else {
                        continue;
                    };
                    let entry = self.member_types.entry(name.clone()).or_default();
                    for (member, spelling) in inherited {
                        entry
                            .entry(member.clone())
                            .or_insert_with(|| spelling.clone());
                    }
                }
            }
        }
        let mut unannotated_fns: BTreeSet<String> = BTreeSet::new();
        let mut fn_returns: HashMap<String, String> = HashMap::new();
        let mut generic_arity: HashMap<String, usize> = HashMap::new();
        let mut arity: HashMap<String, (usize, usize)> = HashMap::new();
        let mut parameter_types: HashMap<String, Vec<String>> = HashMap::new();
        let mut argument_types: HashMap<String, Vec<String>> = HashMap::new();
        for function in &self.functions {
            if function.return_ann.is_none() {
                unannotated_fns.insert(function.name.clone());
            }
            if let Some(spelling) = function.return_ann.as_ref().and_then(primitive_spelling) {
                fn_returns.insert(function.name.clone(), spelling.to_string());
            }
            if !function.type_params.is_empty() {
                generic_arity.insert(function.name.clone(), function.type_params.len());
            }
            let mut minimum = 0usize;
            let mut maximum = 0usize;
            let mut rest = false;
            for parameter in &function.params {
                if parameter.rest {
                    rest = true;
                    continue;
                }
                maximum += 1;
                if !parameter.optional && !parameter.has_default {
                    minimum += 1;
                }
            }
            arity.insert(
                function.name.clone(),
                (minimum, if rest { usize::MAX } else { maximum }),
            );
            let constrained: HashMap<&str, &'static str> = function
                .type_params
                .iter()
                .filter_map(|(name, constraint)| {
                    constraint
                        .as_ref()
                        .and_then(primitive_spelling)
                        .map(|spelling| (name.as_str(), spelling))
                })
                .collect();
            let spelled: Vec<String> = function
                .params
                .iter()
                // `oxc`'s `FormalParameters.items` excludes the rest parameter (`params.rest` is a
                // separate field), so the rest parameter contributes no entry to these lists.
                .filter(|parameter| !parameter.rest)
                .map(|parameter| {
                    match parameter
                        .type_ann
                        .as_ref()
                        .filter(|_| !parameter.has_default)
                    {
                        Some(annotation) => {
                            if let Some(spelling) = primitive_spelling(annotation) {
                                return spelling.to_string();
                            }
                            if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
                                return annotation
                                    .name()
                                    .and_then(|name| constrained.get(name.as_str()).copied())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| "_".to_string());
                            }
                            "_".to_string()
                        }
                        None => "_".to_string(),
                    }
                })
                .collect();
            if spelled.iter().any(|spelling| spelling != "_") {
                parameter_types.insert(function.name.clone(), spelled);
            }
            let named: Vec<String> = function
                .params
                .iter()
                .filter(|parameter| !parameter.rest)
                .map(|parameter| {
                    match parameter
                        .type_ann
                        .as_ref()
                        .filter(|_| !parameter.has_default)
                    {
                        Some(annotation)
                            if matches!(
                                annotation.form(),
                                TyForm::Identifier | TyForm::Generic
                            ) =>
                        {
                            let spelled = annotation.name().unwrap_or_default();
                            if self.interface_names.contains(&spelled) {
                                spelled
                            } else {
                                String::new()
                            }
                        }
                        _ => String::new(),
                    }
                })
                .collect();
            if named.iter().any(|name| !name.is_empty()) {
                argument_types.insert(function.name.clone(), named);
            }
        }
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for (name, _) in &self.merges {
            *counts.entry(name.as_str()).or_default() += 1;
        }
        let merged_types: HashSet<String> = counts
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(name, _)| name.to_string())
            .collect();

        // `DeclaredShapes` is filled by `shapes_from_tree` in `tables_from_tree`, after this
        // struct's own analysis (it needs the finished declaration facts), so the field here is
        // the empty placeholder that call overwrites.

        DerivedTables {
            unannotated_fns,
            instances: self.instances,
            extended_classes: self.extended_classes,
            fn_returns,
            generic_arity,
            class_member_types: self.class_member_types,
            class_names: self.class_names,
            arity,
            member_types: self.member_types,
            optional_members: self.optional_members,
            argument_types,
            parameter_types,
            array_elements: self.array_elements,
            enums: self.enums,
            any_locals: self.any_locals,
            merged_types,
            method_parameter_types: self.method_parameter_types,
            members: self.members,
            statics: self.statics,
            entries: self.entries,
            structs: self.structs,
            v2_classes: self.v2_classes,
            observed_v2_classes: self.observed_v2_classes,
            module_functions: self.module_functions,
            shapes: DeclaredShapes::default(),
            private_members: self.private_members,
            protected_members: self.protected_members,
        }
    }
}

impl WalkVisitor for Collector<'_> {
    fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        if self.masked(node) {
            return;
        }
        match node.class() {
            WalkClass::Declaration => {
                let Some(item) = node.item() else {
                    return;
                };
                match item.kind() {
                    ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                        self.class_item(&item)
                    }
                    ItemKind::Interface => self.interface_item(&item),
                    ItemKind::Enum => self.enum_item(&item),
                    ItemKind::TypeAlias => self.type_alias_item(&item),
                    ItemKind::Function | ItemKind::ArktsFunction => {
                        self.function_declaration(&item, stack)
                    }
                    ItemKind::LexicalDeclaration
                    | ItemKind::VariableDeclaration
                    | ItemKind::UsingDeclaration => self.declarations(&item),
                    _ => {}
                }
            }
            WalkClass::Expression => self.function_expression(node),
            _ => {}
        }
    }
}

/// The member key the `oxc` helpers store: `PropertyKey::static_name`, which answers an
/// identifier's name, a string literal's **value** (quotes and escapes removed), a numeric /
/// bigint literal's value, and `None` for a private name (`#x`) and a computed one (`[k]`).
///
/// The facade answers the name node's first token (`Member::name`), so a string key reads as the
/// opening quote alone and a bigint key keeps its `n`; both are decoded here from the member's own
/// range. `Member::is_private` / `Member::is_computed` are the structural exclusions `oxc` makes.
fn member_key_name(member: &Member, source: &str) -> Option<String> {
    if member.is_private() || member.is_computed() {
        return None;
    }
    let name = member.name()?;
    if name.len() == 1 && matches!(name.as_str(), "\"" | "'" | "`") {
        // A string / template key: the facade's name is the opening quote token; read the
        // literal from its own byte range and cook it (`cook_string_body` is the facade's own
        // escape decoder).
        let (start, _) = member.name_span()?;
        let bytes = source.as_bytes();
        let quote = bytes.get(start).copied()?;
        let mut end = start + 1;
        while end < bytes.len() {
            if bytes[end] == b'\\' {
                end += 2;
                continue;
            }
            if bytes[end] == quote {
                break;
            }
            end += 1;
        }
        if end >= bytes.len() {
            return None;
        }
        let body = source.get(start + 1..end)?;
        // A template key with an interpolation is not a static name for `oxc`.
        if quote == b'`' && body.contains("${") {
            return None;
        }
        return Some(cook_string_body(body));
    }
    if let Some(quoted) = name
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return Some(cook_string_body(quoted));
    }
    if let Some(quoted) = name
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return Some(cook_string_body(quoted));
    }
    // `1n` is `PropertyKey::BigIntLiteral`, whose `static_name` is the digits without the suffix.
    if let Some(digits) = name.strip_suffix('n') {
        if !digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit()) {
            return Some(digits.to_string());
        }
    }
    Some(name)
}

/// The key the `oxc` **interface** helpers store: every one of them pattern-matches
/// `PropertyKey::StaticIdentifier`, so a string / numeric key (`interface I { "x": T }`) is not a
/// member there even though the class helpers (`PropertyKey::static_name`) would take it.
fn interface_member_key(member: &Member) -> Option<String> {
    if member.is_computed() || member.is_private() {
        return None;
    }
    let raw = member.name()?;
    let plain = raw
        .chars()
        .next()
        .is_some_and(|first| !first.is_ascii_digit())
        && raw
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$');
    plain.then_some(raw)
}

fn member_facts(member: &Member, source: &str) -> MemberFacts {
    MemberFacts {
        name: member_key_name(member, source),
        span: member.span(),
        kind: member.class_element_kind(),
        is_static: member.is_static(),
        accessibility: member.accessibility(),
        type_ann: member.type_annotation(),
        params: member
            .parameters()
            .map(|parameter| param_facts(&parameter))
            .collect(),
    }
}

fn param_facts(parameter: &Parameter) -> ParamFacts {
    ParamFacts {
        type_ann: parameter.type_annotation(),
        optional: parameter.is_optional(),
        rest: parameter.is_rest(),
        has_default: parameter.default_value().is_some(),
    }
}

/// The primitive a `number` / `string` / `boolean` annotation names, exactly like the `oxc`
/// helpers' `TSType::TSNumberKeyword` match: a keyword head and no array / union tail.
fn primitive_spelling(annotation: &Ty) -> Option<&'static str> {
    if annotation.form() != TyForm::Predefined || !annotation.tails().is_empty() {
        return None;
    }
    match annotation.text().trim() {
        "number" => Some("number"),
        "string" => Some("string"),
        "boolean" => Some("boolean"),
        _ => None,
    }
}

fn is_any_or_unknown(annotation: &Ty) -> bool {
    if annotation.form() != TyForm::Predefined || !annotation.tails().is_empty() {
        return false;
    }
    matches!(annotation.text().trim(), "any" | "unknown")
}

fn is_as_any_or_unknown(initializer: &Expr) -> bool {
    let ExprTree::Cast(cast) = initializer.tree() else {
        return false;
    };
    if cast.operator() != CastOp::As {
        return false;
    }
    cast.cast_type().as_ref().is_some_and(is_any_or_unknown)
}

/// The `oxc` `class_member_types` spelling: `T[]` is `"[]"`, a bare or generic type reference is
/// its name, everything else is not recorded.
fn class_member_type_spelling(annotation: &Ty) -> Option<String> {
    match annotation.tree() {
        TyTree::Array { .. } => Some("[]".to_string()),
        TyTree::Atom(ty) if matches!(ty.form(), TyForm::Identifier | TyForm::Generic) => ty.name(),
        _ => None,
    }
}

/// The element type of a `T[]` annotation, when `T` is a primitive (`array_element_types`).
fn array_element_spelling(annotation: &Ty) -> Option<&'static str> {
    let TyTree::Array { element, .. } = annotation.tree() else {
        return None;
    };
    match element.as_ref() {
        TyTree::Atom(ty) => primitive_spelling(ty),
        _ => None,
    }
}

enum NewCallee {
    NotNew,
    Other,
    Identifier(String),
}

fn new_callee(initializer: &Expr) -> NewCallee {
    let tree = initializer.tree();
    if !matches!(&tree, ExprTree::Atom(_)) {
        return NewCallee::NotNew;
    }
    let Some(atom) = tree.atom() else {
        return NewCallee::NotNew;
    };
    if atom.kind() != Some(AtomKind::New) {
        return NewCallee::NotNew;
    }
    let Some(parts) = atom.new_parts() else {
        return NewCallee::Other;
    };
    // `oxc`'s `Expression::Identifier(callee)` is the **whole** callee: a member or subscript
    // chain (`new Names.Card(…)`) is a different expression and is not an instance binding. The
    // chain accessor is the one that answers "was there a suffix"; `callee()` alone would give
    // the primary and lose `.Card`.
    let Some(chain) = parts.callee_chain() else {
        return NewCallee::Other;
    };
    if !matches!(&chain, ExprTree::Atom(_)) {
        return NewCallee::Other;
    }
    let Some(callee) = chain.atom() else {
        return NewCallee::Other;
    };
    if callee.kind() != Some(AtomKind::Identifier) {
        return NewCallee::Other;
    }
    match callee.identifier() {
        Some(name) => NewCallee::Identifier(name),
        None => NewCallee::Other,
    }
}

/// C10 — the typed base of [`DeclaredShapes`], the type-reading table behind
/// `arkts-no-props-by-index` (`Checker::receiver_shape`).
///
/// `helpers/decl.rs::declared_shapes` walks the `oxc` program **twice**: named types first (so a
/// parameter annotated with a type declared later still resolves), then values and class fields
/// against the complete type table. The two visitors below are those two passes over the typed
/// tree, in tree order. `MaskView` carries the one rule the tree cannot know on its own: a node
/// `parser_view` blanked entirely is not in the `oxc` program, so it contributes nothing.
fn shapes_from_tree(tree: &SyntaxTree, source: &str, mask: &MaskView) -> DeclaredShapes {
    struct TypeNames<'a> {
        mask: &'a MaskView,
        shapes: DeclaredShapes,
    }

    impl TypeNames<'_> {
        /// `oxc`'s `visit_class`: a named class **or class expression** resolves to `Object`.
        fn class_item(&mut self, item: &Item) {
            if let Some(name) = item.name() {
                self.shapes.types.insert(name, TypeShape::Object);
            }
        }
    }

    impl WalkVisitor for TypeNames<'_> {
        fn enter(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
            if self.mask.fully_blanked(node.content_span()) {
                return;
            }
            if let Some(item) = node.item() {
                match item.kind() {
                    ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                        self.class_item(&item)
                    }
                    ItemKind::Interface => {
                        if let Some(name) = item.name() {
                            self.shapes.types.insert(name, TypeShape::Object);
                        }
                    }
                    ItemKind::Enum => {
                        if let Some(name) = item.name() {
                            self.shapes.types.insert(name, TypeShape::Indexable);
                        }
                    }
                    ItemKind::TypeAlias => {
                        if let Some(name) = item.name() {
                            // `shape_of_type(&it.type_annotation, &self.0.types)`: the table as
                            // filled so far, in source order — the alias's own entry lands after
                            // its right-hand side was read.
                            let shape = item
                                .type_alias_type()
                                .map(|annotation| shape_of_ty(&annotation, &self.shapes.types))
                                .unwrap_or(TypeShape::Unknown);
                            self.shapes.types.insert(name, shape);
                        }
                    }
                    ItemKind::Import => {
                        // `isLibrarySymbol` first: an imported symbol's index is never this
                        // rule's business; a relative specifier is a project object.
                        let shape = if item
                            .import_source()
                            .is_some_and(|source| source.starts_with('.'))
                        {
                            TypeShape::Object
                        } else {
                            TypeShape::Indexable
                        };
                        // `oxc`'s `ImportDeclarationSpecifier` is three families: named,
                        // default and namespace. The facade answers them through three
                        // accessors, so all three register here.
                        for specifier in item.import_specifiers() {
                            if let Some(local) = specifier.local() {
                                self.shapes.types.insert(local, shape);
                            }
                        }
                        if let Some(local) = item.import_default() {
                            self.shapes.types.insert(local, shape);
                        }
                        if let Some(local) = item.import_namespace() {
                            self.shapes.types.insert(local, shape);
                        }
                    }
                    _ => {}
                }
                return;
            }
            if let Some(atom) = node.atom() {
                if let Some(item) = atom.class_item() {
                    self.class_item(&item);
                }
            }
        }
    }

    struct Values<'a> {
        source: &'a str,
        mask: &'a MaskView,
        shapes: DeclaredShapes,
        /// One entry per `PARAMETER` node on the walk, so a parameter written inside a
        /// **function type** (`(value: number) => number`) can be read from the walker's own
        /// events: the facade hands no `Parameter` for those (C9 kept `DeclaredShapes` on the
        /// `oxc` base for exactly this gap). `None` marks a parameter the facade-based
        /// `parameters` already answered.
        params: Vec<Option<ParameterFacts>>,
    }

    struct ParameterFacts {
        depth: usize,
        name: Option<String>,
        annotation_seen: bool,
    }

    impl Values<'_> {
        /// `visit_variable_declarator`: an annotated name reads its annotation, an unannotated
        /// one its initialiser, and neither answers `Unknown`.
        fn declarator(&mut self, declarator: &crate::syntax::ast::Declarator) {
            let Some(binding) = declarator.binding() else {
                return;
            };
            let BindingKind::Identifier { name, .. } = binding.kind() else {
                return;
            };
            let name = name.clone();
            let shape = match declarator.type_annotation() {
                Some(annotation) => shape_of_ty(&annotation, &self.shapes.types),
                None => declarator
                    .initializer()
                    .map(|initializer| shape_of_initialiser(&initializer))
                    .unwrap_or(TypeShape::Unknown),
            };
            self.shapes.values.insert(name, shape);
        }

        /// `visit_formal_parameter`: `oxc` requires a `BindingIdentifier` pattern whose
        /// `type_annotation` is `Some`; a default (`x: T = 1`) is an assignment pattern there
        /// and contributes nothing, and an unannotated parameter contributes nothing either.
        fn parameters(&mut self, parameters: crate::syntax::ast::Parameters) {
            for parameter in parameters {
                if parameter.default_value().is_some() {
                    continue;
                }
                // `oxc` keeps the rest parameter in `FormalParameters.rest`, outside the
                // `items` the `visit_formal_parameter` walk covers: `...rest: number[]` adds no
                // `values` entry there.
                if parameter.is_rest() {
                    continue;
                }
                let Some(binding) = parameter.binding() else {
                    continue;
                };
                let BindingKind::Identifier { name, .. } = binding.kind() else {
                    continue;
                };
                let name = name.clone();
                if let Some(annotation) = parameter.type_annotation() {
                    let shape = shape_of_ty(&annotation, &self.shapes.types);
                    self.shapes.values.insert(name, shape);
                }
            }
        }

        /// Is this node inside a function type? Its nearest type ancestor answers.
        fn inside_function_type(stack: &WalkStack<'_>) -> bool {
            stack
                .frames()
                .iter()
                .rev()
                .find_map(|frame| frame.node().ty())
                .is_some_and(|ty| ty.form() == TyForm::Function)
        }

        /// The stack position of the nearest `PARAMETER` ancestor, which is what ties an atom /
        /// type event to the parameter it belongs to.
        fn nearest_parameter_depth(stack: &WalkStack<'_>) -> Option<usize> {
            stack
                .frames()
                .iter()
                .rposition(|frame| frame.node().class() == WalkClass::Parameter)
        }

        /// `visit_formal_parameter` for a parameter written inside a **function type**: the
        /// `oxc` visitor reads `pattern: BindingIdentifier` and its `type_annotation`; the two
        /// walker events that carry those are the identifier atom and the first `TYPE` under the
        /// parameter.
        fn function_type_parameter(&mut self, stack: &WalkStack<'_>, node: &WalkNode) {
            let depth = Self::nearest_parameter_depth(stack);
            let Some(Some(facts)) = self.params.last_mut() else {
                return;
            };
            if depth != Some(facts.depth) {
                return;
            }
            if let Some(atom) = node.atom() {
                if facts.name.is_none() && matches!(atom.kind(), Some(AtomKind::Identifier)) {
                    facts.name = atom.identifier();
                }
            }
            if let Some(ty) = node.ty() {
                if facts.annotation_seen {
                    return;
                }
                facts.annotation_seen = true;
                let Some(name) = facts.name.clone() else {
                    return;
                };
                let shape = shape_of_ty(&ty, &self.shapes.types);
                self.shapes.values.insert(name, shape);
            }
        }

        /// `visit_class`'s field half: a `PropertyKey::StaticIdentifier` key with an annotation.
        fn class_field(&mut self, member: &Member, class: Option<String>) {
            let Some(class) = class else {
                return;
            };
            if member.class_element_kind() != ClassElementKind::Field {
                return;
            }
            let (Some(name), Some(annotation)) = (member.name(), member.type_annotation()) else {
                return;
            };
            let Some((start, end)) = member.name_span() else {
                return;
            };
            // A string / numeric / computed key is not `PropertyKey::StaticIdentifier` in the
            // `oxc` tree, so it never reaches the fields table. The written key of an identifier
            // is its own name and starts like one.
            let written = self.source.get(start..end).unwrap_or("");
            let first = written.chars().next();
            if written != name || !first.is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
            {
                return;
            }
            let shape = shape_of_ty(&annotation, &self.shapes.types);
            self.shapes
                .fields
                .entry(class)
                .or_default()
                .insert(name, shape);
        }
    }

    impl WalkVisitor for Values<'_> {
        fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            // Parameter bookkeeping is independent of the mask: the stack stays balanced even
            // for a node whose text the view blanked.
            if node.class() == WalkClass::Parameter {
                let inside = Self::inside_function_type(stack);
                self.params.push(inside.then(|| ParameterFacts {
                    depth: stack.depth(),
                    name: None,
                    annotation_seen: false,
                }));
            }
            if self.mask.fully_blanked(node.content_span()) {
                return;
            }
            self.function_type_parameter(stack, node);
            if let Some(item) = node.item() {
                match item.kind() {
                    ItemKind::LexicalDeclaration
                    | ItemKind::VariableDeclaration
                    | ItemKind::UsingDeclaration => {
                        for declarator in item.declarators() {
                            self.declarator(&declarator);
                        }
                    }
                    ItemKind::Function | ItemKind::ArktsFunction => {
                        self.parameters(item.parameters());
                    }
                    ItemKind::Statement => {
                        // `for (const k in xs)` / `for (const k of xs)`: `oxc` sees one
                        // `VariableDeclarator` whose id is `k` and whose init is `None`.
                        if let Some(StatementShape::ForIn(statement)) = item.statement_shape() {
                            if let Some(ForInTarget::Binding {
                                name: Some(name),
                                initializer,
                                ..
                            }) = statement.target()
                            {
                                let shape = initializer
                                    .map(|initializer| shape_of_initialiser(&initializer))
                                    .unwrap_or(TypeShape::Unknown);
                                self.shapes.values.insert(name, shape);
                            }
                        }
                    }
                    _ => {}
                }
                return;
            }
            if let Some(member) = node.member() {
                if matches!(
                    member.class_element_kind(),
                    ClassElementKind::Method
                        | ClassElementKind::Constructor
                        | ClassElementKind::Getter
                        | ClassElementKind::Setter
                        | ClassElementKind::CallSignature
                        | ClassElementKind::ConstructSignature
                ) {
                    self.parameters(member.parameters());
                }
                // The fields table is `class -> field`; an interface member's annotation is not
                // in the `oxc` base's table (`visit_class` only), so only a class-like owner
                // contributes.
                let class = stack.enclosing_class().and_then(|frame| {
                    let container = frame.container()?;
                    matches!(
                        container,
                        ContainerKind::Class | ContainerKind::Component | ContainerKind::Struct
                    )
                    .then(|| frame.node().item().and_then(|item| item.name()))
                    .flatten()
                });
                self.class_field(&member, class);
                return;
            }
            if let Some(atom) = node.atom() {
                match atom.kind() {
                    Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
                        if let Some(parts) = atom.function_parts() {
                            self.parameters(parts.parameters());
                        }
                    }
                    Some(AtomKind::ArrowFunction) => {
                        if let Some(parts) = atom.arrow_parts() {
                            for parameter in parts.params() {
                                let Some(binding) = parameter.binding() else {
                                    continue;
                                };
                                let BindingKind::Identifier { name, .. } = binding.kind() else {
                                    continue;
                                };
                                let name = name.clone();
                                if let Some(annotation) = parameter.type_annotation() {
                                    let shape = shape_of_ty(&annotation, &self.shapes.types);
                                    self.shapes.values.insert(name, shape);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        fn exit(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
            if node.class() == WalkClass::Parameter {
                self.params.pop();
            }
        }
    }

    let mut names = TypeNames {
        mask,
        shapes: DeclaredShapes::default(),
    };
    walk(tree, &mut names);
    let types = names.shapes.types;
    let mut values = Values {
        source,
        mask,
        shapes: DeclaredShapes {
            types,
            ..DeclaredShapes::default()
        },
        params: Vec::new(),
    };
    walk(tree, &mut values);
    values.shapes
}

/// `TSType::TSMappedType` — `{ [K in T]: U }` — is `Unknown` in the `oxc` arm
/// (`shape_of_type` has no `TSMappedType` arm). The facade folds the mapped object type into
/// `TyForm::Object`, so the distinction is read off the `Ty` handle's own node: an object type
/// whose subtree holds the grammar's `MAPPED_TYPE_CLAUSE` (`typescript.abnf:1170`,
/// `index_signature`'s mapped branch) is the mapped form.
///
/// **Boundary note**: this compares one L0 node kind (`crate::syntax::generated::SyntaxKind`) and
/// that is normally the facade's job (`src/syntax/mod.rs` rule 1). The facade was frozen for
/// this batch (its md5 `85fc2fff…`), so a dedicated `Ty::is_mapped_type()` accessor would have
/// reopened a closed write domain for one shape; the lead ruled the local read the lesser risk
/// (C10 裁定 ③, 2026-12-04). Remove it when the facade adds the accessor.
pub(in crate::build::stage::ets_checker) fn is_mapped_type(ty: &Ty) -> bool {
    let Some(head) = ty.head() else {
        return false;
    };
    // The mapped-type grammar batch gave `{ [K in T]: U }` its own `MAPPED_TYPE` node, so the
    // primary answer is now a kind test; the `OBJECT_TYPE` branch below stays for the two
    // spellings the old grammar produced (and for any view still written that way), so every
    // caller keeps the same answer without being touched.
    if head.raw().kind() == SyntaxKind::MAPPED_TYPE {
        return true;
    }
    if head.raw().kind() != SyntaxKind::OBJECT_TYPE {
        return false;
    }
    // Two spellings reach this node kind: the grammar's `mapped_type_clause` (never produced
    // for `{ [K in T]: U }` — `object_type` tries `property_signature` first and the computed
    // property wins) and that property-signature spelling, whose computed key's expression is
    // the `in` binary. Both mean the same type, `oxc`'s `TSMappedType`.
    let mapped_clause = head
        .raw()
        .descendants()
        .any(|node| node.kind() == SyntaxKind::MAPPED_TYPE_CLAUSE);
    let computed_in = head.raw().descendants().any(|node| {
        node.kind() == SyntaxKind::COMPUTED_PROPERTY_NAME
            && node
                .descendants_with_tokens()
                .any(|element| element.kind() == SyntaxKind::IN_KW)
    });
    mapped_clause || computed_in
}

/// `shape_of_type` over the restored typed tree: a union answers `Object` when any member is
/// one and `Indexable` only when every member is a sequence / indexable, an intersection is the
/// inline object type, and a lookup / conditional type answers `Unknown` (the `oxc` arm has no
/// shape for `T[K]` / `A extends B ? C : D` either).
fn shape_of_ty(ty: &Ty, types: &std::collections::HashMap<String, TypeShape>) -> TypeShape {
    shape_of_ty_tree(&ty.tree(), types)
}

fn shape_of_ty_tree(
    tree: &TyTree,
    types: &std::collections::HashMap<String, TypeShape>,
) -> TypeShape {
    match tree {
        TyTree::Array { .. } => TypeShape::Sequence,
        TyTree::Lookup { .. } => TypeShape::Unknown,
        TyTree::Intersection { .. } => TypeShape::Object,
        TyTree::Conditional { .. } => TypeShape::Unknown,
        TyTree::Union { .. } => {
            let shapes: Vec<TypeShape> = tree
                .union_terms()
                .iter()
                .map(|term| shape_of_ty_tree(term, types))
                .collect();
            if shapes.contains(&TypeShape::Object) {
                TypeShape::Object
            } else if shapes
                .iter()
                .all(|shape| matches!(shape, TypeShape::Sequence | TypeShape::Indexable))
            {
                TypeShape::Indexable
            } else {
                TypeShape::Unknown
            }
        }
        TyTree::Atom(ty) => shape_of_ty_atom(ty, types),
    }
}

/// The shape a type head declares, with the `oxc` arm's spellings: the predefined keywords, the
/// whitelisted generic names, `TYPED_ARRAY_NAMES`, this file's own types (else a library type,
/// which is indexable), and the inline object type.
fn shape_of_ty_atom(ty: &Ty, types: &std::collections::HashMap<String, TypeShape>) -> TypeShape {
    if is_mapped_type(ty) {
        return TypeShape::Unknown;
    }
    match ty.form() {
        TyForm::Predefined => match ty.name().as_deref() {
            Some("string" | "any" | "unknown" | "never") => TypeShape::Indexable,
            _ => TypeShape::Unknown,
        },
        // `webview.WebviewController`: a qualified name is a library type.
        TyForm::Nested => TypeShape::Indexable,
        TyForm::Identifier | TyForm::Generic => {
            let Some(name) = ty.name() else {
                return TypeShape::Unknown;
            };
            match name.as_str() {
                "Array" | "ReadonlyArray" | "ArrayLike" | "ConcatArray" | "Tuple" => {
                    TypeShape::Sequence
                }
                "Record" | "ReadonlyRecord" | "Map" | "ReadonlyMap" | "String" | "esObject" => {
                    TypeShape::Indexable
                }
                _ if crate::build::stage::arkts_linter::TYPED_ARRAY_NAMES
                    .contains(&name.as_str()) =>
                {
                    TypeShape::Sequence
                }
                _ => types.get(&name).copied().unwrap_or(TypeShape::Indexable),
            }
        }
        TyForm::Parenthesized => ty
            .inner_type()
            .map(|inner| shape_of_ty(&inner, types))
            .unwrap_or(TypeShape::Unknown),
        TyForm::Object => TypeShape::Object,
        TyForm::Tuple => TypeShape::Sequence,
        _ => TypeShape::Unknown,
    }
}

/// `shape_of_initialiser`: an array literal is a sequence, an object literal an object, a string
/// or a substitution-free template a string. Every other initialiser answers `Unknown`.
fn shape_of_initialiser(initializer: &Expr) -> TypeShape {
    let ExprTree::Atom(node) = initializer.tree() else {
        return TypeShape::Unknown;
    };
    let Some(atom) = atom_of_node(node.raw()) else {
        return TypeShape::Unknown;
    };
    match atom.kind() {
        Some(AtomKind::Array) => TypeShape::Sequence,
        Some(AtomKind::Object) => TypeShape::Object,
        Some(AtomKind::Literal(value)) => match value.class() {
            LiteralClass::String | LiteralClass::Template => TypeShape::Indexable,
            _ => TypeShape::Unknown,
        },
        _ => TypeShape::Unknown,
    }
}
