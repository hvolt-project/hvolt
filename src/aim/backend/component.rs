//! Printing a component: the class declaration a source struct becomes.
//!
//! A component is not a class in AIM. It carries the platform facts a front end can state
//! (`@Entry`, the protocol) and its members as `StateField` / `LifecycleMember` / `Frame`.
//! This module turns that into an `aim::ClassDeclaration` and hands it to the existing class
//! printer, so the only place TypeScript syntax is written stays `print_class_declaration`.
//! Nothing below spells a statement or an expression as text.

//! Assembling a component into a class has no caller in the production tree yet:
//! prints a file's statements, and the class path lands when the component pipeline moves.
//! The functions are exercised by their own tests and by 's, so the allowance is
//! about the missing consumer, not about unfinished code.
#![allow(dead_code)]

use crate::aim::node as aim;
use oxc_span::Span;

/// A synthesized node has no place in the source; this is oxc's span for "none".
fn generated() -> Span {
    Span::default()
}

/// The base class each protocol extends.
fn base_class(protocol: aim::ComponentProtocol) -> &'static str {
    match protocol {
        aim::ComponentProtocol::V1 => "ViewPU",
        aim::ComponentProtocol::V2 => "ViewV2",
    }
}

/// The class a backstore kind is declared and constructed as.
fn backstore_class(kind: aim::BackstoreKind) -> &'static str {
    use aim::BackstoreKind::*;
    match kind {
        ObservedPropertySimplePU => "ObservedPropertySimplePU",
        ObservedPropertyObjectPU => "ObservedPropertyObjectPU",
        ObservedPropertyAbstractPU => "ObservedPropertyAbstractPU",
        SynchedPropertySimpleOneWayPU => "SynchedPropertySimpleOneWayPU",
        SynchedPropertySimpleTwoWayPU => "SynchedPropertySimpleTwoWayPU",
        SynchedPropertyObjectOneWayPU => "SynchedPropertyObjectOneWayPU",
        SynchedPropertyObjectTwoWayPU => "SynchedPropertyObjectTwoWayPU",
        SynchedPropertyNesedObjectPU => "SynchedPropertyNesedObjectPU",
        CreateStorageLink => "createStorageLink",
        CreateStorageProp => "createStorageProp",
        CreateLocalStorageLink => "createLocalStorageLink",
        CreateLocalStorageProp => "createLocalStorageProp",
        InitializeConsume => "initializeConsume",
    }
}

fn identifier(name: &str) -> aim::Expression {
    aim::Expression::Identifier(aim::Identifier {
        name: name.to_string(),
        span: generated(),
    })
}

fn this_() -> aim::Expression {
    aim::Expression::This(aim::ThisExpression { span: generated() })
}

fn member(object: aim::Expression, property: &str) -> aim::Expression {
    aim::Expression::StaticMember(aim::StaticMemberExpression {
        object: Box::new(object),
        property: property.to_string(),
        optional: false,
        span: generated(),
    })
}

fn call(callee: aim::Expression, arguments: Vec<aim::Expression>) -> aim::Expression {
    aim::Expression::Call(aim::CallExpression {
        callee: Box::new(callee),
        arguments: arguments
            .into_iter()
            .map(aim::Argument::Expression)
            .collect(),
        type_arguments: Vec::new(),
        optional: false,
        span: generated(),
    })
}

fn statement(expression: aim::Expression) -> aim::Statement {
    aim::Statement::Expression(aim::ExpressionStatement {
        expression,
        span: generated(),
    })
}

fn ret(argument: Option<aim::Expression>) -> aim::Statement {
    aim::Statement::Return(aim::ReturnStatement {
        argument,
        span: generated(),
    })
}

