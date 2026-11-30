//! oxc `Declaration` (8) and `ClassElement` (5) -> AIM.
//!
//! 类型不结构化建模：`aim::TypeAnnotation` 只带 `{ raw, span }`，而类型节点自己拿不到源文本，
//! 所以每条类型注解的 `raw` 都从 [`LowerCtx`] 里按 span 取源码切片（`ctx.text`）。键与装饰器
//! 的名字同理：AIM 把它们存成裸字符串，取源码拼写才不会在回来时被 codegen 改写。
//!
//! 还没有调用方（`lower_program` 尚未接线），所以本模块先整块放宽 dead_code，与 `node.rs` 一致。
#![allow(dead_code)]

use super::LowerCtx;
use crate::aim::node as aim;
use oxc_ast::ast as ox;
use oxc_span::GetSpan;

// ---------------------------------------------------------------------------
// Declarations (aim::Declaration 的 8 个变体)
// ---------------------------------------------------------------------------

/// Lower one declaration.
///
/// oxc 0.75.1 的 `Declaration` 也是 8 个变体，但与 AIM 不是一一对应：
/// `Using` / `AwaitUsing` 不是独立变体，而是 `VariableDeclaration` 上的
/// `VariableDeclarationKind`（`oxc_ast-0.75.1/src/ast/js.rs:1191`），所以在
/// `VariableDeclaration` 那条分支里拆出 `aim::Declaration::Using`；
/// 反向缺口是 `TSImportEqualsDeclaration`（`import x = require('m')`），AIM 没有对应节点。
pub(crate) fn lower_declaration(
    ctx: &LowerCtx<'_>,
    decl: &ox::Declaration<'_>,
) -> aim::Declaration {
    match decl {
        ox::Declaration::VariableDeclaration(declaration) => {
            let lowered = lower_variable_declaration(ctx, declaration);
            match declaration.kind {
                // `using x = a` / `await using x = a`：AIM 用 `is_await` 区分这两种，所以在这一层
                // 拆成 `Declaration::Using`；`VariableKind::Using`/`AwaitUsing` 留给没有
                // `Declaration::Using` 位置的 `ForInit` / `ForTarget`。
                ox::VariableDeclarationKind::Using => aim::Declaration::Using(aim::UsingDeclaration {
                    declarations: lowered.declarations,
                    is_await: false,
                    span: lowered.span,
                }),
                ox::VariableDeclarationKind::AwaitUsing => {
                    aim::Declaration::Using(aim::UsingDeclaration {
                        declarations: lowered.declarations,
                        is_await: true,
                        span: lowered.span,
                    })
                }
                _ => aim::Declaration::Variable(lowered),
            }
        }
        ox::Declaration::FunctionDeclaration(function) => {
            aim::Declaration::Function(lower_function_declaration(ctx, function))
        }
        ox::Declaration::ClassDeclaration(class) => {
            aim::Declaration::Class(lower_class_declaration(ctx, class))
        }
        ox::Declaration::TSTypeAliasDeclaration(alias) => {
            aim::Declaration::TypeAlias(lower_type_alias(ctx, alias))
        }
        ox::Declaration::TSInterfaceDeclaration(interface) => {
            aim::Declaration::Interface(lower_interface(ctx, interface))
        }
        ox::Declaration::TSEnumDeclaration(enum_declaration) => {
            aim::Declaration::Enum(lower_enum(ctx, enum_declaration))
        }
        ox::Declaration::TSModuleDeclaration(module) => {
            aim::Declaration::Namespace(lower_namespace(ctx, module))
        }
        // AIM 的 8 个变体里没有 import-equals：它既不是 `ModuleDeclaration` 的 4 个节点，也不是
        // 这 8 个之一。硬塞进 `Namespace` 会丢掉 `require` 的语义，所以留成显式缺口。
        ox::Declaration::TSImportEqualsDeclaration(_) => todo!(
            "`import x = require('m')`（oxc TSImportEqualsDeclaration）在 aim::Declaration 里没有位置"
        ),
    }
}

/// A `var`/`let`/`const`/`using` declaration, without the declaration-level split above.
///
/// `pub(crate)`：`for (let i = 0;;)` 与 `for (const x of xs)` 里的变量声明不在 `Declaration`
/// 之下，而是 `aim::ForInit` / `aim::ForTarget` 的直接载荷，`frontend::statement` 通过本函数降低。
pub(crate) fn lower_variable_declaration(
    ctx: &LowerCtx<'_>,
    declaration: &ox::VariableDeclaration<'_>,
) -> aim::VariableDeclaration {
    aim::VariableDeclaration {
        kind: match declaration.kind {
            ox::VariableDeclarationKind::Var => aim::VariableKind::Var,
            ox::VariableDeclarationKind::Let => aim::VariableKind::Let,
            ox::VariableDeclarationKind::Const => aim::VariableKind::Const,
            ox::VariableDeclarationKind::Using => aim::VariableKind::Using,
            ox::VariableDeclarationKind::AwaitUsing => aim::VariableKind::AwaitUsing,
        },
        declarations: declaration
            .declarations
            .iter()
            .map(|declarator| lower_variable_declarator(ctx, declarator))
            .collect(),
        // `declare const x: number`：丢了这一位 codegen 就印不回 `declare`。
        is_declare: declaration.declare,
        span: declaration.span,
    }
}

