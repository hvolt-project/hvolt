//! AST collectors: one walk over a `&Program` (or one node) that gathers a fact — the
//! names, the members, the spans, the shapes.
//!
//! They return plain maps and sets. Nothing here decides a diagnostic; a criterion in
//! `misc` or a rule in `rules/` decides, using what these collected.

use super::super::*;

/// 本文件声明的每个 struct：名字、体、装饰器。
pub(in crate::build::stage::ets_checker) fn struct_decls(source: &str) -> Vec<StructDecl> {
    let masked = mask_literals(source);
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(at) = masked[from..].find("struct") {
        let keyword = from + at;
        from = keyword + "struct".len();
        if keyword > 0 && is_ident_byte(bytes[keyword - 1]) {
            continue;
        }
        let after = &masked[from..];
        let trimmed = after.trim_start();
        let name: String = trimmed.chars().take_while(|c| is_ident_char(*c)).collect();
        if name.is_empty() {
            continue;
        }
        let name_start = from + (after.len() - trimmed.len());
        let Some(brace_at) = masked[name_start + name.len()..].find('{') else {
            continue;
        };
        let open = name_start + name.len() + brace_at;
        let Some(close) = matching_brace(&masked, open) else {
            continue;
        };
        // 装饰器写在 `export` 上面：`export struct` / `export default struct` 要从声明的
        // 第一个词往回找，不能只从 `struct` 关键字往回找（否则 `export struct` 一段装饰器
        // 全丢，整个 struct 被当成非组件）。
        let line_start = masked[..keyword].rfind('\n').map_or(0, |at| at + 1);
        let mut head = masked[line_start..keyword].trim_end();
        while let Some(rest) = ["export", "default", "declare"]
            .iter()
            .find_map(|word| head.strip_suffix(word))
        {
            head = rest.trim_end();
        }
        let decl_start = line_start + head.len();
        let decorators = decorators_before(&masked, decl_start)
            .map(|list| list.into_iter().map(|(_, name)| name).collect())
            .unwrap_or_default();
        out.push(StructDecl { name, decorators });
        from = close;
    }
    out
}

/// `range` 内所有 `Child(…)` 形态的子组件构造（`Child` 限于本文件声明的 struct）。
pub(in crate::build::stage::ets_checker) fn child_calls(
    masked: &str,
    range: (usize, usize),
    names: &std::collections::HashSet<String>,
) -> Vec<ChildCall> {
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut index = range.0;
    while index < range.1 && index < bytes.len() {
        let byte = bytes[index];
        if !(byte.is_ascii_alphabetic() || byte == b'_') {
            index += 1;
            continue;
        }
        if index > 0 && (is_ident_byte(bytes[index - 1]) || bytes[index - 1] == b'.') {
            index += 1;
            continue;
        }
        let start = index;
        let mut cursor = index;
        while cursor < bytes.len() && is_ident_byte(bytes[cursor]) {
            cursor += 1;
        }
        let name = &masked[start..cursor];
        if !names.contains(name) || bytes.get(cursor) != Some(&b'(') {
            index = cursor.max(start + 1);
            continue;
        }
        // `new Child(…)` 是类实例化，不是组件构造。
        let before = masked[..start].trim_end();
        if before.ends_with("new")
            && !before[..before.len() - "new".len()]
                .chars()
                .next_back()
                .is_some_and(is_ident_char)
        {
            index = cursor;
            continue;
        }
        let open = cursor;
        let Some(close) = matching_paren(masked, open) else {
            break;
        };
        out.push(ChildCall {
            name: name.to_string(),
            start,
            paren: (open, close),
        });
        index = close + 1;
    }
    out
}

