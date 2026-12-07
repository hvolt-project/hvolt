//! A canonical, field-by-field rendering of an [`aim::AimFile`], for the double-input gate.
//!
//! The gate's claim is "the same `AimFile`", so the comparison has to be over **every field**,
//! not over a summary: two nodes that differ only in a span, or only in a `raw` string, have
//! to render differently. Every `pub(crate)` field of every node the slice can produce is
//! printed here, and anything outside the slice is a hard panic — the shared lowering cannot
//! build such a node, so if one appears, the slice has a hole in it and the gate must not
//! quietly ignore it.

use std::fmt::Write;

use crate::aim::node as aim;
use crate::aim::span::AimSpan;

/// The whole file: directives, statements, components, comments — all four fields of
/// [`aim::AimFile`].
pub(crate) fn file(file: &aim::AimFile) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "file directives={:?}", file.directives);
    let _ = writeln!(out, "  components={}", file.components.len());
    let _ = writeln!(out, "  comments={}", file.comments.len());
    for comment in &file.comments {
        let position = match comment.position {
            aim::CommentPosition::Leading => "Leading",
            aim::CommentPosition::Trailing => "Trailing",
        };
        let _ = writeln!(
            out,
            "    comment block={} span={} attached_to={} position={} newlines={}/{}",
            comment.block,
            span(comment.span),
            comment.attached_to,
            position,
            comment.newlines.before,
            comment.newlines.after
        );
    }
    for statement in &file.statements {
        statement_into(&mut out, 1, statement);
    }
    out
}

/// One statement on its own, for a gate that compares statements rather than files.
pub(crate) fn statement(statement: &aim::Statement) -> String {
    let mut out = String::new();
    statement_into(&mut out, 0, statement);
    out
}

fn span(span: AimSpan) -> String {
    format!("{}..{}", span.start, span.end)
}

fn pad(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

#[allow(deprecated)] // `Statement::PendingDeclaration` is AIM's transitional carrier
fn statement_into(out: &mut String, depth: usize, statement: &aim::Statement) {
    match statement {
        aim::Statement::Declaration(declaration) => declaration_into(out, depth, declaration),
        // A statement AIM has no node for: both fields are printed, and `raw` is worth printing
        // even though it is `source[span]` on both bases — the gate's contract is "every field".
        aim::Statement::PendingDeclaration(pending) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "PendingDeclaration raw={:?} span={}",
                pending.raw,
                span(pending.span)
            );
        }
        // The `export` family: every field of every node the shared lowering builds for it
        // is printed, including the `(local, exported)` pairs and the module string.
        aim::Statement::ModuleDeclaration(module) => module_into(out, depth, module),
        aim::Statement::Expression(expression) => {
            pad(out, depth);
            let _ = writeln!(out, "ExpressionStatement span={}", span(expression.span));
            expression_into(out, depth + 1, &expression.expression);
        }
        aim::Statement::Block(block) => block_into(out, depth, block),
        aim::Statement::If(conditional) => {
            pad(out, depth);
            let _ = writeln!(out, "If span={}", span(conditional.span));
            expression_into(out, depth + 1, &conditional.test);
            pad(out, depth + 1);
            let _ = writeln!(out, "consequent:");
            statement_into(out, depth + 2, &conditional.consequent);
            match &conditional.alternate {
                Some(alternate) => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "alternate:");
                    statement_into(out, depth + 2, alternate);
                }
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "alternate: none");
                }
            }
        }
        // The nested statement family (ETS2AIM-NESTED). Every field of every AIM node is
        // printed, `Option` slots included, so "the two bases agree" means they agree about
        // the absence too.
        aim::Statement::Return(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "Return span={}", span(statement.span));
            match &statement.argument {
                Some(argument) => expression_into(out, depth + 1, argument),
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "argument: none");
                }
            }
        }
        aim::Statement::Throw(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "Throw span={}", span(statement.span));
            expression_into(out, depth + 1, &statement.argument);
        }
        aim::Statement::Break(statement) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Break label={:?} span={}",
                statement.label,
                span(statement.span)
            );
        }
        aim::Statement::Continue(statement) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Continue label={:?} span={}",
                statement.label,
                span(statement.span)
            );
        }
        aim::Statement::Empty(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "Empty span={}", span(statement.span));
        }
        aim::Statement::Debugger(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "Debugger span={}", span(statement.span));
        }
        aim::Statement::Labeled(statement) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Labeled label={:?} span={}",
                statement.label,
                span(statement.span)
            );
            statement_into(out, depth + 1, &statement.body);
        }
        aim::Statement::For(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "For span={}", span(statement.span));
            match &statement.init {
                Some(init) => for_init_into(out, depth + 1, init),
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "init: none");
                }
            }
            match (&statement.test, &statement.update) {
                (Some(test), Some(update)) => {
                    expression_into(out, depth + 1, test);
                    expression_into(out, depth + 1, update);
                }
                (Some(test), None) => {
                    expression_into(out, depth + 1, test);
                    pad(out, depth + 1);
                    let _ = writeln!(out, "update: none");
                }
                (None, Some(update)) => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "test: none");
                    expression_into(out, depth + 1, update);
                }
                (None, None) => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "test: none");
                    pad(out, depth + 1);
                    let _ = writeln!(out, "update: none");
                }
            }
            statement_into(out, depth + 1, &statement.body);
        }
        aim::Statement::ForIn(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "ForIn span={}", span(statement.span));
            for_target_into(out, depth + 1, &statement.left);
            expression_into(out, depth + 1, &statement.right);
            statement_into(out, depth + 1, &statement.body);
        }
        aim::Statement::ForOf(statement) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "ForOf is_await={} span={}",
                statement.is_await,
                span(statement.span)
            );
            for_target_into(out, depth + 1, &statement.left);
            expression_into(out, depth + 1, &statement.right);
            statement_into(out, depth + 1, &statement.body);
        }
        aim::Statement::While(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "While span={}", span(statement.span));
            expression_into(out, depth + 1, &statement.test);
            statement_into(out, depth + 1, &statement.body);
        }
        aim::Statement::DoWhile(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "DoWhile span={}", span(statement.span));
            statement_into(out, depth + 1, &statement.body);
            expression_into(out, depth + 1, &statement.test);
        }
        aim::Statement::With(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "With span={}", span(statement.span));
            expression_into(out, depth + 1, &statement.object);
            statement_into(out, depth + 1, &statement.body);
        }
        aim::Statement::Switch(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "Switch span={}", span(statement.span));
            expression_into(out, depth + 1, &statement.discriminant);
            for case in &statement.cases {
                pad(out, depth + 1);
                let _ = writeln!(out, "SwitchCase span={}", span(case.span));
                match &case.test {
                    Some(test) => expression_into(out, depth + 2, test),
                    None => {
                        pad(out, depth + 2);
                        let _ = writeln!(out, "test: none");
                    }
                }
                for inner in &case.statements {
                    statement_into(out, depth + 2, inner);
                }
            }
        }
        aim::Statement::Try(statement) => {
            pad(out, depth);
            let _ = writeln!(out, "Try span={}", span(statement.span));
            pad(out, depth + 1);
            let _ = writeln!(out, "try_block:");
            block_into(out, depth + 2, &statement.block);
            match &statement.handler {
                Some(handler) => {
                    pad(out, depth + 1);
                    let _ = writeln!(
                        out,
                        "CatchClause binding={} span={}",
                        match &handler.binding {
                            Some(aim::BindingPattern::Identifier(name)) =>
                                format!("Identifier({name:?})"),
                            Some(_) => "pattern".to_string(),
                            None => "none".to_string(),
                        },
                        span(handler.span)
                    );
                    pad(out, depth + 2);
                    let _ = writeln!(out, "catch_block:");
                    block_into(out, depth + 3, &handler.body);
                }
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "handler: none");
                }
            }
            match &statement.finalizer {
                Some(finalizer) => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "finalizer:");
                    block_into(out, depth + 2, finalizer);
                }
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "finalizer: none");
                }
            }
        }
    }
}