fn lower_variable_declarator(
    ctx: &LowerCtx<'_>,
    declarator: &ox::VariableDeclarator<'_>,
) -> aim::VariableDeclarator {
    aim::VariableDeclarator {
        binding: lower_binding_pattern(ctx, &declarator.id),
        // oxc 把注解挂在 `id` 这个 `BindingPattern` 上，`VariableDeclarator` 自己不带注解字段。
        type_annotation: declarator
            .id
            .type_annotation
            .as_ref()
            .map(|annotation| lower_type_annotation(ctx, annotation)),
        init: declarator
            .init
            .as_ref()
            .map(|init| super::expression::lower_expression(ctx, init)),
        // `let x!: number` 的 `!`（明确赋值断言）：丢了 codegen 就印不回它。
        definite: declarator.definite,
        span: declarator.span,
    }
}

fn lower_function_declaration(
    ctx: &LowerCtx<'_>,
    function: &ox::Function<'_>,
) -> aim::FunctionDeclaration {
    aim::FunctionDeclaration {
        // `function f(){}` 的 `id` 是 `Some`，`None` 只出现在函数表达式上。
        name: function
            .id
            .as_ref()
            .map(|identifier| identifier.name.to_string())
            .unwrap_or_default(),
        params: lower_parameters(ctx, &function.params),
        return_type: function
            .return_type
            .as_ref()
            .map(|annotation| lower_type_annotation(ctx, annotation)),
        body: function
            .body
            .as_ref()
            .map(|body| lower_function_body(ctx, body)),
        is_async: function.r#async,
        is_generator: function.generator,
        // `function f<T>(...)` 的 `<T>`：`Function.type_parameters`。
        type_parameters: lower_type_parameters(ctx, function.type_parameters.as_deref()),
        // oxc 的 `Function` 没有 `decorators` 字段（装饰器只挂在 `Class` / 类元素 / 参数上），
        // 所以函数声明这一项的 decorators 永远是空的。
        decorators: Vec::new(),
        is_declare: function.declare,
        span: function.span,
    }
}

fn lower_class_declaration(ctx: &LowerCtx<'_>, class: &ox::Class<'_>) -> aim::ClassDeclaration {
    aim::ClassDeclaration {
        name: class
            .id
            .as_ref()
            .map(|identifier| identifier.name.to_string())
            .unwrap_or_default(),
        // `extends` 是表达式（`extends mixin(Base)` 也合法），走表达式族；
        // `super_type_arguments`（`extends Base<T>`）在 AIM 里没有字段。
        extends: class
            .super_class
            .as_ref()
            .map(|extends| super::expression::lower_expression(ctx, extends)),
        implements: class
            .implements
            .iter()
            // `TSClassImplements.span` 正好覆盖 `Base<T>` 这一段（不含 `implements` 关键字）。
            .map(|implementation| type_from_span(ctx, implementation.span()))
            .collect(),
        members: class
            .body
            .body
            .iter()
            .map(|member| lower_class_element(ctx, member))
            .collect(),
        decorators: lower_decorators(ctx, &class.decorators),
        // `class X<T>` 的 `<T>`：`Class.type_parameters`。
        type_parameters: lower_type_parameters(ctx, class.type_parameters.as_deref()),
        is_abstract: class.r#abstract,
        is_declare: class.declare,
        span: class.span,
    }
}

fn lower_type_alias(ctx: &LowerCtx<'_>, alias: &ox::TSTypeAliasDeclaration<'_>) -> aim::TypeAlias {
    aim::TypeAlias {
        name: alias.id.name.to_string(),
        aliased: type_from_span(ctx, alias.type_annotation.span()),
        // `type Pair<T> = ...` 的 `<T>`：`TSTypeAliasDeclaration.type_parameters`。
        type_parameters: lower_type_parameters(ctx, alias.type_parameters.as_deref()),
        // `declare` 在 AIM 里仍没有字段。
        span: alias.span,
    }
}

/// `interface I extends A, B { … }`.
///
/// AIM 用 `ClassElement` 的 5 个变体承载接口成员，而 oxc 的 `TSSignature` 是另一套 5 个变体，
/// 两边只有三项能对上：属性签名 -> `Property`，方法签名 -> `Method`，索引签名 ->
/// `IndexSignature`。`TSCallSignatureDeclaration` / `TSConstructSignatureDeclaration`
/// （`(): void` / `new (): I`）在 AIM 里没有落点，见 `lower_signature`。
fn lower_interface(
    ctx: &LowerCtx<'_>,
    interface: &ox::TSInterfaceDeclaration<'_>,
) -> aim::InterfaceDeclaration {
    aim::InterfaceDeclaration {
        name: interface.id.name.to_string(),
        extends: interface
            .extends
            .iter()
            // `TSInterfaceHeritage.span` 覆盖 `Base<T>` 这一段。
            .map(|heritage| type_from_span(ctx, heritage.span))
            .collect(),
        members: interface
            .body
            .body
            .iter()
            .filter_map(|signature| lower_signature(ctx, signature))
            .collect(),
        // `interface I<T>` 的 `<T>`：`TSInterfaceDeclaration.type_parameters`。
        type_parameters: lower_type_parameters(ctx, interface.type_parameters.as_deref()),
        // `declare` 在 AIM 里仍没有字段。
        span: interface.span,
    }
}

