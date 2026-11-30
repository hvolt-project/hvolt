//! ArkUI 成员与属性表达式的文本规则：`@Computed` 的 getter/setter、`@Track`、
//! `v1`/`v2` 状态混用、`$` 引用与 `$` 事件、双向绑定、`@ReusableV2` 模板、
//! 静态属性、装饰器位置与 `observed` 继承。判据全是 `ctx.source` 上的文本扫描。

use super::super::{
    decorators_before, extend_scope_violations, known_attributes, mask_literals,
    reuse_attribute_violations, systemapi_attributes, TextFinding,
};

pub(in super::super) fn v1_property_of_v2_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, message) in v1_property_of_v2_violations_text(source) {
        found.push((Some(at), "ERROR", "10905348", message));
    }
    found
}

pub(in super::super) fn v2_decorator_on_method_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, message) in v2_decorator_on_method_violations_text(source) {
        found.push((Some(at), "ERROR", "10905346", message));
    }
    found
}

pub(in super::super) fn track_trace_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, code, message) in track_trace_violations_text(source) {
        found.push((Some(at), "ERROR", code, message));
    }
    found
}

pub(in super::super) fn computed_on_field_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for at in computed_on_field_violations_text(source) {
        let messages = [
            (
                "10505001",
                "Decorator function return type is 'void | TypedPropertyDescriptor<unknown>' but is expected to be 'void' or 'any'. Type 'TypedPropertyDescriptor<unknown>' is not assignable to type 'void'.",
            ),
            (
                "10505001",
                "Unable to resolve signature of property decorator when called as an expression.",
            ),
            ("10905116", "'@Computed' can only decorate 'GetAccessor'."),
        ];
        for (code, message) in messages {
            found.push((Some(at), "ERROR", code, message.to_string()));
        }
    }
    found
}

pub(in super::super) fn computed_setter_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for at in computed_setter_violations_text(source) {
        found.push((
            Some(at),
            "ERROR",
            "10905130",
            "A property decorated by '@Computed' cannot define a set method.".to_string(),
        ));
    }
    found
}

pub(in super::super) fn reuse_attribute_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, code, message) in reuse_attribute_violations(source) {
        found.push((Some(at), "ERROR", code, message));
    }
    found
}

pub(in super::super) fn declaration_decorator_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, code, message) in declaration_decorator_violations_text(source) {
        found.push((Some(at), "ERROR", code, message));
    }
    found
}

pub(in super::super) fn observed_heritage_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, code, message) in observed_heritage_violations_text(source) {
        found.push((Some(at), "ERROR", code, message));
    }
    found
}

/// 兜底：解析失败的文件（`early_text_diagnostics`）走原来的逐行扫描。
pub(in super::super) fn v2_decorator_on_method_violations_text(
    source: &str,
) -> Vec<(usize, String)> {
    // @Computed 本来就该挂 getter、@Monitor 挂方法也是正常用法，两者都不在这里判
    // （fixtures/component-v2 的 12:3 与 15:3 被误报过）。
    const V2_MEMBER: [&str; 6] = ["Local", "Param", "Once", "Event", "Provider", "Consumer"];
    let masked = mask_literals(source);
    let lines: Vec<&str> = masked.split('\n').collect();
    let mut found = Vec::new();
    let mut offset = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        let Some(tag) = trimmed.strip_prefix('@') else {
            offset += line.len() + 1;
            continue;
        };
        let name: String = tag
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !V2_MEMBER.contains(&name.as_str()) {
            offset += line.len() + 1;
            continue;
        }
        let rest = tag[name.len()..].trim_start();
        let mut subject = rest.to_string();
        if subject.is_empty() {
            if let Some(next) = lines.get(index + 1) {
                subject = next.trim_start().to_string();
            }
        }
        let head: String = subject
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !head.is_empty() && subject[head.len()..].starts_with('(') {
            found.push((
                offset + (line.len() - trimmed.len()),
                format!("'@{name}' can only decorate member property."),
            ));
        }
        offset += line.len() + 1;
    }
    found
}

