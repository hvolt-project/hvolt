//! C10 — the typed-runner for the type-node rules (`checker/type_rules.rs`).
//!
//! The `oxc` arm runs every rule through the single `impl Visit for Checker`
//! (`checker/dispatch.rs`). This module is the typed arm's dispatcher for the **type** family:
//! one [`walk`] over the typed tree, with the `oxc` visitor's questions answered from the facade
//! (`Ty` / `Item` / `Member` / `Parameter` / `Expr`) and, where the facade has no event, from the
//! walker's own node events.
//!
//! ## Which events answer which `visit_*`
//!
//! | `oxc` visitor | typed event |
//! |---|---|
//! | `visit_ts_type_annotation` | the annotation accessors (`Declarator`, `Member`, `Item`, arrow / function parts) and the `PARAMETER` events inside a function type |
//! | `visit_ts_construct_signature_declaration` / `visit_ts_call_signature_declaration` / `visit_ts_index_signature` | `Member::class_element_kind` |
//! | `visit_ts_conditional_type` / `visit_ts_indexed_access_type` / `visit_ts_type_query` / `visit_ts_type_reference` / `visit_ts_type_literal` / `visit_ts_constructor_type` / `visit_ts_symbol_keyword` / `visit_ts_mapped_type` | the `TYPE` event's restored [`TyTree`] and `TyForm` |
//! | `visit_ts_type_assertion` | an expression whose restored tree is a `TypeAssertion` prefix |
//! | `visit_ts_module_declaration` | `ItemKind::AmbientDeclaration` wrapping a namespace |
//!
//! ## Event granularity
//!
//! The facade restores a flattened expression / type chain, so one `TYPE` node is the whole
//! written type and its `_TYPE_HEAD` children are the operands. A `_TYPE_HEAD` event is therefore
//! skipped when its parent is the `TYPE` event (the parent fires the head's rule at the same
//! offset); a `_TYPE_HEAD` that is a union / intersection *member* has a non-`TYPE` parent and is
//! processed, exactly like the `TSType` node it stands for in the `oxc` tree.
//!
//! ## Masking
//!
//! `parser_view` blanks `build()` bodies (and the fallback view blanks every body), so the `oxc`
//! program does not contain those nodes at all. The same [`MaskView`] the C9 tables use decides
//! which typed nodes must be skipped; a blanked node's rules never run.
//!
//! ## What this module does not answer yet
//!
//! The expression, declaration, member and class rule families and the UI helpers are the other
//! halves of C10/C11; this runner dispatches only the type family and is compared only on the
//! codes those rules own.

use super::super::*;
use super::derived_tables::typed::MaskView;

use super::inference::TypeShape;
use crate::syntax::ast::{
    Argument, AtomKind, BinaryOp, BindingKind, CastOp, ClassElementKind, Expr, ExprTree, ItemKind,
    LiteralClass, PrefixOp, StatementShape, SuffixOp, Ty, TyForm, TyTailKind,
};
use crate::syntax::query::walk::{
    walk, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
};

/// Did the mask blank this node's whole content? Then the `oxc` program never parsed it.
fn masked(mask: &MaskView, node: &WalkNode) -> bool {
    mask.fully_blanked(node.content_span())
}

/// The `global` identifier of `declare global { … }`: the first identifier after the
/// `declare` keyword. The grammar keeps that form's body without a module declaration node, so
/// the keyword pair is read off the item's own bytes (a token's spelling is the one text use
/// `src/syntax` allows, and the `oxc` anchor is exactly this token's start).
fn global_identifier(source: &str, ambient: (usize, usize)) -> Option<usize> {
    let text = source.get(ambient.0..ambient.1)?;
    let rest = text.strip_prefix("declare")?;
    let skip = rest.len() - rest.trim_start().len();
    let offset = ambient.0 + "declare".len() + skip;
    let after = source.get(offset..)?;
    let word: String = after
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    (word == "global").then_some(offset)
}

/// The ambient `declare global` message: the one occurrence of the shared code `10505001`
/// this family owns.
const AMBIENT_GLOBAL: &str = "Augmentations for the global scope can only be directly nested in external modules or ambient module declarations.";

/// One parameter written inside a function type (`(value: number) => number`), remembered so the
/// first `TYPE` under it can be read as its annotation — the facade hands no `Parameter` for it.
struct ParamPending {
    depth: usize,
    seen_annotation: bool,
}

struct TypeRun<'c, 'a> {
    checker: &'c mut Checker<'a>,
    mask: MaskView,
    params: Vec<Option<ParamPending>>,
    /// The `build()` bodies a class entry established, in source coordinates. The expression
    /// half of the attribute rule filters on them, the same way the `oxc` arm compares its
    /// (view-coordinate, then mapped) start against the body range.
    ui_ranges: Vec<(usize, usize)>,
}

impl TypeRun<'_, '_> {
    fn lints(&self) -> bool {
        self.checker.lints
    }

    fn push(&mut self, code: &'static str, offset: usize, message: impl AsRef<str>) {
        self.checker
            .push("ERROR", code, offset, message.as_ref().to_string());
    }

    /// `visit_ts_type_annotation`: an annotation written `any` / `unknown` — the type itself, not
    /// a type that *contains* one (`Any[]`, `any | string` are other `TSType` shapes there).
    fn annotation(&mut self, annotation: Option<Ty>) {
        if !self.lints() {
            return;
        }
        let Some(ty) = annotation else {
            return;
        };
        if !ty.tails().is_empty() {
            return;
        }
        if ty.form() == TyForm::Predefined
            && matches!(ty.name().as_deref(), Some("any") | Some("unknown"))
        {
            self.push(
                "10605008",
                ty.span().0,
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
            );
        }
    }

    /// The type-node rules, one `TYPE` event at a time.
    fn type_rules(&mut self, ty: &Ty) {
        if !self.lints() {
            return;
        }
        let tails = ty.tails();
        if tails
            .iter()
            .any(|tail| tail.kind() == TyTailKind::Conditional)
        {
            // `A extends B ? C : D`: `oxc` anchors at the check type, which is the type's start.
            self.push(
                "10605022",
                ty.span().0,
                "Conditional types are not supported (arkts-no-conditional-types)",
            );
            return;
        }
        if tails.iter().any(|tail| tail.kind() == TyTailKind::Lookup) {
            // `T[K]`: `indexed_access_violation` anchors at the indexed type, i.e. the start.
            self.push(
                "10605028",
                ty.span().0,
                "Indexed access types are not supported (arkts-no-aliases-by-index)",
            );
            return;
        }
        match ty.form() {
            TyForm::TypeQuery => self.push(
                "10605060",
                ty.span().0,
                "\"typeof\" operator is allowed only in expression contexts (arkts-no-type-query)",
            ),
            TyForm::Constructor => self.push(
                "10605106",
                ty.span().0,
                "Constructor function type is not supported (arkts-no-ctor-signatures-funcs)",
            ),
            // The mapped-type grammar batch: `{ [K in T]: U }` is its own `MAPPED_TYPE` node and
            // `TyForm::Mapped`, so the row is decided by the form first; the `TyForm::Object`
            // guard behind it stays for the old object-type spelling (`is_mapped_type` still
            // answers true for it).
            TyForm::Mapped => self.push(
                "10605083",
                ty.span().0,
                "Mapped type expression is not supported (arkts-no-mapped-types)",
            ),
            TyForm::Object if super::derived_tables::typed::is_mapped_type(ty) => self.push(
                "10605083",
                ty.span().0,
                "Mapped type expression is not supported (arkts-no-mapped-types)",
            ),
            TyForm::Object => self.push(
                "10605040",
                ty.span().0,
                "Object literals cannot be used as type declarations (arkts-no-obj-literals-as-types)",
            ),
            TyForm::Predefined => {
                if ty.name().as_deref() == Some("symbol") {
                    self.push(
                        "10605002",
                        ty.span().0,
                        "\"Symbol()\" API is not supported (arkts-no-symbol)",
                    );
                }
            }
            TyForm::Identifier | TyForm::Generic => {
                if let Some(name) = ty.name() {
                    if UNSUPPORTED_UTILITY_TYPES.contains(&name.as_str()) {
                        self.push(
                            "10605138",
                            ty.span().0,
                            "Some of utility types are not supported (arkts-no-utility-types)",
                        );
                    }
                }
            }
            _ => {}
        }
    }

    /// `visit_ts_type_assertion` (`<T>x`): the restored prefix, at the expression's start.
    fn assertion(&mut self, expr: &Expr) {
        if !self.lints() {
            return;
        }
        match expr.tree() {
            ExprTree::Prefix(prefix) if prefix.operator() == PrefixOp::TypeAssertion => self.push(
                "10605053",
                expr.span().0,
                "Only \"as T\" syntax is supported for type casts (arkts-as-casts)",
            ),
            _ => {}
        }
    }

    fn inside_function_type(stack: &WalkStack<'_>) -> bool {
        stack
            .frames()
            .iter()
            .rev()
            .find_map(|frame| frame.node().ty())
            .is_some_and(|ty| ty.form() == TyForm::Function)
    }

    fn nearest_parameter_depth(stack: &WalkStack<'_>) -> Option<usize> {
        stack
            .frames()
            .iter()
            .rposition(|frame| frame.node().class() == WalkClass::Parameter)
    }

    /// The parameter annotations of a function / method / arrow / object-literal method.
    fn parameters(&mut self, parameters: crate::syntax::ast::Parameters) {
        for parameter in parameters {
            self.remember_class_type(parameter.binding(), parameter.type_annotation());
            self.annotation(parameter.type_annotation());
        }
    }

    fn items(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        let Some(item) = node.item() else {
            return;
        };
        self.declaration_rules(&item, stack);
        if matches!(
            item.kind(),
            ItemKind::Class | ItemKind::Component | ItemKind::Struct
        ) {
            self.class_rule(&item, stack);
        }
        match item.kind() {
            ItemKind::LexicalDeclaration
            | ItemKind::VariableDeclaration
            | ItemKind::UsingDeclaration => {
                for declarator in item.declarators() {
                    self.declarator_state(&declarator);
                    self.annotation(declarator.type_annotation());
                }
            }
            ItemKind::Function | ItemKind::ArktsFunction => {
                self.parameters(item.parameters());
                self.annotation(item.return_type());
            }
            ItemKind::AmbientDeclaration => {
                // `declare module …` / `declare namespace …` carry the module declaration as
                // their own declaration; `declare global { … }` has no inner declaration (the
                // grammar writes only its block), which is what tells the two forms apart.
                if !self.lints() {
                    return;
                }
                match item.declaration() {
                    Some(inner) if inner.kind() == ItemKind::Namespace => self.push(
                        "10605128",
                        item.span().0,
                        "Ambient module declaration is not supported (arkts-no-ambient-decls)",
                    ),
                    Some(_) => {}
                    None => {
                        self.push(
                            "10605128",
                            item.span().0,
                            "Ambient module declaration is not supported (arkts-no-ambient-decls)",
                        );
                        // `declare global { … }`: `oxc` anchors the augmentation note at the
                        // `global` identifier (2:9 of `fixtures/ts-declare-global`).
                        if let Some(offset) = global_identifier(self.checker.source, item.span()) {
                            self.push("10505001", offset, AMBIENT_GLOBAL);
                        }
                    }
                }
            }
            ItemKind::Interface => {
                self.interface_members(&item);
            }
            ItemKind::Import => {
                self.import_state(&item);
                self.import_rule(&item);
            }
            ItemKind::Statement => {
                // `catch (e: any)`: the annotation lives on the try statement's handler; the
                // `CATCH_CLAUSE` node the walker also visits carries no shape of its own.
                if let Some(StatementShape::Try(statement)) = item.statement_shape() {
                    if let Some(handler) = statement.handler() {
                        self.annotation(handler.parameter_type());
                    }
                }
            }
            _ => {}
        }
    }

    /// `visit_ts_call_signature_declaration` / `visit_ts_construct_signature_declaration`: the
    /// grammar spells an interface member as a `PROPERTY_SIGNATURE` plus a sibling
    /// `CALL_SIGNATURE`, so the facade's joined member is the reader — a call signature is the
    /// joined member with no name half, a construct signature is a method named `new` (TS grammar:
    /// an interface member `new (…)` *is* the construct signature; a method named `new` is only
    /// writable in quotes there).
    fn interface_members(&mut self, item: &crate::syntax::ast::Item) {
        for member in item.members() {
            if !self.lints() {
                return;
            }
            match member.class_element_kind() {
                ClassElementKind::ConstructSignature => self.push(
                    "10605027",
                    member.span().0,
                    "Construct signatures are not supported in interfaces (arkts-no-ctor-signatures-iface)",
                ),
                ClassElementKind::CallSignature => self.push(
                    "10605014",
                    member.span().0,
                    "Use \"class\" instead of a type with call signature (arkts-no-call-signatures)",
                ),
                ClassElementKind::Method
                    if member.is_method() && member.name().as_deref() == Some("new") =>
                {
                    self.push(
                        "10605027",
                        member.span().0,
                        "Construct signatures are not supported in interfaces (arkts-no-ctor-signatures-iface)",
                    )
                }
                _ => {}
            }
        }
    }

    fn members(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        let Some(member) = node.member() else {
            return;
        };
        // `visit_property_definition` is a class member rule; an interface property signature is
        // a different `oxc` node and never reaches it.
        let class_owner = stack
            .frames()
            .iter()
            .rev()
            .find(|frame| {
                frame
                    .container()
                    .is_some_and(|container| container.is_class_like())
            })
            .and_then(|frame| frame.container());
        if member.class_element_kind() == ClassElementKind::Field
            && matches!(
                class_owner,
                Some(ContainerKind::Class | ContainerKind::Component | ContainerKind::Struct)
            )
        {
            self.property_definition_rule(&member, stack);
        }
        if self.lints() && member.class_element_kind() == ClassElementKind::IndexSignature {
            self.push(
                "10605017",
                member.span().0,
                "Indexed signatures are not supported (arkts-no-indexed-signatures)",
            );
        }
        self.parameters(member.parameters());
        self.member_declaration_rules(&member);
        match member.class_element_kind() {
            ClassElementKind::Field
            | ClassElementKind::IndexSignature
            | ClassElementKind::EnumMember => self.annotation(member.type_annotation()),
            _ => self.annotation(member.return_type()),
        }
    }