/// One interface member, in the shape `aim::ClassElement` can hold.
fn lower_signature(
    ctx: &LowerCtx<'_>,
    signature: &ox::TSSignature<'_>,
) -> Option<aim::ClassElement> {
    match signature {
        ox::TSSignature::TSPropertySignature(property) => {
            Some(aim::ClassElement::Property(aim::PropertyDefinition {
                key: member_key_name(ctx, &property.key),
                // `[key]: T`：oxc 把「方括号」这件事放在属性节点自己的 `computed` 上，
                // `PropertyKey` 里只有方括号内部那个表达式。
                computed: property.computed,
                type_annotation: property
                    .type_annotation
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                init: None,
                is_static: false,
                readonly: property.readonly,
                accessibility: None,
                optional: property.optional,
                // `TSPropertySignature` 没有 decorators 字段。
                decorators: Vec::new(),
                definite: false,
                is_abstract: false,
                span: property.span,
            }))
        }
        ox::TSSignature::TSMethodSignature(method) => {
            Some(aim::ClassElement::Method(aim::MethodDefinition {
                kind: match method.kind {
                    ox::TSMethodSignatureKind::Method => aim::MethodKind::Method,
                    ox::TSMethodSignatureKind::Get => aim::MethodKind::Get,
                    ox::TSMethodSignatureKind::Set => aim::MethodKind::Set,
                },
                key: member_key_name(ctx, &method.key),
                computed: method.computed,
                params: lower_parameters(ctx, &method.params),
                return_type: method
                    .return_type
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                // `m<T>()`：`TSMethodSignature` 自己带 `type_parameters`（不像类方法要下探 `value`）。
                type_parameters: lower_type_parameters(ctx, method.type_parameters.as_deref()),
                // 接口方法没有函数体：`aim::MethodDefinition.body` 正好是 `Option`。
                body: None,
                is_static: false,
                // `TSMethodSignature` 没有 `abstract` / `async` / `generator` / `accessibility`
                // 字段（类型层成员不写这些修饰符），四项都落成缺省。
                is_abstract: false,
                is_async: false,
                is_generator: false,
                accessibility: None,
                decorators: Vec::new(),
                span: method.span,
            }))
        }
        ox::TSSignature::TSIndexSignature(index) => Some(lower_index_signature(ctx, index)),
        // 调用签名 `(a: T): R` / 构造签名 `new (a: T): R`：AIM 各有一个 `ClassElement` 变体，
        // 参数与返回类型走与其他成员同一套降级函数。`type_parameters` / `this_param` 在 AIM
        // 里没有字段（与 `TSMethodSignature` 一样）。
        ox::TSSignature::TSCallSignatureDeclaration(call) => {
            Some(aim::ClassElement::CallSignature(aim::CallSignature {
                params: lower_parameters(ctx, &call.params),
                return_type: call
                    .return_type
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                span: call.span,
            }))
        }
        ox::TSSignature::TSConstructSignatureDeclaration(construct) => Some(
            aim::ClassElement::ConstructSignature(aim::ConstructSignature {
                params: lower_parameters(ctx, &construct.params),
                return_type: construct
                    .return_type
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                span: construct.span,
            }),
        ),
    }
}

/// `enum E { A, B = 2 }`.
fn lower_enum(
    ctx: &LowerCtx<'_>,
    enum_declaration: &ox::TSEnumDeclaration<'_>,
) -> aim::EnumDeclaration {
    aim::EnumDeclaration {
        name: enum_declaration.id.name.to_string(),
        members: enum_declaration
            .body
            .members
            .iter()
            .map(|member| {
                (
                    enum_member_name(ctx, &member.id),
                    member
                        .initializer
                        .as_ref()
                        .map(|initializer| super::expression::lower_expression(ctx, initializer)),
                )
            })
            .collect(),
        is_const: enum_declaration.r#const,
        // `declare enum` 的 `declare` 在 AIM 里没有字段。
        span: enum_declaration.span,
    }
}

/// `namespace N { … }` / `module "m" { … }` / `declare global { … }`.
fn lower_namespace(
    ctx: &LowerCtx<'_>,
    module: &ox::TSModuleDeclaration<'_>,
) -> aim::NamespaceDeclaration {
    aim::NamespaceDeclaration {
        name: module_name(&module.id),
        body: module
            .body
            .as_ref()
            .map(|body| lower_module_body(ctx, body))
            .unwrap_or_default(),
        // `declare` 关键字：`declare module 'virtual'` 丢了这一位，codegen（按
        // `TSModuleDeclaration.declare` 判）就印不回 `declare`。
        is_declare: module.declare,
        // `module 'x'` 的名字是字符串、`namespace x` 的名字是标识符；`module_name` 只存裸名字，
        // 引号这一层信息落在这里。
        name_is_string: matches!(&module.id, ox::TSModuleDeclarationName::StringLiteral(_)),
        // `namespace` / `module` / `declare global` 的关键字：`module M {}` 与 `namespace M {}`
        // 的名字形态相同（都是标识符），只能靠 oxc 的 `kind` 这一位分开。
        kind: match module.kind {
            ox::TSModuleDeclarationKind::Namespace => aim::NamespaceKind::Namespace,
            ox::TSModuleDeclarationKind::Module => aim::NamespaceKind::Module,
            ox::TSModuleDeclarationKind::Global => aim::NamespaceKind::Global,
        },
        span: module.span,
    }
}

