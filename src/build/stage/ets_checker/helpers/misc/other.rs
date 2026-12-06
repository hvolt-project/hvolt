//! The criteria that fit no other drawer: the component tree shape checks
//! (`nesting`, `non_component_statements`, `button_label_with_children`, `dialog_option`),
//! the `@Computed` / `@Reuse` / two-way-binding families, `$name` references and the
//! `@Observed` static-property write check.
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

use super::super::super::*;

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
