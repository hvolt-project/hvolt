// `@Sendable` rules: the decorator's placement, the inheritance it allows, and the
// property shapes a `Sendable` class must spell out. Text scans over `ctx.source`.

use super::super::{strip_declaration_modifiers, ArktsRule, CheckCtx};

/// `@Sendable` 类上还挂了别的装饰器：参考侧报
/// `Only "@Sendable" decorator can be used on "Sendable" class
/// (arkts-sendable-class-decorator)`，锚在其它装饰器的 `@`
/// （`fixtures/arkts-sendable-class-decorator` 的 6:1）。
pub(in crate::build::stage::ets_checker) struct SendableClassDecorator;

impl ArktsRule for SendableClassDecorator {
    fn id(&self) -> &'static str {
        "arkts-sendable-class-decorator"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut block: Vec<(usize, String)> = Vec::new();
        for (this_line, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if let Some(rest) = trimmed.strip_prefix('@') {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                block.push((this_line + indent, name));
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            let is_class = trimmed.starts_with("class ") || trimmed.starts_with("export class ");
            if is_class {
                let has_sendable = block.iter().any(|(_, name)| name == "Sendable");
                if has_sendable {
                    for (at, name) in &block {
                        if name == "Sendable" {
                            continue;
                        }
                        found.push((*at, "ERROR", "10605158", "Only \"@Sendable\" decorator can be used on \"Sendable\" class (arkts-sendable-class-decorator)"
                                .to_string()));
                    }
                }
            }
            block.clear();
        }
        found
    }
}

/// `@Sendable` 类只能继承同样 `@Sendable` 的类：参考侧报
/// `The inheritance for "Sendable" classes is limited (arkts-sendable-class-inheritance)`，
/// 锚在父类名（`fixtures/arkts-sendable-inheritance` 的 6:29）。
pub(in crate::build::stage::ets_checker) struct SendableClassInheritance;

impl ArktsRule for SendableClassInheritance {
    fn id(&self) -> &'static str {
        "arkts-sendable-class-inheritance"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut sendable_classes: std::collections::HashSet<String> = Default::default();
        let lines: Vec<&str> = ctx.source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if line.trim() != "@Sendable" {
                continue;
            }
            let Some(next) = lines.get(index + 1) else {
                continue;
            };
            if let Some(rest) = next.trim_start().strip_prefix("class ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                sendable_classes.insert(name);
            }
        }
        if !sendable_classes.is_empty() {
            let mut offset = 0usize;
            let mut pending_sendable = false;
            for line in &lines {
                let this_line = offset;
                offset += line.len() + 1;
                if line.trim() == "@Sendable" {
                    pending_sendable = true;
                    continue;
                }
                if !pending_sendable {
                    continue;
                }
                let trimmed = line.trim_start();
                let Some(rest) = trimmed.strip_prefix("class ") else {
                    pending_sendable = false;
                    continue;
                };
                pending_sendable = false;
                let Some(at) = rest.find(" extends ") else {
                    continue;
                };
                let tail = &rest[at + " extends ".len()..];
                let parent: String = tail
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if parent.is_empty() || sendable_classes.contains(&parent) {
                    continue;
                }
                if let Some(position) = line.find(&parent) {
                    found.push((
                        this_line + position,
                        "ERROR",
                        "10605153",
                        "The inheritance for \"Sendable\" classes is limited (arkts-sendable-class-inheritance)"
                            .to_string(),
                    ));
                }
            }
        }
        found
    }
}

/// `@Sendable` 的字段/初始化约束，共三条：
/// · 用对象字面量初始化 Sendable 类型（7:25）→ 10605159
///   （`fixtures/arkts-sendable-obj-init`）；
/// · Sendable 类的字段缺类型注解（4:3）→ 10605171
///   （`fixtures/arkts-sendable-field-type`）；
/// · 计算属性名 `[key]: type` → 参考侧在同一行报两条：锚 `[` 出 10605160、
///   锚键表达式出 10605157（`fixtures/arkts-sendable-computed` 的 6:3、6:4）。
pub(in crate::build::stage::ets_checker) struct SendableExplicitFieldType;