/// 兜底：解析失败的文件走原来的逐行扫描。
pub(in super::super) fn v1_property_of_v2_violations_text(source: &str) -> Vec<(usize, String)> {
    const V1: [&str; 4] = ["State", "Prop", "Link", "Provide"];
    let masked = mask_literals(source);
    // 本文件里被 @ObservedV2 装饰的类名，就地扫出来，调用点不必带 self。
    let mut observed_v2: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut scan_offset = 0usize;
        for line in masked.split('\n') {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("class ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let is_v2 = decorators_before(&masked, scan_offset).is_some_and(|list| {
                    list.iter().any(|(_, decorator)| decorator == "ObservedV2")
                });
                if is_v2 {
                    observed_v2.insert(name);
                }
            }
            scan_offset += line.len() + 1;
        }
    }
    let mut found = Vec::new();
    let mut offset = 0usize;
    for line in masked.split('\n') {
        let trimmed = line.trim_start();
        let Some(tag) = trimmed.strip_prefix('@') else {
            offset += line.len() + 1;
            continue;
        };
        let name: String = tag
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if !V1.contains(&name.as_str()) {
            offset += line.len() + 1;
            continue;
        }
        let rest = tag[name.len()..].trim_start();
        let head: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        let after_head = &rest[head.len()..];
        let Some(annotation) = after_head.trim_start().strip_prefix(':') else {
            offset += line.len() + 1;
            continue;
        };
        let type_name: String = annotation
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
            .collect();
        let type_name = type_name.split('.').next_back().unwrap_or("").to_string();
        if !type_name.is_empty() && observed_v2.contains(&type_name) {
            found.push((
                offset + (line.len() - trimmed.len()) + 1,
                format!(
                    "The type of the '@{name}' property can not be a class decorated with '@ObservedV2'."
                ),
            ));
        }
        offset += line.len() + 1;
    }
    found
}

/// 兜底：解析失败的文件走原来的逐行扫描。
pub(in super::super) fn track_trace_violations_text(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    let masked = mask_literals(source);
    let mut found = Vec::new();
    let mut offset = 0usize;
    // 往上找最近的容器声明：true 是 struct，false 是 class。
    let mut container: Option<(bool, usize)> = None;
    for line in masked.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("struct ") {
            container = Some((true, offset));
        } else if trimmed.starts_with("class ") {
            container = Some((false, offset));
        }
        // @Computed 在不是 @ObservedV2 的 class 里用的是另一种措辞（member 'method'，
        // 实测 fixtures/observe-class-with-computed 5:4）。
        if trimmed.starts_with("@Computed") {
            if let Some((false, container_start)) = container {
                let is_v2 = decorators_before(&masked, container_start)
                    .is_some_and(|list| list.iter().any(|(_, name)| name == "ObservedV2"));
                if !is_v2 {
                    found.push((
                        offset + (line.len() - trimmed.len()) + 1,
                        "10905343",
                        "The '@Computed' can decorate only member 'method' within a 'class' decorated with '@ObservedV2'."
                            .to_string(),
                    ));
                }
            }
        }
        for tag in ["@Track", "@Trace"] {
            if !trimmed.starts_with(tag) {
                continue;
            }
            let name_start = offset + (line.len() - trimmed.len()) + 1;
            match container {
                Some((true, _)) => found.push((
                    name_start,
                    "10905345",
                    format!("The '{tag}' decorator can decorate only member variables of a class."),
                )),
                Some((false, container_start)) => {
                    // 只有 @Trace 要求 @ObservedV2；@Track 在 @Observed class 里合法
                    // （fixtures/track-on-observed-v1 的参考侧一条不报）。但 @Track 出现在
                    // @ObservedV2 class 里是 10905344（fixtures/track-in-observedv2 3:4）。
                    if tag != "@Trace" {
                        let is_v2 = decorators_before(&masked, container_start)
                            .is_some_and(|list| list.iter().any(|(_, name)| name == "ObservedV2"));
                        if is_v2 {
                            found.push((
                                name_start,
                                "10905344",
                                "'@Track' cannot be used with classes decorated by '@ObservedV2.' Use the '@Trace' decorator instead."
                                    .to_string(),
                            ));
                        }
                        continue;
                    }
                    let is_v2 = decorators_before(&masked, container_start)
                        .is_some_and(|list| list.iter().any(|(_, name)| name == "ObservedV2"));
                    if !is_v2 {
                        found.push((
                            name_start,
                            "10905343",
                            format!(
                                "The '{tag}' can decorate only member 'variables' within a 'class' decorated with '@ObservedV2'."
                            ),
                        ));
                    }
                }
                None => {}
            }
        }
        offset += line.len() + 1;
    }
    found
}

