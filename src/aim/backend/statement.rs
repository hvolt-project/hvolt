//! `aim::Statement` -> oxc `Statement`.
//!
//! lib 构建里还没有非测试调用方（只有测试 `aim::roundtrip` 走这条链），所以本模块整块放宽
//! dead_code，与 `node.rs` 一致。
#![allow(dead_code)]

use crate::aim::node as aim;
use oxc_allocator::Allocator;
use oxc_ast::ast as ox;
use oxc_span::{Atom, Span};
use std::cell::Cell;

pub(crate) fn print_statement<'a>(
    alloc: &'a Allocator,
    stmt: &aim::Statement,
) -> ox::Statement<'a> {
    match stmt {
        aim::Statement::Block(block) => ox::Statement::BlockStatement(oxc_allocator::Box::new_in(
            print_block(alloc, block),
            alloc,
        )),
        aim::Statement::Break(s) => ox::Statement::BreakStatement(oxc_allocator::Box::new_in(
            ox::BreakStatement {
                span: s.span,
                label: s
                    .label
                    .as_deref()
                    .map(|name| label_identifier(alloc, name, s.span)),
            },
            alloc,
        )),
        aim::Statement::Continue(s) => {
            ox::Statement::ContinueStatement(oxc_allocator::Box::new_in(
                ox::ContinueStatement {
                    span: s.span,
                    label: s
                        .label
                        .as_deref()
                        .map(|name| label_identifier(alloc, name, s.span)),
                },
                alloc,
            ))
        }
        aim::Statement::Debugger(s) => ox::Statement::DebuggerStatement(
            oxc_allocator::Box::new_in(ox::DebuggerStatement { span: s.span }, alloc),
        ),
        aim::Statement::DoWhile(s) => ox::Statement::DoWhileStatement(oxc_allocator::Box::new_in(
            ox::DoWhileStatement {
                span: s.span,
                body: print_statement(alloc, &s.body),
                test: super::expression::print_expression(alloc, &s.test),
            },
            alloc,
        )),
        aim::Statement::Empty(s) => ox::Statement::EmptyStatement(oxc_allocator::Box::new_in(
            ox::EmptyStatement { span: s.span },
            alloc,
        )),
        aim::Statement::Expression(s) => {
            ox::Statement::ExpressionStatement(oxc_allocator::Box::new_in(
                ox::ExpressionStatement {
                    span: s.span,
                    expression: super::expression::print_expression(alloc, &s.expression),
                },
                alloc,
            ))
        }
        aim::Statement::ForIn(s) => ox::Statement::ForInStatement(oxc_allocator::Box::new_in(
            ox::ForInStatement {
                span: s.span,
                left: print_for_target(alloc, &s.left),
                right: super::expression::print_expression(alloc, &s.right),
                body: print_statement(alloc, &s.body),
                scope_id: Cell::new(None),
            },
            alloc,
        )),
        aim::Statement::ForOf(s) => ox::Statement::ForOfStatement(oxc_allocator::Box::new_in(
            ox::ForOfStatement {
                span: s.span,
                r#await: s.is_await,
                left: print_for_target(alloc, &s.left),
                right: super::expression::print_expression(alloc, &s.right),
                body: print_statement(alloc, &s.body),
                scope_id: Cell::new(None),
            },
            alloc,
        )),
        aim::Statement::For(s) => ox::Statement::ForStatement(oxc_allocator::Box::new_in(
            ox::ForStatement {
                span: s.span,
                init: s.init.as_ref().map(|init| print_for_init(alloc, init)),
                test: s
                    .test
                    .as_ref()
                    .map(|test| super::expression::print_expression(alloc, test)),
                update: s
                    .update
                    .as_ref()
                    .map(|update| super::expression::print_expression(alloc, update)),
                body: print_statement(alloc, &s.body),
                scope_id: Cell::new(None),
            },
            alloc,
        )),
        aim::Statement::If(s) => ox::Statement::IfStatement(oxc_allocator::Box::new_in(
            ox::IfStatement {
                span: s.span,
                test: super::expression::print_expression(alloc, &s.test),
                consequent: print_statement(alloc, &s.consequent),
                alternate: s
                    .alternate
                    .as_ref()
                    .map(|alternate| print_statement(alloc, alternate)),
            },
            alloc,
        )),
        aim::Statement::Labeled(s) => ox::Statement::LabeledStatement(oxc_allocator::Box::new_in(
            ox::LabeledStatement {
                span: s.span,
                label: label_identifier(alloc, &s.label, s.span),
                body: print_statement(alloc, &s.body),
            },
            alloc,
        )),
        aim::Statement::Return(s) => ox::Statement::ReturnStatement(oxc_allocator::Box::new_in(
            ox::ReturnStatement {
                span: s.span,
                argument: s
                    .argument
                    .as_ref()
                    .map(|argument| super::expression::print_expression(alloc, argument)),
            },
            alloc,
        )),
        aim::Statement::Switch(s) => ox::Statement::SwitchStatement(oxc_allocator::Box::new_in(
            ox::SwitchStatement {
                span: s.span,
                discriminant: super::expression::print_expression(alloc, &s.discriminant),
                cases: switch_cases(alloc, &s.cases),
                scope_id: Cell::new(None),
            },
            alloc,
        )),
        aim::Statement::Throw(s) => ox::Statement::ThrowStatement(oxc_allocator::Box::new_in(
            ox::ThrowStatement {
                span: s.span,
                argument: super::expression::print_expression(alloc, &s.argument),
            },
            alloc,
        )),
        aim::Statement::Try(s) => ox::Statement::TryStatement(oxc_allocator::Box::new_in(
            ox::TryStatement {
                span: s.span,
                block: oxc_allocator::Box::new_in(print_block(alloc, &s.block), alloc),
                handler: s.handler.as_ref().map(|handler| {
                    oxc_allocator::Box::new_in(print_catch_clause(alloc, handler), alloc)
                }),
                finalizer: s
                    .finalizer
                    .as_ref()
                    .map(|block| oxc_allocator::Box::new_in(print_block(alloc, block), alloc)),
            },
            alloc,
        )),
        aim::Statement::While(s) => ox::Statement::WhileStatement(oxc_allocator::Box::new_in(
            ox::WhileStatement {
                span: s.span,
                test: super::expression::print_expression(alloc, &s.test),
                body: print_statement(alloc, &s.body),
            },
            alloc,
        )),
        aim::Statement::With(s) => ox::Statement::WithStatement(oxc_allocator::Box::new_in(
            ox::WithStatement {
                span: s.span,
                object: super::expression::print_expression(alloc, &s.object),
                body: print_statement(alloc, &s.body),
            },
            alloc,
        )),
        // `From<Declaration> for Statement` is generated by oxc's `inherit_variants!`: the
        // declaration variants are spliced into `Statement`, so there is no
        // `Statement::Declaration` to name.
        aim::Statement::Declaration(decl) => {
            ox::Statement::from(super::declaration::print_declaration(alloc, decl))
        }
        aim::Statement::ModuleDeclaration(module_decl) => ox::Statement::from(
            super::declaration::print_module_declaration(alloc, module_decl),
        ),
    }
}

