//! `aim::Expression` -> oxc `Expression`.
//!
//! # Coverage
//!
//! `aim::Expression` has 42 variants and `print_expression` matches all 42, one arm each.
//! Every one goes back to the oxc node it was lowered from, with three exceptions:
//!
//! * JSX: `aim::JsxElement` / `aim::JsxFragment` keep only `{ raw, span }`. Reconstructing
//!   the tree would need the JSX grammar in this module and ArkTS does not use JSX, so those
//!   two arms `todo!()`. The spelling survives in `raw` for whoever needs it later.
//! * Type text: an `aim::TypeAnnotation` is verbatim text, so it is parsed back into a
//!   `TSType` in the same arena (`oxc_parser` is already a dependency; `backend/declaration`
//!   does the same). An empty or unparseable `raw` becomes `any`.
//! * `FunctionBody::directives` go through `statement::print_function_body`: `aim::Block`
//!   owns the slot, and this module only forwards.
//!
//! Where AIM has no field for something oxc does (`{ x() {} }`'s `method` flag, a method's
//! `async`, an object property's `shorthand` flag) the printed node takes the value that keeps
//! the meaning identical for every shape AIM can actually hold — `oxc_codegen` prints `{ x }`
//! for `{ x: x }` on its own, and `{ x: function () {} }` names the function `x` too.
//!
//! An object literal's `{...o}` spread keeps its target in `value`: `key` is a name slot, so
//! `value` is the only field that can carry the expression.

use crate::aim::backend::declaration::print_class_element;
use crate::aim::node as aim;
use oxc_allocator::{Allocator, Box as ArenaBox, Vec as ArenaVec};
use oxc_ast::ast as ox;
use oxc_parser::Parser;
use oxc_span::{Atom, SourceType, Span};
use oxc_syntax::number::{BigintBase, NumberBase};
use oxc_syntax::operator::{
    AssignmentOperator, BinaryOperator, LogicalOperator, UnaryOperator, UpdateOperator,
};
use std::cell::Cell;

/// `aim::Expression` -> oxc `Expression`, one arm per AIM variant (42).
pub(crate) fn print_expression<'a>(
    alloc: &'a Allocator,
    expr: &aim::Expression,
) -> ox::Expression<'a> {
    use aim::Expression as E;

    match expr {
        E::Boolean(n) => ox::Expression::BooleanLiteral(boxed(
            alloc,
            ox::BooleanLiteral {
                span: n.span,
                value: n.value,
            },
        )),
        E::Null(n) => ox::Expression::NullLiteral(boxed(
            alloc,
            ox::NullLiteral { span: n.span },
        )),
        E::Numeric(n) => {
            let (value, base) = parse_numeric(&n.raw);
            ox::Expression::NumericLiteral(boxed(
                alloc,
                ox::NumericLiteral {
                    span: n.span,
                    value,
                    // In a TypeScript file `oxc_codegen` prints `raw_str()`, i.e. the source
                    // spelling; `value` is the fallback for a literal without `raw`.
                    raw: Some(atom(alloc, &n.raw)),
                    base,
                },
            ))
        }
        E::BigInt(n) => ox::Expression::BigIntLiteral(boxed(
            alloc,
            ox::BigIntLiteral {
                span: n.span,
                // `oxc_codegen` prints `value` and appends `n`, ignoring `raw`, so the
                // base-10 spelling is the field that carries the number.
                value: atom(alloc, &bigint_decimal(&n.raw)),
                raw: Some(atom(alloc, &n.raw)),
                base: bigint_base(&n.raw),
            },
        )),
        E::RegExp(n) => {
            let (pattern, flags) = split_regexp(&n.raw);
            ox::Expression::RegExpLiteral(boxed(
                alloc,
                ox::RegExpLiteral {
                    span: n.span,
                    regex: ox::RegExp {
                        pattern: ox::RegExpPattern {
                            text: atom(alloc, pattern),
                            pattern: None,
                        },
                        flags,
                    },
                    raw: Some(atom(alloc, &n.raw)),
                },
            ))
        }
        E::String(n) => ox::Expression::StringLiteral(boxed(
            alloc,
            ox::StringLiteral {
                span: n.span,
                // `n.value` is the unescaped value; `oxc_codegen` re-escapes it.
                value: atom(alloc, &n.value),
                raw: None,
                lone_surrogates: false,
            },
        )),
        E::Template(n) => ox::Expression::TemplateLiteral(boxed(alloc, print_template_literal(alloc, n))),
        E::Identifier(n) => ox::Expression::Identifier(boxed(alloc, identifier(alloc, &n.name, n.span))),
        E::MetaProperty(n) => {
            let (meta, property) = n.raw.split_once('.').unwrap_or((&n.raw, ""));
            ox::Expression::MetaProperty(boxed(
                alloc,
                ox::MetaProperty {
                    span: n.span,
                    meta: identifier_name(alloc, meta, n.span),
                    property: identifier_name(alloc, property, n.span),
                },
            ))
        }
        E::Super(n) => ox::Expression::Super(boxed(alloc, ox::Super { span: n.span })),
        E::Array(n) => ox::Expression::ArrayExpression(boxed(alloc, print_array_expression(alloc, n))),
        E::Arrow(n) => ox::Expression::ArrowFunctionExpression(print_arrow(alloc, n)),
        E::Assignment(n) => ox::Expression::AssignmentExpression(boxed(
            alloc,
            ox::AssignmentExpression {
                span: n.span,
                operator: assignment_operator(&n.operator),
                left: print_assignment_target(alloc, &n.left, n.span),
                right: print_expression(alloc, &n.right),
            },
        )),
        E::Await(n) => ox::Expression::AwaitExpression(boxed(
            alloc,
            ox::AwaitExpression {
                span: n.span,
                argument: print_expression(alloc, &n.argument),
            },
        )),
        E::Binary(n) => ox::Expression::BinaryExpression(boxed(
            alloc,
            ox::BinaryExpression {
                span: n.span,
                left: print_expression(alloc, &n.left),
                operator: binary_operator(&n.operator),
                right: print_expression(alloc, &n.right),
            },
        )),
        E::Call(n) => ox::Expression::CallExpression(boxed(alloc, print_call(alloc, n))),
        E::Chain(n) => ox::Expression::ChainExpression(boxed(
            alloc,
            ox::ChainExpression {
                span: n.span,
                expression: print_chain_element(alloc, &n.expression),
            },
        )),
        E::Class(n) => ox::Expression::ClassExpression(print_class(
            alloc,
            &n.class,
            ox::ClassType::ClassExpression,
        )),
        E::Conditional(n) => ox::Expression::ConditionalExpression(boxed(
            alloc,
            ox::ConditionalExpression {
                span: n.span,
                test: print_expression(alloc, &n.test),
                consequent: print_expression(alloc, &n.consequent),
                alternate: print_expression(alloc, &n.alternate),
            },
        )),
        E::Function(n) => ox::Expression::FunctionExpression(print_function_expression(alloc, n)),
        E::Import(n) => ox::Expression::ImportExpression(boxed(
            alloc,
            ox::ImportExpression {
                span: n.span,
                source: print_expression(alloc, &n.source),
                options: n
                    .options
                    .as_ref()
                    .map(|options| print_expression(alloc, options)),
                phase: None,
            },
        )),
        E::Logical(n) => ox::Expression::LogicalExpression(boxed(
            alloc,
            ox::LogicalExpression {
                span: n.span,
                left: print_expression(alloc, &n.left),
                operator: logical_operator(&n.operator),
                right: print_expression(alloc, &n.right),
            },
        )),
        E::New(n) => ox::Expression::NewExpression(boxed(
            alloc,
            ox::NewExpression {
                span: n.span,
                // `oxc_codegen` prints a `NewExpression` as `new <callee>(<arguments>)` and
                // never touches `type_arguments` (`oxc_codegen-0.75.1/src/gen.rs:2152`), so
                // `new Map<string, string>([])` would come back as `new Map([])`. Carrying the
                // arguments on the callee as a `TSInstantiationExpression` puts them in the
                // text instead: it prints as `<callee><arguments>`, which is exactly the
                // spelling `new X<T>(…)` needs.
                callee: match print_type_arguments(alloc, &n.type_arguments, n.span) {
                    Some(type_arguments) => {
                        ox::Expression::TSInstantiationExpression(boxed(
                            alloc,
                            ox::TSInstantiationExpression {
                                span: n.span,
                                expression: print_expression(alloc, &n.callee),
                                type_arguments,
                            },
                        ))
                    }
                    None => print_expression(alloc, &n.callee),
                },
                type_arguments: None,
                // `aim::NewExpression` still holds plain expressions: `new Foo(...a)` has
                // no AIM slot for a spread argument.
                arguments: {
                    let mut arguments = ArenaVec::new_in(alloc);
                    for argument in &n.arguments {
                        arguments.push(ox::Argument::from(print_expression(alloc, argument)));
                    }
                    arguments
                },
                pure: false,
            },
        )),
        E::Object(n) => ox::Expression::ObjectExpression(boxed(alloc, print_object_expression(alloc, n))),
        E::Parenthesized(n) => ox::Expression::ParenthesizedExpression(boxed(
            alloc,
            ox::ParenthesizedExpression {
                span: n.span,
                expression: print_expression(alloc, &n.expression),
            },
        )),
        E::Sequence(n) => {
            let mut expressions = ArenaVec::new_in(alloc);
            for expression in &n.expressions {
                expressions.push(print_expression(alloc, expression));
            }
            ox::Expression::SequenceExpression(boxed(
                alloc,
                ox::SequenceExpression {
                    span: n.span,
                    expressions,
                },
            ))
        }
        E::TaggedTemplate(n) => ox::Expression::TaggedTemplateExpression(boxed(
            alloc,
            ox::TaggedTemplateExpression {
                span: n.span,
                tag: print_expression(alloc, &n.tag),
                type_arguments: None,
                quasi: print_template_literal(alloc, &n.quasi),
            },
        )),
        E::This(n) => ox::Expression::ThisExpression(boxed(alloc, ox::ThisExpression { span: n.span })),
        E::Unary(n) => ox::Expression::UnaryExpression(boxed(
            alloc,
            ox::UnaryExpression {
                span: n.span,
                operator: unary_operator(&n.operator),
                argument: print_expression(alloc, &n.argument),
            },
        )),
        E::Update(n) => ox::Expression::UpdateExpression(boxed(
            alloc,
            ox::UpdateExpression {
                span: n.span,
                operator: update_operator(&n.operator),
                prefix: n.prefix,
                argument: print_simple_assignment_target(alloc, &n.argument),
            },
        )),
        E::Yield(n) => ox::Expression::YieldExpression(boxed(
            alloc,
            ox::YieldExpression {
                span: n.span,
                delegate: n.delegate,
                argument: n
                    .argument
                    .as_ref()
                    .map(|argument| print_expression(alloc, argument)),
            },
        )),
        E::PrivateIn(n) => ox::Expression::PrivateInExpression(boxed(
            alloc,
            ox::PrivateInExpression {
                span: n.span,
                left: ox::PrivateIdentifier {
                    span: n.span,
                    name: atom(alloc, &n.private_name),
                },
                right: print_expression(alloc, &n.right),
            },
        )),
        // See the module docs: the spelling is in `raw`, the tree is not.
        E::JsxElement(_) => todo!("`aim::JsxElement` keeps only `raw`; rebuilding the JSX tree needs the JSX grammar"),
        E::JsxFragment(_) => todo!("`aim::JsxFragment` keeps only `raw`; rebuilding the JSX tree needs the JSX grammar"),
        E::TsAs(n) => ox::Expression::TSAsExpression(boxed(alloc, print_ts_as(alloc, n))),
        E::TsSatisfies(n) => ox::Expression::TSSatisfiesExpression(boxed(
            alloc,
            print_ts_satisfies(alloc, n),
        )),
        E::TsTypeAssertion(n) => ox::Expression::TSTypeAssertion(boxed(
            alloc,
            print_ts_type_assertion(alloc, n),
        )),
        E::TsNonNull(n) => ox::Expression::TSNonNullExpression(boxed(
            alloc,
            print_ts_non_null(alloc, n),
        )),
        E::TsInstantiation(n) => ox::Expression::TSInstantiationExpression(boxed(
            alloc,
            ox::TSInstantiationExpression {
                span: n.span,
                expression: print_expression(alloc, &n.expression),
                type_arguments: print_type_arguments(alloc, &n.type_arguments, n.span)
                    .unwrap_or_else(|| {
                        boxed(
                            alloc,
                            ox::TSTypeParameterInstantiation {
                                span: n.span,
                                params: ArenaVec::new_in(alloc),
                            },
                        )
                    }),
            },
        )),
        E::ComputedMember(n) => {
            ox::Expression::ComputedMemberExpression(boxed(alloc, print_computed_member(alloc, n)))
        }
        E::StaticMember(n) => {
            ox::Expression::StaticMemberExpression(boxed(alloc, print_static_member(alloc, n)))
        }
        E::PrivateField(n) => {
            ox::Expression::PrivateFieldExpression(boxed(alloc, print_private_field(alloc, n)))
        }
    }
}