/// The accessibility a member is printed with.
///
/// V1 defaults the backstore to `private` when the source wrote none
/// (`concatenateDecoratorsAndModifiers(undefined, s || [private])`); V2 keeps exactly what the
/// source wrote. The default is applied here at print time, so lowering never loses the
/// difference between "the source said private" and "the source said nothing".
///
/// A member the source wrote `readonly` and gave no accessibility keeps none in V1 too: the
/// source made no privacy claim, and `private readonly` would be one.
fn defaulted_accessibility(
    field: &aim::StateField,
    protocol: aim::ComponentProtocol,
) -> Option<aim::Accessibility> {
    if matches!(protocol, aim::ComponentProtocol::V2) {
        return match field.accessibility.as_deref() {
            Some("private") => Some(aim::Accessibility::Private),
            Some("protected") => Some(aim::Accessibility::Protected),
            Some("public") => Some(aim::Accessibility::Public),
            _ => None,
        };
    }
    match field.accessibility.as_deref() {
        Some("private") => Some(aim::Accessibility::Private),
        Some("protected") => Some(aim::Accessibility::Protected),
        Some("public") => Some(aim::Accessibility::Public),
        Some(_) => None,
        None if field.is_readonly => None,
        None => Some(aim::Accessibility::Private),
    }
}

/// The declared type of a backstore: the class plus the source's own annotation.
fn backstore_type(field: &aim::StateField, class: &str) -> aim::TypeAnnotation {
    let inner = field
        .type_annotation
        .as_ref()
        .map(|annotation| annotation.raw.as_str())
        .unwrap_or("Object");
    aim::TypeAnnotation {
        raw: format!("{class}<{inner}>"),
        span: generated(),
    }
}

/// An expression from the source text of an initializer.
///
/// `StateField::initial` keeps the initializer as the source wrote it, because a literal's
/// spelling is part of the output. Turning that text back into a node goes through the parser
/// rather than a hand-written literal reader: the same text that parses as an initializer is
/// the text this hands to the printer, so `0`, `''` and `foo()` all keep their own shape.
fn expression_from_source(text: &str) -> Option<aim::Expression> {
    let source = format!("({text});");
    let alloc = oxc_allocator::Allocator::default();
    let parsed = oxc_parser::Parser::new(&alloc, &source, oxc_span::SourceType::ts()).parse();
    if parsed.panicked || !parsed.errors.is_empty() {
        return None;
    }
    let statement = parsed.program.body.first()?;
    let oxc_ast::ast::Statement::ExpressionStatement(statement) = statement else {
        return None;
    };
    let context = crate::aim::frontend::LowerCtx::new(&source);
    Some(crate::aim::frontend::expression::lower_expression(
        &context,
        &statement.expression,
    ))
}

/// `private __<name>: <Class><T>;`
fn backstore_property(
    field: &aim::StateField,
    protocol: aim::ComponentProtocol,
) -> Option<aim::ClassElement> {
    let backstore = field.backstore.as_ref()?;
    let declared = backstore.declared_as.unwrap_or(backstore.kind);
    let class = backstore_class(declared);
    // A LocalStorage backstore is built on its own declaration by a factory call carrying the
    // key, the initializer and the member name; every other form is constructed in the
    // constructor instead, so its declaration has no initializer.
    let init = match backstore.kind {
        aim::BackstoreKind::CreateLocalStorageLink | aim::BackstoreKind::CreateLocalStorageProp => {
            field.key.as_ref().map(|key| {
                let maker = backstore_class(backstore.kind);
                let generic = field
                    .type_annotation
                    .as_ref()
                    .map(|annotation| annotation.raw.clone())
                    .unwrap_or_else(|| "Object".to_string());
                let initial = field
                    .initial
                    .as_deref()
                    .and_then(expression_from_source)
                    .unwrap_or_else(|| identifier("undefined"));
                aim::Expression::Call(aim::CallExpression {
                    callee: Box::new(member(this_(), maker)),
                    arguments: vec![
                        aim::Argument::Expression(aim::Expression::String(aim::StringLiteral {
                            value: key.clone(),
                            // The member's own position, so `print_program` reading the source
                            // beside it keeps the quote style the file wrote.
                            span: field.key_span.unwrap_or(field.span),
                        })),
                        aim::Argument::Expression(initial),
                        aim::Argument::Expression(aim::Expression::String(aim::StringLiteral {
                            value: field.name.clone(),
                            span: field.span,
                        })),
                    ],
                    type_arguments: vec![aim::TypeAnnotation {
                        raw: generic,
                        span: generated(),
                    }],
                    optional: false,
                    span: generated(),
                })
            })
        }
        _ => None,
    };
    Some(aim::ClassElement::Property(aim::PropertyDefinition {
        key: format!("__{}", field.name),
        computed: false,
        type_annotation: Some(backstore_type(field, class)),
        init,
        is_static: false,
        readonly: field.is_readonly,
        accessibility: defaulted_accessibility(field, protocol),
        optional: field.is_optional,
        definite: false,
        is_abstract: false,
        decorators: Vec::new(),
        span: generated(),
    }))
}

