//! AIM→AIM passes: the one place a lowered file is rewritten before the back end reads it.
//!
//! The contract is `D11-DESIGN.md` §3.1, eight mechanically decidable clauses. In short: a pass
//! takes an [`AimFile`] and the build-side facts AIM must not carry ([`PassFacts`]), changes
//! nodes in place, and answers a [`PassReport`] whose `edits` is the number of edits it made —
//! so a second run over its own output reports `edits == 0` (idempotence). It does not print,
//! does not parse, and never reads a string of TypeScript: the text half of the old passes is
//! retired, and `aim_stage` keeps only the read-only projection the text currency still needs.
//!
//! Two rules make the framework safe to grow pass by pass:
//!
//! * **No trait visitor.** The walkers take a closure. A trait would let a pass forget a node
//!   kind and still compile; a closure over an exhaustive `match` cannot — the compiler names
//!   the missing variant. The same reason `TYPED-AST-DESIGN.md` §4.1 gives.
//! * **The statement walker does not enter expression positions**, and the expression walker
//!   does. P1's slice is the statement and declaration family only: a declaration written
//!   inside an expression (an arrow body, an argument) is not a declaration the directive mask
//!   could have named, and matching a same-named declaration there is a shape the old token
//!   scan would hit by accident (`aim_stage.rs`, the comment on the old `statement_directives`
//!   default arm). Keeping the two walks apart is what makes P1 byte-for-byte the old walk.
//!
//! Each pass has one switch, `HVOLT_PASS_<NAME>=off`, for A/B and rollback. There is no
//! `Switch` table entry: the table in `build/stage/trace.rs` is a fixed enum with one variable
//! per variant, and these names are dynamic. `aim/gate/mod.rs:136` reads its environment the
//! same way.

pub(crate) mod assembly;
pub(crate) mod const_enum;
pub(crate) mod directives;
pub(crate) mod enum_members;
pub(crate) mod imports;
pub(crate) mod js_half;
pub(crate) mod optional_members;

use crate::aim::node::{
    AimFile, Argument, ArrowBody, AssignmentTarget, BindingPattern, ClassDeclaration, ClassElement,
    Component, Declaration, ExportDefaultDeclarationKind, Expression, ForInit, ForTarget, Frame,
    FrameItem, FunctionDeclaration, MethodDefinition, ModuleDeclaration, Parameter, Statement,
    VariableDeclarator,
};
use std::collections::HashSet;

use crate::build::ets::sendable::SendableFacts;
use crate::build::lower::enum_init::ConstEnumTable;

/// What a pass needs to know that AIM does not carry, and must not: the build-side facts.
///
/// The four fields are the facts the text passes read out of the source or out of each other.
/// They live here, not on the nodes, because the back end must read the *final* semantics of a
/// file and the source-language fact that produced it is not part of that.
pub(crate) struct PassFacts<'a> {
    /// Every const enum of the package: name → `[(member, value)]`. P4 reads this to inline a
    /// use; a name whose members differ between files is dropped, the rule
    /// `enum_init::collect_const_enums` already applies.
    // Consumed by P4 (`settle_const_enum_uses`); D11-0 defines the contract before its first
    // reader exists, so the field is deliberately allowed to be unread for a batch.
    #[allow(dead_code)]
    pub(crate) const_enums: &'a [ConstEnumTable],
    /// Whether this file is emitted as JavaScript as well (`@ts-nocheck`/`@keepTs` pragma).
    /// From `ets_transform::emits_js`, a token scan, not a parse. P5 reads it.
    #[allow(dead_code)]
    pub(crate) emits_js: bool,
    /// The `@Sendable` / `@Concurrent` names the mask recorded. P1 reads this.
    pub(crate) sendable: &'a SendableFacts,
    /// The imported bindings this file reads in a value position, with the source's scope
    /// resolution applied — `syntax::query::names::import_bindings_as_values`, the same
    /// per-binding rule the retired text pass used (`imports::value_bindings`). `None` when the
    /// source's binding resolution is not available (a refused file, or the `syntax`-off build):
    /// P6 then falls back to its own walk (`imports.rs`'s module docs, `D11-6A-DIRECT-AIM.md`).
    pub(crate) import_values: Option<&'a HashSet<String>>,
}