// ---------------------------------------------------------------------------
// Small constructors
// ---------------------------------------------------------------------------

fn boxed<'a, T>(alloc: &'a Allocator, value: T) -> ArenaBox<'a, T> {
    ArenaBox::new_in(value, alloc)
}

fn atom<'a>(alloc: &'a Allocator, value: &str) -> Atom<'a> {
    Atom::from(alloc.alloc_str(value))
}

fn identifier<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::IdentifierReference<'a> {
    ox::IdentifierReference {
        span,
        name: atom(alloc, name),
        reference_id: Cell::new(None),
    }
}

fn identifier_name<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::IdentifierName<'a> {
    ox::IdentifierName {
        span,
        name: atom(alloc, name),
    }
}

fn is_identifier_name(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_alphabetic() || first == '_' || first == '$' => {
            characters.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        }
        _ => false,
    }
}

/// A key AIM stores as text: a bare name stays a name (so `{ a }` keeps its shorthand), and
/// anything else — `"id"`, `'a-b'`, `4e4` — is re-parsed into the expression it was, which
/// gets the quoting and escaping right instead of nesting a second pair of quotes.
fn property_key<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::PropertyKey<'a> {
    if let Some(private) = name.strip_prefix('#') {
        // `x` of `#x`: AIM keeps the `#` in the key, so it comes back as a private name.
        return ox::PropertyKey::PrivateIdentifier(boxed(
            alloc,
            ox::PrivateIdentifier {
                span,
                name: atom(alloc, private),
            },
        ));
    }
    if is_identifier_name(name) {
        return ox::PropertyKey::StaticIdentifier(boxed(alloc, identifier_name(alloc, name, span)));
    }
    match parse_expression(alloc, name) {
        Some(expression) => ox::PropertyKey::from(expression),
        None => todo!("key `{name}` does not parse back into an expression"),
    }
}

// ---------------------------------------------------------------------------
// Literals
// ---------------------------------------------------------------------------