/// The accessor pair: `get` always, `set` unless the decorator is immutable.
fn accessor_members(field: &aim::StateField) -> Vec<aim::ClassElement> {
    let Some(accessor) = field.accessor.as_ref() else {
        return Vec::new();
    };
    let name = &field.name;
    let ty = field.type_annotation.clone();
    // The setter names the type the emitter names: `Object` when the source wrote none.
    let setter_ty = Some(ty.clone().unwrap_or(aim::TypeAnnotation {
        raw: "Object".to_string(),
        span: generated(),
    }));
    let mut out = Vec::with_capacity(2);
    out.push(aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Get,
        key: name.clone(),
        computed: false,
        type_parameters: Vec::new(),
        params: Vec::new(),
        // The emitter writes `get x() {`, with no return type: the backstore carries the type
        // and the getter hands it straight back.
        return_type: None,
        body: Some(aim::Block {
            directives: Vec::new(),
            statements: vec![ret(Some(call(
                member(member(this_(), &format!("__{name}")), "get"),
                Vec::new(),
            )))],
            span: generated(),
        }),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: generated(),
    }));
    if accessor.has_setter {
        out.push(aim::ClassElement::Method(aim::MethodDefinition {
            kind: aim::MethodKind::Set,
            key: name.clone(),
            computed: false,
            type_parameters: Vec::new(),
            params: vec![aim::Parameter {
                binding: aim::BindingPattern::Identifier("newValue".to_string()),
                type_annotation: setter_ty.clone(),
                default: None,
                rest: false,
                optional: false,
                accessibility: None,
                readonly: false,
                is_override: false,
                span: generated(),
            }],
            return_type: None,
            body: Some(aim::Block {
                directives: Vec::new(),
                statements: vec![statement(call(
                    member(member(this_(), &format!("__{name}")), "set"),
                    vec![identifier("newValue")],
                ))],
                span: generated(),
            }),
            is_static: false,
            is_abstract: false,
            is_async: false,
            is_generator: false,
            accessibility: None,
            decorators: Vec::new(),
            span: generated(),
        }));
    }
    out
}

