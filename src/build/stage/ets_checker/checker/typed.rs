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
//! ## What the typed base cannot answer, and is therefore left to the `oxc` base
//!
//! `member_types` and `members` carry interface `extends` inheritance in
//! `helpers/ast_walk.rs` (`interface Derived extends Base` inherits `Base`'s members, eight
//! rounds). The facade has no accessor for `extends_type_clause` — `Item::super_class` reads
//! `CLASS_HERITAGE`, which the interface grammar does not use — so the typed base answers the
//! declared members only. C7 (`semantic_types.rs`, members/heritage/declaration-graph) lands the
//! interface heritage edges; until then those two tables stay on the `oxc` base in the syntax
//! arm, and the gate counts the files where inheritance changes the answer
//! (`interface-extends-gap`).

use std::collections::{BTreeSet, HashMap, HashSet};

use super::super::inference::{DeclaredShapes, TypeShape};
use super::DerivedTables;
use crate::syntax::ast::{
    Accessibility, AtomKind, CastOp, ClassElementKind, Expr, ExprTree, Item, ItemKind,
    LiteralClass, Member, Parameter, SyntaxTree, Ty, TyForm, TyTree,
};
use crate::syntax::query::walk::{walk, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor};

/// Parse once and answer every table; `None` when the tree is unavailable (parse failure or a
/// non-empty recovery-region list). A `None` answer is never read as "no declarations".
pub(super) fn tables_from_tree(source: &str) -> Option<DerivedTables> {
    let tree = SyntaxTree::parse(source).ok()?;
    if !tree.errors().is_empty() {
        return None;
    }
    let mut collector = Collector::default();
    walk(&tree, &mut collector);
    Some(collector.finish(&tree))
}

/// One member, as the member tables need it.
struct MemberFacts {
    name: Option<String>,
    kind: ClassElementKind,
    is_static: bool,
    accessibility: Option<Accessibility>,
    is_optional: bool,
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

#[derive(Default)]
struct Collector {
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
    shapes_types: HashMap<String, TypeShape>,
    functions: Vec<FunctionFacts>,
    merges: Vec<(String, usize)>,
    interface_names: HashSet<String>,
}

impl Collector {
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
        // `declared_shapes`'s type pass: a class is an object type. The `oxc` base does this in
        // one pass over the source, so the same source order keeps the same last-write-wins.
        self.shapes_types.insert(name.clone(), TypeShape::Object);
        self.merges.push((name.clone(), item.start()));