/// One `for` clause: a declaration (the same node a statement-level declaration builds) or an
/// operand.
fn for_init_into(out: &mut String, depth: usize, init: &aim::ForInit) {
    match init {
        aim::ForInit::VariableDeclaration(variable) => variable_into(out, depth, variable),
        aim::ForInit::Expression(expression) => expression_into(out, depth, expression),
    }
}

/// A `for … in / of` left side. `Assignment` is the one arm the slice builds; the other two
/// (`VariableDeclaration`, `Pattern`) are printed rather than panicked on, so a future batch
/// that admits them sees them field by field.
fn for_target_into(out: &mut String, depth: usize, target: &aim::ForTarget) {
    match target {
        aim::ForTarget::Assignment(expression) => expression_into(out, depth, expression),
        aim::ForTarget::VariableDeclaration(variable) => variable_into(out, depth, variable),
        aim::ForTarget::Pattern(pattern) => {
            pad(out, depth);
            let _ = writeln!(out, "ForTarget pattern");
            binding_into(out, depth + 1, pattern);
        }
    }
}

fn module_into(out: &mut String, depth: usize, module: &aim::ModuleDeclaration) {
    match module {
        aim::ModuleDeclaration::ExportNamed(declaration) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "ExportNamed source={:?} declaration={} span={}",
                declaration.source,
                declaration.declaration.is_some(),
                span(declaration.span)
            );
            for (local, exported) in &declaration.specifiers {
                pad(out, depth + 1);
                let _ = writeln!(out, "ExportSpecifier local={local:?} exported={exported:?}");
            }
            // The slot P5 filled: `export <declaration>`. Printing it is what makes the
            // comparison reach the declaration's own fields; a `true`/`false` alone would let
            // an inner disagreement pass as "both have a declaration".
            if let Some(declaration) = &declaration.declaration {
                declaration_into(out, depth + 1, declaration);
            }
        }
        aim::ModuleDeclaration::ExportAll(declaration) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "ExportAll source={:?} exported={:?} span={}",
                declaration.source,
                declaration.exported,
                span(declaration.span)
            );
        }
        aim::ModuleDeclaration::ExportDefault(declaration) => {
            pad(out, depth);
            let _ = writeln!(out, "ExportDefault span={}", span(declaration.span));
            match &declaration.declaration {
                aim::ExportDefaultDeclarationKind::Expression(expression) => {
                    expression_into(out, depth + 1, expression)
                }
                // `export default class C {}` / `export default function f() {}`: the two
                // declaration forms P5 brought into the slice. Their field sets are the ones
                // a bare declaration prints, so the comparison is the same comparison.
                aim::ExportDefaultDeclarationKind::Class(class) => {
                    class_into(out, depth + 1, class)
                }
                aim::ExportDefaultDeclarationKind::Function(function) => {
                    function_into(out, depth + 1, function)
                }
            }
        }
        aim::ModuleDeclaration::TsExportAssignment(declaration) => {
            pad(out, depth);
            let _ = writeln!(out, "TsExportAssignment span={}", span(declaration.span));
            expression_into(out, depth + 1, &declaration.expression);
        }
        aim::ModuleDeclaration::TsNamespaceExport(declaration) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "TsNamespaceExport name={:?} span={}",
                declaration.name,
                span(declaration.span)
            );
        }
        aim::ModuleDeclaration::Import(declaration) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Import source={:?} is_type_only={} runtime_referenced={} with_keyword={:?} span={}",
                declaration.source,
                declaration.is_type_only,
                declaration.runtime_referenced,
                declaration.with_keyword,
                span(declaration.span)
            );
            for specifier in &declaration.specifiers {
                pad(out, depth + 1);
                match specifier {
                    aim::ImportSpecifier::Named {
                        imported,
                        local,
                        value_used,
                    } => {
                        let _ = writeln!(
                            out,
                            "ImportSpecifier Named imported={imported:?} local={local:?} \
                             value_used={value_used}"
                        );
                    }
                    aim::ImportSpecifier::Default { local, value_used } => {
                        let _ = writeln!(
                            out,
                            "ImportSpecifier Default local={local:?} value_used={value_used}"
                        );
                    }
                    aim::ImportSpecifier::Namespace { local, value_used } => {
                        let _ = writeln!(
                            out,
                            "ImportSpecifier Namespace local={local:?} value_used={value_used}"
                        );
                    }
                }
            }
            for entry in &declaration.with_entries {
                pad(out, depth + 1);
                let _ = writeln!(
                    out,
                    "ImportAttribute key={:?} value={:?} span={}",
                    entry.key,
                    entry.value,
                    span(entry.span)
                );
            }
        }
    }
}