/// A member with no backstore: a plain field or a `@BuilderParam`.
fn plain_property(field: &aim::StateField, protocol: aim::ComponentProtocol) -> aim::ClassElement {
    let is_builder_param = field.decorators.iter().any(|d| d.name == "BuilderParam");
    let (key, ty) = if is_builder_param {
        (format!("__{}", field.name), None)
    } else {
        (field.name.clone(), field.type_annotation.clone())
    };
    aim::ClassElement::Property(aim::PropertyDefinition {
        key,
        computed: false,
        type_annotation: ty,
        init: None,
        is_static: false,
        readonly: field.is_readonly,
        accessibility: if is_builder_param {
            Some(aim::Accessibility::Private)
        } else {
            defaulted_accessibility(field, protocol)
        },
        optional: field.is_optional,
        definite: false,
        is_abstract: false,
        // A V2 member keeps the decorator the source wrote (`@Local`, `@Param`, …); a plain
        // V1 member carries none, so an empty list is right for it. The names are rebuilt
        // rather than cloned because `Decorator` holds expressions and `Expression` is not
        // `Clone`: cloning the whole node tree to keep two decorator arguments would cost more
        // than re-reading them, and no caller needs the arguments yet.
        decorators: if is_builder_param || matches!(protocol, aim::ComponentProtocol::V1) {
            // A V1 member is already a backstore or an accessor: the source decorator has done
            // its work and does not reappear on the declaration. A V2 member keeps it.
            Vec::new()
        } else {
            field
                .decorators
                .iter()
                .map(|decorator| aim::Decorator {
                    name: decorator.name.clone(),
                    arguments: Vec::new(),
                    is_call: decorator.is_call,
                    span: decorator.span,
                })
                .collect()
        },
        span: generated(),
    })
}

/// One member's class elements: the backstore (or plain declaration) and its accessors.
pub(crate) fn member_elements(
    field: &aim::StateField,
    protocol: aim::ComponentProtocol,
) -> Vec<aim::ClassElement> {
    match backstore_property(field, protocol) {
        Some(backstore) => {
            let mut out = vec![backstore];
            out.extend(accessor_members(field));
            out
        }
        None => vec![plain_property(field, protocol)],
    }
}

/// `-1`, as `elmtId = -1` is written.
fn minus_one() -> aim::Expression {
    aim::Expression::Unary(aim::UnaryExpression {
        operator: "-".to_string(),
        argument: Box::new(aim::Expression::Numeric(aim::NumericLiteral {
            raw: "1".to_string(),
            span: generated(),
        })),
        span: generated(),
    })
}

/// One constructor parameter, by name, with an optional default.
fn parameter(name: &str, default: Option<aim::Expression>) -> aim::Parameter {
    aim::Parameter {
        binding: aim::BindingPattern::Identifier(name.to_string()),
        type_annotation: None,
        default,
        rest: false,
        optional: false,
        accessibility: None,
        readonly: false,
        is_override: false,
        span: generated(),
    }
}

/// `this.<property> = <value>;`
fn assign_property(property: &str, value: aim::Expression) -> aim::Statement {
    aim::Statement::Expression(aim::ExpressionStatement {
        expression: aim::Expression::Assignment(aim::AssignmentExpression {
            left: aim::AssignmentTarget::Expression(Box::new(member(this_(), property))),
            operator: "=".to_string(),
            right: Box::new(value),
            span: generated(),
        }),
        span: generated(),
    })
}

/// `super(<args>);`
fn call_super(arguments: Vec<aim::Expression>) -> aim::Statement {
    aim::Statement::Expression(aim::ExpressionStatement {
        expression: aim::Expression::Call(aim::CallExpression {
            callee: Box::new(aim::Expression::Super(aim::Super { span: generated() })),
            arguments: arguments
                .into_iter()
                .map(aim::Argument::Expression)
                .collect(),
            type_arguments: Vec::new(),
            optional: false,
            span: generated(),
        }),
        span: generated(),
    })
}