/// 兜底：没有树可读时（解析失败的文件走 `early_text_diagnostics`）退回原来的逐行扫描。
pub(in super::super) fn computed_on_field_violations_text(source: &str) -> Vec<usize> {
    let masked = mask_literals(source);
    let lines: Vec<&str> = masked.split('\n').collect();
    let mut found = Vec::new();
    let mut offset = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        // 不限于 struct 体：@ObservedV2 class 里的 @Computed value: number = 1 同样出这三条
        // （fixtures/computed-on-property 与 fixtures/computed-on-field 的参考侧输出一致）。
        if trimmed.starts_with("@Computed") {
            let mut rest = trimmed.trim_start_matches("@Computed").trim_start();
            // 装饰器可以单独占一行，成员写在下一行（fixtures/computed-on-property 的
            // @Computed 与 value: number = 1; 就是分开的两行）。
            if rest.is_empty() {
                let Some(next) = lines.get(index + 1) else {
                    offset += line.len() + 1;
                    continue;
                };
                rest = next.trim_start();
            }
            let is_accessor = rest.starts_with("get ");
            let is_field = rest
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
            if is_field && !is_accessor {
                found.push(offset + (line.len() - trimmed.len()));
            }
        }
        offset += line.len() + 1;
    }
    found
}

/// 兜底：同 [`computed_on_field_violations_text`]。
pub(in super::super) fn computed_setter_violations_text(source: &str) -> Vec<usize> {
    let masked = mask_literals(source);
    let mut found = Vec::new();
    let bytes = masked.as_bytes();
    let mut from = 0usize;
    while let Some(at) = masked[from..].find("@Computed") {
        let start = from + at;
        from = start + "@Computed".len();
        let after = masked[from..].trim_start();
        let Some(get_rest) = after.strip_prefix("get ") else {
            continue;
        };
        let name: String = get_rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if name.is_empty() {
            continue;
        }
        let set_pattern = format!("set {name}");
        let mut pos = from;
        while let Some(hit) = masked[pos..].find(&set_pattern) {
            let abs = pos + hit;
            pos = abs + set_pattern.len();
            if abs > 0 {
                let prev = bytes[abs - 1];
                if !(prev == b' ' || prev == b'\t' || prev == b'\n' || prev == b'}') {
                    continue;
                }
            }
            found.push(abs);
        }
    }
    found
}