    fn atoms(&mut self, node: &WalkNode) {
        let Some(atom) = node.atom() else {
            return;
        };
        match atom.kind() {
            Some(AtomKind::ArrowFunction) => {
                if let Some(parts) = atom.arrow_parts() {
                    for parameter in parts.params() {
                        self.remember_class_type(parameter.binding(), parameter.type_annotation());
                        self.annotation(parameter.type_annotation());
                    }
                    self.annotation(parts.return_type());
                }
            }
            Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
                if let Some(parts) = atom.function_parts() {
                    self.parameters(parts.parameters());
                    self.annotation(parts.return_type());
                }
            }
            Some(AtomKind::Object) => {
                // Object-literal methods are not `Member`s; their signatures are read here.
                for entry in atom.object_entries() {
                    if let Some(parts) = entry.function_parts() {
                        self.parameters(parts.parameters());
                        self.annotation(parts.return_type());
                    }
                }
            }
            _ => {}
        }
    }

    fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        if node.class() == WalkClass::Parameter {
            let inside = Self::inside_function_type(stack);
            self.params.push(inside.then(|| ParamPending {
                depth: stack.depth(),
                seen_annotation: false,
            }));
        }
        if masked(&self.mask, node) {
            return;
        }
        // The annotation of a parameter written inside a function type: the first `TYPE` under
        // the parameter is that annotation.
        let depth = Self::nearest_parameter_depth(stack);
        if let Some(Some(pending)) = self.params.last_mut() {
            if depth == Some(pending.depth) {
                if let Some(ty) = node.ty() {
                    if !pending.seen_annotation {
                        pending.seen_annotation = true;
                        self.annotation(Some(ty));
                    }
                }
            }
        }
        match node.class() {
            WalkClass::Declaration | WalkClass::Statement => self.items(node, stack),
            WalkClass::ClassMember => self.members(node, stack),
            WalkClass::Expression => {
                // A computed property name inside an object *type* is the mapped-type spelling
                // `{ [K in T]: U }`; the `oxc` visitor never walks it as an expression, so the
                // expression rules must not judge it either.
                let in_type = stack
                    .frames()
                    .iter()
                    .any(|frame| frame.node().class() == WalkClass::Type);
                if in_type {
                    return;
                }
                if let Some(atom) = node.atom() {
                    self.atoms(node);
                    self.atom_rules(&atom, stack);
                    self.expression_declaration_rules(&atom);
                    if let Some(item) = atom.class_item() {
                        self.class_rule(&item, stack);
                    }
                }
                if let Some(expr) = node.expr() {
                    self.assertion(&expr);
                    let tree = expr.tree();
                    self.tree_rules(&tree, &expr, stack);
                    self.ui_expression_attributes(&tree);
                }
            }
            WalkClass::Type
                if !stack
                    .parent()
                    .is_some_and(|parent| parent.class() == WalkClass::Type) =>
            {
                if let Some(ty) = node.ty() {
                    self.type_rules(&ty);
                }
            }
            _ => {}
        }
    }

    fn exit(&mut self, node: &WalkNode) {
        if node.class() == WalkClass::Parameter {
            self.params.pop();
        }
    }
}

impl WalkVisitor for TypeRun<'_, '_> {
    fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        TypeRun::enter(self, node, stack);
    }

    fn exit(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
        TypeRun::exit(self, node);
    }
}

/// Run the type-rule family on the typed tree of `source`. `false` when the tree is unavailable
/// (parse failure or a non-empty recovery list) — never read as "no violation".
pub(crate) fn run(checker: &mut Checker<'_>, source: &str, view: &str) -> bool {
    let Ok(tree) = crate::syntax::ast::SyntaxTree::parse(source) else {
        return false;
    };
    if !tree.errors().is_empty() {
        return false;
    }
    let mut run = TypeRun {
        checker,
        mask: MaskView::new(source, view),
        params: Vec::new(),
        ui_ranges: Vec::new(),
    };
    walk(&tree, &mut run);
    true
}

#[cfg(all(test, feature = "syntax"))]
mod tests;

// ---------------------------------------------------------------- expressions (C10 round 2)
//
// The `oxc` expression rules judge one `Expression` node each. The typed tree hands one
// `EXPRESSION` event per written chain, so this half descends the restored [`ExprTree`] and runs
// each rule at the sub-expression it belongs to. Children written as their own `EXPRESSION` node
// (call arguments, an assignment's right side, a ternary branch, the operand a cast/prefix wraps)
// are visited as events of their own and are **not** descended into here — doing both would
// report each of them twice.

/// One object-literal entry, as the literal judges read it.
struct EntryFacts {
    key: Option<String>,
    key_start: Option<usize>,
    value: Option<Expr>,
    span: (usize, usize),
    spread: bool,
}

impl TypeRun<'_, '_> {
    fn atom(tree: &ExprTree) -> Option<crate::syntax::ast::Atom> {
        tree.atom()
    }