/// The constructor a component is created through.
///
/// V1 takes four arguments up to `super` and installs the caller's `paramsGenerator_`
/// (`process_component_class.js`), V2 takes three; both end with the member initializers and
/// `this.finalizeConstruction()`. Read from the emitter's output for a component of each
/// protocol, not from a guess about what the runtime accepts.
fn constructor_element(component: &aim::Component) -> aim::ClassElement {
    let mut parameters = vec![
        parameter("parent", None),
        parameter("params", None),
        parameter("__localStorage", None),
        parameter("elmtId", Some(minus_one())),
        parameter("paramsLambda", None),
    ];
    let mut body = Vec::new();
    match component.protocol {
        aim::ComponentProtocol::V1 => {
            // `paramsLambda = undefined` is V1's default; V2 leaves the parameter bare.
            parameters[4] = parameter("paramsLambda", Some(identifier("undefined")));
            parameters.push(parameter("extraInfo", None));
            body.push(call_super(vec![
                identifier("parent"),
                identifier("__localStorage"),
                identifier("elmtId"),
                identifier("extraInfo"),
            ]));
            // `if (typeof paramsLambda === 'function') { this.paramsGenerator_ = paramsLambda; }`
            body.push(aim::Statement::If(aim::IfStatement {
                test: aim::Expression::Binary(aim::BinaryExpression {
                    left: Box::new(aim::Expression::Unary(aim::UnaryExpression {
                        operator: "typeof".to_string(),
                        argument: Box::new(identifier("paramsLambda")),
                        span: generated(),
                    })),
                    operator: "===".to_string(),
                    right: Box::new(aim::Expression::String(aim::StringLiteral {
                        value: "function".to_string(),
                        span: generated(),
                    })),
                    span: generated(),
                }),
                consequent: Box::new(aim::Statement::Block(aim::Block {
                    directives: Vec::new(),
                    statements: vec![assign_property(
                        "paramsGenerator_",
                        identifier("paramsLambda"),
                    )],
                    span: generated(),
                })),
                alternate: None,
                span: generated(),
            }));
            // `this.setInitiallyProvidedValue(params);`
            body.push(aim::Statement::Expression(aim::ExpressionStatement {
                expression: call(
                    member(this_(), "setInitiallyProvidedValue"),
                    vec![identifier("params")],
                ),
                span: generated(),
            }));
        }
        aim::ComponentProtocol::V2 => {
            parameters.push(parameter("extraInfo", None));
            body.push(call_super(vec![
                identifier("parent"),
                identifier("elmtId"),
                identifier("extraInfo"),
            ]));
        }
    }
    for field in &component.fields {
        if let Some(initial) = &field.initial {
            if let Some(value) = expression_from_source(initial) {
                body.push(assign_property(&field.name, value));
            }
        }
    }
    // `this.finalizeConstruction();`
    body.push(aim::Statement::Expression(aim::ExpressionStatement {
        expression: call(member(this_(), "finalizeConstruction"), Vec::new()),
        span: generated(),
    }));
    aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Constructor,
        key: "constructor".to_string(),
        computed: false,
        type_parameters: Vec::new(),
        params: parameters,
        return_type: None,
        body: Some(aim::Block {
            directives: Vec::new(),
            statements: body,
            span: generated(),
        }),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: generated(),
    })
}