fn print_template_literal<'a>(
    alloc: &'a Allocator,
    literal: &aim::TemplateLiteral,
) -> ox::TemplateLiteral<'a> {
    let mut quasis = ArenaVec::new_in(alloc);
    let count = literal.quasis.len();
    for (index, quasi) in literal.quasis.iter().enumerate() {
        quasis.push(ox::TemplateElement {
            // AIM keeps only the literal's own span; the per-quasi spans are gone.
            span: literal.span,
            value: ox::TemplateElementValue {
                raw: atom(alloc, quasi),
                // `oxc_codegen` prints `raw`; `cooked` would need the unescaped form, which
                // is not what `aim::TemplateLiteral::quasis` holds.
                cooked: None,
            },
            tail: index + 1 == count,
            lone_surrogates: false,
        });
    }
    let mut expressions = ArenaVec::new_in(alloc);
    for expression in &literal.expressions {
        expressions.push(print_expression(alloc, expression));
    }
    ox::TemplateLiteral {
        span: literal.span,
        quasis,
        expressions,
    }
}

fn print_array_expression<'a>(
    alloc: &'a Allocator,
    array: &aim::ArrayExpression,
) -> ox::ArrayExpression<'a> {
    let mut elements = ArenaVec::new_in(alloc);
    for element in &array.elements {
        elements.push(match element {
            aim::ArrayElement::Expression(expression) => {
                ox::ArrayExpressionElement::from(print_expression(alloc, expression))
            }
            aim::ArrayElement::Spread(spread) => ox::ArrayExpressionElement::SpreadElement(boxed(
                alloc,
                print_spread_element(alloc, spread),
            )),
            // A hole: `[1, , 2]`.
            aim::ArrayElement::Elision(span) => {
                ox::ArrayExpressionElement::Elision(ox::Elision { span: *span })
            }
        });
    }
    ox::ArrayExpression {
        span: array.span,
        elements,
    }
}

/// An object property's key: a bare name, or the source spelling of a computed key re-parsed
/// into an expression (`{[k]: v}`).
fn print_object_key<'a>(alloc: &'a Allocator, property: &aim::ObjectProperty) -> ox::PropertyKey<'a> {
    let Some(key) = property.key.as_ref() else {
        todo!("an object property other than `{{...o}}` has a key")
    };
    // Both a computed key and a quoted key are spelled text, so both re-parse; only a plain
    // name takes the `StaticIdentifier` path (which is what `oxc_codegen` needs to print the
    // `{ a }` shorthand).
    if property.computed || !is_identifier_name(key) {
        match parse_expression(alloc, key) {
            Some(expression) => ox::PropertyKey::from(expression),
            None => todo!("key `{key}` does not parse back into an expression"),
        }
    } else {
        property_key(alloc, key, property.span)
    }
}

fn print_object_expression<'a>(
    alloc: &'a Allocator,
    object: &aim::ObjectExpression,
) -> ox::ObjectExpression<'a> {
    let mut properties = ArenaVec::new_in(alloc);
    for property in &object.properties {
        if matches!(property.kind, aim::PropertyKind::Spread) {
            // `{...o}`: AIM keeps the spread target in `value` (`key` is a name slot).
            let Some(value) = property.value.as_ref() else {
                todo!("`{{...o}}` needs its target in `value`; this property has none")
            };
            properties.push(ox::ObjectPropertyKind::SpreadProperty(boxed(
                alloc,
                ox::SpreadElement {
                    span: property.span,
                    argument: print_expression(alloc, value),
                },
            )));
            continue;
        }
        let kind = match property.kind {
            aim::PropertyKind::Init => ox::PropertyKind::Init,
            aim::PropertyKind::Get => ox::PropertyKind::Get,
            aim::PropertyKind::Set => ox::PropertyKind::Set,
            // Handled above.
            aim::PropertyKind::Spread => unreachable!(),
        };
        let Some(value) = property.value.as_ref() else {
            todo!("an object property other than `{{...o}}` always has a value")
        };
        properties.push(ox::ObjectPropertyKind::ObjectProperty(boxed(
            alloc,
            ox::ObjectProperty {
                span: property.span,
                kind,
                key: print_object_key(alloc, property),
                value: print_expression(alloc, value),
                // `{ x }` needs no flag: for a key and an identifier of the same name
                // `oxc_codegen` prints the shorthand on its own. `method` is AIM's memory of
                // `{ f() {} }` versus `{ f: function () {} }`, which print differently.
                method: property.method,
                shorthand: false,
                computed: property.computed,
            },
        )));
    }
    ox::ObjectExpression {
        span: object.span,
        properties,
    }
}

// ---------------------------------------------------------------------------
// Calls, members, chains
// ---------------------------------------------------------------------------

fn print_arguments<'a>(
    alloc: &'a Allocator,
    arguments: &[aim::Argument],
) -> ArenaVec<'a, ox::Argument<'a>> {
    let mut printed = ArenaVec::new_in(alloc);
    for argument in arguments {
        printed.push(match argument {
            aim::Argument::Expression(expression) => {
                ox::Argument::from(print_expression(alloc, expression))
            }
            aim::Argument::Spread(spread) => {
                ox::Argument::SpreadElement(boxed(alloc, print_spread_element(alloc, spread)))
            }
        });
    }
    printed
}

/// `...argument` in an array literal, an object literal or a call.
fn print_spread_element<'a>(
    alloc: &'a Allocator,
    spread: &aim::SpreadElement,
) -> ox::SpreadElement<'a> {
    ox::SpreadElement {
        span: spread.span,
        argument: print_expression(alloc, &spread.argument),
    }
}

fn print_call<'a>(alloc: &'a Allocator, call: &aim::CallExpression) -> ox::CallExpression<'a> {
    ox::CallExpression {
        span: call.span,
        callee: print_expression(alloc, &call.callee),
        type_arguments: print_type_arguments(alloc, &call.type_arguments, call.span),
        arguments: print_arguments(alloc, &call.arguments),
        optional: call.optional,
        pure: false,
    }
}

fn print_computed_member<'a>(
    alloc: &'a Allocator,
    member: &aim::ComputedMemberExpression,
) -> ox::ComputedMemberExpression<'a> {
    ox::ComputedMemberExpression {
        span: member.span,
        object: print_expression(alloc, &member.object),
        expression: print_expression(alloc, &member.expression),
        optional: member.optional,
    }
}

fn print_static_member<'a>(
    alloc: &'a Allocator,
    member: &aim::StaticMemberExpression,
) -> ox::StaticMemberExpression<'a> {
    ox::StaticMemberExpression {
        span: member.span,
        object: print_expression(alloc, &member.object),
        property: identifier_name(alloc, &member.property, member.span),
        optional: member.optional,
    }
}

fn print_private_field<'a>(
    alloc: &'a Allocator,
    member: &aim::PrivateFieldExpression,
) -> ox::PrivateFieldExpression<'a> {
    ox::PrivateFieldExpression {
        span: member.span,
        object: print_expression(alloc, &member.object),
        field: ox::PrivateIdentifier {
            span: member.span,
            name: atom(alloc, &member.private_name),
        },
        optional: member.optional,
    }
}

/// The element a `?.` chain wraps: a call, a member access or a `!`.
fn print_chain_element<'a>(alloc: &'a Allocator, expression: &aim::Expression) -> ox::ChainElement<'a> {
    match expression {
        aim::Expression::Call(call) => {
            ox::ChainElement::CallExpression(boxed(alloc, print_call(alloc, call)))
        }
        aim::Expression::TsNonNull(non_null) => {
            ox::ChainElement::TSNonNullExpression(boxed(alloc, print_ts_non_null(alloc, non_null)))
        }
        aim::Expression::ComputedMember(member) => ox::ChainElement::ComputedMemberExpression(
            boxed(alloc, print_computed_member(alloc, member)),
        ),
        aim::Expression::StaticMember(member) => ox::ChainElement::StaticMemberExpression(boxed(
            alloc,
            print_static_member(alloc, member),
        )),
        aim::Expression::PrivateField(member) => ox::ChainElement::PrivateFieldExpression(boxed(
            alloc,
            print_private_field(alloc, member),
        )),
        _ => todo!("a `?.` chain element can only be a call, a member access or a `!`"),
    }
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

