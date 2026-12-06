//! The class-member rules.
//!
//! `r_visit_property_definition` judges decorated fields, `#private` identifiers, and
//! the literal-to-declared-type assignability slice. `checker/dispatch.rs` forwards
//! `visit_property_definition` to it.
//!
//! Split out of `ets_checker.rs`; the rules themselves are unchanged.

use super::super::*;

impl Checker<'_> {
    /// The assignability slice: a property whose declared type and literal initialiser disagree.
    pub(in crate::build::stage::ets_checker) fn r_visit_property_definition<'a>(
        &mut self,
        it: &PropertyDefinition<'a>,
    ) {
        self.judge_array_initializer(it.type_annotation.as_deref(), it.value.as_ref());
        // `arkts-no-private-identifiers` (10605003): a `#name` field, at the `#`
        // (measured 2:3 of `fixtures/arkts-private-identifiers`).
        if self.lints {
            if let PropertyKey::PrivateIdentifier(name) = &it.key {
                self.push(
                    "ERROR",
                    "10605003",
                    name.span.start as usize,
                    "Private \"#\" identifiers are not supported (arkts-no-private-identifiers)"
                        .to_string(),
                );
            }
        }
        if self.lints {
            // A field whose annotation names an interface and whose initialiser is an object
            // literal: judged like a declaration (`fixtures/type-field-shape`: 8:10).
            if let Some(annotation) = &it.type_annotation {
                if let TSType::TSTypeReference(reference) = &annotation.type_annotation {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                        &reference.type_name
                    {
                        let spelled = type_name.name.to_string();
                        if let Some(expected) = self.member_types.get(&spelled).cloned() {
                            if let Some(Expression::ObjectExpression(literal)) = &it.value {
                                let anchor = it.key.span().start as usize;
                                self.judge_literal(&spelled, &expected, literal, anchor);
                            }
                        }
                    }
                }
            }
            // `10905313`: a `static` field of a struct cannot carry a built-in decorator
            // (measured 4:3 of `fixtures/ui-static-state`, at the decorator).
            let in_struct = self
                .current_class
                .as_ref()
                .is_some_and(|class| self.structs.contains(class));
            // `10905337` (`The '@Prop' decorator can only be used with 'struct'.`) answers a
            // built-in decorator on a plain class instead, so the struct-only rules below stay
            // out of that case (`fixtures/ui-state-decorator-on-class`).
            // `10905308`：`@State` 一类装饰器不能持有 `forbiddenUseStateType` 那 24 个控制器 /
            // 绘制对象。判据与消息原文在
            // `src/build/stage/process_component_member.rs::member_rules`：
            //   * `FORBIDDEN_USE_STATE_TYPE` = `lib/component_map.js`@2990 的 24 个名字；
            //   * `forbidden_use_state_type_error` = `checkDecoratorIsForbidden`@13135
            //     → `validateForbiddenUseStateType`@40629；
            //   * `@Watch` / `@Require` 的短路在判据函数里（参考侧 `[ @Watch, @Require ]
            //     .includes(u)` 为真时整条不看），这里不重复。
            // 锚在属性名上：参考侧 `pos: e.getStart()`，`e` 是属性名标识符。
            // 类型只在「类型引用 + 标识符」这一种形状下给出（参考侧
            // `isTypeReferenceNode(e.type) && isIdentifier(e.type.typeName)`）：`Scroller` 给
            // `Some`，`Scroller | undefined` / `Array<Scroller>` / `number` 一律 `None`。
            if in_struct && !it.decorators.is_empty() {
                let written: Vec<String> = it
                    .decorators
                    .iter()
                    .map(|decorator| {
                        self.source[decorator.span.start as usize..decorator.span.end as usize]
                            .to_string()
                    })
                    .collect();
                let declared = match &it.type_annotation {
                    Some(annotation) => match &annotation.type_annotation {
                        TSType::TSTypeReference(reference) => match &reference.type_name {
                            TSTypeName::IdentifierReference(name) => Some(name.name.as_str()),
                            _ => None,
                        },
                        _ => None,
                    },
                    None => None,
                };
                let property = match &it.key {
                    PropertyKey::StaticIdentifier(key) => Some(key.name.as_str()),
                    _ => None,
                };
                if let Some(property) = property {
                    if let Some((code, message)) =
                        super::super::super::process_component_member::member_rules::
                            forbidden_use_state_type_error(&written, property, declared)
                    {
                        self.push("ERROR", code, it.key.span().start as usize, message);
                    }
                }
            }
            if !it.decorators.is_empty() && it.r#static && in_struct {
                if let Some(decorator) = it.decorators.first() {
                    self.push(
                        "ERROR",
                        "10905313",
                        decorator.span.start as usize,
                        "The static variable of struct cannot be used together with built-in decorators."
                            .to_string(),
                    );
                }
            }
            // `10905304`: `@Link` takes no default value (measured 6:9 of `fixtures/ui-static-state`,
            // at the property name).
            let link = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "Link")
            });
            if link && it.value.is_some() && in_struct {
                self.push(
                    "ERROR",
                    "10905304",
                    it.key.span().start as usize,
                    "The '@Link' property cannot be specified a default value.".to_string(),
                );
            }
            // `10905301`: `@Watch('name')` has to name a method of the struct (measured 4:17 of
            // `fixtures/ui-watch-name`, at the string).
            for decorator in &it.decorators {
                let Expression::CallExpression(call) = &decorator.expression else {
                    continue;
                };
                let Expression::Identifier(callee) = &call.callee else {
                    continue;
                };
                if callee.name.as_str() != "Watch" {
                    continue;
                }
                let Some(argument) = call.arguments.first() else {
                    continue;
                };
                let oxc_ast::ast::Argument::StringLiteral(literal) = argument else {
                    // `@Watch(1)`：参考侧在同一个位置出两条 —— TS 的实参类型不匹配（10505001）
                    // 与 ArkTS 的规则（10905311）。实测 `fixtures/watch-non-string` 4:17，
                    // 10505001 在前。
                    let oxc_ast::ast::Argument::NumericLiteral(number) = argument else {
                        continue;
                    };
                    let span = number.span.start as usize;
                    self.push(
                        "ERROR",
                        "10505001",
                        span,
                        "Argument of type 'number' is not assignable to parameter of type 'string'."
                            .to_string(),
                    );
                    let printed = if number.value.fract() == 0.0 {
                        format!("{}", number.value as i64)
                    } else {
                        format!("{}", number.value)
                    };
                    self.push(
                        "ERROR",
                        "10905311",
                        span,
                        format!(
                            "'@Watch' cannot be used with '{printed}'. Apply it only to 'string' parameters."
                        ),
                    );
                    continue;
                };
                let Some(class) = self.current_class.clone() else {
                    continue;
                };
                let known = self
                    .members
                    .get(&class)
                    .is_some_and(|set| set.contains(literal.value.as_str()));
                if !known {
                    self.push(
                        "ERROR",
                        "10905301",
                        literal.span.start as usize,
                        // 参考侧保留源里字面量的引号：单引号源出单引号、双引号源出双引号
                        // （`fixtures/ui-watch-name` 与 `fixtures/ui-watch-missing-method`
                        // 的 4:17 各是一种）。
                        format!(
                            "'@Watch' cannot be used with {}. Apply it only to parameters that correspond to existing methods.",
                            &self.source[literal.span.start as usize..literal.span.end as usize]
                        ),
                    );
                }
            }
            // `10905339`: the mirror rule — a V1 decorator belongs to an `@Component` struct
            // (measured 4:4 of `fixtures/ui-v1-decorator-in-v2`, at the decorator's name).
            let in_v2 = self
                .current_class
                .as_ref()
                .is_some_and(|class| self.v2_classes.contains(class));
            if in_v2 {
                for decorator in &it.decorators {
                    if let Expression::Identifier(name) = &decorator.expression {
                        if matches!(
                            name.name.as_str(),
                            "State"
                                | "Link"
                                | "Prop"
                                | "Provide"
                                | "Consume"
                                | "ObjectLink"
                                | "StorageLink"
                                | "StorageProp"
                        ) {
                            self.push(
                                "ERROR",
                                "10905339",
                                decorator.span.start as usize + 1,
                                format!(
                                    "The '@{}' decorator can only be used in a 'struct' decorated with '@Component'.",
                                    name.name
                                ),
                            );
                        }
                    }
                }
            }
            // `10905338`: a V2-only decorator belongs to an `@ComponentV2` struct (measured 4:4 and
            // 6:4 of `fixtures/ui-v2-decorators`, at the decorator's name).
            // @ObservedV2 class 里的 V2 成员装饰器是合法的：参考侧在
            // fixtures/computed-on-property 一条 10905338 都不报。
            // 不在 struct 里是 10905337（措辞不带 @ComponentV2），在 struct 但不是 V2 才是
            // 10905338（fixtures/observed-class-with-local 的参考侧是前者）。
            let in_struct = self
                .current_class
                .as_ref()
                .is_some_and(|class| self.structs.contains(class));
            let v2_only = self.current_class.as_ref().is_some_and(|class| {
                !self.v2_classes.contains(class) && !self.observed_v2_classes.contains(class)
            });
            if !in_struct {
                for decorator in &it.decorators {
                    if let Expression::Identifier(name) = &decorator.expression {
                        // @Computed / @Monitor 不在这个名单里：@ObservedV2 class 里的
                        // @Computed 走 10905116 那三条（fixtures/computed-on-property）。
                        if matches!(
                            name.name.as_str(),
                            "Param" | "Local" | "Once" | "Event" | "Provider" | "Consumer"
                        ) {
                            self.push(
                                "ERROR",
                                "10905337",
                                decorator.span.start as usize + 1,
                                format!(
                                    "The '@{}' decorator can only be used with 'struct'.",
                                    name.name
                                ),
                            );
                        }
                    }
                }
            }
            if v2_only && in_struct {
                for decorator in &it.decorators {
                    if let Expression::Identifier(name) = &decorator.expression {
                        if matches!(
                            name.name.as_str(),
                            "Param"
                                | "Local"
                                | "Once"
                                | "Event"
                                | "Monitor"
                                | "Computed"
                                | "Provider"
                                | "Consumer"
                        ) {
                            self.push(
                                "ERROR",
                                "10905338",
                                decorator.span.start as usize + 1,
                                format!(
                                    "The '@{}' decorator can only be used in a 'struct' decorated with '@ComponentV2'.",
                                    name.name
                                ),
                            );
                        }
                    }
                }
            }
            // `10905303`: a `@State` field needs a default value (measured 8:10 of
            // `fixtures/ui-state-default`, at the name).
            let state = it.decorators.iter().any(|decorator| {
                matches!(&decorator.expression, Expression::Identifier(name) if name.name.as_str() == "State")
            });
            // 成员上还叠着一个属性访问头的装饰器（`@Deco.State('k')` 这类自定义装饰器）、自己又没有
            // 类型注解时，参考侧只出「没写类型」那两条（10605008 + 10905305，见
            // `member_multi_decorator_violations`），默认值与严格初始化这两条都不出 —— 实测
            // probe-customdeco-notype-mixed 的 golden 只有 10605008 14:3 与 10905305 14:27。
            // 纯标识符的自定义装饰器再叠 `@State`、且无类型的形状还没实测，这里只收实测到的属性访问头。
            let untyped_with_custom_head = it.type_annotation.is_none()
                && it
                    .decorators
                    .iter()
                    .any(|decorator| match &decorator.expression {
                        Expression::CallExpression(call) => {
                            !matches!(&call.callee, Expression::Identifier(_))
                        }
                        Expression::StaticMemberExpression(_) => true,
                        _ => false,
                    });
            if state && it.value.is_none() && in_struct && !untyped_with_custom_head {
                if let Some(name) = it.key.static_name() {
                    // 参考侧在同一点再报一条 TS 侧的「没有初始化器」——但可选成员
                    // （`@State optional?: number`）不报
                    // （`fixtures/ui-state-default` 只有 10905303 那一条）。
                    if !it.optional {
                        self.push(
                            "ERROR",
                            "10605999",
                        it.key.span().start as usize,
                        format!(
                                "Property '{name}' has no initializer and is not definitely assigned in the constructor."
                            ),
                        );
                    }
                    self.push(
                        "ERROR",
                        "10905303",
                        it.key.span().start as usize,
                        format!(
                            "The '@State' property '{name}' must be specified a default value."
                        ),
                    );
                }
            }
            // A page takes no `@Link` **with a default value** (measured 6:9 of
            // `fixtures/ui-static-state`, a warning on the same name as the default-value error
            // above). A `@Link` that declares no value is not reported
            // (`fixtures/ui-extend-args-and-link-no-init`: reference is silent, this build warned).
            if link && it.value.is_some() {
                if let Some(class) = self.current_class.clone() {
                    if self.entries.contains(&class) {
                        if let Some(name) = it.key.static_name() {
                            self.push(
                                "WARN",
                                "-",
                                it.key.span().start as usize,
                                format!(
                                    "The '@Entry' component '{class}' cannot have the '@Link' property '{name}'."
                                ),
                            );
                        }
                    }
                }
            }
        }
        // `arkts-no-definite-assignment`: `value!: number`. The reference reports it as a
        // warning, at the property, and the build still produces a package.
        // `@Sendable` 类的字段由 `arkts-sendable-definite-assignment` 独占报告，不再重复 WARN
        // （`fixtures/arkts-sendable-definite`）。
        if it.definite
            && self.lints
            && !in_sendable_class_range(self.source, it.span.start as usize)
        {
            self.push(
                "WARN",
                "-",
                it.span.start as usize,
                "Definite assignment assertions are not supported (arkts-no-definite-assignment)"
                    .to_string(),
            );
        }
        if let (Some(annotation), Some(value)) = (&it.type_annotation, &it.value) {
            let declared = primitive_name(&annotation.type_annotation);
            let given = literal_name(value);
            if let (Some(declared), Some(given)) = (declared, given) {
                if declared != given {
                    let offset = it.key.span().start as usize;
                    self.push(
                        "ERROR",
                        "10505001",
                        offset,
                        trace_rule(
                            "L9825",
                            format!("Type '{given}' is not assignable to type '{declared}'."),
                        ),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_property_definition(self, it);
    }
}
