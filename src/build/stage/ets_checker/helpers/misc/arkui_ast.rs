//! The UI-component AST detectors: the component tree (`child_count`, `nested_component`,
//! `attribute`, `restricted_children`, `static_local_builder`), the decorator combinations
//! (`member_multi_decorator`, `declaration_decorator`, `track_trace`), the event and object
//! link channels (`dollar_event`, `object_link`) and `@Extend` target resolution.
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

// Only the gated `oxc` reference-arm detectors name the parent scope; the live
// `extend_target_violations` below needs nothing from it.
#[cfg(any(test, not(feature = "typed-checker")))]
use super::super::super::*;

/// `@LocalBuilder` 标在 static 方法上的锚点（10905104），**按 AST 定位**。
///
/// 参考侧 `process_component_class.js::checkDecoratorMethod` 只从 `processMembers` 的
/// `@LocalBuilder` 成员分支被调到，判据就是方法修饰符里有 `static`；锚点是 `t.getStart()`，
/// 即方法节点的第一个记号 —— 有装饰器时就是第一个装饰器的 `@`
/// （实测 `fixtures/static-localbuilder` 4:3）。树里这两条判据是现成的：
/// `MethodDefinition::r#static` 与 `decorators`。
///
/// 不用 [`UiView`]：装饰器是**成员**装饰器，而 `process_ui_syntax::mask` 只抹掉自由函数上的
/// `@Builder` / `@LocalBuilder`（类型检查器不接受函数声明上的装饰器），类体里的装饰器原样
/// 留在 [`parser_view`] 里，所以 `parsed.program` 就够。
///
/// 只判 struct：参考侧只在 `processComponentClass` 的成员路上走这个函数，普通 `class` 里的
/// `@LocalBuilder static m()` 不报 10905104（它只会撞上成员装饰器那几条）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn static_local_builder_violations(
    program: &Program<'_>,
    source: &str,
) -> Vec<usize> {
    struct Collect<'s> {
        source: &'s str,
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                if declared_as_struct(self.source, id.span.start as usize) {
                    for element in &it.body.body {
                        let ClassElement::MethodDefinition(method) = element else {
                            continue;
                        };
                        let local_builder = method.decorators.iter().any(|decorator| {
                            matches!(
                                &decorator.expression,
                                Expression::Identifier(name) if name.name.as_str() == "LocalBuilder"
                            )
                        });
                        if !local_builder || !method.r#static {
                            continue;
                        }
                        if let Some(first) = method.decorators.first() {
                            self.found.push(first.span.start as usize);
                        }
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `10505001`：属性链上不属于该组件的属性，**按 AST 定位**。
///
/// 结构交给树：一条属性链是 `StaticMemberExpression` 的嵌套，链根是一次组件调用，`owner` 就是
/// 链根的组件名 —— 原来靠「同一括号深度里最后一次组件调用」推出来的归属，树里是现成的父子
/// 关系（`fixtures/ui-attributes`：块内的 `Text(…).notARealAttribute(1)` 属 `Text`，块后的
/// `.alsoNotAReal(2)` 属 `Column`）。锚点取属性名自己的 offset，消息仍是 `{owner}Attribute`。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn attribute_violations(
    program: &Program<'_>,
    view: &UiView,
    build: (usize, usize),
) -> Vec<(usize, String, String)> {
    /// 一次调用所在属性链的组件名：`X(…).a(…).b(…)` 的链根是 `X`；
    /// 链根不是组件调用（`deviceInfo.apiAvailable(…)`、`this.badge(…)`）就是 `None`。
    fn chain_root<'a, 'b>(callee: &'b Expression<'a>) -> Option<&'b str> {
        let mut expression = callee;
        loop {
            match expression {
                Expression::StaticMemberExpression(member) => match &member.object {
                    Expression::CallExpression(inner) => expression = &inner.callee,
                    _ => return None,
                },
                Expression::Identifier(id) => return Some(id.name.as_str()),
                _ => return None,
            }
        }
    }
    struct Collect<'s> {
        view: &'s UiView,
        build: (usize, usize),
        found: Vec<(usize, String, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::StaticMemberExpression(member) = &it.callee else {
                return;
            };
            // `it.span` 是视图坐标，`build` 是源坐标：先换回来再比。只看起点 ——
            // 一次调用的结束位置可能落在改写给子块补上的那个 `)` 之后。
            let at = self.view.at(it.span.start as usize);
            if at < self.build.0 || at >= self.build.1 {
                return;
            }
            let Some(owner) = chain_root(&it.callee) else {
                return;
            };
            let name = member.property.name.as_str();
            if component_accepts(owner, name) == Some(false) {
                self.found.push((
                    self.view.at(member.property.span.start as usize),
                    name.to_string(),
                    format!("{owner}Attribute"),
                ));
            }
        }
    }
    let mut collect = Collect {
        view,
        build,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `10905219`（SDK 限制子组件的组件收到了别的子组件），**按 AST 定位**。
///
/// 父组件块在树里就是「尾随回调」那个参数：`rewrite_builders` 把 `Text(…) { … }` 写成
/// `Text(…, () => { … })`，所以父名是 `callee`、直接子组件是那个回调体第一层的调用语句。
/// 原来靠括号深度扫块内文本，`ForEach` 还要单独跳过；树里 `ForEach` 不是组件块，自然不在栈上。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn restricted_children_violations(
    program: &Program<'_>,
    view: &UiView,
    build: (usize, usize),
    known: &std::collections::HashSet<String>,
) -> Vec<(usize, String, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        build: (usize, usize),
        known: &'s std::collections::HashSet<String>,
        found: Vec<(usize, String, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            // `it.span` 是视图坐标，`build` 是源坐标：先换回来再比。只看起点 ——
            // 一次调用的结束位置可能落在改写给子块补上的那个 `)` 之后。
            let at = self.view.at(it.span.start as usize);
            if at < self.build.0 || at >= self.build.1 {
                return;
            }
            let Expression::Identifier(id) = &it.callee else {
                return;
            };
            let parent = id.name.as_str();
            let Some(allowed) = component_children(parent) else {
                return;
            };
            let Some(Argument::ArrowFunctionExpression(arrow)) = it.arguments.last() else {
                return;
            };
            // `() => expr` 没有块，不是父组件块。
            if arrow.expression {
                return;
            }
            for statement in &arrow.body.statements {
                let Statement::ExpressionStatement(statement) = statement else {
                    continue;
                };
                let Expression::CallExpression(child) = &statement.expression else {
                    continue;
                };
                let Expression::Identifier(child_name) = &child.callee else {
                    continue;
                };
                let child = child_name.name.as_str();
                // `ForEach` / `LazyForEach` / `Repeat` 不是真正的子组件：它们在自身的块里生成
                // 子节点，参考侧不拿父组件的子组件限制判它们
                // （`fixtures/builder-arrow-call`：`List() { ForEach(…) }` 无诊断）。
                if matches!(child, "ForEach" | "LazyForEach" | "Repeat") {
                    continue;
                }
                if self.known.contains(child) && !allowed.iter().any(|name| name == child) {
                    // 参考侧锚在父组件自己的名字上（`fixtures/ui-restricted-children`：11:7）。
                    self.found.push((
                        self.view.at(id.span.start as usize),
                        parent.to_string(),
                        allowed.join(","),
                    ));
                    return;
                }
            }
        }
    }
    let mut collect = Collect {
        view,
        build,
        known,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `Child({ model: this.plain })`：普通字段绑给 `@ObjectLink`，**按 AST 定位**。
///
/// 参考侧 `process_custom_component.js::validateIllegalInitFromParent`：
/// `pos: (e.initializer || e).getStart()`，`e` 是对象字面量里那个属性赋值 —— 锚点就是**值的
/// 起点**（`fixtures/ui-object-link-plain` 的 23:22、`fixtures/ui-link-plain`）。
///
/// 子组件构造在树里是一次调用：callee 是 struct 名，第一个实参是参数对象字面量
/// （`UiView` 把 `Child({…}) { … }` 改写成 `Child({…}, () => { … })`，参数仍在原位）；
/// 字段名取 `key`，值必须是 `this.<路径>`，`local` 就是这条路径的文本，深度取路径段数
/// （参考侧对超过 `MAX_LINK_SOURCE_DATA_NESTING_LEVEL` 的链路另报 10905364 + 一条 WARN）。
/// `build()` 体在 `parser_view` 里是空的，所以这份树只能来自 [`UiView`]。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn object_link_violations(
    program: &Program<'_>,
    view: &UiView,
    structs: &std::collections::HashSet<String>,
    links: &std::collections::HashSet<(String, String, String)>,
    regular: &std::collections::HashSet<(String, String)>,
    owner: Option<&str>,
) -> Vec<(usize, &'static str, String)> {
    let Some(owner) = owner else {
        return Vec::new();
    };
    struct Collect<'s> {
        view: &'s UiView,
        structs: &'s std::collections::HashSet<String>,
        links: &'s std::collections::HashSet<(String, String, String)>,
        regular: &'s std::collections::HashSet<(String, String)>,
        owner: &'s str,
        found: Vec<(usize, &'static str, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::Identifier(callee) = &it.callee else {
                return;
            };
            let child = callee.name.as_str();
            if !self.structs.contains(child) {
                return;
            }
            let Some(Argument::ObjectExpression(object)) = it.arguments.first() else {
                return;
            };
            for property in &object.properties {
                let ObjectPropertyKind::ObjectProperty(property) = property else {
                    continue;
                };
                if property.method || property.shorthand {
                    continue;
                }
                let Some(field) = property.key.static_name() else {
                    continue;
                };
                let field = field.to_string();
                let Some(decorator_name) = self
                    .links
                    .iter()
                    .find(|(owner, linked, _)| owner == child && linked == &field)
                    .map(|(_, _, decorator)| decorator.clone())
                else {
                    continue;
                };
                let Some(local) = this_path(&property.value) else {
                    continue;
                };
                let depth = local.matches('.').count() + 1;
                let value_at = self.view.at(property.value.span().start as usize);
                if depth > 2 {
                    self.found.push((
                        value_at,
                        "10905364",
                        format!(
                            "The type of the parent component's state variable initializing the '@{decorator_name}' variable '{field}' must match the '@{decorator_name}' variable's declared type."
                        ),
                    ));
                    // 参考侧对同一次赋值另发一条 WARN，位置在链的下一列
                    // （`fixtures/r01-max-link-nesting` golden: ERROR 27:22, WARN 27:25）。
                    self.found.push((
                        value_at + 1,
                        "10905315-WARN",
                        format!(
                            "The 'regular' property '{field}' cannot be assigned to the '@{decorator_name}' property '{field}'."
                        ),
                    ));
                }
                if !self
                    .regular
                    .contains(&(self.owner.to_string(), local.clone()))
                {
                    continue;
                }
                self.found.push((
                    value_at,
                    "10905315",
                    format!(
                        "The 'regular' property '{local}' cannot be assigned to the '@{decorator_name}' property '{field}'."
                    ),
                ));
            }
        }
    }
    let mut collect = Collect {
        view,
        structs,
        links,
        regular,
        owner,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `@Track` / `@Trace` 只能装饰 `@ObservedV2` class 的成员。
///
/// 实测两条：用在 struct 里是 10905345（`fixtures/track-in-struct` 与
/// `fixtures/trace-in-struct`，4:4）；用在不是 `@ObservedV2` 的 class 里是 10905343
/// （`fixtures/observedv2-member-only` 的 8:4）。锚都在装饰器名的第一个字母。
/// **按 AST 定位**：参考侧 `validate_ui_syntax.js::validateClassDecorator` /
/// `validateMemberInClass`，锚点都是装饰器表达式节点的 `pos`（= 装饰器名的第一个字母，
/// 即 `@`+1，实测 `fixtures/track-in-struct` 4:4、`fixtures/observe-class-with-computed` 5:4）。
/// 树里「容器」就是外层 `Class`：`struct`（`declared_as_struct`）与非 `@ObservedV2` class 是
/// 两种不同措辞的来源，`@ObservedV2` 直接从类装饰器读。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn track_trace_violations(
    program: &Program<'_>,
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    struct Collect<'s> {
        source: &'s str,
        found: Vec<(usize, &'static str, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            let is_struct = it
                .id
                .as_ref()
                .is_some_and(|id| declared_as_struct(self.source, id.span.start as usize));
            let is_v2 = it
                .decorators
                .iter()
                .any(|decorator| decorator_identifier(decorator) == Some("ObservedV2"));
            for element in &it.body.body {
                let decorators = match element {
                    ClassElement::MethodDefinition(method) => &method.decorators,
                    ClassElement::PropertyDefinition(property) => &property.decorators,
                    _ => continue,
                };
                for decorator in decorators {
                    let Some(name) = decorator_identifier(decorator) else {
                        continue;
                    };
                    let at = decorator.span.start as usize + 1;
                    match name {
                        // `@Computed` 在不是 `@ObservedV2` 的 class 里用的是另一种措辞
                        // （member 'method'，实测 fixtures/observe-class-with-computed 5:4）。
                        "Computed" => {
                            if !is_struct && !is_v2 {
                                self.found.push((
                                    at,
                                    "10905343",
                                    "The '@Computed' can decorate only member 'method' within a 'class' decorated with '@ObservedV2'."
                                        .to_string(),
                                ));
                            }
                        }
                        "Track" => {
                            if is_struct {
                                self.found.push((
                                    at,
                                    "10905345",
                                    "The '@Track' decorator can decorate only member variables of a class."
                                        .to_string(),
                                ));
                            } else if is_v2 {
                                // `@Track` 出现在 `@ObservedV2` class 里是 10905344
                                // （fixtures/track-in-observedv2 3:4）；在 `@Observed` class 里合法。
                                self.found.push((
                                    at,
                                    "10905344",
                                    "'@Track' cannot be used with classes decorated by '@ObservedV2.' Use the '@Trace' decorator instead."
                                        .to_string(),
                                ));
                            }
                        }
                        "Trace" => {
                            if is_struct {
                                self.found.push((
                                    at,
                                    "10905345",
                                    "The '@Trace' decorator can decorate only member variables of a class."
                                        .to_string(),
                                ));
                            } else if !is_v2 {
                                self.found.push((
                                    at,
                                    "10905343",
                                    "The '@Trace' can decorate only member 'variables' within a 'class' decorated with '@ObservedV2'."
                                        .to_string(),
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 子组件数超过上限的组件（10905220）与一个子都不能有的组件（10905222）。
/// **按 AST 定位**：组件块在 [`UiView`] 里是「调用的最后一个实参是个带块的箭头函数」，
/// 直接子组件就是这个回调体第一层的语句；锚点取组件名自己的起点（实测
/// `fixtures/image-with-child` 与 `fixtures/refresh-with-two` 都是 6:7）。
/// `Toggle` 的 `ToggleType.X` 从第一个实参对象里读（实测 `toggle-switch-one-child` 6:7、
/// `toggle-button-two-children` 6:7）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn child_count_violations(
    program: &Program<'_>,
    view: &UiView,
) -> Vec<(usize, &'static str, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        found: Vec<(usize, &'static str, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Some(Argument::ArrowFunctionExpression(arrow)) = it.arguments.last() else {
                return;
            };
            // `() => expr` 没有块，不是组件块。
            if arrow.expression {
                return;
            }
            let Some((at, name)) = callee_component_name(&it.callee) else {
                return;
            };
            let kind = if name == "Toggle" {
                match it.arguments.first() {
                    Some(Argument::ObjectExpression(object)) => toggle_kind(object),
                    _ => None,
                }
            } else {
                None
            };
            let atomic = ATOMIC_COMPONENTS.contains(&name.as_str())
                || matches!(kind.as_deref(), Some("Switch") | Some("Checkbox"));
            let single = SINGLE_CHILD_COMPONENTS.contains(&name.as_str())
                || matches!(kind.as_deref(), Some("Button"));
            if !atomic && !single {
                return;
            }
            let mut children = 0usize;
            for statement in &arrow.body.statements {
                let Statement::ExpressionStatement(statement) = statement else {
                    continue;
                };
                if statement_component_call(&statement.expression).is_some() {
                    children += 1;
                }
            }
            if atomic && children > 0 {
                let (code, message) = match kind.as_deref() {
                    Some(kind) => (
                        "10905223",
                        format!(
                            "When the component '{name}' set 'type' as '{kind}', it can't have any child."
                        ),
                    ),
                    None => ("10905222", format!("The component '{name}' can't have any child.")),
                };
                self.found.push((self.view.at(at), code, message));
            } else if single && children > 1 {
                let (code, message) = match kind.as_deref() {
                    Some(kind) => (
                        "10905221",
                        format!(
                            "When the component '{name}' set 'type' as '{kind}', it can only have a single child component."
                        ),
                    ),
                    None => (
                        "10905220",
                        format!("The '{name}' component can have only one child component."),
                    ),
                };
                self.found.push((self.view.at(at), code, message));
            }
        }
    }
    let mut collect = Collect {
        view,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `checkNestedComponents`（log_message_collection.js@2106..3165）。
///
/// 四个分支逐字（`e` = 父类型、`t` = 子带 `@Reusable`、`o` = 子带 `@ReusableV2`、
/// `n` = 子组件表达式）：
///   `NormalComponentV1 && o` → ERROR 10905244（@2387）
///   `ReuseComponentV1 && o`  → ERROR 10905245（@2636）
///   `ReuseComponentV2 && t`  → ERROR 10905246（@2885）
///   `NormalComponentV2 && t` → **WARN 无码**（消息 @3128）
/// 调用点 process_custom_component.js@3540：`checkNestedComponents(m,C,E,n,s)`，
/// `m` = `getParentComponentType`（@45331）、`C` = `isRecycle(子)`（@6640）、
/// `E` = `isReuseInV2(子)`（@6738）。锚点统一是子组件表达式 `getStart()`。
/// **按 AST 定位**：父组件是正在处理的 struct，子组件是它 `build()` 体里的 struct 调用
/// （`UiView` 保留了 `build()` 体，`Child(…) { … }` 被改写成尾随回调，所以在 `build` 方法体
/// 的整棵子树里找）。锚点 = 子组件表达式起点（实测参考侧 `n.getStart()`）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn nested_component_violations(
    program: &Program<'_>,
    view: &UiView,
    facts: &std::collections::HashMap<String, StructFacts>,
) -> Vec<(usize, &'static str, &'static str, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        facts: &'s std::collections::HashMap<String, StructFacts>,
        parent_type: Option<u8>,
        found: Vec<(usize, &'static str, &'static str, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            let Some(id) = &it.id else {
                return;
            };
            let Some(facts) = self.facts.get(id.name.as_str()) else {
                return;
            };
            // 只走这个 struct 自己的 `build()` 体：参考侧在 `processMembers` 的 build 分支里判。
            for element in &it.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                if method.key.static_name().as_deref() != Some("build") {
                    continue;
                }
                let Some(body) = &method.value.body else {
                    continue;
                };
                self.parent_type = facts.parent_type;
                self.visit_function_body(body);
            }
        }

        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::Identifier(callee) = &it.callee else {
                return;
            };
            let Some(child) = self.facts.get(callee.name.as_str()) else {
                return;
            };
            let child_reusable = child.decorators.contains("Reusable");
            let child_reusable_v2 = child.decorators.contains("ReusableV2");
            let (severity, code, message) = match self.parent_type {
                Some(0) if child_reusable_v2 => (
                    "ERROR",
                    "10905244",
                    "A custom component decorated with '@Component' cannot contain child components decorated with '@ReusableV2'.",
                ),
                Some(2) if child_reusable_v2 => (
                    "ERROR",
                    "10905245",
                    "A custom component decorated with '@Reusable' cannot contain child components decorated with '@ReusableV2'.",
                ),
                Some(3) if child_reusable => (
                    "ERROR",
                    "10905246",
                    "A custom component decorated with '@ReusableV2' cannot contain child components decorated with '@Reusable'.",
                ),
                Some(1) if child_reusable => (
                    "WARN",
                    "-",
                    "When a custom component is decorated with '@ComponentV2' and contains a child decorated with '@Reusable', the child component will not create.",
                ),
                _ => return,
            };
            let at = self.view.at(it.callee.span().start as usize);
            self.found.push((at, severity, code, message.to_string()));
        }
    }
    let mut collect = Collect {
        view,
        facts,
        parent_type: None,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `checkIfNeedDollarEvent`（@1496..1908，码 @1896）—— `10905358`。
///
/// 调用点 process_custom_component.js@44369：`checkIfNeedDollarEvent(p,l,e,a)`。
/// `p` 由 @47048 收集（`X: <lhs>!!` 的属性名），`l` 由 @47373
/// `checkDollarPropertyAssignment` 收集（`$X`，正则 `^\$[a-zA-Z_][a-zA-Z0-9_]*$`），
/// `e` = 子组件表达式。两条链**在同一次遍历里汇合**，所以只能在同一份对象字面量内配对：
/// 对每个 `c ∈ p`，若 `l` 含 `"$"+c` 就报一条。锚点 = 子组件表达式 `getStart()`。
/// `p`/`l` 只在 `validateStateManagement` 的 V2 分支被填，故同样限 `@ComponentV2` 父。
/// **按 AST 定位**：`@ComponentV2` 的 struct 的 `build()` 体里，同一条子组件构造的参数对象
/// 内：值为 `X!!` 的属性名集合与 `$X` 形式的属性名集合，凡 `$name` 对上 `name!!` 就报一条；
/// 锚点 = 子组件表达式起点（参考侧 `checkIfNeedDollarEvent` 的 `n.getStart()`）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn dollar_event_violations(
    program: &Program<'_>,
    view: &UiView,
    facts: &std::collections::HashMap<String, StructFacts>,
) -> Vec<(usize, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        facts: &'s std::collections::HashMap<String, StructFacts>,
        is_v2: bool,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            let Some(id) = &it.id else {
                return;
            };
            let Some(facts) = self.facts.get(id.name.as_str()) else {
                return;
            };
            if !facts.decorators.contains("ComponentV2") {
                return;
            }
            for element in &it.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                if method.key.static_name().as_deref() != Some("build") {
                    continue;
                }
                let Some(body) = &method.value.body else {
                    continue;
                };
                self.is_v2 = true;
                self.visit_function_body(body);
            }
        }

        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            if !self.is_v2 {
                return;
            }
            let Some(Argument::ObjectExpression(object)) = it.arguments.first() else {
                return;
            };
            let mut double: Vec<String> = Vec::new();
            let mut dollars: Vec<String> = Vec::new();
            for property in &object.properties {
                let ObjectPropertyKind::ObjectProperty(property) = property else {
                    continue;
                };
                let Some(name) = property.key.static_name() else {
                    continue;
                };
                if double_non_null_value(&property.value) {
                    double.push(name.to_string());
                }
                if !matches!(property.key, PropertyKey::StringLiteral(_))
                    && is_dollar_name(name.as_ref())
                {
                    dollars.push(name.to_string());
                }
            }
            for name in &double {
                let dollar = format!("${name}");
                if !dollars.iter().any(|item| item == &dollar) {
                    continue;
                }
                let at = self.view.at(it.callee.span().start as usize);
                self.found.push((
                    at,
                    format!(
                        "When the two-way binding syntax is used, do not assign a value to '@Event' variable '{dollar}' because the framework generates the default assignment."
                    ),
                ));
            }
        }
    }
    let mut collect = Collect {
        view,
        facts,
        is_v2: false,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 声明级装饰器组合，**按 AST 定位**：`struct` 名与内建属性同名（10905228）、
/// `@ComponentV2` 与 V1 那三个之一同用（10905229）、`class` 上 `@Observed` 与
/// `@ObservedV2` 同用（10905226）。
///
/// 结构交给树：这三种都是「一条声明 + 挂在它上面的装饰器」，`Class` 节点连同 `decorators`
/// 一起给出来了；原来靠逐行扫 `struct` / `class` 关键字再把上一行当装饰器。
///
/// `10905113`（`@Extend` / `@AnimatableExtend` 后面不是 `function`）**不在这里**：那种源要么被
/// `mask` 整段抹掉、要么根本解析不了，树里没有节点可判，见 [`extend_scope_violations`]。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn declaration_decorator_violations(
    program: &Program<'_>,
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    const COMPONENT_ONLY: [&str; 3] = ["Component", "Reusable", "CustomDialog"];
    // 本文件声明的 `@Styles` 名也算内建属性名（参考侧的 `collectStyles`）；为什么按文件取、
    // 为什么与声明顺序无关：参考侧先 `checkComponentDecorator`、后 `collectStyles`，同一文件
    // 要跑两遍 `validateUISyntax` 文件自己的 `@Styles` 才生效；整份文件采集等价。
    // （原长注释随文本版于 2026-11-30 拆除。）
    let local_styles: std::collections::HashSet<String> =
        if mask_literals(source).contains("@Styles") {
            crate::build::stage::process_ui_syntax::mask_builder_decorators(source)
                .styles
                .into_iter()
                .map(|style| style.name)
                .collect()
        } else {
            std::collections::HashSet::new()
        };
    let attributes = known_attributes();
    let systemapi = systemapi_attributes();
    struct Collect<'s> {
        source: &'s str,
        local_styles: &'s std::collections::HashSet<String>,
        attributes: &'s std::collections::HashSet<String>,
        systemapi: &'s std::collections::HashSet<String>,
        found: Vec<(usize, &'static str, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            oxc_ast_visit::walk::walk_class(self, it);
            let Some(id) = &it.id else {
                return;
            };
            let Some((keyword_start, keyword)) =
                declaration_keyword(self.source, id.span.start as usize)
            else {
                return;
            };
            let names: Vec<String> = it
                .decorators
                .iter()
                .filter_map(|decorator| {
                    crate::build::stage::utils::decorator_name(&decorator.expression)
                })
                .collect();
            let name = id.name.to_string();
            if keyword == "struct" {
                // 锚在 `struct` 关键字之后（实测 2:7）。
                let anchor = keyword_start + "struct".len();
                if (self.attributes.contains(&name) || self.local_styles.contains(&name))
                    && !self.systemapi.contains(&name)
                {
                    self.found.push((
                        anchor,
                        "10905228",
                        format!(
                            "The struct '{name}' cannot have the same name as the built-in attribute '{name}'."
                        ),
                    ));
                }
                if names.iter().any(|decorator| decorator == "ComponentV2")
                    && COMPONENT_ONLY
                        .iter()
                        .any(|v1| names.iter().any(|decorator| decorator == v1))
                {
                    self.found.push((
                        anchor,
                        "10905229",
                        format!(
                            "The struct '{name}' can not be decorated with '@ComponentV2' and '@Component', '@Reusable', '@CustomDialog' at the same time."
                        ),
                    ));
                }
            } else if names.iter().any(|decorator| decorator == "Observed")
                && names.iter().any(|decorator| decorator == "ObservedV2")
            {
                let anchor = it
                    .decorators
                    .first()
                    .map(|decorator| decorator.span.start as usize)
                    .unwrap_or(keyword_start);
                self.found.push((
                    anchor,
                    "10905226",
                    "A class can not be decorated by '@Observed' and '@ObservedV2' at the same time."
                        .to_string(),
                ));
            }
        }
    }
    let mut collect = Collect {
        source,
        local_styles: &local_styles,
        attributes: &attributes,
        systemapi: &systemapi,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 成员属性上的状态管理装饰器：多个就报 10905302，`@Entry` 组件里的 `@Prop` 另报一条 WARN。
///
/// 参考侧锚都在属性名上（实测 `fixtures/member-multi-decorator` 4:16）。
/// **按 AST 定位**：成员就是类体里的 `PropertyDefinition` 与其 `decorators`，判据与锚点
/// 一一对应 ——
///
/// * 装饰器锚点（10905312 用命中的那个内建状态装饰器，10905325 / 10905326 / 10905327 与 V2 的
///   10605008 用成员的**第一个**装饰器）就是 `Decorator::span.start`；
/// * 成员锚点（10905302 / 10905305 / 10905310 / 10905328 / 10605999）是**最后一个装饰器之后
///   第一个非空白字符**，与逐行扫描里 `this_line + indent + consumed` 同值；
/// * `has_type` / `has_initializer` / `optional` 分别是 `type_annotation.is_some()` /
///   `value.is_some()` / `optional`，不再从文本里找 `:`、`=`、`?`；
/// * `in_component_v2` / struct 名 / `@Entry` 取自**这个类自己的装饰器**（参考侧也是按类判的；
///   逐行扫描会把上一个 struct 的状态带到下一个类里）。
///
/// 方法（`MethodDefinition`）不判：逐行扫描用「成员名后面紧跟 `(`」把方法挡在外面，树里
/// `PropertyDefinition` 与 `MethodDefinition` 本来就是两种节点。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn member_multi_decorator_violations(
    program: &Program<'_>,
    source: &str,
) -> Vec<(usize, &'static str, &'static str, String)> {
    // 只数真正的状态管理装饰器：`@Watch` 是回调挂载、`@Track` 是跟踪标记，它们与 `@State`
    // 一起出现是合法的（`@State @Watch('cb') value`），参考侧不报 10905302。
    const STATE: [&str; 10] = [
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
    ];
    const V1_FOR_TYPE: [&str; 10] = [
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
    ];
    const INNER_MEMBER: [&str; 14] = [
        "@State",
        "@Prop",
        "@Link",
        "@StorageProp",
        "@StorageLink",
        "@Provide",
        "@Consume",
        "@ObjectLink",
        "@Watch",
        "@BuilderParam",
        "@LocalStorageLink",
        "@LocalStorageProp",
        "@Require",
        "@Env",
    ];
    const V2_MEMBER: [&str; 9] = [
        "Param", "Local", "Once", "Event", "Provider", "Consumer", "Monitor", "Computed", "Require",
    ];
    /// 一个成员交给 [`Collect::judge`] 的全部输入（搬成一个结构体，避免 12 个实参）。
    struct Member<'s> {
        at: usize,
        first_decorator: usize,
        names: &'s [String],
        property: &'s str,
        has_type: bool,
        has_initializer: bool,
        optional: bool,
        decorators: &'s [(usize, String, bool)],
        struct_name: &'s str,
        in_component_v2: bool,
        is_entry: bool,
    }
    struct Collect<'s> {
        source: &'s str,
        found: Vec<(usize, &'static str, &'static str, String)>,
    }
    impl Collect<'_> {
        #[cfg(any(test, not(feature = "typed-checker")))]
        fn judge(&mut self, member: Member<'_>) {
            let Member {
                at,
                first_decorator,
                names,
                property,
                has_type,
                has_initializer,
                optional,
                decorators,
                struct_name,
                in_component_v2,
                is_entry,
            } = member;
            let states: Vec<&String> = names
                .iter()
                .filter(|name| STATE.contains(&name.as_str()))
                .collect();
            // 裸 `@Watch`：成员只挂了它一个（10905310，锚在属性名）。
            if names.len() == 1 && names[0] == "Watch" {
                self.found.push((
                    at,
                    "ERROR",
                    "10905310",
                    format!("Regular variable '{property}' can not be decorated with '@Watch'."),
                ));
            }
            // V1 的成员属性也必须写类型（10905305，锚在属性名）。
            if names
                .iter()
                .any(|name| V1_FOR_TYPE.contains(&name.as_str()))
                && !has_type
            {
                self.found.push((
                    at,
                    "ERROR",
                    "10905305",
                    format!("The property '{property}' must specify a type."),
                ));
            }
            // 内建（状态管理）装饰器与**任何**自定义装饰器不能叠在同一个成员上（10905312）。
            let custom_count = decorators
                .iter()
                .filter(|decorator| {
                    decorator.2 || !INNER_MEMBER.contains(&format!("@{}", decorator.1).as_str())
                })
                .count();
            let inner_state = decorators
                .iter()
                .find(|decorator| !decorator.2 && STATE.contains(&decorator.1.as_str()));
            if let Some(inner_state) = inner_state {
                if custom_count > 0 && has_type {
                    let inner = &inner_state.1;
                    self.found.push((
                        inner_state.0,
                        "ERROR",
                        "10905312",
                        format!(
                            "The inner decorator '@{inner}' cannot be used together with custom decorator."
                        ),
                    ));
                }
            }
            // 自定义装饰器成员没有初始化值时报 10605999，锚在成员名。
            if custom_count > 0
                && custom_count == decorators.len()
                && !in_component_v2
                && !struct_name.is_empty()
                && has_type
                && !optional
                && !has_initializer
            {
                self.found.push((
                    at,
                    "ERROR",
                    "10605999",
                    format!(
                        "Property '{property}' has no initializer and is not definitely assigned in the constructor."
                    ),
                ));
            }
            let v2_typed_elsewhere = names.iter().any(|name| V2_MEMBER.contains(&name.as_str()));
            let state_typed_elsewhere = names.iter().any(|name| STATE.contains(&name.as_str()));
            if custom_count > 0 && !in_component_v2 && !struct_name.is_empty() && !has_type {
                if !has_initializer && !v2_typed_elsewhere {
                    self.found.push((
                        first_decorator,
                        "ERROR",
                        "10605008",
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    ));
                }
                if !v2_typed_elsewhere && !state_typed_elsewhere {
                    self.found.push((
                        at,
                        "ERROR",
                        "10905305",
                        format!("The property '{property}' must specify a type."),
                    ));
                }
            }
            // V2 struct 里 `@Require` 只能配 `@Param` / `@BuilderParam`（10905325）。
            if in_component_v2
                && names.iter().any(|name| name == "Require")
                && !names
                    .iter()
                    .any(|name| name == "Param" || name == "BuilderParam")
            {
                self.found.push((
                    first_decorator,
                    "ERROR",
                    "10905325",
                    "In a struct decorated with '@ComponentV2', '@Require' can only be used with '@Param' and '@BuilderParam'."
                        .to_string(),
                ));
            }
            // `@Param` 没有默认值时必须同时是 `@Require`（10905327）。
            if names.iter().any(|name| name == "Param")
                && !has_initializer
                && !names.iter().any(|name| name == "Require")
            {
                self.found.push((
                    first_decorator,
                    "ERROR",
                    "10905327",
                    "When a variable decorated with '@Param' is not assigned a default value, it must also be decorated with '@Require'."
                        .to_string(),
                ));
            }
            // V2 的成员属性必须写类型（10905328），同时报隐式 any 的 10605008。
            if names.iter().any(|name| V2_MEMBER.contains(&name.as_str())) && !has_type {
                self.found.push((
                    first_decorator,
                    "ERROR",
                    "10605008",
                    "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                        .to_string(),
                ));
                self.found.push((
                    at,
                    "ERROR",
                    "10905328",
                    format!("The property '{property}' must specify a type."),
                ));
            }
            // `@Once` 必须同时是 `@Param`（10905326）。
            if names.iter().any(|name| name == "Once") && !names.iter().any(|name| name == "Param")
            {
                self.found.push((
                    first_decorator,
                    "ERROR",
                    "10905326",
                    "When a variable decorated with '@Once', it must also be decorated with '@Param'."
                        .to_string(),
                ));
            }
            if states.len() > 1 {
                self.found.push((
                    at,
                    "ERROR",
                    "10905302",
                    format!("The property '{property}' cannot have multiple state management decorators."),
                ));
            }
            // 这条 WARN 与 10905302 同生。
            if states.len() > 1
                && is_entry
                && names.iter().any(|name| name == "Prop")
                && !struct_name.is_empty()
            {
                self.found.push((
                    at,
                    "WARN",
                    "-",
                    format!(
                        "The '@Entry' component '{struct_name}' cannot have the '@Prop' property '{property}'."
                    ),
                ));
            }
        }
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                let is_struct = declared_as_struct(self.source, id.span.start as usize);
                let struct_name = if is_struct {
                    id.name.to_string()
                } else {
                    String::new()
                };
                let in_component_v2 = it
                    .decorators
                    .iter()
                    .any(|decorator| decorator_identifier(decorator) == Some("ComponentV2"));
                let is_entry = it
                    .decorators
                    .iter()
                    .any(|decorator| decorator_identifier(decorator) == Some("Entry"));
                for element in &it.body.body {
                    let ClassElement::PropertyDefinition(property) = element else {
                        continue;
                    };
                    if property.decorators.is_empty() {
                        continue;
                    }
                    let mut decorators: Vec<(usize, String, bool)> = Vec::new();
                    for decorator in &property.decorators {
                        if let Some((name, dotted)) = decorator_name_and_flag(decorator) {
                            decorators.push((decorator.span.start as usize, name, dotted));
                        }
                    }
                    if decorators.is_empty() {
                        continue;
                    }
                    // 成员锚点：最后一个装饰器之后的第一个非空白字符。逐行扫描只看那一行，
                    // 成员写到下一行时整条不判 —— 这里同样跳过，保持输出一致。
                    let bytes = self.source.as_bytes();
                    let mut cursor = property
                        .decorators
                        .last()
                        .map_or(property.span.start as usize, |decorator| {
                            decorator.span.end as usize
                        });
                    let mut crossed_line = false;
                    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                        if bytes[cursor] == b'\n' {
                            crossed_line = true;
                        }
                        cursor += 1;
                    }
                    if crossed_line {
                        continue;
                    }
                    let Some(name) = property.key.static_name() else {
                        continue;
                    };
                    let names: Vec<String> = decorators
                        .iter()
                        .filter(|decorator| !decorator.2)
                        .map(|decorator| decorator.1.clone())
                        .collect();
                    self.judge(Member {
                        at: cursor,
                        first_decorator: decorators[0].0,
                        names: &names,
                        property: name.as_ref(),
                        has_type: property.type_annotation.is_some(),
                        has_initializer: property.value.is_some(),
                        optional: property.optional,
                        decorators: &decorators,
                        struct_name: &struct_name,
                        in_component_v2,
                        is_entry,
                    });
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// An `@Extend(<component>)` whose target no component answers leaves its body as written, and the
/// parser then trips over the attribute chain: `Declaration or statement expected.` at the `.` and
/// `Cannot find name '<member>'.` at the member (measured 2:3 and 2:4 of
/// `fixtures/ui-extend-target`).
pub(in crate::build::stage::ets_checker) fn extend_target_violations(
    source: &str,
    components: &std::collections::HashSet<String>,
) -> Vec<(usize, &'static str, String)> {
    // No component list means no SDK was read: claiming a target is unknown would then be a guess.
    if components.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Extend(") {
        let start = from + at;
        let rest = &source[start + "@Extend(".len()..];
        let Some(close) = rest.find(')') else {
            break;
        };
        let target = rest[..close].trim();
        from = start + "@Extend(".len();
        // 参数个数不对由 10905108 判，这里不再补 target 的 WARN。
        if target.is_empty() || target.contains(',') {
            continue;
        }
        if components.contains(target) {
            continue;
        }
        // The decorator itself is refused, at its name (`'Nope' parameter cannot be passed in the
        // '@Extend' decorator.`, 1:2).
        found.push((
            start + 1,
            "WARN",
            format!("'{target}' parameter cannot be passed in the '@Extend' decorator."),
        ));
        // The declaration's body: from the first `{` after `function`, to its matching `}`.
        let after = &rest[close + 1..];
        let Some(body_start) = after.find('{') else {
            continue;
        };
        let body_at = start + "@Extend(".len() + close + 1 + body_start;
        let mut depth = 0usize;
        let mut body_end = None;
        for (offset, byte) in source[body_at..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        body_end = Some(body_at + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(body_end) = body_end else {
            continue;
        };
        let body = &source[body_at + 1..body_end];
        let base = body_at + 1;
        let mut cursor = 0usize;
        for line in body.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if let Some(chain) = trimmed.strip_prefix('.') {
                let member: String = chain
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                let dot_at = base + cursor + (line.len() - trimmed.len());
                found.push((
                    dot_at,
                    "ERROR",
                    "Declaration or statement expected.".to_string(),
                ));
                if !member.is_empty() {
                    found.push((dot_at + 1, "ERROR", format!("Cannot find name '{member}'.")));
                    found.push((
                        dot_at + 1,
                        "WARN",
                        "Only UI component syntax can be written here.".to_string(),
                    ));
                }
            }
            cursor += line.len();
        }
    }
    found.sort_unstable();
    found
}
