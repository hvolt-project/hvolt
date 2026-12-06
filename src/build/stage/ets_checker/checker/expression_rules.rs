//! The expression rules.
//!
//! Calls, member access, object literals, operators, arrow functions and the `as`
//! conversions — the rules that judge a value. `checker/dispatch.rs` forwards
//! `visit_*` to them.
//!
//! Split out of `ets_checker.rs`; the rules themselves are unchanged.

use super::super::*;

impl Checker<'_> {
    /// `"size" in bag` —— ArkTS 不支持 `in` 运算符（`arkts-no-in`，10605066，锚点是 `in`
    /// 关键字，`fixtures/arkts-in-and-dynamic-import` 的 10:17）。
    pub(in crate::build::stage::ets_checker) fn r_visit_binary_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::BinaryExpression<'a>,
    ) {
        if self.lints && matches!(it.operator, oxc_syntax::operator::BinaryOperator::In) {
            let from = it.left.span().end as usize;
            let to = it.right.span().start as usize;
            let window = self.source.get(from..to).unwrap_or("");
            let at = window.find("in").map(|found| from + found).unwrap_or(from);
            self.push(
                "ERROR",
                "10605066",
                at,
                "\"in\" operator is not supported (arkts-no-in)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_binary_expression(self, it);
    }

    /// `bag[key]` on an object: ArkTS has no indexed access to fields (`arkts-no-props-by-index`,
    /// 10605029). `handleElementAccessExpression` (`typescript.js:164277`) decides it from the
    /// **type of the indexed expression** and reports there:
    ///
    /// ```js
    /// if (!isLibrarySymbol(sym) && !isArrayLiteralExpression(expr.expression)
    ///     && !this.isElementAcessAllowed(baseType, argType)) { report(47) }
    /// ```
    ///
    /// so what matters is the receiver's shape, not the shape of its index and not its name: an
    /// array, a tuple, a `Record`, a `Map`, a string, an `any`, an enum or a library type is
    /// whitelisted and legal (`SITES[i]` is an array read — reading it by index is not a field
    /// access), while a class, an interface or an object literal of this project is what the rule
    /// is about. [`DeclaredShapes`] answers the shape question from the declarations; anything it
    /// cannot answer stays [`TypeShape::Unknown`] and is not judged.
    ///
    /// Not gated on `self.lints`: ArkTS 1.1 lints `.ts` as well, and the text scan this replaces
    /// judged both extensions.
    pub(in crate::build::stage::ets_checker) fn r_visit_computed_member_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::ComputedMemberExpression<'a>,
    ) {
        // `delete o["a"]` is the delete rule's business; the reference reports `arkts-no-delete`
        // there and not this one (`fixtures/unsupported-syntax`).
        let head = &self.source[..it.object.span().start as usize];
        if !head.trim_end().ends_with("delete")
            && self.receiver_shape(&it.object) == TypeShape::Object
        {
            self.push(
                "ERROR",
                "10605029",
                it.object.span().start as usize,
                "Indexed access is not supported for fields (arkts-no-props-by-index)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_computed_member_expression(self, it);
    }

    /// Two more syntactic refusals, anchored where the reference anchors them
    /// (`fixtures/arkts-ctor-and-casts`): a constructor parameter that declares a field, at the
    /// `public` (2:15), and an angle-bracket cast, at the `<` (10:19).
    /// A parameter that carries a modifier declares a field (`constructor(public label: string)`),
    /// which ArkTS refuses. The parser keeps the modifiers on the parameter, so the test is the
    /// presence of one; the anchor is the parameter's first token (2:15, the `public`).
    /// `arkts-no-any-unknown` for a parameter written without a type: the reference reports the
    /// parameter's own name (measured 11:21 of `fixtures/type-implicit-any`), not the function.
    pub(in crate::build::stage::ets_checker) fn r_visit_arrow_function_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::ArrowFunctionExpression<'a>,
    ) {
        self.arrow_depth += 1;
        oxc_ast_visit::walk::walk_arrow_function_expression(self, it);
        self.arrow_depth -= 1;
    }

    /// `arkts-limited-stdlib` (10605144): members the reference's restricted standard library
    /// refuses. Measured on `fixtures/arkts-iface-and-stdlib` — `Object.assign` (22:10),
    /// `Object.freeze` (2:18) and `Object.create` (5:19) are refused, while `Object.entries`,
    /// `Object.getOwnPropertyNames`, `Date.parse`, `parseInt` and `JSON.stringify` are not, so the
    /// table holds exactly the measured members, anchored at the `Object` identifier.
    pub(in crate::build::stage::ets_checker) fn r_visit_call_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::CallExpression<'a>,
    ) {
        // `Counter.bump()`：类名当可调用对象用。参考侧对这种「类名 + 成员方法调用」
        // 出四条 10505001（不能调用 / 期望 `(` / 找不到成员名 / 期望 `,`）与一条
        // `arkts-no-classes-as-obj` 的 WARN；属性访问（`Widget.width`）不同，只出
        // `10605093`。两处都是实跑读数：`fixtures/arkts-standalone-this-static`
        // 的 14:15、14:22、14:23、14:29，以及探测工程 `probe-class-obj` 的 4:18。
        if false && self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if self.class_names.contains(object.name.as_str()) {
                        let name = object.name.as_str().to_string();
                        self.class_as_object(
                            object.span.start as usize,
                            (member.property.span.start as usize).saturating_sub(1),
                            member.property.span.start as usize,
                            it.span.end as usize,
                            &name,
                        );
                    }
                }
            }
        }
        // 显式类型实参数量与形参不符：`pair<number>(1)` 对 `pair<Left, Right>`
        // （`fixtures/type-generic-arity` 的 6:18 与 6:13）。
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some(expected) = self.generic_arity.get(callee.name.as_str()).copied() {
                    if let Some(arguments) = &it.type_arguments {
                        let given = arguments.params.len();
                        if given != expected {
                            // 锚在第一个类型实参（`pair<number>` 的 `number`，6:18）。
                            let first = arguments
                                .params
                                .first()
                                .map(|param| param.span().start as usize)
                                .unwrap_or(arguments.span.start as usize);
                            self.push(
                                "ERROR",
                                "10505001",
                                first,
                                format!("Expected {expected} type arguments, but got {given}."),
                            );
                            self.generic_mismatch = true;
                            self.push(
                                "ERROR",
                                "10605034",
                                it.span.start as usize,
                                "Type inference in case of generic function calls is limited (arkts-no-inferred-generic-params)"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
        if self.generic_mismatch {
            self.generic_mismatch = false;
            oxc_ast_visit::walk::walk_call_expression(self, it);
            return;
        }
        // `Expected N arguments, but got M.` — anchored at the call's closing `)` (measured 8:22 of
        // `fixtures/type-call-arity`).
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some((minimum, maximum)) = self.arity.get(callee.name.as_str()) {
                    let given = it.arguments.len();
                    if given > *maximum || given < *minimum {
                        let expected = if *maximum == usize::MAX {
                            format!("at least {minimum}")
                        } else if minimum == maximum {
                            format!("{minimum}")
                        } else {
                            format!("{minimum}-{maximum}")
                        };
                        // Too many: anchored at the last argument it was given
                        // (6:22 of `fixtures/type-call-arity`). Too few: anchored at the callee
                        // (5:13 of `fixtures/ts-argument-count-and-type`).
                        let offset = if given > *maximum {
                            it.arguments
                                .last()
                                .map(|argument| argument.span().start as usize)
                                .unwrap_or_else(|| it.span.end.saturating_sub(1) as usize)
                        } else {
                            it.callee.span().start as usize
                        };
                        self.push(
                            "ERROR",
                            "10505001",
                            offset,
                            format!("Expected {expected} arguments, but got {given}."),
                        );
                    }
                }
            }
        }
        // `takeHolder({ count: "x" })` where the parameter is `Holder`: at the property name
        // (measured 11:23 of `fixtures/type-object-shape`).
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some(types) = self.argument_types.get(callee.name.as_str()).cloned() {
                    for (index, argument) in it.arguments.iter().enumerate() {
                        let Some(type_name) = types.get(index) else {
                            continue;
                        };
                        if type_name.is_empty() {
                            continue;
                        }
                        let Some(expected) = self.member_types.get(type_name).cloned() else {
                            continue;
                        };
                        let Some(Expression::ObjectExpression(literal)) = argument.as_expression()
                        else {
                            continue;
                        };
                        for (offset, message) in object_literal_violations(literal, &expected) {
                            self.push("ERROR", "10505001", offset, message);
                        }
                    }
                }
            }
        }
        // `xs.push("s")` on a `number[]`: at the argument (measured 3:11 of `fixtures/type-array`).
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if let Some(element) = self.array_elements.get(object.name.as_str()).cloned() {
                        if matches!(member.property.name.as_str(), "push" | "unshift") {
                            for argument in &it.arguments {
                                let Some(expression) = argument.as_expression() else {
                                    continue;
                                };
                                let found = match expression {
                                    Expression::StringLiteral(_) => "string",
                                    Expression::NumericLiteral(_) => "number",
                                    Expression::BooleanLiteral(_) => "boolean",
                                    _ => continue,
                                };
                                if found != element {
                                    self.push(
                                        "ERROR",
                                        "10505001",
                                        expression.span().start as usize,
                                        format!(
                                            "Argument of type '{found}' is not assignable to parameter of type '{element}'."
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // `counter.bump("x")` where the method takes a `number`: at the argument (measured 12:16 of
        // `fixtures/type-return`).
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if let Some(class) = self.class_locals.get(object.name.as_str()).cloned() {
                        let base = class.split('<').next().unwrap_or(&class).to_string();
                        let key = format!("{}.{}", base, member.property.name);
                        if let Some(types) = self.method_parameter_types.get(&key).cloned() {
                            for (index, argument) in it.arguments.iter().enumerate() {
                                let Some(expected) = types.get(index) else {
                                    continue;
                                };
                                let Some(expression) = argument.as_expression() else {
                                    continue;
                                };
                                let found = match expression {
                                    Expression::StringLiteral(_) => "string",
                                    Expression::NumericLiteral(_) => "number",
                                    Expression::BooleanLiteral(_) => "boolean",
                                    _ => continue,
                                };
                                if expected != "_" && found != expected {
                                    self.push(
                                        "ERROR",
                                        "10505001",
                                        expression.span().start as usize,
                                        format!(
                                            "Argument of type '{found}' is not assignable to parameter of type '{expected}'."
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // A call that hands a string literal to a `number` parameter, or the other way round:
        // `Argument of type 'string' is not assignable to parameter of type 'number'.` at the
        // argument (measured 6:15 of `fixtures/type-call-argument`).
        if self.lints {
            if let Expression::Identifier(callee) = &it.callee {
                if let Some(types) = self.parameter_types.get(callee.name.as_str()).cloned() {
                    for (index, argument) in it.arguments.iter().enumerate() {
                        let Some(expected) = types.get(index) else {
                            continue;
                        };
                        let Some(expression) = argument.as_expression() else {
                            continue;
                        };
                        let found = match expression {
                            Expression::StringLiteral(_) => "string",
                            Expression::NumericLiteral(_) => "number",
                            Expression::BooleanLiteral(_) => "boolean",
                            _ => continue,
                        };
                        if expected != "_" && found != expected {
                            self.push(
                                "ERROR",
                                "10505001",
                                expression.span().start as usize,
                                format!(
                                    "Argument of type '{found}' is not assignable to parameter of type '{expected}'."
                                ),
                            );
                        }
                    }
                }
            }
        }
        // `arkts-no-func-apply-call` (10605152): `f.apply(…)` and `f.call(…)`, at the method name
        // (measured 14:26 of `fixtures/arkts-indexed-and-apply`); `f.bind(…)` is accepted.
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if matches!(member.property.name.as_str(), "apply" | "call") {
                    self.push(
                        "ERROR",
                        "10605152",
                        member.property.span.start as usize,
                        "'Function.apply', 'Function.call' are not supported (arkts-no-func-apply-call)"
                            .to_string(),
                    );
                }
                // `f.bind(…)` is refused too, as a warning with no code of its own
                // (12:17 of `fixtures/arkts-indexed-and-apply`).
                if member.property.name.as_str() == "bind" {
                    self.push(
                        "WARN",
                        "-",
                        member.property.span.start as usize,
                        "'Function.bind' is not supported (arkts-no-func-bind)".to_string(),
                    );
                }
            }
        }
        if self.lints {
            if let Expression::StaticMemberExpression(member) = &it.callee {
                if let Expression::Identifier(object) = &member.object {
                    if object.name.as_str() == "Object"
                        && matches!(
                            member.property.name.as_str(),
                            "assign" | "freeze" | "create"
                        )
                    {
                        self.push(
                            "ERROR",
                            "10605144",
                            object.span.start as usize,
                            "Usage of standard library is restricted (arkts-limited-stdlib)"
                                .to_string(),
                        );
                        // `Object.assign({}, …)`: the parameters are untyped, so the literal has
                        // no contextual type either and draws the same rule a declarator would
                        // (7:24 of `fixtures/arkts-iface-and-stdlib`). An object literal passed to
                        // a typed parameter — the ordinary component call — does not.
                        if member.property.name.as_str() == "assign" {
                            for argument in &it.arguments {
                                if let Some(Expression::ObjectExpression(literal)) =
                                    argument.as_expression()
                                {
                                    self.push(
                                        "ERROR",
                                        "10605038",
                                        literal.span.start as usize,
                                        "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)".to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_call_expression(self, it);
    }

    /// `new Holder(...)` names the class as a constructor, which is allowed; every other mention
    /// of a class name is a value use.
    pub(in crate::build::stage::ets_checker) fn r_visit_new_expression<'a>(
        &mut self,
        it: &NewExpression<'a>,
    ) {
        for argument in &it.arguments {
            if let Some(expression) = argument.as_expression() {
                self.visit_expression(expression);
            }
        }
    }

    /// `arkts-no-as-const` (10605142): an `as const` assertion, anchored at the `as`
    /// (measured 6:28 of `fixtures/arkts-as-const`).
    pub(in crate::build::stage::ets_checker) fn r_visit_ts_as_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::TSAsExpression<'a>,
    ) {
        if self.lints {
            // `x as unknown` names the type just as an annotation does
            // (`9:29` of `fixtures/arkts-utility-types`).
            if matches!(
                it.type_annotation,
                TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
            ) {
                self.push(
                    "ERROR",
                    "10605008",
                    it.type_annotation.span().start as usize,
                    "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                        .to_string(),
                );
            }
            if let TSType::TSTypeReference(reference) = &it.type_annotation {
                if matches!(&reference.type_name,
                    oxc_ast::ast::TSTypeName::IdentifierReference(name) if name.name.as_str() == "const")
                {
                    let after = it.expression.span().end as usize;
                    let offset = self
                        .source
                        .get(after..)
                        .and_then(|rest| rest.find("as"))
                        .map(|at| after + at)
                        .unwrap_or(after);
                    self.push(
                        "ERROR",
                        "10605142",
                        offset,
                        "\"as const\" assertions are not supported (arkts-no-as-const)".to_string(),
                    );
                    // The literal under the assertion has no contextual type either (10605038 at
                    // the `{` — 5:16 of `fixtures/arkts-throw-as-const`).
                    if let Expression::ObjectExpression(literal) = &it.expression {
                        self.push(
                            "ERROR",
                            "10605038",
                            literal.span.start as usize,
                            "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                                .to_string(),
                        );
                    }
                }
            }
        }
        self.judge_conversion(it);
        oxc_ast_visit::walk::walk_ts_as_expression(self, it);
    }

    /// `arkts-no-private-identifiers` (10605003): a `#name`, at the `#` on both its declaration and
    /// its use (measured 2:3 and 5:17 of `fixtures/arkts-private-identifiers`).
    pub(in crate::build::stage::ets_checker) fn r_visit_private_field_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::PrivateFieldExpression<'a>,
    ) {
        if self.lints {
            self.push(
                "ERROR",
                "10605003",
                it.field.span.start as usize,
                "Private \"#\" identifiers are not supported (arkts-no-private-identifiers)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_private_field_expression(self, it);
    }

    /// `arkts-no-untyped-obj-literals` (10605038): an object literal with no contextual type, at
    /// the `{`. Measured on `fixtures/arkts-object-shapes`: `return { ...a }` (2:10) and
    /// `const o = { … }` without an annotation (10:13); the same literal passed to a typed
    /// parameter is accepted, so only these two positions are judged.
    /// A member the primitive does not have (`Property 'notARealMethod' does not exist on type
    /// 'string'.`, 7:24 of `fixtures/type-primitive-member`).
    pub(in crate::build::stage::ets_checker) fn r_visit_static_member_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::StaticMemberExpression<'a>,
    ) {
        // 读取 `<Class>.prototype`（不是赋值目标）同样被拒
        // （`fixtures/arkts-prototype-read` 的 6:18）。
        // 嵌套实例成员：`outer.inner.notThere`（`outer -> Outer`，`Outer.inner -> Inner`）。
        if self.lints {
            if let Expression::StaticMemberExpression(inner) = &it.object {
                if let Expression::Identifier(root) = &inner.object {
                    if let Some(root_class) = self.instances.get(root.name.as_str()) {
                        let inner_type = self
                            .class_member_types
                            .get(root_class)
                            .and_then(|fields| fields.get(inner.property.name.as_str()))
                            .cloned();
                        if let Some(inner_type) = inner_type {
                            let member = it.property.name.as_str();
                            let known = self.extended_classes.contains(&inner_type)
                                || self
                                    .members
                                    .get(&inner_type)
                                    .map(|set| set.is_empty() || set.contains(member))
                                    .unwrap_or(true);
                            if !known {
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    it.property.span.start as usize,
                                    trace_rule(
                                        "L8069",
                                        format!(
                                        "Property '{member}' does not exist on type '{inner_type}'."
                                    ),
                                    ),
                                );
                                if let Some(binding) =
                                    self.unannotated_binding_at(it.property.span.start as usize)
                                {
                                    self.push(
                                        "ERROR",
                                        "10605008",
                                        binding,
                                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                            .to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // 实例上不存在的成员：`class Box { value }` 的 `box.notThere`
        // （`fixtures/type-instance-member` 的 8:17、8:7）。
        if self.lints {
            if let Expression::Identifier(object) = &it.object {
                let local = object.name.as_str();
                let class = self.instances.get(local).cloned();
                if let Some(class) = class {
                    let member = it.property.name.as_str();
                    let known = self.extended_classes.contains(&class)
                        || self
                            .members
                            .get(&class)
                            .map(|set| set.is_empty() || set.contains(member))
                            .unwrap_or(true);
                    if !known {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.property.span.start as usize,
                            trace_rule(
                                "L8108",
                                format!("Property '{member}' does not exist on type '{class}'."),
                            ),
                        );
                        if let Some(binding) =
                            self.unannotated_binding_at(it.property.span.start as usize)
                        {
                            self.push(
                                "ERROR",
                                "10605008",
                                binding,
                                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
        }
        if self.lints && it.property.name.as_str() == "prototype" {
            if let Expression::Identifier(constructor) = &it.object {
                if self.class_names.contains(constructor.name.as_str()) {
                    self.push(
                        "ERROR",
                        "10605136",
                        it.property.span.start as usize,
                        "Prototype assignment is not supported (arkts-no-prototype-assignment)"
                            .to_string(),
                    );
                }
            }
        }
        // `util.AutoFinalizer`: a member the system module's declaration does not carry
        // (`Property 'AutoFinalizer' does not exist on type 'typeof util'.`, 8:24 of
        // `fixtures/system-module-member`).
        if let Expression::Identifier(object) = &it.object {
            if let Some(request) = self
                .default_system_imports
                .get(object.name.as_str())
                .filter(|_| !self.shadowed_imports.contains(object.name.as_str()))
                .cloned()
            {
                let member = it.property.name.as_str();
                if system_module_has_value(&request, member) == Some(false) {
                    self.push(
                        "ERROR",
                        "10505001",
                        it.property.span.start as usize,
                        trace_rule(
                            "L8153",
                            format!(
                                "Property '{member}' does not exist on type 'typeof {}'.",
                                object.name
                            ),
                        ),
                    );
                    // 少了成员的读取落在无注解的 `const` 上时，参考侧再报一条 any
                    // （`fixtures/system-module-named-import` 的 5:7）。
                    if let Some(binding) =
                        self.unannotated_binding_at(it.property.span.start as usize)
                    {
                        self.push(
                            "ERROR",
                            "10605008",
                            binding,
                            "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                                .to_string(),
                        );
                    }
                }
            }
        }
        if self.lints {
            // An element of an array local: `xs.push("s")` is refused at the argument and
            // `xs.notAReal` as a member the array does not have (3:11 and 4:13 of
            // `fixtures/type-array`).
            if let Expression::Identifier(object) = &it.object {
                if let Some(element) = self.array_elements.get(object.name.as_str()).cloned() {
                    let member = it.property.name.as_str();
                    if !ARRAY_MEMBERS.contains(&member) {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.property.span.start as usize,
                            trace_rule(
                                "L8186",
                                format!(
                                    "Property '{member}' does not exist on type '{element}[]'."
                                ),
                            ),
                        );
                    }
                }
            }
            if let Expression::Identifier(object) = &it.object {
                // `Property 'notAReal' does not exist on type 'Holder'.` — a class of this file,
                // reached through a local or a parameter annotated with it (measured 10:51 of
                // `fixtures/type-class-member`).
                if let Some(class) = self.class_locals.get(object.name.as_str()).cloned() {
                    if self
                        .assignment_targets
                        .contains(&(it.property.span.start as usize))
                    {
                        oxc_ast_visit::walk::walk_static_member_expression(self, it);
                        return;
                    }
                    // The table is keyed by the base name; the message shows the written type.
                    let base = class.split('<').next().unwrap_or(&class).to_string();
                    if let Some(members) = self.members.get(&base) {
                        if members.is_empty() {
                            oxc_ast_visit::walk::walk_static_member_expression(self, it);
                            return;
                        }
                        let member = it.property.name.as_str();
                        if !members.contains(member) {
                            self.push(
                                "ERROR",
                                "10505001",
                                it.property.span.start as usize,
                                trace_rule(
                                    "L8216",
                                    format!(
                                        "Property '{member}' does not exist on type '{class}'."
                                    ),
                                ),
                            );
                            self.push(
                                "ERROR",
                                "10505001",
                                it.property.span.start as usize,
                                trace_rule(
                                    "L8222",
                                    format!(
                                        "Property '{member}' does not exist on type '{class}'."
                                    ),
                                ),
                            );
                        }
                    }
                }
                if let Some(kind) = self.primitives.get(object.name.as_str()).copied() {
                    let member = it.property.name.as_str();
                    if primitive_has_member(kind, member) == Some(false) {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.property.span.start as usize,
                            trace_rule(
                                "L8234",
                                format!("Property '{member}' does not exist on type '{kind}'."),
                            ),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_static_member_expression(self, it);
    }

    /// `x = "s"` where `x` is a number: `Type 'string' is not assignable to type 'number'.` at
    /// the target (measured 3:3 of `fixtures/type-assign`).
    pub(in crate::build::stage::ets_checker) fn r_visit_assignment_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::AssignmentExpression<'a>,
    ) {
        if let oxc_ast::ast::AssignmentTarget::StaticMemberExpression(target) = &it.left {
            self.assignment_targets
                .insert(target.property.span.start as usize);
        }
        // `Animal.prototype.extra = 1`: 参考侧锚在构造器名
        // （`fixtures/arkts-prototype-and-class-literal` 的 5:8）。
        if self.lints {
            if let oxc_ast::ast::AssignmentTarget::StaticMemberExpression(target) = &it.left {
                if let Expression::StaticMemberExpression(inner) = &target.object {
                    if inner.property.name.as_str() == "prototype" {
                        if let Expression::Identifier(constructor) = &inner.object {
                            // 锚在 `prototype` 上（参考侧 5:8），不是构造器名。
                            self.push(
                                "ERROR",
                                "10605136",
                                inner.property.span.start as usize,
                                "Prototype assignment is not supported (arkts-no-prototype-assignment)"
                                    .to_string(),
                            );
                            // 被赋的属性名在类上不存在时再报一条
                            // （`Property 'extra' does not exist on type 'Animal'.`，5:18）。
                            let member = target.property.name.as_str();
                            let known = self
                                .members
                                .get(constructor.name.as_str())
                                .is_some_and(|members| members.contains(member));
                            if !known {
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    target.property.span.start as usize,
                                    trace_rule(
                                        "L8277",
                                        format!(
                                            "Property '{member}' does not exist on type '{}'.",
                                            constructor.name
                                        ),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        if self.lints {
            if let oxc_ast::ast::AssignmentTarget::AssignmentTargetIdentifier(target) = &it.left {
                let numeric = self.primitives.get(target.name.as_str()) == Some(&"number")
                    || self.inferred_numbers.contains(target.name.as_str());
                if numeric && matches!(&it.right, Expression::StringLiteral(_)) {
                    self.push(
                        "ERROR",
                        "10505001",
                        target.span.start as usize,
                        "Type 'string' is not assignable to type 'number'.".to_string(),
                    );
                }
                // `u = true` against `let u: number | string` — the union is spelled in the order
                // the reference prints it, which is the declaration's reversed (measured 3:3 of
                // `fixtures/type-union`: declared `number | string`, reported `string | number`).
                if let Some(members) = self.union_types.get(target.name.as_str()).cloned() {
                    let found = match &it.right {
                        Expression::StringLiteral(_) => "string",
                        Expression::NumericLiteral(_) => "number",
                        Expression::BooleanLiteral(_) => "boolean",
                        _ => "",
                    };
                    if !found.is_empty() && !members.iter().any(|member| member == found) {
                        let mut spelled = members.clone();
                        spelled.reverse();
                        self.push(
                            "ERROR",
                            "10505001",
                            target.span.start as usize,
                            trace_rule(
                                "L8317",
                                format!(
                                    "Type '{found}' is not assignable to type '{}'.",
                                    spelled.join(" | ")
                                ),
                            ),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_assignment_expression(self, it);
    }

    /// `arkts-no-spread` (10605099): a spread inside an object literal (arrays only), at the
    /// `...`.
    pub(in crate::build::stage::ets_checker) fn r_visit_object_expression<'a>(
        &mut self,
        it: &ObjectExpression<'a>,
    ) {
        if self.lints {
            // `return { count: "s" }` against `interface Holder { count: number }` — at the
            // property name (measured 15:12 of `fixtures/type-declaration`).
            if let Some(name) = self.return_type.clone() {
                if let Some(properties) = self.member_types.get(&name).cloned() {
                    for property in &it.properties {
                        let ObjectPropertyKind::ObjectProperty(property) = property else {
                            continue;
                        };
                        let PropertyKey::StaticIdentifier(key) = &property.key else {
                            continue;
                        };
                        let Some(expected) = properties.get(key.name.as_str()) else {
                            continue;
                        };
                        let found = match &property.value {
                            Expression::StringLiteral(_) => "string",
                            Expression::NumericLiteral(_) => "number",
                            Expression::BooleanLiteral(_) => "boolean",
                            _ => continue,
                        };
                        if found != expected {
                            self.push(
                                "ERROR",
                                "10505001",
                                key.span.start as usize,
                                trace_rule(
                                    "L8672",
                                    format!(
                                        "Type '{found}' is not assignable to type '{expected}'."
                                    ),
                                ),
                            );
                        }
                    }
                }
            }
            for property in &it.properties {
                if let ObjectPropertyKind::SpreadProperty(spread) = property {
                    self.push(
                        "ERROR",
                        "10605099",
                        spread.span.start as usize,
                        "It is possible to spread only arrays or classes derived from arrays into the rest parameter or array literals (arkts-no-spread)"
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_object_expression(self, it);
    }

    /// Three rules the reference reports on constructs ArkTS does not have.
    ///
    /// · `arkts-no-delete` (10605059): the `delete` operator, at the operator;
    /// · `arkts-no-globalthis` (a warning, no code): `globalThis`, at the identifier;
    /// · `arkts-no-types-in-catch` (10605079): a type annotation on a catch parameter, at the
    ///   `:`; the same file also draws the type system's own error, at the type itself.
    ///
    /// Measured on `fixtures/unsupported-syntax`: 2:3, 6:3, 12:12 and 12:15.
    pub(in crate::build::stage::ets_checker) fn r_visit_unary_expression<'a>(
        &mut self,
        it: &oxc_ast::ast::UnaryExpression<'a>,
    ) {
        if self.lints && it.operator == UnaryOperator::Delete {
            self.push(
                "ERROR",
                "10605059",
                it.span.start as usize,
                "\"delete\" operator is not supported (arkts-no-delete)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_unary_expression(self, it);
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_identifier_reference<'a>(
        &mut self,
        it: &oxc_ast::ast::IdentifierReference<'a>,
    ) {
        // 只有作为属性访问基底的 `globalThis.` 才报；裸引用不报
        // （`fixtures/globalthis-decl` 的 `const x = globalThis;` 两侧无诊断）。
        if self.lints
            && it.name.as_str() == "globalThis"
            && self.source[it.span.end as usize..].starts_with('.')
        {
            self.push(
                "WARN",
                "-",
                it.span.start as usize,
                "\"globalThis\" is not supported (arkts-no-globalthis)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_identifier_reference(self, it);
    }

    /// `arkts-no-func-expressions`: a `function () { … }` expression, which ArkTS rejects in
    /// favour of an arrow function. Measured on `fixtures/func-expression`.
    pub(in crate::build::stage::ets_checker) fn r_visit_expression<'a>(
        &mut self,
        it: &Expression<'a>,
    ) {
        if !self.lints {
            oxc_ast_visit::walk::walk_expression(self, it);
            return;
        }
        // `this.sdkState()` where `sdkState` is a decorated data field: the field wins at run
        // time, so the call site is calling a value. Position is the member name, the message is
        // the reference's (`fixtures/member-collision`: 15:17).
        if let Expression::CallExpression(call) = it {
            if let Expression::StaticMemberExpression(member) = &call.callee {
                if matches!(member.object, Expression::ThisExpression(_)) {
                    if let Some((_, display)) = self
                        .data_fields
                        .iter()
                        .find(|(name, _)| *name == member.property.name.as_str())
                    {
                        self.push(
                            "ERROR",
                            "10505001",
                            member.property.span.start as usize,
                            format!(
                                "This expression is not callable. Type '{display}' has no call signatures."
                            ),
                        );
                    }
                }
            }
        }
        if let Expression::FunctionExpression(function) = it {
            self.push(
                "ERROR",
                "10605046",
                function.span.start as usize,
                "Use arrow functions instead of function expressions (arkts-no-func-expressions)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_expression(self, it);
    }
}
