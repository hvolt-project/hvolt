//! `aim::Declaration` / `aim::ClassElement` -> oxc nodes.
//!
//! 类型只以源文本存在（`aim::TypeAnnotation { raw, span }`），所以这里把 `raw` 解析回
//! `oxc::TSType`：借 `oxc_parser` 在同一个 arena 里解析一段最小包装源码，再把节点整体取出。
//! 文本进 arena（`Allocator::alloc_str`）而不是留在栈上的 `String` 里，解析结果因此只借用
//! arena，返回后仍然有效。
//!
//! 还没有调用方（`print_program` 尚未接线），所以本模块先整块放宽 dead_code，与 `node.rs` 一致。
#![allow(dead_code)]

use crate::aim::node as aim;
use oxc_allocator::Allocator;
use oxc_ast::ast as ox;
use oxc_parser::Parser;
use oxc_span::{Atom, SourceType, Span};
use std::cell::Cell;

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

/// Print one declaration. AIM 的 8 个变体一一落地，没有缺口。
pub(crate) fn print_declaration<'a>(
    alloc: &'a Allocator,
    decl: &aim::Declaration,
) -> ox::Declaration<'a> {
    match decl {
        aim::Declaration::Variable(declaration) => ox::Declaration::VariableDeclaration(
            oxc_allocator::Box::new_in(print_variable_declaration(alloc, declaration), alloc),
        ),
        // `Declaration::Using` 没有自己的 oxc 变体：oxc 0.75.1 用 `VariableDeclarationKind::
        // Using` / `AwaitUsing` 表示，所以往回收成一个带 using 种类的 `VariableDeclaration`。
        aim::Declaration::Using(using) => {
            let kind = if using.is_await {
                ox::VariableDeclarationKind::AwaitUsing
            } else {
                ox::VariableDeclarationKind::Using
            };
            ox::Declaration::VariableDeclaration(oxc_allocator::Box::new_in(
                ox::VariableDeclaration {
                    span: using.span,
                    kind,
                    declarations: print_declarators(alloc, &using.declarations, kind),
                    declare: false,
                },
                alloc,
            ))
        }
        aim::Declaration::Function(function) => ox::Declaration::FunctionDeclaration(
            oxc_allocator::Box::new_in(print_function_declaration(alloc, function), alloc),
        ),
        aim::Declaration::Class(class) => ox::Declaration::ClassDeclaration(
            oxc_allocator::Box::new_in(print_class_declaration(alloc, class), alloc),
        ),
        aim::Declaration::Interface(interface) => ox::Declaration::TSInterfaceDeclaration(
            oxc_allocator::Box::new_in(print_interface(alloc, interface), alloc),
        ),
        aim::Declaration::TypeAlias(alias) => ox::Declaration::TSTypeAliasDeclaration(
            oxc_allocator::Box::new_in(print_type_alias(alloc, alias), alloc),
        ),
        aim::Declaration::Enum(enum_declaration) => ox::Declaration::TSEnumDeclaration(
            oxc_allocator::Box::new_in(print_enum(alloc, enum_declaration), alloc),
        ),
        aim::Declaration::Namespace(namespace) => ox::Declaration::TSModuleDeclaration(
            oxc_allocator::Box::new_in(print_namespace(alloc, namespace), alloc),
        ),
    }
}

/// `pub(crate)`：`aim::ForInit` / `aim::ForTarget` 直接装 `VariableDeclaration`，
/// `backend::statement` 通过本函数把 for 头里的声明打印出来。
pub(crate) fn print_variable_declaration<'a>(
    alloc: &'a Allocator,
    declaration: &aim::VariableDeclaration,
) -> ox::VariableDeclaration<'a> {
    let kind = variable_kind(&declaration.kind);
    ox::VariableDeclaration {
        span: declaration.span,
        kind,
        declarations: print_declarators(alloc, &declaration.declarations, kind),
        declare: declaration.is_declare,
    }
}

fn variable_kind(kind: &aim::VariableKind) -> ox::VariableDeclarationKind {
    match kind {
        aim::VariableKind::Var => ox::VariableDeclarationKind::Var,
        aim::VariableKind::Let => ox::VariableDeclarationKind::Let,
        aim::VariableKind::Const => ox::VariableDeclarationKind::Const,
        aim::VariableKind::Using => ox::VariableDeclarationKind::Using,
        aim::VariableKind::AwaitUsing => ox::VariableDeclarationKind::AwaitUsing,
    }
}

fn print_declarators<'a>(
    alloc: &'a Allocator,
    declarators: &[aim::VariableDeclarator],
    kind: ox::VariableDeclarationKind,
) -> oxc_allocator::Vec<'a, ox::VariableDeclarator<'a>> {
    let mut printed = oxc_allocator::Vec::new_in(alloc);
    for declarator in declarators {
        printed.push(ox::VariableDeclarator {
            span: declarator.span,
            // `VariableDeclarator.kind` 在 ESTree 里是冗余字段，oxc 解析时从父节点抄下来。
            kind,
            id: print_binding_pattern(
                alloc,
                &declarator.binding,
                declarator.type_annotation.as_ref(),
                declarator.span,
            ),
            init: declarator
                .init
                .as_ref()
                .map(|init| super::expression::print_expression(alloc, init)),
            definite: declarator.definite,
        });
    }
    printed
}

fn print_function_declaration<'a>(
    alloc: &'a Allocator,
    function: &aim::FunctionDeclaration,
) -> ox::Function<'a> {
    print_function(
        alloc,
        Some(&function.name),
        &function.params,
        function.return_type.as_ref(),
        function.body.as_ref(),
        function.decorators.as_slice(),
        &function.type_parameters,
        function.span,
        ox::FunctionType::FunctionDeclaration,
        function.is_async,
        function.is_generator,
        // `declare function …`。
        function.is_declare,
    )
}

fn print_class_declaration<'a>(
    alloc: &'a Allocator,
    class: &aim::ClassDeclaration,
) -> ox::Class<'a> {
    let mut implements = oxc_allocator::Vec::new_in(alloc);
    for implementation in &class.implements {
        // 空 `raw`（AIM 没取到源文本）没有可打印的东西，跳过而不是打印 `implements any`。
        if let Some(parsed) = class_implements(alloc, implementation) {
            implements.push(parsed);
        }
    }
    let mut members = oxc_allocator::Vec::new_in(alloc);
    for member in &class.members {
        members.push(print_class_element(alloc, member));
    }
    ox::Class {
        span: class.span,
        r#type: ox::ClassType::ClassDeclaration,
        decorators: print_decorators(alloc, &class.decorators),
        // `Class.id` 是 `Option`：`None` 只属于类表达式，声明这里必须有名字。
        id: Some(binding_identifier(alloc, &class.name, class.span)),
        type_parameters: print_type_parameters(alloc, &class.type_parameters, class.span),
        super_class: class
            .extends
            .as_ref()
            .map(|extends| super::expression::print_expression(alloc, extends)),
        super_type_arguments: None,
        implements,
        body: oxc_allocator::Box::new_in(
            ox::ClassBody {
                span: class.span,
                body: members,
            },
            alloc,
        ),
        r#abstract: class.is_abstract,
        declare: class.is_declare,
        scope_id: Cell::new(None),
    }
}