/// A block is not only a statement: `try`/`catch` and function bodies are blocks too, so this
/// is `pub(crate)` for `declaration` to reuse when it prints a function body.
pub(crate) fn print_block<'a>(alloc: &'a Allocator, block: &aim::Block) -> ox::BlockStatement<'a> {
    let mut body = oxc_allocator::Vec::new_in(alloc);
    // `BlockStatement` 没有指令序言的槽——`directives` 只长在 `ox::FunctionBody` 上，由
    // `declaration` / `expression` 各自的函数体 helper 从 `block.directives` 搬回去。
    // 这里不能顺手把指令降成表达式语句，否则函数体里会多打一遍。
    for stmt in &block.statements {
        body.push(print_statement(alloc, stmt));
    }
    ox::BlockStatement {
        span: block.span,
        body,
        scope_id: Cell::new(None),
    }
}

/// 函数体：`aim::Block.directives` 在这里落回 `ox::FunctionBody.directives`。
///
/// 函数体不走 `print_block`：`BlockStatement` 没有指令序言的槽，直接在这里把指令放进
/// `FunctionBody` 才不丢也不重复。
pub(crate) fn print_function_body<'a>(
    alloc: &'a Allocator,
    block: &aim::Block,
) -> ox::FunctionBody<'a> {
    let mut directives = oxc_allocator::Vec::new_in(alloc);
    for directive in &block.directives {
        directives.push(ox::Directive {
            span: block.span,
            expression: string_literal(alloc, directive, block.span),
            directive: Atom::from(alloc.alloc_str(directive)),
        });
    }
    let mut statements = oxc_allocator::Vec::new_in(alloc);
    for stmt in &block.statements {
        statements.push(print_statement(alloc, stmt));
    }
    ox::FunctionBody {
        span: block.span,
        directives,
        statements,
    }
}