/// The statements a module declaration contains.
fn lower_module_body(
    ctx: &LowerCtx<'_>,
    body: &ox::TSModuleDeclarationBody<'_>,
) -> Vec<aim::Statement> {
    match body {
        ox::TSModuleDeclarationBody::TSModuleBlock(block) => block
            .body
            .iter()
            .map(|statement| super::statement::lower_statement(ctx, statement))
            .collect(),
        // `namespace A.B { … }`：oxc 把它表示成嵌套的 `TSModuleDeclaration`，没有自己的语句
        // 包装类型，所以整段嵌套声明成为本命名空间的唯一一条语句。
        ox::TSModuleDeclarationBody::TSModuleDeclaration(inner) => {
            vec![aim::Statement::Declaration(aim::Declaration::Namespace(
                lower_namespace(ctx, inner),
            ))]
        }
    }
}

fn module_name(name: &ox::TSModuleDeclarationName<'_>) -> String {
    match name {
        // `declare global {}` 没有名字位置，oxc 给的是名为 `global` 的标识符；AIM 照样存
        // `global`，不需要额外处理。
        ox::TSModuleDeclarationName::Identifier(identifier) => identifier.name.to_string(),
        // `module "m" {}` 的名字带引号，AIM 只存名字本身（引号由 backend 按需补）。
        ox::TSModuleDeclarationName::StringLiteral(literal) => literal.value.to_string(),
    }
}

fn enum_member_name(ctx: &LowerCtx<'_>, name: &ox::TSEnumMemberName<'_>) -> String {
    // AIM 的枚举成员是 `(String, Option<Expression>)`：名字不带引号，所以字面量成员取 value。
    match name {
        ox::TSEnumMemberName::Identifier(identifier) => identifier.name.to_string(),
        ox::TSEnumMemberName::String(literal) => literal.value.to_string(),
        ox::TSEnumMemberName::ComputedString(literal) => literal.value.to_string(),
        // 计算模板成员（`` [`A`] ``）没有结构化落点，按源码拼写存（含反引号），backend 侧会
        // 因为不是合法标识符而打成字符串成员名。
        ox::TSEnumMemberName::ComputedTemplateString(template) => {
            ctx.text(template.span()).to_string()
        }
    }
}

// ---------------------------------------------------------------------------
// Class elements (aim::ClassElement 的 5 个变体)
// ---------------------------------------------------------------------------