fn print_type_alias<'a>(alloc: &'a Allocator, alias: &aim::TypeAlias) -> ox::TSTypeAliasDeclaration<'a> {
    ox::TSTypeAliasDeclaration {
        span: alias.span,
        id: binding_identifier(alloc, &alias.name, alias.span),
        type_parameters: print_type_parameters(alloc, &alias.type_parameters, alias.span),
        type_annotation: type_from_raw(alloc, &alias.aliased),
        declare: false,
        scope_id: Cell::new(None),
    }
}

fn print_interface<'a>(
    alloc: &'a Allocator,
    interface: &aim::InterfaceDeclaration,
) -> ox::TSInterfaceDeclaration<'a> {
    let mut extends = oxc_allocator::Vec::new_in(alloc);
    for heritage in &interface.extends {
        if let Some(parsed) = interface_heritage(alloc, heritage) {
            extends.push(parsed);
        }
    }
    let mut signatures = oxc_allocator::Vec::new_in(alloc);
    for member in &interface.members {
        // `accessor x` 与 `static {}` 没有 `TSSignature` 形态（接口里也不会出现），跳过。
        if let Some(signature) = signature_from_class_element(alloc, member) {
            signatures.push(signature);
        }
    }
    ox::TSInterfaceDeclaration {
        span: interface.span,
        id: binding_identifier(alloc, &interface.name, interface.span),
        type_parameters: print_type_parameters(alloc, &interface.type_parameters, interface.span),
        extends,
        body: oxc_allocator::Box::new_in(
            ox::TSInterfaceBody {
                span: interface.span,
                body: signatures,
            },
            alloc,
        ),
        declare: false,
        scope_id: Cell::new(None),
    }
}

/// `aim::ClassElement` -> `oxc::TSSignature`：接口成员用的三对同名形态。
fn signature_from_class_element<'a>(
    alloc: &'a Allocator,
    element: &aim::ClassElement,
) -> Option<ox::TSSignature<'a>> {
    match element {
        aim::ClassElement::Property(property) => Some(ox::TSSignature::TSPropertySignature(
            oxc_allocator::Box::new_in(
                ox::TSPropertySignature {
                    span: property.span,
                    computed: property.computed,
                    optional: property.optional,
                    readonly: property.readonly,
                    key: property_key(alloc, &property.key, property.span),
                    type_annotation: print_type_annotation(alloc, property.type_annotation.as_ref()),
                },
                alloc,
            ),
        )),
        aim::ClassElement::Method(method) => Some(ox::TSSignature::TSMethodSignature(
            oxc_allocator::Box::new_in(
                ox::TSMethodSignature {
                    span: method.span,
                    key: property_key(alloc, &method.key, method.span),
                    computed: method.computed,
                    optional: false,
                    kind: match method.kind {
                        aim::MethodKind::Get => ox::TSMethodSignatureKind::Get,
                        aim::MethodKind::Set => ox::TSMethodSignatureKind::Set,
                        // `Constructor` 在签名里没有对应形态，按普通方法打印。
                        aim::MethodKind::Constructor | aim::MethodKind::Method => {
                            ox::TSMethodSignatureKind::Method
                        }
                    },
                    type_parameters: print_type_parameters(
                        alloc,
                        &method.type_parameters,
                        method.span,
                    ),
                    this_param: None,
                    params: oxc_allocator::Box::new_in(
                        print_formal_parameters(alloc, &method.params, method.span),
                        alloc,
                    ),
                    return_type: print_type_annotation(alloc, method.return_type.as_ref()),
                    scope_id: Cell::new(None),
                },
                alloc,
            ),
        )),
        aim::ClassElement::IndexSignature(index) => Some(ox::TSSignature::TSIndexSignature(
            oxc_allocator::Box::new_in(print_index_signature(alloc, index), alloc),
        )),
        // 调用签名 / 构造签名：`ox::TSSignature` 有同名变体，直接还原成它。
        aim::ClassElement::CallSignature(call) => {
            Some(ox::TSSignature::TSCallSignatureDeclaration(
                oxc_allocator::Box::new_in(
                    ox::TSCallSignatureDeclaration {
                        span: call.span,
                        // AIM 没有泛型参数与 `this` 形参的字段。
                        type_parameters: None,
                        this_param: None,
                        params: oxc_allocator::Box::new_in(
                            print_formal_parameters(alloc, &call.params, call.span),
                            alloc,
                        ),
                        return_type: print_type_annotation(alloc, call.return_type.as_ref()),
                    },
                    alloc,
                ),
            ))
        }
        aim::ClassElement::ConstructSignature(construct) => {
            Some(ox::TSSignature::TSConstructSignatureDeclaration(
                oxc_allocator::Box::new_in(
                    ox::TSConstructSignatureDeclaration {
                        span: construct.span,
                        type_parameters: None,
                        params: oxc_allocator::Box::new_in(
                            print_formal_parameters(alloc, &construct.params, construct.span),
                            alloc,
                        ),
                        return_type: print_type_annotation(alloc, construct.return_type.as_ref()),
                        scope_id: Cell::new(None),
                    },
                    alloc,
                ),
            ))
        }
        aim::ClassElement::Accessor(_) | aim::ClassElement::StaticBlock(_) => None,
    }
}

fn print_enum<'a>(alloc: &'a Allocator, enum_declaration: &aim::EnumDeclaration) -> ox::TSEnumDeclaration<'a> {
    let mut members = oxc_allocator::Vec::new_in(alloc);
    for (name, initializer) in &enum_declaration.members {
        members.push(ox::TSEnumMember {
            span: enum_declaration.span,
            id: if is_identifier_name(name) {
                ox::TSEnumMemberName::Identifier(oxc_allocator::Box::new_in(
                    ox::IdentifierName {
                        span: enum_declaration.span,
                        name: atom(alloc, name),
                    },
                    alloc,
                ))
            } else {
                ox::TSEnumMemberName::String(oxc_allocator::Box::new_in(
                    ox::StringLiteral {
                        span: enum_declaration.span,
                        value: atom(alloc, name),
                        raw: None,
                        lone_surrogates: false,
                    },
                    alloc,
                ))
            },
            initializer: initializer
                .as_ref()
                .map(|initializer| super::expression::print_expression(alloc, initializer)),
        });
    }
    ox::TSEnumDeclaration {
        span: enum_declaration.span,
        id: binding_identifier(alloc, &enum_declaration.name, enum_declaration.span),
        body: ox::TSEnumBody {
            span: enum_declaration.span,
            members,
        },
        r#const: enum_declaration.is_const,
        declare: false,
        scope_id: Cell::new(None),
    }
}