fn string_literal<'a>(alloc: &'a Allocator, value: &str, span: Span) -> ox::StringLiteral<'a> {
    ox::StringLiteral {
        span,
        value: Atom::from(alloc.alloc_str(value)),
        raw: None,
        lone_surrogates: false,
    }
}

fn label_identifier<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::LabelIdentifier<'a> {
    ox::LabelIdentifier {
        span,
        name: Atom::from(alloc.alloc_str(name)),
    }
}

fn print_switch_case<'a>(alloc: &'a Allocator, case: &aim::SwitchCase) -> ox::SwitchCase<'a> {
    let mut consequent = oxc_allocator::Vec::new_in(alloc);
    for stmt in &case.statements {
        consequent.push(print_statement(alloc, stmt));
    }
    ox::SwitchCase {
        span: case.span,
        test: case
            .test
            .as_ref()
            .map(|test| super::expression::print_expression(alloc, test)),
        consequent,
    }
}

fn switch_cases<'a>(
    alloc: &'a Allocator,
    cases: &[aim::SwitchCase],
) -> oxc_allocator::Vec<'a, ox::SwitchCase<'a>> {
    let mut printed = oxc_allocator::Vec::new_in(alloc);
    for case in cases {
        printed.push(print_switch_case(alloc, case));
    }
    printed
}

fn print_catch_clause<'a>(alloc: &'a Allocator, clause: &aim::CatchClause) -> ox::CatchClause<'a> {
    ox::CatchClause {
        span: clause.span,
        param: clause.binding.as_ref().map(|binding| {
            let mut pattern = print_binding_pattern(alloc, binding, clause.span);
            // `catch (e: Error)`：oxc 把这个类型挂在 `CatchParameter.pattern.type_annotation`
            // 上（`CatchParameter` 自己只有 `span` + `pattern`）。
            pattern.type_annotation = print_type_annotation(alloc, clause.parameter_type.as_ref());
            ox::CatchParameter {
                span: clause.span,
                pattern,
            }
        }),
        body: oxc_allocator::Box::new_in(print_block(alloc, &clause.body), alloc),
        scope_id: Cell::new(None),
    }
}

