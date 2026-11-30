//! `@Sendable` 一族与 `declare` 全局声明的文本规则：装饰器的搭配与位置、
//! `sendable` 类型在断言/别名上的用法、`sendable` 函数在赋值/捕获/属性上的写法，
//! 以及 `declare_global_text`（`declare` 全局声明）。判据全是 `ctx.source` 上的文本扫描。

use super::super::TextFinding;
use crate::build::compile::ets_source_map::LineIndex;

/// `@Sendable` 函数 / typeAlias 上还挂了别的装饰器
/// （`fixtures/arkts-sendable-function-decorator` 的 5:1、
/// `fixtures/arkts-sendable-typealias-decorator` 的 5:1）：前者另报「只能用这六个之一」
/// 与「装饰器在此无效」。
pub(in super::super) fn sendable_only_decorator_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut block: Vec<(usize, String)> = Vec::new();
    let source_index = LineIndex::new(source);
    for (this_line, line) in source_index.lines() {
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
        let has_sendable = block.iter().any(|(_, name)| name == "Sendable");
        let others: Vec<usize> = block
            .iter()
            .filter(|(_, name)| name != "Sendable")
            .map(|(at, _)| *at)
            .collect();
        let is_function = trimmed.starts_with("function ");
        let is_alias = trimmed.starts_with("type ");
        if has_sendable && !others.is_empty() && (is_function || is_alias) {
            let message = if is_function {
                "Only \"@Sendable\" decorator can be used on \"Sendable\" function (arkts-sendable-function-decorator)"
            } else {
                "Only \"@Sendable\" decorator can be used on \"Sendable\" typeAlias (arkts-sendable-typealias-decorator)"
            };
            let code = if is_function { "10605173" } else { "10605174" };
            for at in &others {
                found.push((Some(*at), "ERROR", code, message.to_string()));
                // 两条都报：`Decorators are not valid here.`（10505001）与
                // 「只能用这六个之一」（10905117）。
                found.push((
                    Some(*at),
                    "ERROR",
                    "10505001",
                    "Decorators are not valid here.".to_string(),
                ));
                if is_function {
                    found.push((Some(*at), "ERROR", "10905117", "A function can only be decorated by one of the '@AnimatableExtend', '@Builder', '@Extend', '@Styles', '@Concurrent' and '@Sendable'."
                                .to_string()));
                }
            }
        }
        block.clear();
    }
    found
}

/// `Sendable` 类型位置上的裸用（同 `sendable-as-type`）：解析成功的文件走这条路。
pub(in super::super) fn sendable_bare_type_use_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let source_index = LineIndex::new(source);
    for (this_line, line) in source_index.lines() {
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
            found.push((Some(this_line + start), "ERROR", "10505001", "'Sendable' refers to a value, but is being used as a type here. Did you mean 'typeof Sendable'?"
                        .to_string()));
        }
    }
    found
}