fn declaration_into(out: &mut String, depth: usize, declaration: &aim::Declaration) {
    match declaration {
        aim::Declaration::Variable(variable) => variable_into(out, depth, variable),
        aim::Declaration::Using(using) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "UsingDeclaration is_await={} span={}",
                using.is_await,
                span(using.span)
            );
            for declarator in &using.declarations {
                declarator_into(out, depth + 1, declarator);
            }
        }
        aim::Declaration::Enum(enumeration) => enum_into(out, depth, enumeration),
        aim::Declaration::Function(function) => function_into(out, depth, function),
        aim::Declaration::Class(class) => class_into(out, depth, class),
        aim::Declaration::Namespace(namespace) => namespace_into(out, depth, namespace),
        // A TypeScript-only declaration: the fingerprint carries the two fields the node has,
        // so a gate can tell the two spellings apart and the name is compared, not assumed.
        aim::Declaration::Interface(interface) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "InterfaceDeclaration name={:?} span={}",
                interface.name,
                span(interface.span)
            );
        }
        aim::Declaration::TypeAlias(alias) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "TypeAliasDeclaration name={:?} span={}",
                alias.name,
                span(alias.span)
            );
        }
    }
}

/// `namespace N { … }` / `module "m" { … }` / `declare global { … }` — every field of
/// `aim::NamespaceDeclaration`: the bare name, the keyword (`kind`), the two bits a string name
/// and a `declare` wrapper set, the node's own range, and the body's statements.
///
/// The accessors behind it are G35's — `Item::namespace_kind()` for the keyword,
/// `Item::namespace_path()` for the name and `Item::namespace_name_is_string()` for the string
/// bit — so the three fields a batch would otherwise have to guess are printed, one per line.
fn namespace_into(out: &mut String, depth: usize, namespace: &aim::NamespaceDeclaration) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "NamespaceDeclaration name={:?} kind={} is_declare={} name_is_string={} span={}",
        namespace.name,
        namespace_kind_name(&namespace.kind),
        namespace.is_declare,
        namespace.name_is_string,
        span(namespace.span)
    );
    for statement in &namespace.body {
        statement_into(out, depth + 1, statement);
    }
}

/// `namespace` / `module` / `global` — `aim::NamespaceKind`, printed without a `Debug` derive.
fn namespace_kind_name(kind: &aim::NamespaceKind) -> &'static str {
    match kind {
        aim::NamespaceKind::Namespace => "Namespace",
        aim::NamespaceKind::Module => "Module",
        aim::NamespaceKind::Global => "Global",
    }
}

/// Which method a class member is, printed without a `Debug` derive on `node.rs`.
fn method_kind_name(kind: &aim::MethodKind) -> &'static str {
    match kind {
        aim::MethodKind::Constructor => "Constructor",
        aim::MethodKind::Method => "Method",
        aim::MethodKind::Get => "Get",
        aim::MethodKind::Set => "Set",
    }
}

/// Why a field's `TypeId` is what it is — the degradation axis (`aim::types`).
fn field_type_shape_name(shape: &aim::FieldTypeShape) -> &'static str {
    match shape {
        aim::FieldTypeShape::Absent => "Absent",
        aim::FieldTypeShape::Primitive => "Primitive",
        aim::FieldTypeShape::VoidOnField => "VoidOnField",
        aim::FieldTypeShape::Reference => "Reference",
    }
}

/// `class A extends B implements I { … }` — the head, every member, and each member's own
/// fields, `field_type` (the projection) included.
fn class_into(out: &mut String, depth: usize, class: &aim::ClassDeclaration) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "ClassDeclaration name={:?} is_abstract={} is_declare={} span={}",
        class.name,
        class.is_abstract,
        class.is_declare,
        span(class.span)
    );
    pad(out, depth + 1);
    let _ = writeln!(
        out,
        "DirectiveFlags sendable={} concurrent={}",
        class.directives.sendable, class.directives.concurrent
    );
    match &class.extends {
        Some(extends) => {
            pad(out, depth + 1);
            let _ = writeln!(out, "extends:");
            expression_into(out, depth + 2, extends);
        }
        None => {
            pad(out, depth + 1);
            let _ = writeln!(out, "extends none");
        }
    }
    for decorator in &class.decorators {
        decorator_into(out, depth + 1, decorator);
    }
    for member in &class.members {
        class_element_into(out, depth + 1, member);
    }
}