/// `aim::BindingPattern` carries no span of its own, so `fallback_span` is what the identifiers
/// inside it get: the enclosing object/array pattern when there is one, the statement otherwise.
///
/// Only used for `catch (…)` parameters here; a function body's parameters and declarators are
/// printed by `backend::declaration` / `backend::expression`, which keep their own copies.
fn print_binding_pattern<'a>(
    alloc: &'a Allocator,
    pattern: &aim::BindingPattern,
    fallback_span: Span,
) -> ox::BindingPattern<'a> {
    match pattern {
        aim::BindingPattern::Identifier(name) => identifier_pattern(alloc, name, fallback_span),
        aim::BindingPattern::Object(object) => {
            let mut properties = oxc_allocator::Vec::new_in(alloc);
            for (key, value) in &object.properties {
                let value = print_binding_pattern(alloc, value, object.span);
                let shorthand = match &value.kind {
                    ox::BindingPatternKind::BindingIdentifier(identifier) => {
                        identifier.name.as_str() == key
                    }
                    _ => false,
                };
                properties.push(ox::BindingProperty {
                    span: object.span,
                    key: property_key(alloc, key, object.span),
                    value,
                    shorthand,
                    computed: false,
                });
            }
            let rest = object
                .rest
                .as_ref()
                .map(|name| binding_rest_element(alloc, name, object.span));
            ox::BindingPattern {
                kind: ox::BindingPatternKind::ObjectPattern(oxc_allocator::Box::new_in(
                    ox::ObjectPattern {
                        span: object.span,
                        properties,
                        rest,
                    },
                    alloc,
                )),
                type_annotation: None,
                optional: false,
            }
        }
        aim::BindingPattern::Array(array) => {
            let mut elements = oxc_allocator::Vec::new_in(alloc);
            for element in &array.elements {
                elements.push(
                    element
                        .as_ref()
                        .map(|element| print_binding_pattern(alloc, element, array.span)),
                );
            }
            let rest = array
                .rest
                .as_ref()
                .map(|name| binding_rest_element(alloc, name, array.span));
            ox::BindingPattern {
                kind: ox::BindingPatternKind::ArrayPattern(oxc_allocator::Box::new_in(
                    ox::ArrayPattern {
                        span: array.span,
                        elements,
                        rest,
                    },
                    alloc,
                )),
                type_annotation: None,
                optional: false,
            }
        }
        // 绑定位置不可能是成员访问——oxc 的 `BindingPatternKind` 没有这个形态，`[a.b] = xs`
        // 那种左值由 `AssignmentTarget` 承载，走 `backend::expression`。
        aim::BindingPattern::Member(_) => unreachable!("a catch parameter cannot be `a.b`"),
        aim::BindingPattern::Assignment(assignment) => ox::BindingPattern {
            kind: ox::BindingPatternKind::AssignmentPattern(oxc_allocator::Box::new_in(
                ox::AssignmentPattern {
                    span: assignment.span,
                    left: print_binding_pattern(alloc, &assignment.left, assignment.span),
                    right: super::expression::print_expression(alloc, &assignment.right),
                },
                alloc,
            )),
            type_annotation: None,
            optional: false,
        },
    }
}

fn identifier_pattern<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::BindingPattern<'a> {
    ox::BindingPattern {
        kind: ox::BindingPatternKind::BindingIdentifier(oxc_allocator::Box::new_in(
            ox::BindingIdentifier {
                span,
                name: Atom::from(alloc.alloc_str(name)),
                symbol_id: Cell::new(None),
            },
            alloc,
        )),
        type_annotation: None,
        optional: false,
    }
}

fn binding_rest_element<'a>(
    alloc: &'a Allocator,
    name: &str,
    span: Span,
) -> oxc_allocator::Box<'a, ox::BindingRestElement<'a>> {
    oxc_allocator::Box::new_in(
        ox::BindingRestElement {
            span,
            argument: identifier_pattern(alloc, name, span),
        },
        alloc,
    )
}

/// AIM stores a binding key as a bare `String`, so a name is printed as a key; anything that is
/// not a valid identifier name falls back to a string-literal key so the output stays parseable.
fn property_key<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::PropertyKey<'a> {
    if is_identifier_name(name) {
        ox::PropertyKey::StaticIdentifier(oxc_allocator::Box::new_in(
            ox::IdentifierName {
                span,
                name: Atom::from(alloc.alloc_str(name)),
            },
            alloc,
        ))
    } else {
        ox::PropertyKey::StringLiteral(oxc_allocator::Box::new_in(
            ox::StringLiteral {
                span,
                value: Atom::from(alloc.alloc_str(name)),
                raw: None,
                lone_surrogates: false,
            },
            alloc,
        ))
    }
}