/// 只转发到 `statement::print_function_body`：`Block.directives` 往 `FunctionBody.directives`
/// 里落的方式（以及不把指令降成表达式语句、避免走 codegen 的括号兜底）只由那一处决定。
fn print_function_body<'a>(alloc: &'a Allocator, block: &aim::Block) -> ox::FunctionBody<'a> {
    super::statement::print_function_body(alloc, block)
}

fn print_parameters<'a>(
    alloc: &'a Allocator,
    parameters: &[aim::Parameter],
    span: Span,
    kind: ox::FormalParameterKind,
) -> ArenaBox<'a, ox::FormalParameters<'a>> {
    let mut items = ArenaVec::new_in(alloc);
    let mut rest = None;
    for parameter in parameters {
        if parameter.rest {
            // AIM keeps the rest parameter inside the list, flagged; oxc keeps it beside.
            rest = Some(boxed(
                alloc,
                ox::BindingRestElement {
                    span: parameter.span,
                    argument: print_binding_pattern(
                        alloc,
                        &parameter.binding,
                        parameter.type_annotation.as_ref(),
                        parameter.span,
                    ),
                },
            ));
            continue;
        }
        items.push(print_parameter(alloc, parameter));
    }
    boxed(
        alloc,
        ox::FormalParameters {
            span,
            kind,
            items,
            rest,
        },
    )
}

fn print_parameter<'a>(alloc: &'a Allocator, parameter: &aim::Parameter) -> ox::FormalParameter<'a> {
    let binding = print_binding_pattern(
        alloc,
        &parameter.binding,
        parameter.type_annotation.as_ref(),
        parameter.span,
    );
    // A default value is an `AssignmentPattern` wrapping the binding, as oxc parsed it.
    let pattern = match &parameter.default {
        None => binding,
        Some(default) => ox::BindingPattern {
            kind: ox::BindingPatternKind::AssignmentPattern(boxed(
                alloc,
                ox::AssignmentPattern {
                    span: parameter.span,
                    left: binding,
                    right: print_expression(alloc, default),
                },
            )),
            type_annotation: None,
            optional: false,
        },
    };
    ox::FormalParameter {
        span: parameter.span,
        decorators: ArenaVec::new_in(alloc),
        pattern,
        accessibility: None,
        readonly: false,
        r#override: false,
    }
}

fn print_binding_pattern<'a>(
    alloc: &'a Allocator,
    binding: &aim::BindingPattern,
    type_annotation: Option<&aim::TypeAnnotation>,
    span: Span,
) -> ox::BindingPattern<'a> {
    // `{ a = 1 }` / `[a = 1]` / `x: T = v`: oxc wraps the binding in an `AssignmentPattern`
    // and keeps the annotation on the inner binding, so this shape returns early.
    if let aim::BindingPattern::Assignment(assignment) = binding {
        return ox::BindingPattern {
            kind: ox::BindingPatternKind::AssignmentPattern(boxed(
                alloc,
                ox::AssignmentPattern {
                    span: assignment.span,
                    left: print_binding_pattern(
                        alloc,
                        &assignment.left,
                        type_annotation,
                        assignment.span,
                    ),
                    right: print_expression(alloc, &assignment.right),
                },
            )),
            type_annotation: None,
            optional: false,
        };
    }
    let kind = match binding {
        // Returned above, with the annotation on the inner binding.
        aim::BindingPattern::Assignment(_) => unreachable!("`Assignment` returns before this match"),
        // Only a destructuring *assignment target* can be a member access.
        aim::BindingPattern::Member(_) => unreachable!("a declarator or parameter cannot be `a.b`"),
        aim::BindingPattern::Identifier(name) => ox::BindingPatternKind::BindingIdentifier(boxed(
            alloc,
            ox::BindingIdentifier {
                span,
                name: atom(alloc, name),
                symbol_id: Cell::new(None),
            },
        )),
        aim::BindingPattern::Object(object) => {
            let mut properties = ArenaVec::new_in(alloc);
            for (key, value) in &object.properties {
                properties.push(ox::BindingProperty {
                    span: object.span,
                    key: property_key(alloc, key, object.span),
                    value: print_binding_pattern(alloc, value, None, object.span),
                    shorthand: matches!(value, aim::BindingPattern::Identifier(name) if name == key),
                    computed: false,
                });
            }
            let rest = object
                .rest
                .as_ref()
                .map(|name| print_rest_element(alloc, name, object.span));
            ox::BindingPatternKind::ObjectPattern(boxed(
                alloc,
                ox::ObjectPattern {
                    span: object.span,
                    properties,
                    rest,
                },
            ))
        }
        aim::BindingPattern::Array(array) => {
            let mut elements = ArenaVec::new_in(alloc);
            for element in &array.elements {
                elements.push(
                    element
                        .as_ref()
                        .map(|element| print_binding_pattern(alloc, element, None, array.span)),
                );
            }
            let rest = array
                .rest
                .as_ref()
                .map(|name| print_rest_element(alloc, name, array.span));
            ox::BindingPatternKind::ArrayPattern(boxed(
                alloc,
                ox::ArrayPattern {
                    span: array.span,
                    elements,
                    rest,
                },
            ))
        }
    };
    ox::BindingPattern {
        kind,
        type_annotation: print_type_annotation(alloc, type_annotation),
        optional: false,
    }
}

fn print_rest_element<'a>(
    alloc: &'a Allocator,
    name: &str,
    span: Span,
) -> ArenaBox<'a, ox::BindingRestElement<'a>> {
    boxed(
        alloc,
        ox::BindingRestElement {
            span,
            argument: ox::BindingPattern {
                kind: ox::BindingPatternKind::BindingIdentifier(boxed(
                    alloc,
                    ox::BindingIdentifier {
                        span,
                        name: atom(alloc, name),
                        symbol_id: Cell::new(None),
                    },
                )),
                type_annotation: None,
                optional: false,
            },
        },
    )
}

fn print_function_expression<'a>(
    alloc: &'a Allocator,
    function: &aim::FunctionExpression,
) -> ArenaBox<'a, ox::Function<'a>> {
    boxed(
        alloc,
        ox::Function {
            span: function.span,
            r#type: ox::FunctionType::FunctionExpression,
            id: function
                .name
                .as_ref()
                .map(|name| ox::BindingIdentifier {
                    span: function.span,
                    name: atom(alloc, name),
                    symbol_id: Cell::new(None),
                }),
            generator: function.is_generator,
            r#async: function.is_async,
            declare: false,
            type_parameters: None,
            this_param: None,
            params: print_parameters(
                alloc,
                &function.params,
                function.span,
                ox::FormalParameterKind::FormalParameter,
            ),
            return_type: print_type_annotation(alloc, function.return_type.as_ref()),
            body: Some(boxed(
                alloc,
                print_function_body(alloc, &function.body),
            )),
            scope_id: Cell::new(None),
            pure: false,
        },
    )
}

