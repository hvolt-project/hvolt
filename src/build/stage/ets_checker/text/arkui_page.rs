//! ArkUI 页面与组件声明的文本规则：`build` 的参数与返回值、`@Entry` 只能配 `struct`、
//! 匿名 struct 的两种报法、`resource` 参数格式。判据全是 `ctx.source` 上的文本扫描。

use super::super::{
    decorators_before, has_anonymous_struct, resource_format_violations, TextFinding,
};
use crate::build::compile::ets_source_map::LineIndex;

/// `build` 带参数：参考侧报一条无位置的「不可赋值给基类」与一条锚在方法名的
/// 「不能有参数」（`fixtures/ui-build-parameter` 的 5:3）。
pub(in super::super) fn ui_build_parameter_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut offset = 0usize;
    let mut struct_name = String::new();
    let source_index = LineIndex::new(source);
    for (_, line) in source_index.lines() {
        let this_line = offset;
        offset += line.len() + 1;
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("struct ") {
            struct_name = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
        }
        if !trimmed.starts_with("build(") {
            continue;
        }
        let Some(close) = trimmed.find(')') else {
            continue;
        };
        let args = trimmed[6..close].trim();
        if args.is_empty() || struct_name.is_empty() {
            continue;
        }
        found.push((None, "ERROR", "10505001", format!(
                    "Property 'build' in type '{struct_name}' is not assignable to the same property in base type 'CustomComponent'."
                )));
        found.push((
            Some(this_line + (line.len() - trimmed.len())),
            "ERROR",
            "10505001",
            "The 'build' method can not have arguments.".to_string(),
        ));
    }
    found
}

/// `@Entry` 组件的 `build` 带返回类型：参考侧按「只能有一个根节点」报 10905210，
/// 锚在方法体的 `{` 之后（`fixtures/ui-build-with-return` 的 5:20）。这条在解析失败
/// 时也要报，所以放在文本级。
pub(in super::super) fn ui_build_with_return_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let source_index = LineIndex::new(source);
    for (this_line, line) in source_index.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("build(") || !trimmed.contains("):") {
            continue;
        }
        // `build(): void` is the ordinary spelling and the reference accepts it; only a
        // non-void return type makes the method one the reference rejects
        // (`ui-build-with-return` spells `build(): number` and carries a `return`). Matching
        // any `):` reported every `@Entry` component whose `build` is typed `void`.
        let ret_type = trimmed
            .split_once("):")
            .map(|(_, rest)| {
                rest.trim_start()
                    .split(|c: char| !(c.is_alphanumeric() || c as u32 == 95))
                    .next()
                    .unwrap_or("")
            })
            .unwrap_or("");
        if ret_type == "void" {
            continue;
        }
        if let Some(brace) = line.find('{') {
            found.push((Some(this_line + brace + 1), "ERROR", "10905210", "In an '@Entry' decorated component, the 'build' method can have only one root node, which must be a container component."
                        .to_string()));
        }
    }
    found
}

pub(in super::super) fn entry_on_non_struct_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    let mut line_number = 1usize;
    let source_index = LineIndex::new(source);
    for (this_line, line) in source_index.lines() {
        let trimmed = line.trim_start();
        if trimmed == "@Entry" {
            let after_line = (this_line + line.len() + 1).min(source.len());
            let rest = &source[after_line..];
            // 跳过紧跟的其他装饰器行（`@Entry` 下面常是 `@Component`）。
            let next = rest.lines().find(|line| {
                let trimmed = line.trim();
                !trimmed.is_empty() && !trimmed.starts_with('@')
            });
            let is_struct = next
                .map(|line| {
                    let trimmed = line.trim_start();
                    trimmed.starts_with("struct ") || trimmed.starts_with("export struct ")
                })
                .unwrap_or(false);
            if !is_struct {
                let indent = line.len() - trimmed.len();
                found.push((
                    Some(this_line + indent),
                    "ERROR",
                    "10505001",
                    "Decorators are not valid here.".to_string(),
                ));
                found.push((
                    Some(this_line + indent + 1),
                    "ERROR",
                    "10905337",
                    "The '@Entry' decorator can only be used with 'struct'.".to_string(),
                ));
            }
        }
        line_number += 1;
    }
    let _ = line_number;
    found
}

pub(in super::super) fn anonymous_struct_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, code, message) in anonymous_struct_violations_text(source) {
        found.push((Some(at), "ERROR", code, message));
    }
    found
}

pub(in super::super) fn anonymous_struct_page_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    if has_anonymous_struct(source) {
        found.push((None, "ERROR", "10905402", "A page configured in 'main_pages.json or build-profile.json5' must have one and only one '@Entry' decorator."
                .to_string()));
    }
    found
}

pub(in super::super) fn resource_format_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for at in resource_format_violations(source) {
        found.push((
            Some(at),
            "ERROR",
            "10905332",
            "Invalid resource file parameter. Enter a value in the format of 'xxx.yyy.zzz'."
                .to_string(),
        ));
    }
    found
}

/// 兜底：解析失败的文件（早退路）走原来的文本扫描。
pub(in super::super) fn anonymous_struct_violations_text(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("struct") {
        let start = from + at;
        from = start + "struct".len();
        if start > 0
            && source[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        if !source[from..].trim_start().starts_with('{') {
            continue;
        }
        let Some(decorators) = decorators_before(source, start) else {
            continue;
        };
        let anchor = decorators.first().map(|(at, _)| *at).unwrap_or(start);
        found.push((anchor, "10905232", "A struct must have a name.".to_string()));
        found.push((
            anchor,
            "10905238",
            "A struct declaration without the 'default' modifier must have a name.".to_string(),
        ));
        for (at, name) in decorators {
            if name == "Entry" || name == "Component" {
                found.push((
                    at + 1,
                    "10905337",
                    format!("The '@{name}' decorator can only be used with 'struct'."),
                ));
            }
        }
    }
    found
}