/// AIM 的 `TypeAnnotation` 只存原文，还原要把它重新解析成 `TSType`。
///
/// 这段与 `backend::declaration::type_from_raw` 等价——那份是私有的，这里暂时各留一份；两个
/// 文件都稳定后应移到一个共享处（本文件只剩 `catch (e: Error)` 与指令序言用它）。
fn type_from_raw<'a>(alloc: &'a Allocator, annotation: &aim::TypeAnnotation) -> ox::TSType<'a> {
    let raw = annotation.raw.trim();
    if raw.is_empty() {
        return any_type(alloc, annotation.span);
    }
    let source: &'a str = alloc.alloc_str(&format!("let __aim_type: {raw};"));
    let parsed = oxc_parser::Parser::new(alloc, source, oxc_span::SourceType::ts()).parse();
    if parsed.errors.is_empty() {
        let mut body = parsed.program.body.into_iter();
        if let Some(ox::Statement::VariableDeclaration(declaration)) = body.next() {
            let mut declarators = declaration.unbox().declarations.into_iter();
            if let Some(mut declarator) = declarators.next() {
                if let Some(annotation) = declarator.id.type_annotation.take() {
                    return annotation.unbox().type_annotation;
                }
            }
        }
    }
    any_type(alloc, annotation.span)
}

fn print_type_annotation<'a>(
    alloc: &'a Allocator,
    annotation: Option<&aim::TypeAnnotation>,
) -> Option<oxc_allocator::Box<'a, ox::TSTypeAnnotation<'a>>> {
    annotation.map(|annotation| {
        oxc_allocator::Box::new_in(
            ox::TSTypeAnnotation {
                span: annotation.span,
                type_annotation: type_from_raw(alloc, annotation),
            },
            alloc,
        )
    })
}

fn any_type<'a>(alloc: &'a Allocator, span: Span) -> ox::TSType<'a> {
    ox::TSType::TSAnyKeyword(oxc_allocator::Box::new_in(ox::TSAnyKeyword { span }, alloc))
}

fn is_identifier_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_alphabetic() || first == '_' || first == '$' => {
            chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        }
        _ => false,
    }
}

fn print_for_init<'a>(alloc: &'a Allocator, init: &aim::ForInit) -> ox::ForStatementInit<'a> {
    match init {
        // 除 VariableDeclaration 之外 `ForStatementInit` 全是 `Expression` 的继承变体。
        aim::ForInit::Expression(expr) => {
            ox::ForStatementInit::from(super::expression::print_expression(alloc, expr))
        }
        aim::ForInit::VariableDeclaration(declaration) => {
            ox::ForStatementInit::VariableDeclaration(oxc_allocator::Box::new_in(
                super::declaration::print_variable_declaration(alloc, declaration),
                alloc,
            ))
        }
    }
}

fn print_for_target<'a>(alloc: &'a Allocator, target: &aim::ForTarget) -> ox::ForStatementLeft<'a> {
    match target {
        aim::ForTarget::VariableDeclaration(declaration) => {
            ox::ForStatementLeft::VariableDeclaration(oxc_allocator::Box::new_in(
                super::declaration::print_variable_declaration(alloc, declaration),
                alloc,
            ))
        }
        aim::ForTarget::Assignment(expression) => {
            let printed = super::expression::print_expression(alloc, expression);
            match assignment_target(printed) {
                Some(target) => ox::ForStatementLeft::from(target),
                None => todo!(
                    "for-in/of 左侧还原不成左值（只有标识符/成员访问/TS 包装能搬回 AssignmentTarget）"
                ),
            }
        }
        // `for ([a, b] of xs)` / `for ({ k } of xs)`：解构左值，还原成
        // `ArrayAssignmentTarget` / `ObjectAssignmentTarget`。
        aim::ForTarget::Pattern(pattern) => ox::ForStatementLeft::from(print_assignment_pattern(
            alloc,
            pattern,
            pattern_span(pattern),
        )),
    }
}