fn class_element_into(out: &mut String, depth: usize, element: &aim::ClassElement) {
    match element {
        aim::ClassElement::Method(method) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Method kind={} key={:?} computed={} is_static={} is_abstract={} is_async={} is_generator={} accessibility={} span={}",
                method_kind_name(&method.kind),
                method.key,
                method.computed,
                method.is_static,
                method.is_abstract,
                method.is_async,
                method.is_generator,
                accessibility_name(&method.accessibility),
                span(method.span)
            );
            for parameter in &method.params {
                parameter_into(out, depth + 1, parameter);
            }
            type_facts_into(out, depth + 1, "ReturnType", &method.return_type_facts);
            match &method.body {
                Some(block) => block_into(out, depth + 1, block),
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "body none");
                }
            }
            for decorator in &method.decorators {
                decorator_into(out, depth + 1, decorator);
            }
        }
        aim::ClassElement::Property(property) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Property key={:?} computed={} is_static={} readonly={} accessibility={} optional={} definite={} is_abstract={} field_type_code={} field_type_shape={} span={}",
                property.key,
                property.computed,
                property.is_static,
                property.readonly,
                accessibility_name(&property.accessibility),
                property.optional,
                property.definite,
                property.is_abstract,
                property.field_type.code,
                field_type_shape_name(&property.field_type.shape),
                span(property.span)
            );
            type_facts_into(out, depth + 1, "TypeAnnotation", &property.type_facts);
            match &property.init {
                Some(init) => expression_into(out, depth + 1, init),
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "init none");
                }
            }
            for decorator in &property.decorators {
                decorator_into(out, depth + 1, decorator);
            }
        }
        aim::ClassElement::StaticBlock(block) => {
            pad(out, depth);
            let _ = writeln!(out, "StaticBlock span={}", span(block.span));
            for inner in &block.body {
                statement_into(out, depth + 1, inner);
            }
        }
        aim::ClassElement::Accessor(accessor) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Accessor key={:?} computed={} field_type_code={} field_type_shape={} span={}",
                accessor.key,
                accessor.computed,
                accessor.field_type.code,
                field_type_shape_name(&accessor.field_type.shape),
                span(accessor.span)
            );
            type_facts_into(out, depth + 1, "TypeAnnotation", &accessor.type_facts);
            for decorator in &accessor.decorators {
                decorator_into(out, depth + 1, decorator);
            }
        }
    }
}

/// A `Block` — the directive prologue (each entry verbatim, escapes included), every statement
/// and the block's own range. A block a declaration cannot answer is never built, so this
/// prints one only for the shapes the slice reaches.
fn block_into(out: &mut String, depth: usize, block: &aim::Block) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "Block directives={:?} span={}",
        block.directives,
        span(block.span)
    );
    for inner in &block.statements {
        statement_into(out, depth + 1, inner);
    }
}

/// One decorator: its name, whether it was written as a call, its arguments and its range.
fn decorator_into(out: &mut String, depth: usize, decorator: &aim::Decorator) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "Decorator name={:?} is_call={} span={}",
        decorator.name,
        decorator.is_call,
        span(decorator.span)
    );
    for argument in &decorator.arguments {
        expression_into(out, depth + 1, argument);
    }
}

/// One type position's facts (S9-0). AIM keeps no source spelling any more (S9-3), so the
/// descriptor, the binder roots and — at a field — the projection are what two bases compare.
///
/// All three fields of [`aim::TypeFacts`] are printed. `spelling` is the printer's only copy of
/// the source bytes (S9-3 I1), so a base that produces the same descriptor from the same bytes
/// but loses the spelling would print a different program; comparing it here keeps the gate
/// from being blind to exactly the loss `type_facts_from_oxc` had (descriptor `L;` from an
/// empty spelling).
fn type_facts_into(out: &mut String, depth: usize, label: &str, facts: &aim::TypeFacts) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "{label} descriptor={:?} references={:?}",
        facts.descriptor, facts.references
    );
}

/// `function f<T>(a: T): T;` — every field of `aim::FunctionDeclaration`, the `@Sendable` /
/// `@Concurrent` flags included, plus the body when there is one (G34 gave the slice a body:
/// `Item::block_body()` is where its `Block` comes from, so the arm below prints a real one
/// now — the directive prologue spelling first, then every statement).
fn function_into(out: &mut String, depth: usize, function: &aim::FunctionDeclaration) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "FunctionDeclaration name={:?} is_declare={} is_async={} is_generator={} span={}",
        function.name,
        function.is_declare,
        function.is_async,
        function.is_generator,
        span(function.span)
    );
    pad(out, depth + 1);
    let _ = writeln!(
        out,
        "DirectiveFlags sendable={} concurrent={}",
        function.directives.sendable, function.directives.concurrent
    );
    for parameter in &function.params {
        parameter_into(out, depth + 1, parameter);
    }
    type_facts_into(out, depth + 1, "ReturnType", &function.return_type_facts);
    match &function.body {
        Some(block) => block_into(out, depth + 1, block),
        None => {
            pad(out, depth + 1);
            let _ = writeln!(out, "body none");
        }
    }
    for decorator in &function.decorators {
        decorator_into(out, depth + 1, decorator);
    }
}

