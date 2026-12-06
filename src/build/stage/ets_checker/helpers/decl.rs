//! Declaration and type resolution: what a declaration spells out, what type an
//! annotation or an initialiser denotes, how many parameters a signature declares.
//!
//! The type system here is shallow on purpose — `TypeShape` is a shape, not a type — and
//! every answer stays at the level the reference's linter needs.

use super::super::*;

/// 这个类声明的是不是 `struct`（不是普通 `class`）。
///
/// `parser_view` 把 `struct` 等长换成 `class `（见 [`rewritten`]），所以字符串里那六个字节
/// 仍然是 `struct`：名字起点往前看，跳过空白后尾巴是 `struct` 的就是它。
/// （`struct <名字>` 的 `struct` 与名字之间只有空白；`export struct X` 也一样。）
pub(in crate::build::stage::ets_checker) fn declared_as_struct(
    source: &str,
    name_start: usize,
) -> bool {
    source[..name_start].trim_end().ends_with("struct")
}

/// `@BuilderParam` 属性的初始化表达式：`(装饰器锚点, 初始值里被引用的名字)`。
///
/// 参考侧 `judgeBuilderParamAssignedByBuilder`（`process_component_member.js`）只看
/// initializer 是不是 `@Builder` 函数名或 `@LocalBuilder` 方法名：裸标识符取它自己，
/// `this.method` 这类属性访问取最后一段。没有 `=` 的声明不进这里。
pub(in crate::build::stage::ets_checker) fn builder_param_initialisers(
    source: &str,
) -> Vec<(usize, String)> {
    const TAG: &str = "@BuilderParam";
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = source[from..].find(TAG) {
        let at = from + offset;
        from = at + TAG.len();
        let Some(semi) = source[from..].find(';') else {
            break;
        };
        let decl = &source[from..from + semi];
        let Some(eq) = decl.find('=') else {
            continue;
        };
        // 从右往左取第一个非空段：就是初始值里最后被引用的那个名字。
        let name: String = decl[eq + 1..]
            .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .find(|part| !part.is_empty())
            .unwrap_or("")
            .to_string();
        if !name.is_empty() {
            found.push((at, name));
        }
    }
    found
}

/// Identifiers declared as function, method or arrow parameters anywhere in one source text.
///
/// The text-level rules have no scope, so this is the cheapest way to know that a name is a local
/// binding rather than the import it shares a spelling with.
pub(in crate::build::stage::ets_checker) fn parameter_names(
    source: &str,
) -> std::collections::HashSet<String> {
    const KEYWORDS: [&str; 16] = [
        "if", "for", "while", "switch", "catch", "return", "typeof", "new", "delete", "void",
        "await", "in", "of", "else", "do", "case",
    ];
    let mut out = std::collections::HashSet::new();
    let bytes = source.as_bytes();
    for (index, ch) in source.char_indices() {
        if ch != '(' {
            continue;
        }
        let mut depth = 1usize;
        let mut cursor = index + 1;
        let mut end = None;
        while cursor < bytes.len() {
            match bytes[cursor] as char {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(cursor);
                        break;
                    }
                }
                _ => {}
            }
            cursor += 1;
        }
        let Some(end) = end else {
            continue;
        };
        let after = source[end + 1..].trim_start();
        let before = source[..index].trim_end();
        let word: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let named_declaration = !word.is_empty()
            && !KEYWORDS.contains(&word.as_str())
            && (after.starts_with('{') || after.starts_with(':'));
        let arrow = after.starts_with("=>");
        if !named_declaration && !arrow {
            continue;
        }
        for part in source[index + 1..end].split(',') {
            let part = part.trim();
            let part = part.trim_start_matches("...");
            let name: String = part
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect();
            if !name.is_empty() && !KEYWORDS.contains(&name.as_str()) {
                out.insert(name);
            }
        }
    }
    out
}

/// Interfaces of this file that declare an index signature, with the type it answers, and the
/// offset of its `[`: ArkTS has no indexed signatures (`arkts-no-indexed-signatures`, 10605017 at
/// the bracket — 2:3 of `fixtures/type-index-signature`), and a literal declared to be one of them
/// counts as untyped (10605038 at the `{`, 6:18) with each value judged against that type (10505001
/// at the key, 6:20).
pub(in crate::build::stage::ets_checker) fn index_signature_types(
    source: &str,
) -> std::collections::HashMap<String, (usize, String)> {
    let mut found = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("interface ") {
        let start = from + at;
        let after = &source[start + "interface ".len()..];
        // 字节长度，不是字符数：下面 `after[..name_len]` 与 `start + "xxx ".len() + name_len`
        // 都是字节索引，非 ASCII 的声明名（`struct 中文组件`）用 `chars().count()` 会让切片落在
        // 字符中间 panic。
        let name_len = after
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
            .map_or(after.len(), |(at, _)| at);
        from = start + "interface ".len() + name_len.max(1);
        if name_len == 0 {
            continue;
        }
        let name = after[..name_len].to_string();
        let tail = &after[name_len..];
        let Some(open) = tail.find('{') else {
            continue;
        };
        let body_at = start + "interface ".len() + name_len + open;
        let Some(body_end) = matching_brace(source, body_at) else {
            continue;
        };
        let body = &source[body_at + 1..body_end];
        // `[key: string]: number;`
        let mut cursor = 0usize;
        let bytes = body.as_bytes();
        while cursor < bytes.len() {
            if bytes[cursor] == b'[' {
                let rest = &body[cursor..];
                if let Some(close) = rest.find(']') {
                    let after_close = &rest[close + 1..];
                    if let Some(colon) = after_close.find(':') {
                        let value = after_close[colon + 1..]
                            .split([';', '\n'])
                            .next()
                            .unwrap_or("")
                            .trim();
                        let spelling = match value {
                            "number" => Some("number"),
                            "string" => Some("string"),
                            "boolean" => Some("boolean"),
                            _ => None,
                        };
                        if let Some(spelling) = spelling {
                            found
                                .insert(name.clone(), (body_at + 1 + cursor, spelling.to_string()));
                            break;
                        }
                    }
                }
            }
            cursor += 1;
        }
    }
    found
}

