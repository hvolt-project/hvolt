//! oxc `Expression` -> `aim::Expression`.
//!
//! # Coverage
//!
//! `oxc_ast::ast::Expression` names 40 variants (`0..=39`) and additionally inherits the
//! three `MemberExpression` variants, so a match over it needs 43 arms. `aim::Expression`
//! owns 42 of them (39 direct plus those three), and every one is mapped below, one arm
//! each.
//!
//! # The one arm with no AIM node
//!
//! `V8IntrinsicExpression` (a `%Foo()` V8 intrinsic, not a language construct) has no
//! `aim::Expression` variant, so it `todo!()`s rather than guesses. Everything else maps
//! one to one; the three `MemberExpression` variants arrive through `inherit_variants!`
//! rather than from the enum block itself, which is why `aim::Expression` has 42 variants
//! where the enum block in `oxc_ast` only names 40.
//!
//! # Where the source text goes
//!
//! `ctx` is what makes the verbatim fields possible: an `aim::TypeAnnotation`'s `raw` comes
//! from `ctx.text(span)`, and so does an `aim::JsxElement`'s `raw` (`frontend/mod.rs` says
//! which two fields need it).
//!
//! # Deliberate lossiness inside the mapped arms
//!
//! * `FunctionBody::directives` (`"use strict"`) live on `aim::Block.directives`.
//! * `new Foo(...a)`: `aim::NewExpression` holds plain expressions, so a spread argument has
//!   no slot there and `todo!()`s. Array literals, object literals and call arguments each
//!   have their own spread node and map normally.
//! * `{ x() {} }` comes back as `{ x: function () {} }`: `aim::ObjectProperty` has no `method`
//!   flag, and both spellings bind the function name `x`.
//! * Purely type-level modifiers with no AIM field are dropped, never guessed at: a tagged
//!   template's type arguments, an arrow's return type and type parameters, a class's type
//!   parameters and `abstract`/`declare`, and `import()`'s phase.

use super::LowerCtx;
use crate::aim::frontend::declaration::{
    lower_binding_pattern, lower_class_element, lower_parameter, lower_type_annotation,
};
use crate::aim::node as aim;
use oxc_ast::ast as ox;
use oxc_span::{GetSpan, Span};