/// 声明级装饰器组合：`@Extend` 只能全局（10905113）、`@Observed` 与 `@ObservedV2` 不能同用
/// （10905226）、`@ComponentV2` 不能与 `@Component`/`@Reusable`/`@CustomDialog` 同用（10905229）。
///
/// 三个锚点都是实测的：`fixtures/extend-in-method` 2:4（装饰器名的第一个字母）、
/// `fixtures/observed-both-v2` 1:1（第一个装饰器的 @）、
/// `fixtures/componentv2-and-v1` 3:7（`struct` 关键字结束处）。
pub(in super::super) fn declaration_decorator_violations_text(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    const COMPONENT_ONLY: [&str; 3] = ["Component", "Reusable", "CustomDialog"];
    // 注释与字符串里的 `@Extend` / `struct` / `class` 不算（`fixtures/extend-after-export-default`
    // 的注释里就有 `@Extend`，按原文扫会误报 10905113）。`mask_literals` 等长替换，偏移不变。
    let masked = mask_literals(source);
    // `10905228` 的判据集合里还有**本文件**声明的 `@Styles` 名：`validate_ui_syntax.js` 的
    // `collectStyles` 把它们写进 `BUILDIN_STYLE_NAMES`，于是同文件的 `struct <样式名>` 撞上
    // 内建属性名。参考侧的这一步读的是全局 Set（`component_map.js` 的模块级值），这里只合并
    // 本文件的那一部分：全局表在 hvolt 是 `BUILTIN_STYLE_TABLES`，是 `thread_local`，且一次构建
    // 只发布一次，往里面塞文件级名字会让后一个文件看到前一个文件的答案。
    //
    // 与「顺序无关」的由来，不是猜的：`validateUISyntax` 先跑 `checkComponentDecorator`
    // （整文件的顶层 struct 逐个判名，10905228 在这里），后跑 `checkUISyntax`
    // （`visitAllNode` → `methodDecoratorCollect` → `collectStyles` 才登记名字），所以**同一遍
    // 里**文件自己的 `@Styles` 压不住任何 struct。真正让同文件生效的是第二遍：
    // `pre_process.js::preProcess` 先 `validateUISyntax(原始源)`，再 `parseVisual(…)`，后者对
    // 同一文件再调一次 `validateUISyntax`，而 `BUILDIN_STYLE_NAMES` 从不清空
    // （`resetValidateUiSyntax` 的 `clear()` 列表里没有它）—— 第二遍判名时文件自己的名字已在
    // 集合里。于是「声明的 `@Styles` 在 struct 之前还是之后」不影响答案，采集整份文件的。
    //
    // 不照抄的只有一处：参考侧那张全局集从不重置，前一个文件的 `@Styles` 会漏进后一个文件的
    // 判定。那是串味不是判据，所以这里按文件取。
    //
    // `mask_builder_decorators` 是 `@Styles` 声明唯一的解析者（`StyleFn` 连 `@` 的偏移一起给），
    // 按原文再扫一遍会变成第二个解析器；`masked.contains` 只是让没有 `@Styles` 的文件（绝大多数）
    // 不必多跑一趟 tokenize —— 注释和字符串已被 `mask_literals` 抹掉，所以它不会误触发。
    let local_styles: std::collections::HashSet<String> = if masked.contains("@Styles") {
        crate::build::stage::process_ui_syntax::mask_builder_decorators(source)
            .styles
            .into_iter()
            .map(|style| style.name)
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    // 10905113 是纯文本判据，见 [`extend_scope_violations`]。
    let mut found = extend_scope_violations(&masked);
    // 10905229：`struct` 前面同时有 `@ComponentV2` 和 V1 那三个之一。
    let mut from = 0usize;
    while let Some(at) = masked[from..].find("struct") {
        let start = from + at;
        from = start + "struct".len();
        if start > 0
            && masked[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let name: String = source[from..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let Some(decorators) = decorators_before(&masked, start) else {
            continue;
        };
        let names: Vec<&str> = decorators.iter().map(|(_, n)| n.as_str()).collect();
        // 10905228：struct 名不能与内建属性同名（锚在 `struct` 关键字之后，实测 2:7）。
        // `systemApi: true` 的组件把自己的属性名让出来（`COMPONENT_SYSTEMAPI_NAMES`），
        // 参考实现的判定是 `BUILDIN_STYLE_NAMES.has(t) && !COMPONENT_SYSTEMAPI_NAMES.has(t)`；
        // 本文件声明的 `@Styles` 名在被 `collectStyles` 登记后也属于前者（见上面 `local_styles`）。
        if !name.is_empty()
            && (known_attributes().contains(&name) || local_styles.contains(&name))
            && !systemapi_attributes().contains(&name)
        {
            found.push((
                start + "struct".len(),
                "10905228",
                format!(
                    "The struct '{name}' cannot have the same name as the built-in attribute '{name}'."
                ),
            ));
        }
        if !name.is_empty()
            && names.contains(&"ComponentV2")
            && COMPONENT_ONLY.iter().any(|n| names.contains(n))
        {
            found.push((
                start + "struct".len(),
                "10905229",
                format!(
                    "The struct '{name}' can not be decorated with '@ComponentV2' and '@Component', '@Reusable', '@CustomDialog' at the same time."
                ),
            ));
        }
    }
    // 10905226：同一个 `class` 前面同时有 `@Observed` 与 `@ObservedV2`。
    let mut from = 0usize;
    while let Some(at) = masked[from..].find("class") {
        let start = from + at;
        from = start + "class".len();
        if start > 0
            && masked[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let Some(decorators) = decorators_before(&masked, start) else {
            continue;
        };
        let names: Vec<&str> = decorators.iter().map(|(_, n)| n.as_str()).collect();
        if names.contains(&"Observed") && names.contains(&"ObservedV2") {
            let anchor = decorators.first().map(|(at, _)| *at).unwrap_or(start);
            found.push((
                anchor,
                "10905226",
                "A class can not be decorated by '@Observed' and '@ObservedV2' at the same time."
                    .to_string(),
            ));
        }
    }
    found
}

/// 带 `@Observed` / `@ObservedV2` 的类声明：`(装饰器锚点, 类名, 父类名, 是否 V2)`。
fn observed_class_heritage(source: &str) -> Vec<(usize, String, Option<String>, bool)> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find('@') {
        let start = from + at;
        from = start + 1;
        let rest = &source[start + 1..];
        let (is_v2, name_len) = if rest.starts_with("ObservedV2") {
            (true, "ObservedV2".len())
        } else if rest.starts_with("Observed") {
            (false, "Observed".len())
        } else {
            continue;
        };
        let after = source[start + 1 + name_len..].trim_start();
        let Some(body) = after.strip_prefix("class ") else {
            continue;
        };
        let name: String = body
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            continue;
        }
        let tail = body[name.len()..].trim_start();
        let parent = tail.strip_prefix("extends ").map(|rest| {
            rest.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                .collect::<String>()
        });
        out.push((start, name, parent, is_v2));
    }
    out
}

/// 兜底：解析失败的文件走原来的文本扫描。
pub(in super::super) fn observed_heritage_violations_text(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    let classes = observed_class_heritage(source);
    let v2: std::collections::HashSet<&str> = classes
        .iter()
        .filter(|(_, _, _, is_v2)| *is_v2)
        .map(|(_, name, _, _)| name.as_str())
        .collect();
    let v1: std::collections::HashSet<&str> = classes
        .iter()
        .filter(|(_, _, _, is_v2)| !*is_v2)
        .map(|(_, name, _, _)| name.as_str())
        .collect();
    let mut found = Vec::new();
    for (at, _, parent, is_v2) in &classes {
        let Some(parent) = parent else {
            continue;
        };
        if !*is_v2 && v2.contains(parent.as_str()) {
            found.push((
                *at,
                "10905224",
                "A class decorated by '@Observed' cannot inherit from a class decorated by '@ObservedV2'."
                    .to_string(),
            ));
        }
        if *is_v2 && v1.contains(parent.as_str()) {
            found.push((
                *at,
                "10905225",
                "A class decorated by '@ObservedV2' cannot inherit from a class decorated by '@Observed'."
                    .to_string(),
            ));
        }
    }
    found
}