fn print_namespace<'a>(
    alloc: &'a Allocator,
    namespace: &aim::NamespaceDeclaration,
) -> ox::TSModuleDeclaration<'a> {
    let mut body = oxc_allocator::Vec::new_in(alloc);
    for statement in &namespace.body {
        body.push(super::statement::print_statement(alloc, statement));
    }
    // `name_is_string` 只决定 `id` 用哪个变体：字符串名走 `StringLiteral`（codegen 补引号），
    // 标识符名走 `Identifier`。关键字不在这里定，见下面的 `kind`。
    let id = if namespace.name_is_string {
        ox::TSModuleDeclarationName::StringLiteral(ox::StringLiteral {
            span: namespace.span,
            value: atom(alloc, &namespace.name),
            raw: None,
            lone_surrogates: false,
        })
    } else {
        ox::TSModuleDeclarationName::Identifier(binding_identifier(
            alloc,
            &namespace.name,
            namespace.span,
        ))
    };
    ox::TSModuleDeclaration {
        span: namespace.span,
        id,
        body: Some(ox::TSModuleDeclarationBody::TSModuleBlock(
            oxc_allocator::Box::new_in(
                ox::TSModuleBlock {
                    span: namespace.span,
                    directives: oxc_allocator::Vec::new_in(alloc),
                    body,
                },
                alloc,
            ),
        )),
        // 关键字由 `kind` 这一位决定；`name_is_string` 只管 `id` 的变体（上面）。
        kind: match namespace.kind {
            aim::NamespaceKind::Namespace => ox::TSModuleDeclarationKind::Namespace,
            aim::NamespaceKind::Module => ox::TSModuleDeclarationKind::Module,
            aim::NamespaceKind::Global => ox::TSModuleDeclarationKind::Global,
        },
        declare: namespace.is_declare,
        scope_id: Cell::new(None),
    }
}

// ---------------------------------------------------------------------------
// Class elements
// ---------------------------------------------------------------------------

/// Print one class element. 5 个变体一一对应。
pub(crate) fn print_class_element<'a>(
    alloc: &'a Allocator,
    element: &aim::ClassElement,
) -> ox::ClassElement<'a> {
    match element {
        aim::ClassElement::StaticBlock(block) => {
            let mut body = oxc_allocator::Vec::new_in(alloc);
            for statement in &block.body {
                body.push(super::statement::print_statement(alloc, statement));
            }
            ox::ClassElement::StaticBlock(oxc_allocator::Box::new_in(
                ox::StaticBlock {
                    span: block.span,
                    body,
                    scope_id: Cell::new(None),
                },
                alloc,
            ))
        }
        aim::ClassElement::Method(method) => {
            ox::ClassElement::MethodDefinition(oxc_allocator::Box::new_in(
                ox::MethodDefinition {
                    span: method.span,
                    decorators: print_decorators(alloc, &method.decorators),
                    key: property_key(alloc, &method.key, method.span),
                    value: oxc_allocator::Box::new_in(
                        print_function(
                            alloc,
                            // 类方法的名字是 `MethodDefinition.key`，`Function.id` 必须是 `None`
                            // （否则 `oxc_codegen` 会印成函数表达式带名字，语义变了）。
                            None,
                            &method.params,
                            method.return_type.as_ref(),
                            method.body.as_ref(),
                            &[],
                            // 类方法的 `<T>` 在 `Function.type_parameters` 上。
                            &method.type_parameters,
                            method.span,
                            ox::FunctionType::FunctionExpression,
                            method.is_async,
                            method.is_generator,
                            // 类方法没有 `declare` 形态（`is_declare` 只长在 `FunctionDeclaration`）。
                            false,
                        ),
                        alloc,
                    ),
                    kind: method_kind(&method.kind),
                    computed: method.computed,
                    r#static: method.is_static,
                    r#override: false,
                    optional: false,
                    // `abstract m()` 在 oxc 里不是独立字段，而是这个 `MethodDefinitionType`；
                    // codegen 见到 `TSAbstractMethodDefinition` 才印 `abstract` 关键字。
                    r#type: if method.is_abstract {
                        ox::MethodDefinitionType::TSAbstractMethodDefinition
                    } else {
                        ox::MethodDefinitionType::MethodDefinition
                    },
                    accessibility: method.accessibility.as_ref().map(|a| match a {
                        aim::Accessibility::Public => ox::TSAccessibility::Public,
                        aim::Accessibility::Protected => ox::TSAccessibility::Protected,
                        aim::Accessibility::Private => ox::TSAccessibility::Private,
                    }),
                },
                alloc,
            ))
        }
        aim::ClassElement::Property(property) => {
            ox::ClassElement::PropertyDefinition(oxc_allocator::Box::new_in(
                ox::PropertyDefinition {
                    span: property.span,
                    // `abstract name: string;`：和类方法一样，abstract 走 `r#type` 而不是布尔位。
                    r#type: if property.is_abstract {
                        ox::PropertyDefinitionType::TSAbstractPropertyDefinition
                    } else {
                        ox::PropertyDefinitionType::PropertyDefinition
                    },
                    decorators: print_decorators(alloc, &property.decorators),
                    key: property_key(alloc, &property.key, property.span),
                    type_annotation: print_type_annotation(alloc, property.type_annotation.as_ref()),
                    value: property
                        .init
                        .as_ref()
                        .map(|init| super::expression::print_expression(alloc, init)),
                    computed: property.computed,
                    r#static: property.is_static,
                    declare: false,
                    r#override: false,
                    optional: property.optional,
                    definite: property.definite,
                    readonly: property.readonly,
                    accessibility: property.accessibility.as_ref().map(|a| match a {
                        aim::Accessibility::Public => ox::TSAccessibility::Public,
                        aim::Accessibility::Protected => ox::TSAccessibility::Protected,
                        aim::Accessibility::Private => ox::TSAccessibility::Private,
                    }),
                },
                alloc,
            ))
        }
        aim::ClassElement::Accessor(accessor) => {
            ox::ClassElement::AccessorProperty(oxc_allocator::Box::new_in(
                ox::AccessorProperty {
                    span: accessor.span,
                    r#type: ox::AccessorPropertyType::AccessorProperty,
                    decorators: print_decorators(alloc, &accessor.decorators),
                    key: property_key(alloc, &accessor.key, accessor.span),
                    type_annotation: print_type_annotation(alloc, accessor.type_annotation.as_ref()),
                    // `aim::AccessorProperty` 没有初值与 `static` 字段，两者都落成缺省。
                    value: None,
                    computed: accessor.computed,
                    r#static: false,
                    r#override: false,
                    definite: false,
                    accessibility: None,
                },
                alloc,
            ))
        }
        aim::ClassElement::IndexSignature(index) => ox::ClassElement::TSIndexSignature(
            oxc_allocator::Box::new_in(print_index_signature(alloc, index), alloc),
        ),
        // `ox::ClassElement` 只有 5 个变体：oxc 把调用签名 / 构造签名只放在 `TSSignature`
        // （接口成员）里，类体解析不出它们，`lower_class_element` 也就不可能产出这两个变体。
        // 真落到这里说明降级路径接错了，爆炸比悄悄少一项/印错强。
        aim::ClassElement::CallSignature(_) | aim::ClassElement::ConstructSignature(_) => {
            unreachable!("call / construct signatures only exist in interfaces, not class bodies")
        }
    }
}