/// oxc `Expression` -> AIM.
pub(crate) fn lower_expression(ctx: &LowerCtx<'_>, expr: &ox::Expression<'_>) -> aim::Expression {
    use ox::Expression as E;

    match expr {
        E::BooleanLiteral(n) => aim::Expression::Boolean(aim::BooleanLiteral {
            value: n.value,
            span: n.span,
        }),
        E::NullLiteral(n) => aim::Expression::Null(aim::NullLiteral { span: n.span }),
        E::NumericLiteral(n) => aim::Expression::Numeric(aim::NumericLiteral {
            raw: n
                .raw
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| n.value.to_string()),
            span: n.span,
        }),
        E::BigIntLiteral(n) => aim::Expression::BigInt(aim::BigIntLiteral {
            // `value` is the base-10 spelling; `raw` keeps the source spelling (`0xFFn`).
            raw: n
                .raw
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("{}n", n.value)),
            span: n.span,
        }),
        E::RegExpLiteral(n) => aim::Expression::RegExp(aim::RegExpLiteral {
            // One string for the whole literal, slashes included, so the backend can split
            // it back without a second field.
            raw: n
                .raw
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("/{}/{}", n.regex.pattern.text, n.regex.flags)),
            span: n.span,
        }),
        E::StringLiteral(n) => aim::Expression::String(aim::StringLiteral {
            value: n.value.to_string(),
            span: n.span,
        }),
        E::TemplateLiteral(n) => aim::Expression::Template(lower_template_literal(ctx, n)),
        E::Identifier(n) => aim::Expression::Identifier(identifier(n)),
        E::MetaProperty(n) => aim::Expression::MetaProperty(aim::MetaProperty {
            raw: format!("{}.{}", n.meta.name, n.property.name),
            span: n.span,
        }),
        E::Super(n) => aim::Expression::Super(aim::Super { span: n.span }),
        E::ArrayExpression(n) => aim::Expression::Array(lower_array_expression(ctx, n)),
        E::ArrowFunctionExpression(n) => aim::Expression::Arrow(lower_arrow(ctx, n)),
        E::AssignmentExpression(n) => aim::Expression::Assignment(aim::AssignmentExpression {
            left: lower_assignment_target(ctx, &n.left),
            operator: n.operator.as_str().to_owned(),
            right: Box::new(lower_expression(ctx, &n.right)),
            span: n.span,
        }),
        E::AwaitExpression(n) => aim::Expression::Await(aim::AwaitExpression {
            argument: Box::new(lower_expression(ctx, &n.argument)),
            span: n.span,
        }),
        E::BinaryExpression(n) => aim::Expression::Binary(aim::BinaryExpression {
            left: Box::new(lower_expression(ctx, &n.left)),
            operator: n.operator.as_str().to_owned(),
            right: Box::new(lower_expression(ctx, &n.right)),
            span: n.span,
        }),
        E::CallExpression(n) => aim::Expression::Call(lower_call(ctx, n)),
        E::ChainExpression(n) => aim::Expression::Chain(aim::ChainExpression {
            expression: Box::new(lower_chain_element(ctx, &n.expression)),
            span: n.span,
        }),
        E::ClassExpression(n) => aim::Expression::Class(aim::ClassExpression {
            class: Box::new(lower_class(ctx, n)),
            span: n.span,
        }),
        E::ConditionalExpression(n) => {
            aim::Expression::Conditional(aim::ConditionalExpression {
                test: Box::new(lower_expression(ctx, &n.test)),
                consequent: Box::new(lower_expression(ctx, &n.consequent)),
                alternate: Box::new(lower_expression(ctx, &n.alternate)),
                span: n.span,
            })
        }
        E::FunctionExpression(n) => aim::Expression::Function(lower_function_expression(ctx, n)),
        E::ImportExpression(n) => aim::Expression::Import(aim::ImportExpression {
            // `phase` (`import.source('m')`) has no AIM field.
            source: Box::new(lower_expression(ctx, &n.source)),
            options: n
                .options
                .as_ref()
                .map(|options| Box::new(lower_expression(ctx, options))),
            span: n.span,
        }),
        E::LogicalExpression(n) => aim::Expression::Logical(aim::LogicalExpression {
            left: Box::new(lower_expression(ctx, &n.left)),
            operator: n.operator.as_str().to_owned(),
            right: Box::new(lower_expression(ctx, &n.right)),
            span: n.span,
        }),
        E::NewExpression(n) => aim::Expression::New(aim::NewExpression {
            callee: Box::new(lower_expression(ctx, &n.callee)),
            arguments: lower_new_arguments(ctx, &n.arguments),
            type_arguments: lower_type_arguments(ctx, n.type_arguments.as_deref()),
            span: n.span,
        }),
        E::ObjectExpression(n) => aim::Expression::Object(lower_object_expression(ctx, n)),
        E::ParenthesizedExpression(n) => {
            aim::Expression::Parenthesized(aim::ParenthesizedExpression {
                expression: Box::new(lower_expression(ctx, &n.expression)),
                span: n.span,
            })
        }
        E::SequenceExpression(n) => aim::Expression::Sequence(aim::SequenceExpression {
            expressions: n
                .expressions
                .iter()
                .map(|expression| lower_expression(ctx, expression))
                .collect(),
            span: n.span,
        }),
        E::TaggedTemplateExpression(n) => {
            // `tag<T>`x`` keeps no type arguments: `aim::TaggedTemplateExpression` has no
            // field for them, and they are erased before `es2abc` sees the program.
            aim::Expression::TaggedTemplate(aim::TaggedTemplateExpression {
                tag: Box::new(lower_expression(ctx, &n.tag)),
                quasi: lower_template_literal(ctx, &n.quasi),
                span: n.span,
            })
        }
        E::ThisExpression(n) => aim::Expression::This(aim::ThisExpression { span: n.span }),
        E::UnaryExpression(n) => aim::Expression::Unary(aim::UnaryExpression {
            operator: n.operator.as_str().to_owned(),
            argument: Box::new(lower_expression(ctx, &n.argument)),
            span: n.span,
        }),
        E::UpdateExpression(n) => aim::Expression::Update(aim::UpdateExpression {
            operator: n.operator.as_str().to_owned(),
            argument: lower_simple_assignment_target(ctx, &n.argument),
            prefix: n.prefix,
            span: n.span,
        }),
        E::YieldExpression(n) => aim::Expression::Yield(aim::YieldExpression {
            argument: n
                .argument
                .as_ref()
                .map(|argument| Box::new(lower_expression(ctx, argument))),
            delegate: n.delegate,
            span: n.span,
        }),
        E::PrivateInExpression(n) => aim::Expression::PrivateIn(aim::PrivateInExpression {
            private_name: n.left.name.to_string(),
            right: Box::new(lower_expression(ctx, &n.right)),
            span: n.span,
        }),
        E::JSXElement(n) => aim::Expression::JsxElement(aim::JsxElement {
            // ArkTS does not use JSX, but `raw` is one of the two verbatim fields, so the
            // source spelling goes in while it is still reachable.
            raw: ctx.text(n.span).to_string(),
            span: n.span,
        }),
        E::JSXFragment(n) => aim::Expression::JsxFragment(aim::JsxFragment {
            raw: ctx.text(n.span).to_string(),
            span: n.span,
        }),
        E::TSAsExpression(n) => aim::Expression::TsAs(lower_ts_as(ctx, n)),
        E::TSSatisfiesExpression(n) => aim::Expression::TsSatisfies(lower_ts_satisfies(ctx, n)),
        E::TSTypeAssertion(n) => aim::Expression::TsTypeAssertion(lower_ts_type_assertion(ctx, n)),
        E::TSNonNullExpression(n) => {
            aim::Expression::TsNonNull(lower_ts_non_null_expression(ctx, n))
        }
        E::TSInstantiationExpression(n) => {
            aim::Expression::TsInstantiation(aim::TsInstantiationExpression {
                expression: Box::new(lower_expression(ctx, &n.expression)),
                type_arguments: lower_type_arguments(ctx, Some(&n.type_arguments)),
                span: n.span,
            })
        }
        E::ComputedMemberExpression(n) => {
            aim::Expression::ComputedMember(lower_computed_member(ctx, n))
        }
        E::StaticMemberExpression(n) => aim::Expression::StaticMember(lower_static_member(ctx, n)),
        E::PrivateFieldExpression(n) => aim::Expression::PrivateField(lower_private_field(ctx, n)),
        E::V8IntrinsicExpression(_) => {
            todo!("`%Foo()` is a V8 intrinsic, not a language construct, and aim has no node for it")
        }
    }
}