/// The method name, parameters and return type a lifecycle kind is emitted with.
///
/// The two protocols name different members and give them different signatures: a V1 class
/// emits `setInitiallyProvidedValue(params: <Name>_Params)`, `updateStateVars(params: <Name>_Params)`,
/// `purgeVariableDependenciesOnElmtId(rmElmtId)` untyped and `aboutToBeDeleted()`; a V2 class
/// emits `public resetStateVarsOnReuse(params: Object): void`. Both are read from the emitter's
/// output for a component of each protocol.
fn lifecycle_signature(
    kind: aim::LifecycleKind,
    protocol: aim::ComponentProtocol,
    component: &str,
) -> Option<(&'static str, Vec<aim::Parameter>, Option<String>)> {
    use aim::LifecycleKind::*;
    let params = format!("{component}_Params");
    let typed = |ty: &str| {
        Some(vec![aim::Parameter {
            binding: aim::BindingPattern::Identifier("params".to_string()),
            type_annotation: Some(aim::TypeAnnotation {
                raw: ty.to_string(),
                span: generated(),
            }),
            default: None,
            rest: false,
            optional: false,
            accessibility: None,
            readonly: false,
            is_override: false,
            span: generated(),
        }])
    };
    match (protocol, kind) {
        (aim::ComponentProtocol::V1, SetInitiallyProvidedValue) => {
            Some(("setInitiallyProvidedValue", typed(&params)?, None))
        }
        (aim::ComponentProtocol::V1, UpdateStateVars) => {
            Some(("updateStateVars", typed(&params)?, None))
        }
        (aim::ComponentProtocol::V1, PurgeVariableDependenciesOnElmtId) => Some((
            "purgeVariableDependenciesOnElmtId",
            vec![aim::Parameter {
                binding: aim::BindingPattern::Identifier("rmElmtId".to_string()),
                type_annotation: None,
                default: None,
                rest: false,
                optional: false,
                accessibility: None,
                readonly: false,
                is_override: false,
                span: generated(),
            }],
            None,
        )),
        (aim::ComponentProtocol::V1, AboutToBeDeleted) => {
            Some(("aboutToBeDeleted", Vec::new(), None))
        }
        (aim::ComponentProtocol::V1, UpdateRecycleElmtId) => Some((
            "updateRecycleElmtId",
            vec![aim::Parameter {
                binding: aim::BindingPattern::Identifier("newElmtId".to_string()),
                type_annotation: Some(aim::TypeAnnotation {
                    raw: "number".to_string(),
                    span: generated(),
                }),
                default: None,
                rest: false,
                optional: false,
                accessibility: None,
                readonly: false,
                is_override: false,
                span: generated(),
            }],
            Some("void".to_string()),
        )),
        (aim::ComponentProtocol::V1, ResetStateVarsOnReuse)
        | (aim::ComponentProtocol::V2, ResetStateVarsOnReuse) => Some((
            "resetStateVarsOnReuse",
            typed("Object")?,
            Some("void".to_string()),
        )),
        // A V1-only member under V2 is never emitted; a lifecycle kind without a signature yet
        // has no entry rather than a guessed one.
        _ => None,
    }
}

/// One lifecycle member as a class method.
///
/// `aboutToBeDeleted` always carries the same two statements; every other member prints an
/// empty body when the front end did not record one.
fn lifecycle_element(
    lifecycle: &aim::LifecycleMember,
    protocol: aim::ComponentProtocol,
    component: &str,
) -> Option<aim::ClassElement> {
    let (name, params, return_type) = lifecycle_signature(lifecycle.kind, protocol, component)?;
    let statements = if matches!(lifecycle.kind, aim::LifecycleKind::AboutToBeDeleted)
        && matches!(protocol, aim::ComponentProtocol::V1)
    {
        vec![
            aim::Statement::Expression(aim::ExpressionStatement {
                expression: call(
                    member(member_call_target(), "delete"),
                    vec![call(member(this_(), "id__"), Vec::new())],
                ),
                span: generated(),
            }),
            aim::Statement::Expression(aim::ExpressionStatement {
                expression: call(member(this_(), "aboutToBeDeletedInternal"), Vec::new()),
                span: generated(),
            }),
        ]
    } else {
        Vec::new()
    };
    Some(aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Method,
        key: name.to_string(),
        computed: false,
        type_parameters: Vec::new(),
        params,
        return_type: return_type.map(|raw| aim::TypeAnnotation {
            raw,
            span: generated(),
        }),
        body: Some(aim::Block {
            directives: Vec::new(),
            statements,
            span: generated(),
        }),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        // V2 writes `public` on `resetStateVarsOnReuse`; V1 writes no modifier at all.
        accessibility: matches!(protocol, aim::ComponentProtocol::V2)
            .then_some(aim::Accessibility::Public),
        decorators: Vec::new(),
        span: generated(),
    }))
}

/// `SubscriberManager.Get()` — the receiver `aboutToBeDeleted` deletes through.
fn member_call_target() -> aim::Expression {
    call(member(identifier("SubscriberManager"), "Get"), Vec::new())
}