impl PassFacts<'_> {
    /// No build-side facts: the projection a call site makes when it only wants to read a
    /// file that is already settled.
    #[allow(dead_code)]
    pub(crate) const fn none<'a>(sendable: &'a SendableFacts) -> PassFacts<'a> {
        PassFacts {
            const_enums: &[],
            emits_js: false,
            sendable,
            import_values: None,
        }
    }
}

/// What a pass did: its name, and how many edits it made.
///
/// `edits` is the idempotence reading as well as the build-log reading: a pass that edits
/// nothing the second time it sees a file has `edits == 0`, which is what "idempotent" means
/// here.
pub(crate) struct PassReport {
    pub(crate) name: &'static str,
    pub(crate) edits: usize,
}

/// The two ways a pass can refuse a file, and both keep the file as it was.
///
/// A pass either covers a file or does not ("this file is not in my slice"), or meets a node
/// shape its implementation does not handle. Neither is allowed to half-edit a file: the
/// caller logs `AIM: <pass> refused (<reason>)` and keeps the source as it was, the same way
/// `aim_file`'s panic guard keeps the transpiled text.
#[derive(Debug)]
#[allow(dead_code)] // P1 has no refusing shape; P2-P6 construct these (the D11-DESIGN.md §3.1 contract).
pub(crate) enum PassError {
    /// The file is outside this pass's slice; not a failure of the file.
    OutOfSlice { reason: &'static str },
    /// A node shape the pass does not implement yet.
    NodeShape { reason: &'static str },
}

impl std::fmt::Display for PassError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfSlice { reason } => write!(f, "not in this pass's slice: {reason}"),
            Self::NodeShape { reason } => {
                write!(f, "a node shape beyond the implementation: {reason}")
            }
        }
    }
}

/// Whether the pass named `name` is on: `HVOLT_PASS_<NAME>=off` (or `0`) turns it off.
///
/// The default is on, so a pass is part of the pipeline the moment it is wired; the switch is
/// the A/B arm and the rollback level, not an opt-in.
pub(crate) fn enabled(name: &str) -> bool {
    let value = std::env::var(format!("HVOLT_PASS_{}", name.to_ascii_uppercase()));
    enabled_from(value.ok().as_deref())
}

/// The switch rule, split out so it can be judged without touching the process environment.
///
/// `off` and `0` both mean off. An unset variable means on; any other value also means on, so
/// `=on` and `=1` read as "on" without having to be spelled.
pub(crate) fn enabled_from(value: Option<&str>) -> bool {
    !matches!(value, Some("off" | "0"))
}

// ---------------------------------------------------------------------------
// The statement and declaration walk (P1's slice)
// ---------------------------------------------------------------------------

/// Visit every statement in the statement and declaration family, in source order.
///
/// Depth first, pre-order: a statement is visited before the statements it owns. That is the
/// order the old hand-written recursion in `aim_stage::directives_into` walked, which is why
/// the names it pushed into the text prologue lists come out in the same order.
///
/// Expression positions are not entered. A declaration written inside an expression is not
/// visited on purpose (see the module docs).
pub(crate) fn visit_statements(
    statements: &mut [Statement],
    visit: &mut impl FnMut(&mut Statement),
) {
    for statement in statements {
        walk_statement(statement, visit);
    }
}