fn print_arrow<'a>(
    alloc: &'a Allocator,
    arrow: &aim::ArrowFunctionExpression,
) -> ArenaBox<'a, ox::ArrowFunctionExpression<'a>> {
    let (expression, body) = match &arrow.body {
        aim::ArrowBody::Expression(expression) => {
            let mut statements = ArenaVec::new_in(alloc);
            statements.push(ox::Statement::ExpressionStatement(boxed(
                alloc,
                ox::ExpressionStatement {
                    span: arrow.span,
                    expression: print_expression(alloc, expression),
                },
            )));
            (
                true,
                boxed(
                    alloc,
                    ox::FunctionBody {
                        span: arrow.span,
                        directives: ArenaVec::new_in(alloc),
                        statements,
                    },
                ),
            )
        }
        aim::ArrowBody::Block(block) => (false, boxed(alloc, print_function_body(alloc, block))),
    };
    boxed(
        alloc,
        ox::ArrowFunctionExpression {
            span: arrow.span,
            expression,
            r#async: arrow.is_async,
            type_parameters: print_type_parameters(alloc, &arrow.type_parameters, arrow.span),
            params: print_parameters(
                alloc,
                &arrow.params,
                arrow.span,
                ox::FormalParameterKind::ArrowFormalParameters,
            ),
            return_type: print_type_annotation(alloc, arrow.return_type.as_ref()),
            body,
            scope_id: Cell::new(None),
            pure: false,
        },
    )
}

// ---------------------------------------------------------------------------
// TypeScript wrappers
// ---------------------------------------------------------------------------

fn print_ts_as<'a>(alloc: &'a Allocator, n: &aim::TsAsExpression) -> ox::TSAsExpression<'a> {
    ox::TSAsExpression {
        span: n.span,
        expression: print_expression(alloc, &n.expression),
        type_annotation: type_from_raw(alloc, &n.type_annotation),
    }
}

fn print_ts_satisfies<'a>(
    alloc: &'a Allocator,
    n: &aim::TsSatisfiesExpression,
) -> ox::TSSatisfiesExpression<'a> {
    ox::TSSatisfiesExpression {
        span: n.span,
        expression: print_expression(alloc, &n.expression),
        type_annotation: type_from_raw(alloc, &n.type_annotation),
    }
}

fn print_ts_type_assertion<'a>(
    alloc: &'a Allocator,
    n: &aim::TsTypeAssertion,
) -> ox::TSTypeAssertion<'a> {
    ox::TSTypeAssertion {
        span: n.span,
        type_annotation: type_from_raw(alloc, &n.type_annotation),
        expression: print_expression(alloc, &n.expression),
    }
}

fn print_ts_non_null<'a>(
    alloc: &'a Allocator,
    n: &aim::TsNonNullExpression,
) -> ox::TSNonNullExpression<'a> {
    ox::TSNonNullExpression {
        span: n.span,
        expression: print_expression(alloc, &n.expression),
    }
}

// ---------------------------------------------------------------------------
// Assignment targets
// ---------------------------------------------------------------------------

fn print_assignment_target<'a>(
    alloc: &'a Allocator,
    target: &aim::AssignmentTarget,
    span: Span,
) -> ox::AssignmentTarget<'a> {
    match target {
        aim::AssignmentTarget::Expression(expression) => {
            ox::AssignmentTarget::from(print_simple_assignment_target(alloc, expression))
        }
        aim::AssignmentTarget::Pattern(pattern) => print_assignment_pattern(alloc, pattern, span),
    }
}

fn print_simple_assignment_target<'a>(
    alloc: &'a Allocator,
    expression: &aim::Expression,
) -> ox::SimpleAssignmentTarget<'a> {
    match expression {
        aim::Expression::Identifier(identifier) => {
            ox::SimpleAssignmentTarget::AssignmentTargetIdentifier(boxed(
                alloc,
                identifier_reference(alloc, identifier),
            ))
        }
        aim::Expression::TsAs(n) => {
            ox::SimpleAssignmentTarget::TSAsExpression(boxed(alloc, print_ts_as(alloc, n)))
        }
        aim::Expression::TsSatisfies(n) => ox::SimpleAssignmentTarget::TSSatisfiesExpression(
            boxed(alloc, print_ts_satisfies(alloc, n)),
        ),
        aim::Expression::TsNonNull(n) => ox::SimpleAssignmentTarget::TSNonNullExpression(boxed(
            alloc,
            print_ts_non_null(alloc, n),
        )),
        aim::Expression::TsTypeAssertion(n) => ox::SimpleAssignmentTarget::TSTypeAssertion(
            boxed(alloc, print_ts_type_assertion(alloc, n)),
        ),
        aim::Expression::ComputedMember(n) => ox::SimpleAssignmentTarget::ComputedMemberExpression(
            boxed(alloc, print_computed_member(alloc, n)),
        ),
        aim::Expression::StaticMember(n) => ox::SimpleAssignmentTarget::StaticMemberExpression(
            boxed(alloc, print_static_member(alloc, n)),
        ),
        aim::Expression::PrivateField(n) => ox::SimpleAssignmentTarget::PrivateFieldExpression(
            boxed(alloc, print_private_field(alloc, n)),
        ),
        _ => todo!("only an identifier, a member access or a TS wrapper can be assigned to"),
    }
}

fn identifier_reference<'a>(
    alloc: &'a Allocator,
    identifier: &aim::Identifier,
) -> ox::IdentifierReference<'a> {
    ox::IdentifierReference {
        span: identifier.span,
        name: atom(alloc, &identifier.name),
        reference_id: Cell::new(None),
    }
}

/// A destructuring target: `[a, b] = xs` / `({ a } = object)`, carried as a binding pattern.
fn print_assignment_pattern<'a>(
    alloc: &'a Allocator,
    pattern: &aim::BindingPattern,
    span: Span,
) -> ox::AssignmentTarget<'a> {
    match pattern {
        aim::BindingPattern::Identifier(name) => ox::AssignmentTarget::AssignmentTargetIdentifier(
            boxed(alloc, identifier(alloc, name, span)),
        ),
        // `[a.b] = xs`: the element is a member access, not a binding.
        aim::BindingPattern::Member(expression) => {
            ox::AssignmentTarget::from(print_simple_assignment_target(alloc, expression))
        }
        // `([a = 1] = xs)`: oxc spells a default only on an element of an array/object
        // assignment target, never on the whole target, so this shape cannot be one.
        aim::BindingPattern::Assignment(_) => todo!(
            "a default binding is only printable as an array/object assignment target element"
        ),
        aim::BindingPattern::Object(object) => {
            let mut properties = ArenaVec::new_in(alloc);
            for (key, value) in &object.properties {
                // `({ a } = obj)`: a key that is also an identifier binding is the shorthand
                // form AIM folded together, so it goes back as shorthand.
                if let aim::BindingPattern::Identifier(name) = value {
                    if name == key {
                        properties.push(
                            ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
                                boxed(
                                    alloc,
                                    ox::AssignmentTargetPropertyIdentifier {
                                        span,
                                        binding: identifier(alloc, key, span),
                                        init: None,
                                    },
                                ),
                            ),
                        );
                        continue;
                    }
                }
                // `({ a = 1 } = obj)` is the shorthand-with-default shape.
                if let aim::BindingPattern::Assignment(assignment) = value {
                    if let aim::BindingPattern::Identifier(name) = &*assignment.left {
                        if name == key {
                            properties.push(
                                ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
                                    boxed(
                                        alloc,
                                        ox::AssignmentTargetPropertyIdentifier {
                                            span,
                                            binding: identifier(alloc, key, span),
                                            init: Some(print_expression(alloc, &assignment.right)),
                                        },
                                    ),
                                ),
                            );
                            continue;
                        }
                    }
                }
                properties.push(ox::AssignmentTargetProperty::AssignmentTargetPropertyProperty(
                    boxed(
                        alloc,
                        ox::AssignmentTargetPropertyProperty {
                            span,
                            name: property_key(alloc, key, span),
                            binding: print_assignment_maybe_default(alloc, value, span),
                            computed: false,
                        },
                    ),
                ));
            }
            let rest = object
                .rest
                .as_ref()
                .map(|name| print_assignment_rest(alloc, name, span));
            ox::AssignmentTarget::ObjectAssignmentTarget(boxed(
                alloc,
                ox::ObjectAssignmentTarget {
                    span: object.span,
                    properties,
                    rest,
                },
            ))
        }
        aim::BindingPattern::Array(array) => {
            let mut elements = ArenaVec::new_in(alloc);
            for element in &array.elements {
                elements.push(
                    element
                        .as_ref()
                        .map(|element| print_assignment_maybe_default(alloc, element, span)),
                );
            }
            let rest = array
                .rest
                .as_ref()
                .map(|name| print_assignment_rest(alloc, name, span));
            ox::AssignmentTarget::ArrayAssignmentTarget(boxed(
                alloc,
                ox::ArrayAssignmentTarget {
                    span: array.span,
                    elements,
                    rest,
                },
            ))
        }
    }
}