/// Lower one class element. 5 个变体一一对应。
pub(crate) fn lower_class_element(
    ctx: &LowerCtx<'_>,
    element: &ox::ClassElement<'_>,
) -> aim::ClassElement {
    match element {
        ox::ClassElement::StaticBlock(block) => aim::ClassElement::StaticBlock(aim::StaticBlock {
            body: block
                .body
                .iter()
                .map(|statement| super::statement::lower_statement(ctx, statement))
                .collect(),
            span: block.span,
        }),
        ox::ClassElement::MethodDefinition(method) => {
            aim::ClassElement::Method(aim::MethodDefinition {
                // oxc 的 `Constructor` 就是 `MethodDefinitionKind` 的一个值，与 AIM 的
                // `MethodKind` 同名对应。
                kind: match method.kind {
                    ox::MethodDefinitionKind::Constructor => aim::MethodKind::Constructor,
                    ox::MethodDefinitionKind::Method => aim::MethodKind::Method,
                    ox::MethodDefinitionKind::Get => aim::MethodKind::Get,
                    ox::MethodDefinitionKind::Set => aim::MethodKind::Set,
                },
                key: member_key_name(ctx, &method.key),
                computed: method.computed,
                params: lower_parameters(ctx, &method.value.params),
                return_type: method
                    .value
                    .return_type
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                body: method
                    .value
                    .body
                    .as_ref()
                    .map(|body| lower_function_body(ctx, body)),
                is_static: method.r#static,
                // oxc 的 `MethodDefinition` 没有 `abstract` 字段：`abstract m()` 体现在 `r#type`
                // 上（`MethodDefinitionType::TSAbstractMethodDefinition`），与 codegen 的判定一致。
                is_abstract: method.r#type == ox::MethodDefinitionType::TSAbstractMethodDefinition,
                // `async` / `generator` 挂在 `method.value`（`Function`）上，不在 `MethodDefinition`。
                is_async: method.value.r#async,
                is_generator: method.value.generator,
                accessibility: method.accessibility.as_ref().map(|a| match a {
                    ox::TSAccessibility::Public => aim::Accessibility::Public,
                    ox::TSAccessibility::Protected => aim::Accessibility::Protected,
                    ox::TSAccessibility::Private => aim::Accessibility::Private,
                }),
                // 类方法的 `<T>` 和 `async` / `generator` 一样挂在 `method.value`（`Function`）上，
                // 不在 `MethodDefinition`。
                type_parameters: lower_type_parameters(
                    ctx,
                    method.value.type_parameters.as_deref(),
                ),
                decorators: lower_decorators(ctx, &method.decorators),
                // `override` / `optional` 在 AIM 里没有字段。
                span: method.span,
            })
        }
        ox::ClassElement::PropertyDefinition(property) => {
            aim::ClassElement::Property(aim::PropertyDefinition {
                key: member_key_name(ctx, &property.key),
                computed: property.computed,
                type_annotation: property
                    .type_annotation
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                init: property
                    .value
                    .as_ref()
                    .map(|init| super::expression::lower_expression(ctx, init)),
                is_static: property.r#static,
                readonly: property.readonly,
                accessibility: property.accessibility.map(|a| match a {
                    ox::TSAccessibility::Public => aim::Accessibility::Public,
                    ox::TSAccessibility::Protected => aim::Accessibility::Protected,
                    ox::TSAccessibility::Private => aim::Accessibility::Private,
                }),
                optional: property.optional,
                decorators: lower_decorators(ctx, &property.decorators),
                // `abstract name: string;`：和类方法一样，oxc 不用布尔位，而是
                // `r#type == PropertyDefinitionType::TSAbstractPropertyDefinition`。
                is_abstract: property.r#type
                    == ox::PropertyDefinitionType::TSAbstractPropertyDefinition,
                // `x!: T`：属性上的明确赋值断言。
                definite: property.definite,
                // `declare` / `override` 在 AIM 的 `PropertyDefinition` 里仍没有字段。
                span: property.span,
            })
        }
        ox::ClassElement::AccessorProperty(accessor) => {
            aim::ClassElement::Accessor(aim::AccessorProperty {
                key: member_key_name(ctx, &accessor.key),
                computed: accessor.computed,
                type_annotation: accessor
                    .type_annotation
                    .as_ref()
                    .map(|annotation| lower_type_annotation(ctx, annotation)),
                decorators: lower_decorators(ctx, &accessor.decorators),
                // `static` / `override` / `definite` / `accessibility`，以及 `accessor x = v` 的
                // 初值 `value`，在 AIM 的 `AccessorProperty` 里都没有字段。
                span: accessor.span,
            })
        }
        ox::ClassElement::TSIndexSignature(index) => lower_index_signature(ctx, index),
    }
}

/// `[key: string]: T`，类里和接口里是同一个 oxc 节点。
fn lower_index_signature(
    ctx: &LowerCtx<'_>,
    index: &ox::TSIndexSignature<'_>,
) -> aim::ClassElement {
    // `TSIndexSignature.parameters` 是列表，AIM 只留一项，所以取第一项；一项都没有时 AIM 也没有
    // "空"形态，落成空名字的绑定，backend 侧会改写成 `key`。
    let parameter = index
        .parameters
        .iter()
        .next()
        .map(|name| aim::Parameter {
            binding: aim::BindingPattern::Identifier(name.name.to_string()),
            type_annotation: Some(lower_type_annotation(ctx, &name.type_annotation)),
            default: None,
            rest: false,
            // 索引签名的形参没有参数属性修饰符。
            accessibility: None,
            readonly: false,
            is_override: false,
            optional: false,
            span: name.span,
        })
        .unwrap_or(aim::Parameter {
            binding: aim::BindingPattern::Identifier(String::new()),
            type_annotation: None,
            default: None,
            rest: false,
            accessibility: None,
            readonly: false,
            is_override: false,
            optional: false,
            span: index.span,
        });
    aim::ClassElement::IndexSignature(aim::TsIndexSignature {
        parameter,
        type_annotation: Some(lower_type_annotation(ctx, &index.type_annotation)),
        // `readonly` / `static` 无 AIM 字段。
        span: index.span,
    })
}

// ---------------------------------------------------------------------------
// Shared declaration pieces
// ---------------------------------------------------------------------------

/// Lower a binding pattern.
///
/// `pub(crate)`：参数、`catch` 子句和变量声明符共用这一份；`frontend::statement` 里有它自己的
/// 一份私有实现（`catch` 子句用），两边行为一致。
pub(crate) fn lower_binding_pattern(
    ctx: &LowerCtx<'_>,
    pattern: &ox::BindingPattern<'_>,
) -> aim::BindingPattern {
    match &pattern.kind {
        ox::BindingPatternKind::BindingIdentifier(identifier) => {
            aim::BindingPattern::Identifier(identifier.name.to_string())
        }
        ox::BindingPatternKind::ObjectPattern(object) => {
            aim::BindingPattern::Object(aim::ObjectBinding {
                properties: object
                    .properties
                    .iter()
                    .map(|property| {
                        (
                            binding_key_name(ctx, &property.key),
                            lower_binding_pattern(ctx, &property.value),
                        )
                    })
                    .collect(),
                rest: object
                    .rest
                    .as_ref()
                    .map(|rest| binding_rest_name(&rest.argument)),
                span: object.span,
            })
        }
        ox::BindingPatternKind::ArrayPattern(array) => {
            aim::BindingPattern::Array(aim::ArrayBinding {
                elements: array
                    .elements
                    .iter()
                    .map(|element| {
                        element
                            .as_ref()
                            .map(|element| lower_binding_pattern(ctx, element))
                    })
                    .collect(),
                rest: array
                    .rest
                    .as_ref()
                    .map(|rest| binding_rest_name(&rest.argument)),
                span: array.span,
            })
        }
        // 参数顶层的默认值由 `lower_parameter_pattern` 取走；解构内部的默认值（`{ a = 1 }`）
        // 在 `aim::ObjectBinding` / `aim::ArrayBinding` 里没有位置（只有 key/binding 对）。
        ox::BindingPatternKind::AssignmentPattern(assignment) => {
            aim::BindingPattern::Assignment(aim::BindingAssignment {
                left: Box::new(lower_binding_pattern(ctx, &assignment.left)),
                right: Box::new(super::expression::lower_expression(ctx, &assignment.right)),
                span: assignment.span,
            })
        }
    }
}