fn method_kind(kind: &aim::MethodKind) -> ox::MethodDefinitionKind {
    match kind {
        // oxc 的 `Constructor` 就是 `MethodDefinitionKind` 的一个值。
        aim::MethodKind::Constructor => ox::MethodDefinitionKind::Constructor,
        aim::MethodKind::Method => ox::MethodDefinitionKind::Method,
        aim::MethodKind::Get => ox::MethodDefinitionKind::Get,
        aim::MethodKind::Set => ox::MethodDefinitionKind::Set,
    }
}

fn print_index_signature<'a>(
    alloc: &'a Allocator,
    index: &aim::TsIndexSignature,
) -> ox::TSIndexSignature<'a> {
    // AIM 把 `[key: string]: T` 摊平成"一个参数 + 一个值类型"。参数绑定不是标识符时没有可打印
    // 的名字，落成 `key`。
    let name = match &index.parameter.binding {
        aim::BindingPattern::Identifier(name) if !name.is_empty() => name.clone(),
        _ => String::from("key"),
    };
    ox::TSIndexSignature {
        span: index.span,
        parameters: {
            let mut parameters = oxc_allocator::Vec::new_in(alloc);
            parameters.push(ox::TSIndexSignatureName {
                span: index.parameter.span,
                name: atom(alloc, &name),
                // 参数上的注解是键的类型（`string`），缺省按 `any`：oxc 这里要的是
                // `Box<TSTypeAnnotation>`，没有"无注解"形态。
                type_annotation: print_type_annotation_or_any(
                    alloc,
                    index.parameter.type_annotation.as_ref(),
                    index.parameter.span,
                ),
            });
            parameters
        },
        // 签名自己的注解是值类型。
        type_annotation: print_type_annotation_or_any(alloc, index.type_annotation.as_ref(), index.span),
        readonly: false,
        r#static: false,
    }
}

// ---------------------------------------------------------------------------
// Shared declaration pieces
// ---------------------------------------------------------------------------

/// AIM 的 `Vec<TypeParameter>` -> oxc 的 `Option<Box<TSTypeParameterDeclaration>>`。
///
/// oxc 用 `None` 表示"没有泛型"，空 `Vec` 也落成 `None`（`Some(vec![])` 会让 codegen 印出 `<>`）。
fn print_type_parameters<'a>(
    alloc: &'a Allocator,
    parameters: &[aim::TypeParameter],
    span: Span,
) -> Option<oxc_allocator::Box<'a, ox::TSTypeParameterDeclaration<'a>>> {
    if parameters.is_empty() {
        return None;
    }
    let mut params = oxc_allocator::Vec::new_in(alloc);
    for parameter in parameters {
        params.push(ox::TSTypeParameter {
            span: parameter.span,
            name: binding_identifier(alloc, &parameter.name, parameter.span),
            // `extends` / `=` 由 codegen 按这两个字段补，`raw` 只存类型本身。
            constraint: parameter
                .constraint
                .as_ref()
                .map(|constraint| type_from_raw(alloc, constraint)),
            default: parameter
                .default
                .as_ref()
                .map(|default| type_from_raw(alloc, default)),
            // `in` / `out` / `const` 修饰符在 AIM 里没有字段。
            r#in: false,
            out: false,
            r#const: false,
        });
    }
    Some(oxc_allocator::Box::new_in(
        ox::TSTypeParameterDeclaration { span, params },
        alloc,
    ))
}

fn print_function<'a>(
    alloc: &'a Allocator,
    name: Option<&str>,
    params: &[aim::Parameter],
    return_type: Option<&aim::TypeAnnotation>,
    body: Option<&aim::Block>,
    decorators: &[aim::Decorator],
    type_parameters: &[aim::TypeParameter],
    span: Span,
    r#type: ox::FunctionType,
    is_async: bool,
    is_generator: bool,
    declare: bool,
) -> ox::Function<'a> {
    // 函数声明自己的装饰器没有 oxc 落点（`Function` 没有 `decorators` 字段），`_decorators`
    // 因此总是空的；参数留在这里是为了让调用点把这件事写明。
    let _ = decorators;
    ox::Function {
        span,
        r#type,
        id: name.map(|name| binding_identifier(alloc, name, span)),
        generator: is_generator,
        r#async: is_async,
        declare,
        type_parameters: print_type_parameters(alloc, type_parameters, span),
        this_param: None,
        params: oxc_allocator::Box::new_in(print_formal_parameters(alloc, params, span), alloc),
        return_type: print_type_annotation(alloc, return_type),
        body: body.map(|body| {
            // 指令序言（`FunctionBody.directives`）由下面这个 helper 还原：`print_block` 只搬
            // 语句（`BlockStatement` 没有指令槽），指令必须在这一层搬回 `FunctionBody`。
            oxc_allocator::Box::new_in(print_function_body(alloc, body), alloc)
        }),
        scope_id: Cell::new(None),
        pure: false,
    }
}

/// AIM 把 rest 形参摊平进 `params`（`Parameter.rest`），oxc 要它单独放在
/// `FormalParameters.rest`。
fn print_formal_parameters<'a>(
    alloc: &'a Allocator,
    parameters: &[aim::Parameter],
    span: Span,
) -> ox::FormalParameters<'a> {
    let mut items = oxc_allocator::Vec::new_in(alloc);
    let mut rest = None;
    for parameter in parameters {
        if parameter.rest {
            rest = Some(oxc_allocator::Box::new_in(
                ox::BindingRestElement {
                    span: parameter.span,
                    argument: print_binding_pattern(
                        alloc,
                        &parameter.binding,
                        parameter.type_annotation.as_ref(),
                        parameter.span,
                    ),
                },
                alloc,
            ));
            continue;
        }
        items.push(ox::FormalParameter {
            span: parameter.span,
            // AIM 的 `Parameter` 没有装饰器字段，这一项是缺省。
            decorators: oxc_allocator::Vec::new_in(alloc),
            pattern: print_parameter_pattern(alloc, parameter),
            // 构造器参数属性 `constructor(public readonly x: T)`。
            accessibility: parameter.accessibility.as_ref().map(|accessibility| match accessibility {
                aim::Accessibility::Public => ox::TSAccessibility::Public,
                aim::Accessibility::Protected => ox::TSAccessibility::Protected,
                aim::Accessibility::Private => ox::TSAccessibility::Private,
            }),
            readonly: parameter.readonly,
            r#override: parameter.is_override,
        });
    }
    ox::FormalParameters {
        span,
        kind: ox::FormalParameterKind::FormalParameter,
        items,
        rest,
    }
}