/// Type aliases of the form `type Names = Record<string, T>`. ArkTS has no mapped types either: a
/// literal declared to be one is untyped (10605038 at the `{`) and each value is judged against `T`
/// (10505001 at the key — measured 4:20 and 4:22 of `fixtures/type-mapped-alias`). Unlike an
/// interface index signature this shape draws no `10605017`.
pub(in crate::build::stage::ets_checker) fn record_alias_types(
    source: &str,
) -> std::collections::HashMap<String, (usize, String)> {
    let mut found = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("type ") {
        let start = from + at;
        let after = &source[start + "type ".len()..];
        // 字节长度，不是字符数：下面 `after[..name_len]` 与 `start + "xxx ".len() + name_len`
        // 都是字节索引，非 ASCII 的声明名（`struct 中文组件`）用 `chars().count()` 会让切片落在
        // 字符中间 panic。
        let name_len = after
            .char_indices()
            .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
            .map_or(after.len(), |(at, _)| at);
        from = start + "type ".len() + name_len.max(1);
        if name_len == 0 {
            continue;
        }
        let name = after[..name_len].to_string();
        let rest = &after[name_len..];
        let Some(equal) = rest.find('=') else {
            continue;
        };
        let tail = rest[equal + 1..].trim_start();
        let Some(inner) = tail.strip_prefix("Record<") else {
            continue;
        };
        let Some(close) = inner.find(',') else {
            continue;
        };
        let value = inner[close + 1..].split('>').next().unwrap_or("").trim();
        let spelling = match value {
            "number" => Some("number"),
            "string" => Some("string"),
            "boolean" => Some("boolean"),
            _ => None,
        };
        if let Some(spelling) = spelling {
            found.insert(name, (start, spelling.to_string()));
        }
    }
    found
}

/// Declared parameter spellings of every `@Builder` method, keyed by name, for the literal check
/// `this.card(1)` against `@Builder card(title: string)` (measured 13:17 of
/// `fixtures/ui-builder-type`).
pub(in crate::build::stage::ets_checker) fn builder_param_spellings(
    source: &str,
) -> std::collections::HashMap<String, (bool, Vec<String>)> {
    let mut table = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Builder") {
        let start = from + at;
        let after = &source[start + "@Builder".len()..];
        let rest = after.trim_start();
        from = start + "@Builder".len();
        // `@Builder function card(...)` is called bare, `@Builder card(...)` as `this.card(...)`.
        let (rest, bare) = match rest.strip_prefix("function") {
            Some(rest) => (rest.trim_start(), true),
            None => (rest, false),
        };
        let name_len = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .count();
        if name_len == 0 {
            continue;
        }
        let name = rest[..name_len].to_string();
        let tail = &rest[name_len..];
        let Some(params_at) = tail.find('(') else {
            continue;
        };
        let params = &tail[params_at + 1..];
        let Some(close) = params.find(')') else {
            continue;
        };
        let inside = params[..close].trim();
        if inside.is_empty() {
            table.insert(name, (bare, Vec::new()));
            continue;
        }
        let spelled: Vec<String> = split_top_level(inside)
            .iter()
            .map(|parameter| {
                let Some(colon) = parameter.find(':') else {
                    return "_".to_string();
                };
                let type_text = parameter[colon + 1..].trim();
                match type_text {
                    "number" => "number".to_string(),
                    "string" => "string".to_string(),
                    "boolean" => "boolean".to_string(),
                    _ => "_".to_string(),
                }
            })
            .collect();
        table.insert(name, (bare, spelled));
    }
    table
}

/// Declared parameter count of every `@Builder` method in the file, keyed by its name.
pub(in crate::build::stage::ets_checker) fn builder_arities(
    source: &str,
) -> std::collections::HashMap<String, usize> {
    let mut table = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Builder") {
        let start = from + at;
        let after = &source[start + "@Builder".len()..];
        let rest = after.trim_start();
        // `@Builder x(…)` is a method; `@Builder function …` is a global builder, whose calls are
        // not `this.<name>(…)` and are not judged here.
        if rest.starts_with("function") {
            from = start + "@Builder".len();
            continue;
        }
        let name_len = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .count();
        if name_len == 0 {
            from = start + "@Builder".len();
            continue;
        }
        let name = rest[..name_len].to_string();
        let tail = &rest[name_len..];
        if let Some(params_at) = tail.find('(') {
            let params = &tail[params_at + 1..];
            if let Some(close) = params.find(')') {
                let inside = params[..close].trim();
                let count = if inside.is_empty() {
                    0
                } else {
                    argument_offsets(inside).len()
                };
                table.insert(name, count);
            }
        }
        from = start + "@Builder".len();
    }
    table
}