impl ArktsRule for SendableExplicitFieldType {
    fn id(&self) -> &'static str {
        "arkts-sendable-explicit-field-type"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut sendable_classes: std::collections::HashSet<String> = Default::default();
        let mut pending = false;
        for (_, line) in ctx.line_index.lines() {
            let trimmed = line.trim_start();
            if trimmed == "@Sendable" {
                pending = true;
                continue;
            }
            if pending {
                if let Some(rest) = trimmed
                    .strip_prefix("class ")
                    .or_else(|| trimmed.strip_prefix("export class "))
                {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() {
                        sendable_classes.insert(name);
                    }
                }
                pending = false;
            }
        }
        if !sendable_classes.is_empty() {
            // 字段缺注解：在 `@Sendable` 类的类体里找 `name =` 形式。
            let mut in_sendable = false;
            let mut depth = 0i32;
            let mut class_depth = 0i32;
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                let indent = line.len() - trimmed.len();
                if !in_sendable {
                    if let Some(rest) = trimmed.strip_prefix("class ") {
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if sendable_classes.contains(&name) {
                            in_sendable = true;
                            class_depth = depth + 1;
                        }
                    }
                } else if depth == class_depth
                    && !trimmed.starts_with("//")
                    && !trimmed.starts_with('}')
                    && trimmed.contains('=')
                    && !trimmed.contains(':')
                    && !trimmed.starts_with("constructor")
                {
                    found.push((
                        this_line + indent,
                        "ERROR",
                        "10605171",
                        "Field in sendable class must have type annotation (arkts-sendable-explicit-field-type)"
                            .to_string()));
                }
                // 计算属性名 `[key]: type`：参考侧报两条
                // （`fixtures/arkts-sendable-computed` 的 6:3、6:4）。
                if in_sendable
                    && depth == class_depth
                    && trimmed.starts_with('[')
                    && trimmed.contains(']')
                {
                    {
                        found.push((
                            this_line + indent,
                            "ERROR",
                            "10605160",
                            "Computed property names are not allowed in \"Sendable\" classes and interfaces (arkts-sendable-computed-prop-name)"
                                .to_string()));
                        found.push((
                            this_line + indent + 1,
                            "ERROR",
                            "10605157",
                            "Only imported variables can be captured by \"Sendable\" class (arkts-sendable-imported-variables)"
                                .to_string()));
                    }
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if in_sendable && depth < class_depth {
                    in_sendable = false;
                }
                if depth < 0 {
                    depth = 0;
                }
            }
            // 对象字面量初始化 Sendable 类型。
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if !trimmed.starts_with("const ") && !trimmed.starts_with("let ") {
                    continue;
                }
                let Some(eq) = line.find(" = {") else {
                    continue;
                };
                let left = &line[..eq];
                if !sendable_classes
                    .iter()
                    .any(|name| left.contains(&format!(": {name}")))
                {
                    continue;
                }
                found.push((
                    this_line + eq + " = ".len(),
                    "ERROR",
                    "10605159",
                    "Objects of \"Sendable\" type can not be initialized using object literal or array literal (arkts-sendable-obj-init)"
                        .to_string()));
            }
        }
        found
    }
}

/// 类型位置上的 `Sendable`：参考侧报
/// `'Sendable' refers to a value, but is being used as a type here. Did you mean 'typeof Sendable'?`
/// （10505001），锚在 `Sendable`。装饰器写法的 `@Sendable` 行整行跳过；前面是
/// 标识符字符或 `.`、后面还接着标识符字符的都算值引用，也跳过。
///
/// 原块自带 `if checker.lints`——这条只在 `.ets` 上报，所以规则自己拿着
/// `ctx.lints`，与搬过来之前一样。
pub(in crate::build::stage::ets_checker) struct SendableAsType;

impl ArktsRule for SendableAsType {
    fn id(&self) -> &'static str {
        "ts-sendable-used-as-type"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        if ctx.lints {
            for (this_line, line) in ctx.line_index.lines() {
                let trimmed = line.trim_start();
                if trimmed.contains("@Sendable") {
                    continue;
                }
                let mut from = 0usize;
                while let Some(at) = line[from..].find("Sendable") {
                    let start = from + at;
                    from = start + "Sendable".len();
                    let before_ok = !line[..start]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
                    let after_ok = !line[start + "Sendable".len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    if !before_ok || !after_ok {
                        continue;
                    }
                    let before = line[..start].trim_end();
                    let is_type = before.ends_with('(')
                        || before.ends_with(':')
                        || before.ends_with('|')
                        || before.ends_with('<');
                    if !is_type {
                        continue;
                    }
                    found.push((
                    this_line + start,
                    "ERROR",
                    "10505001",
                    "'Sendable' refers to a value, but is being used as a type here. Did you mean 'typeof Sendable'?"
                                            .to_string(),
                ));
                }
            }
        }
        found
    }
}

