//! oxc `Statement` (20 variants incl. the two declaration wrappers) -> `aim::Statement`.
//!
//! lib 构建里还没有非测试调用方（只有测试 `aim::roundtrip` 走这条链），所以本模块整块放宽
//! dead_code，与 `node.rs` 一致。
#![allow(dead_code)]

use super::declaration::lower_binding_pattern;
use super::LowerCtx;
use crate::aim::node as aim;
use oxc_ast::ast as ox;
use oxc_span::GetSpan;

pub(crate) fn lower_statement(
    ctx: &LowerCtx<'_>,
    stmt: &ox::Statement<'_>,
) -> Option<aim::Statement> {
    // `Declaration` and `ModuleDeclaration` are *inherited* variants of oxc's `Statement`:
    // there is no `Statement::Declaration` path to match on, so they are peeled off first.
    if let Some(decl) = stmt.as_declaration() {
        return super::declaration::lower_declaration(ctx, decl).map(aim::Statement::Declaration);
    }
    if let Some(module_decl) = stmt.as_module_declaration() {
        return super::declaration::lower_module_declaration(ctx, module_decl)
            .map(aim::Statement::ModuleDeclaration);
    }

    let statement = match stmt {
        ox::Statement::BlockStatement(block) => aim::Statement::Block(lower_block(ctx, block)),
        ox::Statement::BreakStatement(s) => aim::Statement::Break(aim::BreakStatement {
            label: s.label.as_ref().map(|label| label.name.to_string()),
            span: s.span.into(),
        }),
        ox::Statement::ContinueStatement(s) => aim::Statement::Continue(aim::ContinueStatement {
            label: s.label.as_ref().map(|label| label.name.to_string()),
            span: s.span.into(),
        }),
        ox::Statement::DebuggerStatement(s) => aim::Statement::Debugger(aim::DebuggerStatement {
            span: s.span.into(),
        }),
        ox::Statement::DoWhileStatement(s) => aim::Statement::DoWhile(aim::DoWhileStatement {
            body: nested_statement(ctx, &s.body),
            test: super::expression::lower_expression(ctx, &s.test),
            span: s.span.into(),
        }),
        ox::Statement::EmptyStatement(s) => aim::Statement::Empty(aim::EmptyStatement {
            span: s.span.into(),
        }),
        ox::Statement::ExpressionStatement(s) => {
            aim::Statement::Expression(aim::ExpressionStatement {
                expression: super::expression::lower_expression(ctx, &s.expression),
                span: s.span.into(),
            })
        }
        ox::Statement::ForInStatement(s) => aim::Statement::ForIn(aim::ForInStatement {
            left: lower_for_target(ctx, &s.left),
            right: super::expression::lower_expression(ctx, &s.right),
            body: nested_statement(ctx, &s.body),
            span: s.span.into(),
        }),
        ox::Statement::ForOfStatement(s) => aim::Statement::ForOf(aim::ForOfStatement {
            left: lower_for_target(ctx, &s.left),
            right: super::expression::lower_expression(ctx, &s.right),
            is_await: s.r#await,
            body: nested_statement(ctx, &s.body),
            span: s.span.into(),
        }),
        ox::Statement::ForStatement(s) => aim::Statement::For(aim::ForStatement {
            init: s.init.as_ref().map(|i| lower_for_init(ctx, i)),
            test: s
                .test
                .as_ref()
                .map(|e| super::expression::lower_expression(ctx, e)),
            update: s
                .update
                .as_ref()
                .map(|e| super::expression::lower_expression(ctx, e)),
            body: nested_statement(ctx, &s.body),
            span: s.span.into(),
        }),
        ox::Statement::IfStatement(s) => aim::Statement::If(aim::IfStatement {
            test: super::expression::lower_expression(ctx, &s.test),
            consequent: nested_statement(ctx, &s.consequent),
            alternate: s
                .alternate
                .as_ref()
                .map(|alternate| nested_statement(ctx, alternate)),
            span: s.span.into(),
        }),
        ox::Statement::LabeledStatement(s) => aim::Statement::Labeled(aim::LabeledStatement {
            label: s.label.name.to_string(),
            body: nested_statement(ctx, &s.body),
            span: s.span.into(),
        }),
        ox::Statement::ReturnStatement(s) => aim::Statement::Return(aim::ReturnStatement {
            argument: s
                .argument
                .as_ref()
                .map(|e| super::expression::lower_expression(ctx, e)),
            span: s.span.into(),
        }),
        ox::Statement::SwitchStatement(s) => aim::Statement::Switch(aim::SwitchStatement {
            discriminant: super::expression::lower_expression(ctx, &s.discriminant),
            cases: s.cases.iter().map(|c| lower_switch_case(ctx, c)).collect(),
            span: s.span.into(),
        }),
        ox::Statement::ThrowStatement(s) => aim::Statement::Throw(aim::ThrowStatement {
            argument: super::expression::lower_expression(ctx, &s.argument),
            span: s.span.into(),
        }),
        ox::Statement::TryStatement(s) => aim::Statement::Try(aim::TryStatement {
            block: lower_block(ctx, &s.block),
            handler: s
                .handler
                .as_ref()
                .map(|handler| lower_catch_clause(ctx, handler)),
            finalizer: s.finalizer.as_ref().map(|block| lower_block(ctx, block)),
            span: s.span.into(),
        }),
        ox::Statement::WhileStatement(s) => aim::Statement::While(aim::WhileStatement {
            test: super::expression::lower_expression(ctx, &s.test),
            body: nested_statement(ctx, &s.body),
            span: s.span.into(),
        }),
        ox::Statement::WithStatement(s) => aim::Statement::With(aim::WithStatement {
            object: super::expression::lower_expression(ctx, &s.object),
            body: nested_statement(ctx, &s.body),
            span: s.span.into(),
        }),
        // 20 个变体里剩下的两个（Declaration / ModuleDeclaration）是继承变体，已在入口由
        // `as_declaration` / `as_module_declaration` 取走，这里不可达。
        _ => unreachable!("Declaration / ModuleDeclaration 已在函数入口处理"),
    };
    Some(statement)
}