/// `ox::Expression` 与 `ox::AssignmentTarget` 在这几个变体上共享同一份载荷类型（oxc 的
/// `inherit_variants!` 把 `SimpleAssignmentTarget` + `MemberExpression` 摊进了
/// `AssignmentTarget`），所以表达式能整体搬成左值，不需要重新遍历。
fn assignment_target<'a>(expression: ox::Expression<'a>) -> Option<ox::AssignmentTarget<'a>> {
    Some(match expression {
        ox::Expression::Identifier(target) => {
            ox::AssignmentTarget::AssignmentTargetIdentifier(target)
        }
        ox::Expression::StaticMemberExpression(target) => {
            ox::AssignmentTarget::StaticMemberExpression(target)
        }
        ox::Expression::ComputedMemberExpression(target) => {
            ox::AssignmentTarget::ComputedMemberExpression(target)
        }
        ox::Expression::PrivateFieldExpression(target) => {
            ox::AssignmentTarget::PrivateFieldExpression(target)
        }
        ox::Expression::TSAsExpression(target) => ox::AssignmentTarget::TSAsExpression(target),
        ox::Expression::TSSatisfiesExpression(target) => {
            ox::AssignmentTarget::TSSatisfiesExpression(target)
        }
        ox::Expression::TSNonNullExpression(target) => {
            ox::AssignmentTarget::TSNonNullExpression(target)
        }
        ox::Expression::TSTypeAssertion(target) => ox::AssignmentTarget::TSTypeAssertion(target),
        _ => return None,
    })
}

// 解构左值（`for ([a, b] of xs)` / `for ({ k } of xs)`）的还原：与 `backend::expression` 里
// `print_assignment_pattern` 一族同构，但那边是私有的，这里只为 `ForTarget::Pattern` 留一份
// 精简版（只覆盖 for 左值会出现的形态）。

fn print_assignment_pattern<'a>(
    alloc: &'a Allocator,
    pattern: &aim::BindingPattern,
    span: Span,
) -> ox::AssignmentTarget<'a> {
    match pattern {
        aim::BindingPattern::Identifier(name) => ox::AssignmentTarget::AssignmentTargetIdentifier(
            oxc_allocator::Box::new_in(identifier_reference(alloc, name, span), alloc),
        ),
        aim::BindingPattern::Array(array) => ox::AssignmentTarget::ArrayAssignmentTarget(
            oxc_allocator::Box::new_in(print_array_target(alloc, array), alloc),
        ),
        aim::BindingPattern::Object(object) => ox::AssignmentTarget::ObjectAssignmentTarget(
            oxc_allocator::Box::new_in(print_object_target(alloc, object), alloc),
        ),
        // 解构内部的成员访问（`for ([a.b] of xs)`）：先还原成表达式，再整体搬回左值。
        aim::BindingPattern::Member(expression) => {
            let printed = super::expression::print_expression(alloc, expression);
            match assignment_target(printed) {
                Some(target) => target,
                None => todo!("解构里的成员左值还原不成左值"),
            }
        }
        // 整条左值不可能是默认值：oxc 只允许解构元素带默认（`[a = 1] = xs`）。
        aim::BindingPattern::Assignment(_) => {
            unreachable!("a destructuring target itself cannot carry a default")
        }
    }
}

fn print_array_target<'a>(
    alloc: &'a Allocator,
    array: &aim::ArrayBinding,
) -> ox::ArrayAssignmentTarget<'a> {
    let mut elements = oxc_allocator::Vec::new_in(alloc);
    for element in &array.elements {
        elements.push(
            element
                .as_ref()
                .map(|element| print_target_maybe_default(alloc, element, array.span)),
        );
    }
    let rest = array
        .rest
        .as_ref()
        .map(|name| assignment_rest_element(alloc, name, array.span));
    ox::ArrayAssignmentTarget {
        span: array.span,
        elements,
        rest,
    }
}