/// `@Sendable` 的两条约束（`fixtures/arkts-sendable-definite`、
/// `fixtures/arkts-sendable-decorator`）：
/// · `@Sendable` 类里的 `field!:` 定值断言 →
///   `Definite assignment assertion is not allowed in "Sendable" classes
///   (arkts-sendable-definite-assignment)`（10605155），锚在字段名（4:3）；
/// · `@Sendable` 用在 class/function/typeAlias 之外 →
///   `The "@Sendable" decorator can only be used on "class", "function" and "typeAlias"
///   (arkts-sendable-decorator-limited)`（10605180），锚在 `@Sendable`（2:1）。
pub(in crate::build::stage::ets_checker) struct SendableDecoratorConstraints;

impl ArktsRule for SendableDecoratorConstraints {
    fn id(&self) -> &'static str {
        "arkts-sendable-decorator-limited"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let lines: Vec<&str> = ctx.source.lines().collect();
        let mut offset = 0usize;
        let mut pending_sendable: Option<usize> = None;
        let mut sendable_class_depth: Option<i32> = None;
        let mut depth = 0i32;
        for line in &lines {
            let this_line = offset;
            offset += line.len() + 1;
            let trimmed = line.trim_start();
            let indent = line.len() - trimmed.len();
            if trimmed == "@Sendable" {
                pending_sendable = Some(this_line + indent);
                continue;
            }
            if let Some(at) = pending_sendable {
                // 参考侧 `tsc.js` 里 ArkTSLinter 的 `handleDecorator`
                // （`typescript.js:164907`）：装饰符名是 `Sendable` 且
                // `decorator.parent.kind` 不在 `SENDABLE_DECORATOR_NODES`
                // （`typescript.js:160016`：ClassDeclaration 264 / FunctionDeclaration 263 /
                // TypeAliasDeclaration 268）时报 `SendableDecoratorLimited`
                // （FaultID 107 → cookBook 180，`typescript.js:162536`）→ 控制台 10605180。
                //
                // 判的是**装饰目标节点的 kind**，不是源代码的下一行：`@Sendable @Observed
                // class` 的两个装饰符挂在同一个 ClassDeclaration 上，所以这里只有「别的
                // 装饰符不许与 @Sendable 同用」那一条（10605158：`ClassDeclaration` 访问器
                // `typescript.js:163925` → `handleSendableClassDecorators`
                // `typescript.js:163353`，锚在非 Sendable 装饰符节点起点）。
                //
                // 锚点：`incrementCounters`（`typescript.js:163003`）取 `getHighlightRange`
                // 的起点，即装饰符节点的起点。
                // 回归验证：`probes/probe-sendable-trigger-observed`、
                // `fixtures/arkts-sendable-decorator`（后者是挂在 struct 上，10605180 + WARN）。
                //
                // 空行、注释、别的装饰符、`export`/`abstract` 这类修饰符都不改变节点 kind。
                if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('@') {
                    continue;
                }
                let declaration = strip_declaration_modifiers(trimmed);
                let allowed = declaration.starts_with("class ")
                    || declaration.starts_with("function ")
                    || declaration.starts_with("type ");
                if !allowed {
                    found.push((
                        at,
                        "ERROR",
                        "10605180",
                        "The \"@Sendable\" decorator can only be used on \"class\", \"function\" and \"typeAlias\" (arkts-sendable-decorator-limited)"
                            .to_string(),
                    ));
                    // 参考侧对挂在 struct 上的 `@Sendable` 再补一条 WARN，锚在装饰器名
                    // （`fixtures/arkts-sendable-decorator` 的 2:2）。只有声明本身是
                    // struct 时才有这一条：文件后面另有 struct 不是理由。
                    if let Some(rest) = declaration.strip_prefix("struct ") {
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !name.is_empty() {
                            found.push((
                                at + 1,
                                "WARN",
                                "-",
                                format!("The struct '{name}' use invalid decorator."),
                            ));
                        }
                    }
                } else if declaration.starts_with("class ") {
                    sendable_class_depth = Some(depth + 1);
                }
                pending_sendable = None;
            }
            if let Some(class_depth) = sendable_class_depth {
                if depth >= class_depth {
                    if let Some(bang) = trimmed.find("!:") {
                        let field_start = trimmed[..bang]
                            .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                            .map(|index| index + 1)
                            .unwrap_or(0);
                        found.push((
                            this_line + indent + field_start,
                            "ERROR",
                            "10605155",
                            "Definite assignment assertion is not allowed in \"Sendable\" classes (arkts-sendable-definite-assignment)"
                                .to_string(),
                        ));
                    }
                }
                if line.contains('}') && depth + line.matches('}').count() as i32 <= class_depth {
                    sendable_class_depth = None;
                }
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth < 0 {
                depth = 0;
            }
        }
        found
    }
}