// ---------------------------------------------------------------------------
// Verbatim text
// ---------------------------------------------------------------------------

/// `{ raw, span }` from a span that already covers exactly the type text.
fn type_from_span(ctx: &LowerCtx<'_>, span: Span) -> aim::TypeAnnotation {
    aim::TypeAnnotation {
        raw: ctx.text(span).to_string(),
        span,
    }
}

fn identifier(id: &ox::IdentifierReference<'_>) -> aim::Identifier {
    aim::Identifier {
        name: id.name.to_string(),
        span: id.span,
    }
}

// ---------------------------------------------------------------------------
// Literals and lists
// ---------------------------------------------------------------------------

fn lower_template_literal(ctx: &LowerCtx<'_>, n: &ox::TemplateLiteral<'_>) -> aim::TemplateLiteral {
    aim::TemplateLiteral {
        // `quasis` are the raw parts (`\n` stays two characters), matching what printing
        // needs; `TemplateLiteral::quasis` holds `expressions.len() + 1` entries, as in oxc.
        quasis: n.quasis.iter().map(|q| q.value.raw.to_string()).collect(),
        expressions: n
            .expressions
            .iter()
            .map(|expression| lower_expression(ctx, expression))
            .collect(),
        span: n.span,
    }
}

fn lower_array_expression(ctx: &LowerCtx<'_>, n: &ox::ArrayExpression<'_>) -> aim::ArrayExpression {
    aim::ArrayExpression {
        elements: n
            .elements
            .iter()
            .map(|element| match element {
                ox::ArrayExpressionElement::SpreadElement(spread) => {
                    aim::ArrayElement::Spread(lower_spread_element(ctx, spread))
                }
                // A hole: `[1, , 2]`.
                ox::ArrayExpressionElement::Elision(elision) => {
                    aim::ArrayElement::Elision(elision.span)
                }
                other => aim::ArrayElement::Expression(lower_expression(
                    ctx,
                    other
                        .as_expression()
                        .expect("every remaining array element is an expression"),
                )),
            })
            .collect(),
        span: n.span,
    }
}