        let members: Vec<MemberFacts> = item.members().map(|member| member_facts(&member)).collect();
        for member in &members {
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
                    .map(|parameter| {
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
        self.shapes_types.insert(name.clone(), TypeShape::Object);
        let mut member_names: HashSet<String> = HashSet::new();
        let mut types: HashMap<String, String> = HashMap::new();
        let mut optional: HashSet<String> = HashSet::new();
        for member in item.members() {
            let kind = member.class_element_kind();
            let Some(member_name) = member.name() else {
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
        self.member_types.insert(name.clone(), types);
        if !optional.is_empty() {
            self.optional_members.insert(name, optional);
        }
    }

    fn enum_item(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        self.enums.insert(name.clone());
        self.shapes_types.insert(name, TypeShape::Indexable);
    }

    fn type_alias_item(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        self.merges.push((name.clone(), item.start()));
        let shape = item
            .type_alias_type()
            .map(|ty| shape_of_type(&ty, &self.shapes_types))
            .unwrap_or(TypeShape::Unknown);
        self.shapes_types.insert(name, shape);
    }

    fn function_declaration(&mut self, item: &Item, stack: &WalkStack<'_>) {
        let Some(name) = item.name() else {
            return;
        };
        // `module_scope_function_declarations`: the `oxc` base reports the function
        // declarations whose direct parent is the program or a namespace `ModuleBlock`. On
        // the stack that is "the nearest container is Program or Namespace" — a function
        // inside a block / function / method body is not module scope.
        let module_scope = matches!(
            stack.nearest_container().and_then(|frame| frame.container()),
            Some(ContainerKind::Program) | Some(ContainerKind::Namespace)
        );
        if module_scope {
            self.module_functions.insert(item.start());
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
                .filter_map(|parameter| {
                    parameter
                        .name()
                        .map(|name| (name, parameter.constraint()))
                })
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
                self.array_elements.insert(name.clone(), spelling.to_string());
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

    /// The `declared_shapes` type pass' import half.
    fn import_declaration(&mut self, item: &Item) {
        let Some(request) = item.import_source() else {
            return;
        };
        if item.is_side_effect_import() {
            return;
        }
        let shape = if request.starts_with('.') {
            TypeShape::Object
        } else {
            TypeShape::Indexable
        };
        for specifier in item.import_specifiers() {
            if let Some(local) = specifier.local() {
                self.shapes_types.insert(local, shape);
            }
        }
        if let Some(default) = item.import_default() {
            self.shapes_types.insert(default, shape);
        }
        if let Some(namespace) = item.import_namespace() {
            self.shapes_types.insert(namespace, shape);
        }
    }

    fn finish(self, tree: &SyntaxTree) -> DerivedTables {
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
                .map(|parameter| match &parameter.type_ann {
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
                })
                .collect();
            if spelled.iter().any(|spelling| spelling != "_") {
                parameter_types.insert(function.name.clone(), spelled);
            }
            let named: Vec<String> = function
                .params
                .iter()
                .map(|parameter| match &parameter.type_ann {
                    Some(annotation)
                        if matches!(annotation.form(), TyForm::Identifier | TyForm::Generic) =>
                    {
                        let spelled = annotation.name().unwrap_or_default();
                        if self.interface_names.contains(&spelled) {
                            spelled
                        } else {
                            String::new()
                        }
                    }
                    _ => String::new(),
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

        // Second pass: `DeclaredShapes`'s value / field half, read against the complete type
        // table (the `oxc` base runs the same two passes in the same order).
        let types = self.shapes_types;
        let mut second = SecondPass {
            types: &types,
            values: HashMap::new(),
            fields: HashMap::new(),
        };
        walk(tree, &mut second);
        // The second pass' borrow of `types` ends with the destructure, so the map can move into
        // `DeclaredShapes` afterwards.
        let SecondPass { types: _, values, fields } = second;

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
            shapes: DeclaredShapes {
                types,
                values,
                fields,
            },
            private_members: self.private_members,
            protected_members: self.protected_members,
        }
    }
}

impl WalkVisitor for Collector {
    fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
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
                    ItemKind::Import => self.import_declaration(&item),
                    _ => {}
                }
            }
            WalkClass::Expression => self.function_expression(node),
            _ => {}
        }
    }
}

/// The second walk `declared_shapes` runs: values and class fields, against the finished type
/// table.
struct SecondPass<'a> {
    types: &'a HashMap<String, TypeShape>,
    values: HashMap<String, TypeShape>,
    fields: HashMap<String, HashMap<String, TypeShape>>,
}

impl SecondPass<'_> {
    fn parameters(&mut self, parameters: crate::syntax::ast::Parameters) {
        for parameter in parameters {
            if let Some(name) = parameter
                .binding()
                .and_then(|binding| binding.identifier_name().map(str::to_owned))
            {
                if let Some(annotation) = parameter.type_annotation() {
                    let shape = shape_of_type(&annotation, self.types);
                    self.values.insert(name, shape);
                }
            }
        }
    }

    fn statement_declarators(&mut self, item: &Item) {
        for declarator in item.declarators() {
            let Some(name) = declarator
                .binding()
                .and_then(|binding| binding.identifier_name().map(str::to_owned))
            else {
                continue;
            };
            let shape = match declarator.type_annotation() {
                Some(annotation) => shape_of_type(&annotation, self.types),
                None => declarator
                    .initializer()
                    .map(|initializer| shape_of_initialiser(&initializer))
                    .unwrap_or(TypeShape::Unknown),
            };
            self.values.insert(name, shape);
        }
    }

    fn class_fields(&mut self, item: &Item) {
        let Some(name) = item.name() else {
            return;
        };
        for member in item.members() {
            if member.class_element_kind() != ClassElementKind::Field {
                continue;
            }
            let (Some(field), Some(annotation)) = (member.name(), member.type_annotation()) else {
                continue;
            };
            let shape = shape_of_type(&annotation, self.types);
            self.fields.entry(name.clone()).or_default().insert(field, shape);
        }
    }
}

impl WalkVisitor for SecondPass<'_> {
    fn enter(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
        match node.class() {
            WalkClass::Declaration => {
                let Some(item) = node.item() else {
                    return;
                };
                match item.kind() {
                    ItemKind::LexicalDeclaration
                    | ItemKind::VariableDeclaration
                    | ItemKind::UsingDeclaration => self.statement_declarators(&item),
                    ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                        self.class_fields(&item)
                    }
                    ItemKind::Function | ItemKind::ArktsFunction => {
                        self.parameters(item.parameters())
                    }
                    _ => {}
                }
            }
            WalkClass::ClassMember => {
                if let Some(member) = node.member() {
                    if member.is_method() {
                        self.parameters(member.parameters());
                    }
                }
            }
            WalkClass::Expression => {
                let Some(atom) = node.atom() else {
                    return;
                };
                match atom.kind() {
                    Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
                        if let Some(parts) = atom.function_parts() {
                            self.parameters(parts.parameters());
                        }
                    }
                    Some(AtomKind::ArrowFunction) => {
                        if let Some(parts) = atom.arrow_parts() {
                            for parameter in parts.params() {
                                if let Some(name) = parameter
                                    .binding()
                                    .and_then(|binding| binding.identifier_name().map(str::to_owned))
                                {
                                    if let Some(annotation) = parameter.type_annotation() {
                                        let shape = shape_of_type(&annotation, self.types);
                                        self.values.insert(name, shape);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn member_facts(member: &Member) -> MemberFacts {
    MemberFacts {
        name: member.name(),
        kind: member.class_element_kind(),
        is_static: member.is_static(),
        accessibility: member.accessibility(),
        is_optional: member.is_optional(),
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
    cast.cast_type()
        .as_ref()
        .is_some_and(is_any_or_unknown)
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
    let Some(callee) = parts.callee() else {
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

/// The shape a type annotation declares — `helpers/decl.rs` `shape_of_type`, read off the
/// restored type tree.
fn shape_of_type(annotation: &Ty, types: &HashMap<String, TypeShape>) -> TypeShape {
    shape_of_tree(&annotation.tree(), types)
}

fn shape_of_tree(tree: &TyTree, types: &HashMap<String, TypeShape>) -> TypeShape {
    match tree {
        TyTree::Atom(ty) => shape_of_atom(ty, types),
        TyTree::Array { .. } => TypeShape::Sequence,
        TyTree::Union { .. } => {
            let shapes: Vec<TypeShape> = tree
                .union_terms()
                .into_iter()
                .map(|term| shape_of_tree(term, types))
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
        TyTree::Intersection { .. } => TypeShape::Object,
        _ => TypeShape::Unknown,
    }
}

fn shape_of_atom(ty: &Ty, types: &HashMap<String, TypeShape>) -> TypeShape {
    match ty.form() {
        TyForm::Predefined => match ty.text().trim() {
            "string" | "any" | "unknown" | "never" => TypeShape::Indexable,
            _ => TypeShape::Unknown,
        },
        TyForm::Identifier | TyForm::Generic => shape_of_reference(ty.name(), types),
        TyForm::Nested => TypeShape::Indexable,
        TyForm::Object => TypeShape::Object,
        TyForm::Tuple => TypeShape::Sequence,
        TyForm::Parenthesized => ty
            .inner_type()
            .map(|inner| shape_of_type(&inner, types))
            .unwrap_or(TypeShape::Unknown),
        _ => TypeShape::Unknown,
    }
}

fn shape_of_reference(name: Option<String>, types: &HashMap<String, TypeShape>) -> TypeShape {
    let Some(bare) = name else {
        return TypeShape::Unknown;
    };
    match bare.as_str() {
        "Array" | "ReadonlyArray" | "ArrayLike" | "ConcatArray" | "Tuple" => TypeShape::Sequence,
        "Record" | "ReadonlyRecord" | "Map" | "ReadonlyMap" | "String" | "esObject" => {
            TypeShape::Indexable
        }
        _ if crate::build::stage::arkts_linter::TYPED_ARRAY_NAMES.contains(&bare.as_str()) => {
            TypeShape::Sequence
        }
        _ => types.get(&bare).copied().unwrap_or(TypeShape::Indexable),
    }
}

fn shape_of_initialiser(initializer: &Expr) -> TypeShape {
    let tree = initializer.tree();
    if !matches!(&tree, ExprTree::Atom(_)) {
        return TypeShape::Unknown;
    }
    let Some(atom) = tree.atom() else {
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