/// Lower one formal parameter.
pub(crate) fn lower_parameter(
    ctx: &LowerCtx<'_>,
    parameter: &ox::FormalParameter<'_>,
) -> aim::Parameter {
    aim::Parameter {
        // 构造器参数属性 `constructor(public readonly x: T)`：这三位只在 `FormalParameter` 上，
        // 所以在这里覆盖掉 `lower_parameter_pattern` 的缺省值。
        accessibility: parameter
            .accessibility
            .as_ref()
            .map(|accessibility| match accessibility {
                ox::TSAccessibility::Public => aim::Accessibility::Public,
                ox::TSAccessibility::Protected => aim::Accessibility::Protected,
                ox::TSAccessibility::Private => aim::Accessibility::Private,
            }),
        readonly: parameter.readonly,
        is_override: parameter.r#override,
        ..lower_parameter_pattern(ctx, &parameter.pattern, parameter.span, false)
    }
}

/// 参数的三件信息在 oxc 里分两处：类型注解挂在 `BindingPattern.type_annotation` 上，默认值则是
/// 一个包住绑定式的 `AssignmentPattern`（`x: T = v` 解析成 `AssignmentPattern { left: x: T,
/// right: v }`）。AIM 把两者摊平成 `Parameter` 的两个字段。
fn lower_parameter_pattern(
    ctx: &LowerCtx<'_>,
    pattern: &ox::BindingPattern<'_>,
    span: oxc_span::Span,
    rest: bool,
) -> aim::Parameter {
    let mut type_annotation = pattern
        .type_annotation
        .as_ref()
        .map(|annotation| lower_type_annotation(ctx, annotation));
    let mut default = None;
    let mut binding = pattern;
    if let ox::BindingPatternKind::AssignmentPattern(assignment) = &pattern.kind {
        default = Some(super::expression::lower_expression(ctx, &assignment.right));
        binding = &assignment.left;
        if type_annotation.is_none() {
            type_annotation = assignment
                .left
                .type_annotation
                .as_ref()
                .map(|annotation| lower_type_annotation(ctx, annotation));
        }
    }
    aim::Parameter {
        binding: lower_binding_pattern(ctx, binding),
        type_annotation,
        default,
        rest,
        // 参数属性三位只挂在 `FormalParameter` 上，绑定式降级看不到，`lower_parameter` 会覆盖。
        accessibility: None,
        readonly: false,
        is_override: false,
        optional: binding.optional,
        span,
    }
}

/// `items` 加 `rest` 合起来才是完整的形参表：oxc 把 `...args` 单独放在 `FormalParameters.rest`。
fn lower_parameters(
    ctx: &LowerCtx<'_>,
    parameters: &ox::FormalParameters<'_>,
) -> Vec<aim::Parameter> {
    let mut lowered: Vec<aim::Parameter> = parameters
        .items
        .iter()
        .map(|parameter| lower_parameter(ctx, parameter))
        .collect();
    if let Some(rest) = &parameters.rest {
        lowered.push(lower_parameter_pattern(
            ctx,
            &rest.argument,
            rest.span,
            true,
        ));
    }
    // `...args` 不能带参数属性修饰符，`lower_parameter_pattern` 的缺省值就够。
    lowered
}

/// Lower a type annotation: `span` 是注解自己的区间（含前导 `:`），`raw` 只取类型本身。
pub(crate) fn lower_type_annotation(
    ctx: &LowerCtx<'_>,
    annotation: &ox::TSTypeAnnotation<'_>,
) -> aim::TypeAnnotation {
    aim::TypeAnnotation {
        // 用内层 `TSType` 的 span，`raw` 因此不含前导 `:` 与空格。
        raw: ctx.text(annotation.type_annotation.span()).to_string(),
        span: annotation.span,
    }
}

