//! The class-level rules.
//!
//! `r_visit_class` owns the `@Component` struct surface, the lifecycle members and
//! the `extends` rules. `checker/dispatch.rs` forwards `visit_class` to it.
//!
//! Split out of `ets_checker.rs`; the rules themselves are unchanged.

use super::super::*;

impl Checker<'_> {
    /// A decorated field and a method with the same name: `@State sdkState` and `sdkState()`.
    /// The state field lowers to a `get`/`set` pair, so the runtime keeps a value where the call
    /// site expects a function (`sdkState is not callable`, 2026-11-12).
    ///
    /// The reference reports `Duplicate identifier` once per declaration, at each name.
    /// Measured on `fixtures/member-collision` (7:18 the field, 9:11 the method).
    pub(in crate::build::stage::ets_checker) fn r_visit_class<'a>(&mut self, class: &Class<'a>) {
        // `const A = class { … }`: 类字面量，参考侧锚在 `class` 关键字
        // （`fixtures/arkts-prototype-and-class-literal` 的 7:19）。
        if self.lints && class.id.is_none() {
            // 匿名 `struct {}` 经 mask 后也是一个无 id 的 class，但它不是类字面量：参考侧对它
            // 报 10905232/10905238/10905337，不报 10605050（`fixtures/struct-unnamed`）。
            // `parser_view` 是等长改写：`class.span.start` 处就是原文的 `struct` 关键字。
            // 匿名 struct 的 class span 从它第一个装饰器的 `@` 开始（实测 AT=0、
            // tail="@Entry\n@Component\nst"），单看 span 起点认不出 struct，所以直接问文件。
            let declared_as_struct = has_anonymous_struct(self.source);
            if !declared_as_struct {
                self.push(
                    "ERROR",
                    "10605050",
                    class.span.start as usize,
                    "Class literals are not supported (arkts-no-class-literals)".to_string(),
                );
            }
        }
        let previous_class = self.current_class.clone();
        if let Some(id) = &class.id {
            self.current_class = Some(id.name.to_string());
            // `10905114`: a `@Builder` method outside a struct, anchored at the decorator's name
            // (measured 2:4 of `fixtures/ui-builder-scope`).
            if !self.structs.contains(id.name.as_str()) {
                for element in &class.body.body {
                    let ClassElement::MethodDefinition(method) = element else {
                        continue;
                    };
                    for decorator in &method.decorators {
                        if let Expression::Identifier(name) = &decorator.expression {
                            if name.name.as_str() == "Builder" {
                                self.push(
                                    "ERROR",
                                    "10905114",
                                    decorator.span.start as usize + 1,
                                    "Use the '@Builder' decorator only in the global scope or in a struct."
                                        .to_string(),
                                );
                            }
                        }
                    }
                }
            }
        }
        // `@Entry` is what makes the page-level and body-level rules apply to this structure.
        let entry = class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(name) if name.name.as_str() == "Entry"
            )
        });
        let component = class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(name) if name.name.as_str() == "Component"
            )
        });
        // A `@ComponentV2` struct is a struct too: its V1-decorator complaint is `10905339`, and
        // `10905337` must not answer for it (`fixtures/ui-v1-decorator-in-v2`).
        let v2 = class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(name) if name.name.as_str() == "ComponentV2"
            )
        });
        // `struct` 在 AST 里也是一个 class：源码上写的是 `struct` 时不算「装饰器用错地方」，
        // 那条由 struct 自己的检查给出（`fixtures/ui-struct-without-component`）。
        // `class.span` 从装饰器起算，`@CustomDialog struct X` 的文本是 `@` 开头，按前缀判会漏；
        // 名字落在 `struct_names` 里的也算（`fixtures/link-call-site` 的 `@CustomDialog struct
        // LinkDialog` 里 `@Link` 是合法的，参考侧无诊断）。
        let declared_as_struct = self
            .source
            .get(class.span.start as usize..)
            .is_some_and(|rest| rest.trim_start().starts_with("struct "))
            || class
                .id
                .as_ref()
                .is_some_and(|id| self.structs.contains(id.name.as_str()));
        // `constant_define.js:488` 的 `COMPONENT_LIFECYCLE_MEMBER_DECORATOR` 八条
        // （`@ComponentInit` `@ComponentAppear` `@ComponentBuilt` `@ComponentAttach`
        // `@ComponentDetach` `@ComponentReuse` `@ComponentRecycle` `@ComponentDisappear`）。
        // 两个消费者都在 `validate_ui_syntax.js`：
        //
        // * `validateStructDecorator`（:44459）：**不在 struct 里**时，八条中任何一条报
        //   `10905337`，锚在装饰器名的 TS `pos`（`@` 的后一位）。
        // * `checkComponentReuseSyntax`（:18240）→ `handleLifecycleDecorator`（:70965）：
        //   struct 的**方法**上，除 `@ComponentReuse` 外的七条只要有形参就报 `10905371`；
        //   `@ComponentReuse` 在 `@Component` struct 里，形参不是唯一的
        //   `Record`/`Object`/`ESObject`/`object` 就报 `10905369`。
        //
        // 后两条的锚是 TypeScript 的 `o.name.pos` —— 上一个 token 的末尾（含 trivia），不是名字
        // 自己的起点：装饰器独占一行时，报出来的位置落在**装饰器行的行末**。这条口径由
        // `lifecycle_method_anchor` 复现。
        if self.lints {
            // 名字只从 `@Name` / `@Name(...)` 两种形状取：参考侧的守卫是
            // `isDecorator(t.parent) || (isCallExpression(t.parent) && isDecorator(t.parent.parent))`，
            // `@ns.Name` 因此不在其中。
            fn lifecycle_decorator_name<'e>(expression: &'e Expression<'_>) -> Option<&'e str> {
                match expression {
                    Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                    Expression::CallExpression(call) => match &call.callee {
                        Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                        _ => None,
                    },
                    _ => None,
                }
            }
            // 常量表按 `getDecoratorName` 的输出形态带 `@`（`process_struct_componentV2.js:14793`
            // 只剥调用实参，保留 `@`）；AST 侧拿到的是标识符文本，所以拆前缀比。
            fn is_lifecycle_decorator(name: &str) -> bool {
                crate::build::stage::pre_define::COMPONENT_LIFECYCLE_MEMBER_DECORATOR
                    .iter()
                    .any(|entry| entry.strip_prefix('@') == Some(name))
            }
            // TS 的 `parameters.length` 把 rest 也算一个形参。
            fn lifecycle_parameter_count(method: &MethodDefinition<'_>) -> usize {
                let parameters = &method.value.params;
                parameters.items.len() + usize::from(parameters.rest.is_some())
            }
            // `checkComponentV1Reuse`（:70461）合上 `checkParamsMethod`（:70613）：形参个数不是 1，
            // 或那一个形参的**语法**类型标注不是 `Record`/`Object`/`ESObject`/`object`。泛型实参
            // 不参与判定（参考侧只看 `typeName`），checker 也不参与（`getText()` 是语法文本）。
            fn lifecycle_reuse_parameter_is_wrong(method: &MethodDefinition<'_>) -> bool {
                let parameters = &method.value.params;
                if lifecycle_parameter_count(method) != 1 {
                    // 只有「有形参」才会进这条分支，所以「不是 1」就是多于 1。
                    return true;
                }
                let annotation = match parameters.items.first() {
                    Some(parameter) => parameter.pattern.type_annotation.as_ref(),
                    None => parameters
                        .rest
                        .as_ref()
                        .and_then(|rest| rest.argument.type_annotation.as_ref()),
                };
                let Some(annotation) = annotation else {
                    return true;
                };
                match &annotation.type_annotation {
                    TSType::TSTypeReference(reference) => !matches!(
                        &reference.type_name,
                        TSTypeName::IdentifierReference(identifier)
                            if matches!(
                                identifier.name.as_str(),
                                "Record" | "Object" | "ESObject" | "object"
                            )
                    ),
                    // 小写 `object` 是关键字（`SyntaxKind.ObjectKeyword`），不是类型引用。
                    TSType::TSObjectKeyword(_) => false,
                    _ => true,
                }
            }
            // `o.name.pos`：上一个 token 的末尾。装饰器 / 修饰符与方法名之间只有空白时，从名字
            // 起点回退空白即可复现（注释场景回退到注释末尾，仍然一致；非 ASCII 空白会偏）。
            fn lifecycle_method_anchor(source: &str, method: &MethodDefinition<'_>) -> usize {
                let bytes = source.as_bytes();
                let mut anchor = method.key.span().start as usize;
                while anchor > 0 && bytes.get(anchor - 1).is_some_and(u8::is_ascii_whitespace) {
                    anchor -= 1;
                }
                anchor
            }
            for element in &class.body.body {
                let decorators = match element {
                    ClassElement::MethodDefinition(method) => &method.decorators,
                    ClassElement::PropertyDefinition(property) => &property.decorators,
                    _ => continue,
                };
                for decorator in decorators {
                    let Some(bare) = lifecycle_decorator_name(&decorator.expression) else {
                        continue;
                    };
                    if !is_lifecycle_decorator(bare) {
                        continue;
                    }
                    if !declared_as_struct {
                        // 参考侧这一支不问宿主节点种类（`checkDecorator` 只看「这个标识符是不是
                        // 装饰器表达式」），属性与方法是同一条。
                        self.push(
                            "ERROR",
                            "10905337",
                            decorator.span.start as usize + 1,
                            format!("The '@{bare}' decorator can only be used with 'struct'."),
                        );
                        continue;
                    }
                    let ClassElement::MethodDefinition(method) = element else {
                        continue;
                    };
                    // 守卫 `t.name && isIdentifier(t.name)` 说的是 **struct** 的名字：匿名 struct
                    // 一条 10905369 / 10905371 都不报。
                    if class.id.is_none() {
                        continue;
                    }
                    if bare == "ComponentReuse" {
                        // V2 的 `10905370` 是同一个 `if/else` 链的另一支，不在本段范围内：
                        // 这里只走 V1（`@Component`），无 `@Component` 的 struct 一条都不报。
                        if component && lifecycle_reuse_parameter_is_wrong(method) {
                            let anchor = lifecycle_method_anchor(self.source, method);
                            self.push(
                                "ERROR",
                                "10905369",
                                anchor,
                                "In a struct decorated with '@Component', the function decorated \
                                 with '@ComponentReuse' should have only one input parameter of \
                                 the following type: Record<string, Object | null | undefined>."
                                    .to_string(),
                            );
                        }
                        continue;
                    }
                    if lifecycle_parameter_count(method) > 0 {
                        let anchor = lifecycle_method_anchor(self.source, method);
                        self.push(
                            "ERROR",
                            "10905371",
                            anchor,
                            format!(
                                "Methods decorated with '@{bare}' cannot have input parameters."
                            ),
                        );
                    }
                }
            }
        }
        // @Builder 的方法体里只能写 UI 语法（10905209，锚在语句开头，实测
        // fixtures/builder-dollar-ref 6:5 的 let）。这里走 AST 的 FunctionBody，
        // 纯文本 pass 无法判定方法体的边界。
        if self.lints && declared_as_struct {
            for element in &class.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                // 方法与成员一样，不能叠多个内建装饰器（10905121，锚在第一个装饰器的 @，
                // 实测 fixtures/method-two-decorators 4:3 的 @Builder @Styles）。
                // 多个状态装饰器的情形归 10905302，两者不重叠。
                if self.lints && method.decorators.len() > 1 {
                    const BUILTIN: [&str; 20] = [
                        "Builder",
                        "Styles",
                        "BuilderParam",
                        "LocalBuilder",
                        "Extend",
                        "AnimatableExtend",
                        "Watch",
                        "Track",
                        "Require",
                        "State",
                        "Prop",
                        "Link",
                        "Provide",
                        "Consume",
                        "ObjectLink",
                        "StorageLink",
                        "StorageProp",
                        "LocalStorageLink",
                        "LocalStorageProp",
                        "Computed",
                    ];
                    let names: Vec<&str> = method
                        .decorators
                        .iter()
                        .filter_map(|decorator| match &decorator.expression {
                            Expression::Identifier(name) => Some(name.name.as_str()),
                            _ => None,
                        })
                        .collect();
                    let all_builtin =
                        !names.is_empty() && names.iter().all(|name| BUILTIN.contains(name));
                    let states = names
                        .iter()
                        .filter(|name| {
                            matches!(
                                **name,
                                "State"
                                    | "Prop"
                                    | "Link"
                                    | "Provide"
                                    | "Consume"
                                    | "ObjectLink"
                                    | "StorageLink"
                                    | "StorageProp"
                                    | "LocalStorageLink"
                                    | "LocalStorageProp"
                            )
                        })
                        .count();
                    if all_builtin && states < 2 {
                        if let Some(first) = method.decorators.first() {
                            // @LocalBuilder 在场时参考侧报的是不带 "built-in" 的那条
                            // （10905125，实测 fixtures/localbuilder-two-decorators 4:3）；
                            // 其余内建组合走 10905121（fixtures/method-two-decorators）。
                            let local_builder = names.contains(&"LocalBuilder");
                            let (code, message) = if local_builder {
                                (
                                    "10905125",
                                    "The member property or method can not be decorated by multiple decorators.",
                                )
                            } else {
                                (
                                    "10905121",
                                    "The member property or method can not be decorated by multiple built-in decorators.",
                                )
                            };
                            self.push(
                                "ERROR",
                                code,
                                first.span.start as usize,
                                message.to_string(),
                            );
                        }
                    }
                }
                let is_builder = method.decorators.iter().any(|decorator| {
                    matches!(
                        &decorator.expression,
                        Expression::Identifier(name) if name.name.as_str() == "Builder"
                    )
                });
                if !is_builder {
                    continue;
                }
                let Some(body) = &method.value.body else {
                    continue;
                };
                for statement in &body.statements {
                    // 变量声明与 return 都不是 UI 语法（fixtures/builder-dollar-ref 的 6:5
                    // 是 let，fixtures/builder-with-return 的 6:5 是 return）。
                    let span_start = match statement {
                        oxc_ast::ast::Statement::VariableDeclaration(declaration) => {
                            declaration.span.start
                        }
                        oxc_ast::ast::Statement::ReturnStatement(statement) => statement.span.start,
                        _ => continue,
                    };
                    self.push(
                        "ERROR",
                        "10905209",
                        span_start as usize,
                        "Only UI component syntax can be written here.".to_string(),
                    );
                }
            }
        }
        if self.lints && !component && !v2 && !declared_as_struct {
            // `10905337`: a state decorator belongs to a `struct`, and this class is not one
            // (measured 2:4 of `fixtures/ui-decorator-on-class`, at the decorator's name).
            for element in &class.body.body {
                let ClassElement::PropertyDefinition(property) = element else {
                    continue;
                };
                for decorator in &property.decorators {
                    let Expression::Identifier(name) = &decorator.expression else {
                        continue;
                    };
                    // Measured for `@State`, `@Prop`, `@Link` and `@Provide`, each with its own name
                    // in the message (`fixtures/ui-state-decorator-on-class`).
                    if !matches!(name.name.as_str(), "State" | "Prop" | "Link" | "Provide") {
                        continue;
                    }
                    self.push(
                        "ERROR",
                        "10905337",
                        name.span.start as usize,
                        format!(
                            "The '@{}' decorator can only be used with 'struct'.",
                            name.name
                        ),
                    );
                }
            }
        }
        if self.lints {
            // `validate_ui_syntax`: a `@Component` struct needs exactly one `build` method,
            // reported at the struct name (`fixtures/ui-build-method`: 10905103, 2:8). The masked
            // view turns `struct X` into `class X`, so the test is a decorated class without one.
            if component {
                let builds = class
                    .body
                    .body
                    .iter()
                    .filter(|element| {
                        matches!(
                            element,
                            ClassElement::MethodDefinition(method)
                                if method.key.static_name().as_deref() == Some("build")
                        )
                    })
                    .count();
                if builds != 1 {
                    if let Some(id) = &class.id {
                        self.push(
                            "ERROR",
                            "10905103",
                            id.span.start as usize,
                            format!(
                                "The struct '{}' must have at least and at most one 'build' method.",
                                id.name
                            ),
                        );
                    }
                }
            }
        }

        let base = self.data_fields.len();
        if self.lints {
            let mut fields: Vec<(String, u32)> = Vec::new();
            let mut methods: Vec<(String, u32)> = Vec::new();
            for element in &class.body.body {
                match element {
                    ClassElement::PropertyDefinition(property)
                        if !property.decorators.is_empty() =>
                    {
                        if let PropertyKey::StaticIdentifier(ident) = &property.key {
                            fields.push((ident.name.to_string(), ident.span.start));
                        }
                    }
                    ClassElement::MethodDefinition(method)
                        if method.kind == MethodDefinitionKind::Method =>
                    {
                        if let PropertyKey::StaticIdentifier(ident) = &method.key {
                            methods.push((ident.name.to_string(), ident.span.start));
                        }
                    }
                    _ => {}
                }
            }
            // The call-site rule needs the types as the reference prints them.
            for element in &class.body.body {
                if let ClassElement::PropertyDefinition(property) = element {
                    if property.decorators.is_empty() {
                        continue;
                    }
                    let (PropertyKey::StaticIdentifier(ident), Some(annotation)) =
                        (&property.key, &property.type_annotation)
                    else {
                        continue;
                    };
                    if let Some(primitive) = primitive_name(&annotation.type_annotation) {
                        let display = match primitive {
                            "number" => "Number",
                            "string" => "String",
                            _ => "Boolean",
                        };
                        self.data_fields.push((ident.name.to_string(), display));
                        self.every_data_field
                            .push((ident.name.to_string(), display));
                    }
                }
            }
            for (name, field_start) in &fields {
                let Some((_, method_start)) = methods.iter().find(|(method, _)| method == name)
                else {
                    continue;
                };
                let message = format!("Duplicate identifier '{name}'.");
                self.push("ERROR", "10505001", *field_start as usize, message.clone());
                self.push("ERROR", "10505001", *method_start as usize, message);
            }
        } else {
            // A file that carries no lints still walks; the call-site stack stays empty.
        }

        // `10905209` / `10905210`: the body of an `@Entry` component's `build`. A declaration
        // statement is not UI syntax, and the body needs exactly one root node — measured as
        // 5:5 for the declaration and 12:12 for two roots (`fixtures/ui-build-statements`,
        // `fixtures/ui-build-roots`).
        if self.lints && (entry || component) {
            for element in &class.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                if method.key.static_name().as_deref() != Some("build") {
                    continue;
                }
                let from = method.span.start as usize;
                let Some(brace) = self.source[from..].find('{').map(|at| from + at) else {
                    continue;
                };
                let Some(body) = build_body(self.source, brace) else {
                    continue;
                };
                let brace_end = body.brace + 1 + body.span_len;
                for offset in &body.declarations {
                    self.push(
                        "ERROR",
                        "10905209",
                        *offset,
                        "Only UI component syntax can be written here.".to_string(),
                    );
                }
                let builders: std::collections::HashSet<String> = class
                    .body
                    .body
                    .iter()
                    .filter_map(|element| {
                        let ClassElement::MethodDefinition(method) = element else {
                            return None;
                        };
                        let builder = method.decorators.iter().any(|decorator| {
                            matches!(
                                &decorator.expression,
                                Expression::Identifier(name) if name.name.as_str() == "Builder"
                            )
                        });
                        if !builder {
                            return None;
                        }
                        method.key.static_name().map(|name| name.to_string())
                    })
                    .collect();
                for (offset, quoted) in
                    non_component_statements(self.source, (body.brace, brace_end), &builders)
                {
                    self.push(
                        "ERROR",
                        "10905204",
                        offset,
                        format!("'{quoted}' does not meet UI component syntax."),
                    );
                }
                // 三条 UI 体规则读的是 `build()` 体的结构，而 `parser_view` 把这个体清空
                // 了：结构只能从 [`UiView`] 的树里读。视图解析不了就不产这三条诊断
                // （文本版已拆除，2026-11-30）。
                let ui_allocator = Allocator::default();
                let ui = self.ui_syntax_view().cloned();
                let ui_program = ui
                    .as_ref()
                    .and_then(|view| parse_ui(&view.text, &ui_allocator));
                let ui_tree = match (&ui, &ui_program) {
                    (Some(view), Some(program)) => Some((view, program)),
                    _ => None,
                };
                let known = known_components();
                {
                    // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
                    let restricted: Vec<(usize, String, String)> = match ui_tree {
                        Some((view, program)) => restricted_children_violations(
                            program,
                            view,
                            (body.brace, brace_end),
                            &known,
                        ),
                        None => Vec::new(),
                    };
                    for (offset, parent, allowed) in restricted {
                        self.push(
                            "ERROR",
                            "10905219",
                            offset,
                            format!(
                                "The component '{parent}' can only have the child component '{allowed}'."
                            ),
                        );
                    }
                }
                // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
                let nested: Vec<(usize, String, String)> = match ui_tree {
                    Some((view, program)) => {
                        nesting_violations(program, view, (body.brace, brace_end))
                    }
                    None => Vec::new(),
                };
                for (offset, child, allowed) in nested {
                    self.push(
                        "ERROR",
                        "10905201",
                        offset,
                        format!(
                            "The '{child}' component can only be nested in the '{allowed}' parent component."
                        ),
                    );
                }
                // 文本版已拆除（2026-11-30）：视图造不出时这条规则不产诊断，只走 AST。
                let attributes: Vec<(usize, String, String)> = match ui_tree {
                    Some((view, program)) => {
                        attribute_violations(program, view, (body.brace, brace_end))
                    }
                    None => Vec::new(),
                };
                for (offset, attribute, type_name) in attributes {
                    if self.style_names.contains(&attribute) || is_extend_style(&attribute) {
                        continue;
                    }
                    self.push(
                        "ERROR",
                        "10505001",
                        offset,
                        trace_rule(
                            "L9446",
                            format!("Property '{attribute}' does not exist on type '{type_name}'."),
                        ),
                    );
                }
                for statement in &body.statements {
                    // `10905202`: a `Button` whose label argument is a string (or a `$r`/`Resource`
                    // call) cannot also carry children. Reported at the `Button`
                    // (measured 6:7 of `fixtures/ui-button-label`); the call is looked for
                    // anywhere in the statement, since a nested component is not a top-level one.
                    for offset in button_label_with_children(self.source, *statement) {
                        self.push(
                            "ERROR",
                            "10905202",
                            offset,
                            "The Button component with a label parameter can not have any child."
                                .to_string(),
                        );
                    }
                }
                // `build()` 整个包在 `if (…) { … }` 里是允许的写法：根节点在分支内部，参考侧
                // 不报（`fixtures/proxy-node-item` 的 `if (this.appConfig.proxyCardSize === …)`）。
                // 语句切分在这里把一个 if 块数成多段，所以条件写进一份看作单节点。
                let conditional_root = body.statements.first().is_some_and(|(start, _)| {
                    let text = self.source[*start..].trim_start();
                    text.starts_with("if ") || text.starts_with("if(")
                });
                // 空 `build() {}` 不报：参考侧只判「多于一个根节点」
                // （`fixtures/visual-page` 的 golden 为空）。
                if body.nodes > 1 && !conditional_root {
                    self.push(
                        "ERROR",
                        "10905210",
                        // The reference anchors one character past the `{` (measured 4:12 on
                        // `fixtures/ui-build-roots`, where the `{` itself is column 11).
                        body.brace + 1,
                        "In an '@Entry' decorated component, the 'build' method can have only one root node, which must be a container component."
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_class(self, class);
        self.current_class = previous_class;
        self.data_fields.truncate(base);
    }
}