fn lower_object_expression(ctx: &LowerCtx<'_>, n: &ox::ObjectExpression<'_>) -> aim::ObjectExpression {
    aim::ObjectExpression {
        properties: n
            .properties
            .iter()
            .map(|property| match property {
                ox::ObjectPropertyKind::ObjectProperty(property) => aim::ObjectProperty {
                    kind: match property.kind {
                        ox::PropertyKind::Init => aim::PropertyKind::Init,
                        ox::PropertyKind::Get => aim::PropertyKind::Get,
                        ox::PropertyKind::Set => aim::PropertyKind::Set,
                    },
                    // The key keeps its source spelling either way: a computed key is an
                    // expression, and a plain key keeps its quotes (`{ "id": 1 }`) so the
                    // backend can print the same property back.
                    key: Some(ctx.text(property.key.span()).to_string()),
                    computed: property.computed,
                    value: Some(lower_expression(ctx, &property.value)),
                    // `{ f() {} }` (a method) and `{ f: function () {} }` (a property
                    // holding a function) mean the same thing and print differently.
                    method: property.kind == ox::PropertyKind::Init
                        && matches!(&property.value, ox::Expression::FunctionExpression(_)),
                    span: property.span,
                },
                ox::ObjectPropertyKind::SpreadProperty(spread) => aim::ObjectProperty {
                    kind: aim::PropertyKind::Spread,
                    key: None,
                    computed: false,
                    // The spread target is the one thing a `{...o}` property carries; it goes
                    // in `value` because `key` is a name slot.
                    value: Some(lower_expression(ctx, &spread.argument)),
                    method: false,
                    span: spread.span,
                },
            })
            .collect(),
        span: n.span,
    }
}

fn lower_call(ctx: &LowerCtx<'_>, n: &ox::CallExpression<'_>) -> aim::CallExpression {
    aim::CallExpression {
        callee: Box::new(lower_expression(ctx, &n.callee)),
        arguments: lower_arguments(ctx, &n.arguments),
        type_arguments: lower_type_arguments(ctx, n.type_arguments.as_deref()),
        optional: n.optional,
        span: n.span,
    }
}

fn lower_arguments(ctx: &LowerCtx<'_>, arguments: &[ox::Argument<'_>]) -> Vec<aim::Argument> {
    arguments
        .iter()
        .map(|argument| match argument {
            ox::Argument::SpreadElement(spread) => {
                aim::Argument::Spread(lower_spread_element(ctx, spread))
            }
            other => aim::Argument::Expression(lower_expression(
                ctx,
                other
                    .as_expression()
                    .expect("every remaining argument is an expression"),
            )),
        })
        .collect()
}