    /// The literal spelling `oxc` reports in a type error, for a literal expression only.
    fn literal_spelling(tree: &ExprTree) -> Option<&'static str> {
        let atom = Self::atom(tree)?;
        match atom.literal_class() {
            Some(LiteralClass::String) | Some(LiteralClass::Template) => Some("string"),
            Some(LiteralClass::Number) => Some("number"),
            Some(LiteralClass::Boolean) => Some("boolean"),
            _ => None,
        }
    }

    fn identifier(tree: &ExprTree) -> Option<String> {
        let atom = Self::atom(tree)?;
        atom.identifier()
    }

    /// `{ a: 1 }` entries, keyed for the literal judges. Only a static identifier key reaches
    /// them, exactly like the `oxc` arm's `PropertyKey::StaticIdentifier` test.
    fn object_entries(&self, atom: &crate::syntax::ast::Atom) -> Vec<EntryFacts> {
        atom.object_entries()
            .iter()
            .map(|entry| {
                let key = entry.key_text();
                let key_start = entry.key_span().map(|span| span.0);
                let identifier_key = match (key.as_deref(), entry.key_span()) {
                    (Some(name), Some((start, end))) => {
                        !entry.computed()
                            && self
                                .checker
                                .source
                                .get(start..end)
                                .is_some_and(|text| text == name)
                    }
                    _ => false,
                };
                EntryFacts {
                    key: key.filter(|_| identifier_key),
                    key_start: key_start.filter(|_| identifier_key),
                    value: entry.value(),
                    span: entry.span(),
                    spread: entry.is_spread(),
                }
            })
            .collect()
    }

    /// `object_literal_violations`, typed: only the three literal families are compared, and only
    /// when the declared member type is one of them.
    fn literal_violations(
        entries: &[EntryFacts],
        expected: &std::collections::HashMap<String, String>,
    ) -> Vec<(usize, String)> {
        let mut found = Vec::new();
        for entry in entries {
            let (Some(key), Some(value), Some(key_start)) =
                (&entry.key, &entry.value, entry.key_start)
            else {
                continue;
            };
            let Some(wanted) = expected.get(key) else {
                continue;
            };
            if !matches!(wanted.as_str(), "number" | "string" | "boolean") {
                continue;
            }
            let Some(found_spelling) = Self::literal_spelling(&value.tree()) else {
                continue;
            };
            if found_spelling != wanted {
                found.push((
                    key_start,
                    trace_rule(
                        "L13145",
                        format!("Type '{found_spelling}' is not assignable to type '{wanted}'."),
                    ),
                ));
            }
        }
        found
    }

    /// `Checker::current_class`: the nearest enclosing class-like container that carries a name.
    fn current_class(&self, stack: &WalkStack<'_>) -> Option<String> {
        stack
            .frames()
            .iter()
            .rev()
            .filter(|frame| {
                frame
                    .container()
                    .is_some_and(|container| container.is_class_like())
            })
            .find_map(|frame| frame.node().item().and_then(|item| item.name()))
    }

    /// `Checker::receiver_shape` over the restored tree: the declaration tables answer it, and a
    /// shape the tables do not know stays `Unknown` (not judged).
    fn receiver_shape(&self, tree: &ExprTree, stack: &WalkStack<'_>) -> TypeShape {
        match tree {
            ExprTree::Suffix(suffix)
                if suffix.operator() == SuffixOp::Member
                    && suffix
                        .base()
                        .atom()
                        .is_some_and(|atom| atom.kind() == Some(AtomKind::This)) =>
            {
                let Some(field) = suffix.member_name() else {
                    return TypeShape::Unknown;
                };
                let own = self
                    .current_class(stack)
                    .and_then(|class| self.checker.shapes.fields.get(&class))
                    .and_then(|fields| fields.get(&field));
                own.or_else(|| {
                    self.checker
                        .shapes
                        .fields
                        .values()
                        .find_map(|fields| fields.get(&field))
                })
                .copied()
                .unwrap_or(TypeShape::Unknown)
            }
            ExprTree::Atom(_) => {
                let Some(atom) = Self::atom(tree) else {
                    return TypeShape::Unknown;
                };
                match atom.kind() {
                    Some(AtomKind::Identifier) => atom
                        .identifier()
                        .and_then(|name| self.checker.shapes.values.get(&name).copied())
                        .unwrap_or(TypeShape::Unknown),
                    Some(AtomKind::Literal(_)) => match atom.literal_class() {
                        Some(LiteralClass::String) | Some(LiteralClass::Template) => {
                            TypeShape::Indexable
                        }
                        _ => TypeShape::Unknown,
                    },
                    Some(AtomKind::Array) => TypeShape::Sequence,
                    Some(AtomKind::Parenthesized) => atom
                        .parenthesized()
                        .map(|inner| self.receiver_shape(&inner.tree(), stack))
                        .unwrap_or(TypeShape::Unknown),
                    Some(AtomKind::New) => atom
                        .new_parts()
                        .and_then(|parts| parts.callee())
                        .and_then(|callee| callee.identifier())
                        .and_then(|name| self.checker.shapes.types.get(&name).copied())
                        .unwrap_or(TypeShape::Unknown),
                    _ => TypeShape::Unknown,
                }
            }
            _ => TypeShape::Unknown,
        }
    }

    /// `Checker::data_fields`: the decorated fields of every enclosing class, outermost first
    /// (`r_visit_class` pushes on entry and truncates on exit; the stack mirrors that).
    fn data_fields(&self, stack: &WalkStack<'_>) -> Vec<(String, &'static str)> {
        let mut fields = Vec::new();
        if !self.checker.lints {
            return fields;
        }
        for frame in stack.frames() {
            if !frame
                .container()
                .is_some_and(|container| container.is_class_like())
            {
                continue;
            }
            let Some(item) = frame.node().item() else {
                continue;
            };
            for member in item.members() {
                if member.class_element_kind() != ClassElementKind::Field {
                    continue;
                }
                if member.decorators().next().is_none() {
                    continue;
                }
                let (Some(name), Some(annotation)) = (member.name(), member.type_annotation())
                else {
                    continue;
                };
                let display = match annotation.form() {
                    TyForm::Predefined => match annotation.name().as_deref() {
                        Some("number") => "Number",
                        Some("string") => "String",
                        Some("boolean") => "Boolean",
                        _ => continue,
                    },
                    _ => continue,
                };
                fields.push((name, display));
            }
        }
        fields
    }

    /// The primitive a return annotation spells.
    fn primitive_return_spelling(annotation: &Ty) -> Option<String> {
        if !annotation.tails().is_empty() {
            return None;
        }
        if annotation.form() != TyForm::Predefined {
            return None;
        }
        match annotation.name().as_deref() {
            Some("number") => Some("number".to_string()),
            Some("string") => Some("string".to_string()),
            Some("boolean") => Some("boolean".to_string()),
            _ => None,
        }
    }

    fn annotation_return_type(annotation: &Ty) -> Option<String> {
        if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
            if let Some(name) = annotation.name() {
                return Some(name);
            }
        }
        let text = annotation.text().trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    /// `r_visit_function` sets `return_type` and `return_spelling`; `r_visit_method_definition`
    /// only the spelled primitive (and only when it wrote an annotation); an arrow changes
    /// neither. A function without an annotation resets the spelling to `None` but leaves the
    /// return type of an enclosing function in place.
    ///
    /// A method's declared return type still answers for the literal it returns: `oxc`'s
    /// `r_visit_method_definition` says so ("A method's declared return type answers for a literal
    /// it returns, the same way a function's does", `declaration_rules.rs:598-604`), and the
    /// reference does not report `return { … }` in `static isClickEffect(): ClickEffect`
    /// (`fixtures/configuration-page` 138:12) although `ClickEffect` is an SDK type — the
    /// annotation is the context type whether or not this file declares it. Reading only
    /// `ContainerKind::Function` here threw that answer away, and `return_rule` judged every
    /// annotated method's `return { … }` an untyped literal (`10605038`).
    fn return_state(&self, stack: &WalkStack<'_>) -> (Option<String>, Option<String>) {
        let mut return_type = None;
        for frame in stack.frames().iter().rev() {
            match frame.container() {
                Some(ContainerKind::Function) => {
                    let annotation = match frame.node().item() {
                        Some(item) => item.return_type(),
                        None => frame
                            .node()
                            .atom()
                            .and_then(|atom| atom.function_parts())
                            .and_then(|parts| parts.return_type()),
                    };
                    if let Some(annotation) = annotation {
                        return_type = Self::annotation_return_type(&annotation);
                        break;
                    }
                }
                Some(ContainerKind::Method) => {
                    let annotation = frame
                        .node()
                        .member()
                        .and_then(|member| member.return_type());
                    if let Some(annotation) = annotation {
                        return_type = Self::annotation_return_type(&annotation);
                        break;
                    }
                }
                _ => {}
            }
        }
        let mut spelling = None;
        for frame in stack.frames().iter().rev() {
            match frame.container() {
                Some(ContainerKind::Function) => {
                    let annotation = match frame.node().item() {
                        Some(item) => item.return_type(),
                        None => frame
                            .node()
                            .atom()
                            .and_then(|atom| atom.function_parts())
                            .and_then(|parts| parts.return_type()),
                    };
                    spelling = annotation
                        .as_ref()
                        .and_then(Self::primitive_return_spelling);
                    break;
                }
                Some(ContainerKind::Method)
                | Some(ContainerKind::Constructor)
                | Some(ContainerKind::Getter)
                | Some(ContainerKind::Setter) => {
                    let annotation = frame
                        .node()
                        .member()
                        .and_then(|member| member.return_type());
                    if let Some(annotation) = annotation {
                        spelling = Self::primitive_return_spelling(&annotation);
                        break;
                    }
                }
                _ => {}
            }
        }
        (return_type, spelling)
    }

    fn method_depth(&self, stack: &WalkStack<'_>) -> usize {
        stack
            .frames()
            .iter()
            .filter(|frame| {
                matches!(
                    frame.container(),
                    Some(
                        ContainerKind::Method
                            | ContainerKind::Constructor
                            | ContainerKind::Getter
                            | ContainerKind::Setter
                    )
                )
            })
            .count()
    }

    // ------------------------------------------------------------ one rule each

    /// `r_visit_binary_expression`: `arkts-no-in` (10605066).
    fn binary_rule(&mut self, binary: &crate::syntax::ast::BinaryExpression) {
        if !self.checker.lints || binary.operator() != BinaryOp::In {
            return;
        }
        let from = binary.left().span().1;
        let to = binary.right().span().0;
        let window = self.checker.source.get(from..to).unwrap_or("");
        let at = window.find("in").map(|found| from + found).unwrap_or(from);
        self.push(
            "10605066",
            at,
            "\"in\" operator is not supported (arkts-no-in)",
        );
    }

    /// `r_visit_computed_member_expression`: `arkts-no-props-by-index` (10605029).
    fn subscript_rule(
        &mut self,
        suffix: &crate::syntax::ast::SuffixExpression,
        stack: &WalkStack<'_>,
    ) {
        let base = suffix.base();
        let head = &self.checker.source[..base.span().0];
        if !head.trim_end().ends_with("delete")
            && self.receiver_shape(base, stack) == TypeShape::Object
        {
            self.push(
                "10605029",
                base.span().0,
                "Indexed access is not supported for fields (arkts-no-props-by-index)",
            );
        }
    }

    /// `r_visit_private_field_expression`: `arkts-no-private-identifiers` (10605003).
    fn private_rule(&mut self, suffix: &crate::syntax::ast::SuffixExpression) {
        if !self.checker.lints || !suffix.is_private_name() {
            return;
        }
        let start = suffix.node().start();
        let text = suffix.node().text();
        let at = text.find('#').map(|found| start + found).unwrap_or(start);
        self.push(
            "10605003",
            at,
            "Private \"#\" identifiers are not supported (arkts-no-private-identifiers)",
        );
    }

    /// `r_visit_assignment_expression`.
    fn assign_rule(&mut self, assign: &crate::syntax::ast::AssignmentExpression) {
        let left = assign.left();
        if let Some((_, _, property)) = member_parts_of(left) {
            self.checker.assignment_targets.insert(property);
        }
        if self.checker.lints {
            // `Animal.prototype.extra = 1`: at the `prototype`; the missing member at the target.
            if let Some((base, member, member_start)) = member_parts_of(left) {
                if let Some((constructor_tree, prototype, prototype_start)) = member_parts_of(base)
                {
                    if prototype == "prototype" {
                        if let Some(constructor) = Self::identifier(constructor_tree) {
                            self.push(
                                "10605136",
                                prototype_start,
                                "Prototype assignment is not supported (arkts-no-prototype-assignment)",
                            );
                            let known = self
                                .checker
                                .members
                                .get(constructor.as_str())
                                .is_some_and(|members| members.contains(member.as_str()));
                            if !known {
                                self.push(
                                    "10505001",
                                    member_start,
                                    trace_rule(
                                        "L8277",
                                        format!(
                                            "Property '{member}' does not exist on type '{constructor}'."
                                        ),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        if self.checker.lints {
            if let Some(target) = Self::identifier(left) {
                let numeric = self.checker.primitives.get(&target) == Some(&"number")
                    || self.checker.inferred_numbers.contains(&target);
                let found = Self::literal_spelling(&assign.right().clone());
                if numeric && found == Some("string") {
                    self.push(
                        "10505001",
                        left.span().0,
                        "Type 'string' is not assignable to type 'number'.",
                    );
                }
                if let Some(members) = self.checker.union_types.get(&target).cloned() {
                    let found = found.unwrap_or("");
                    if !found.is_empty() && !members.iter().any(|member| member == found) {
                        let mut spelled = members.clone();
                        spelled.reverse();
                        self.push(
                            "10505001",
                            left.span().0,
                            trace_rule(
                                "L8317",
                                format!(
                                    "Type '{found}' is not assignable to type '{}'.",
                                    spelled.join(" | ")
                                ),
                            ),
                        );
                    }
                }
            }
        }
    }

    /// `r_visit_ts_as_expression` (`x as T`).
    fn cast_rule(&mut self, cast: &crate::syntax::ast::CastExpression) {
        if cast.operator() != CastOp::As {
            return;
        }
        let Some(annotation) = cast.cast_type() else {
            return;
        };
        // `judge_conversion`: the reference leaves it outside the `lints` gate, so a `.ts` file
        // draws it too.
        let found = Self::literal_spelling(cast.operand());
        let wanted = if annotation.form() == TyForm::Predefined {
            match annotation.name().as_deref() {
                Some("number") => Some("number"),
                Some("string") => Some("string"),
                Some("boolean") => Some("boolean"),
                _ => None,
            }
        } else {
            None
        };
        if let (Some(found), Some(wanted)) = (found, wanted) {
            if found != wanted {
                self.push(
                    "10505001",
                    cast.operand().span().0,
                    format!("Conversion of type '{found}' to type '{wanted}' may be a mistake because neither type sufficiently overlaps with the other. If this was intentional, convert the expression to 'unknown' first."),
                );
            }
        }
        if !self.checker.lints {
            return;
        }
        self.annotation(Some(annotation.clone()));
        if annotation.tails().is_empty() && annotation.text().trim() == "const" {
            let after = cast.operand().span().1;
            let offset = self
                .checker
                .source
                .get(after..)
                .and_then(|rest| rest.find("as"))
                .map(|at| after + at)
                .unwrap_or(after);
            self.push(
                "10605142",
                offset,
                "\"as const\" assertions are not supported (arkts-no-as-const)",
            );
            if let Some(atom) = Self::atom(cast.operand()) {
                if atom.kind() == Some(AtomKind::Object) {
                    self.push(
                        "10605038",
                        atom.span().0,
                        "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)",
                    );
                }
            }
        }
    }

    /// `r_visit_unary_expression`: `arkts-no-delete` (10605059).
    fn prefix_rule(&mut self, prefix: &crate::syntax::ast::PrefixExpression, expr: &Expr) {
        if self.checker.lints && prefix.operator() == PrefixOp::Delete {
            self.push(
                "10605059",
                expr.span().0,
                "\"delete\" operator is not supported (arkts-no-delete)",
            );
        }
    }

    /// `r_visit_static_member_expression`, for `base.name`.
    fn member_rule(
        &mut self,
        base: &ExprTree,
        name: &str,
        property_start: usize,
        stack: &WalkStack<'_>,
    ) {
        // Nested instance members (`outer.inner.notThere`).
        if self.checker.lints {
            if let Some((inner_base, inner_name, _)) = member_parts_of(base) {
                if let Some(root) = Self::identifier(inner_base) {
                    if let Some(root_class) = self.checker.instances.get(&root).cloned() {
                        let inner_type = self
                            .checker
                            .class_member_types
                            .get(&root_class)
                            .and_then(|fields| fields.get(inner_name.as_str()))
                            .cloned();
                        if let Some(inner_type) = inner_type {
                            let known = self.checker.extended_classes.contains(&inner_type)
                                || self
                                    .checker
                                    .members
                                    .get(&inner_type)
                                    .map(|set| set.is_empty() || set.contains(name))
                                    .unwrap_or(true);
                            if !known {
                                self.push(
                                    "10505001",
                                    property_start,
                                    trace_rule(
                                        "L8069",
                                        format!(
                                            "Property '{name}' does not exist on type '{inner_type}'."
                                        ),
                                    ),
                                );
                                if let Some(binding) =
                                    self.checker.unannotated_binding_at(property_start)
                                {
                                    self.push(
                                        "10605008",
                                        binding,
                                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // A member the instance does not have.
        if self.checker.lints {
            if let Some(local) = Self::identifier(base) {
                if let Some(class) = self.checker.instances.get(&local).cloned() {
                    let known = self.checker.extended_classes.contains(&class)
                        || self
                            .checker
                            .members
                            .get(&class)
                            .map(|set| set.is_empty() || set.contains(name))
                            .unwrap_or(true);
                    if !known {
                        self.push(
                            "10505001",
                            property_start,
                            trace_rule(
                                "L8108",
                                format!("Property '{name}' does not exist on type '{class}'."),
                            ),
                        );
                        if let Some(binding) = self.checker.unannotated_binding_at(property_start) {
                            self.push(
                                "10605008",
                                binding,
                                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                            );
                        }
                    }
                }
            }
        }
        // `<Class>.prototype`.
        if self.checker.lints && name == "prototype" {
            if let Some(constructor) = Self::identifier(base) {
                if self.checker.class_names.contains(constructor.as_str()) {
                    self.push(
                        "10605136",
                        property_start,
                        "Prototype assignment is not supported (arkts-no-prototype-assignment)",
                    );
                }
            }
        }
        // `util.AutoFinalizer`.
        if let Some(object) = Self::identifier(base) {
            if let Some(request) = self
                .checker
                .default_system_imports
                .get(object.as_str())
                .filter(|_| !self.checker.shadowed_imports.contains(object.as_str()))
                .cloned()
            {
                if system_module_has_value(&request, name) == Some(false) {
                    self.push(
                        "10505001",
                        property_start,
                        trace_rule(
                            "L8153",
                            format!("Property '{name}' does not exist on type 'typeof {object}'."),
                        ),
                    );
                    if let Some(binding) = self.checker.unannotated_binding_at(property_start) {
                        self.push(
                            "10605008",
                            binding,
                            "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                        );
                    }
                }
            }
        }
        if self.checker.lints {
            if let Some(element) = Self::identifier(base)
                .and_then(|object| self.checker.array_elements.get(&object).cloned())
            {
                if !ARRAY_MEMBERS.contains(&name) {
                    self.push(
                        "10505001",
                        property_start,
                        trace_rule(
                            "L8186",
                            format!("Property '{name}' does not exist on type '{element}[]'."),
                        ),
                    );
                }
            }
            if let Some(class) = Self::identifier(base)
                .and_then(|object| self.checker.class_locals.get(&object).cloned())
            {
                if self.checker.assignment_targets.contains(&property_start) {
                    return;
                }
                let base_name = class.split('<').next().unwrap_or(&class).to_string();
                if let Some(members) = self.checker.members.get(&base_name) {
                    if !members.is_empty() && !members.contains(name) {
                        self.push(
                            "10505001",
                            property_start,
                            trace_rule(
                                "L8216",
                                format!("Property '{name}' does not exist on type '{class}'."),
                            ),
                        );
                        self.push(
                            "10505001",
                            property_start,
                            trace_rule(
                                "L8222",
                                format!("Property '{name}' does not exist on type '{class}'."),
                            ),
                        );
                    }
                }
            }
            if let Some(kind) = Self::identifier(base)
                .and_then(|object| self.checker.primitives.get(&object).copied())
            {
                if primitive_has_member(kind, name) == Some(false) {
                    self.push(
                        "10505001",
                        property_start,
                        trace_rule(
                            "L8234",
                            format!("Property '{name}' does not exist on type '{kind}'."),
                        ),
                    );
                }
            }
        }
        let _ = (stack, self.method_depth(stack));
    }

    /// `r_visit_expression`'s `this.<decorated field>(…)` half.
    fn this_field_call(&mut self, callee: &ExprTree, stack: &WalkStack<'_>) {
        let Some((base, name, property_start)) = member_parts_of(callee) else {
            return;
        };
        if !base
            .atom()
            .is_some_and(|atom| atom.kind() == Some(AtomKind::This))
        {
            return;
        }
        let fields = self.data_fields(stack);
        if let Some((_, display)) = fields.iter().find(|(field, _)| *field == name) {
            self.push(
                "10505001",
                property_start,
                format!(
                    "This expression is not callable. Type '{display}' has no call signatures."
                ),
            );
        }
    }

    /// `r_visit_call_expression`.
    fn call_rule(&mut self, suffix: &crate::syntax::ast::SuffixExpression, stack: &WalkStack<'_>) {
        // `` tag`x` `` is a `TaggedTemplateExpression` for `oxc`; the typed grammar puts the
        // template under `CALL_EXPRESSION > TEMPLATE_STRING`, so the call rules stop here.
        if suffix.call_form() == Some(crate::syntax::ast::CallForm::TaggedTemplate) {
            return;
        }
        let callee = suffix.base();
        let arguments = suffix.arguments();
        let argument_count = arguments.len();
        let call_end = self.checker.source[..suffix.node().end().min(self.checker.source.len())]
            .trim_end()
            .len();
        if !self.checker.lints {
            self.this_field_call(callee, stack);
            return;
        }
        // Explicit type-argument count against the declared arity.
        if let Some(name) = Self::identifier(callee) {
            if let Some(expected) = self.checker.generic_arity.get(&name).copied() {
                if suffix.has_type_arguments() {
                    let type_arguments = suffix.type_arguments();
                    let given = type_arguments.len();
                    if given != expected {
                        let first = type_arguments
                            .first()
                            .map(|ty| ty.span().0)
                            .unwrap_or_else(|| suffix.node().start());
                        self.push(
                            "10505001",
                            first,
                            format!("Expected {expected} type arguments, but got {given}."),
                        );
                        self.checker.generic_mismatch = true;
                        self.push(
                            "10605034",
                            callee.span().0,
                            "Type inference in case of generic function calls is limited (arkts-no-inferred-generic-params)",
                        );
                    }
                }
            }
        }
        if self.checker.generic_mismatch {
            self.checker.generic_mismatch = false;
            return;
        }
        // Argument count.
        if let Some(name) = Self::identifier(callee) {
            if let Some((minimum, maximum)) = self.checker.arity.get(&name).copied() {
                if argument_count > maximum || argument_count < minimum {
                    let expected = if maximum == usize::MAX {
                        format!("at least {minimum}")
                    } else if minimum == maximum {
                        format!("{minimum}")
                    } else {
                        format!("{minimum}-{maximum}")
                    };
                    let offset = if argument_count > maximum {
                        arguments
                            .last()
                            .map(|argument| match argument {
                                Argument::Expression(expr) => expr.span().0,
                                Argument::Spread(spread) => spread.span().0,
                            })
                            .unwrap_or(call_end.saturating_sub(1))
                    } else {
                        callee.span().0
                    };
                    self.push(
                        "10505001",
                        offset,
                        format!("Expected {expected} arguments, but got {argument_count}."),
                    );
                }
            }
        }
        // Object literals passed to typed parameters.
        if let Some(name) = Self::identifier(callee) {
            if let Some(types) = self.checker.argument_types.get(&name).cloned() {
                for (index, argument) in arguments.iter().enumerate() {
                    let Some(type_name) = types.get(index) else {
                        continue;
                    };
                    if type_name.is_empty() {
                        continue;
                    }
                    let Some(expected) = self.checker.member_types.get(type_name).cloned() else {
                        continue;
                    };
                    let Argument::Expression(expr) = argument else {
                        continue;
                    };
                    let Some(atom) = Self::atom(&expr.tree()) else {
                        continue;
                    };
                    if atom.kind() != Some(AtomKind::Object) {
                        continue;
                    }
                    let entries = self.object_entries(&atom);
                    for (offset, message) in Self::literal_violations(&entries, &expected) {
                        self.push("10505001", offset, &message);
                    }
                }
            }
        }
        // `xs.push("s")` on a `number[]`.
        if let Some((base, member, _)) = member_parts_of(callee) {
            if let Some(object) = Self::identifier(base) {
                if let Some(element) = self.checker.array_elements.get(&object).cloned() {
                    if matches!(member.as_str(), "push" | "unshift") {
                        for argument in &arguments {
                            let Argument::Expression(expr) = argument else {
                                continue;
                            };
                            let Some(found) = Self::literal_spelling(&expr.tree()) else {
                                continue;
                            };
                            if found != element {
                                self.push(
                                    "10505001",
                                    expr.span().0,
                                    format!(
                                        "Argument of type '{found}' is not assignable to parameter of type '{element}'."
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        // `counter.bump("x")` where the method takes a `number`.
        if let Some((base, member, _)) = member_parts_of(callee) {
            if let Some(object) = Self::identifier(base) {
                if let Some(class) = self.checker.class_locals.get(&object).cloned() {
                    let base_name = class.split('<').next().unwrap_or(&class).to_string();
                    let key = format!("{base_name}.{member}");
                    if let Some(types) = self.checker.method_parameter_types.get(&key).cloned() {
                        for (index, argument) in arguments.iter().enumerate() {
                            let Some(expected) = types.get(index) else {
                                continue;
                            };
                            let Argument::Expression(expr) = argument else {
                                continue;
                            };
                            let Some(found) = Self::literal_spelling(&expr.tree()) else {
                                continue;
                            };
                            if expected != "_" && found != expected {
                                self.push(
                                    "10505001",
                                    expr.span().0,
                                    format!(
                                        "Argument of type '{found}' is not assignable to parameter of type '{expected}'."
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        // A string literal handed to a `number` parameter, and the other way round.
        if let Some(name) = Self::identifier(callee) {
            if let Some(types) = self.checker.parameter_types.get(&name).cloned() {
                for (index, argument) in arguments.iter().enumerate() {
                    let Some(expected) = types.get(index) else {
                        continue;
                    };
                    let Argument::Expression(expr) = argument else {
                        continue;
                    };
                    let Some(found) = Self::literal_spelling(&expr.tree()) else {
                        continue;
                    };
                    if expected != "_" && found != expected {
                        self.push(
                            "10505001",
                            expr.span().0,
                            format!(
                                "Argument of type '{found}' is not assignable to parameter of type '{expected}'."
                            ),
                        );
                    }
                }
            }
        }
        // `f.apply(…)` / `f.call(…)` / `f.bind(…)`.
        if let Some((_, member, property_start)) = member_parts_of(callee) {
            if matches!(member.as_str(), "apply" | "call") {
                self.push(
                    "10605152",
                    property_start,
                    "'Function.apply', 'Function.call' are not supported (arkts-no-func-apply-call)",
                );
            }
            if member == "bind" {
                self.checker.push(
                    "WARN",
                    "-",
                    property_start,
                    "'Function.bind' is not supported (arkts-no-func-bind)".to_string(),
                );
            }
        }
        // `Object.assign` / `Object.freeze` / `Object.create`.
        if let Some((base, member, _)) = member_parts_of(callee) {
            if let Some(object) = Self::identifier(base) {
                if object == "Object" && matches!(member.as_str(), "assign" | "freeze" | "create") {
                    self.push(
                        "10605144",
                        base.span().0,
                        "Usage of standard library is restricted (arkts-limited-stdlib)",
                    );
                    if member == "assign" {
                        for argument in &arguments {
                            let Argument::Expression(expr) = argument else {
                                continue;
                            };
                            let Some(atom) = Self::atom(&expr.tree()) else {
                                continue;
                            };
                            if atom.kind() == Some(AtomKind::Object) {
                                self.push(
                                    "10605038",
                                    atom.span().0,
                                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)",
                                );
                            }
                        }
                    }
                }
            }
        }
        self.this_field_call(callee, stack);
    }

    /// `r_visit_object_expression`.
    fn object_rule(&mut self, atom: &crate::syntax::ast::Atom, stack: &WalkStack<'_>) {
        if !self.checker.lints {
            return;
        }
        let (return_type, _) = self.return_state(stack);
        if let Some(name) = return_type {
            if let Some(properties) = self.checker.member_types.get(&name).cloned() {
                let entries = self.object_entries(atom);
                for entry in &entries {
                    let (Some(key), Some(value), Some(key_start)) =
                        (&entry.key, &entry.value, entry.key_start)
                    else {
                        continue;
                    };
                    let Some(expected) = properties.get(key) else {
                        continue;
                    };
                    let Some(found) = Self::literal_spelling(&value.tree()) else {
                        continue;
                    };
                    if found != expected {
                        self.push(
                            "10505001",
                            key_start,
                            trace_rule(
                                "L8672",
                                format!("Type '{found}' is not assignable to type '{expected}'."),
                            ),
                        );
                    }
                }
            }
        }
        for entry in self.object_entries(atom) {
            if entry.spread {
                self.push(
                    "10605099",
                    entry.span.0,
                    "It is possible to spread only arrays or classes derived from arrays into the rest parameter or array literals (arkts-no-spread)",
                );
            }
        }
    }

    /// The `r_visit_expression` function-expression half and the identifier rule.
    fn atom_rules(&mut self, atom: &crate::syntax::ast::Atom, stack: &WalkStack<'_>) {
        self.this_rule(atom, stack);
        match atom.kind() {
            Some(AtomKind::Object) => self.object_rule(atom, stack),
            Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
                if self.checker.lints {
                    self.push(
                        "10605046",
                        atom.span().0,
                        "Use arrow functions instead of function expressions (arkts-no-func-expressions)",
                    );
                }
            }
            Some(AtomKind::Identifier)
                if self.checker.lints
                    && atom.identifier().as_deref() == Some("globalThis")
                    && self
                        .checker
                        .source
                        .get(atom.span().1..)
                        .is_some_and(|rest| rest.starts_with('.')) =>
            {
                self.checker.push(
                    "WARN",
                    "-",
                    atom.span().0,
                    "\"globalThis\" is not supported (arkts-no-globalthis)".to_string(),
                );
            }
            _ => {}
        }
    }

    /// Walk the restored tree of one `EXPRESSION` event.
    fn tree_rules(&mut self, tree: &ExprTree, expr: &Expr, stack: &WalkStack<'_>) {
        match tree {
            ExprTree::Binary(binary) => {
                self.binary_rule(binary);
                self.tree_rules(binary.left(), expr, stack);
                self.tree_rules(binary.right(), expr, stack);
            }
            ExprTree::Suffix(suffix) => {
                match suffix.operator() {
                    SuffixOp::Call => self.call_rule(suffix, stack),
                    SuffixOp::Subscript => self.subscript_rule(suffix, stack),
                    SuffixOp::Member => {
                        if suffix.is_private_name() {
                            self.private_rule(suffix);
                        } else if let (Some(name), Some((_, _, property_start))) =
                            (suffix.member_name(), member_parts_of(tree))
                        {
                            self.member_rule(suffix.base(), &name, property_start, stack);
                        }
                    }
                    _ => {}
                }
                self.tree_rules(suffix.base(), expr, stack);
            }
            ExprTree::Assign(assign) => self.assign_rule(assign),
            ExprTree::Cast(cast) => self.cast_rule(cast),
            ExprTree::Prefix(prefix) => self.prefix_rule(prefix, expr),
            ExprTree::Ternary(_) | ExprTree::Atom(_) => {}
        }
    }

    // ------------------------------------------------------------ walk-state writers

    /// `Checker::remember_class_type`, typed.
    fn remember_class_type(
        &mut self,
        binding: Option<crate::syntax::ast::BindingPattern>,
        annotation: Option<Ty>,
    ) {
        let Some(binding) = binding else {
            return;
        };
        let BindingKind::Identifier { name, .. } = binding.kind() else {
            return;
        };
        let name = name.clone();
        let Some(annotation) = annotation else {
            return;
        };
        // Only a bare reference names a class of this file. `ProxyItem[]` has head form
        // `Identifier` but the type is the array tail, not the element (`Ty::tails`); the `oxc`
        // arm registers only a `TSTypeReference` and a `TSArrayType` / `TSUnionType` / … is not
        // one (`inference.rs`, `remember_class_type`). Same answer here: a `ProxyItem[]`
        // parameter must not be judged against `ProxyItem`'s members
        // (`fixtures/proxy-group-item` 57:24 / 65:24: `items.slice()` is an array call and was
        // reported as "Property 'slice' does not exist on type 'ProxyItem'.").
        if !annotation.tails().is_empty() {
            return;
        }
        if !matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
            return;
        }
        let Some(type_name) = annotation.name() else {
            return;
        };
        if self.checker.members.contains_key(&type_name) {
            let mut display = type_name.clone();
            let rendered: Vec<String> = annotation
                .type_arguments()
                .iter()
                .map(|argument| match argument.form() {
                    TyForm::Predefined | TyForm::Identifier | TyForm::Generic => {
                        argument.name().unwrap_or_else(|| "_".to_string())
                    }
                    _ => "_".to_string(),
                })
                .collect();
            if !rendered.is_empty() {
                display = format!("{display}<{}>", rendered.join(", "));
            }
            if self.checker.class_locals.remove(&name).is_none() {
                self.checker.class_locals.insert(name, display);
            }
        } else {
            self.checker.class_locals.remove(&name);
        }
    }

    /// `r_visit_variable_declarator`'s table writes.
    fn declarator_state(&mut self, declarator: &crate::syntax::ast::Declarator) {
        self.remember_class_type(declarator.binding(), declarator.type_annotation());
        let Some(binding) = declarator.binding() else {
            return;
        };
        let BindingKind::Identifier { name, .. } = binding.kind() else {
            return;
        };
        let name = name.clone();
        let annotation = declarator.type_annotation();
        let initializer = declarator.initializer();
        if let Some(annotation) = annotation.as_ref() {
            let primitive = annotation.tails().is_empty()
                && annotation.form() == TyForm::Predefined
                && matches!(
                    annotation.name().as_deref(),
                    Some("string") | Some("number")
                );
            if primitive {
                let spelling = if annotation.name().as_deref() == Some("string") {
                    "string"
                } else {
                    "number"
                };
                self.checker.primitives.insert(name.clone(), spelling);
            } else {
                self.checker.primitives.remove(&name);
            }
            if annotation
                .tails()
                .iter()
                .any(|tail| tail.kind() == TyTailKind::Union)
            {
                let members: Vec<String> = annotation
                    .members()
                    .iter()
                    .filter_map(Self::primitive_return_spelling)
                    .collect();
                if !members.is_empty() {
                    self.checker.union_types.insert(name.clone(), members);
                }
            }
        }
        if annotation.is_none() {
            if let Some(initializer) = initializer {
                let number = Self::atom(&initializer.tree()).and_then(|atom| atom.literal_class())
                    == Some(LiteralClass::Number);
                if number {
                    self.checker.inferred_numbers.insert(name);
                }
            }
        }
    }

    /// The import-side table writes (`check_system_request`'s bookkeeping half).
    fn import_state(&mut self, item: &crate::syntax::ast::Item) {
        let Some(request) = item.import_source() else {
            return;
        };
        if !(request.starts_with("@ohos.")
            || request.starts_with("@system.")
            || request.starts_with("@hms.")
            || request.starts_with("@kit."))
        {
            return;
        }
        if let Some(local) = item.import_default() {
            if system_module_declared(&request) == Some(true) {
                self.checker
                    .default_system_imports
                    .insert(local, request.clone());
            }
        }
        for specifier in item.import_specifiers() {
            let Some(imported) = specifier.imported() else {
                continue;
            };
            let lookup = kit_member_module(&request, &imported).unwrap_or_else(|| request.clone());
            if system_module_has_symbol(&lookup, &imported) == Some(false) {
                continue;
            }
            let Some(local) = specifier.local() else {
                continue;
            };
            let is_namespace = local.chars().next().is_some_and(|c| c.is_ascii_lowercase());
            if is_namespace && system_module_declared(&lookup) == Some(true) {
                self.checker.default_system_imports.insert(local, lookup);
            }
        }
    }
}

// ---------------------------------------------------------------- declarations (C10 round 3)
//
// The declaration/statement family (`checker/declaration_rules.rs`): one rule set per written
// declaration, read through the facade. Parameters are read from their owner (function, method,
// arrow, function-type walker events), because the facade hands them as `Parameters`, and the
// rules that fire per parameter are applied there.

impl TypeRun<'_, '_> {
    fn primitive_ty(ty: &Ty) -> Option<&'static str> {
        if !ty.tails().is_empty() || ty.form() != TyForm::Predefined {
            return None;
        }
        match ty.name().as_deref() {
            Some("string") => Some("string"),
            Some("number") => Some("number"),
            Some("boolean") => Some("boolean"),
            _ => None,
        }
    }

    /// `this` inside a stand-alone function (`arkts-no-standalone-this`, 10605093). The `oxc`
    /// rule scans a function's body at the function visit; the same occurrences are visible at
    /// the atom event, so the anchor and the guard are read from the enclosing frames.
    fn this_rule(&mut self, atom: &crate::syntax::ast::Atom, stack: &WalkStack<'_>) {
        if !self.checker.lints || atom.kind() != Some(AtomKind::This) {
            return;
        }
        for frame in stack.frames().iter().rev() {
            match frame.container() {
                Some(ContainerKind::Function) => {
                    // The `oxc` arm records the line it reported `10605093` on
                    // (`declaration_rules.rs:547`); the static-member hint for the same `this`
                    // (L4631, `entry_typed.rs:2027`) is suppressed by exactly that line, so the
                    // typed arm has to write it too or the hint becomes an invented diagnostic.
                    let offset = atom.span().0;
                    let line = self.checker.position(offset).0;
                    self.checker.standalone_this_lines.insert(line);
                    self.push(
                        "10605093",
                        offset,
                        "Using \"this\" inside stand-alone functions is not supported (arkts-no-standalone-this)",
                    );
                    return;
                }
                Some(ContainerKind::Method)
                | Some(ContainerKind::Constructor)
                | Some(ContainerKind::Getter)
                | Some(ContainerKind::Setter) => {
                    let is_static = frame
                        .node()
                        .member()
                        .is_some_and(|member| member.is_static());
                    if is_static {
                        // Same line record as the stand-alone-function arm above: a static
                        // method's `this` is spelled the same way by the reference.
                        let offset = atom.span().0;
                        let line = self.checker.position(offset).0;
                        self.checker.standalone_this_lines.insert(line);
                        self.push(
                            "10605093",
                            offset,
                            "Using \"this\" inside stand-alone functions is not supported (arkts-no-standalone-this)",
                        );
                    }
                    return;
                }
                Some(ContainerKind::Arrow) => continue,
                _ => {}
            }
        }
        let _ = self.method_depth(stack);
    }

    /// `judge_literal`: an object literal judged against the interface its declaration names.
    fn judge_literal(
        &mut self,
        spelled: &str,
        expected: &std::collections::HashMap<String, String>,
        atom: &crate::syntax::ast::Atom,
        anchor: usize,
    ) {
        if expected.is_empty()
            || self.checker.index_signatures.contains_key(spelled)
            || self.checker.merged_types.contains(spelled)
        {
            return;
        }
        let entries = self.object_entries(atom);
        for (offset, message) in Self::literal_violations(&entries, expected) {
            self.push("10505001", offset, &message);
        }
        let provided: std::collections::HashSet<&str> = entries
            .iter()
            .filter_map(|entry| entry.key.as_deref())
            .collect();
        let mut excess: Vec<&str> = provided
            .iter()
            .copied()
            .filter(|member| !expected.contains_key(*member))
            .collect();
        excess.sort_unstable();
        if let Some(member) = excess.first() {
            let start = atom.span().0;
            let at = self
                .checker
                .source
                .get(start..)
                .and_then(|rest| rest.find(*member))
                .map(|found| start + found)
                .unwrap_or(start);
            self.push(
                "10505001",
                at,
                trace_rule(
                    "L7003",
                    format!(
                        "Type '{}' is not assignable to type '{spelled}'. Object literal may only specify known properties, and '{member}' does not exist in type '{spelled}'.",
                        self.object_spelling(&entries)
                    ),
                ),
            );
            self.push(
                "10605038",
                start,
                "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)",
            );
        }
        if atom.text().contains("...") {
            return;
        }
        let optional = self
            .checker
            .optional_members
            .get(spelled)
            .cloned()
            .unwrap_or_default();
        let mut missing: Vec<&String> = expected
            .keys()
            .filter(|member| !provided.contains(member.as_str()))
            .filter(|member| !optional.contains(member.as_str()))
            .collect();
        missing.sort();
        if let Some(member) = missing.first() {
            self.push(
                "10505001",
                anchor,
                format!(
                    "Property '{member}' is missing in type '{}' but required in type '{spelled}'.",
                    self.object_spelling(&entries)
                ),
            );
        }
    }

    /// `object_spelling`: `{}` or `{ count: number; }`, each member typed by its literal.
    fn object_spelling(&self, entries: &[EntryFacts]) -> String {
        if entries.is_empty() {
            return "{}".to_string();
        }
        let mut parts = Vec::new();
        for entry in entries {
            let (Some(key), Some(value)) = (&entry.key, &entry.value) else {
                continue;
            };
            let Some(spelled) = Self::literal_spelling(&value.tree()) else {
                continue;
            };
            parts.push(format!("{key}: {spelled};"));
        }
        format!("{{ {} }}", parts.join(" "))
    }

    /// `judge_array_initializer`, typed.
    fn judge_array_initializer(&mut self, annotation: Option<Ty>, init: Option<&Expr>) {
        let (Some(annotation), Some(init)) = (annotation, init) else {
            return;
        };
        if !annotation
            .tails()
            .iter()
            .any(|tail| tail.kind() == TyTailKind::Array)
        {
            return;
        }
        // The element type is the type the array suffix wraps; its primitive spelling is only
        // needed when it is one of the three literal families.
        let Some(element) = array_element_spelling(&annotation) else {
            return;
        };
        let Some(atom) = Self::atom(&init.tree()) else {
            return;
        };
        if atom.kind() != Some(AtomKind::Array) {
            return;
        }
        for item in atom.array_elements() {
            let crate::syntax::ast::ArrayElement::Expression(expr) = item else {
                continue;
            };
            let Some(spelling) = Self::literal_spelling(&expr.tree()) else {
                continue;
            };
            if spelling == element {
                continue;
            }
            self.push(
                "10505001",
                expr.span().0,
                trace_rule(
                    "L6694",
                    format!("Type '{spelling}' is not assignable to type '{element}'."),
                ),
            );
        }
    }

    /// `returns_limited_type`: a `return` the reference cannot infer through.
    fn returns_limited_type(
        &self,
        body: &crate::syntax::ast::BlockStatement,
        any_params: &std::collections::HashSet<String>,
    ) -> bool {
        fn limited(
            tree: &ExprTree,
            unannotated: &std::collections::BTreeSet<String>,
            any_params: &std::collections::HashSet<String>,
            any_locals: &std::collections::HashSet<String>,
            any_arrays: &std::collections::HashMap<String, String>,
        ) -> bool {
            match tree {
                ExprTree::Atom(_) => {
                    let Some(atom) = tree.atom() else {
                        return false;
                    };
                    match atom.kind() {
                        Some(AtomKind::This) => true,
                        Some(AtomKind::ImportExpression) => true,
                        Some(AtomKind::Identifier) => atom.identifier().is_some_and(|name| {
                            any_params.contains(&name) || any_locals.contains(&name)
                        }),
                        _ => false,
                    }
                }
                ExprTree::Suffix(suffix) if suffix.operator() == SuffixOp::Call => {
                    let callee = suffix.base();
                    if let Some(atom) = callee.atom() {
                        if atom.kind() == Some(AtomKind::Identifier) {
                            return atom
                                .identifier()
                                .is_some_and(|name| unannotated.contains(&name));
                        }
                        return false;
                    }
                    // `return f.apply(…)` / `f.call(…)` / `f.bind(…)`.
                    member_parts_of(callee).is_some_and(|(_, member, _)| {
                        matches!(member.as_str(), "apply" | "call" | "bind")
                    })
                }
                ExprTree::Binary(binary) => [binary.left(), binary.right()].iter().any(|side| {
                    side.atom()
                        .and_then(|atom| atom.identifier())
                        .is_some_and(|name| {
                            any_locals.contains(&name) || any_params.contains(&name)
                        })
                }),
                // `return xs.notAReal;` — a member the array does not have.
                ExprTree::Suffix(suffix) if suffix.operator() == SuffixOp::Member => {
                    match member_parts_of(tree) {
                        Some((base, member, _)) => base
                            .atom()
                            .and_then(|atom| atom.identifier())
                            .is_some_and(|object| {
                                any_arrays.contains_key(&object)
                                    && !ARRAY_MEMBERS.contains(&member.as_str())
                            }),
                        None => false,
                    }
                }
                _ => false,
            }
        }
        let unannotated = &self.checker.unannotated_fns;
        let any_locals = &self.checker.any_locals;
        for statement in body.items() {
            let Some(StatementShape::Return(ret)) = statement.statement_shape() else {
                continue;
            };
            let Some(argument) = ret.argument() else {
                continue;
            };
            if limited(
                &argument.tree(),
                unannotated,
                any_params,
                any_locals,
                &self.checker.array_elements,
            ) {
                return true;
            }
        }
        false
    }

    /// The parameter rules (`r_visit_formal_parameter`).
    fn parameter_rule(&mut self, parameter: &crate::syntax::ast::Parameter, arrow_depth: usize) {
        if !self.checker.lints {
            return;
        }
        // Destructuring parameter.
        if let Some(binding) = parameter.binding() {
            let offset = match binding.kind() {
                BindingKind::Identifier { .. } => None,
                BindingKind::Object(pattern) => Some(pattern.span.0),
                BindingKind::Array(pattern) => Some(pattern.span.0),
                BindingKind::Assignment(pattern) => Some(pattern.span.0),
                BindingKind::Rest { span, .. } => Some(span.0),
                BindingKind::Expression(expr) => Some(expr.span().0),
            };
            if let Some(offset) = offset {
                self.push(
                    "10605091",
                    offset,
                    "Destructuring parameter declarations are not supported (arkts-no-destruct-params)",
                );
            }
        }
        // Unannotated parameter outside an arrow callback: `any`.
        let mut plain = false;
        let mut binding_start = parameter.span().0;
        if let Some(binding) = parameter.binding() {
            if let BindingKind::Identifier { span, .. } = binding.kind() {
                plain = true;
                binding_start = span.0;
            }
        }
        if arrow_depth == 0 && parameter.type_annotation().is_none() && plain {
            self.push(
                "10605008",
                binding_start,
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
            );
        }
        // A constructor parameter that declares a field.
        if parameter.accessibility().is_some() || parameter.is_readonly() || parameter.is_override()
        {
            self.push(
                "10605025",
                parameter.span().0,
                "Declaring fields in \"constructor\" is not supported (arkts-no-ctor-prop-decls)",
            );
        }
        let _ = self;
    }

    /// `r_visit_function`'s non-state rules.
    fn function_rule(&mut self, item: &crate::syntax::ast::Item, stack: &WalkStack<'_>) {
        // `declare function` is an ambient declaration in `oxc`, never a function declaration.
        if stack.frames().iter().any(|frame| {
            frame
                .node()
                .item()
                .is_some_and(|item| item.kind() == ItemKind::AmbientDeclaration)
        }) {
            return;
        }
        // `arkts-no-nested-funcs` — not gated on `lints` (a `.ts` file is judged too). The
        // `oxc` rule asks the parent's kind (file / namespace block); here the nearest container
        // answers the same question.
        let module_scope = {
            let mut frames = stack.frames().iter().rev();
            let mut answer = true;
            while let Some(frame) = frames.next() {
                let Some(container) = frame.container() else {
                    continue;
                };
                if container.is_function_like() || container.is_class_like() {
                    answer = false;
                    break;
                }
                if matches!(container, ContainerKind::Program | ContainerKind::Namespace) {
                    break;
                }
                if container == ContainerKind::Block {
                    // A namespace's body is a block too; only a file / namespace *below* the
                    // block makes a function module-scope.
                    answer = frames
                        .clone()
                        .find_map(|frame| frame.container())
                        .is_some_and(|parent| {
                            matches!(parent, ContainerKind::Program | ContainerKind::Namespace)
                        });
                    break;
                }
                answer = false;
                break;
            }
            answer
        };
        if !module_scope {
            let at = function_keyword_offset(self.checker.source, item.span().0, item.span().1);
            self.push(
                "10605092",
                at,
                "Nested functions are not supported (arkts-no-nested-funcs)",
            );
        }
        if !self.checker.lints || item.return_type().is_some() {
            return;
        }
        let Some(name) = item.name() else {
            return;
        };
        let Some(body) = item.block_body() else {
            return;
        };
        let any_params: std::collections::HashSet<String> = item
            .parameters()
            .filter(|parameter| parameter.type_annotation().is_none())
            .filter_map(|parameter| parameter.name())
            .collect();
        if self.returns_limited_type(&body, &any_params) {
            let keyword =
                function_keyword_offset(self.checker.source, item.span().0, item.span().1);
            let at = self
                .checker
                .source
                .get(keyword..item.span().1)
                .and_then(|rest| rest.find(name.as_str()))
                .map(|found| keyword + found)
                .unwrap_or(keyword);
            self.push(
                "10605090",
                at,
                "Function return type inference is limited (arkts-no-implicit-return-types)",
            );
        }
    }

    /// `r_visit_method_definition`'s non-state rules.
    fn method_rule(&mut self, member: &crate::syntax::ast::Member) {
        if !self.checker.lints {
            return;
        }
        // `@Watch("onCount")` on a method.
        for decorator in member.decorators() {
            if !decorator.is_call() {
                continue;
            }
            if decorator.name().as_deref() != Some("Watch") {
                continue;
            }
            let text = &self.checker.source[decorator.span().0..decorator.span().1];
            let name = text
                .split('(')
                .nth(1)
                .map(|rest| rest.trim_end_matches(')').trim())
                .unwrap_or("");
            self.push(
                "10905112",
                decorator.span().0,
                format!("'@Watch({name})' can not decorate the method."),
            );
        }
    }

    /// `r_visit_ts_enum_declaration`.
    fn enum_rule(&mut self, item: &crate::syntax::ast::Item) {
        if !self.checker.lints {
            return;
        }
        let Some(name) = item.name() else {
            return;
        };
        let members: Vec<(String, (usize, usize), Option<Expr>)> = item
            .members()
            .map(|member| {
                let name = member.name().unwrap_or_default();
                let initializer = member.initializer();
                (name, member.span(), initializer)
            })
            .collect();
        if sdk_declares(&name) == Some(true) {
            self.push(
                "10605113",
                item.span().0,
                "\"enum\" declaration merging is not supported (arkts-no-enum-merging)",
            );
            for (member_name, (start, _), _) in &members {
                self.push(
                    "10505001",
                    *start,
                    format!("Duplicate identifier '{member_name}'."),
                );
            }
        }
        let kind_of = |initializer: &Option<Expr>| -> u8 {
            let Some(initializer) = initializer else {
                return 0;
            };
            match Self::atom(&initializer.tree()).and_then(|atom| atom.literal_class()) {
                Some(LiteralClass::Number) => 1,
                Some(LiteralClass::String) => 2,
                _ => 0,
            }
        };
        let first = members
            .first()
            .map(|(_, _, init)| kind_of(init))
            .unwrap_or(0);
        let offender = members
            .iter()
            .find(|(_, _, init)| {
                let kind = kind_of(init);
                kind != 0 && first != 0 && kind != first
            })
            .filter(|_| first != 0);
        if let Some((member_name, _, _)) = offender {
            let body_start = item.span().0;
            let offset = self
                .checker
                .source
                .get(body_start..)
                .and_then(|rest| rest.find(member_name.as_str()))
                .map(|found| body_start + found)
                .unwrap_or(body_start);
            self.push(
                "10605111",
                offset,
                "Enumeration members can be initialized only with compile time expressions of the same type (arkts-no-enum-mixed-types)",
            );
        }
    }

    /// `r_visit_throw_statement`.
    fn throw_rule(&mut self, item: &crate::syntax::ast::Item) {
        if !self.checker.lints {
            return;
        }
        let Some(StatementShape::Throw(statement)) = item.statement_shape() else {
            return;
        };
        let Some(argument) = statement.argument() else {
            return;
        };
        let arbitrary = matches!(
            Self::atom(&argument.tree()).and_then(|atom| atom.literal_class()),
            Some(
                LiteralClass::String
                    | LiteralClass::Number
                    | LiteralClass::Boolean
                    | LiteralClass::Template
            )
        );
        if arbitrary {
            self.push(
                "10605087",
                item.span().0,
                "\"throw\" statements cannot accept values of arbitrary types (arkts-limited-throw)",
            );
        }
    }

    /// `r_visit_for_in_statement`: at the `in` keyword, which the rule finds between the target's
    /// end and the iterable's start.
    fn for_in_rule(&mut self, item: &crate::syntax::ast::Item) {
        if !self.checker.lints {
            return;
        }
        let Some(StatementShape::ForIn(statement)) = item.statement_shape() else {
            return;
        };
        let Some(target) = statement.target() else {
            return;
        };
        let from = match &target {
            crate::syntax::ast::ForInTarget::Binding {
                declaration_span,
                name_span,
                ..
            } => declaration_span
                .map(|span| span.1)
                .or_else(|| name_span.map(|span| span.1))
                .unwrap_or(item.span().0),
            crate::syntax::ast::ForInTarget::Expression(expr) => expr.span().1,
        };
        let Some(iterable) = statement.iterable() else {
            return;
        };
        let to = iterable.span().0;
        let window = self.checker.source.get(from..to).unwrap_or("");
        let at = window.find("in").map(|found| from + found).unwrap_or(from);
        self.push(
            "10605080",
            at,
            "\"for .. in\" is not supported (arkts-no-for-in)",
        );
    }

    /// `r_visit_return_statement`.
    fn return_rule(&mut self, item: &crate::syntax::ast::Item, stack: &WalkStack<'_>) {
        if !self.checker.lints {
            return;
        }
        let Some(StatementShape::Return(statement)) = item.statement_shape() else {
            return;
        };
        let (return_type, spelling) = self.return_state(stack);
        let argument = statement.argument();
        if let Some(expected) = spelling {
            if let Some(argument) = argument.as_ref() {
                let found = Self::literal_spelling(&argument.tree()).unwrap_or("");
                if !found.is_empty() && found != expected {
                    self.push(
                        "10505001",
                        item.span().0,
                        trace_rule(
                            "L8606",
                            format!("Type '{found}' is not assignable to type '{expected}'."),
                        ),
                    );
                }
            }
        }
        if let Some(argument) = argument.as_ref() {
            if let Some(atom) = Self::atom(&argument.tree()) {
                if atom.kind() == Some(AtomKind::Identifier) {
                    if let Some(name) = atom.identifier() {
                        if self.checker.class_names.contains(name.as_str()) {
                            self.checker.push(
                                "WARN",
                                "-",
                                atom.span().0,
                                "Classes cannot be used as objects (arkts-no-classes-as-obj)"
                                    .to_string(),
                            );
                        }
                    }
                }
                if atom.kind() == Some(AtomKind::Object) && return_type.is_none() {
                    self.push(
                        "10605038",
                        atom.span().0,
                        "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)",
                    );
                }
            }
        }
    }

    /// `r_visit_catch_clause`.
    fn catch_rule(&mut self, item: &crate::syntax::ast::Item) {
        if !self.checker.lints {
            return;
        }
        let Some(StatementShape::Try(statement)) = item.statement_shape() else {
            return;
        };
        let Some(handler) = statement.handler() else {
            return;
        };
        let Some(annotation) = handler.parameter_type() else {
            return;
        };
        // The parameter itself (`e`), one column before the `:` the annotation starts at.
        let Some(at) = self.catch_parameter_offset(&handler) else {
            return;
        };
        self.push(
            "10605079",
            at,
            "Type annotation in catch clause is not supported (arkts-no-types-in-catch)",
        );
        let allowed = annotation.tails().is_empty()
            && annotation.form() == TyForm::Predefined
            && matches!(annotation.name().as_deref(), Some("any") | Some("unknown"));
        if !allowed {
            self.push(
                "10505001",
                annotation.span().0,
                "Catch clause variable type annotation must be 'any' or 'unknown' if specified.",
            );
        }
    }

    /// The catch parameter's own offset (inside `catch (…)`).
    fn catch_parameter_offset(&self, handler: &crate::syntax::ast::CatchClause) -> Option<usize> {
        let (start, end) = handler.span();
        let window = self.checker.source.get(start..end)?;
        let paren = window.find('(')?;
        let after = &window[paren + 1..];
        let skip = after.len() - after.trim_start().len();
        Some(start + paren + 1 + skip)
    }

    /// `r_visit_variable_declaration` (also for `let` / `const` / `using`).
    fn variable_declaration_rule(
        &mut self,
        item: &crate::syntax::ast::Item,
        stack: &WalkStack<'_>,
    ) {
        if self.checker.lints && item.variable_kind() == Some(crate::syntax::ast::VarKind::Var) {
            self.push(
                "10605005",
                item.span().0,
                "Use \"let\" instead of \"var\" (arkts-no-var)",
            );
        }
        if !self.checker.lints {
            return;
        }
        for declarator in item.declarators() {
            let binding = declarator.binding();
            let Some(expr_name) = binding.as_ref().and_then(|binding| match binding.kind() {
                BindingKind::Identifier { name, .. } => Some(name.clone()),
                _ => None,
            }) else {
                continue;
            };
            let annotation = declarator.type_annotation();
            let initializer = declarator.initializer();
            // `const x: string = compute()` where `compute` returns a primitive.
            if let Some(initializer) = initializer.as_ref() {
                if let Some((callee, _)) = call_identifier_and_span(&initializer.tree()) {
                    if let Some(returned) = self.checker.fn_returns.get(&callee).cloned() {
                        if let Some(declared) = annotation.as_ref().and_then(Self::primitive_ty) {
                            if declared != returned {
                                self.push(
                                    "10505001",
                                    declarator.span().0,
                                    trace_rule(
                                        "L8945",
                                        format!(
                                            "Type '{returned}' is not assignable to type '{declared}'."
                                        ),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            // `let untyped;` and `const x = untyped;`: implicit `any`.
            let line_start = self.checker.source[..declarator.span().0]
                .rfind('\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            let line = self.checker.source[line_start..]
                .lines()
                .next()
                .unwrap_or("");
            if line.contains("for (") {
                continue;
            }
            if initializer.is_none() && annotation.is_none() {
                self.push(
                    "10605008",
                    declarator.span().0,
                    "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                );
                self.checker.any_locals.insert(expr_name);
                continue;
            }
            if let Some(initializer) = initializer.as_ref() {
                if annotation.is_none() {
                    if let Some(source) = Self::identifier(&initializer.tree()) {
                        if self.checker.any_locals.contains(source.as_str()) {
                            self.push(
                                "10605008",
                                declarator.span().0,
                                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                            );
                        }
                    }
                }
            }
            self.judge_array_initializer(annotation.clone(), initializer.as_ref());
            let _ = stack;
        }
    }

    /// `r_visit_variable_declarator`'s rule half (the state half ran at the declaration). The
    /// reference leaves most of this rule outside its `lints` gate, so a `.ts` file is judged
    /// too — only the ArkTS-only rules below are gated.
    fn variable_declarator_rule(&mut self, declarator: &crate::syntax::ast::Declarator) {
        let Some(binding) = declarator.binding() else {
            return;
        };
        let annotation = declarator.type_annotation();
        let initializer = declarator.initializer();
        let identifier = match binding.kind() {
            BindingKind::Identifier { name, span } => Some((name.clone(), span)),
            _ => None,
        };
        if let (Some((name, name_span)), Some(initializer)) = (&identifier, initializer.as_ref()) {
            // `const x: any = 1` — at the annotation.
            if let Some(annotation) = annotation.as_ref() {
                if matches!(annotation.form(), TyForm::Identifier)
                    && matches!(annotation.name().as_deref(), Some("any") | Some("unknown"))
                {
                    self.push(
                        "10605008",
                        annotation.span().0,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                    );
                }
            }
            // `const y = 2 as any` — at the name and at the assertion's type.
            if let ExprTree::Cast(cast) = initializer.tree() {
                if let Some(ty) = cast.cast_type() {
                    if ty.form() == TyForm::Identifier
                        && matches!(ty.name().as_deref(), Some("any") | Some("unknown"))
                    {
                        self.push(
                            "10605008",
                            name_span.0,
                            "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                        );
                        self.push(
                            "10605008",
                            ty.span().0,
                            "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                        );
                    }
                }
            }
            if let Some(annotation) = annotation.as_ref() {
                if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
                    if let Some(spelled) = annotation.name() {
                        // An enum takes no string literal.
                        if self.checker.enums.contains(&spelled) {
                            if let Some(value) = Self::literal_string_value(initializer) {
                                self.push(
                                    "10505001",
                                    name_span.0,
                                    trace_rule(
                                        "L8392",
                                        format!(
                                            "Type '\"{value}\"' is not assignable to type '{spelled}'."
                                        ),
                                    ),
                                );
                            }
                        }
                        // An interface-typed declaration with an object literal.
                        if let Some(expected) = self.checker.member_types.get(&spelled).cloned() {
                            if let Some(atom) = Self::atom(&initializer.tree()) {
                                if atom.kind() == Some(AtomKind::Object) {
                                    self.judge_literal(&spelled, &expected, &atom, name_span.0);
                                }
                            }
                        }
                    }
                }
                // `const n: number = "s"` / `const s: string = 1` — at the name.
                if let Some(expected) = Self::primitive_ty(annotation) {
                    if let Some(found) = Self::literal_spelling(&initializer.tree()) {
                        let mismatch = (expected == "number" && found == "string")
                            || (expected == "string" && found == "number");
                        if mismatch {
                            self.push(
                                "10505001",
                                name_span.0,
                                trace_rule(
                                    "L8463",
                                    format!(
                                        "Type '{found}' is not assignable to type '{expected}'."
                                    ),
                                ),
                            );
                        }
                    }
                }
                // `const arr: number[] = ["a"]` — at the offending element.
                let tails = annotation.tails();
                if tails.len() == 1
                    && tails[0].kind() == TyTailKind::Array
                    && annotation.form() == TyForm::Predefined
                    && annotation.name().as_deref() == Some("number")
                {
                    if let Some(atom) = Self::atom(&initializer.tree()) {
                        if atom.kind() == Some(AtomKind::Array) {
                            for element in atom.array_elements() {
                                let crate::syntax::ast::ArrayElement::Expression(expr) = element
                                else {
                                    continue;
                                };
                                if Self::literal_spelling(&expr.tree()) == Some("string") {
                                    self.push(
                                        "10505001",
                                        expr.span().0,
                                        "Type 'string' is not assignable to type 'number'.",
                                    );
                                }
                            }
                        }
                    }
                }
            }
            let _ = name;
        }
        if self.checker.lints {
            // `arkts-no-destruct-decls`.
            if !matches!(binding.kind(), BindingKind::Identifier { .. }) {
                self.push(
                    "10605074",
                    binding_start_of(&binding),
                    "Destructuring variable declarations are not supported (arkts-no-destruct-decls)",
                );
            }
            if let Some((name, name_span)) = &identifier {
                // `arkts-no-any-unknown` cascade from a member the primitive does not have.
                if annotation.is_none() {
                    if let Some(initializer) = initializer.as_ref() {
                        // The `oxc` arm says `init` is a call whose callee is a static member
                        // expression (`declaration_rules.rs:437`); the typed initializer's own
                        // tree is the *call* suffix, so its base is the member step to read.
                        let tree = initializer.tree();
                        let callee = match &tree {
                            ExprTree::Suffix(call) if call.operator() == SuffixOp::Call => {
                                call.base()
                            }
                            other => other,
                        };
                        if let Some((base, member, _)) = member_parts_of(callee) {
                            if let Some(object) = Self::identifier(base) {
                                let missing =
                                    self.checker.primitives.get(&object).is_some_and(|kind| {
                                        primitive_has_member(kind, &member) == Some(false)
                                    });
                                if missing {
                                    self.push(
                                        "10605008",
                                        name_span.0,
                                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)",
                                    );
                                }
                            }
                        }
                    }
                }
                // An object literal with no contextual type.
                let typed = annotation.as_ref().is_some_and(|annotation| {
                    annotation.form() != TyForm::Object
                        && !super::derived_tables::typed::is_mapped_type(annotation)
                });
                if !typed {
                    if let Some(initializer) = initializer.as_ref() {
                        if let Some(atom) = Self::atom(&initializer.tree()) {
                            if atom.kind() == Some(AtomKind::Object) {
                                self.push(
                                    "10605038",
                                    atom.span().0,
                                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)",
                                );
                            }
                        }
                    }
                }
                let _ = name;
            }
        }
    }

    /// The declaration/statement entry point. `stack` carries the enclosing function state the
    /// return rule reads.
    fn declaration_rules(&mut self, item: &crate::syntax::ast::Item, stack: &WalkStack<'_>) {
        match item.kind() {
            ItemKind::LexicalDeclaration
            | ItemKind::VariableDeclaration
            | ItemKind::UsingDeclaration => {
                self.variable_declaration_rule(item, stack);
                for declarator in item.declarators() {
                    self.variable_declarator_rule(&declarator);
                }
                for parameter in item.parameters() {
                    self.parameter_rule(&parameter, 0);
                }
            }
            ItemKind::Function | ItemKind::ArktsFunction => {
                self.function_rule(item, stack);
                let arrow_depth = 0;
                for parameter in item.parameters() {
                    self.parameter_rule(&parameter, arrow_depth);
                }
            }
            ItemKind::Enum => self.enum_rule(item),
            ItemKind::Statement => {
                self.throw_rule(item);
                self.for_in_rule(item);
                self.return_rule(item, stack);
                self.catch_rule(item);
            }
            _ => {}
        }
    }

    /// The parameter / method rules for a class member.
    fn member_declaration_rules(&mut self, member: &crate::syntax::ast::Member) {
        if matches!(
            member.class_element_kind(),
            ClassElementKind::Method
                | ClassElementKind::Constructor
                | ClassElementKind::Getter
                | ClassElementKind::Setter
        ) {
            self.method_rule(member);
        }
        for parameter in member.parameters() {
            self.parameter_rule(&parameter, 0);
        }
    }

    /// The parameter rules for a function / arrow expression.
    fn expression_declaration_rules(&mut self, atom: &crate::syntax::ast::Atom) {
        match atom.kind() {
            Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
                if let Some(parts) = atom.function_parts() {
                    for parameter in parts.parameters() {
                        self.parameter_rule(&parameter, 0);
                    }
                    if parts.return_type().is_none() {
                        if let (Some(name), Some(body)) = (parts.name(), parts.body()) {
                            let any_params: std::collections::HashSet<String> = parts
                                .parameters()
                                .filter(|parameter| parameter.type_annotation().is_none())
                                .filter_map(|parameter| parameter.name())
                                .collect();
                            let _ = name;
                            if self.returns_limited_type(&body, &any_params) {
                                let keyword = function_keyword_offset(
                                    self.checker.source,
                                    atom.span().0,
                                    atom.span().1,
                                );
                                self.push(
                                    "10605090",
                                    keyword,
                                    "Function return type inference is limited (arkts-no-implicit-return-types)",
                                );
                            }
                        }
                    }
                }
            }
            Some(AtomKind::ArrowFunction) => {
                if let Some(parts) = atom.arrow_parts() {
                    for parameter in parts.params() {
                        let Some(binding) = parameter.binding() else {
                            continue;
                        };
                        if !matches!(binding.kind(), BindingKind::Identifier { .. }) {
                            self.push(
                                "10605091",
                                binding_start_of(&binding),
                                "Destructuring parameter declarations are not supported (arkts-no-destruct-params)",
                            );
                        }
                    }
                    let _ = parts.params().len();
                }
            }
            _ => {}
        }
    }
}

/// `array_element_spelling`: the element type's primitive spelling when the annotation is an
/// array of one of the three literal families.
fn array_element_spelling(annotation: &Ty) -> Option<&'static str> {
    let tails = annotation.tails();
    if tails.len() != 1 || tails[0].kind() != TyTailKind::Array {
        return None;
    }
    if annotation.form() != TyForm::Predefined {
        return None;
    }
    match annotation.name().as_deref() {
        Some("number") => Some("number"),
        Some("string") => Some("string"),
        Some("boolean") => Some("boolean"),
        _ => None,
    }
}

/// The identifier a call expression names, plus the call's own span start.
fn call_identifier_and_span(tree: &ExprTree) -> Option<(String, usize)> {
    let ExprTree::Suffix(suffix) = tree else {
        return None;
    };
    if suffix.operator() != SuffixOp::Call {
        return None;
    }
    let atom = suffix.base().atom()?;
    if atom.kind() != Some(AtomKind::Identifier) {
        return None;
    }
    Some((atom.identifier()?, atom.span().0))
}

/// The first byte of a binding pattern (the offset `oxc`'s `pattern.span().start` reports).
fn binding_start_of(binding: &crate::syntax::ast::BindingPattern) -> usize {
    match binding.kind() {
        BindingKind::Identifier { span, .. } => span.0,
        BindingKind::Object(pattern) => pattern.span.0,
        BindingKind::Array(pattern) => pattern.span.0,
        BindingKind::Assignment(pattern) => pattern.span.0,
        BindingKind::Rest { span, .. } => span.0,
        BindingKind::Expression(expr) => expr.span().0,
    }
}

/// `a.b` → `(a, "b", offset-of-b)`. `None` for every other shape, including a private
/// identifier (`. #x`), which has its own rule.
fn member_parts_of(tree: &ExprTree) -> Option<(&ExprTree, String, usize)> {
    let ExprTree::Suffix(suffix) = tree else {
        return None;
    };
    if suffix.operator() != SuffixOp::Member || suffix.is_private_name() {
        return None;
    }
    let name = suffix.member_name()?;
    let start = suffix.node().start();
    let text = suffix.node().text();
    let relative = text.rfind(name.as_str()).unwrap_or(0);
    Some((suffix.base(), name, start + relative))
}

// ---------------------------------------------------------------- class members (C10 round 4)
//
// `checker/member_rules.rs`: the decorated-field rules and the literal-to-declared-type
// judgements, read through `Member` (name, span, decorators, annotation, initializer, flags) and
// the enclosing class from the walk stack.

impl TypeRun<'_, '_> {
    fn member_name_span(&self, member: &crate::syntax::ast::Member) -> Option<(usize, usize)> {
        member.name_span()
    }

    fn member_key_start(&self, member: &crate::syntax::ast::Member) -> Option<usize> {
        self.member_name_span(member).map(|span| span.0)
    }

    /// `literal_name` for a typed initializer.
    fn literal_name(tree: &ExprTree) -> Option<&'static str> {
        Self::literal_spelling(tree)
    }

    /// The numeric value of a written number literal, for the `@Watch(1)` message.
    fn number_value(text: &str) -> Option<f64> {
        let text = text.replace('_', "");
        if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            return i64::from_str_radix(rest, 16).ok().map(|value| value as f64);
        }
        if let Some(rest) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
            return i64::from_str_radix(rest, 2).ok().map(|value| value as f64);
        }
        if let Some(rest) = text.strip_prefix("0o").or_else(|| text.strip_prefix("0O")) {
            return i64::from_str_radix(rest, 8).ok().map(|value| value as f64);
        }
        text.parse::<f64>().ok()
    }

    /// `literal_name`/value text of a typed literal expression.
    fn literal_string_value(expr: &Expr) -> Option<String> {
        let atom = Self::atom(&expr.tree())?;
        match atom.literal()? {
            crate::syntax::ast::LiteralValue::String(value) => Some(value.to_string()),
            _ => None,
        }
    }

    fn literal_number_value(expr: &Expr) -> Option<f64> {
        let atom = Self::atom(&expr.tree())?;
        match atom.literal()? {
            crate::syntax::ast::LiteralValue::Number { text, .. } => Self::number_value(&text),
            _ => None,
        }
    }

    /// `r_visit_property_definition`, read off the member event.
    fn property_definition_rule(
        &mut self,
        member: &crate::syntax::ast::Member,
        stack: &WalkStack<'_>,
    ) {
        // The assignability slice.
        self.judge_array_initializer(member.type_annotation(), member.initializer().as_ref());
        let current_class = self.current_class(stack);
        if !self.checker.lints {
            // The definite-assignment warning below is also gated on `lints`.
            return;
        }
        // `#name` field: at the `#`.
        if member.is_private() {
            if let Some(span) = self.member_name_span(member) {
                self.push(
                    "10605003",
                    span.0,
                    "Private \"#\" identifiers are not supported (arkts-no-private-identifiers)",
                );
            }
        }
        // A field annotated with an interface and initialised with an object literal.
        if let Some(annotation) = member.type_annotation() {
            if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
                if let Some(spelled) = annotation.name() {
                    if let Some(expected) = self.checker.member_types.get(&spelled).cloned() {
                        if let Some(initializer) = member.initializer() {
                            if let Some(atom) = Self::atom(&initializer.tree()) {
                                if atom.kind() == Some(AtomKind::Object) {
                                    if let Some(anchor) = self.member_key_start(member) {
                                        self.judge_literal(&spelled, &expected, &atom, anchor);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let in_struct = current_class
            .as_ref()
            .is_some_and(|class| self.checker.structs.contains(class));
        let decorators: Vec<crate::syntax::ast::Decorator> = member.decorators().collect();
        if in_struct && !decorators.is_empty() {
            let written: Vec<String> = decorators
                .iter()
                .map(|decorator| {
                    self.checker
                        .source
                        .get(decorator.span().0..decorator.span().1)
                        .unwrap_or("")
                        .to_string()
                })
                .collect();
            let declared = member.type_annotation().and_then(|annotation| {
                if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
                    annotation.name()
                } else {
                    None
                }
            });
            if let Some(property) = member.name() {
                if let Some((code, message)) =
                    crate::build::stage::process_component_member::member_rules::
                        forbidden_use_state_type_error(&written, &property, declared.as_deref())
                {
                    if let Some(anchor) = self.member_key_start(member) {
                        self.push(code, anchor, message);
                    }
                }
            }
        }
        // `10905313`: a static decorated field of a struct.
        if !decorators.is_empty() && member.is_static() && in_struct {
            if let Some(anchor) = self.member_key_start(member) {
                let _ = anchor;
            }
            if let Some(first) = decorators.first() {
                self.push(
                    "10905313",
                    first.span().0,
                    "The static variable of struct cannot be used together with built-in decorators.",
                );
            }
        }
        let has_bare = |wanted: &str| {
            decorators.iter().any(|decorator| {
                !decorator.is_call() && decorator.name().as_deref() == Some(wanted)
            })
        };
        // `10905304`: `@Link` takes no default value.
        if has_bare("Link") && member.initializer().is_some() && in_struct {
            if let Some(anchor) = self.member_key_start(member) {
                self.push(
                    "10905304",
                    anchor,
                    "The '@Link' property cannot be specified a default value.",
                );
            }
        }
        // `10905301` / `10905311`: `@Watch('name')` on a field has to name a struct method.
        for decorator in &decorators {
            if !decorator.is_call() || decorator.name().as_deref() != Some("Watch") {
                continue;
            }
            let arguments = decorator.arguments();
            let Some(argument) = arguments.first() else {
                continue;
            };
            if let Some(value) = Self::literal_string_value(argument) {
                let Some(class) = current_class.clone() else {
                    continue;
                };
                let known = self
                    .checker
                    .members
                    .get(&class)
                    .is_some_and(|set| set.contains(value.as_str()));
                if !known {
                    let literal = self
                        .checker
                        .source
                        .get(argument.span().0..argument.span().1)
                        .unwrap_or("")
                        .to_string();
                    self.push(
                        "10905301",
                        argument.span().0,
                        format!(
                            "'@Watch' cannot be used with {literal}. Apply it only to parameters that correspond to existing methods."
                        ),
                    );
                }
                continue;
            }
            let Some(number) = Self::literal_number_value(argument) else {
                continue;
            };
            let span = argument.span().0;
            self.push(
                "10505001",
                span,
                "Argument of type 'number' is not assignable to parameter of type 'string'.",
            );
            let printed = if number.fract() == 0.0 {
                format!("{}", number as i64)
            } else {
                format!("{number}")
            };
            self.push(
                "10905311",
                span,
                format!(
                    "'@Watch' cannot be used with '{printed}'. Apply it only to 'string' parameters."
                ),
            );
        }
        // `10905339`: a V1 decorator inside a V2 struct.
        let in_v2 = current_class
            .as_ref()
            .is_some_and(|class| self.checker.v2_classes.contains(class));
        if in_v2 {
            for decorator in &decorators {
                let Some(name) = decorator.name() else {
                    continue;
                };
                if decorator.is_call() {
                    continue;
                }
                if matches!(
                    name.as_str(),
                    "State"
                        | "Link"
                        | "Prop"
                        | "Provide"
                        | "Consume"
                        | "ObjectLink"
                        | "StorageLink"
                        | "StorageProp"
                ) {
                    self.push(
                        "10905339",
                        decorator.span().0 + 1,
                        format!(
                            "The '@{name}' decorator can only be used in a 'struct' decorated with '@Component'."
                        ),
                    );
                }
            }
        }
        // `10905337`: a V2-only decorator outside a struct.
        let v2_only = current_class.as_ref().is_some_and(|class| {
            !self.checker.v2_classes.contains(class)
                && !self.checker.observed_v2_classes.contains(class)
        });
        if !in_struct {
            for decorator in &decorators {
                let Some(name) = decorator.name() else {
                    continue;
                };
                if decorator.is_call() {
                    continue;
                }
                if matches!(
                    name.as_str(),
                    "Param" | "Local" | "Once" | "Event" | "Provider" | "Consumer"
                ) {
                    self.push(
                        "10905337",
                        decorator.span().0 + 1,
                        format!("The '@{name}' decorator can only be used with 'struct'."),
                    );
                }
            }
        }
        // `10905338`: a V2-only decorator inside a non-V2 struct.
        if v2_only && in_struct {
            for decorator in &decorators {
                let Some(name) = decorator.name() else {
                    continue;
                };
                if decorator.is_call() {
                    continue;
                }
                if matches!(
                    name.as_str(),
                    "Param"
                        | "Local"
                        | "Once"
                        | "Event"
                        | "Monitor"
                        | "Computed"
                        | "Provider"
                        | "Consumer"
                ) {
                    self.push(
                        "10905338",
                        decorator.span().0 + 1,
                        format!(
                            "The '@{name}' decorator can only be used in a 'struct' decorated with '@ComponentV2'."
                        ),
                    );
                }
            }
        }
        // `10905303` / `10605999`: an `@State` field without a default value.
        let state = has_bare("State");
        let untyped_with_custom_head = member.type_annotation().is_none()
            && decorators
                .iter()
                .any(|decorator| decorator.name().is_some_and(|name| name.contains('.')));
        if state && member.initializer().is_none() && in_struct && !untyped_with_custom_head {
            if let (Some(name), Some(anchor)) = (member.name(), self.member_key_start(member)) {
                if !member.is_optional() {
                    self.push(
                        "10605999",
                        anchor,
                        format!(
                            "Property '{name}' has no initializer and is not definitely assigned in the constructor."
                        ),
                    );
                }
                self.push(
                    "10905303",
                    anchor,
                    format!("The '@State' property '{name}' must be specified a default value."),
                );
            }
        }
        // A page's `@Link` with a default value: a warning.
        if has_bare("Link") && member.initializer().is_some() {
            if let (Some(class), Some(name), Some(anchor)) = (
                current_class.clone(),
                member.name(),
                self.member_key_start(member),
            ) {
                if self.checker.entries.contains(&class) {
                    self.checker.push(
                        "WARN",
                        "-",
                        anchor,
                        format!(
                            "The '@Entry' component '{class}' cannot have the '@Link' property '{name}'."
                        ),
                    );
                }
            }
        }
        // `arkts-no-definite-assignment`: `value!: number` (a warning).
        if member.is_definite() && !in_sendable_class_range(self.checker.source, member.span().0) {
            self.checker.push(
                "WARN",
                "-",
                member.span().0,
                "Definite assignment assertions are not supported (arkts-no-definite-assignment)"
                    .to_string(),
            );
        }
        // A declared primitive field whose literal initialiser is a different primitive.
        if let (Some(annotation), Some(initializer)) =
            (member.type_annotation(), member.initializer())
        {
            if let (Some(declared), Some(given)) = (
                Self::primitive_ty(&annotation),
                Self::literal_name(&initializer.tree()),
            ) {
                if declared != given {
                    if let Some(anchor) = self.member_key_start(member) {
                        self.push(
                            "10505001",
                            anchor,
                            trace_rule(
                                "L9825",
                                format!("Type '{given}' is not assignable to type '{declared}'."),
                            ),
                        );
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- class declarations (C10 round 5)
//
// `checker/class_rules.rs`'s `r_visit_class`, read off the class `Item` / class-expression
// `Item` and its `Members`. The build-body rules reuse the same text / UI-view helpers the `oxc`
// arm calls, so the two arms judge the same bytes; the UI-view half is retired with C11.

impl TypeRun<'_, '_> {
    fn decorator_is(item: &crate::syntax::ast::Item, wanted: &str) -> bool {
        item.decorators()
            .any(|decorator| !decorator.is_call() && decorator.name().as_deref() == Some(wanted))
    }

    fn member_decorator_name(decorator: &crate::syntax::ast::Decorator) -> Option<String> {
        decorator.name()
    }

    fn member_has_decorator(member: &crate::syntax::ast::Member, wanted: &str) -> bool {
        member
            .decorators()
            .any(|decorator| decorator.name().as_deref() == Some(wanted))
    }

    /// `lifecycle_parameter_count`: TS counts the rest parameter as one too.
    fn lifecycle_parameter_count(member: &crate::syntax::ast::Member) -> usize {
        let count = member.parameters().count();
        let rest = member.parameters().any(|parameter| parameter.is_rest());
        count + usize::from(rest)
    }

    /// `lifecycle_reuse_parameter_is_wrong`.
    fn lifecycle_reuse_parameter_is_wrong(member: &crate::syntax::ast::Member) -> bool {
        let mut parameters: Vec<crate::syntax::ast::Parameter> = member.parameters().collect();
        let rest = parameters.iter().any(|parameter| parameter.is_rest());
        if parameters.len() + usize::from(rest) != 1 {
            return true;
        }
        let Some(parameter) = parameters.first_mut() else {
            return true;
        };
        let Some(annotation) = parameter.type_annotation() else {
            return true;
        };
        if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) {
            let allowed = matches!(
                annotation.name().as_deref(),
                Some("Record") | Some("Object") | Some("ESObject") | Some("object")
            );
            return !allowed;
        }
        // Lower-case `object` is the keyword, not a type reference.
        if annotation.form() == TyForm::Predefined && annotation.name().as_deref() == Some("object")
        {
            return false;
        }
        true
    }

    /// `lifecycle_method_anchor`: the previous token's end, i.e. the name's start walked back
    /// over whitespace.
    fn lifecycle_method_anchor(&self, member: &crate::syntax::ast::Member) -> usize {
        let Some((start, _)) = member.name_span() else {
            return member.span().0;
        };
        let bytes = self.checker.source.as_bytes();
        let mut anchor = start;
        while anchor > 0 && bytes.get(anchor - 1).is_some_and(u8::is_ascii_whitespace) {
            anchor -= 1;
        }
        anchor
    }

    /// `r_visit_class`, for a class declaration or class expression.
    fn class_rule(&mut self, item: &crate::syntax::ast::Item, stack: &WalkStack<'_>) {
        // `const A = class { … }`: a class literal, anchored at the `class` keyword.
        if self.checker.lints && item.name().is_none() && !has_anonymous_struct(self.checker.source)
        {
            self.push(
                "10605050",
                item.span().0,
                "Class literals are not supported (arkts-no-class-literals)",
            );
        }
        let has_name = item.name().is_some();
        let name = item.name().unwrap_or_default();
        // `10905114`: a `@Builder` method outside a struct.
        if !self.checker.structs.contains(&name) {
            for member in item.members() {
                if !matches!(
                    member.class_element_kind(),
                    ClassElementKind::Method
                        | ClassElementKind::Constructor
                        | ClassElementKind::Getter
                        | ClassElementKind::Setter
                ) {
                    continue;
                }
                for decorator in member.decorators() {
                    if !decorator.is_call() && decorator.name().as_deref() == Some("Builder") {
                        self.push(
                            "10905114",
                            decorator.span().0 + 1,
                            "Use the '@Builder' decorator only in the global scope or in a struct.",
                        );
                    }
                }
            }
        }
        let entry = Self::decorator_is(item, "Entry");
        let component = Self::decorator_is(item, "Component");
        let v2 = Self::decorator_is(item, "ComponentV2");
        let declared_as_struct = self
            .checker
            .source
            .get(item.span().0..)
            .is_some_and(|rest| rest.trim_start().starts_with("struct "))
            || self.checker.structs.contains(&name);
        if !self.checker.lints {
            return;
        }
        // The lifecycle-decorator rules.
        for member in item.members() {
            let decorators: Vec<crate::syntax::ast::Decorator> = member.decorators().collect();
            for decorator in &decorators {
                let Some(bare) = Self::member_decorator_name(decorator) else {
                    continue;
                };
                let lifecycle =
                    crate::build::stage::pre_define::COMPONENT_LIFECYCLE_MEMBER_DECORATOR
                        .iter()
                        .any(|entry| entry.strip_prefix('@') == Some(bare.as_str()));
                if !lifecycle {
                    continue;
                }
                if !declared_as_struct {
                    self.push(
                        "10905337",
                        decorator.span().0 + 1,
                        format!("The '@{bare}' decorator can only be used with 'struct'."),
                    );
                    continue;
                }
                if member.class_element_kind() != ClassElementKind::Method {
                    continue;
                }
                if !has_name {
                    continue;
                }
                if bare == "ComponentReuse" {
                    if component && Self::lifecycle_reuse_parameter_is_wrong(&member) {
                        let anchor = self.lifecycle_method_anchor(&member);
                        self.push(
                            "10905369",
                            anchor,
                            "In a struct decorated with '@Component', the function decorated with '@ComponentReuse' should have only one input parameter of the following type: Record<string, Object | null | undefined>.",
                        );
                    }
                    continue;
                }
                if Self::lifecycle_parameter_count(&member) > 0 {
                    let anchor = self.lifecycle_method_anchor(&member);
                    self.push(
                        "10905371",
                        anchor,
                        format!("Methods decorated with '@{bare}' cannot have input parameters."),
                    );
                }
            }
        }
        // `10905209`: non-UI statements in a `@Builder` method body.
        if declared_as_struct {
            for member in item.members() {
                if member.class_element_kind() != ClassElementKind::Method {
                    continue;
                }
                let decorators: Vec<crate::syntax::ast::Decorator> = member.decorators().collect();
                // `10905121` / `10905125`: multiple built-in decorators on one method.
                if decorators.len() > 1 {
                    const BUILTIN: [&str; 20] = [
                        "Builder",
                        "Styles",
                        "BuilderParam",
                        "LocalBuilder",
                        "Extend",
                        "AnimatableExtend",
                        "Watch",
                        "Track",
                        "Require",
                        "State",
                        "Prop",
                        "Link",
                        "Provide",
                        "Consume",
                        "ObjectLink",
                        "StorageLink",
                        "StorageProp",
                        "LocalStorageLink",
                        "LocalStorageProp",
                        "Computed",
                    ];
                    let names: Vec<String> = decorators
                        .iter()
                        .filter_map(|decorator| decorator.name())
                        .collect();
                    let all_builtin = !names.is_empty()
                        && names.iter().all(|name| BUILTIN.contains(&name.as_str()));
                    let states = names
                        .iter()
                        .filter(|name| {
                            matches!(
                                name.as_str(),
                                "State"
                                    | "Prop"
                                    | "Link"
                                    | "Provide"
                                    | "Consume"
                                    | "ObjectLink"
                                    | "StorageLink"
                                    | "StorageProp"
                                    | "LocalStorageLink"
                                    | "LocalStorageProp"
                            )
                        })
                        .count();
                    if all_builtin && states < 2 {
                        if let Some(first) = decorators.first() {
                            let local_builder = names.iter().any(|name| name == "LocalBuilder");
                            let (code, message) = if local_builder {
                                (
                                    "10905125",
                                    "The member property or method can not be decorated by multiple decorators.",
                                )
                            } else {
                                (
                                    "10905121",
                                    "The member property or method can not be decorated by multiple built-in decorators.",
                                )
                            };
                            self.push(code, first.span().0, message);
                        }
                    }
                }
                if !Self::member_has_decorator(&member, "Builder") {
                    continue;
                }
                let Some(body) = member.block_body() else {
                    continue;
                };
                for statement in body.items() {
                    let at = match statement.kind() {
                        ItemKind::LexicalDeclaration
                        | ItemKind::VariableDeclaration
                        | ItemKind::UsingDeclaration => Some(statement.span().0),
                        _ => match statement.statement_shape() {
                            Some(StatementShape::Return(_)) => Some(statement.span().0),
                            _ => None,
                        },
                    };
                    if let Some(at) = at {
                        self.push(
                            "10905209",
                            at,
                            "Only UI component syntax can be written here.",
                        );
                    }
                }
            }
        }
        // `10905337`: a state decorator on a plain class's field.
        if !component && !v2 && !declared_as_struct {
            for member in item.members() {
                if member.class_element_kind() != ClassElementKind::Field {
                    continue;
                }
                for decorator in member.decorators() {
                    let Some(decorator_name) = decorator.name() else {
                        continue;
                    };
                    if decorator.is_call() {
                        continue;
                    }
                    if !matches!(
                        decorator_name.as_str(),
                        "State" | "Prop" | "Link" | "Provide"
                    ) {
                        continue;
                    }
                    self.push(
                        "10905337",
                        decorator.span().0 + 1,
                        format!(
                            "The '@{decorator_name}' decorator can only be used with 'struct'."
                        ),
                    );
                }
            }
        }
        // `10905103`: a `@Component` struct needs exactly one `build` method.
        if component {
            let builds = item
                .members()
                .filter(|member| {
                    matches!(member.class_element_kind(), ClassElementKind::Method)
                        && member.name().as_deref() == Some("build")
                })
                .count();
            if builds != 1 && has_name {
                // `oxc` anchors at the struct name, not at the first decorator, and reports only
                // when the class carries one (`class.id` is `Some`): the masked view of an
                // anonymous `struct {}` is a nameless `class {}`, and the reference answers that
                // spelling with `10905232`/`10905238` only. Found by
                // `c14_entry_arms_agree_on_the_snippets` once `task-246` made the arms compare
                // for real (before the flip both arms dispatched the typed walk, so the snippet
                // gate could not see this divergence).
                let name_at = self
                    .checker
                    .source
                    .get(item.span().0..item.span().1)
                    .and_then(|text| text.find(name.as_str()))
                    .map(|found| item.span().0 + found)
                    .unwrap_or(item.span().0);
                self.push(
                    "10905103",
                    name_at,
                    format!(
                        "The struct '{name}' must have at least and at most one 'build' method."
                    ),
                );
            }
        }
        // Duplicate field / method identifiers.
        let mut fields: Vec<(String, usize)> = Vec::new();
        let mut methods: Vec<(String, usize)> = Vec::new();
        for member in item.members() {
            let decorated = member.decorators().next().is_some();
            match member.class_element_kind() {
                ClassElementKind::Field if decorated => {
                    if let (Some(member_name), Some(span)) = (member.name(), member.name_span()) {
                        fields.push((member_name, span.0));
                    }
                }
                ClassElementKind::Method => {
                    if let (Some(member_name), Some(span)) = (member.name(), member.name_span()) {
                        methods.push((member_name, span.0));
                    }
                }
                _ => {}
            }
        }
        for (field_name, field_start) in &fields {
            let Some((_, method_start)) = methods.iter().find(|(method, _)| method == field_name)
            else {
                continue;
            };
            let message = format!("Duplicate identifier '{field_name}'.");
            self.push("10505001", *field_start, &message);
            self.push("10505001", *method_start, &message);
        }
        // `Checker::every_data_field`: the file-wide copy `scan_call_sites` reads. A
        // `build()` body is blanked in the `oxc` view, so a `this.<field>(…)` there is found in
        // the token stream instead of the walk, and the name has to outlive the class walk.
        // `r_visit_class` fills it for the `oxc` arm (`class_rules.rs`); the typed walk is the
        // only walk under `--features syntax`, so it fills it here, with the same predicate and
        // the same display spelling.
        if self.checker.lints {
            for member in item.members() {
                if member.class_element_kind() != ClassElementKind::Field
                    || member.decorators().next().is_none()
                {
                    continue;
                }
                let (Some(field_name), Some(annotation)) =
                    (member.name(), member.type_annotation())
                else {
                    continue;
                };
                let display =
                    if annotation.tails().is_empty() && annotation.form() == TyForm::Predefined {
                        match annotation.name().as_deref() {
                            Some("number") => Some("Number"),
                            Some("string") => Some("String"),
                            Some("boolean") => Some("Boolean"),
                            _ => None,
                        }
                    } else {
                        None
                    };
                let Some(display) = display else {
                    continue;
                };
                self.checker.every_data_field.push((field_name, display));
            }
        }
        // `10905209` / `10905210` / `10905204` / the UI-view rules for an entry component's
        // `build()` body.
        if entry || component {
            for member in item.members() {
                if member.class_element_kind() != ClassElementKind::Method
                    || member.name().as_deref() != Some("build")
                {
                    continue;
                }
                let from = member.span().0;
                let Some(brace) = self.checker.source[from..].find('{').map(|at| from + at) else {
                    continue;
                };
                let Some(body) = build_body(self.checker.source, brace) else {
                    continue;
                };
                let brace_end = body.brace + 1 + body.span_len;
                for offset in &body.declarations {
                    self.push(
                        "10905209",
                        *offset,
                        "Only UI component syntax can be written here.",
                    );
                }
                let builders: std::collections::HashSet<String> = item
                    .members()
                    .filter(|member| {
                        member.class_element_kind() == ClassElementKind::Method
                            && Self::member_has_decorator(member, "Builder")
                    })
                    .filter_map(|member| member.name())
                    .collect();
                for (offset, quoted) in non_component_statements(
                    self.checker.source,
                    (body.brace, brace_end),
                    &builders,
                ) {
                    self.push(
                        "10905204",
                        offset,
                        format!("'{quoted}' does not meet UI component syntax."),
                    );
                }
                // The three UI-body rules read the typed tree (C11): the component tree and
                // the attribute chains come from `builder_statement` payloads, so no callback
                // text is inserted and every offset is already a source offset.
                self.ui_ranges.push((body.brace, brace_end));
                if let Some(block) = member.block_body() {
                    let nodes = super::ui_tree::nodes_of_block(self.checker.source, &block);
                    self.ui_restricted_children(&nodes);
                    self.ui_nesting(&nodes);
                    self.ui_builder_attributes(&nodes);
                }
                for (start, end) in &body.statements {
                    for offset in button_label_with_children(self.checker.source, (*start, *end)) {
                        self.push(
                            "10905202",
                            offset,
                            "The Button component with a label parameter can not have any child.",
                        );
                    }
                }
                let conditional_root = body.statements.first().is_some_and(|(start, _)| {
                    let text = self.checker.source[*start..].trim_start();
                    text.starts_with("if ") || text.starts_with("if(")
                });
                if body.nodes > 1 && !conditional_root {
                    self.push(
                        "10905210",
                        body.brace + 1,
                        "In an '@Entry' decorated component, the 'build' method can have only one root node, which must be a container component.",
                    );
                }
            }
        }
        let _ = stack;
    }
}

// ---------------------------------------------------------------- imports (C10 round 6)
//
// `checker/imports.rs`: the Kit and system-module rules. The table bookkeeping half runs in
// `import_state`; these are the diagnostics.

impl TypeRun<'_, '_> {
    /// The `'…'` module-specifier token start: `oxc`'s `import.source.span.start`.
    fn import_source_start(&self, item: &crate::syntax::ast::Item, request: &str) -> Option<usize> {
        let (start, end) = item.span();
        let text = self.checker.source.get(start..end)?;
        let double = format!("\"{request}\"");
        let single = format!("'{request}'");
        let mut found: Option<usize> = None;
        for needle in [&double, &single] {
            if let Some(at) = text.find(needle.as_str()) {
                found = Some(found.map_or(at, |current| current.max(at)));
            }
        }
        found.map(|at| start + at)
    }

    fn import_rule(&mut self, item: &crate::syntax::ast::Item) {
        let Some(request) = item.import_source() else {
            return;
        };
        let specifiers: Vec<crate::syntax::ast::ImportSpecifier> = item.import_specifiers();
        let has_default = item.import_default().is_some();
        let has_namespace = item.import_namespace().is_some();
        if request.starts_with("@kit.") {
            if specifiers.is_empty() && !has_default && !has_namespace {
                self.push(
                    "10311008",
                    item.span().0,
                    format!(
                        "Can not use empty import(side-effect import) statement with Kit '{request}'."
                    ),
                );
            } else if let Some(table) = crate::build::stage::process_import::kit_table(&request) {
                for specifier in &specifiers {
                    let Some(name) = specifier.imported() else {
                        continue;
                    };
                    if table.contains_key(&name) {
                        continue;
                    }
                    self.push(
                        "10505001",
                        specifier.span().0,
                        format!("Module '\"{request}\"' has no exported member '{name}'."),
                    );
                }
            }
        }
        // `check_system_request`.
        if !(request.starts_with("@ohos.")
            || request.starts_with("@system.")
            || request.starts_with("@hms.")
            || request.starts_with("@kit."))
        {
            return;
        }
        if !request.starts_with("@kit.") && system_module_declared(&request) == Some(false) {
            let at = self
                .import_source_start(item, &request)
                .unwrap_or_else(|| item.span().0);
            self.push(
                "10505001",
                at,
                format!("Cannot find module '{request}' or its corresponding type declarations."),
            );
            return;
        }
        for specifier in &specifiers {
            let Some(imported) = specifier.imported() else {
                continue;
            };
            let lookup = kit_member_module(&request, &imported).unwrap_or_else(|| request.clone());
            if system_module_has_symbol(&lookup, &imported) == Some(false)
                && !request.starts_with("@kit.")
            {
                self.push(
                    "10505001",
                    specifier.span().0,
                    format!(
                        "Module '\"{request}\"' has no exported member '{imported}'. Did you mean to use 'import {imported} from \"{request}\"' instead?"
                    ),
                );
            }
        }
    }
}
// ---------------------------------------------------------------- UI tree (C11)
//
// The build-body UI rules read the typed tree instead of the rewritten `UiView` text: a
// `builder_statement` already carries its name, its attributes (both segments of the chain, in
// source order) and its block, so the component tree and the attribute chains need no text view
// and no callback text is inserted anywhere. Every offset below is a **source** offset. The tree
// itself (and the block-less spelling) lives in `checker/ui_tree.rs`, shared with the main
// entry's UI rules (`checker/ui_typed.rs`).

impl TypeRun<'_, '_> {
    /// `10905219`: a component whose SDK table restricts its children holds another one.
    fn ui_restricted_children(&mut self, nodes: &[super::ui_tree::UiNode]) {
        let known = known_components();
        let mut found: Vec<(usize, String, String)> = Vec::new();
        fn walk(
            nodes: &[super::ui_tree::UiNode],
            known: &std::collections::HashSet<String>,
            found: &mut Vec<(usize, String, String)>,
        ) {
            for node in nodes {
                if let Some(allowed) = component_children(&node.name) {
                    let offender = node.children.iter().find(|child| {
                        !matches!(child.name.as_str(), "ForEach" | "LazyForEach" | "Repeat")
                            && known.contains(&child.name)
                            && !allowed.iter().any(|name| name == &child.name)
                    });
                    if offender.is_some() {
                        found.push((node.start, node.name.clone(), allowed.join(",")));
                    }
                }
                walk(&node.children, known, found);
            }
        }
        walk(nodes, &known, &mut found);
        for (offset, parent, allowed) in found {
            self.push(
                "10905219",
                offset,
                format!("The component '{parent}' can only have the child component '{allowed}'."),
            );
        }
    }

    /// `10905201`: a component nested under a parent its SDK table does not allow.
    fn ui_nesting(&mut self, nodes: &[super::ui_tree::UiNode]) {
        let mut found: Vec<(usize, String, String)> = Vec::new();
        fn walk(
            nodes: &[super::ui_tree::UiNode],
            stack: &mut Vec<String>,
            found: &mut Vec<(usize, String, String)>,
        ) {
            for node in nodes {
                if let Some(allowed) = component_parents(&node.name) {
                    if let Some(parent) = stack.last() {
                        if !allowed.iter().any(|name| name == parent) {
                            found.push((node.start, node.name.clone(), allowed.join(",")));
                        }
                    }
                }
                stack.push(node.name.clone());
                walk(&node.children, stack, found);
                stack.pop();
            }
        }
        walk(nodes, &mut Vec::new(), &mut found);
        for (offset, child, allowed) in found {
            self.push(
                "10905201",
                offset,
                format!(
                    "The '{child}' component can only be nested in the '{allowed}' parent component."
                ),
            );
        }
    }

    /// `10505001`: an attribute link the component does not have. `oxc` reports it per chain
    /// root, so a child's own chain and the block-less spelling both land here.
    fn ui_attribute_judgement(&mut self, owner: &str, name: &str, anchor: usize) {
        if component_accepts(owner, name) != Some(false) {
            return;
        }
        if self.checker.style_names.contains(name) || is_extend_style(name) {
            return;
        }
        self.push(
            "10505001",
            anchor,
            trace_rule(
                "L9446",
                format!("Property '{name}' does not exist on type '{owner}Attribute'."),
            ),
        );
    }

    /// The attribute links a component's own chain carries.
    fn ui_builder_attributes(&mut self, nodes: &[super::ui_tree::UiNode]) {
        for node in nodes {
            for attribute in &node.attributes {
                self.ui_attribute_judgement(&node.name, &attribute.name, attribute.anchor);
            }
            self.ui_builder_attributes(&node.children);
        }
    }

    /// The attribute chains an `EXPRESSION` event holds, when it sits inside a judged build body.
    fn ui_expression_attributes(&mut self, tree: &ExprTree) {
        if self.ui_ranges.is_empty() {
            return;
        }
        let start = tree.span().0;
        if !self
            .ui_ranges
            .iter()
            .any(|range| start >= range.0 && start < range.1)
        {
            return;
        }
        let mut current = tree;
        while let ExprTree::Suffix(suffix) = current {
            if suffix.operator() == SuffixOp::Call {
                if let Some((_, name, anchor)) = member_parts_of(suffix.base()) {
                    if let Some(owner) = Self::leftmost_identifier(suffix.base()) {
                        self.ui_attribute_judgement(&owner, &name, anchor);
                    }
                }
            }
            current = suffix.base();
        }
    }

    /// The leftmost identifier of a chain (`Column().width(1)` → `Column`).
    fn leftmost_identifier(tree: &ExprTree) -> Option<String> {
        let mut current = tree;
        loop {
            match current {
                ExprTree::Atom(_) => return Self::identifier(current),
                ExprTree::Suffix(suffix) => current = suffix.base(),
                ExprTree::Binary(binary) => current = binary.left(),
                ExprTree::Assign(assign) => current = assign.left(),
                ExprTree::Cast(cast) => current = cast.operand(),
                ExprTree::Prefix(prefix) => current = prefix.operand(),
                ExprTree::Ternary(ternary) => current = ternary.condition(),
            }
        }
    }
}