fn walk_statement(statement: &mut Statement, visit: &mut impl FnMut(&mut Statement)) {
    visit(statement);
    match statement {
        Statement::Block(block) => visit_statements(&mut block.statements, visit),
        Statement::DoWhile(s) => walk_statement(&mut s.body, visit),
        Statement::ForIn(s) => walk_statement(&mut s.body, visit),
        Statement::ForOf(s) => walk_statement(&mut s.body, visit),
        Statement::For(s) => walk_statement(&mut s.body, visit),
        Statement::If(s) => {
            walk_statement(&mut s.consequent, visit);
            if let Some(alternate) = &mut s.alternate {
                walk_statement(alternate, visit);
            }
        }
        Statement::Labeled(s) => walk_statement(&mut s.body, visit),
        Statement::Switch(s) => {
            for case in &mut s.cases {
                visit_statements(&mut case.statements, visit);
            }
        }
        Statement::Try(s) => {
            visit_statements(&mut s.block.statements, visit);
            if let Some(handler) = &mut s.handler {
                visit_statements(&mut handler.body.statements, visit);
            }
            if let Some(finalizer) = &mut s.finalizer {
                visit_statements(&mut finalizer.statements, visit);
            }
        }
        Statement::While(s) => walk_statement(&mut s.body, visit),
        Statement::With(s) => walk_statement(&mut s.body, visit),
        Statement::Declaration(declaration) => walk_declaration(declaration, visit),
        Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
            if let Some(declaration) = &mut export.declaration {
                walk_declaration(declaration, visit);
            }
        }
        Statement::ModuleDeclaration(ModuleDeclaration::ExportDefault(export)) => {
            match &mut export.declaration {
                ExportDefaultDeclarationKind::Function(function) => walk_function(function, visit),
                ExportDefaultDeclarationKind::Class(class) => walk_class(class, visit),
                ExportDefaultDeclarationKind::Expression(_) => {}
            }
        }
        // `Break` / `Continue` / `Debugger` / `Empty` own no statement; a `ModuleDeclaration`
        // other than the two exports above owns none either. `PendingDeclaration` is raw
        // source text (the deprecated temporary carrier) and owns no AIM node to walk.
        _ => {}
    }
}

fn walk_declaration(declaration: &mut Declaration, visit: &mut impl FnMut(&mut Statement)) {
    match declaration {
        Declaration::Function(function) => walk_function(function, visit),
        Declaration::Class(class) => walk_class(class, visit),
        Declaration::Namespace(namespace) => visit_statements(&mut namespace.body, visit),
        // `var`/`let`/`const`, `using` and `enum` own no statement. Their initializers are
        // expressions, which this walk does not enter by contract.
        _ => {}
    }
}

fn walk_function(function: &mut FunctionDeclaration, visit: &mut impl FnMut(&mut Statement)) {
    let Some(body) = &mut function.body else {
        return;
    };
    visit_statements(&mut body.statements, visit);
}

fn walk_class(class: &mut ClassDeclaration, visit: &mut impl FnMut(&mut Statement)) {
    for member in &mut class.members {
        match member {
            ClassElement::Method(method) => {
                if let Some(body) = &mut method.body {
                    visit_statements(&mut body.statements, visit);
                }
            }
            ClassElement::StaticBlock(block) => visit_statements(&mut block.body, visit),
            ClassElement::Property(_) | ClassElement::Accessor(_) => {}
        }
    }
}