/// A statement list.
///
/// A type-only declaration (`interface` / `type`) has no AIM node — `lower_declaration` returns
/// `None` for it, and that is still right. But "no node" is not "no text": `ets_component`
/// writes `interface <Name>_Params` into the text that `build/lower/aim_stage.rs::roundtrip`
/// sends through AIM, so the `filter_map` this used to be dropped *generated output* on the way
/// back out (142 oracle fixtures: `CMP_DEBUG` saw `golden` with
/// `InterfaceDeclaration Identifier:VisualPage_Params` and `actual` without it). The `None` arm
/// therefore keeps the statement verbatim in `Statement::PendingDeclaration` — a transitional
/// carrier, see its docs for why it exists and when it goes.
#[expect(deprecated)] // `Statement::PendingDeclaration` is the transitional carrier
pub(crate) fn lower_statements(
    ctx: &LowerCtx<'_>,
    statements: &[ox::Statement<'_>],
) -> Vec<aim::Statement> {
    statements
        .iter()
        .map(|statement| {
            lower_statement(ctx, statement).unwrap_or_else(|| {
                // 原文透传：`None` 只出现在 `interface` / `type` 上，它们没有 AIM 节点，但有源文本。
                aim::Statement::PendingDeclaration(aim::PendingDeclaration {
                    raw: ctx.text(statement.span()).to_string(),
                    span: statement.span().into(),
                })
            })
        })
        .collect()
}

/// A statement in a position the grammar requires to be exactly one (`if` / loop / labelled
/// body). A type declaration cannot appear there — TypeScript only allows it in a statement
/// list — so the `None` arm is unreachable; it yields an `Empty` carrying the source span
/// rather than panicking.
fn nested_statement(ctx: &LowerCtx<'_>, stmt: &ox::Statement<'_>) -> Box<aim::Statement> {
    Box::new(lower_statement(ctx, stmt).unwrap_or_else(|| {
        aim::Statement::Empty(aim::EmptyStatement {
            span: stmt.span().into(),
        })
    }))
}

/// A block is not only a statement: `try`/`catch` and function bodies are blocks too, so this
/// is `pub(crate)` for `declaration` to reuse when it lowers a function body.
pub(crate) fn lower_block(ctx: &LowerCtx<'_>, block: &ox::BlockStatement<'_>) -> aim::Block {
    aim::Block {
        // `BlockStatement` 没有指令序言，所以这里恒为空。`FunctionBody`（函数体、类方法体）
        // 才有 `directives`，那几个降级入口在 `declaration` / `expression` 里各自成对实现。
        directives: Vec::new(),
        statements: lower_statements(ctx, &block.body),
        span: block.span.into(),
    }
}

/// 函数体：与 `lower_block` 唯一的差别是 `ox::FunctionBody` 把指令序言（`"use sendable"`、
/// `"use strict"`）单独拎在 `directives` 里，不混进 `statements`。
///
/// `declaration` / `expression` 里各自的私有 `lower_function_body` 是历史副本，改成调用本函数
/// 即统一（两处都还在用它们自己的一份）。
pub(crate) fn lower_function_body(ctx: &LowerCtx<'_>, body: &ox::FunctionBody<'_>) -> aim::Block {
    aim::Block {
        // `Directive.directive` 是引号内部的原样文本（转义保持原样）；`oxc_codegen` 打印指令时
        // 用的就是它，引号由 codegen 按内容重新挑，所以不能存 `ctx.text(span)`（那连引号和分号
        // 一起）。`expression.value` 是解转义后的值，用来做判据会丢转义。
        directives: body
            .directives
            .iter()
            .map(|directive| directive.directive.to_string())
            .collect(),
        statements: lower_statements(ctx, &body.statements),
        span: body.span.into(),
    }
}

fn lower_switch_case(ctx: &LowerCtx<'_>, case: &ox::SwitchCase<'_>) -> aim::SwitchCase {
    aim::SwitchCase {
        test: case
            .test
            .as_ref()
            .map(|e| super::expression::lower_expression(ctx, e)),
        statements: lower_statements(ctx, &case.consequent),
        span: case.span.into(),
    }
}

fn lower_catch_clause(ctx: &LowerCtx<'_>, clause: &ox::CatchClause<'_>) -> aim::CatchClause {
    aim::CatchClause {
        binding: clause
            .param
            .as_ref()
            .map(|param| lower_binding_pattern(ctx, &param.pattern)),
        // `catch (e: Error)`: the caught binding's annotation, in the same facts shape a
        // declarator's / parameter's type position uses.
        type_facts: super::declaration::lower_type_slot(
            ctx,
            clause
                .param
                .as_ref()
                .and_then(|param| param.pattern.type_annotation.as_deref()),
        ),
        body: lower_block(ctx, &clause.body),
        span: clause.span.into(),
    }
}

fn lower_for_init(ctx: &LowerCtx<'_>, init: &ox::ForStatementInit<'_>) -> aim::ForInit {
    match init {
        ox::ForStatementInit::VariableDeclaration(declaration) => {
            aim::ForInit::VariableDeclaration(super::declaration::lower_variable_declaration(
                ctx,
                declaration,
            ))
        }
        // 除 VariableDeclaration 之外 `ForStatementInit` 全是 `Expression` 的继承变体，
        // `to_expression()` 在这里只是转指针。
        other => aim::ForInit::Expression(super::expression::lower_expression(
            ctx,
            other.to_expression(),
        )),
    }
}

fn lower_for_target(ctx: &LowerCtx<'_>, left: &ox::ForStatementLeft<'_>) -> aim::ForTarget {
    if let ox::ForStatementLeft::VariableDeclaration(declaration) = left {
        return aim::ForTarget::VariableDeclaration(
            super::declaration::lower_variable_declaration(ctx, declaration),
        );
    }
    // `ForStatementLeft` 继承自 `AssignmentTarget`，声明之外的变体都能整体取成左值。
    let target = left
        .as_assignment_target()
        .expect("非 VariableDeclaration 的 ForStatementLeft 都是 AssignmentTarget");
    match target {
        // `for ([a, b] of xs)` / `for ({ k } of xs)`：解构左值不是表达式，走 `Pattern`。
        ox::AssignmentTarget::ArrayAssignmentTarget(pattern) => {
            aim::ForTarget::Pattern(aim::BindingPattern::Array(lower_array_target(ctx, pattern)))
        }
        ox::AssignmentTarget::ObjectAssignmentTarget(pattern) => aim::ForTarget::Pattern(
            aim::BindingPattern::Object(lower_object_target(ctx, pattern)),
        ),
        ox::AssignmentTarget::AssignmentTargetIdentifier(identifier) => {
            aim::ForTarget::Assignment(aim::Expression::Identifier(aim::Identifier {
                name: identifier.name.to_string(),
                span: identifier.span.into(),
            }))
        }
        member @ (ox::AssignmentTarget::StaticMemberExpression(_)
        | ox::AssignmentTarget::ComputedMemberExpression(_)
        | ox::AssignmentTarget::PrivateFieldExpression(_)) => {
            aim::ForTarget::Assignment(lower_member_target(ctx, member).expect("成员左值"))
        }
        // `for (a as T of xs)` 这类 TS 包装左值：AIM 拿不到 `&Expression` 交给表达式族降级。
        other => todo!(
            "for-in/of 左侧的 TS 包装左值（as / satisfies / ! / <T>）暂无降级路径，遇到 {other:?}"
        ),
    }
}

/// `a.b` / `a[b]` / `a.#b` 作为左值：AIM 把它们当表达式存（`BindingPattern` 里也有对应的
/// `Member` 形态，供解构内部使用）。
fn lower_member_target(
    ctx: &LowerCtx<'_>,
    target: &ox::AssignmentTarget<'_>,
) -> Option<aim::Expression> {
    Some(match target {
        ox::AssignmentTarget::StaticMemberExpression(member) => {
            aim::Expression::StaticMember(aim::StaticMemberExpression {
                object: Box::new(super::expression::lower_expression(ctx, &member.object)),
                property: member.property.name.to_string(),
                optional: member.optional,
                span: member.span.into(),
            })
        }
        ox::AssignmentTarget::ComputedMemberExpression(member) => {
            aim::Expression::ComputedMember(aim::ComputedMemberExpression {
                object: Box::new(super::expression::lower_expression(ctx, &member.object)),
                expression: Box::new(super::expression::lower_expression(ctx, &member.expression)),
                optional: member.optional,
                span: member.span.into(),
            })
        }
        ox::AssignmentTarget::PrivateFieldExpression(member) => {
            aim::Expression::PrivateField(aim::PrivateFieldExpression {
                object: Box::new(super::expression::lower_expression(ctx, &member.object)),
                private_name: member.field.name.to_string(),
                optional: member.optional,
                span: member.span.into(),
            })
        }
        _ => return None,
    })
}

// 解构左值（`for ([a, b] of xs)` / `for ({ k } of xs)`）的降级：与 `expression` 里
// `lower_assignment_target` 一族同构，但那边是私有的，这里只为 `ForTarget::Pattern` 留一份
// 精简版（只覆盖 for 左值会出现的形态）。

fn lower_array_target(
    ctx: &LowerCtx<'_>,
    pattern: &ox::ArrayAssignmentTarget<'_>,
) -> aim::ArrayBinding {
    aim::ArrayBinding {
        elements: pattern
            .elements
            .iter()
            .map(|element| {
                element
                    .as_ref()
                    .map(|element| lower_target_maybe_default(ctx, element))
            })
            .collect(),
        rest: pattern
            .rest
            .as_ref()
            .map(|rest| assignment_rest_name(&rest.target)),
        span: pattern.span.into(),
    }
}

fn lower_object_target(
    ctx: &LowerCtx<'_>,
    pattern: &ox::ObjectAssignmentTarget<'_>,
) -> aim::ObjectBinding {
    aim::ObjectBinding {
        properties: pattern
            .properties
            .iter()
            .map(|property| match property {
                // `for ({ k } of xs)`：AIM 的 `(String, BindingPattern)` 对就是 key 与绑定同名。
                ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(shorthand) => {
                    let name = shorthand.binding.name.to_string();
                    let binding = match shorthand.init.as_ref() {
                        None => aim::BindingPattern::Identifier(name.clone()),
                        // `for ({ k = 1 } of xs)`：默认值包住简写绑定。
                        Some(init) => aim::BindingPattern::Assignment(aim::BindingAssignment {
                            left: Box::new(aim::BindingPattern::Identifier(name.clone())),
                            right: Box::new(super::expression::lower_expression(ctx, init)),
                            span: shorthand.span.into(),
                        }),
                    };
                    (name, binding)
                }
                ox::AssignmentTargetProperty::AssignmentTargetPropertyProperty(property) => {
                    if property.computed {
                        todo!("for-in/of 解构左值里的计算键在 aim::ObjectBinding 里只有字符串键名")
                    }
                    (
                        ctx.text(property.name.span()).to_string(),
                        lower_target_maybe_default(ctx, &property.binding),
                    )
                }
            })
            .collect(),
        rest: pattern
            .rest
            .as_ref()
            .map(|rest| assignment_rest_name(&rest.target)),
        span: pattern.span.into(),
    }
}

fn lower_target_maybe_default(
    ctx: &LowerCtx<'_>,
    target: &ox::AssignmentTargetMaybeDefault<'_>,
) -> aim::BindingPattern {
    use ox::AssignmentTargetMaybeDefault as T;

    match target {
        T::AssignmentTargetIdentifier(identifier) => {
            aim::BindingPattern::Identifier(identifier.name.to_string())
        }
        T::ArrayAssignmentTarget(pattern) => {
            aim::BindingPattern::Array(lower_array_target(ctx, pattern))
        }
        T::ObjectAssignmentTarget(pattern) => {
            aim::BindingPattern::Object(lower_object_target(ctx, pattern))
        }
        member @ (T::StaticMemberExpression(_)
        | T::ComputedMemberExpression(_)
        | T::PrivateFieldExpression(_)) => {
            // 三个成员变体的载荷类型与 `AssignmentTarget` 里同名变体完全一致，整体取过去即可。
            let target = member
                .as_assignment_target()
                .expect("成员变体是 AssignmentTarget 的子集");
            aim::BindingPattern::Member(Box::new(
                lower_member_target(ctx, target).expect("成员左值"),
            ))
        }
        // `for ([a = 1] of xs)`：默认值包住绑定。
        T::AssignmentTargetWithDefault(with_default) => {
            aim::BindingPattern::Assignment(aim::BindingAssignment {
                left: Box::new(lower_target_to_binding(ctx, &with_default.binding)),
                right: Box::new(super::expression::lower_expression(ctx, &with_default.init)),
                span: with_default.span.into(),
            })
        }
        other => todo!(
            "for-in/of 解构左值里的 TS 包装（as / satisfies / ! / <T>）暂无降级路径，遇到 {other:?}"
        ),
    }
}

/// 默认值左侧只能是绑定，成员访问在 oxc 里也只能出现在 `MaybeDefault` 的成员位。
fn lower_target_to_binding(
    ctx: &LowerCtx<'_>,
    target: &ox::AssignmentTarget<'_>,
) -> aim::BindingPattern {
    use ox::AssignmentTarget as T;

    match target {
        T::AssignmentTargetIdentifier(identifier) => {
            aim::BindingPattern::Identifier(identifier.name.to_string())
        }
        T::ArrayAssignmentTarget(pattern) => {
            aim::BindingPattern::Array(lower_array_target(ctx, pattern))
        }
        T::ObjectAssignmentTarget(pattern) => {
            aim::BindingPattern::Object(lower_object_target(ctx, pattern))
        }
        member @ (T::StaticMemberExpression(_)
        | T::ComputedMemberExpression(_)
        | T::PrivateFieldExpression(_)) => aim::BindingPattern::Member(Box::new(
            lower_member_target(ctx, member).expect("成员左值"),
        )),
        other => todo!("默认值左侧的 TS 包装左值暂无降级路径，遇到 {other:?}"),
    }
}

fn assignment_rest_name(target: &ox::AssignmentTarget<'_>) -> String {
    match target {
        ox::AssignmentTarget::AssignmentTargetIdentifier(identifier) => identifier.name.to_string(),
        other => todo!("解构 rest 元素只支持标识符，遇到 {other:?}"),
    }
}