/// One array/object assignment-target element: a plain target or `target = default`.
fn print_assignment_maybe_default<'a>(
    alloc: &'a Allocator,
    pattern: &aim::BindingPattern,
    span: Span,
) -> ox::AssignmentTargetMaybeDefault<'a> {
    if let aim::BindingPattern::Assignment(assignment) = pattern {
        return ox::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(boxed(
            alloc,
            ox::AssignmentTargetWithDefault {
                span: assignment.span,
                binding: print_assignment_pattern(alloc, &assignment.left, span),
                init: print_expression(alloc, &assignment.right),
            },
        ));
    }
    ox::AssignmentTargetMaybeDefault::from(print_assignment_pattern(alloc, pattern, span))
}

fn print_assignment_rest<'a>(
    alloc: &'a Allocator,
    name: &str,
    span: Span,
) -> ox::AssignmentTargetRest<'a> {
    ox::AssignmentTargetRest {
        span,
        target: ox::AssignmentTarget::AssignmentTargetIdentifier(boxed(
            alloc,
            identifier(alloc, name, span),
        )),
    }
}

// ---------------------------------------------------------------------------
// Classes
// ---------------------------------------------------------------------------

fn print_class<'a>(
    alloc: &'a Allocator,
    class: &aim::ClassDeclaration,
    kind: ox::ClassType,
) -> ArenaBox<'a, ox::Class<'a>> {
    let mut body = ArenaVec::new_in(alloc);
    for member in &class.members {
        body.push(print_class_element(alloc, member));
    }
    let mut implements = ArenaVec::new_in(alloc);
    for implemented in &class.implements {
        if let Some(printed) = print_class_implements(alloc, implemented) {
            implements.push(printed);
        }
    }
    boxed(
        alloc,
        ox::Class {
            span: class.span,
            r#type: kind,
            decorators: print_decorators(alloc, &class.decorators),
            id: if class.name.is_empty() {
                None
            } else {
                Some(ox::BindingIdentifier {
                    span: class.span,
                    name: atom(alloc, &class.name),
                    symbol_id: Cell::new(None),
                })
            },
            type_parameters: print_type_parameters(alloc, &class.type_parameters, class.span),
            // `extends` is an expression, not a type: it goes through this family.
            super_class: class
                .extends
                .as_ref()
                .map(|extends| print_expression(alloc, extends)),
            super_type_arguments: None,
            implements,
            body: boxed(
                alloc,
                ox::ClassBody {
                    span: class.span,
                    body,
                },
            ),
            r#abstract: class.is_abstract,
            declare: class.is_declare,
            scope_id: Cell::new(None),
        },
    )
}

/// `<T extends U = V>` back into oxc's declaration node; `None` when there is no generic.
fn print_type_parameters<'a>(
    alloc: &'a Allocator,
    parameters: &[aim::TypeParameter],
    span: Span,
) -> Option<ArenaBox<'a, ox::TSTypeParameterDeclaration<'a>>> {
    if parameters.is_empty() {
        return None;
    }
    let mut params = ArenaVec::new_in(alloc);
    for parameter in parameters {
        params.push(ox::TSTypeParameter {
            span: parameter.span,
            name: ox::BindingIdentifier {
                span: parameter.span,
                name: atom(alloc, &parameter.name),
                symbol_id: Cell::new(None),
            },
            constraint: parameter
                .constraint
                .as_ref()
                .map(|constraint| type_from_raw(alloc, constraint)),
            default: parameter
                .default
                .as_ref()
                .map(|default| type_from_raw(alloc, default)),
            // Variance modifiers are not modelled by AIM.
            r#in: false,
            out: false,
            r#const: false,
        });
    }
    Some(boxed(
        alloc,
        ox::TSTypeParameterDeclaration { span, params },
    ))
}

fn print_decorators<'a>(
    alloc: &'a Allocator,
    decorators: &[aim::Decorator],
) -> ArenaVec<'a, ox::Decorator<'a>> {
    let mut printed = ArenaVec::new_in(alloc);
    for decorator in decorators {
        printed.push(ox::Decorator {
            span: decorator.span,
            expression: print_decorator_expression(alloc, decorator),
        });
    }
    printed
}

fn print_decorator_expression<'a>(
    alloc: &'a Allocator,
    decorator: &aim::Decorator,
) -> ox::Expression<'a> {
    let callee = print_decorator_callee(alloc, decorator);
    if !decorator.is_call {
        // `@Entry`: written without parentheses, so it prints without them.
        return callee;
    }
    ox::Expression::CallExpression(boxed(
        alloc,
        ox::CallExpression {
            span: decorator.span,
            callee,
            type_arguments: None,
            arguments: {
                let mut arguments = ArenaVec::new_in(alloc);
                for argument in &decorator.arguments {
                    arguments.push(ox::Argument::from(print_expression(alloc, argument)));
                }
                arguments
            },
            optional: false,
            pure: false,
        },
    ))
}

fn print_decorator_callee<'a>(alloc: &'a Allocator, decorator: &aim::Decorator) -> ox::Expression<'a> {
    let identifier = || {
        ox::Expression::Identifier(boxed(
            alloc,
            identifier(alloc, &decorator.name, decorator.span),
        ))
    };
    if is_identifier_name(&decorator.name) {
        return identifier();
    }
    // `aim::Decorator::name` may hold a member-access spelling (`@ns.Dec`); re-parse it,
    // and fall back to the identifier so the name is never lost.
    parse_expression(alloc, &decorator.name).unwrap_or_else(identifier)
}

// ---------------------------------------------------------------------------
// Type text -> oxc nodes
// ---------------------------------------------------------------------------

/// An `aim::TypeAnnotation` is verbatim text, so it is parsed back in this arena.
///
/// An empty `raw` (no source text was available when it was lowered) or a `raw` the parser
/// rejects becomes `any` — the weakest bound, which never turns an assignability check into
/// a false negative.
fn type_from_raw<'a>(alloc: &'a Allocator, annotation: &aim::TypeAnnotation) -> ox::TSType<'a> {
    let raw = annotation.raw.trim();
    if raw.is_empty() {
        return any_type(alloc, annotation.span);
    }
    // A variable annotation accepts almost every type. Two spellings are only legal as a
    // return type — a type predicate (`value is string`) and a `this` type — so they are
    // tried in that position next instead of degrading to `any`.
    parse_type(alloc, &format!("let __aim_type: {raw};"))
        .or_else(|| parse_type(alloc, &format!("function __aim_type(): {raw} {{}}")))
        .unwrap_or_else(|| any_type(alloc, annotation.span))
}