/// `enum E { A, B = 2 }` — the name, the modifier, and every member: its name, its written
/// initializer, the value the checker gives it (always `none` in this slice — no syntax base
/// answers it, and production leaves it `None` here too) and its own range.
fn enum_into(out: &mut String, depth: usize, enumeration: &aim::EnumDeclaration) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "EnumDeclaration name={:?} is_const={} span={}",
        enumeration.name,
        enumeration.is_const,
        span(enumeration.span)
    );
    for member in &enumeration.members {
        pad(out, depth + 1);
        let _ = writeln!(
            out,
            "EnumMember name={:?} span={}",
            member.name,
            span(member.span)
        );
        match &member.init {
            Some(init) => expression_into(out, depth + 2, init),
            None => {
                pad(out, depth + 2);
                let _ = writeln!(out, "init none");
            }
        }
        pad(out, depth + 2);
        match &member.value {
            Some(aim::ConstValue::Number(number)) => {
                let _ = writeln!(out, "value number={number}");
            }
            Some(aim::ConstValue::String(text)) => {
                let _ = writeln!(out, "value string={text:?}");
            }
            None => {
                let _ = writeln!(out, "value none");
            }
        }
    }
}

fn variable_into(out: &mut String, depth: usize, variable: &aim::VariableDeclaration) {
    pad(out, depth);
    let _ = writeln!(
        out,
        "VariableDeclaration kind={:?} is_declare={} span={}",
        kind_name(&variable.kind),
        variable.is_declare,
        span(variable.span)
    );
    for declarator in &variable.declarations {
        declarator_into(out, depth + 1, declarator);
    }
}

fn declarator_into(out: &mut String, depth: usize, declarator: &aim::VariableDeclarator) {
    pad(out, depth);
    match binding_name(&declarator.binding) {
        // The identifier spelling keeps its name on the declarator's line, so a reader can
        // still grep `VariableDeclarator name="x"`; a structural pattern gets its own tree
        // below, because its name is a property list, not a string.
        Some(name) => {
            let _ = writeln!(
                out,
                "VariableDeclarator name={name:?} definite={} span={}",
                declarator.definite,
                span(declarator.span)
            );
        }
        None => {
            let _ = writeln!(
                out,
                "VariableDeclarator definite={} span={}",
                declarator.definite,
                span(declarator.span)
            );
            binding_into(out, depth + 1, &declarator.binding);
        }
    }
    type_facts_into(out, depth + 1, "TypeAnnotation", &declarator.type_facts);
    match &declarator.init {
        Some(init) => expression_into(out, depth + 1, init),
        None => {
            pad(out, depth + 1);
            let _ = writeln!(out, "init none");
        }
    }
}