/// One frame: `this.observeComponentCreation2((elmtId, isInitialRender) => { <create> }, X)`
/// followed by the child frames and the `pop` that closes it.
///
/// The children are emitted after the parent's own creation call, at the same depth, and the
/// pops come back in reverse — which is why this returns a list of statements rather than one.
fn frame_statements(frame: &aim::Frame) -> Vec<aim::Statement> {
    let view = &frame.view_class;
    let created = aim::Statement::Expression(aim::ExpressionStatement {
        expression: call(
            member(identifier(view), "create"),
            frame.construct_params.clone(),
        ),
        span: generated(),
    });
    let observe = aim::Statement::Expression(aim::ExpressionStatement {
        expression: call(
            member(this_(), "observeComponentCreation2"),
            vec![
                aim::Expression::Arrow(aim::ArrowFunctionExpression {
                    params: vec![
                        aim::Parameter {
                            binding: aim::BindingPattern::Identifier("elmtId".to_string()),
                            type_annotation: None,
                            default: None,
                            rest: false,
                            optional: false,
                            accessibility: None,
                            readonly: false,
                            is_override: false,
                            span: generated(),
                        },
                        aim::Parameter {
                            binding: aim::BindingPattern::Identifier("isInitialRender".to_string()),
                            type_annotation: None,
                            default: None,
                            rest: false,
                            optional: false,
                            accessibility: None,
                            readonly: false,
                            is_override: false,
                            span: generated(),
                        },
                    ],
                    body: aim::ArrowBody::Block(aim::Block {
                        directives: Vec::new(),
                        statements: vec![created],
                        span: generated(),
                    }),
                    is_async: false,
                    return_type: None,
                    type_parameters: Vec::new(),
                    span: generated(),
                }),
                identifier(view),
            ],
        ),
        span: generated(),
    });
    let mut out = vec![observe];
    for child in &frame.children {
        out.extend(frame_statements(child));
    }
    out.push(aim::Statement::Expression(aim::ExpressionStatement {
        expression: call(member(identifier(view), "pop"), Vec::new()),
        span: generated(),
    }));
    out
}

/// `initialRender() { … }` — the frames of the component's `build()` body.
fn initial_render_element(component: &aim::Component) -> aim::ClassElement {
    let statements = component
        .build
        .as_ref()
        .map(frame_statements)
        .unwrap_or_default();
    aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Method,
        key: "initialRender".to_string(),
        computed: false,
        type_parameters: Vec::new(),
        params: Vec::new(),
        return_type: None,
        body: Some(aim::Block {
            directives: Vec::new(),
            statements,
            span: generated(),
        }),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: generated(),
    })
}

/// `rerender() { this.updateDirtyElements(); }` — every class ends with it.
fn rerender_element() -> aim::ClassElement {
    aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Method,
        key: "rerender".to_string(),
        computed: false,
        type_parameters: Vec::new(),
        params: Vec::new(),
        return_type: None,
        body: Some(aim::Block {
            directives: Vec::new(),
            statements: vec![aim::Statement::Expression(aim::ExpressionStatement {
                expression: call(member(this_(), "updateDirtyElements"), Vec::new()),
                span: generated(),
            })],
            span: generated(),
        }),
        is_static: false,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: generated(),
    })
}

/// `static getEntryName(): string { return '<Name>'; }` — how the router finds a page root.
fn entry_name_element(component: &aim::Component) -> aim::ClassElement {
    aim::ClassElement::Method(aim::MethodDefinition {
        kind: aim::MethodKind::Method,
        key: "getEntryName".to_string(),
        computed: false,
        type_parameters: Vec::new(),
        params: Vec::new(),
        return_type: Some(aim::TypeAnnotation {
            raw: "string".to_string(),
            span: generated(),
        }),
        body: Some(aim::Block {
            directives: Vec::new(),
            statements: vec![aim::Statement::Return(aim::ReturnStatement {
                argument: Some(aim::Expression::String(aim::StringLiteral {
                    value: component.name.clone(),
                    span: generated(),
                })),
                span: generated(),
            })],
            span: generated(),
        }),
        is_static: true,
        is_abstract: false,
        is_async: false,
        is_generator: false,
        accessibility: None,
        decorators: Vec::new(),
        span: generated(),
    })
}