/// 绑定式 + 类型注解 + 默认值合成 oxc 的形参绑定：默认值在 oxc 里是包住绑定式的
/// `AssignmentPattern`，类型注解留在内层绑定上。
fn print_parameter_pattern<'a>(
    alloc: &'a Allocator,
    parameter: &aim::Parameter,
) -> ox::BindingPattern<'a> {
    let mut binding = print_binding_pattern(
        alloc,
        &parameter.binding,
        parameter.type_annotation.as_ref(),
        parameter.span,
    );
    // `?` 落在内层绑定式上（包默认值的那层 `AssignmentPattern` 是外层），所以设在这里：
    // 默认值分支里的 `left: binding` 也就一并带上了。
    binding.optional = parameter.optional;
    match &parameter.default {
        None => binding,
        Some(default) => ox::BindingPattern {
            kind: ox::BindingPatternKind::AssignmentPattern(oxc_allocator::Box::new_in(
                ox::AssignmentPattern {
                    span: parameter.span,
                    left: binding,
                    right: super::expression::print_expression(alloc, default),
                },
                alloc,
            )),
            type_annotation: None,
            optional: false,
        },
    }
}

fn print_binding_pattern<'a>(
    alloc: &'a Allocator,
    binding: &aim::BindingPattern,
    type_annotation: Option<&aim::TypeAnnotation>,
    span: Span,
) -> ox::BindingPattern<'a> {
    let kind = match binding {
        aim::BindingPattern::Identifier(name) => ox::BindingPatternKind::BindingIdentifier(
            oxc_allocator::Box::new_in(
                ox::BindingIdentifier {
                    span,
                    name: atom(alloc, name),
                    symbol_id: Cell::new(None),
                },
                alloc,
            ),
        ),
        aim::BindingPattern::Object(object) => {
            let mut properties = oxc_allocator::Vec::new_in(alloc);
            for (key, value) in &object.properties {
                properties.push(ox::BindingProperty {
                    span: object.span,
                    key: property_key(alloc, key, object.span),
                    // `{ x }` 与 `{ x: x }` 在 AIM 里是同一个 `(String, Identifier)` 对，
                    // 名字相同就按简写打印（两者语义相同，短的那个更像源码）。
                    shorthand: matches!(value, aim::BindingPattern::Identifier(name) if name == key),
                    value: print_binding_pattern(alloc, value, None, object.span),
                    // `{ [k]: v } = x`：`aim::ObjectBinding` 还没有 `computed` 字段，这里只能缺省
                    // （与上面三个类元素不同，那三处已经能按 AIM 字段还原）。
                    computed: false,
                });
            }
            let rest = object
                .rest
                .as_ref()
                .map(|name| rest_element(alloc, name, object.span));
            ox::BindingPatternKind::ObjectPattern(oxc_allocator::Box::new_in(
                ox::ObjectPattern {
                    span: object.span,
                    properties,
                    rest,
                },
                alloc,
            ))
        }
        aim::BindingPattern::Array(array) => {
            let mut elements = oxc_allocator::Vec::new_in(alloc);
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
                .map(|name| rest_element(alloc, name, array.span));
            ox::BindingPatternKind::ArrayPattern(oxc_allocator::Box::new_in(
                ox::ArrayPattern {
                    span: array.span,
                    elements,
                    rest,
                },
                alloc,
            ))
        }
        aim::BindingPattern::Assignment(assignment) => {
            ox::BindingPatternKind::AssignmentPattern(oxc_allocator::Box::new_in(
                ox::AssignmentPattern {
                    span: assignment.span,
                    left: print_binding_pattern(alloc, &assignment.left, None, assignment.span),
                    right: super::expression::print_expression(alloc, &assignment.right),
                },
                alloc,
            ))
        }
        // `[a.b] = xs`：`Member` 只能出现在赋值目标位置，oxc 用 `AssignmentTarget` 表示它
        // （`BindingPatternKind` 没有成员表达式形态），那条路径由 `backend::expression` /
        // `backend::statement` 打印。真落到这里说明降级路径接错了。
        aim::BindingPattern::Member(_) => {
            unreachable!("member binding targets only appear as assignment targets")
        }
    };
    ox::BindingPattern {
        kind,
        type_annotation: print_type_annotation(alloc, type_annotation),
        optional: false,
    }
}

fn rest_element<'a>(
    alloc: &'a Allocator,
    name: &str,
    span: Span,
) -> oxc_allocator::Box<'a, ox::BindingRestElement<'a>> {
    oxc_allocator::Box::new_in(
        ox::BindingRestElement {
            span,
            argument: ox::BindingPattern {
                kind: ox::BindingPatternKind::BindingIdentifier(oxc_allocator::Box::new_in(
                    ox::BindingIdentifier {
                        span,
                        name: atom(alloc, name),
                        symbol_id: Cell::new(None),
                    },
                    alloc,
                )),
                type_annotation: None,
                optional: false,
            },
        },
        alloc,
    )
}

fn binding_identifier<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::BindingIdentifier<'a> {
    ox::BindingIdentifier {
        span,
        name: atom(alloc, name),
        symbol_id: Cell::new(None),
    }
}

/// AIM 的键是一个 `String`：`#x` 还原成私有名，合法标识符还原成静态名，其余（带引号的字符
/// 串键 `"interface"`、数字键 `4e4`）借一次解析还原成对应表达式。
///
/// 键文本**不含方括号**：`[k]` 的方括号由调用方按 `aim::PropertyDefinition::computed` /
/// `MethodDefinition::computed` / `AccessorProperty::computed` 还原（oxc 也是这么分的：
/// `computed` 在属性节点上，`PropertyKey` 只放方括号内部那个表达式）。
///
/// 不能把文本直接塞进 `StringLiteral.value`：那串文本带引号，codegen 会再套一层引号
/// （`"interface"` → `"\"interface\""`）。写法与 `backend::expression::property_key` 对齐。
fn property_key<'a>(alloc: &'a Allocator, name: &str, span: Span) -> ox::PropertyKey<'a> {
    if let Some(private) = name.strip_prefix('#') {
        ox::PropertyKey::PrivateIdentifier(oxc_allocator::Box::new_in(
            ox::PrivateIdentifier {
                span,
                name: atom(alloc, private),
            },
            alloc,
        ))
    } else if is_identifier_name(name) {
        ox::PropertyKey::StaticIdentifier(oxc_allocator::Box::new_in(
            ox::IdentifierName {
                span,
                name: atom(alloc, name),
            },
            alloc,
        ))
    } else {
        match parse_key_expression(alloc, name) {
            Some(expression) => ox::PropertyKey::from(expression),
            None => todo!("key `{name}` does not parse back into an expression"),
        }
    }
}