/// `Class.member(...)` 的词法形态：（类名起点、点号起点、成员名起点、调用右括号之后）。
///
/// 模板字符串里的 `${ … }` 不在词法流里，单独切开再扫：`Text(`${Counter.bump()}`)`
/// 就是这种形态（`fixtures/arkts-standalone-this-static` 的 14 行）。
pub(in crate::build::stage::ets_checker) fn class_member_calls(
    source: &str,
    class_names: &std::collections::BTreeSet<String>,
) -> Vec<(usize, usize, usize, usize)> {
    let mut out = Vec::new();
    // 只判模板字符串里的调用：参考侧对 `Text(`${Counter.bump()}`)` 报那一组，而对
    // `.fontColor(ProxyData.getColorForLatency(…))` 这种参数位置的静态方法调用一条都不报
    // （`fixtures/arkts-standalone-this-static` 的 14 行 vs `fixtures/proxy-node-item` 的 98 行）。
    for token in crate::build::lex::tokenize(source) {
        if token.kind != crate::build::lex::Kind::Template {
            continue;
        }
        for (start, end) in template_expressions(&token) {
            scan_class_member_calls(&source[start..end], start, class_names, &mut out);
        }
    }
    out
}

/// `source[base..]` 里每一处 `Class.member(...)`；`base` 是它在整份源码里的起点。
fn scan_class_member_calls(
    source: &str,
    base: usize,
    class_names: &std::collections::BTreeSet<String>,
    out: &mut Vec<(usize, usize, usize, usize)>,
) {
    let tokens = crate::build::lex::tokenize(source);
    let mut i = 0usize;
    while i + 3 < tokens.len() {
        let object = &tokens[i];
        let dot = &tokens[i + 1];
        let member = &tokens[i + 2];
        let open = &tokens[i + 3];
        let prior_new = i > 0
            && tokens[i - 1].kind == crate::build::lex::Kind::Ident
            && tokens[i - 1].text == "new";
        if object.kind == crate::build::lex::Kind::Ident
            && member.kind == crate::build::lex::Kind::Ident
            && dot.is_punct('.')
            && open.is_punct('(')
            && !prior_new
            && class_names.contains(object.text)
        {
            let mut depth = 0usize;
            let mut j = i + 3;
            let mut close = open.end;
            while j < tokens.len() {
                if tokens[j].is_punct('(') {
                    depth += 1;
                } else if tokens[j].is_punct(')') {
                    depth -= 1;
                    if depth == 0 {
                        close = tokens[j].end;
                        break;
                    }
                }
                j += 1;
            }
            out.push((
                base + object.start,
                base + dot.start,
                base + member.start,
                base + close,
            ));
            i = j + 1;
            continue;
        }
        i += 1;
    }
}

/// The class each variable of this file is declared with: `input: Holder` in a parameter list or a
/// field. Only names the file also declares as a class are recorded, so an imported type cannot
/// make a reader look one up.
pub(in crate::build::stage::ets_checker) fn variable_class_types(
    source: &str,
    classes: &[String],
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let bytes = source.as_bytes();
    for (at, byte) in bytes.iter().enumerate() {
        if *byte != b':' {
            continue;
        }
        // The name before the colon.
        let mut start = at;
        while start > 0 {
            let c = source[..start].chars().next_back().unwrap_or(' ');
            if c.is_alphanumeric() || c == '_' || c == '$' {
                start -= c.len_utf8();
            } else {
                break;
            }
        }
        let variable = &source[start..at];
        if variable.is_empty() || variable.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        // The type after it.
        let rest = source[at + 1..].trim_start();
        let spelled: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect();
        if spelled.is_empty() || !classes.iter().any(|class| class == &spelled) {
            continue;
        }
        out.insert(variable.to_string(), spelled);
    }
    out
}

/// Offsets of `<variable>.<member>` where the variable's declared class is `class`.
pub(in crate::build::stage::ets_checker) fn instance_member_offsets(
    source: &str,
    variables: &std::collections::HashMap<String, String>,
    class: &str,
    member: &str,
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(found) = source[from..].find(member) {
        let start = from + found;
        from = start + member.len();
        if start == 0 || source.as_bytes()[start - 1] != b'.' {
            continue;
        }
        let after = source[start + member.len()..].chars().next();
        if after.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$') {
            continue;
        }
        let dot = start - 1;
        let mut at = dot;
        while at > 0 {
            let c = source[..at].chars().next_back().unwrap_or(' ');
            if c.is_alphanumeric() || c == '_' || c == '$' {
                at -= c.len_utf8();
            } else {
                break;
            }
        }
        let receiver = &source[at..dot];
        if receiver.is_empty() || receiver == "this" {
            continue;
        }
        if variables.get(receiver).map(String::as_str) == Some(class) {
            out.push(start);
        }
    }
    out
}