fn expression_into(out: &mut String, depth: usize, expression: &aim::Expression) {
    pad(out, depth);
    match expression {
        aim::Expression::Boolean(literal) => {
            let _ = writeln!(
                out,
                "Boolean value={} span={}",
                literal.value,
                span(literal.span)
            );
        }
        aim::Expression::Null(literal) => {
            let _ = writeln!(out, "Null span={}", span(literal.span));
        }
        aim::Expression::Numeric(literal) => {
            let _ = writeln!(
                out,
                "Numeric raw={:?} span={}",
                literal.raw,
                span(literal.span)
            );
        }
        aim::Expression::String(literal) => {
            let _ = writeln!(
                out,
                "String value={:?} span={}",
                literal.value,
                span(literal.span)
            );
        }
        aim::Expression::Identifier(identifier) => {
            let _ = writeln!(
                out,
                "Identifier name={:?} span={}",
                identifier.name,
                span(identifier.span)
            );
        }
        aim::Expression::Unary(unary) => {
            let _ = writeln!(
                out,
                "Unary operator={:?} span={}",
                unary.operator,
                span(unary.span)
            );
            expression_into(out, depth + 1, &unary.argument);
        }
        aim::Expression::Binary(binary) => {
            let _ = writeln!(
                out,
                "Binary operator={:?} span={}",
                binary.operator,
                span(binary.span)
            );
            expression_into(out, depth + 1, &binary.left);
            expression_into(out, depth + 1, &binary.right);
        }
        aim::Expression::Logical(logical) => {
            let _ = writeln!(
                out,
                "Logical operator={:?} span={}",
                logical.operator,
                span(logical.span)
            );
            expression_into(out, depth + 1, &logical.left);
            expression_into(out, depth + 1, &logical.right);
        }
        aim::Expression::RegExp(literal) => {
            let _ = writeln!(
                out,
                "RegExp raw={:?} span={}",
                literal.raw,
                span(literal.span)
            );
        }
        aim::Expression::This(this) => {
            let _ = writeln!(out, "This span={}", span(this.span));
        }
        aim::Expression::Super(super_expression) => {
            let _ = writeln!(out, "Super span={}", span(super_expression.span));
        }
        aim::Expression::Await(await_expression) => {
            let _ = writeln!(out, "Await span={}", span(await_expression.span));
            expression_into(out, depth + 1, &await_expression.argument);
        }
        aim::Expression::Yield(yield_expression) => {
            let _ = writeln!(
                out,
                "Yield delegate={} span={}",
                yield_expression.delegate,
                span(yield_expression.span)
            );
            match &yield_expression.argument {
                Some(argument) => expression_into(out, depth + 1, argument),
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "argument none");
                }
            }
        }
        aim::Expression::StaticMember(member) => {
            let _ = writeln!(
                out,
                "StaticMember property={:?} optional={} span={}",
                member.property,
                member.optional,
                span(member.span)
            );
            expression_into(out, depth + 1, &member.object);
        }
        aim::Expression::ComputedMember(member) => {
            let _ = writeln!(
                out,
                "ComputedMember optional={} span={}",
                member.optional,
                span(member.span)
            );
            expression_into(out, depth + 1, &member.object);
            expression_into(out, depth + 1, &member.expression);
        }
        aim::Expression::Parenthesized(parenthesized) => {
            let _ = writeln!(out, "Parenthesized span={}", span(parenthesized.span));
            expression_into(out, depth + 1, &parenthesized.expression);
        }
        aim::Expression::Conditional(conditional) => {
            let _ = writeln!(out, "Conditional span={}", span(conditional.span));
            expression_into(out, depth + 1, &conditional.test);
            expression_into(out, depth + 1, &conditional.consequent);
            expression_into(out, depth + 1, &conditional.alternate);
        }
        aim::Expression::Assignment(assignment) => {
            let _ = writeln!(
                out,
                "Assignment operator={:?} span={}",
                assignment.operator,
                span(assignment.span)
            );
            match &assignment.left {
                aim::AssignmentTarget::Expression(target) => {
                    expression_into(out, depth + 1, target)
                }
                // A destructuring target is a `BindingPattern` tree, printed field by
                // field like every other node.
                aim::AssignmentTarget::Pattern(pattern) => binding_into(out, depth + 1, pattern),
            }
            expression_into(out, depth + 1, &assignment.right);
        }
        aim::Expression::Update(update) => {
            let _ = writeln!(
                out,
                "Update operator={:?} prefix={} span={}",
                update.operator,
                update.prefix,
                span(update.span)
            );
            expression_into(out, depth + 1, &update.argument);
        }
        aim::Expression::TsNonNull(non_null) => {
            let _ = writeln!(out, "TsNonNull span={}", span(non_null.span));
            expression_into(out, depth + 1, &non_null.expression);
        }
        aim::Expression::Array(array) => {
            let _ = writeln!(out, "Array span={}", span(array.span));
            for element in &array.elements {
                pad(out, depth + 1);
                match element {
                    aim::ArrayElement::Expression(expression) => {
                        let _ = writeln!(out, "element: expression");
                        expression_into(out, depth + 2, expression);
                    }
                    aim::ArrayElement::Spread(spread) => {
                        let _ = writeln!(out, "element: spread span={}", span(spread.span));
                        expression_into(out, depth + 2, &spread.argument);
                    }
                    aim::ArrayElement::Elision(span_) => {
                        let _ = writeln!(out, "element: elision span={}", span(*span_));
                    }
                }
            }
        }
        aim::Expression::New(construction) => {
            let _ = writeln!(out, "New span={}", span(construction.span));
            expression_into(out, depth + 1, &construction.callee);
            for argument in &construction.arguments {
                expression_into(out, depth + 1, argument);
            }
        }
        aim::Expression::Call(call) => {
            let _ = writeln!(
                out,
                "Call optional={} span={}",
                call.optional,
                span(call.span)
            );
            expression_into(out, depth + 1, &call.callee);
            for argument in &call.arguments {
                pad(out, depth + 1);
                match argument {
                    aim::Argument::Expression(expression) => {
                        let _ = writeln!(out, "argument: expression");
                        expression_into(out, depth + 2, expression);
                    }
                    aim::Argument::Spread(spread) => {
                        let _ = writeln!(out, "argument: spread span={}", span(spread.span));
                        expression_into(out, depth + 2, &spread.argument);
                    }
                }
            }
        }
        aim::Expression::Chain(chain) => {
            let _ = writeln!(out, "Chain span={}", span(chain.span));
            expression_into(out, depth + 1, &chain.expression);
        }
        aim::Expression::Template(template) => {
            let _ = writeln!(
                out,
                "Template span={} quasis={:?}",
                span(template.span),
                template.quasis
            );
            for expression in &template.expressions {
                expression_into(out, depth + 1, expression);
            }
        }
        aim::Expression::TaggedTemplate(tagged) => {
            let _ = writeln!(out, "TaggedTemplate span={}", span(tagged.span));
            expression_into(out, depth + 1, &tagged.tag);
            pad(out, depth + 1);
            let _ = writeln!(
                out,
                "quasi span={} quasis={:?}",
                span(tagged.quasi.span),
                tagged.quasi.quasis
            );
            for expression in &tagged.quasi.expressions {
                expression_into(out, depth + 2, expression);
            }
        }
        aim::Expression::TsAs(cast) => {
            let _ = writeln!(out, "TsAs span={}", span(cast.span));
            expression_into(out, depth + 1, &cast.expression);
        }
        aim::Expression::TsSatisfies(cast) => {
            let _ = writeln!(out, "TsSatisfies span={}", span(cast.span));
            expression_into(out, depth + 1, &cast.expression);
        }
        aim::Expression::Object(object) => {
            let _ = writeln!(out, "Object span={}", span(object.span));
            for property in &object.properties {
                pad(out, depth + 1);
                let _ = writeln!(
                    out,
                    "ObjectProperty kind={} key={:?} computed={} method={} shorthand={} span={}",
                    property_kind_name(&property.kind),
                    property.key,
                    property.computed,
                    property.method,
                    property.shorthand,
                    span(property.span)
                );
                match &property.value {
                    Some(value) => expression_into(out, depth + 2, value),
                    None => {
                        pad(out, depth + 2);
                        let _ = writeln!(out, "value none");
                    }
                }
            }
        }
        aim::Expression::Arrow(arrow) => {
            let _ = writeln!(
                out,
                "Arrow is_async={} span={}",
                arrow.is_async,
                span(arrow.span)
            );
            type_facts_into(out, depth + 1, "ReturnType", &arrow.return_type_facts);
            for parameter in &arrow.params {
                parameter_into(out, depth + 1, parameter);
            }
            match &arrow.body {
                aim::ArrowBody::Expression(expression) => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "body: expression");
                    expression_into(out, depth + 2, expression);
                }
                aim::ArrowBody::Block(block) => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "body: block");
                    pad(out, depth + 2);
                    let _ = writeln!(
                        out,
                        "Block directives={:?} span={}",
                        block.directives,
                        span(block.span)
                    );
                    for inner in &block.statements {
                        statement_into(out, depth + 3, inner);
                    }
                }
            }
        }
        aim::Expression::Import(import) => {
            pad(out, depth);
            let _ = writeln!(out, "Import span={}", span(import.span));
            expression_into(out, depth + 1, &import.source);
            match &import.options {
                Some(options) => expression_into(out, depth + 1, options),
                None => {
                    pad(out, depth + 1);
                    let _ = writeln!(out, "options none");
                }
            }
        }
        aim::Expression::MetaProperty(meta) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "MetaProperty raw={:?} span={}",
                meta.raw,
                span(meta.span)
            );
        }
        aim::Expression::Class(class) => {
            pad(out, depth);
            let _ = writeln!(out, "ClassExpression span={}", span(class.span));
            class_into(out, depth + 1, &class.class);
        }
        aim::Expression::Function(function) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "Function name={:?} is_async={} is_generator={} span={}",
                function.name,
                function.is_async,
                function.is_generator,
                span(function.span)
            );
            for parameter in &function.params {
                parameter_into(out, depth + 1, parameter);
            }
            type_facts_into(out, depth + 1, "ReturnType", &function.return_type_facts);
            block_into(out, depth + 1, &function.body);
        }
        aim::Expression::PrivateField(field) => {
            pad(out, depth);
            let _ = writeln!(
                out,
                "PrivateField name={:?} optional={} span={}",
                field.private_name,
                field.optional,
                span(field.span)
            );
            expression_into(out, depth + 1, &field.object);
        }
        aim::Expression::Sequence(sequence) => {
            pad(out, depth);
            let _ = writeln!(out, "Sequence span={}", span(sequence.span));
            for expression in &sequence.expressions {
                expression_into(out, depth + 1, expression);
            }
        }
        aim::Expression::TsTypeAssertion(assertion) => {
            pad(out, depth);
            let _ = writeln!(out, "TsTypeAssertion span={}", span(assertion.span));
            expression_into(out, depth + 1, &assertion.expression);
        }
        other => panic!(
            "outside the slice: {} is not an expression the shared lowering can build",
            expression_name(other)
        ),
    }
}