/// The `TSType` a wrapper program's annotation spells.
fn parse_type<'a>(alloc: &'a Allocator, source: &str) -> Option<ox::TSType<'a>> {
    parse_into(alloc, source, |program| {
        let statement = program.body.into_iter().next()?;
        match statement {
            // `let __aim_type: T;`
            ox::Statement::VariableDeclaration(declaration) => {
                let mut declarator = declaration.unbox().declarations.into_iter().next()?;
                let annotation = declarator.id.type_annotation.take()?;
                Some(annotation.unbox().type_annotation)
            }
            // `function __aim_type(): T {}` — parser-level only, so a predicate that names a
            // non-parameter is fine here.
            ox::Statement::FunctionDeclaration(function) => {
                let return_type = function.unbox().return_type?;
                Some(return_type.unbox().type_annotation)
            }
            _ => None,
        }
    })
}

fn print_type_annotation<'a>(
    alloc: &'a Allocator,
    annotation: Option<&aim::TypeAnnotation>,
) -> Option<ArenaBox<'a, ox::TSTypeAnnotation<'a>>> {
    annotation.map(|annotation| {
        boxed(
            alloc,
            ox::TSTypeAnnotation {
                span: annotation.span,
                type_annotation: type_from_raw(alloc, annotation),
            },
        )
    })
}

fn print_type_arguments<'a>(
    alloc: &'a Allocator,
    arguments: &[aim::TypeAnnotation],
    span: Span,
) -> Option<ArenaBox<'a, ox::TSTypeParameterInstantiation<'a>>> {
    if arguments.is_empty() {
        return None;
    }
    let mut params = ArenaVec::new_in(alloc);
    for argument in arguments {
        params.push(type_from_raw(alloc, argument));
    }
    Some(boxed(
        alloc,
        ox::TSTypeParameterInstantiation { span, params },
    ))
}

fn any_type<'a>(alloc: &'a Allocator, span: Span) -> ox::TSType<'a> {
    ox::TSType::TSAnyKeyword(boxed(alloc, ox::TSAnyKeyword { span }))
}

/// `implements X` in the class header.
fn print_class_implements<'a>(
    alloc: &'a Allocator,
    annotation: &aim::TypeAnnotation,
) -> Option<ox::TSClassImplements<'a>> {
    let raw = annotation.raw.trim();
    if raw.is_empty() {
        return None;
    }
    parse_into(
        alloc,
        &format!("class __aim_implements implements {raw} {{}}"),
        |program| {
            let statement = program.body.into_iter().next()?;
            let ox::Statement::ClassDeclaration(class) = statement else {
                return None;
            };
            class.unbox().implements.into_iter().next()
        },
    )
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

/// Parse `source` in this arena and pull one node out of the program.
///
/// The text is copied into the arena first (`Allocator::alloc_str`) so the parsed nodes, which
/// borrow it, stay valid after this function returns.
fn parse_into<'a, R>(
    alloc: &'a Allocator,
    source: &str,
    extract: impl FnOnce(ox::Program<'a>) -> Option<R>,
) -> Option<R> {
    let text: &'a str = alloc.alloc_str(source);
    let parsed = Parser::new(alloc, text, SourceType::ts()).parse();
    if !parsed.errors.is_empty() {
        return None;
    }
    extract(parsed.program)
}

/// An expression spelled as text (`@ns.Dec`), parsed back into a node.
fn parse_expression<'a>(alloc: &'a Allocator, source: &str) -> Option<ox::Expression<'a>> {
    parse_into(alloc, &format!("({source});"), |program| {
        let statement = program.body.into_iter().next()?;
        let ox::Statement::ExpressionStatement(statement) = statement else {
            return None;
        };
        Some(statement.unbox().expression)
    })
}

// ---------------------------------------------------------------------------
// Operators and numbers
// ---------------------------------------------------------------------------

fn assignment_operator(operator: &str) -> AssignmentOperator {
    match operator {
        "=" => AssignmentOperator::Assign,
        "+=" => AssignmentOperator::Addition,
        "-=" => AssignmentOperator::Subtraction,
        "*=" => AssignmentOperator::Multiplication,
        "/=" => AssignmentOperator::Division,
        "%=" => AssignmentOperator::Remainder,
        "**=" => AssignmentOperator::Exponential,
        "<<=" => AssignmentOperator::ShiftLeft,
        ">>=" => AssignmentOperator::ShiftRight,
        ">>>=" => AssignmentOperator::ShiftRightZeroFill,
        "|=" => AssignmentOperator::BitwiseOR,
        "^=" => AssignmentOperator::BitwiseXOR,
        "&=" => AssignmentOperator::BitwiseAnd,
        "||=" => AssignmentOperator::LogicalOr,
        "&&=" => AssignmentOperator::LogicalAnd,
        "??=" => AssignmentOperator::LogicalNullish,
        other => todo!("unknown assignment operator `{other}`"),
    }
}

fn binary_operator(operator: &str) -> BinaryOperator {
    match operator {
        "==" => BinaryOperator::Equality,
        "!=" => BinaryOperator::Inequality,
        "===" => BinaryOperator::StrictEquality,
        "!==" => BinaryOperator::StrictInequality,
        "<" => BinaryOperator::LessThan,
        "<=" => BinaryOperator::LessEqualThan,
        ">" => BinaryOperator::GreaterThan,
        ">=" => BinaryOperator::GreaterEqualThan,
        "+" => BinaryOperator::Addition,
        "-" => BinaryOperator::Subtraction,
        "*" => BinaryOperator::Multiplication,
        "/" => BinaryOperator::Division,
        "%" => BinaryOperator::Remainder,
        "**" => BinaryOperator::Exponential,
        "<<" => BinaryOperator::ShiftLeft,
        ">>" => BinaryOperator::ShiftRight,
        ">>>" => BinaryOperator::ShiftRightZeroFill,
        "|" => BinaryOperator::BitwiseOR,
        "^" => BinaryOperator::BitwiseXOR,
        "&" => BinaryOperator::BitwiseAnd,
        "in" => BinaryOperator::In,
        "instanceof" => BinaryOperator::Instanceof,
        other => todo!("unknown binary operator `{other}`"),
    }
}

fn logical_operator(operator: &str) -> LogicalOperator {
    match operator {
        "||" => LogicalOperator::Or,
        "&&" => LogicalOperator::And,
        "??" => LogicalOperator::Coalesce,
        other => todo!("unknown logical operator `{other}`"),
    }
}

fn unary_operator(operator: &str) -> UnaryOperator {
    match operator {
        "+" => UnaryOperator::UnaryPlus,
        "-" => UnaryOperator::UnaryNegation,
        "!" => UnaryOperator::LogicalNot,
        "~" => UnaryOperator::BitwiseNot,
        "typeof" => UnaryOperator::Typeof,
        "void" => UnaryOperator::Void,
        "delete" => UnaryOperator::Delete,
        other => todo!("unknown unary operator `{other}`"),
    }
}

fn update_operator(operator: &str) -> UpdateOperator {
    match operator {
        "++" => UpdateOperator::Increment,
        "--" => UpdateOperator::Decrement,
        other => todo!("unknown update operator `{other}`"),
    }
}

/// The number a numeric literal's spelling denotes, plus the base `oxc_codegen` prints with.
fn parse_numeric(raw: &str) -> (f64, NumberBase) {
    let text = raw.replace('_', "");
    let lower = text.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("0x") {
        (radix_number(digits, 16), NumberBase::Hex)
    } else if let Some(digits) = lower.strip_prefix("0o") {
        (radix_number(digits, 8), NumberBase::Octal)
    } else if let Some(digits) = lower.strip_prefix("0b") {
        (radix_number(digits, 2), NumberBase::Binary)
    } else if text.contains('.') || text.contains('e') || text.contains('E') {
        (text.parse::<f64>().unwrap_or(f64::NAN), NumberBase::Float)
    } else {
        (text.parse::<f64>().unwrap_or(f64::NAN), NumberBase::Decimal)
    }
}