fn print_decorators<'a>(
    alloc: &'a Allocator,
    decorators: &[aim::Decorator],
) -> oxc_allocator::Vec<'a, ox::Decorator<'a>> {
    let mut printed = oxc_allocator::Vec::new_in(alloc);
    for decorator in decorators {
        printed.push(ox::Decorator {
            span: decorator.span,
            expression: decorator_expression(alloc, decorator),
        });
    }
    printed
}

fn decorator_expression<'a>(alloc: &'a Allocator, decorator: &aim::Decorator) -> ox::Expression<'a> {
    let callee = decorator_callee(alloc, decorator);
    if !decorator.is_call {
        // `@Entry`：没有被调用，就是被调用者本身（`@Entry` 与 `@Entry()` 印出来不同）。
        return callee;
    }
    let mut arguments = oxc_allocator::Vec::new_in(alloc);
    for argument in &decorator.arguments {
        arguments.push(ox::Argument::from(super::expression::print_expression(
            alloc, argument,
        )));
    }
    ox::Expression::CallExpression(oxc_allocator::Box::new_in(
        ox::CallExpression {
            span: decorator.span,
            callee,
            type_arguments: None,
            arguments,
            optional: false,
            pure: false,
        },
        alloc,
    ))
}

fn decorator_callee<'a>(alloc: &'a Allocator, decorator: &aim::Decorator) -> ox::Expression<'a> {
    let identifier = |alloc: &'a Allocator| {
        ox::Expression::Identifier(oxc_allocator::Box::new_in(
            ox::IdentifierReference {
                span: decorator.span,
                name: atom(alloc, &decorator.name),
                reference_id: Cell::new(None),
            },
            alloc,
        ))
    };
    if is_identifier_name(&decorator.name) {
        return identifier(alloc);
    }
    // AIM 的 `Decorator.name` 也可能是一段成员访问的拼写（`@ns.Dec`）：只有文本可用，所以借一次
    // 解析把它换回表达式；解析不出来时退回标识符，至少不让名字丢掉。
    let source = format!("@{} class __aim_decorated {{}}", decorator.name);
    parse_into(alloc, &source, |program| {
        let statement = program.body.into_iter().next()?;
        let ox::Statement::ClassDeclaration(class) = statement else {
            return None;
        };
        class
            .unbox()
            .decorators
            .into_iter()
            .next()
            .map(|decorator| decorator.expression)
    })
    .unwrap_or_else(|| identifier(alloc))
}

// ---------------------------------------------------------------------------
// 类型文本 -> oxc 节点
// ---------------------------------------------------------------------------

/// The `TSType` a `raw` string spells.
///
/// 空 `raw`（AIM 在取不到源文本时会留空串）没有可解析的内容，落成 `any`：它是最弱的上界，
/// 不会把可赋值性判断推向错误的方向。
fn type_from_raw<'a>(alloc: &'a Allocator, annotation: &aim::TypeAnnotation) -> ox::TSType<'a> {
    type_from_raw_text(alloc, &annotation.raw, annotation.span)
}

/// `raw` 文本拼出来的 `TSType`。
fn type_from_raw_text<'a>(alloc: &'a Allocator, raw: &str, span: Span) -> ox::TSType<'a> {
    let raw = raw.trim();
    if raw.is_empty() {
        return any_type(alloc, span);
    }
    let source = format!("let __aim_type: {raw};");
    parse_into(alloc, &source, |program| {
        let statement = program.body.into_iter().next()?;
        let ox::Statement::VariableDeclaration(declaration) = statement else {
            return None;
        };
        let mut declarator = declaration.unbox().declarations.into_iter().next()?;
        let annotation = declarator.id.type_annotation.take()?;
        Some(annotation.unbox().type_annotation)
    })
    .unwrap_or_else(|| any_type(alloc, span))
}

/// 返回类型位置上的类型谓词：`value is string` / `asserts value is string` / `asserts value`。
///
/// AIM 的 `TypeAnnotation` 只有 `raw` 文本，而 oxc 把谓词放在独立的 `TSTypePredicate` 变体上
/// —— 按普通类型解析必然失败（`let x: value is string` 不是合法类型），于是落到 `any`。
/// 这里先把文本拆成 `参数名 / asserts / 断言类型`，参数名必须是标识符或 `this`，否则不算谓词。
fn predicate_from_raw<'a>(
    alloc: &'a Allocator,
    text: &str,
    span: Span,
) -> Option<ox::TSType<'a>> {
    let text = text.trim();
    let (asserts, rest) = match text.strip_prefix("asserts ") {
        Some(rest) => (true, rest.trim_start()),
        None => (false, text),
    };
    let (name, asserted_type) = match rest.split_once(" is ") {
        Some((name, asserted_type)) => (name.trim(), Some(asserted_type.trim())),
        // `asserts value` 没有断言类型，只有 `asserts` 修饰时合法。
        None if asserts => (rest, None),
        None => return None,
    };
    let parameter_name = if name == "this" {
        ox::TSTypePredicateName::This(ox::TSThisType { span })
    } else if is_identifier_name(name) {
        ox::TSTypePredicateName::Identifier(oxc_allocator::Box::new_in(
            ox::IdentifierName {
                span,
                name: atom(alloc, name),
            },
            alloc,
        ))
    } else {
        return None;
    };
    let type_annotation = asserted_type
        .filter(|asserted_type| !asserted_type.is_empty())
        .map(|asserted_type| {
            oxc_allocator::Box::new_in(
                ox::TSTypeAnnotation {
                    span,
                    type_annotation: type_from_raw_text(alloc, asserted_type, span),
                },
                alloc,
            )
        });
    Some(ox::TSType::TSTypePredicate(oxc_allocator::Box::new_in(
        ox::TSTypePredicate {
            span,
            parameter_name,
            asserts,
            type_annotation,
        },
        alloc,
    )))
}

/// 先按类型谓词试一次，失败再按普通类型解析。
fn type_from_annotation<'a>(alloc: &'a Allocator, annotation: &aim::TypeAnnotation) -> ox::TSType<'a> {
    predicate_from_raw(alloc, &annotation.raw, annotation.span)
        .unwrap_or_else(|| type_from_raw(alloc, annotation))
}