/// A declaration position, as the statement walk reaches one.
///
/// `ExportDefault` carries its function or class outside `Declaration` (oxc models it that
/// way: there is no generic declaration variant), so a pass that settles declarations has to
/// see three shapes, not one. Both are handed out before the walk descends into their bodies,
/// which is the order the old `directives_into` used.
pub(crate) enum DeclarationPosition<'a> {
    Declaration(&'a mut Declaration),
    ExportDefaultFunction(&'a mut FunctionDeclaration),
    ExportDefaultClass(&'a mut ClassDeclaration),
}

/// Visit every declaration in the statement and declaration family, in source order.
///
/// Built on [`visit_statements`]: the walk owns the recursion into declaration bodies (a
/// function body, a class member body, a namespace body), so a pass only has to answer what a
/// declaration means. P1 (`settle_directive_flags`) reads this.
pub(crate) fn visit_declarations(
    statements: &mut [Statement],
    visit: &mut impl FnMut(DeclarationPosition<'_>),
) {
    visit_statements(statements, &mut |statement| match statement {
        Statement::Declaration(declaration) => visit(DeclarationPosition::Declaration(declaration)),
        Statement::ModuleDeclaration(ModuleDeclaration::ExportNamed(export)) => {
            if let Some(declaration) = &mut export.declaration {
                visit(DeclarationPosition::Declaration(declaration));
            }
        }
        Statement::ModuleDeclaration(ModuleDeclaration::ExportDefault(export)) => {
            match &mut export.declaration {
                ExportDefaultDeclarationKind::Function(function) => {
                    visit(DeclarationPosition::ExportDefaultFunction(function))
                }
                ExportDefaultDeclarationKind::Class(class) => {
                    visit(DeclarationPosition::ExportDefaultClass(class))
                }
                ExportDefaultDeclarationKind::Expression(_) => {}
            }
        }
        _ => {}
    });
}

// ---------------------------------------------------------------------------
// The expression walk (P4/P5/P6's slice)
// ---------------------------------------------------------------------------
//
// P1 does not use this walk: its slice is the statement and declaration family. It is defined
// in D11-0 because the contract (D11-DESIGN.md §3.1) fixes the framework's shape before the
// first consumer, and because an expression walk that misses a slot fails *silently* — so the
// place to make it exhaustive is while nothing depends on it yet.
//
// P4 reads it to rewrite const-enum uses in value position; P6 reads it to decide which
// imported bindings are read in a value position. Neither consumer exists in this batch, so
// the walk is `dead_code` until they land.

/// Visit every expression in a file, in source order, pre-order.
///
/// That is every expression **in a value position**: statement tests and arguments, class
/// property initializers, parameter defaults, decorator arguments, enum member initializers,
/// `export =` operands, component frame construction parameters and generator bodies.
///
/// Two things are deliberately not expressions here:
///
/// * `Statement::Declaration(Declaration::Interface | Declaration::TypeAlias)` — the node is
///   the binding and the range, and AIM models no type position (S9), so there is no expression
///   inside it to visit;
/// * `Statement::PendingDeclaration` — its body is source text, not nodes (the deprecated
///   temporary carrier), so there is nothing to visit.
/// * A computed key's source spelling — `MethodDefinition::key`, `PropertyDefinition::key`,
///   `ObjectProperty::key` and `AccessorProperty::key` carry the key as *text* beside a
///   `computed` flag (the front end keeps the spelling, not a node), so a key expression's
///   subexpressions are not in the tree to visit. This is a current limit of the node set, not
///   of the walk; a caller that needs those must extend the node first.
///
/// Type positions are not entered either: AIM keeps no type nodes (S9-3), so there is nothing
/// to visit — the type facts travel as strings.
#[allow(dead_code)] // Consumed by P4/P6 from D11-3 on; see the section comment above.
pub(crate) fn visit_expressions(file: &mut AimFile, visit: &mut impl FnMut(&mut Expression)) {
    for statement in &mut file.statements {
        walk_statement_expressions(statement, visit);
    }
    for component in &mut file.components {
        walk_component_expressions(component, visit);
    }
}

fn walk_statement_list_expressions(
    statements: &mut [Statement],
    visit: &mut impl FnMut(&mut Expression),
) {
    for statement in statements {
        walk_statement_expressions(statement, visit);
    }
}

fn walk_statement_expressions(statement: &mut Statement, visit: &mut impl FnMut(&mut Expression)) {
    match statement {
        Statement::Block(block) => walk_statement_list_expressions(&mut block.statements, visit),
        Statement::DoWhile(s) => {
            walk_expression(&mut s.test, visit);
            walk_statement_expressions(&mut s.body, visit);
        }
        Statement::Expression(s) => walk_expression(&mut s.expression, visit),
        Statement::ForIn(s) => {
            walk_for_target(&mut s.left, visit);
            walk_expression(&mut s.right, visit);
            walk_statement_expressions(&mut s.body, visit);
        }
        Statement::ForOf(s) => {
            walk_for_target(&mut s.left, visit);
            walk_expression(&mut s.right, visit);
            walk_statement_expressions(&mut s.body, visit);
        }
        Statement::For(s) => {
            match &mut s.init {
                Some(ForInit::VariableDeclaration(declaration)) => {
                    walk_variable_declaration(declaration, visit)
                }
                Some(ForInit::Expression(expression)) => walk_expression(expression, visit),
                None => {}
            }
            if let Some(test) = &mut s.test {
                walk_expression(test, visit);
            }
            if let Some(update) = &mut s.update {
                walk_expression(update, visit);
            }
            walk_statement_expressions(&mut s.body, visit);
        }
        Statement::If(s) => {
            walk_expression(&mut s.test, visit);
            walk_statement_expressions(&mut s.consequent, visit);
            if let Some(alternate) = &mut s.alternate {
                walk_statement_expressions(alternate, visit);
            }
        }
        Statement::Labeled(s) => walk_statement_expressions(&mut s.body, visit),
        Statement::Return(s) => {
            if let Some(argument) = &mut s.argument {
                walk_expression(argument, visit);
            }
        }
        Statement::Switch(s) => {
            walk_expression(&mut s.discriminant, visit);
            for case in &mut s.cases {
                if let Some(test) = &mut case.test {
                    walk_expression(test, visit);
                }
                walk_statement_list_expressions(&mut case.statements, visit);
            }
        }
        Statement::Throw(s) => walk_expression(&mut s.argument, visit),
        Statement::Try(s) => {
            walk_statement_list_expressions(&mut s.block.statements, visit);
            if let Some(handler) = &mut s.handler {
                if let Some(binding) = &mut handler.binding {
                    walk_binding(binding, visit);
                }
                walk_statement_list_expressions(&mut handler.body.statements, visit);
            }
            if let Some(finalizer) = &mut s.finalizer {
                walk_statement_list_expressions(&mut finalizer.statements, visit);
            }
        }
        Statement::While(s) => {
            walk_expression(&mut s.test, visit);
            walk_statement_expressions(&mut s.body, visit);
        }
        Statement::With(s) => {
            walk_expression(&mut s.object, visit);
            walk_statement_expressions(&mut s.body, visit);
        }
        Statement::Declaration(declaration) => walk_declaration_expressions(declaration, visit),
        Statement::ModuleDeclaration(module) => walk_module_expressions(module, visit),
        // `Break` / `Continue` / `Debugger` / `Empty` own no expression;
        // `PendingDeclaration` is raw source text (see the `visit_expressions` docs).
        _ => {}
    }
}

fn walk_for_target(target: &mut ForTarget, visit: &mut impl FnMut(&mut Expression)) {
    match target {
        ForTarget::VariableDeclaration(declaration) => {
            walk_variable_declaration(declaration, visit)
        }
        ForTarget::Assignment(expression) => walk_expression(expression, visit),
        ForTarget::Pattern(pattern) => walk_binding(pattern, visit),
    }
}

fn walk_declaration_expressions(
    declaration: &mut Declaration,
    visit: &mut impl FnMut(&mut Expression),
) {
    match declaration {
        Declaration::Variable(declaration) => walk_variable_declaration(declaration, visit),
        Declaration::Function(function) => walk_function_expressions(function, visit),
        Declaration::Class(class) => walk_class_expressions(class, visit),
        Declaration::Using(declaration) => {
            for declarator in &mut declaration.declarations {
                walk_variable_declarator(declarator, visit);
            }
        }
        Declaration::Enum(declaration) => {
            for member in &mut declaration.members {
                if let Some(init) = &mut member.init {
                    walk_expression(init, visit);
                }
            }
        }
        Declaration::Namespace(namespace) => {
            walk_statement_list_expressions(&mut namespace.body, visit)
        }
        // A TypeScript-only declaration holds no expression (see `aim::InterfaceDeclaration`).
        Declaration::Interface(_) | Declaration::TypeAlias(_) => {}
    }
}

fn walk_variable_declaration(
    declaration: &mut crate::aim::node::VariableDeclaration,
    visit: &mut impl FnMut(&mut Expression),
) {
    for declarator in &mut declaration.declarations {
        walk_variable_declarator(declarator, visit);
    }
}

fn walk_variable_declarator(
    declarator: &mut VariableDeclarator,
    visit: &mut impl FnMut(&mut Expression),
) {
    walk_binding(&mut declarator.binding, visit);
    if let Some(init) = &mut declarator.init {
        walk_expression(init, visit);
    }
}

fn walk_binding(pattern: &mut BindingPattern, visit: &mut impl FnMut(&mut Expression)) {
    match pattern {
        BindingPattern::Identifier(_) => {}
        BindingPattern::Object(object) => {
            for (_, binding) in &mut object.properties {
                walk_binding(binding, visit);
            }
        }
        BindingPattern::Array(array) => {
            for element in array.elements.iter_mut().flatten() {
                walk_binding(element, visit);
            }
        }
        BindingPattern::Assignment(assignment) => {
            walk_binding(&mut assignment.left, visit);
            walk_expression(&mut assignment.right, visit);
        }
        BindingPattern::Member(member) => walk_expression(member, visit),
    }
}

fn walk_parameters(parameters: &mut [Parameter], visit: &mut impl FnMut(&mut Expression)) {
    for parameter in parameters {
        walk_binding(&mut parameter.binding, visit);
        if let Some(default) = &mut parameter.default {
            walk_expression(default, visit);
        }
    }
}

fn walk_decorators(
    decorators: &mut [crate::aim::node::Decorator],
    visit: &mut impl FnMut(&mut Expression),
) {
    for decorator in decorators {
        for argument in &mut decorator.arguments {
            walk_expression(argument, visit);
        }
    }
}

fn walk_function_expressions(
    function: &mut FunctionDeclaration,
    visit: &mut impl FnMut(&mut Expression),
) {
    walk_parameters(&mut function.params, visit);
    walk_decorators(&mut function.decorators, visit);
    if let Some(body) = &mut function.body {
        walk_statement_list_expressions(&mut body.statements, visit);
    }
}

fn walk_class_expressions(class: &mut ClassDeclaration, visit: &mut impl FnMut(&mut Expression)) {
    walk_decorators(&mut class.decorators, visit);
    if let Some(extends) = &mut class.extends {
        walk_expression(extends, visit);
    }
    for member in &mut class.members {
        match member {
            ClassElement::StaticBlock(block) => {
                walk_statement_list_expressions(&mut block.body, visit)
            }
            ClassElement::Method(method) => walk_method_expressions(method, visit),
            ClassElement::Property(property) => {
                walk_decorators(&mut property.decorators, visit);
                if let Some(init) = &mut property.init {
                    walk_expression(init, visit);
                }
            }
            ClassElement::Accessor(accessor) => walk_decorators(&mut accessor.decorators, visit),
        }
    }
}

fn walk_method_expressions(method: &mut MethodDefinition, visit: &mut impl FnMut(&mut Expression)) {
    walk_parameters(&mut method.params, visit);
    walk_decorators(&mut method.decorators, visit);
    if let Some(body) = &mut method.body {
        walk_statement_list_expressions(&mut body.statements, visit);
    }
}

fn walk_module_expressions(
    module: &mut ModuleDeclaration,
    visit: &mut impl FnMut(&mut Expression),
) {
    match module {
        ModuleDeclaration::Import(_) | ModuleDeclaration::ExportAll(_) => {}
        ModuleDeclaration::ExportNamed(export) => {
            if let Some(declaration) = &mut export.declaration {
                walk_declaration_expressions(declaration, visit);
            }
        }
        ModuleDeclaration::ExportDefault(export) => match &mut export.declaration {
            ExportDefaultDeclarationKind::Function(function) => {
                walk_function_expressions(function, visit)
            }
            ExportDefaultDeclarationKind::Class(class) => walk_class_expressions(class, visit),
            ExportDefaultDeclarationKind::Expression(expression) => {
                walk_expression(expression, visit)
            }
        },
        ModuleDeclaration::TsExportAssignment(assignment) => {
            walk_expression(&mut assignment.expression, visit)
        }
        ModuleDeclaration::TsNamespaceExport(_) => {}
    }
}

fn walk_component_expressions(component: &mut Component, visit: &mut impl FnMut(&mut Expression)) {
    walk_decorators(&mut component.decorators, visit);
    for field in &mut component.fields {
        walk_decorators(&mut field.decorators, visit);
    }
    for method in &mut component.methods {
        walk_method_expressions(method, visit);
    }
    for lifecycle in &mut component.lifecycle {
        if let Some(body) = &mut lifecycle.body {
            walk_statement_list_expressions(&mut body.statements, visit);
        }
    }
    for item in &mut component.build {
        walk_frame_item_expressions(item, visit);
    }
}

/// The expressions one build-body item holds. Attribute arguments are not modelled (see
/// `ets2aim::build`'s docs), so the chain contributes nothing here.
fn walk_frame_item_expressions(item: &mut FrameItem, visit: &mut impl FnMut(&mut Expression)) {
    match item {
        FrameItem::Frame(frame) => walk_frame_expressions(frame, visit),
        FrameItem::If(branching) => {
            for branch in &mut branching.branches {
                if let Some(condition) = &mut branch.condition {
                    walk_expression(condition, visit);
                }
                for item in &mut branch.body {
                    walk_frame_item_expressions(item, visit);
                }
            }
        }
        FrameItem::Loop(looped) => {
            walk_expression(&mut looped.source, visit);
            if let Some(key) = &mut looped.key {
                walk_expression(key, visit);
            }
            for item in &mut looped.body {
                walk_frame_item_expressions(item, visit);
            }
        }
        FrameItem::Repeat(repeat) => {
            for argument in &mut repeat.source {
                walk_expression(argument, visit);
            }
            for link in &mut repeat.links {
                for argument in &mut link.arguments {
                    walk_expression(argument, visit);
                }
                if let Some(body) = &mut link.body {
                    for item in body {
                        walk_frame_item_expressions(item, visit);
                    }
                }
            }
        }
        FrameItem::Statement(statement) => {
            walk_statement_list_expressions(std::slice::from_mut(statement), visit);
        }
    }
}

fn walk_frame_expressions(frame: &mut Frame, visit: &mut impl FnMut(&mut Expression)) {
    for parameter in &mut frame.construct_params {
        walk_expression(parameter, visit);
    }
    if let Some(generator) = &mut frame.param_generator {
        walk_parameters(&mut generator.params, visit);
        if let Some(body) = &mut generator.body {
            walk_statement_list_expressions(&mut body.statements, visit);
        }
    }
    for child in &mut frame.children {
        walk_frame_item_expressions(child, visit);
    }
}

fn walk_expression(expression: &mut Expression, visit: &mut impl FnMut(&mut Expression)) {
    visit(expression);
    match expression {
        // Leaves: no child expression.
        Expression::Boolean(_)
        | Expression::Null(_)
        | Expression::Numeric(_)
        | Expression::BigInt(_)
        | Expression::RegExp(_)
        | Expression::String(_)
        | Expression::Identifier(_)
        | Expression::MetaProperty(_)
        | Expression::Super(_)
        | Expression::This(_)
        | Expression::JsxElement(_)
        | Expression::JsxFragment(_) => {}
        Expression::Template(template) => {
            for expression in &mut template.expressions {
                walk_expression(expression, visit);
            }
        }
        Expression::Array(array) => {
            for element in &mut array.elements {
                match element {
                    crate::aim::node::ArrayElement::Expression(expression) => {
                        walk_expression(expression, visit)
                    }
                    crate::aim::node::ArrayElement::Spread(spread) => {
                        walk_expression(&mut spread.argument, visit)
                    }
                    crate::aim::node::ArrayElement::Elision(_) => {}
                }
            }
        }
        Expression::Arrow(arrow) => {
            walk_parameters(&mut arrow.params, visit);
            match &mut arrow.body {
                ArrowBody::Block(block) => {
                    walk_statement_list_expressions(&mut block.statements, visit)
                }
                ArrowBody::Expression(expression) => walk_expression(expression, visit),
            }
        }
        Expression::Assignment(assignment) => {
            match &mut assignment.left {
                AssignmentTarget::Expression(expression) => walk_expression(expression, visit),
                AssignmentTarget::Pattern(pattern) => walk_binding(pattern, visit),
            }
            walk_expression(&mut assignment.right, visit);
        }
        Expression::Await(await_expression) => {
            walk_expression(&mut await_expression.argument, visit)
        }
        Expression::Binary(binary) => {
            walk_expression(&mut binary.left, visit);
            walk_expression(&mut binary.right, visit);
        }
        Expression::Call(call) => {
            walk_expression(&mut call.callee, visit);
            for argument in &mut call.arguments {
                match argument {
                    Argument::Expression(expression) => walk_expression(expression, visit),
                    Argument::Spread(spread) => walk_expression(&mut spread.argument, visit),
                }
            }
        }
        Expression::Chain(chain) => walk_expression(&mut chain.expression, visit),
        Expression::Class(class) => walk_class_expressions(&mut class.class, visit),
        Expression::Conditional(conditional) => {
            walk_expression(&mut conditional.test, visit);
            walk_expression(&mut conditional.consequent, visit);
            walk_expression(&mut conditional.alternate, visit);
        }
        Expression::Function(function) => {
            walk_parameters(&mut function.params, visit);
            walk_statement_list_expressions(&mut function.body.statements, visit);
        }
        Expression::Import(import) => {
            walk_expression(&mut import.source, visit);
            if let Some(options) = &mut import.options {
                walk_expression(options, visit);
            }
        }
        Expression::Logical(logical) => {
            walk_expression(&mut logical.left, visit);
            walk_expression(&mut logical.right, visit);
        }
        Expression::New(new) => {
            walk_expression(&mut new.callee, visit);
            for argument in &mut new.arguments {
                walk_expression(argument, visit);
            }
        }
        Expression::Object(object) => {
            for property in &mut object.properties {
                if let Some(value) = &mut property.value {
                    walk_expression(value, visit);
                }
            }
        }
        Expression::Parenthesized(parenthesized) => {
            walk_expression(&mut parenthesized.expression, visit)
        }
        Expression::Sequence(sequence) => {
            for expression in &mut sequence.expressions {
                walk_expression(expression, visit);
            }
        }
        Expression::TaggedTemplate(tagged) => {
            walk_expression(&mut tagged.tag, visit);
            for expression in &mut tagged.quasi.expressions {
                walk_expression(expression, visit);
            }
        }
        Expression::Unary(unary) => walk_expression(&mut unary.argument, visit),
        Expression::Update(update) => walk_expression(&mut update.argument, visit),
        Expression::Yield(yield_expression) => {
            if let Some(argument) = &mut yield_expression.argument {
                walk_expression(argument, visit);
            }
        }
        Expression::PrivateIn(private_in) => walk_expression(&mut private_in.right, visit),
        Expression::TsAs(assertion) => walk_expression(&mut assertion.expression, visit),
        Expression::TsSatisfies(assertion) => walk_expression(&mut assertion.expression, visit),
        Expression::TsTypeAssertion(assertion) => walk_expression(&mut assertion.expression, visit),
        Expression::TsNonNull(non_null) => walk_expression(&mut non_null.expression, visit),
        Expression::TsInstantiation(instantiation) => {
            walk_expression(&mut instantiation.expression, visit)
        }
        Expression::ComputedMember(member) => {
            walk_expression(&mut member.object, visit);
            walk_expression(&mut member.expression, visit);
        }
        Expression::StaticMember(member) => walk_expression(&mut member.object, visit),
        Expression::PrivateField(field) => walk_expression(&mut field.object, visit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::ets::sendable::SendableFacts;

    /// The expression walk reaches the value positions P4/P6 will read: a parameter default, an
    /// arrow body in both forms, an object spread target and method body, a class field
    /// initializer, a static block, an enum initializer, a decorator argument and an
    /// `export default` function body.
    ///
    /// This is a slot smoke test, not an exhaustiveness proof: the compiler proves every
    /// `Expression` variant is matched, and this proves the statement and declaration positions
    /// that carry one are connected to the walk. A slot missed here fails this test loudly;
    /// a slot missed before it would fail silently.
    #[test]
    fn the_expression_walk_enters_every_value_position() {
        let source = "const f = (a = g()) => ({ ...spread, key: h(), m() { return i(); } });\n@decorate(j())\nclass C { field = k(); static { l(); } }\nenum E { A = m() }\nexport default function q() { return () => n(); }\n";
        let mut file = crate::build::lower::aim_stage::aim_file(source, &SendableFacts::default())
            .expect("the default base lowers this file");
        let mut names = Vec::new();
        visit_expressions(&mut file, &mut |expression| {
            if let Expression::Identifier(identifier) = expression {
                names.push(identifier.name.clone());
            }
        });
        for expected in ["g", "spread", "h", "i", "j", "k", "l", "m", "n"] {
            assert!(
                names.iter().any(|name| name == expected),
                "{expected} is in a value position but the walk did not reach it; saw {names:?}"
            );
        }
    }
}