fn print_object_target<'a>(
    alloc: &'a Allocator,
    object: &aim::ObjectBinding,
) -> ox::ObjectAssignmentTarget<'a> {
    let mut properties = oxc_allocator::Vec::new_in(alloc);
    for (key, value) in &object.properties {
        // `for ({ k } of xs)`：key 与绑定同名（且没有默认值或默认值也是同名绑定）时是简写。
        let shorthand_init = match value {
            aim::BindingPattern::Identifier(name) if name == key => Some(None),
            aim::BindingPattern::Assignment(assignment) => match &*assignment.left {
                aim::BindingPattern::Identifier(name) if name == key => {
                    Some(Some(&assignment.right))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(init) = shorthand_init {
            properties.push(
                ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
                    oxc_allocator::Box::new_in(
                        ox::AssignmentTargetPropertyIdentifier {
                            span: object.span,
                            binding: identifier_reference(alloc, key, object.span),
                            init: init.map(|init| super::expression::print_expression(alloc, init)),
                        },
                        alloc,
                    ),
                ),
            );
            continue;
        }
        properties.push(
            ox::AssignmentTargetProperty::AssignmentTargetPropertyProperty(
                oxc_allocator::Box::new_in(
                    ox::AssignmentTargetPropertyProperty {
                        span: object.span,
                        name: property_key(alloc, key, object.span),
                        binding: print_target_maybe_default(alloc, value, object.span),
                        computed: false,
                    },
                    alloc,
                ),
            ),
        );
    }
    let rest = object
        .rest
        .as_ref()
        .map(|name| assignment_rest_element(alloc, name, object.span));
    ox::ObjectAssignmentTarget {
        span: object.span,
        properties,
        rest,
    }
}

fn print_target_maybe_default<'a>(
    alloc: &'a Allocator,
    pattern: &aim::BindingPattern,
    span: Span,
) -> ox::AssignmentTargetMaybeDefault<'a> {
    // `[a = 1] = xs` / `({ k = 1 } = xs)`：默认值包住左值。
    if let aim::BindingPattern::Assignment(assignment) = pattern {
        return ox::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(
            oxc_allocator::Box::new_in(
                ox::AssignmentTargetWithDefault {
                    span: assignment.span,
                    binding: print_assignment_pattern(alloc, &assignment.left, assignment.span),
                    init: super::expression::print_expression(alloc, &assignment.right),
                },
                alloc,
            ),
        );
    }
    ox::AssignmentTargetMaybeDefault::from(print_assignment_pattern(alloc, pattern, span))
}

fn assignment_rest_element<'a>(
    alloc: &'a Allocator,
    name: &str,
    span: Span,
) -> ox::AssignmentTargetRest<'a> {
    ox::AssignmentTargetRest {
        span,
        target: ox::AssignmentTarget::AssignmentTargetIdentifier(oxc_allocator::Box::new_in(
            identifier_reference(alloc, name, span),
            alloc,
        )),
    }
}

fn identifier_reference<'a>(
    alloc: &'a Allocator,
    name: &str,
    span: Span,
) -> ox::IdentifierReference<'a> {
    ox::IdentifierReference {
        span,
        name: Atom::from(alloc.alloc_str(name)),
        reference_id: Cell::new(None),
    }
}

/// `ForTarget::Pattern` 自己没有 span：取最外层模式的；纯标识符模式没有 span，用空 span 兜底
/// （只影响 codegen 的 source map，不影响输出文本）。
fn pattern_span(pattern: &aim::BindingPattern) -> Span {
    match pattern {
        aim::BindingPattern::Object(object) => object.span,
        aim::BindingPattern::Array(array) => array.span,
        aim::BindingPattern::Assignment(assignment) => assignment.span,
        aim::BindingPattern::Identifier(_) => oxc_span::SPAN,
        // 成员模式的 span 要问表达式节点，`aim::Expression` 没有 span 访问器，用空 span 兜底。
        aim::BindingPattern::Member(_) => oxc_span::SPAN,
    }
}