/// `implements X` 里的那一项。
fn class_implements<'a>(
    alloc: &'a Allocator,
    annotation: &aim::TypeAnnotation,
) -> Option<ox::TSClassImplements<'a>> {
    let raw = annotation.raw.trim();
    if raw.is_empty() {
        return None;
    }
    let source = format!("class __aim_implements implements {raw} {{}}");
    parse_into(alloc, &source, |program| {
        let statement = program.body.into_iter().next()?;
        let ox::Statement::ClassDeclaration(class) = statement else {
            return None;
        };
        class.unbox().implements.into_iter().next()
    })
}

/// `interface I extends X` 里的那一项。
fn interface_heritage<'a>(
    alloc: &'a Allocator,
    annotation: &aim::TypeAnnotation,
) -> Option<ox::TSInterfaceHeritage<'a>> {
    let raw = annotation.raw.trim();
    if raw.is_empty() {
        return None;
    }
    let source = format!("interface __aim_extends extends {raw} {{}}");
    parse_into(alloc, &source, |program| {
        let statement = program.body.into_iter().next()?;
        let ox::Statement::TSInterfaceDeclaration(interface) = statement else {
            return None;
        };
        interface.unbox().extends.into_iter().next()
    })
}

/// 解析一段包装源码，再把需要的节点整体取出来。
///
/// 源码先复制进 arena（`Allocator::alloc_str`），解析结果因此只借用 arena：函数返回后
/// 节点仍然有效，不需要 `CloneIn` 二次搬运。解析报错时返回 `None`，由调用方决定兜底。
/// A property key spelled as text (`"interface"`, `4e4`, `[k]`), parsed back into an expression.
fn parse_key_expression<'a>(alloc: &'a Allocator, source: &str) -> Option<ox::Expression<'a>> {
    parse_into(alloc, &format!("({source});"), |program| {
        let statement = program.body.into_iter().next()?;
        let ox::Statement::ExpressionStatement(statement) = statement else {
            return None;
        };
        Some(statement.unbox().expression)
    })
}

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

fn print_type_annotation<'a>(
    alloc: &'a Allocator,
    annotation: Option<&aim::TypeAnnotation>,
) -> Option<oxc_allocator::Box<'a, ox::TSTypeAnnotation<'a>>> {
    annotation.map(|annotation| {
        oxc_allocator::Box::new_in(
            ox::TSTypeAnnotation {
                span: annotation.span,
                // 返回类型可能带类型谓词（`value is string`），普通类型解析会退化成 `any`。
                type_annotation: type_from_annotation(alloc, annotation),
            },
            alloc,
        )
    })
}

/// oxc 有些位置要的是非可选的 `Box<TSTypeAnnotation>`（索引签名），AIM 那边是 `Option`。
fn print_type_annotation_or_any<'a>(
    alloc: &'a Allocator,
    annotation: Option<&aim::TypeAnnotation>,
    span: Span,
) -> oxc_allocator::Box<'a, ox::TSTypeAnnotation<'a>> {
    print_type_annotation(alloc, annotation).unwrap_or_else(|| {
        oxc_allocator::Box::new_in(
            ox::TSTypeAnnotation {
                span,
                type_annotation: any_type(alloc, span),
            },
            alloc,
        )
    })
}

fn any_type<'a>(alloc: &'a Allocator, span: Span) -> ox::TSType<'a> {
    ox::TSType::TSAnyKeyword(oxc_allocator::Box::new_in(ox::TSAnyKeyword { span }, alloc))
}

/// 函数体：语句在 `print_block` 里还原，指令序言（`Block.directives`）在这一层搬回
/// `ox::FunctionBody.directives`——`BlockStatement` 没有这个槽，`print_block` 也不代劳。
fn print_function_body<'a>(alloc: &'a Allocator, body: &aim::Block) -> ox::FunctionBody<'a> {
    let block = super::statement::print_block(alloc, body);
    let mut directives = oxc_allocator::Vec::new_in(alloc);
    for directive in &body.directives {
        directives.push(print_directive(alloc, directive, block.span));
    }
    ox::FunctionBody {
        span: block.span,
        directives,
        statements: block.body,
    }
}

/// AIM 存的是引号内部的原样文本（`"use strict"` 存 `use strict`）。`oxc_codegen` 打印
/// `Directive.directive` 时自己补一对引号（并挑一个内容里没出现的引号字符），所以原样放回去
/// 就能还原；`expression` 只是配套字段，codegen 不用它定引号。
fn print_directive<'a>(alloc: &'a Allocator, text: &str, span: Span) -> ox::Directive<'a> {
    ox::Directive {
        span,
        expression: ox::StringLiteral {
            span,
            value: atom(alloc, text),
            raw: None,
            lone_surrogates: false,
        },
        directive: atom(alloc, text),
    }
}

fn atom<'a>(alloc: &'a Allocator, value: &str) -> Atom<'a> {
    Atom::from(alloc.alloc_str(value))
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
// ---------------------------------------------------------------------------
// Module declarations — reverse of `frontend::declaration::lower_module_declaration`
// ---------------------------------------------------------------------------

fn export_name<'a>(alloc: &'a Allocator, name: &str) -> ox::ModuleExportName<'a> {
    // A name that is not a valid identifier has to go back as a string literal, because
    // `export { "a-b" }` is legal and `export { a-b }` is not.
    if is_identifier(name) {
        ox::ModuleExportName::IdentifierName(ox::IdentifierName {
            span: Span::default(),
            name: Atom::from(alloc.alloc_str(name)),
        })
    } else {
        ox::ModuleExportName::StringLiteral(ox::StringLiteral {
            span: Span::default(),
            value: Atom::from(alloc.alloc_str(name)),
            raw: None,
            lone_surrogates: false,
        })
    }
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