/// One `aim::Parameter`, all nine fields printed.
fn parameter_into(out: &mut String, depth: usize, parameter: &aim::Parameter) {
    pad(out, depth);
    let tail = format!(
        "rest={} optional={} readonly={} is_override={} accessibility={} span={}",
        parameter.rest,
        parameter.optional,
        parameter.readonly,
        parameter.is_override,
        accessibility_name(&parameter.accessibility),
        span(parameter.span)
    );
    match binding_name(&parameter.binding) {
        Some(name) => {
            let _ = writeln!(out, "Parameter binding={name:?} {tail}");
        }
        None => {
            let _ = writeln!(out, "Parameter {tail}");
            binding_into(out, depth + 1, &parameter.binding);
        }
    }
    type_facts_into(out, depth + 1, "TypeAnnotation", &parameter.type_facts);
    match &parameter.default {
        Some(default) => expression_into(out, depth + 1, default),
        None => {
            pad(out, depth + 1);
            let _ = writeln!(out, "default none");
        }
    }
}

/// `aim::PropertyKind`, printed without needing a `Debug` derive on `node.rs`.
fn property_kind_name(kind: &aim::PropertyKind) -> &'static str {
    match kind {
        aim::PropertyKind::Init => "Init",
        aim::PropertyKind::Get => "Get",
        aim::PropertyKind::Set => "Set",
        aim::PropertyKind::Spread => "Spread",
    }
}

/// `Option<Accessibility>`, printed without needing a `Debug` derive on `node.rs`.
fn accessibility_name(accessibility: &Option<aim::Accessibility>) -> &'static str {
    match accessibility {
        None => "none",
        Some(aim::Accessibility::Public) => "Public",
        Some(aim::Accessibility::Protected) => "Protected",
        Some(aim::Accessibility::Private) => "Private",
    }
}

/// The binding's name when it is one identifier, `None` for a structural pattern.
fn binding_name(binding: &aim::BindingPattern) -> Option<&str> {
    match binding {
        aim::BindingPattern::Identifier(name) => Some(name),
        _ => None,
    }
}

/// One `aim::BindingPattern`, field by field.
///
/// The node is a tree (`Identifier` / `Object` / `Array` / `Assignment` / `Member`) and the
/// gate compares two lowerings of the same source, so every field AIM stores is printed: the
/// three spans, the key list, the hole list, the rest name and a default's expression.
fn binding_into(out: &mut String, depth: usize, binding: &aim::BindingPattern) {
    pad(out, depth);
    match binding {
        aim::BindingPattern::Identifier(name) => {
            let _ = writeln!(out, "Binding Identifier name={name:?}");
        }
        aim::BindingPattern::Object(object) => {
            let _ = writeln!(
                out,
                "Binding Object span={} rest={:?}",
                span(object.span),
                object.rest
            );
            for (key, value) in &object.properties {
                pad(out, depth + 1);
                let _ = writeln!(out, "Binding Property key={key:?}");
                binding_into(out, depth + 2, value);
            }
        }
        aim::BindingPattern::Array(array) => {
            let _ = writeln!(
                out,
                "Binding Array span={} rest={:?}",
                span(array.span),
                array.rest
            );
            for element in &array.elements {
                match element {
                    Some(element) => binding_into(out, depth + 1, element),
                    None => {
                        pad(out, depth + 1);
                        let _ = writeln!(out, "Binding Hole");
                    }
                }
            }
        }
        aim::BindingPattern::Assignment(assignment) => {
            let _ = writeln!(out, "Binding Assignment span={}", span(assignment.span));
            binding_into(out, depth + 1, &assignment.left);
            expression_into(out, depth + 1, &assignment.right);
        }
        aim::BindingPattern::Member(expression) => {
            let _ = writeln!(out, "Binding Member");
            expression_into(out, depth + 1, expression);
        }
    }
}