/// `<T extends U = V>`：五处声明（类型别名 / 函数 / 类 / 接口 / 方法）共用这一套降级。
///
/// 约束与默认值只存源文本切片（`extends` / `=` 关键字不进 AIM）；`in` / `out` / `const`
/// 修饰符（`<in T>`、`<const T>`）在 AIM 的 `TypeParameter` 里没有字段。
fn lower_type_parameters(
    ctx: &LowerCtx<'_>,
    parameters: Option<&ox::TSTypeParameterDeclaration<'_>>,
) -> Vec<aim::TypeParameter> {
    let Some(parameters) = parameters else {
        // oxc 用 `None` 表示"没有泛型"。
        return Vec::new();
    };
    parameters
        .params
        .iter()
        .map(|parameter| aim::TypeParameter {
            name: parameter.name.name.to_string(),
            // `TSType.span()` 只覆盖类型本身（不含 `extends` / `=`）。
            constraint: parameter
                .constraint
                .as_ref()
                .map(|constraint| type_from_span(ctx, constraint.span())),
            default: parameter
                .default
                .as_ref()
                .map(|default| type_from_span(ctx, default.span())),
            span: parameter.span,
        })
        .collect()
}

/// `{ raw, span }` from a span that already covers exactly the type text.
fn type_from_span(ctx: &LowerCtx<'_>, span: oxc_span::Span) -> aim::TypeAnnotation {
    aim::TypeAnnotation {
        raw: ctx.text(span).to_string(),
        span,
    }
}

/// A function body as `aim::Block`.
///
/// 指令序言（`FunctionBody.directives`）的收口在 `statement::lower_function_body`——`Block` 属
/// 语句族，canonical 放那边，声明族与表达式族都只转发，免得三份实现各自漂移（曾经有一份存
/// `Directive.directive`、一份存 `expression.value`）。
fn lower_function_body(ctx: &LowerCtx<'_>, body: &ox::FunctionBody<'_>) -> aim::Block {
    super::statement::lower_function_body(ctx, body)
}

fn lower_decorators(ctx: &LowerCtx<'_>, decorators: &[ox::Decorator<'_>]) -> Vec<aim::Decorator> {
    decorators
        .iter()
        .map(|decorator| lower_decorator(ctx, decorator))
        .collect()
}

/// `@Entry` 是标识符，`@Component({…})` / `@AnimatableExtend(Text)` 是调用。
///
/// AIM 的 `Decorator` 只存名字与实参，所以被调用者的形状只剩文本：标识符就是名字，
/// 成员访问（`@ns.Dec`）按源码拼写存进 `name`，`backend` 侧再拼回表达式。
fn lower_decorator(ctx: &LowerCtx<'_>, decorator: &ox::Decorator<'_>) -> aim::Decorator {
    match &decorator.expression {
        ox::Expression::Identifier(identifier) => aim::Decorator {
            name: identifier.name.to_string(),
            arguments: Vec::new(),
            // `@Entry`：裸标识符，没有被调用。
            is_call: false,
            span: decorator.span,
        },
        ox::Expression::CallExpression(call) => aim::Decorator {
            name: callee_name(ctx, &call.callee),
            arguments: call
                .arguments
                .iter()
                // 展开实参（`...args`）在 `aim::Decorator.arguments`（`Vec<Expression>`）里没有
                // 位置，跳过；常规实参按表达式族降低。
                .filter_map(|argument| {
                    argument
                        .as_expression()
                        .map(|expression| super::expression::lower_expression(ctx, expression))
                })
                .collect(),
            // `@markIt()`：哪怕零实参也是调用。
            is_call: true,
            span: decorator.span,
        },
        // 其余形态（TS 的非空断言、括号等）不做结构化，整段拼写当名字。
        other => aim::Decorator {
            name: ctx.text(other.span()).to_string(),
            arguments: Vec::new(),
            is_call: false,
            span: decorator.span,
        },
    }
}

fn callee_name(ctx: &LowerCtx<'_>, callee: &ox::Expression<'_>) -> String {
    match callee {
        ox::Expression::Identifier(identifier) => identifier.name.to_string(),
        other => ctx.text(other.span()).to_string(),
    }
}

/// The key of an object binding property, as AIM stores it: a bare name.
fn binding_key_name(ctx: &LowerCtx<'_>, key: &ox::PropertyKey<'_>) -> String {
    match key {
        ox::PropertyKey::StaticIdentifier(identifier) => identifier.name.to_string(),
        // 计算键（`{ [k]: x }`）AIM 只能存拼写；与 `frontend::statement` 一致，标识符之外的键
        // 不静默改写，取源码文本。
        other => ctx.text(other.span()).to_string(),
    }
}

fn binding_rest_name(argument: &ox::BindingPattern<'_>) -> String {
    match &argument.kind {
        ox::BindingPatternKind::BindingIdentifier(identifier) => identifier.name.to_string(),
        other => todo!("rest 元素只支持标识符，遇到 {other:?} 需先补节点"),
    }
}

/// The key of a class / interface member, as AIM stores it: a bare `String`.
fn member_key_name(ctx: &LowerCtx<'_>, key: &ox::PropertyKey<'_>) -> String {
    match key {
        ox::PropertyKey::StaticIdentifier(identifier) => identifier.name.to_string(),
        // `#x` 的 `#` 留在字符串里，`backend` 侧据此还原成 `PrivateIdentifier`。
        ox::PropertyKey::PrivateIdentifier(identifier) => format!("#{}", identifier.name),
        // 字符串键、数字键、计算键（`class A { [k]: T }`）：保持源码拼写。
        other => ctx.text(other.span()).to_string(),
    }
}
// ---------------------------------------------------------------------------
// Module declarations (6 variants) — `import` / `export` / `export =`
// ---------------------------------------------------------------------------