/// `aim::NewExpression` still holds plain expressions: `new Foo(...a)` has no AIM slot for a
/// spread argument, so that shape panics rather than dropping the operator.
fn lower_new_arguments(
    ctx: &LowerCtx<'_>,
    arguments: &[ox::Argument<'_>],
) -> Vec<aim::Expression> {
    arguments
        .iter()
        .map(|argument| match argument.as_expression() {
            Some(expression) => lower_expression(ctx, expression),
            None => todo!("aim::NewExpression has no spread argument slot"),
        })
        .collect()
}

/// `...argument` in an array literal, an object literal or a call.
fn lower_spread_element(ctx: &LowerCtx<'_>, spread: &ox::SpreadElement<'_>) -> aim::SpreadElement {
    aim::SpreadElement {
        argument: Box::new(lower_expression(ctx, &spread.argument)),
        span: spread.span,
    }
}

fn lower_type_arguments(
    ctx: &LowerCtx<'_>,
    arguments: Option<&ox::TSTypeParameterInstantiation<'_>>,
) -> Vec<aim::TypeAnnotation> {
    match arguments {
        None => Vec::new(),
        Some(arguments) => arguments
            .params
            .iter()
            .map(|param| type_from_span(ctx, param.span()))
            .collect(),
    }
}

// ---------------------------------------------------------------------------
// Member access
// ---------------------------------------------------------------------------

fn lower_computed_member(
    ctx: &LowerCtx<'_>,
    n: &ox::ComputedMemberExpression<'_>,
) -> aim::ComputedMemberExpression {
    aim::ComputedMemberExpression {
        object: Box::new(lower_expression(ctx, &n.object)),
        expression: Box::new(lower_expression(ctx, &n.expression)),
        optional: n.optional,
        span: n.span,
    }
}

fn lower_static_member(
    ctx: &LowerCtx<'_>,
    n: &ox::StaticMemberExpression<'_>,
) -> aim::StaticMemberExpression {
    aim::StaticMemberExpression {
        object: Box::new(lower_expression(ctx, &n.object)),
        property: n.property.name.to_string(),
        optional: n.optional,
        span: n.span,
    }
}

fn lower_private_field(
    ctx: &LowerCtx<'_>,
    n: &ox::PrivateFieldExpression<'_>,
) -> aim::PrivateFieldExpression {
    aim::PrivateFieldExpression {
        object: Box::new(lower_expression(ctx, &n.object)),
        private_name: n.field.name.to_string(),
        optional: n.optional,
        span: n.span,
    }
}

fn lower_chain_element(ctx: &LowerCtx<'_>, element: &ox::ChainElement<'_>) -> aim::Expression {
    match element {
        ox::ChainElement::CallExpression(n) => aim::Expression::Call(lower_call(ctx, n)),
        ox::ChainElement::TSNonNullExpression(n) => {
            aim::Expression::TsNonNull(lower_ts_non_null_expression(ctx, n))
        }
        ox::ChainElement::ComputedMemberExpression(n) => {
            aim::Expression::ComputedMember(lower_computed_member(ctx, n))
        }
        ox::ChainElement::StaticMemberExpression(n) => {
            aim::Expression::StaticMember(lower_static_member(ctx, n))
        }
        ox::ChainElement::PrivateFieldExpression(n) => {
            aim::Expression::PrivateField(lower_private_field(ctx, n))
        }
    }
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

fn lower_function_expression(ctx: &LowerCtx<'_>, n: &ox::Function<'_>) -> aim::FunctionExpression {
    let Some(body) = n.body.as_ref() else {
        todo!("aim::FunctionExpression always has a block body")
    };
    aim::FunctionExpression {
        name: n.id.as_ref().map(|id| id.name.to_string()),
        params: lower_parameters(ctx, &n.params),
        return_type: n
            .return_type
            .as_ref()
            .map(|annotation| lower_type_annotation(ctx, annotation)),
        body: lower_function_body(ctx, body),
        is_async: n.r#async,
        is_generator: n.generator,
        span: n.span,
    }
}

fn lower_arrow(ctx: &LowerCtx<'_>, n: &ox::ArrowFunctionExpression<'_>) -> aim::ArrowFunctionExpression {
    let body = if n.expression {
        // `() => expr` keeps its expression as the single statement of the body.
        match n.body.statements.first() {
            Some(ox::Statement::ExpressionStatement(statement)) => {
                aim::ArrowBody::Expression(Box::new(lower_expression(ctx, &statement.expression)))
            }
            _ => todo!("an expression-bodied arrow holds exactly one expression statement"),
        }
    } else {
        aim::ArrowBody::Block(lower_function_body(ctx, &n.body))
    };
    aim::ArrowFunctionExpression {
        type_parameters: lower_type_parameters(ctx, n.type_parameters.as_deref()),
        params: lower_parameters(ctx, &n.params),
        return_type: n
            .return_type
            .as_ref()
            .map(|annotation| lower_type_annotation(ctx, annotation)),
        body,
        is_async: n.r#async,
        span: n.span,
    }
}

/// A function body as `aim::Block`.
///
/// 只转发到 `statement::lower_function_body`：指令序言怎么收（`Directive.directive`，引号内的
/// 原样文本）只由那一处决定。
fn lower_function_body(ctx: &LowerCtx<'_>, body: &ox::FunctionBody<'_>) -> aim::Block {
    super::statement::lower_function_body(ctx, body)
}

/// `items` plus `rest`: oxc keeps `...args` outside the parameter list.
///
/// `declaration::lower_parameters` is private to that module, so the list is assembled here
/// from `declaration::lower_parameter` and one extra rest parameter.
fn lower_parameters(ctx: &LowerCtx<'_>, parameters: &ox::FormalParameters<'_>) -> Vec<aim::Parameter> {
    let mut lowered: Vec<aim::Parameter> = parameters
        .items
        .iter()
        .map(|parameter| lower_parameter(ctx, parameter))
        .collect();
    if let Some(rest) = parameters.rest.as_ref() {
        lowered.push(lower_rest_parameter(ctx, &rest.argument, rest.span));
    }
    lowered
}

fn lower_rest_parameter(
    ctx: &LowerCtx<'_>,
    pattern: &ox::BindingPattern<'_>,
    span: Span,
) -> aim::Parameter {
    let (binding, default) = match &pattern.kind {
        ox::BindingPatternKind::AssignmentPattern(assignment) => (
            &assignment.left,
            Some(lower_expression(ctx, &assignment.right)),
        ),
        _ => (pattern, None),
    };
    aim::Parameter {
        binding: lower_binding_pattern(ctx, binding),
        type_annotation: binding
            .type_annotation
            .as_ref()
            .map(|annotation| lower_type_annotation(ctx, annotation)),
        default,
        rest: true,
        // oxc keeps the `?` of `x?: T` on the binding pattern (`js.rs:1543`), not on
        // `FormalParameter`; on a rest parameter it is never set.
        optional: binding.optional,
        // `...rest` cannot be a constructor parameter property.
        accessibility: None,
        readonly: false,
        is_override: false,
        span,
    }
}

// ---------------------------------------------------------------------------
// Assignment targets
// ---------------------------------------------------------------------------

fn lower_assignment_target(
    ctx: &LowerCtx<'_>,
    target: &ox::AssignmentTarget<'_>,
) -> aim::AssignmentTarget {
    use ox::AssignmentTarget as T;

    match target {
        T::AssignmentTargetIdentifier(id) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::Identifier(identifier(id)),
        )),
        T::TSAsExpression(n) => {
            aim::AssignmentTarget::Expression(Box::new(aim::Expression::TsAs(lower_ts_as(ctx, n))))
        }
        T::TSSatisfiesExpression(n) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::TsSatisfies(lower_ts_satisfies(ctx, n)),
        )),
        T::TSNonNullExpression(n) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::TsNonNull(lower_ts_non_null_expression(ctx, n)),
        )),
        T::TSTypeAssertion(n) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::TsTypeAssertion(lower_ts_type_assertion(ctx, n)),
        )),
        T::ComputedMemberExpression(n) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::ComputedMember(lower_computed_member(ctx, n)),
        )),
        T::StaticMemberExpression(n) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::StaticMember(lower_static_member(ctx, n)),
        )),
        T::PrivateFieldExpression(n) => aim::AssignmentTarget::Expression(Box::new(
            aim::Expression::PrivateField(lower_private_field(ctx, n)),
        )),
        T::ArrayAssignmentTarget(pattern) => aim::AssignmentTarget::Pattern(
            aim::BindingPattern::Array(lower_array_assignment_target(ctx, pattern)),
        ),
        T::ObjectAssignmentTarget(pattern) => aim::AssignmentTarget::Pattern(
            aim::BindingPattern::Object(lower_object_assignment_target(ctx, pattern)),
        ),
    }
}