pub(crate) fn print_module_declaration<'a>(
    alloc: &'a Allocator,
    decl: &aim::ModuleDeclaration,
) -> ox::ModuleDeclaration<'a> {
    match decl {
        aim::ModuleDeclaration::Import(d) => {
            let mut specifiers = oxc_allocator::Vec::new_in(alloc);
            let mut any = false;
            for specifier in &d.specifiers {
                any = true;
                specifiers.push(match specifier {
                    aim::ImportSpecifier::Named { imported, local } => {
                        ox::ImportDeclarationSpecifier::ImportSpecifier(
                            oxc_allocator::Box::new_in(
                                ox::ImportSpecifier {
                                    span: d.span,
                                    imported: export_name(alloc, imported),
                                    local: binding_identifier(alloc, local, d.span),
                                    import_kind: ox::ImportOrExportKind::Value,
                                },
                                alloc,
                            ),
                        )
                    }
                    aim::ImportSpecifier::Default { local } => {
                        ox::ImportDeclarationSpecifier::ImportDefaultSpecifier(
                            oxc_allocator::Box::new_in(
                                ox::ImportDefaultSpecifier {
                                    span: d.span,
                                    local: binding_identifier(alloc, local, d.span),
                                },
                                alloc,
                            ),
                        )
                    }
                    aim::ImportSpecifier::Namespace { local } => {
                        ox::ImportDeclarationSpecifier::ImportNamespaceSpecifier(
                            oxc_allocator::Box::new_in(
                                ox::ImportNamespaceSpecifier {
                                    span: d.span,
                                    local: binding_identifier(alloc, local, d.span),
                                },
                                alloc,
                            ),
                        )
                    }
                });
            }
            ox::ModuleDeclaration::ImportDeclaration(oxc_allocator::Box::new_in(
                ox::ImportDeclaration {
                    span: d.span,
                    specifiers: if any { Some(specifiers) } else { None },
                    source: plain_string(alloc, &d.source, d.span),
                    phase: None,
                    // 没有属性子句时给 `None`；有的话 `with` / `assert` 关键字原样还原。
                    with_clause: if d.with_entries.is_empty() && d.with_keyword.is_none() {
                        None
                    } else {
                        let mut entries = oxc_allocator::Vec::new_in(alloc);
                        for entry in &d.with_entries {
                            entries.push(ox::ImportAttribute {
                                span: entry.span,
                                key: import_attribute_key_ox(alloc, &entry.key, entry.span),
                                value: plain_string(alloc, &entry.value, entry.span),
                            });
                        }
                        Some(oxc_allocator::Box::new_in(
                            ox::WithClause {
                                span: d.span,
                                attributes_keyword: ox::IdentifierName {
                                    span: d.span,
                                    name: atom(
                                        alloc,
                                        d.with_keyword.as_deref().unwrap_or("with"),
                                    ),
                                },
                                with_entries: entries,
                            },
                            alloc,
                        ))
                    },
                    import_kind: if d.is_type_only {
                        ox::ImportOrExportKind::Type
                    } else {
                        ox::ImportOrExportKind::Value
                    },
                },
                alloc,
            ))
        }
        aim::ModuleDeclaration::ExportNamed(d) => {
            let mut specifiers = oxc_allocator::Vec::new_in(alloc);
            for (local, exported) in &d.specifiers {
                specifiers.push(ox::ExportSpecifier {
                    span: d.span,
                    local: export_name(alloc, local),
                    exported: export_name(alloc, exported),
                    export_kind: ox::ImportOrExportKind::Value,
                });
            }
            ox::ModuleDeclaration::ExportNamedDeclaration(oxc_allocator::Box::new_in(
                ox::ExportNamedDeclaration {
                    span: d.span,
                    declaration: d
                        .declaration
                        .as_ref()
                        .map(|inner| print_declaration(alloc, inner)),
                    specifiers,
                    source: d
                        .source
                        .as_ref()
                        .map(|s| plain_string(alloc, s, d.span)),
                    export_kind: ox::ImportOrExportKind::Value,
                    with_clause: None,
                },
                alloc,
            ))
        }
        aim::ModuleDeclaration::ExportDefault(d) => {
            let declaration = match &d.declaration {
                aim::ExportDefaultDeclarationKind::Function(f) => {
                    ox::ExportDefaultDeclarationKind::FunctionDeclaration(oxc_allocator::Box::new_in(
                        print_function_declaration(alloc, f),
                        alloc,
                    ))
                }
                aim::ExportDefaultDeclarationKind::Class(c) => {
                    ox::ExportDefaultDeclarationKind::ClassDeclaration(oxc_allocator::Box::new_in(
                        print_class_declaration(alloc, c),
                        alloc,
                    ))
                }
                aim::ExportDefaultDeclarationKind::Interface(i) => {
                    ox::ExportDefaultDeclarationKind::TSInterfaceDeclaration(
                        oxc_allocator::Box::new_in(print_interface(alloc, i), alloc),
                    )
                }
                aim::ExportDefaultDeclarationKind::Expression(expr) => {
                    // oxc inherits `Expression`'s variants into this enum, so the expression
                    // is re-tagged rather than wrapped.
                    ox::ExportDefaultDeclarationKind::from(
                        super::expression::print_expression(alloc, expr),
                    )
                }
            };
            ox::ModuleDeclaration::ExportDefaultDeclaration(oxc_allocator::Box::new_in(
                ox::ExportDefaultDeclaration {
                    span: d.span,
                    exported: ox::ModuleExportName::IdentifierName(ox::IdentifierName {
                        span: d.span,
                        name: Atom::from("default"),
                    }),
                    declaration,
                },
                alloc,
            ))
        }
        aim::ModuleDeclaration::ExportAll(d) => {
            ox::ModuleDeclaration::ExportAllDeclaration(oxc_allocator::Box::new_in(
                ox::ExportAllDeclaration {
                    span: d.span,
                    exported: d.exported.as_ref().map(|n| export_name(alloc, n)),
                    source: plain_string(alloc, &d.source, d.span),
                    with_clause: None,
                    export_kind: ox::ImportOrExportKind::Value,
                },
                alloc,
            ))
        }
        aim::ModuleDeclaration::TsExportAssignment(d) => {
            ox::ModuleDeclaration::TSExportAssignment(oxc_allocator::Box::new_in(
                ox::TSExportAssignment {
                    span: d.span,
                    expression: super::expression::print_expression(alloc, &d.expression),
                },
                alloc,
            ))
        }
        aim::ModuleDeclaration::TsNamespaceExport(d) => {
            ox::ModuleDeclaration::TSNamespaceExportDeclaration(oxc_allocator::Box::new_in(
                ox::TSNamespaceExportDeclaration {
                    span: d.span,
                    id: ox::IdentifierName {
                        span: d.span,
                        name: Atom::from(alloc.alloc_str(&d.name)),
                    },
                },
                alloc,
            ))
        }
    }
}

/// A string literal with no raw spelling recorded.
/// AIM 的键是裸文本：合法标识符还原成标识符键，其余（原来的字符串键写法）还原成字符串键。
fn import_attribute_key_ox<'a>(
    alloc: &'a Allocator,
    key: &str,
    span: Span,
) -> ox::ImportAttributeKey<'a> {
    if is_identifier_name(key) {
        ox::ImportAttributeKey::Identifier(ox::IdentifierName {
            span,
            name: atom(alloc, key),
        })
    } else {
        ox::ImportAttributeKey::StringLiteral(ox::StringLiteral {
            span,
            value: atom(alloc, key),
            raw: None,
            lone_surrogates: false,
        })
    }
}

fn plain_string<'a>(alloc: &'a Allocator, value: &str, span: Span) -> ox::StringLiteral<'a> {
    ox::StringLiteral {
        span,
        value: Atom::from(alloc.alloc_str(value)),
        raw: None,
        lone_surrogates: false,
    }
}