/// `ox::ModuleExportName` is `IdentifierName | IdentifierReference | StringLiteral`; AIM
/// stores the spelled name, which is what `aim2es` re-emits.
/// 导入属性的键有两种写法（`type` / `"type"`），AIM 只存文本，两处都取不带引号的内容。
fn import_attribute_key(key: &ox::ImportAttributeKey<'_>) -> String {
    match key {
        ox::ImportAttributeKey::Identifier(identifier) => identifier.name.to_string(),
        ox::ImportAttributeKey::StringLiteral(literal) => literal.value.to_string(),
    }
}

fn module_export_name(name: &ox::ModuleExportName<'_>) -> String {
    match name {
        ox::ModuleExportName::IdentifierName(i) => i.name.to_string(),
        ox::ModuleExportName::IdentifierReference(i) => i.name.to_string(),
        ox::ModuleExportName::StringLiteral(s) => s.value.to_string(),
    }
}

pub(crate) fn lower_module_declaration(
    ctx: &LowerCtx<'_>,
    decl: &ox::ModuleDeclaration<'_>,
) -> aim::ModuleDeclaration {
    match decl {
        ox::ModuleDeclaration::ImportDeclaration(d) => {
            let specifiers = d
                .specifiers
                .as_ref()
                .map(|list| {
                    list.iter()
                        .map(|specifier| match specifier {
                            ox::ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                aim::ImportSpecifier::Named {
                                    imported: module_export_name(&s.imported),
                                    local: s.local.name.to_string(),
                                }
                            }
                            ox::ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                aim::ImportSpecifier::Default {
                                    local: s.local.name.to_string(),
                                }
                            }
                            ox::ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                                aim::ImportSpecifier::Namespace {
                                    local: s.local.name.to_string(),
                                }
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            aim::ModuleDeclaration::Import(aim::ImportDeclaration {
                specifiers,
                source: d.source.value.to_string(),
                is_type_only: matches!(d.import_kind, ox::ImportOrExportKind::Type),
                // `import x from 'y' assert { type: 'json' }`：整段挂在 `with_clause` 上。
                with_entries: d
                    .with_clause
                    .as_ref()
                    .map(|clause| {
                        clause
                            .with_entries
                            .iter()
                            .map(|entry| aim::ImportAttribute {
                                key: import_attribute_key(&entry.key),
                                // 值只存引号内部的内容，引号由 codegen 重新补。
                                value: entry.value.value.to_string(),
                                span: entry.span,
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                // `assert` / `with`：两句关键字印出来不同，所以要单独记。
                with_keyword: d
                    .with_clause
                    .as_ref()
                    .map(|clause| clause.attributes_keyword.name.to_string()),
                span: d.span,
            })
        }
        ox::ModuleDeclaration::ExportNamedDeclaration(d) => {
            let declaration = d
                .declaration
                .as_ref()
                .map(|inner| Box::new(lower_declaration(ctx, inner)));
            let specifiers = d
                .specifiers
                .iter()
                .map(|s| {
                    (
                        module_export_name(&s.local),
                        module_export_name(&s.exported),
                    )
                })
                .collect();
            aim::ModuleDeclaration::ExportNamed(aim::ExportNamedDeclaration {
                declaration,
                specifiers,
                source: d.source.as_ref().map(|s| s.value.to_string()),
                span: d.span,
            })
        }
        ox::ModuleDeclaration::ExportDefaultDeclaration(d) => {
            let declaration = match &d.declaration {
                ox::ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    aim::ExportDefaultDeclarationKind::Function(Box::new(
                        lower_function_declaration(ctx, f),
                    ))
                }
                ox::ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                    aim::ExportDefaultDeclarationKind::Class(Box::new(lower_class_declaration(
                        ctx, c,
                    )))
                }
                ox::ExportDefaultDeclarationKind::TSInterfaceDeclaration(i) => {
                    aim::ExportDefaultDeclarationKind::Interface(Box::new(lower_interface(ctx, i)))
                }
                other => aim::ExportDefaultDeclarationKind::Expression(
                    super::expression::lower_expression(ctx, other.to_expression()),
                ),
            };
            aim::ModuleDeclaration::ExportDefault(aim::ExportDefaultDeclaration {
                declaration,
                span: d.span,
            })
        }
        ox::ModuleDeclaration::ExportAllDeclaration(d) => {
            aim::ModuleDeclaration::ExportAll(aim::ExportAllDeclaration {
                source: d.source.value.to_string(),
                exported: d.exported.as_ref().map(module_export_name),
                span: d.span,
            })
        }
        ox::ModuleDeclaration::TSExportAssignment(d) => {
            aim::ModuleDeclaration::TsExportAssignment(aim::TsExportAssignment {
                expression: super::expression::lower_expression(ctx, &d.expression),
                span: d.span,
            })
        }
        ox::ModuleDeclaration::TSNamespaceExportDeclaration(d) => {
            aim::ModuleDeclaration::TsNamespaceExport(aim::TsNamespaceExportDeclaration {
                name: d.id.name.to_string(),
                span: d.span,
            })
        }
    }
}
