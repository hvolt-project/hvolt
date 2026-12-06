//! The criteria that fit no other drawer: the component tree shape checks
//! (`nesting`, `non_component_statements`, `button_label_with_children`, `dialog_option`),
//! the `@Computed` / `@Reuse` / two-way-binding families, `$name` references and the
//! `@Observed` static-property write check.
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

use super::super::super::*;

/// `10905201`（组件被嵌在了不允许的父组件里），**按 AST 定位**。
///
/// 父组件块是祖先链上最近的那个组件调用（它带着尾随回调），原来靠 `component_blocks` 的
/// 包含关系取最内层块；树里就是遍历栈的栈顶。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn nesting_violations(
    program: &Program<'_>,
    view: &UiView,
    build: (usize, usize),
) -> Vec<(usize, String, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        build: (usize, usize),
        /// 正在走进去的组件块，最内层在末尾。
        stack: Vec<String>,
        found: Vec<(usize, String, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            let component = match &it.callee {
                Expression::Identifier(id) => Some(id.name.to_string()),
                _ => None,
            };
            let block = match it.arguments.last() {
                Some(Argument::ArrowFunctionExpression(arrow)) if !arrow.expression => {
                    Some(&arrow.body)
                }
                _ => None,
            };
            // 先判自己：父是栈顶那个组件块。
            if let Some(name) = &component {
                let at = self.view.at(it.span.start as usize);
                if at >= self.build.0 && at < self.build.1 {
                    if let Some(allowed) = component_parents(name) {
                        if let Some(parent) = self.stack.last() {
                            if !allowed.iter().any(|allowed| allowed == parent) {
                                self.found.push((
                                    self.view.at(it.callee.span().start as usize),
                                    name.clone(),
                                    allowed.join(","),
                                ));
                            }
                        }
                    }
                }
            }
            let control_flow = component
                .as_deref()
                .is_some_and(|name| matches!(name, "ForEach" | "LazyForEach" | "Repeat"));
            let (Some(name), Some(body)) = (component, block) else {
                oxc_ast_visit::walk::walk_call_expression(self, it);
                return;
            };
            if control_flow {
                // 回调是这些调用的参数，不是子组件块：里面的组件仍然算栈顶那个组件的孩子。
                oxc_ast_visit::walk::walk_call_expression(self, it);
                return;
            }
            // 参数写在块之前，所以它们不在这个组件的块里：先走参数，再压栈走块。
            self.visit_expression(&it.callee);
            for argument in it
                .arguments
                .iter()
                .take(it.arguments.len().saturating_sub(1))
            {
                self.visit_argument(argument);
            }
            self.stack.push(name);
            for statement in &body.statements {
                self.visit_statement(statement);
            }
            self.stack.pop();
        }
    }
    let mut collect = Collect {
        view,
        build,
        stack: Vec::new(),
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `10905204`: a statement in a `build()` body that is neither a component call nor a builder
/// call, quoted as the reference quotes it (`'this.helper();' does not meet UI component syntax.`,
/// 10:7 of `fixtures/ui-non-component-statement`).
///
/// Only a `this.<method>(…)` statement is judged, and only when that method carries no `@Builder`:
/// a builder call is UI syntax, and telling every other statement apart (an `if`, a `ForEach`, a
/// component the SDK grew after this table was read) needs the loader's own kind table. The
/// statement is looked for anywhere in the body, since a nested component's statements are not
/// top-level ones.
pub(in crate::build::stage::ets_checker) fn non_component_statements(
    source: &str,
    body: (usize, usize),
    builders: &std::collections::HashSet<String>,
) -> Vec<(usize, String)> {
    let (start, end) = body;
    let text = &source[start..end];
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0usize;
    while let Some(at) = text[index..].find("this.") {
        let position = index + at;
        index = position + "this.".len();
        // A statement position: the nearest code before it opened or closed a block, or ended a
        // statement.
        let before = text[..position]
            .trim_end_matches(|c: char| c.is_whitespace())
            .len();
        let at_statement =
            before == 0 || matches!(bytes.get(before - 1), Some(b'{') | Some(b'}') | Some(b';'));
        if !at_statement {
            continue;
        }
        // 箭头函数体里的语句不是 UI 语法位置：`.onAction((e) => { … this.loadConfig(item) … })`
        // 里的调用与组件无关（`fixtures/configuration-page` 的 563:29，参考侧无诊断）。
        // 回退窗口必须落在字符边界上：源里满是中文注释，按字节退 400 会切在多字节字符中间
        // （实测 `fixtures/configuration-page` 在这里 panic）。
        let mut window_start = position.saturating_sub(400);
        while window_start > 0 && !text.is_char_boundary(window_start) {
            window_start -= 1;
        }
        if let Some(arrow) = text[window_start..position].rfind("=>") {
            let mut depth = 0i32;
            for byte in text[window_start + arrow + 2..position].bytes() {
                match byte {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
            }
            if depth > 0 {
                continue;
            }
        }
        let rest = &text[index..];
        let method: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if method.is_empty() || builders.contains(&method) {
            continue;
        }
        // 只有调用形式才算 UI 语法问题：`this.value = v;` 是赋值，参考侧不报
        // （`fixtures/ui-component-props` 的 exit=0）。
        if !rest[method.len()..].trim_start().starts_with('(') {
            continue;
        }
        let Some(close) = text[index..].find(';') else {
            continue;
        };
        let quoted = text[position..index + close + 1].trim().to_string();
        found.push((start + position, quoted));
    }
    found
}

/// Offsets of `Button("label") { … }` inside a statement: the label makes children illegal.
pub(in crate::build::stage::ets_checker) fn button_label_with_children(
    source: &str,
    statement: (usize, usize),
) -> Vec<usize> {
    let (start, end) = statement;
    let text = &source[start..end];
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0usize;
    while let Some(at) = text[index..].find("Button(") {
        let name_start = index + at;
        let before_is_word = name_start
            .checked_sub(1)
            .and_then(|previous| bytes.get(previous))
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'.');
        let mut cursor = name_start + "Button(".len();
        if before_is_word {
            index = cursor;
            continue;
        }
        let arguments = text[cursor..].trim_start();
        let labelled = arguments.starts_with('"')
            || arguments.starts_with('\'')
            || arguments.starts_with("$r(")
            || arguments.starts_with("Resource(");
        // Walk to the matching `)` of the call, then look for a block after it.
        let mut depth = 1usize;
        while cursor < bytes.len() && depth > 0 {
            match bytes[cursor] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            cursor += 1;
        }
        let after = text[cursor.min(text.len())..].trim_start();
        if labelled && after.starts_with('{') {
            found.push(start + name_start);
        }
        index = cursor;
    }
    found
}

/// `new CustomDialogController({ nope: … })`：未知名报在键上，两条句子合成一条
/// （`fixtures/ui-dialog-options` 的 15:65），**按 AST 定位**。
///
/// 参考侧是类型检查器对 `CustomDialogControllerOptions` 的可赋值性判定，对象字面量的键就是
/// 判据。树里的形状是现成的：`NewExpression` 的 callee 是 `CustomDialogController`，第一个
/// 实参是 `ObjectExpression`，每个属性一个键 —— 锚点取 `property.key` 的起点（实测 15:65 正是
/// `nope` 的那个 `n`）。原来「按顶层逗号切段、再在段里找第一个冒号、再用 `body.find(item)` 回
/// 找位置」的三步都不用了。
///
/// 消息里的字面量仍按原文切：值取属性值 span 的源文本，`spelled` 取它第一个 `(` 之前的部分
/// （参考侧打印的是 `{ nope: MyDialog; }`，类型名而不是整个 `new …()` 调用）。
///
/// 两份视图，`program` 与 `text` 是同一份：
///
/// * `(&parsed.program, source, None)` —— 字段初始化式、构造函数、普通方法体里的选项对象；
/// * `(&ui_program, &view.text, Some(view))` —— `build()` 体里的。`blank_build_bodies` 把
///   `build()` 体抹空，所以 `parsed.program` 里没有它；[`UiView`] 保留了这个体，参考侧的
///   visitor（`process_ui_syntax.js` 的 `u`）本来就是 `visitEachChild` 全树递归，`build()`
///   体内部的 `new CustomDialogController({…})` 一样会走到 `createCustomDialogController`，
///   所以这一段必须也判。视图不成立（`ui_view` 返回 `None`、或链尾子块被
///   `rewrite_chain_blocks` 搬动）时只有第一份，这是退化不是错误。
///
/// `View` 那一份里的 offset 是视图坐标（改写插入了 `, () =>` 这些字面量），锚点用
/// [`UiView::at`] 换回源坐标、键与值的原文从 `text` 切。
#[cfg(not(feature = "typed-checker"))]
pub(in crate::build::stage::ets_checker) fn dialog_option_violations(
    program: &Program<'_>,
    text: &str,
    view: Option<&UiView>,
) -> Vec<(usize, String)> {
    let Some(names) = DIALOG_OPTIONS.with(|cell| cell.borrow().clone()) else {
        return Vec::new();
    };
    struct Collect<'s> {
        text: &'s str,
        names: &'s std::collections::HashSet<String>,
        view: Option<&'s UiView>,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_new_expression(&mut self, it: &NewExpression<'a>) {
            oxc_ast_visit::walk::walk_new_expression(self, it);
            let Expression::Identifier(callee) = &it.callee else {
                return;
            };
            if callee.name.as_str() != CUSTOM_DIALOG_CONTROLLER {
                return;
            }
            let Some(Argument::ObjectExpression(object)) = it.arguments.first() else {
                return;
            };
            for property in &object.properties {
                let ObjectPropertyKind::ObjectProperty(property) = property else {
                    continue;
                };
                // 与原来的切段判据一致：方法简写与省略值的简写没有 `键: 值` 那一层。
                if property.method || property.shorthand {
                    continue;
                }
                let key_at = property.key.span();
                let key = self.text[key_at.start as usize..key_at.end as usize].trim();
                if key.is_empty() || self.names.contains(key) {
                    continue;
                }
                let value_at = property.value.span();
                let value = self.text[value_at.start as usize..value_at.end as usize].trim();
                let spelled = value.split('(').next().unwrap_or(value).trim();
                let at = key_at.start as usize;
                self.found.push((
                    self.view.map_or(at, |view| view.at(at)),
                    format!(
                        "Argument of type '{{ {key}: {spelled}; }}' is not assignable to parameter of type 'CustomDialogControllerOptions'. Object literal may only specify known properties, and '{key}' does not exist in type 'CustomDialogControllerOptions'."
                    ),
                ));
            }
        }
    }
    let mut collect = Collect {
        text,
        names: &names,
        view,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 没有 `build()` 的结构体里，方法体中的 UI 组件调用会被拒：
/// `UI component 'Column' cannot be used in this place.`（10905236，锚点是组件名），
/// 其后的 `{` 另报 `';' expected.`（10505001，锚点是 `{`）——
/// `fixtures/ui-missing-build` 的 6:5 / 6:14 / 7:7。
pub(in crate::build::stage::ets_checker) fn ui_in_struct_without_build(
    source: &str,
    components: &std::collections::HashSet<String>,
) -> Vec<(usize, &'static str, String)> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("struct ") {
        let start = from + at;
        let after = &source[start + "struct ".len()..];
        // 字节长度，不是字符数：下面 `after[..name_len]` 与 `start + "xxx ".len() + name_len`
        // 都是字节索引，非 ASCII 的声明名（`struct 中文组件`）用 `chars().count()` 会让切片落在
        // 字符中间 panic。
        let name_len = after
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
            .map_or(after.len(), |(at, _)| at);
        from = start + "struct ".len() + name_len.max(1);
        if name_len == 0 {
            continue;
        }
        let Some(open_rel) = after.find('{') else {
            continue;
        };
        let open = start + "struct ".len() + open_rel;
        let Some(close) = matching_brace(source, open) else {
            continue;
        };
        let body = &source[open + 1..close];
        if body.contains("build(") {
            continue;
        }
        for component in components {
            let needle = format!("{component}(");
            let mut cursor = 0usize;
            while let Some(hit) = body[cursor..].find(&needle) {
                let name_at = open + 1 + cursor + hit;
                let boundary = !source[..name_at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
                cursor += hit + needle.len();
                if !boundary {
                    continue;
                }
                found.push((
                    name_at,
                    "10905236",
                    format!("UI component '{component}' cannot be used in this place."),
                ));
                let line_end = source[name_at..]
                    .find('\n')
                    .map(|offset| name_at + offset)
                    .unwrap_or(close);
                if let Some(brace) = source[name_at..line_end].find('{') {
                    found.push((name_at + brace, "10505001", "';' expected.".to_string()));
                }
            }
        }
    }
    found
}

/// 父组件把一个不存在的 `$name` 传给子组件（10505001 + 10905314），**按 AST 定位**。
///
/// 判据与文本版相同：值位置上的 `$name`，且这个名字在文件里没有别处以裸形式出现过
/// （有声明时至少两处：声明处与引用处；参考侧的条件是 `!getSymbolAtLocation(initializer)`，
/// 与这个判据同效）。结构判据交给树：值位置就是 `ObjectProperty` 的 `value`；
/// `$r(…)` / `$rawfile(…)` 是 `CallExpression` 而不是 `Identifier`，不必再判「名字后面跟不跟
/// `(`」。锚点取 `$` 自己的 offset（实测 `fixtures/child-dollar-arg` 17:31）。
///
/// 属性名从 `key` 的 span 结束处往回取那段字母数字 —— 纯文本读取，与逐行扫时一致：
/// 带引号的键（`'a-b': $x`）在冒号之前没有字母数字，原来就跳过。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn dollar_reference_violations(
    program: &Program<'_>,
    view: &UiView,
    source: &str,
) -> Vec<(usize, String)> {
    let masked = mask_literals(source);
    struct Collect<'s> {
        view: &'s UiView,
        masked: &'s str,
        source: &'s str,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_object_property(&mut self, it: &ObjectProperty<'a>) {
            oxc_ast_visit::walk::walk_object_property(self, it);
            // `{ $x }` 是简写，源文本里没有 `: $x`，原来不判。
            if it.shorthand {
                return;
            }
            let Expression::Identifier(id) = &it.value else {
                return;
            };
            let Some(bare) = id.name.strip_prefix('$') else {
                return;
            };
            if bare.is_empty() {
                return;
            }
            // 名字在别处以裸形式声明过就合法：`LinkChild({ total: $count })` 里的 `$count`
            // 指向父组件的 `@State count`，参考侧按符号解析，符号存在就不报。
            let declared = self.masked.match_indices(bare).any(|(at, _)| {
                let before = self.masked[..at].chars().next_back();
                let after = self.masked[at + bare.len()..].chars().next();
                let left_ok = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '$'));
                let right_ok = after.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                left_ok && right_ok
            });
            if declared {
                return;
            }
            let key_end = self.view.at(it.key.span().end as usize);
            let property: String = self.source[..key_end.min(self.source.len())]
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if property.is_empty() {
                return;
            }
            self.found
                .push((self.view.at(id.span.start as usize), property));
        }
    }
    let mut collect = Collect {
        view,
        masked: &masked,
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `@Computed` 只能装饰 getter（10905116），连同它必然带的两条装饰器签名诊断，**按 AST 定位**。
///
/// 参考侧 `validate_ui_syntax.js::validateSingleDecorator`：
/// `n === COMPUTED_DECORATOR && e.parent && !isGetAccessor(e.parent)` → `addLog(..., e.getStart(), …)`
/// —— `e` 是**装饰器节点**，`getStart()` 就是那个 `@Computed` 的 `@`。实测
/// `fixtures/computed-on-field` 3:3 与 `fixtures/computed-on-property` 3:3 都锚在装饰器的 `@`
/// （装饰器自己占一行时也锚装饰器行，不锚成员行）。
///
/// 树里的判据是现成的：成员是不是 getter 就是 `MethodDefinitionKind::Get`，其余成员（属性、
/// 普通方法）挂 `@Computed` 都报。不限于 struct —— `@ObservedV2 class` 里的
/// `@Computed value: number = 1` 参考侧一样报（`fixtures/computed-on-property`）。
///
/// 第一条不是通用的类型推断：`@Computed` 装饰在字段上时返回类型恒为
/// `void | TypedPropertyDescriptor<unknown>`，所以按形状给固定文案。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn computed_on_field_violations(
    program: &Program<'_>,
) -> Vec<usize> {
    struct Collect {
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            for element in &it.body.body {
                let (decorators, accessor) = match element {
                    ClassElement::MethodDefinition(method) => {
                        (&method.decorators, method.kind == MethodDefinitionKind::Get)
                    }
                    ClassElement::PropertyDefinition(property) => (&property.decorators, false),
                    _ => continue,
                };
                if accessor {
                    continue;
                }
                for decorator in decorators {
                    if decorator_identifier(decorator) == Some("Computed") {
                        self.found.push(decorator.span.start as usize);
                    }
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect { found: Vec::new() };
    collect.visit_program(program);
    collect.found
}

/// `@Computed` 属性不能再定义 set 方法（10905130），**按 AST 定位**。
///
/// 参考侧 `log_message_collection.js::checkComputedGetter(e, t, o)`：`e` 是挂了 `@Computed`
/// 的 getter，`t` 是同一个类的另一个成员；`isSetAccessor(t)` 且同名 → `pos: t.getStart()`，
/// 即 `set` 关键字的位置（实测 `fixtures/computed-setter` 10:3）。
///
/// 树里「同名」就是同一个类体里两个成员的 `key.static_name()` 相等，且 setter 是
/// `MethodDefinitionKind::Set`。原来是在整份文件里找 `set <名字>`，另一个类的同名 setter 也会
/// 命中。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn computed_setter_violations(
    program: &Program<'_>,
) -> Vec<usize> {
    struct Collect {
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            let computed: Vec<String> =
                it.body
                    .body
                    .iter()
                    .filter_map(|element| {
                        let ClassElement::MethodDefinition(method) = element else {
                            return None;
                        };
                        if method.kind != MethodDefinitionKind::Get
                            || !method.decorators.iter().any(|decorator| {
                                decorator_identifier(decorator) == Some("Computed")
                            })
                        {
                            return None;
                        }
                        method.key.static_name().map(|name| name.to_string())
                    })
                    .collect();
            if computed.is_empty() {
                return;
            }
            for element in &it.body.body {
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                if method.kind != MethodDefinitionKind::Set {
                    continue;
                }
                let Some(name) = method.key.static_name() else {
                    continue;
                };
                if computed.iter().any(|computed| computed.as_str() == name) {
                    self.found.push(method.span.start as usize);
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect { found: Vec::new() };
    collect.visit_program(program);
    collect.found
}

/// `checkUsageOfReuseAttribute`（@3412..3651，码 @3639）与
/// `checkUsageOfReuseIdAttribute`（@3651..3893，码 @3881）。
///
/// 两条共用标志 `t` = `isReuseInV2(子组件类名)`，条件**相反**：
///   `checkUsageOfReuseAttribute(e,t,o){t||…}`   → `t` 为假时报 `10905248`
///   `checkUsageOfReuseIdAttribute(e,t,o){t&&…}` → `t` 为真时报 `10905249`
/// 调用点 process_component_build.js@63482 `parseRecycleId(e,t,r,i,a=!1)`：
///   `r&&0<e.arguments.length&&(…===RECYCLE_REUSE_ID?checkUsageOfReuseIdAttribute(e,a,i)… :
///    …===REUSE_ATTRIBUTE&&(checkUsageOfReuseAttribute(e,a,i),…)…,r.attrCount++)`
/// 常量（pre_define.js）：`RECYCLE_REUSE_ID="reuseId"`@15982、`REUSE_ATTRIBUTE="reuse"`@20077。
/// 「至少一个实参」才判。锚点 = 整条属性调用链的 `getStart()`，即 `Child` 起点。
pub(in crate::build::stage::ets_checker) fn reuse_attribute_violations(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    // 树优先：`--features syntax` 下属性链从 `query::ui::UiViews` 读，读不出（解析失败）才退回
    // 文本。默认构建里 `src/syntax` 不编译，这一句整个消失，走的就是下面这段文本扫描 ——
    // 与 `semantic_types::TypedLiteTypes` 同一个形态（第二个底座，不是第二套判据）。
    #[cfg(feature = "syntax")]
    if let Some(found) = reuse_attribute_violations_from_tree(source) {
        return found;
    }
    reuse_attribute_violations_text(source)
}

/// 规则 #30 的树侧读法。
///
/// 三个问题都在已交付的查询层里：[`crate::syntax::query::ui::UiViews`] 给属性链，
/// [`crate::syntax::query::decorators::Decorations`] 给 `@ReusableV2`，
/// [`crate::syntax::query::decl::Declarations`] 给「这个名字是文件里声明的 struct」。
/// 判据与文本版逐条相同（`isReuseInV2` 一个标志、两个相反的条件、至少一个实参），锚点都是
/// 子组件的起点（参考侧 `call.start`）。
///
/// `None` = 这份源码树解析不了。`.ets` 的 ArkUI 声明式语法比 TypeScript 宽，树在某些文件上
/// 没有答案；这时退回文本，而不是把「树没答」当成「没有违规」。
#[cfg(feature = "syntax")]
pub(in crate::build::stage::ets_checker) fn reuse_attribute_violations_from_tree(
    source: &str,
) -> Option<Vec<(usize, &'static str, String)>> {
    use crate::syntax::query::decl::{Declarations, Entry};
    let tree = crate::syntax::ast::SyntaxTree::parse(source).ok()?;
    let declarations = Declarations::of(&tree);
    // 两个 kind：`@Component struct` 走 `COMPONENT_DECLARATION`（`ItemKind::Component`），
    // 裸 `struct` 走 `STRUCT_DECLARATION`（`ItemKind::Struct`）。只取后者时带装饰器的组件一个
    // 都进不了这张表 —— 实测：`fixtures/reuse-attribute-v2` 的树侧因此一条违规都找不到。
    let structs: std::collections::HashSet<String> = [
        crate::syntax::ast::ItemKind::Component,
        crate::syntax::ast::ItemKind::Struct,
    ]
    .into_iter()
    .flat_map(|kind| declarations.of_kind(kind))
    .filter_map(Entry::name)
    .map(|name| name.to_string())
    .collect();
    // `isReuseInV2`（`process_custom_component.js@6738`）= `reuseComponentsV2.has(name)`，只在
    // struct 带 `@ReusableV2` 时被填充（`validate_ui_syntax.js@15054`）。
    let reuse_v2: std::collections::HashSet<String> =
        crate::syntax::query::decorators::Decorations::of(&tree)
            .named("ReusableV2")
            .filter(|decoration| decoration.anchor().declaration_kind().is_some())
            .filter_map(|decoration| decoration.anchor().name())
            .map(|name| name.to_string())
            .collect();
    let views = crate::syntax::query::ui::UiViews::of(&tree);
    let mut found: Vec<(usize, &'static str, String)> = Vec::new();
    for view in views.all() {
        if !structs.contains(view.name()) {
            continue;
        }
        let is_reuse_v2 = reuse_v2.contains(view.name());
        for attribute in view.attributes() {
            if !attribute.has_argument() {
                continue;
            }
            if attribute.name() == "reuseId" && is_reuse_v2 {
                found.push((
                    view.start(),
                    "10905249",
                    "The reuseId attribute is not applicable to custom components decorated with both '@ComponentV2' and '@ReusableV2'."
                        .to_string(),
                ));
            }
            if attribute.name() == "reuse" && !is_reuse_v2 {
                found.push((
                    view.start(),
                    "10905248",
                    "The reuse attribute is only applicable to custom components decorated with both '@ComponentV2' and '@ReusableV2'."
                        .to_string(),
                ));
            }
        }
    }
    Some(found)
}

/// 规则 #30 的文本读法（默认构建）。判据原文见上面两个 `checkUsageOf…` 的注释。
fn reuse_attribute_violations_text(source: &str) -> Vec<(usize, &'static str, String)> {
    let masked = mask_literals(source);
    let decls = struct_decls(source);
    let names: std::collections::HashSet<String> =
        decls.iter().map(|decl| decl.name.clone()).collect();
    let mut found = Vec::new();
    for call in child_calls(&masked, (0, masked.len()), &names) {
        let Some(child) = decls.iter().find(|decl| decl.name == call.name) else {
            continue;
        };
        // `isReuseInV2`（process_custom_component.js@6738）= `reuseComponentsV2.has(name)`，
        // 该集合只在 struct 带 `@ReusableV2` 时被填充（validate_ui_syntax.js@15054）。
        let is_reuse_v2 = child.has("ReusableV2");
        for (attribute, has_argument) in attribute_chain(&masked, call.paren.1 + 1) {
            if !has_argument {
                continue;
            }
            if attribute == "reuseId" && is_reuse_v2 {
                found.push((
                    call.start,
                    "10905249",
                    "The reuseId attribute is not applicable to custom components decorated with both '@ComponentV2' and '@ReusableV2'."
                        .to_string(),
                ));
            }
            if attribute == "reuse" && !is_reuse_v2 {
                found.push((
                    call.start,
                    "10905248",
                    "The reuse attribute is only applicable to custom components decorated with both '@ComponentV2' and '@ReusableV2'."
                        .to_string(),
                ));
            }
        }
    }
    found
}

/// `checkTwoWayComputed`（@690..1134，码 @1109）—— `10905129`。
///
/// 消费链：`validateStateManagement`（process_custom_component.js@46605）只在当前 struct 是
/// `@ComponentV2` 时把属性交给 @47048 `checkDoubleExclamationPropertyAssignment`，后者对
/// `X: this.Y!!` 调 @32586 `validateTwoWayComputed`，@690 的校验器再查 `Y` 的声明里有没有
/// **getter 且带 `@Computed`**。锚点 = `this.Y` 的 `getStart()`。
/// **按 AST 定位**：`@ComponentV2` 的 struct 的 `build()` 体里，子组件构造的参数对象中
/// 值是 `this.Y!!` 的那些，若 `Y` 是这个 struct 里带 `@Computed` 的 getter 就报；锚点 =
/// `this.Y` 的起点（参考侧 `validateTwoWayComputed` 的 `pos`）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn two_way_computed_violations(
    program: &Program<'_>,
    view: &UiView,
    facts: &std::collections::HashMap<String, StructFacts>,
) -> Vec<usize> {
    struct Collect<'s> {
        view: &'s UiView,
        facts: &'s std::collections::HashMap<String, StructFacts>,
        getters: std::collections::HashSet<String>,
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            let Some(id) = &it.id else {
                return;
            };
            let Some(facts) = self.facts.get(id.name.as_str()) else {
                return;
            };
            if !facts.decorators.contains("ComponentV2") || facts.computed_getters.is_empty() {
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
                self.getters = facts.computed_getters.clone();
                self.visit_function_body(body);
            }
        }

        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Some(Argument::ObjectExpression(object)) = it.arguments.first() else {
                return;
            };
            for property in &object.properties {
                let ObjectPropertyKind::ObjectProperty(property) = property else {
                    continue;
                };
                let Some(name) = this_double_non_null(&property.value) else {
                    continue;
                };
                if !self.getters.contains(&name) {
                    continue;
                }
                let at = self.view.at(property.value.span().start as usize);
                self.found.push(at);
            }
        }
    }
    let mut collect = Collect {
        view,
        facts,
        getters: std::collections::HashSet::new(),
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `checkIfReuseV2InRepeatTemplate`（@3165..3412，码 @3400）—— `10905247`。
///
/// 调用点 process_custom_component.js@3540：`checkIfReuseV2InRepeatTemplate(f,E,n,s)`，
/// `f` = 「在 `.template(…)` 第二实参里」标志、`E` = `isReuseInV2(子)`、`n` = 子组件表达式。
/// `f` 只有 `.template` 分支传 `!0`，`.each` 分支传形参 `s`（默认 `!1`）——所以
/// **`.each` 里的 `@ReusableV2` 不报**，把它判进去就是误报。锚点 = 子组件表达式 `getStart()`。
/// **按 AST 定位**：`.template(…)` 的**第二个实参**就是模板回调 —— 注意 `Repeat` 的箭头是它
/// 自己的实参，不是组件的尾随子块（做 `nesting` 时踩过：`ForEach`/`LazyForEach`/`Repeat`
/// 不能按子块压栈）。在回调体里找 struct 调用，子 struct 带 `@ReusableV2` 就报；锚点 =
/// 子组件表达式起点。`.each(…)` 那条路参考侧传的 `f` 是默认 `!1`，所以**不判**。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn repeat_template_reusable_v2_violations(
    program: &Program<'_>,
    view: &UiView,
    facts: &std::collections::HashMap<String, StructFacts>,
) -> Vec<usize> {
    struct Calls<'s> {
        view: &'s UiView,
        facts: &'s std::collections::HashMap<String, StructFacts>,
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Calls<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::Identifier(callee) = &it.callee else {
                return;
            };
            let Some(child) = self.facts.get(callee.name.as_str()) else {
                return;
            };
            if !child.decorators.contains("ReusableV2") {
                return;
            }
            let at = self.view.at(it.callee.span().start as usize);
            self.found.push(at);
        }
    }
    struct Collect<'s> {
        calls: Calls<'s>,
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::StaticMemberExpression(member) = &it.callee else {
                return;
            };
            if member.property.name.as_str() != "template" || it.arguments.len() < 2 {
                return;
            }
            // 第二个实参是模板回调（`.each` 的第一实参不算）。
            let template = &it.arguments[1];
            self.calls.found.clear();
            match template {
                Argument::ArrowFunctionExpression(arrow) => {
                    self.calls.visit_function_body(&arrow.body);
                }
                Argument::FunctionExpression(function) => {
                    if let Some(body) = &function.body {
                        self.calls.visit_function_body(body);
                    }
                }
                _ => {}
            }
            self.found.append(&mut self.calls.found);
        }
    }
    let mut collect = Collect {
        calls: Calls {
            view,
            facts,
            found: Vec::new(),
        },
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `checkIfAssignToStaticProps`（@1908..2106，消息 @2028）—— **无码 WARN**。
///
/// `function checkIfAssignToStaticProps(e,t,o,n){o.has(t)&&n.push({type:WARN,message:
/// "Static property '${t}' can not be initialized through the component constructor.",
/// pos:e.getStart()})}`：只看子 struct 的静态名集合里有没有这个属性名。
/// 两个调用点：process_custom_component.js@44031（V1 路径，第三个实参是
/// `regularStaticCollection.get(子类名)||new Set`）与 @17629（V2 路径，
/// `a.childStructInfo.staticPropertySet`）。锚点 = 该属性赋值的 `getStart()`。
/// `checkIfAssignToStaticProps`（@1908..2106）：组件构造时给子组件的**静态**属性赋值，
/// `fixtures` 里没有样本（0 条金标），判据取自参考侧：
/// `checkIfAssignToStaticProps(e,t,o,n){o.has(t)&&n.push({type:WARN, message:"Static property
/// '${t}' can not be initialized through the component constructor.", pos:e.getStart()})}`。
///
/// **按 AST 定位**：静态属性名集合来自声明（[`plain_static_members`]），赋值点来自
/// [`UiView`] 树里子组件构造的第一个实参对象字面量，锚点是那个键的起点。`build()` 体在
/// `parser_view` 里是空的，所以这份树只能来自 [`UiView`]。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn static_property_violations(
    program: &Program<'_>,
    view: &UiView,
    statics: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) -> Vec<(usize, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        statics: &'s std::collections::HashMap<String, std::collections::HashSet<String>>,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::Identifier(callee) = &it.callee else {
                return;
            };
            let Some(statics) = self.statics.get(callee.name.as_str()) else {
                return;
            };
            if statics.is_empty() {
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
                let Some(name) = property.key.static_name() else {
                    continue;
                };
                if !statics.contains(name.as_ref()) {
                    continue;
                }
                let at = self.view.at(property.key.span().start as usize);
                self.found.push((
                    at,
                    format!(
                        "Static property '{name}' can not be initialized through the component constructor."
                    ),
                ));
            }
        }
    }
    let mut collect = Collect {
        view,
        statics,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// 规则 #30 的两个讲法必须给出同一批违规。
///
/// 只在 `--features syntax` 下存在：默认构建里树那一侧根本不编译（`src/lib.rs:16-18`），
/// 这条门禁在那里无从谈起。语料是 `fixtures/**/*.ets` —— 规则只在 `.ets` 上跑
/// （`check_with_declarations_tree` 的 `if checker.lints`），`.ts` 不在它的判据里。
#[cfg(all(test, feature = "syntax"))]
mod tests {
    use super::{reuse_attribute_violations_from_tree, reuse_attribute_violations_text};

    /// Every `.ets` file under `fixtures/`, the corpus the S7/S8 gates use.
    fn corpus() -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![std::path::PathBuf::from("fixtures")];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|extension| extension.to_str()) == Some("ets") {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }

    /// 逐条 `(offset, code)` 相同：锚点都是子组件的起点，码都是 10905248 / 10905249。
    ///
    /// **解析失败的文件单独计数**：树没答（`None`）时生产路径退回文本，所以那不是分歧，
    /// 是一个已知边界；门禁要求这个数字为 0 才敢说两条路等价。
    #[test]
    fn the_tree_and_the_text_agree_on_the_fixture_corpus() {
        let mut files = 0usize;
        let mut hits = 0usize;
        let mut unparsed: Vec<String> = Vec::new();
        let mut diffs: Vec<String> = Vec::new();
        for path in corpus() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            files += 1;
            let mut text: Vec<(usize, &'static str)> = reuse_attribute_violations_text(&source)
                .into_iter()
                .map(|(at, code, _)| (at, code))
                .collect();
            let Some(tree) = reuse_attribute_violations_from_tree(&source) else {
                unparsed.push(path.display().to_string());
                continue;
            };
            hits += tree.len();
            let mut tree: Vec<(usize, &'static str)> =
                tree.into_iter().map(|(at, code, _)| (at, code)).collect();
            text.sort_unstable();
            tree.sort_unstable();
            if text != tree {
                diffs.push(format!(
                    "{}: text={:?} tree={:?}",
                    path.display(),
                    text,
                    tree
                ));
            }
        }
        assert!(
            files > 0,
            "the corpus walk found no .ets file; this test ran from the wrong directory"
        );
        assert!(
            unparsed.is_empty(),
            "{} file(s) the typed AST could not parse: {:?}",
            unparsed.len(),
            &unparsed[..unparsed.len().min(5)]
        );
        assert!(
            diffs.is_empty(),
            "{} disagreement(s): {:?}",
            diffs.len(),
            &diffs[..diffs.len().min(5)]
        );
        eprintln!(
            "reuse-attribute parity: {hits} violation(s) over {files} .ets file(s), 0 disagreement"
        );
    }
}