/// `declare global { … }`：参考侧除 `arkts-no-ambient-decls` 外还报两条
/// （`fixtures/ts-declare-global`）：全局增强只能在外部模块或环境模块声明里嵌套
/// （2:9，锚在 `global`），以及体里声明的类型在外面查不到（8:22）。
pub(in super::super) fn declare_global_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut globals: Vec<String> = Vec::new();
    let mut in_global = false;
    let mut depth = 0i32;
    let source_index = LineIndex::new(source);
    for (this_line, line) in source_index.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if trimmed.starts_with("declare global") {
            in_global = true;
            depth = 0;
            let at = indent + "declare ".len();
            found.push((Some(this_line + at), "ERROR", "10505001", "Augmentations for the global scope can only be directly nested in external modules or ambient module declarations."
                        .to_string()));
        }
        if in_global {
            let body = trimmed
                .strip_prefix("interface ")
                .or_else(|| trimmed.strip_prefix("class "))
                .or_else(|| trimmed.strip_prefix("type "));
            if let Some(rest) = body {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    globals.push(name);
                }
            }
            depth += line.matches('{').count() as i32;
            depth -= line.matches('}').count() as i32;
            if depth <= 0 && line.contains('}') && !trimmed.starts_with("declare global") {
                in_global = false;
            }
        }
    }
    if !globals.is_empty() {
        let mut offset = 0usize;
        let mut inside = false;
        let source_index = LineIndex::new(source);
        for (_, line) in source_index.lines() {
            let this_line = offset;
            offset += line.len() + 1;
            let trimmed = line.trim_start();
            if trimmed.starts_with("declare global") {
                inside = true;
                continue;
            }
            if inside {
                if trimmed == "}" {
                    inside = false;
                }
                continue;
            }
            for name in &globals {
                let mut from = 0usize;
                while let Some(at) = trimmed.find(name.as_str()) {
                    let start = from + at;
                    from = start + name.len();
                    let before_ok = !trimmed[..start]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    let after_ok = !trimmed[start + name.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                    if !before_ok || !after_ok {
                        continue;
                    }
                    // 只认类型位置
                    let before = trimmed[..start].trim_end();
                    if !(before.ends_with('(') || before.ends_with(':') || before.ends_with('<')) {
                        continue;
                    }
                    let indent = line.len() - trimmed.len();
                    found.push((
                        Some(this_line + indent + start),
                        "ERROR",
                        "10505001",
                        format!("Cannot find name '{name}'."),
                    ));
                }
            }
        }
    }
    found
}

/// `@Sendable` typeAlias 拿来接一个普通箭头函数：参考侧报
/// `Only "Sendable" function or "Sendable" typeAlias object can be assigned to
/// "Sendable" typeAlias (arkts-sendable-function-assignment)`，锚在绑定名
/// （`fixtures/arkts-sendable-function-assignment` 的 5:7）。
pub(in super::super) fn sendable_function_assignment_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut sendable_aliases: std::collections::HashSet<String> = Default::default();
    let mut pending = false;
    let source_index = LineIndex::new(source);
    for (_, line) in source_index.lines() {
        let trimmed = line.trim_start();
        if trimmed == "@Sendable" {
            pending = true;
            continue;
        }
        if pending {
            if let Some(rest) = trimmed.strip_prefix("type ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    sendable_aliases.insert(name);
                }
            }
            pending = false;
        }
    }
    if !sendable_aliases.is_empty() {
        let source_index = LineIndex::new(source);
        for (this_line, line) in source_index.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("const ") && !trimmed.starts_with("let ") {
                continue;
            }
            let Some(colon) = trimmed.find(':') else {
                continue;
            };
            let Some(eq) = trimmed.find('=') else {
                continue;
            };
            if colon > eq {
                continue;
            }
            let declared = trimmed[colon + 1..eq].trim();
            if !sendable_aliases.contains(declared) {
                continue;
            }
            if !trimmed[eq + 1..].contains("=>") {
                continue;
            }
            let binding_start = trimmed[..colon]
                .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .map(|index| index + 1)
                .unwrap_or(0);
            found.push((Some(this_line + (line.len() - trimmed.len()) + binding_start), "ERROR", "10605176", "Only \"Sendable\" function or \"Sendable\" typeAlias object can be assigned to \"Sendable\" typeAlias (arkts-sendable-function-assignment)"
                            .to_string()));
        }
    }
    found
}

/// `Sendable` 类型位置上的裸用：参考侧报
/// `'Sendable' refers to a value, but is being used as a type here. Did you mean
/// 'typeof Sendable'?`，锚在该类型名
/// （`fixtures/sendable-as-type` 的 7:20）。
pub(in super::super) fn sendable_as_type_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let source_index = LineIndex::new(source);
    for (this_line, line) in source_index.lines() {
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
            // 只在类型位置：`(` / `:` / `|` 之后。
            let before = line[..start].trim_end();
            let is_type = before.ends_with('(')
                || before.ends_with(':')
                || before.ends_with('|')
                || before.ends_with('<');
            if !is_type {
                continue;
            }
            found.push((Some(this_line + start), "ERROR", "10505001", "'Sendable' refers to a value, but is being used as a type here. Did you mean 'typeof Sendable'?"
                        .to_string()));
        }
    }
    found
}

