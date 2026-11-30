//! builder 调用形态的文本规则：`@Builder` 的参数个数与类型、`...` 展开实参。
//! 判据全是 `ctx.source` 上的文本扫描。

use super::super::{argument_offsets, matching_paren, split_top_level};

/// 兜底：没有可用的 [`UiView`] 时退回文本扫描（输出与迁移前一致）。
pub(in super::super) fn builder_arity_violations_text(
    source: &str,
    builders: &std::collections::HashMap<String, usize>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (name, expected) in builders {
        let needle = format!("this.{name}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            let open = start + needle.len() - 1;
            let mut depth = 0usize;
            let mut close = None;
            for (offset, byte) in source[open..].bytes().enumerate() {
                match byte {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(open + offset);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(close) = close else { break };
            let arguments = argument_offsets(&source[open + 1..close]);
            let got = arguments.len();
            if got < *expected {
                found.push((
                    start + "this.".len(),
                    format!("Expected {expected} arguments, but got {got}."),
                ));
            } else if got > *expected {
                let extra = open + 1 + arguments[*expected];
                found.push((
                    extra,
                    format!("Expected {expected} arguments, but got {got}."),
                ));
            }
            from = close;
        }
    }
    found.sort_unstable();
    found
}

/// 兜底：没有可用的 [`UiView`] 时退回文本扫描（输出与迁移前一致）。
pub(in super::super) fn builder_type_violations_text(
    source: &str,
    builders: &std::collections::HashMap<String, (bool, Vec<String>)>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (name, (bare, spellings)) in builders {
        let needle = if *bare {
            format!("{name}(")
        } else {
            format!("this.{name}(")
        };
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            if *bare {
                // The declaration itself, and a member call, are not calls of the global builder.
                let head = &source[..start];
                if head.trim_end().ends_with("function") || head.ends_with('.') {
                    from = start + needle.len();
                    continue;
                }
            }
            let open = start + needle.len() - 1;
            let Some(close) = matching_paren(source, open) else {
                break;
            };
            from = close;
            let arguments = argument_offsets(&source[open + 1..close]);
            for (index, offset) in arguments.iter().enumerate() {
                let Some(expected) = spellings.get(index) else {
                    continue;
                };
                if expected == "_" {
                    continue;
                }
                let value = &source[open + 1 + offset..close];
                let spelled = if value.starts_with('"') || value.starts_with('\'') {
                    "string"
                } else if value.starts_with(|c: char| c.is_ascii_digit()) {
                    "number"
                } else if value.starts_with("true") || value.starts_with("false") {
                    "boolean"
                } else {
                    continue;
                };
                if spelled != expected {
                    found.push((
                        open + 1 + offset,
                        format!("Argument of type '{spelled}' is not assignable to parameter of type '{expected}'."),
                    ));
                }
            }
        }
    }
    found.sort_unstable();
    found
}

/// 兜底：没有可用的 [`UiView`] 时退回文本扫描（输出与迁移前一致）。
pub(in super::super) fn spread_argument_violations_text(
    source: &str,
    rest_functions: &std::collections::HashSet<String>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for name in rest_functions {
        let needle = format!("{name}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            // 函数声明本身不是调用（`function withArgs(...rest)` 的形参也带 `...`）。
            if source[..start].trim_end().ends_with("function") {
                from = start + needle.len();
                continue;
            }
            let open = start + needle.len() - 1;
            let Some(close) = matching_paren(source, open) else {
                break;
            };
            from = close;
            let inside = &source[open + 1..close];
            let mut cursor = 0usize;
            for argument in split_top_level(inside) {
                if argument.trim_start().starts_with("...") {
                    let offset = open + 1 + cursor + argument.find("...").unwrap_or(0);
                    found.push((
                        offset,
                        "A spread argument must either have a tuple type or be passed to a rest parameter."
                            .to_string(),
                    ));
                }
                cursor += argument.len() + 1;
            }
        }
    }
    found.sort_unstable();
    found
}