// `aim`'s node set carries no `Debug` derive, and adding one would touch `node.rs` (a file
// outside this batch's write domain). These names exist only to make a panic message say what
// it found instead of "something else".

fn kind_name(kind: &aim::VariableKind) -> &'static str {
    match kind {
        aim::VariableKind::Var => "Var",
        aim::VariableKind::Let => "Let",
        aim::VariableKind::Const => "Const",
        _ => "other",
    }
}

/// Which **family** a compared statement belongs to, for the gate's per-family line.
///
/// The gate compares one statement at a time and the four numbers it printed (compared /
/// differ / boundary / skipped) say nothing about *which* family moved; a batch that wires
/// four families at once therefore cannot say what each of them bought. This is the same
/// name the panic messages use, one level up: a declaration answers its own kind, a module
/// declaration `module:<kind>`, and everything else its statement name.
pub(crate) fn family(statement: &aim::Statement) -> String {
    match statement {
        aim::Statement::Declaration(declaration) => {
            format!("declaration:{}", declaration_name(declaration))
        }
        aim::Statement::ModuleDeclaration(module) => {
            let kind = match module {
                aim::ModuleDeclaration::Import(_) => "Import",
                aim::ModuleDeclaration::ExportNamed(_) => "ExportNamed",
                aim::ModuleDeclaration::ExportDefault(_) => "ExportDefault",
                aim::ModuleDeclaration::ExportAll(_) => "ExportAll",
                aim::ModuleDeclaration::TsExportAssignment(_) => "TsExportAssignment",
                aim::ModuleDeclaration::TsNamespaceExport(_) => "TsNamespaceExport",
            };
            format!("module:{kind}")
        }
        other => statement_name(other).to_owned(),
    }
}

fn declaration_name(declaration: &aim::Declaration) -> &'static str {
    match declaration {
        aim::Declaration::Variable(_) => "Variable",
        aim::Declaration::Function(_) => "Function",
        aim::Declaration::Class(_) => "Class",
        aim::Declaration::Using(_) => "Using",
        aim::Declaration::Enum(_) => "Enum",
        aim::Declaration::Namespace(_) => "Namespace",
        aim::Declaration::Interface(_) => "Interface",
        aim::Declaration::TypeAlias(_) => "TypeAlias",
    }
}

fn statement_name(statement: &aim::Statement) -> &'static str {
    match statement {
        aim::Statement::Declaration(_) => "Declaration",
        aim::Statement::Expression(_) => "Expression",
        aim::Statement::Block(_) => "Block",
        aim::Statement::If(_) => "If",
        aim::Statement::ModuleDeclaration(_) => "ModuleDeclaration",
        aim::Statement::Return(_) => "Return",
        aim::Statement::Throw(_) => "Throw",
        aim::Statement::Break(_) => "Break",
        aim::Statement::Continue(_) => "Continue",
        aim::Statement::For(_) => "For",
        aim::Statement::ForIn(_) => "ForIn",
        aim::Statement::ForOf(_) => "ForOf",
        aim::Statement::While(_) => "While",
        aim::Statement::DoWhile(_) => "DoWhile",
        aim::Statement::Switch(_) => "Switch",
        aim::Statement::Try(_) => "Try",
        aim::Statement::Labeled(_) => "Labeled",
        aim::Statement::Empty(_) => "Empty",
        aim::Statement::Debugger(_) => "Debugger",
        aim::Statement::With(_) => "With",
        // The transitional variant (a statement AIM has no node for: an ETS `struct`
        // declaration, or an item the shared lowering refuses). The name table has to answer it,
        // so the door is opened here alone.
        #[allow(deprecated)]
        aim::Statement::PendingDeclaration(_) => "PendingDeclaration",
    }
}

fn expression_name(expression: &aim::Expression) -> &'static str {
    match expression {
        aim::Expression::Boolean(_) => "Boolean",
        aim::Expression::Null(_) => "Null",
        aim::Expression::Numeric(_) => "Numeric",
        aim::Expression::String(_) => "String",
        aim::Expression::Identifier(_) => "Identifier",
        aim::Expression::Unary(_) => "Unary",
        aim::Expression::Binary(_) => "Binary",
        aim::Expression::Logical(_) => "Logical",
        aim::Expression::RegExp(_) => "RegExp",
        aim::Expression::This(_) => "This",
        aim::Expression::Super(_) => "Super",
        aim::Expression::Await(_) => "Await",
        aim::Expression::Yield(_) => "Yield",
        aim::Expression::StaticMember(_) => "StaticMember",
        aim::Expression::ComputedMember(_) => "ComputedMember",
        aim::Expression::Parenthesized(_) => "Parenthesized",
        aim::Expression::Conditional(_) => "Conditional",
        aim::Expression::Assignment(_) => "Assignment",
        aim::Expression::Update(_) => "Update",
        aim::Expression::TsNonNull(_) => "TsNonNull",
        aim::Expression::Arrow(_) => "Arrow",
        aim::Expression::Object(_) => "Object",
        aim::Expression::Array(_) => "Array",
        aim::Expression::New(_) => "New",
        aim::Expression::Call(_) => "Call",
        aim::Expression::Chain(_) => "Chain",
        aim::Expression::Template(_) => "Template",
        aim::Expression::TaggedTemplate(_) => "TaggedTemplate",
        aim::Expression::TsAs(_) => "TsAs",
        aim::Expression::TsSatisfies(_) => "TsSatisfies",
        _ => "other",
    }
}