/// `@Sendable` 函数体里引用本文件顶层变量：参考侧报
/// `Only imported variables can be captured by "Sendable" function
/// (arkts-sendable-function-imported-variables)`，锚在变量
/// （`fixtures/arkts-sendable-function-capture` 的 6:10）。
pub(in super::super) fn sendable_function_capture_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut sendable_functions: std::collections::HashSet<String> = Default::default();
    let mut pending = false;
    let source_index = LineIndex::new(source);
    for (_, line) in source_index.lines() {
        let trimmed = line.trim_start();
        if trimmed == "@Sendable" {
            pending = true;
            continue;
        }
        if pending {
            if let Some(rest) = trimmed.strip_prefix("function ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    sendable_functions.insert(name);
                }
            }
            pending = false;
        }
    }
    if !sendable_functions.is_empty() {
        // 本文件顶层 `const` / `let` 声明的名字（非导入）。
        let mut top_locals: std::collections::HashSet<String> = Default::default();
        let source_index = LineIndex::new(source);
        for (_, line) in source_index.lines() {
            let trimmed = line.trim_start();
            let rest = trimmed
                .strip_prefix("const ")
                .or_else(|| trimmed.strip_prefix("let "));
            let Some(rest) = rest else { continue };
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                top_locals.insert(name);
            }
        }
        if !top_locals.is_empty() {
            let mut inside = 0i32;
            let mut offset = 0usize;
            let mut in_sendable_fn = false;
            let source_index = LineIndex::new(source);
            for (_, line) in source_index.lines() {
                let this_line = offset;
                offset += line.len() + 1;
                let trimmed = line.trim_start();
                if let Some(rest) = trimmed.strip_prefix("function ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if sendable_functions.contains(&name) {
                        in_sendable_fn = true;
                    }
                }
                if in_sendable_fn {
                    for local in &top_locals {
                        let mut from = 0usize;
                        while let Some(at) = line[from..].find(local.as_str()) {
                            let start = from + at;
                            from = start + local.len();
                            let before_ok = !line[..start]
                                .chars()
                                .next_back()
                                .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
                            let after_ok = !line[start + local.len()..]
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_alphanumeric() || c == '_');
                            if before_ok && after_ok {
                                found.push((Some(this_line + start), "ERROR", "10605172", "Only imported variables can be captured by \"Sendable\" function (arkts-sendable-function-imported-variables)"
                                            .to_string()));
                            }
                        }
                    }
                }
                inside += line.matches('{').count() as i32;
                inside -= line.matches('}').count() as i32;
                if in_sendable_fn && inside <= 0 && line.contains('}') {
                    in_sendable_fn = false;
                }
            }
        }
    }
    found
}

/// `@Sendable` 函数上的属性赋值：参考侧报
/// `The property of "Sendable" function is limited (arkts-sendable-function-property)`，
/// 锚在该语句行首（`fixtures/arkts-sendable-function-property` 的 7:1）。
pub(in super::super) fn sendable_function_property_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut sendable_functions: std::collections::HashSet<String> = Default::default();
    let mut pending = false;
    let source_index = LineIndex::new(source);
    for (_, line) in source_index.lines() {
        let trimmed = line.trim_start();
        if trimmed == "@Sendable" {
            pending = true;
            continue;
        }
        if pending {
            if let Some(rest) = trimmed.strip_prefix("function ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    sendable_functions.insert(name);
                }
            }
            pending = false;
        }
    }
    if !sendable_functions.is_empty() {
        let source_index = LineIndex::new(source);
        for (this_line, line) in source_index.lines() {
            let trimmed = line.trim_start();
            let wildcard = sendable_functions
                .iter()
                .any(|name| trimmed.starts_with(&format!("{name}.")));
            if !wildcard || !trimmed.contains('=') {
                continue;
            }
            found.push((Some(this_line + (line.len() - trimmed.len())), "ERROR", "10605178", "The property of \"Sendable\" function is limited (arkts-sendable-function-property)"
                        .to_string()));
        }
    }
    found
}