fn radix_number(digits: &str, radix: u32) -> f64 {
    u64::from_str_radix(digits, radix).map_or(f64::NAN, |value| value as f64)
}

fn bigint_base(raw: &str) -> BigintBase {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("0x") {
        BigintBase::Hex
    } else if lower.starts_with("0o") {
        BigintBase::Octal
    } else if lower.starts_with("0b") {
        BigintBase::Binary
    } else {
        BigintBase::Decimal
    }
}

/// `oxc_codegen` prints a `BigIntLiteral`'s `value` and appends `n`, so a `0xFFn` spelling has
/// to become its base-10 digits. There is no `u128` big enough for every bigint, so the
/// conversion is done on decimal digits.
fn bigint_decimal(raw: &str) -> String {
    let text = raw.replace('_', "");
    let text = text
        .strip_suffix('n')
        .or_else(|| text.strip_suffix('N'))
        .unwrap_or(&text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (digits, radix) = if let Some(rest) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (rest, 16)
    } else if let Some(rest) = digits
        .strip_prefix("0o")
        .or_else(|| digits.strip_prefix("0O"))
    {
        (rest, 8)
    } else if let Some(rest) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (rest, 2)
    } else {
        (digits, 10)
    };
    let decimal = if radix == 10 {
        digits.to_string()
    } else {
        decimal_from_digits(digits, radix)
    };
    if negative {
        format!("-{decimal}")
    } else {
        decimal
    }
}

/// `out = out * radix + digit`, one decimal digit per `u8`, so no width limit applies.
fn decimal_from_digits(digits: &str, radix: u32) -> String {
    let mut out: Vec<u8> = vec![0];
    for character in digits.chars() {
        let Some(digit) = character.to_digit(radix) else {
            todo!("`{character}` is not a base-{radix} digit")
        };
        let mut carry = digit;
        for slot in out.iter_mut() {
            let value = u32::from(*slot) * radix + carry;
            *slot = (value % 10) as u8;
            carry = value / 10;
        }
        while carry > 0 {
            out.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    while out.len() > 1 && out.last() == Some(&0) {
        out.pop();
    }
    out.iter()
        .rev()
        .map(|digit| char::from(b'0' + *digit))
        .collect()
}

/// `/pattern/flags` -> the pattern text and the flags, as `oxc_codegen` prints them.
fn split_regexp(raw: &str) -> (&str, ox::RegExpFlags) {
    let (Some(first), Some(last)) = (raw.find('/'), raw.rfind('/')) else {
        todo!("`{raw}` is not a `/pattern/flags` regular expression literal")
    };
    if last <= first {
        todo!("`{raw}` is not a `/pattern/flags` regular expression literal")
    }
    let pattern = &raw[first + 1..last];
    let flags = raw[last + 1..]
        .chars()
        .filter_map(|character| ox::RegExpFlags::try_from(character).ok())
        .fold(ox::RegExpFlags::empty(), |flags, flag| flags | flag);
    (pattern, flags)
}

// ---------------------------------------------------------------------------
// Round-trip smoke tests
// ---------------------------------------------------------------------------

/// These check the property the pair is for: an expression that survives
/// `lower_expression` -> `print_expression` prints exactly as the original node printed.
/// The oracle is `oxc_codegen` on the *original* node, so the assertions do not depend on
/// formatting choices.
#[cfg(test)]
mod tests {
    use super::{print_expression, Allocator, Parser, SourceType};
    use crate::aim::frontend::LowerCtx;
    use oxc_ast::ast as ox;
    fn generated(expression: &ox::Expression<'_>) -> String {
        crate::build::lower::ets_output::print_expression(expression)
    }

    #[track_caller]
    fn assert_round_trip(source: &str) {
        let allocator = Allocator::default();
        let text = format!("let __aim_probe = {source};");
        let parsed = Parser::new(&allocator, &text, SourceType::ts()).parse();
        assert!(parsed.errors.is_empty(), "`{source}` parses: {:?}", parsed.errors);

        let statement = &parsed.program.body[0];
        let ox::Statement::VariableDeclaration(declaration) = statement else {
            panic!("`{source}` lowers to a variable declaration");
        };
        let init = declaration.declarations[0]
            .init
            .as_ref()
            .expect("a declarator has an initializer");

        // `oxc_codegen` never prints a `new` construction's type arguments, while AIM keeps
        // them on the callee, so the two spellings differ for a reason that is not the nodes.
        let strip = crate::build::lower::ets_output::without_new_type_arguments;
        let original = strip(&generated(init));
        let ctx = LowerCtx::new(&text);
        let lowered = crate::aim::frontend::expression::lower_expression(&ctx, init);
        let printed = print_expression(&allocator, &lowered);
        let round_tripped = strip(&generated(&printed));
        assert_eq!(original, round_tripped, "`{source}`");
    }

    #[test]
    fn literals() {
        for source in [
            "true",
            "false",
            "null",
            "1_000",
            "0xFF",
            "1.5e3",
            "10n",
            "0xFFn",
            "/a[b]/gi",
            "'s'",
            "`a${x}c`",
            "`plain`",
            "x",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn atoms_and_lists() {
        for source in [
            "import.meta",
            "[1, , 3]",
            "[]",
            "(a, b)",
            "[...a]",
            "[1, ...a, , 3]",
            "[...a, ...b]",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn functions() {
        for source in [
            "() => 1",
            "async () => await x",
            "() => { 1; }",
            "(a: number, b = 1, ...rest) => a",
            "function () { 1; }",
            "function f(a: number): void {}",
            "async function () { await x; }",
            "function* () {}",
            "function* () { yield 1; }",
            "async function* () { yield 1; }",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn assignment_and_update() {
        for source in [
            "a = 1",
            "a += 1",
            "obj.x = 1",
            "obj.x += 1",
            "obj[i] = 1",
            "a++",
            "++a",
            "a--",
            "([a, b] = xs)",
            "({ a } = obj)",
            "([a = 1, b = c] = xs)",
            "({ a = 1 } = obj)",
            "({ a: b = 1 } = obj)",
            "({ a: [b = 1] } = obj)",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn operators() {
        for source in [
            "a + b",
            "a instanceof b",
            "a in b",
            "a && b",
            "a ?? b",
            "a || b",
            "!a",
            "typeof a",
            "-a",
            "void 0",
            "delete obj.x",
            "a ? b : c",
            "await x",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn calls_and_members() {
        for source in [
            "f(1, 2)",
            "f<T>(1)",
            "new Foo()",
            "new Foo<T>(1)",
            "obj.arr[0].x",
            "a?.b",
            "a?.[b]",
            "a?.b()",
            "a?.b!",
            "tag`x${y}`",
            "f(...a, 1)",
            "f(1, ...a)",
            "import('m')",
            "this",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn objects_and_classes() {
        for source in [
            "({ a: 1, b: c })",
            "({ 'a-b': 1 })",
            "({ a, b })",
            "({ ...a })",
            "({ ...a, b: 1, ...c })",
            "({ [k]: 1 })",
            "({ ['a' + 'b']: 1 })",
            "({ get x() { return 1; } })",
            "({ set x(v) { y = v; } })",
            "({ get x() { return 1; }, set x(v) { y = v; } })",
            "class { }",
            "class A extends B { }",
            "class A implements I { }",
        ] {
            assert_round_trip(source);
        }
    }

    #[test]
    fn type_wrappers() {
        for source in ["x as Foo", "x satisfies Foo", "<Foo>x", "x!", "f<Foo>(1)"] {
            assert_round_trip(source);
        }
    }
}