fn lower_simple_assignment_target(
    ctx: &LowerCtx<'_>,
    target: &ox::SimpleAssignmentTarget<'_>,
) -> Box<aim::Expression> {
    use ox::SimpleAssignmentTarget as T;

    match target {
        T::AssignmentTargetIdentifier(id) => {
            Box::new(aim::Expression::Identifier(identifier(id)))
        }
        T::TSAsExpression(n) => Box::new(aim::Expression::TsAs(lower_ts_as(ctx, n))),
        T::TSSatisfiesExpression(n) => {
            Box::new(aim::Expression::TsSatisfies(lower_ts_satisfies(ctx, n)))
        }
        T::TSNonNullExpression(n) => {
            Box::new(aim::Expression::TsNonNull(lower_ts_non_null_expression(ctx, n)))
        }
        T::TSTypeAssertion(n) => {
            Box::new(aim::Expression::TsTypeAssertion(lower_ts_type_assertion(ctx, n)))
        }
        T::ComputedMemberExpression(n) => Box::new(aim::Expression::ComputedMember(
            lower_computed_member(ctx, n),
        )),
        T::StaticMemberExpression(n) => {
            Box::new(aim::Expression::StaticMember(lower_static_member(ctx, n)))
        }
        T::PrivateFieldExpression(n) => {
            Box::new(aim::Expression::PrivateField(lower_private_field(ctx, n)))
        }
    }
}

fn lower_array_assignment_target(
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
        span: pattern.span,
    }
}