/// The component as a class declaration, so the class printer can write it.
pub(crate) fn component_to_class(component: &aim::Component) -> aim::ClassDeclaration {
    let mut members = vec![constructor_element(component)];
    for lifecycle in &component.lifecycle {
        if let Some(element) = lifecycle_element(lifecycle, component.protocol, &component.name) {
            members.push(element);
        }
    }
    for field in &component.fields {
        members.extend(member_elements(field, component.protocol));
    }
    members.push(initial_render_element(component));
    members.push(rerender_element());
    if component.is_entry {
        members.push(entry_name_element(component));
    }
    aim::ClassDeclaration {
        name: component.name.clone(),
        type_parameters: Vec::new(),
        extends: Some(identifier(base_class(component.protocol))),
        implements: Vec::new(),
        members,
        decorators: Vec::new(),
        is_abstract: false,
        is_declare: false,
        span: generated(),
    }
}

/// Print a component as an oxc class, ready for codegen.
pub(crate) fn print_component<'a>(
    alloc: &'a oxc_allocator::Allocator,
    component: &aim::Component,
) -> oxc_ast::ast::Class<'a> {
    super::declaration::print_class_declaration(alloc, &component_to_class(component))
}

/// Print one member's class elements as text, for tests that compare a single declaration.
///
/// The text comes from `ets_output::print_program`, so it is codegen output, not a spelling
/// written here: a member that prints wrong is a node that was built wrong.
#[cfg(test)]
pub(crate) fn print_member_text(field: &aim::StateField, source_text: &str) -> String {
    let alloc = oxc_allocator::Allocator::default();
    let mut members = oxc_allocator::Vec::new_in(&alloc);
    for element in member_elements(field, aim::ComponentProtocol::V1) {
        members.push(super::declaration::print_class_element(&alloc, &element));
    }
    let class = oxc_ast::ast::Class {
        span: generated(),
        r#type: oxc_ast::ast::ClassType::ClassDeclaration,
        decorators: oxc_allocator::Vec::new_in(&alloc),
        id: Some(oxc_ast::ast::BindingIdentifier {
            span: generated(),
            name: oxc_span::Atom::from("__probe"),
            symbol_id: std::cell::Cell::new(None),
        }),
        type_parameters: None,
        super_class: None,
        super_type_arguments: None,
        implements: oxc_allocator::Vec::new_in(&alloc),
        body: oxc_allocator::Box::new_in(
            oxc_ast::ast::ClassBody {
                span: generated(),
                body: members,
            },
            &alloc,
        ),
        r#abstract: false,
        declare: false,
        scope_id: std::cell::Cell::new(None),
    };
    print_class_text(&alloc, class, source_text)
}

/// Print a component as a class, through codegen.
#[cfg(test)]
pub(crate) fn print_component_text(component: &aim::Component, source_text: &str) -> String {
    let alloc = oxc_allocator::Allocator::default();
    let class = print_component(&alloc, component);
    print_class_text(&alloc, class, source_text)
}

/// Wrap one class in a program and let `ets_output` print it.
#[cfg(test)]
fn print_class_text(
    alloc: &oxc_allocator::Allocator,
    class: oxc_ast::ast::Class<'_>,
    source_text: &str,
) -> String {
    let mut body = oxc_allocator::Vec::new_in(alloc);
    body.push(oxc_ast::ast::Statement::ClassDeclaration(
        oxc_allocator::Box::new_in(class, alloc),
    ));
    let program = oxc_ast::ast::Program {
        span: generated(),
        source_type: oxc_span::SourceType::ts(),
        source_text,
        comments: oxc_allocator::Vec::new_in(alloc),
        hashbang: None,
        directives: oxc_allocator::Vec::new_in(alloc),
        body,
        scope_id: std::cell::Cell::new(None),
    };
    crate::build::lower::ets_output::print_program(&program, source_text)
}