/// `@Sendable` 类的字段（`fixtures/arkts-sendable-props`）：
/// · 字段类型不是 Sendable 数据类型 → `Properties in "Sendable" classes and interfaces
///   must have a Sendable data type (arkts-sendable-prop-types)`（10605154），锚在字段名
///   （7:3、8:3）；
/// · 字段初值 `new <非 Sendable 类>()` → `Only imported variables can be captured by
///   "Sendable" class (arkts-sendable-imported-variables)`（10605157），锚在类名（7:27）。
pub(in crate::build::stage::ets_checker) struct SendablePropertyTypes;

impl ArktsRule for SendablePropertyTypes {
    fn id(&self) -> &'static str {
        "arkts-sendable-prop-types"
    }

    fn check(&self, ctx: &CheckCtx<'_>) -> Vec<(usize, &'static str, &'static str, String)> {
        let mut found = Vec::new();
        let mut sendable_classes: std::collections::HashSet<String> = Default::default();
        // 每个 `@Sendable` 类的类型参数：`isSendableType` 把 `TypeParameter` 位也算 Sendable
        // 数据类型，所以 `class GenericBox<T extends Base>` 的 `value: T` 不报（实测
        // `probes/probe-sendable-generic-extends` 与 `probes/probe-rule-generic-unconstrained`
        // 参考侧都是零诊断）。
        let mut sendable_type_parameters: std::collections::HashMap<
            String,
            std::collections::HashSet<String>,
        > = Default::default();
        let lines: Vec<&str> = ctx.source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if line.trim() != "@Sendable" {
                continue;
            }
            if let Some(next) = lines.get(index + 1) {
                if let Some(rest) = next.trim_start().strip_prefix("class ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    sendable_type_parameters.insert(name.clone(), class_type_parameters(rest));
                    sendable_classes.insert(name);
                }
            }
        }
        if !sendable_classes.is_empty() {
            let mut offset = 0usize;
            let mut inside_sendable = false;
            let mut depth = 0i32;
            // 当前正扫描的那个 `@Sendable` 类的类型参数（见本轮上方的收集）。
            let mut type_parameters: std::collections::HashSet<String> = Default::default();
            for (index, line) in lines.iter().enumerate() {
                let this_line = offset;
                offset += line.len() + 1;
                let trimmed = line.trim_start();
                let indent = line.len() - trimmed.len();
                if trimmed == "@Sendable" {
                    inside_sendable = true;
                    depth = 0;
                    type_parameters.clear();
                    if let Some(next) = lines.get(index + 1) {
                        if let Some(rest) = next.trim_start().strip_prefix("class ") {
                            let name: String = rest
                                .chars()
                                .take_while(|c| c.is_alphanumeric() || *c == '_')
                                .collect();
                            if let Some(parameters) = sendable_type_parameters.get(&name) {
                                type_parameters = parameters.clone();
                            }
                        }
                    }
                    continue;
                }
                if !inside_sendable {
                    continue;
                }
                depth += line.matches('{').count() as i32;
                depth -= line.matches('}').count() as i32;
                if depth <= 0 && line.contains('}') && !line.contains('{') {
                    inside_sendable = false;
                    continue;
                }
                // 字段声明：`<modifiers> <name>[?]: <type> [= init]`，缩进一级。
                let Some(colon) = trimmed.find(':') else {
                    continue;
                };
                let pre = &trimmed[..colon];
                let name_start = pre
                    .rfind(|c: char| c.is_whitespace())
                    .map(|index| index + 1)
                    .unwrap_or(0);
                // 可选成员写作 `cb?: () => void`：问号不是名字的一部分
                // （`fixtures/sendable-optional` 的 `value?: number` 仍然判类型）。
                let field = pre[name_start..].trim_end_matches('?');
                if field.is_empty()
                    || !field
                        .chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                {
                    continue;
                }
                if indent == 0 || field == "constructor" {
                    continue;
                }
                let after = trimmed[colon + 1..].trim_start();
                let declared: String = after
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                // 类型文本到类型结束（`;` 或赋值 `=`）为止：联合类型与函数类型都要整段看。
                // `=>` 里的 `=` 不是赋值。
                let type_text = &after[..type_annotation_end(after)];
                // 判据链（参考侧）：
                // * `handleSendableClassProperty`（`typescript.js:163525`）：类声明
                //   `hasSendableDecorator` 时，`!isSendableTypeNode(node.type)` →
                //   `SendablePropType`（FaultID 81 → cookBook 154，
                //   `typescript.js:162510`）→ 控制台 10605154，锚在属性声明节点起点。
                //   接口那一半是 `handleSendableInterfaceProperty`
                //   （`typescript.js:163605`），只在接口本身是 Sendable 类型时判。
                // * `isSendableTypeNode`（`typescript.js:161554`）：去括号；联合类型要**每
                //   一个**成员都 Sendable；typeAlias 递归进右值；const enum 直接放行。
                // * `isSendableType`（`typescript.js:161577`）：primitive（Boolean/Number/
                //   String/BigInt/Null/Undefined）**加 TypeParameter**、`@Sendable` 的
                //   typeAlias、`@Sendable` 函数、Sendable 类或接口（`typescript.js:161609`）。
                //   函数**类型**永远不合格：`isSendableFunction`（`typescript.js:161771`）
                //   要求调用签名的声明是一项**带 `@Sendable` 的 FunctionDeclaration**，而函数
                //   类型的声明是 FunctionTypeNode。
                // 回归验证：`probes/probe-sendable-fnmember`（4:3 / 5:3）、
                // `probes/probe-rule-sendable-fn-union`（4:3）、
                // `fixtures/arkts-sendable-props`。
                let is_function_type = type_text.contains("=>");
                if declared.is_empty() && !is_function_type {
                    continue;
                }
                let sendable_type = matches!(
                    declared.as_str(),
                    "number" | "string" | "boolean" | "bigint"
                ) || type_parameters.contains(&declared)
                    || sendable_classes.contains(&declared);
                // `number[]` 这类数组不是 Sendable。
                let is_array = after[declared.len()..].trim_start().starts_with('[');
                if !sendable_type || is_array || is_function_type {
                    found.push((
                        this_line + indent,
                        "ERROR",
                        "10605154",
                        "Properties in \"Sendable\" classes and interfaces must have a Sendable data type (arkts-sendable-prop-types)"
                            .to_string(),
                    ));
                }
                // 字段初值里 `new Plain()`：捕获了本文件里的非 Sendable 类。
                if let Some(at) = after.find("new ") {
                    let created: String = after[at + "new ".len()..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                        .collect();
                    if !created.is_empty() && !sendable_classes.contains(&created) {
                        // 锚在 `new` 之后的类名（7:27），不是字段类型里的同名标识符（7:10）。
                        if let Some(position) = line.find(&format!("new {created}")) {
                            found.push((
                                this_line + position + "new ".len(),
                                "ERROR",
                                "10605157",
                                "Only imported variables can be captured by \"Sendable\" class (arkts-sendable-imported-variables)"
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
        }
        found
    }
}

/// `class` 关键字之后那段的类型参数名：`GenericBox<T extends Base, U>` → {`T`, `U`}。
///
/// 只认紧跟在类名后面的 `<…>`：`class X extends A<B>` 里的 `<B>` 是父类的类型实参，不是
/// 本类的类型参数。
fn class_type_parameters(rest: &str) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    let Some(open) = rest.find('<') else {
        return names;
    };
    if rest[..open].contains(' ') || rest[..open].contains('{') {
        return names;
    }
    let tail = &rest[open + 1..];
    let mut depth = 0usize;
    let mut end = tail.len();
    for (index, ch) in tail.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => {
                if depth == 0 {
                    end = index;
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    for part in tail[..end].split(',') {
        let name: String = part
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if !name.is_empty() {
            names.insert(name);
        }
    }
    names
}

/// 类型注解文本的结束位置：`;` 或赋值 `=`（`=>` 里的 `=` 不算），括号内的运算符不算。
///
/// `cb?: () => void` 的类型是整段 `() => void`；按第一个 `=` 切会把箭头切成 `() `，于是
/// 「函数类型不是 Sendable」这条判据永远看不到 `=>`（实测 `probes/probe-sendable-fnmember`
/// 的 10605154 因此漏报）。
fn type_annotation_end(after: &str) -> usize {
    let bytes = after.as_bytes();
    let mut depth = 0i32;
    for (index, ch) in after.char_indices() {
        match ch {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ';' if depth <= 0 => return index,
            '=' if depth <= 0 && bytes.get(index + 1) != Some(&b'>') => return index,
            _ => {}
        }
    }
    after.len()
}