fn lower_object_assignment_target(
    ctx: &LowerCtx<'_>,
    pattern: &ox::ObjectAssignmentTarget<'_>,
) -> aim::ObjectBinding {
    aim::ObjectBinding {
        properties: pattern
            .properties
            .iter()
            .map(|property| match property {
                // `({ a } = obj)`: AIM's `(String, Identifier)` pair is exactly this shape,
                // the key and the binding being the same name.
                ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(shorthand) => {
                    let name = shorthand.binding.name.to_string();
                    let binding = match shorthand.init.as_ref() {
                        None => aim::BindingPattern::Identifier(name.clone()),
                        // `({ a = 1 } = obj)`: the default wraps the shorthand binding.
                        Some(init) => aim::BindingPattern::Assignment(aim::BindingAssignment {
                            left: Box::new(aim::BindingPattern::Identifier(name.clone())),
                            right: Box::new(lower_expression(ctx, init)),
                            span: shorthand.span,
                        }),
                    };
                    (name, binding)
                }
                ox::AssignmentTargetProperty::AssignmentTargetPropertyProperty(property) => {
                    if property.computed {
                        todo!("a computed assignment-target key has no node in aim::ObjectBinding")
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
        span: pattern.span,
    }
}

fn lower_target_maybe_default(
    ctx: &LowerCtx<'_>,
    target: &ox::AssignmentTargetMaybeDefault<'_>,
) -> aim::BindingPattern {
    use ox::AssignmentTargetMaybeDefault as T;

    match target {
        T::AssignmentTargetIdentifier(id) => aim::BindingPattern::Identifier(id.name.to_string()),
        T::ArrayAssignmentTarget(pattern) => {
            aim::BindingPattern::Array(lower_array_assignment_target(ctx, pattern))
        }
        T::ObjectAssignmentTarget(pattern) => {
            aim::BindingPattern::Object(lower_object_assignment_target(ctx, pattern))
        }
        T::TSAsExpression(_)
        | T::TSSatisfiesExpression(_)
        | T::TSNonNullExpression(_)
        | T::TSTypeAssertion(_) => {
            todo!("a TS wrapper as a destructuring binding has no aim::BindingPattern form")
        }
        // `[a.b] = xs` / `({ x: o.y } = source)`: a member target, which AIM keeps as the
        // expression it is.
        T::ComputedMemberExpression(n) => aim::BindingPattern::Member(Box::new(
            aim::Expression::ComputedMember(lower_computed_member(ctx, n)),
        )),
        T::StaticMemberExpression(n) => {
            aim::BindingPattern::Member(Box::new(aim::Expression::StaticMember(lower_static_member(
                ctx, n,
            ))))
        }
        T::PrivateFieldExpression(n) => aim::BindingPattern::Member(Box::new(
            aim::Expression::PrivateField(lower_private_field(ctx, n)),
        )),
        // `[a = 1] = xs`: the default wraps the binding.
        T::AssignmentTargetWithDefault(with_default) => {
            aim::BindingPattern::Assignment(aim::BindingAssignment {
                left: Box::new(lower_assignment_target_to_binding(ctx, &with_default.binding)),
                right: Box::new(lower_expression(ctx, &with_default.init)),
                span: with_default.span,
            })
        }
    }
}

/// A destructuring target as the binding it has to be: only a binding can sit on the left of
/// a default (`[a.b = 1] = xs` is not a shape AIM can hold).
fn lower_assignment_target_to_binding(
    ctx: &LowerCtx<'_>,
    target: &ox::AssignmentTarget<'_>,
) -> aim::BindingPattern {
    use ox::AssignmentTarget as T;

    match target {
        T::AssignmentTargetIdentifier(id) => aim::BindingPattern::Identifier(id.name.to_string()),
        T::ArrayAssignmentTarget(pattern) => {
            aim::BindingPattern::Array(lower_array_assignment_target(ctx, pattern))
        }
        T::ObjectAssignmentTarget(pattern) => {
            aim::BindingPattern::Object(lower_object_assignment_target(ctx, pattern))
        }
        T::ComputedMemberExpression(n) => aim::BindingPattern::Member(Box::new(
            aim::Expression::ComputedMember(lower_computed_member(ctx, n)),
        )),
        T::StaticMemberExpression(n) => {
            aim::BindingPattern::Member(Box::new(aim::Expression::StaticMember(lower_static_member(
                ctx, n,
            ))))
        }
        T::PrivateFieldExpression(n) => aim::BindingPattern::Member(Box::new(
            aim::Expression::PrivateField(lower_private_field(ctx, n)),
        )),
        T::TSAsExpression(_)
        | T::TSSatisfiesExpression(_)
        | T::TSNonNullExpression(_)
        | T::TSTypeAssertion(_) => {
            todo!("a TS wrapper as a destructuring binding has no aim::BindingPattern form")
        }
    }
}

fn assignment_rest_name(target: &ox::AssignmentTarget<'_>) -> String {
    match target {
        ox::AssignmentTarget::AssignmentTargetIdentifier(id) => id.name.to_string(),
        _ => todo!("aim::ObjectBinding/ArrayBinding keep `rest` as a bare name"),
    }
}

// ---------------------------------------------------------------------------
// TypeScript wrappers
// ---------------------------------------------------------------------------

fn lower_ts_as(ctx: &LowerCtx<'_>, n: &ox::TSAsExpression<'_>) -> aim::TsAsExpression {
    aim::TsAsExpression {
        expression: Box::new(lower_expression(ctx, &n.expression)),
        type_annotation: type_from_span(ctx, n.type_annotation.span()),
        span: n.span,
    }
}

fn lower_ts_satisfies(
    ctx: &LowerCtx<'_>,
    n: &ox::TSSatisfiesExpression<'_>,
) -> aim::TsSatisfiesExpression {
    aim::TsSatisfiesExpression {
        expression: Box::new(lower_expression(ctx, &n.expression)),
        type_annotation: type_from_span(ctx, n.type_annotation.span()),
        span: n.span,
    }
}

fn lower_ts_type_assertion(
    ctx: &LowerCtx<'_>,
    n: &ox::TSTypeAssertion<'_>,
) -> aim::TsTypeAssertion {
    aim::TsTypeAssertion {
        expression: Box::new(lower_expression(ctx, &n.expression)),
        type_annotation: type_from_span(ctx, n.type_annotation.span()),
        span: n.span,
    }
}

fn lower_ts_non_null_expression(
    ctx: &LowerCtx<'_>,
    n: &ox::TSNonNullExpression<'_>,
) -> aim::TsNonNullExpression {
    aim::TsNonNullExpression {
        expression: Box::new(lower_expression(ctx, &n.expression)),
        span: n.span,
    }
}

// ---------------------------------------------------------------------------
// Classes and decorators
// ---------------------------------------------------------------------------

fn lower_class(ctx: &LowerCtx<'_>, class: &ox::Class<'_>) -> aim::ClassDeclaration {
    aim::ClassDeclaration {
        name: class
            .id
            .as_ref()
            .map(|id| id.name.to_string())
            .unwrap_or_default(),
        type_parameters: lower_type_parameters(ctx, class.type_parameters.as_deref()),
        extends: class
            .super_class
            .as_ref()
            .map(|extends| lower_expression(ctx, extends)),
        implements: class
            .implements
            .iter()
            .map(|implemented| type_from_span(ctx, implemented.span()))
            .collect(),
        members: class
            .body
            .body
            .iter()
            .map(|member| lower_class_element(ctx, member))
            .collect(),
        decorators: lower_decorators(ctx, &class.decorators),
        is_abstract: class.r#abstract,
        is_declare: class.declare,
        // `super_type_arguments` (`extends Base<T>`) has no AIM field.
        span: class.span,
    }
}

/// `<T extends U = V>` — the names plus the constraint and default as verbatim text.
fn lower_type_parameters(
    ctx: &LowerCtx<'_>,
    parameters: Option<&ox::TSTypeParameterDeclaration<'_>>,
) -> Vec<aim::TypeParameter> {
    match parameters {
        None => Vec::new(),
        Some(parameters) => parameters
            .params
            .iter()
            .map(|parameter| aim::TypeParameter {
                name: parameter.name.name.to_string(),
                constraint: parameter
                    .constraint
                    .as_ref()
                    .map(|constraint| type_from_span(ctx, constraint.span())),
                default: parameter
                    .default
                    .as_ref()
                    .map(|default| type_from_span(ctx, default.span())),
                // `in` / `out` / `const` variance modifiers have no AIM field.
                span: parameter.span,
            })
            .collect(),
    }
}

/// `declaration::lower_decorators` is private to that module, so this family assembles its
/// own list; the shape is the same (`@Name` plus arguments).
fn lower_decorators(ctx: &LowerCtx<'_>, decorators: &[ox::Decorator<'_>]) -> Vec<aim::Decorator> {
    decorators
        .iter()
        .map(|decorator| match &decorator.expression {
            ox::Expression::Identifier(id) => aim::Decorator {
                name: id.name.to_string(),
                arguments: Vec::new(),
                is_call: false,
                span: decorator.span,
            },
            ox::Expression::CallExpression(call) => aim::Decorator {
                name: callee_text(ctx, &call.callee),
                is_call: true,
                arguments: call
                    .arguments
                    .iter()
                    .filter_map(|argument| {
                        argument
                            .as_expression()
                            .map(|expression| lower_expression(ctx, expression))
                    })
                    .collect(),
                span: decorator.span,
            },
            // Anything else keeps its source spelling as the name.
            other => aim::Decorator {
                name: ctx.text(other.span()).to_string(),
                arguments: Vec::new(),
                is_call: false,
                span: decorator.span,
            },
        })
        .collect()
}

/// `@Entry` vs `@ns.Dec`: a plain name stays a name, a member access keeps its spelling.
fn callee_text(ctx: &LowerCtx<'_>, callee: &ox::Expression<'_>) -> String {
    match callee {
        ox::Expression::Identifier(id) => id.name.to_string(),
        other => ctx.text(other.span()).to_string(),
    }
}
