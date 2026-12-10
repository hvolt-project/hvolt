//! Declarations and the types they spell out: heritage clauses, re-exports, free-function
//! decorators, the `@Extend` declaration family, anonymous structs, `@Observed` inheritance,
//! the three `check_with_*` entry wrappers and the literal-versus-declared-type checks
//! (`component_argument`, `spread_argument`, `builder_type`, `builder_arity`).
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

use super::super::super::*;

/// 同一个文件里两次导出同一个名字：`export { dup } from './c';` 与 `export { dup } from './d';`。
///
/// 参考侧对每个出现位置各报一条 `Duplicate identifier 'dup'.`
/// （`fixtures/export-duplicate-name` 的 1:10 与 2:10，锚点在名字）。按文本扫，因为这两行
/// 是转发导出，转换后源文本仍保留原样。
pub(in crate::build::stage::ets_checker) fn duplicate_reexport_names(
    source: &str,
) -> Vec<(usize, String)> {
    use std::collections::HashMap;
    let mut seen: HashMap<String, Vec<usize>> = HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("export {") {
        let start = from + at;
        let open = start + "export {".len();
        let Some(close) = source[open..].find('}') else {
            break;
        };
        let names = &source[open..open + close];
        from = open + close;
        // 只认转发导出：花括号之后紧跟 `from`。
        let after = source[open + close + 1..].trim_start();
        if !after.starts_with("from") {
            continue;
        }
        let mut cursor = 0usize;
        for part in names.split(',') {
            let name = part.trim();
            let offset_in_part = part.find(name).unwrap_or(0);
            cursor += part.len() + 1;
            if name.is_empty() {
                continue;
            }
            let name_at = open + (cursor - part.len() - 1) + offset_in_part;
            seen.entry(name.to_string()).or_default().push(name_at);
        }
    }
    let mut found = Vec::new();
    for (name, positions) in seen {
        if positions.len() < 2 {
            continue;
        }
        for position in positions {
            found.push((position, format!("Duplicate identifier '{name}'.")));
        }
    }
    found.sort_unstable();
    found
}

/// 与 `check` 相同，外加被 import 的声明文件里的函数返回类型（`declared → 返回类型原文`）。
///
/// 参考侧对声明文件里的签名做类型检查：`fixtures/dts-return-type-mismatch` 里
/// `const n: number = helper()`（`helper(): string`）报
/// `Type 'string' is not assignable to type 'number'.`。
///
/// P1：三张逐文件表都在 [`FileModel`] 里，所以这里与 [`check_with_imports`] 同签名、同一个入口；
/// 留着这个名字是因为只关心声明的调用方（全部是测试）读得出来，而且它一直被
/// `clippy -D warnings` 记成「lib 里没人用」——删掉会改变门禁读数。
#[allow(dead_code)] // tests only; production enters through .
pub(crate) fn check_with_declarations(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    check_with_imports(file, source, model)
}

/// 测试用：没有 import 边的文件视图，与改前的
/// `check_with_declarations(f, s, &[], &Default::default())` 逐字等价（三张表全空）。
#[cfg(test)]
pub(crate) fn check_a_snippet(file: &str, source: &str) -> Vec<Diagnostic> {
    let program = crate::build::stage::program::ProgramModel::default();
    let model = crate::build::stage::program::FileModel::for_source(&program, None, source);
    check_with_imports(file, source, &model)
}

/// [`check_with_declarations`] plus the `extends` clauses of the classes this file imports.
///
/// A parse sees one file, so an imported class binds a symbol whose only declaration is the
/// import specifier and whose heritage walk therefore stops at the name. The reference holds the
/// whole program, and hvigor accepts `throw new CustomError(...)` across files while a name-only
/// comparison reports it — the file's [`FileModel`] is what carries those clauses across.
///
/// P1 的收敛入口：`check_with_imports(file, source, &FileModel)`。改前是五个参数，其中三个是逐
/// 文件表（`declarations` / `imported_bases` / `index`）各占一个；现在是一个值，所以再加一张
/// 逐文件表只需要动 [`FileModel`]（ADR §2.1.2）。判据与诊断一行未改。
pub(crate) fn check_with_imports(
    file: &str,
    source: &str,
    model: &crate::build::stage::program::FileModel<'_>,
) -> Vec<Diagnostic> {
    // Third-party packages are not the project's source: the reference checks the project's own
    // modules and leaves `oh_modules` alone. Judging them reported 178 `arkts-no-props-by-index`
    // and 100 type errors inside a vendored SDK, none of which a build should fail on.
    if file.contains("oh_modules") || file.contains("node_modules") {
        return Vec::new();
    }
    // The `oxc` reference arm's tree pass is gone with the parser (task-287): with
    // `typed-checker` the typed declaration/type pass runs; without it the text rules below are
    // the whole answer.
    #[cfg(feature = "typed-checker")]
    let mut out = check_with_declarations_tree(file, source, model);
    #[cfg(not(feature = "typed-checker"))]
    let mut out = {
        let _ = (file, source, model);
        Vec::new()
    };
    // `validateUISyntax`（`validate_ui_syntax.js`）是**独立于 transform 的逐文件扫描**：参考侧
    // 在四条链上都调它（`pre_process.js::preProcess` @505、`process_visual.js::parseVisual`
    // @1775、`rollup-plugin-ets-typescript.js::validateEts` @22877、`jsBundlePreProcess` @23291），
    // 它自己重新 parse 源文件，不看 `process_component_build` 的树。所以它要盖住**每一条返回
    // 路**，包括内层那三个早退（`oh_modules`、`@Entry` 落在 class、页面既无组件又无 `@Entry`）。
    // 包在这一层，三个早退各自都带上它，不必在每个 return 前各写一遍。
    if file.ends_with(".ets") {
        out.extend(validate_ui_syntax_rules(file, source));
    }
    out.sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    out.dedup_by(|a, b| {
        a.line == b.line && a.column == b.column && a.code == b.code && a.message == b.message
    });
    out
}

/// Members each class of this file declares: fields and methods by name.
/// Decorators the reference accepts on a global `function`, and the two diagnostics it raises
/// when it gets another one (measured 1:1 of `fixtures/ui-local-builder`).
///
/// 为什么这条规则**留在文本上**（同批五个里唯一没有迁到 AST 的一个）：它判的正是「自由函数
/// 上的装饰器」这种写法，而那种写法在任何可解析视图里都不存在。
///
/// * `@Extend` / `@Styles` / `@AnimatableExtend` 的声明被 `process_ui_syntax::mask` **整段抹成
///   空格**（`@AnimatableExtend` 的体是前导点属性链，`parse_attribute_chain` 之外的形态连
///   oxc 都不接受），所以 10905111（`@Extend` 与 `@AnimatableExtend` 同时出现）在
///   `parsed.program` 与 [`UiView`] 里都没有节点可判；
/// * 自由函数上的 `@Builder` / `@LocalBuilder` 只留下函数体，**装饰器本身**被抹掉
///   （TypeScript 不接受函数声明上的装饰器，留着整份文件就解析不了），所以 10905115 与
///   10905117 也拿不到「函数带了哪些装饰器」；
/// * 它还要在**解析失败**的早退路上跑（`early_diagnostics`）—— 那条路上连树都没有。
///
/// 锚点倒是与参考侧一致：`validate_ui_syntax.js` 用 `e.getStart()`（函数节点的第一个记号，
/// 即第一个装饰器的 `@`），这里的 `function_decorator_blocks` 正好也返回第一个 `@` 的位置。
pub(in crate::build::stage::ets_checker) fn global_function_decorator_violations(
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    const SIX: &str = "A function can only be decorated by one of the '@AnimatableExtend', '@Builder', '@Extend', '@Styles', '@Concurrent' and '@Sendable'.";
    let mut found = Vec::new();
    for (at, names) in function_decorator_blocks(source) {
        // 参考侧 `validate_ui_syntax.js`：一个函数只能带这六个装饰器中的一个，超过一个或带上
        // `@LocalBuilder` 都报 10905117，锚点是第一个装饰器的 `@`
        // （`fixtures/extend-animatable-conflict` 1:1）。
        if names.len() > 1 || names.iter().any(|n| n == "LocalBuilder") {
            found.push((at, "10905117", SIX.to_string()));
        }
        // `@Extend` 与 `@AnimatableExtend` 不能同时出现在一个函数上（10905111，同一锚点）。
        if names.iter().any(|n| n == "Extend") && names.iter().any(|n| n == "AnimatableExtend") {
            found.push((
                at,
                "10905111",
                "The function can not be decorated by '@Extend' and '@AnimatableExtend' at the same time."
                    .to_string(),
            ));
        }
    }
    // `@LocalBuilder` 标在自由函数上（原有 10905115，加在它自己的锚点上）。
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@LocalBuilder") {
        let start = from + at;
        from = start + 1;
        let after = source[start + "@LocalBuilder".len()..].trim_start();
        if after.starts_with("function") {
            found.push((
                start,
                "10905115",
                "'@LocalBuilder' can only decorate method.".to_string(),
            ));
        }
    }
    found.sort_by_key(|(at, code, _)| (*at, *code));
    found.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    found
}

/// 一个 `function` 声明前面那一串装饰器：`(第一个装饰器的锚点, 装饰器名列表)`。
///
/// 装饰器之间允许换行与参数列表：`@Extend(Text)\n@AnimatableExtend(Text)\nfunction f()`
/// 算一个块，三个名字都进列表。
fn function_decorator_blocks(source: &str) -> Vec<(usize, Vec<String>)> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let block_start = i;
        let mut names: Vec<String> = Vec::new();
        let mut j = i;
        loop {
            if j >= bytes.len() || bytes[j] != b'@' {
                break;
            }
            let mut k = j + 1;
            while k < bytes.len()
                && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_' || bytes[k] == b'$')
            {
                k += 1;
            }
            if k == j + 1 {
                break;
            }
            names.push(source[j + 1..k].to_string());
            let mut m = k;
            while m < bytes.len() && (bytes[m] as char).is_whitespace() {
                m += 1;
            }
            if m < bytes.len() && bytes[m] == b'(' {
                let mut depth = 0usize;
                while m < bytes.len() {
                    match bytes[m] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                m += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    m += 1;
                }
            }
            while m < bytes.len() && (bytes[m] as char).is_whitespace() {
                m += 1;
            }
            if m < bytes.len() && bytes[m] == b'@' {
                j = m;
                continue;
            }
            if source[m..].starts_with("function") {
                out.push((block_start, names.clone()));
            }
            j = m;
            break;
        }
        i = j.max(block_start + 1);
    }
    out
}

/// Kit 的 namespace 导入不被支持（10311007）。
///
/// `import * as NS from '@kit.ArkUI'` 报
/// `Namespace import or export of Kit is not supported currently.`，锚在 `import` 的 `i`
/// （实测 `fixtures/kit-namespace` 1:1）。hvolt 原来在重写 Kit 导入时直接把这个绑定丢掉、
/// 不报任何东西。
pub(in crate::build::stage::ets_checker) fn kit_namespace_import_violations(
    source: &str,
) -> Vec<usize> {
    let masked = mask_literals(source);
    let mut found = Vec::new();
    let mut offset = 0usize;
    // `mask_literals` 把字符串内容换成空格，所以「是不是 Kit」要用原文那一行判，
    // 只有 import 形式从遮蔽后的行看（这样注释里的 `import * as` 不会命中）。
    let raw_lines: Vec<&str> = source.split('\n').collect();
    for (index, line) in masked.split('\n').enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("import * as ")
            || trimmed.starts_with("import type * as ")
            || trimmed.starts_with("export * as ")
        {
            let raw = raw_lines.get(index).copied().unwrap_or("");
            if raw.contains("'@kit.") || raw.contains("\"@kit.") {
                found.push(offset + (line.len() - trimmed.len()));
            }
        }
        offset += line.len() + 1;
    }
    found
}

/// `@Concurrent` 只能挂在自由函数上（10905123）。
///
/// 挂在类的方法上时报 `'@Concurrent' can not be used on method, please use it on function
/// declaration.`，锚在**类体开始**处（实测 `fixtures/concurrent-on-method` 1:15）。
/// **为什么这条留在文本上**（这批里唯一没有迁到 AST 的一个）：`@Concurrent` 的装饰器在
/// `process_ui_syntax::mask` 里被**无条件抹掉**——顶层 `function`、类/struct 方法、箭头函数
/// 变量三种位置都抹（`@Concurrent` 既不改变声明也不改变调用，而 TypeScript 不接受函数声明上
/// 的装饰器，见 `process_ui_syntax.rs` 的 `"Concurrent"` 分支）。于是 `parser_view`、
/// `parser_view_without_bodies` 与 [`UiView`] 三份视图里都没有这个装饰器，树里无从判断
/// 「它挂在哪」；参考侧判断的依据正是这个装饰器（`getAllDecorators(t)`）。
///
/// 所以判据留在遮蔽了字符串与注释的文本上（`mask_literals`），锚点照旧取类体 `{` 之后那一列
/// （参考侧 `i[0].pos`，「前一个记号的结束位置」：`fixtures/concurrent-on-method` 1:15）。
pub(in crate::build::stage::ets_checker) fn concurrent_on_method_violations(
    source: &str,
) -> Vec<usize> {
    let masked = mask_literals(source);
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = masked[from..].find("@Concurrent") {
        let start = from + at;
        from = start + "@Concurrent".len();
        let head = masked[from..].trim_start();
        if head.starts_with("function") || head.is_empty() {
            continue;
        }
        let Some(class_at) = masked[..start].rfind("class ") else {
            continue;
        };
        let Some(brace) = masked[class_at..].find('{') else {
            continue;
        };
        found.push(class_at + brace + 1);
    }
    found
}

/// `10905113`：`@Extend` / `@AnimatableExtend` 后面跟的不是 `function`。
///
/// 这是纯文本判据，而且是**只在文本里**存在的判据：`mask` 对写在 `function` 之外的
/// `@Extend` 什么都不做（它不是声明），于是那份源解析不了；写在合法的 `function` 前面的
/// 又被整段抹掉。两种情况下树里都没有节点可判。
pub(in crate::build::stage::ets_checker) fn extend_scope_violations(
    masked: &str,
) -> Vec<(usize, &'static str, String)> {
    let mut found = Vec::new();
    for tag in ["@Extend", "@AnimatableExtend"] {
        let mut from = 0usize;
        while let Some(at) = masked[from..].find(tag) {
            let start = from + at;
            let after_tag = start + tag.len();
            from = after_tag;
            let mut rest = &masked[after_tag..];
            if let Some(inner) = rest.trim_start().strip_prefix('(') {
                let Some(close) = inner.find(')') else {
                    continue;
                };
                rest = &inner[close + 1..];
            }
            let head = rest.trim_start();
            if head.starts_with("function") || head.starts_with('@') || head.is_empty() {
                continue;
            }
            found.push((
                start + 1,
                "10905113",
                format!("Use the '{tag}' decorator only in the global scope."),
            ));
        }
    }
    found
}

/// 文件里是否有匿名 `struct {}`（10905402 用：它的 @Entry 不算数）。
pub(in crate::build::stage::ets_checker) fn has_anonymous_struct(source: &str) -> bool {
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
        if source[from..].trim_start().starts_with('{') {
            return true;
        }
    }
    false
}

/// 规则 #34 的「本文件有匿名 `struct { … }`」半边。
///
/// 两个拼写，同一个判据：
///
/// * 默认构建（`syntax` feature 关）—— [`has_anonymous_struct`]，文本扫描；
/// * `--features syntax` —— `decl::Declarations::anonymous()`，立面走一遍声明表。
///
/// **为什么不是一条路。** `src/syntax` 是 `#[cfg(feature = "syntax")]`（`src/lib.rs:16-18`），
/// 默认构建里根本不编译，而门禁用的就是默认构建（`cargo tree | rg -c rowan` 必须仍为 0）。
/// 这与 `semantic_types::TypedLiteTypes` 是同一个形态：树这一侧作为**第二个底座**落地，判据的
/// 语义一字不改，两个讲法的一致性由 `#[cfg(feature = "syntax")]` 的语料门禁钉住
/// （`tests::the_tree_and_the_text_agree_on_which_files_have_an_anonymous_struct`）。
///
/// **解析失败时退回文本**。`.ets` 的 ArkUI 块不是 TypeScript，树这边若在某个文件上解析不出来，
/// 它就没有答案可言；这时用文本那一侧，而不是把「树没答」当成「没有」——否则一个解析不出来的
/// 页面会静默丢掉一条 10905402。
// Reviewed and not adopted (REFACTOR-STAGE.md:249, X4-READINESS §5.2 G): dropping this
// `return` makes the `Ok` arm of the `match` a `()` expression and changes the block's type.
#[allow(clippy::needless_return)]
pub(in crate::build::stage::ets_checker) fn anonymous_struct_of(source: &str) -> bool {
    #[cfg(feature = "typed-checker")]
    {
        match crate::syntax::ast::SyntaxTree::parse(source) {
            Ok(tree) => {
                let declarations = crate::syntax::query::decl::Declarations::of(&tree);
                return declarations.anonymous().next().is_some();
            }
            Err(_) => return has_anonymous_struct(source),
        }
    }
    #[cfg(not(feature = "typed-checker"))]
    {
        has_anonymous_struct(source)
    }
}

/// `@Extend` 的参数必须恰好一个（10905108）。
///
/// 参考侧 `CHECK_EXTEND_DECORATORS.includes(name) && 1 !== arguments.length` 报
/// `'@Extend' should have one and only one parameter.`，锚在装饰器名的第一个字母
/// （实测 `fixtures/extend-no-args` 1:2）。参数个数不对时参考侧不再往下判 target，
/// 所以 `extend_target_violations` 对这两种形状直接跳过。
pub(in crate::build::stage::ets_checker) fn extend_argument_count_violations(
    source: &str,
) -> Vec<usize> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Extend(") {
        let start = from + at;
        let rest = &source[start + "@Extend(".len()..];
        let Some(close) = rest.find(')') else {
            break;
        };
        let inner = rest[..close].trim();
        from = start + "@Extend(".len();
        let count = if inner.is_empty() {
            0
        } else {
            inner.split(',').count()
        };
        if count != 1 {
            found.push(start + 1);
        }
    }
    found
}

/// `.name(...)` where `name` belongs to an `@Extend` whose target no component answers: the call is
/// a warning naming the receiver's attribute type
/// (`Property 'fancy' does not exist on type 'TextAttribute'.`, 10:17 of
/// `fixtures/ui-extend-target`).
pub(in crate::build::stage::ets_checker) fn unknown_extend_call_violations(
    source: &str,
    names: &[String],
    components: &std::collections::HashSet<String>,
) -> Vec<(usize, String)> {
    if components.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for name in names {
        let needle = format!(".{name}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let dot = from + at;
            from = dot + needle.len();
            // The receiver: the identifier before the `.`, past its argument list when it has one
            // (`Text("x").fancy()`).
            let before = &source[..dot];
            let mut end = before.len();
            if before.trim_end().ends_with(')') {
                let mut depth = 0usize;
                let mut index = before.len();
                while index > 0 {
                    index -= 1;
                    match before.as_bytes()[index] {
                        b')' => depth += 1,
                        b'(' => {
                            depth -= 1;
                            if depth == 0 {
                                end = index;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            let receiver: String = before[..end]
                .trim_end()
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect::<Vec<char>>()
                .into_iter()
                .rev()
                .collect();
            if !components.contains(&receiver) {
                continue;
            }
            found.push((
                dot + 1,
                trace_rule(
                    "L13041",
                    format!("Property '{name}' does not exist on type '{receiver}Attribute'."),
                ),
            ));
        }
    }
    found.sort_unstable();
    found
}

/// Offsets of the names in `@Extend(C) function name(...)` declarations whose emitted helper
/// collides with another of the same name (`__C__name`).
pub(in crate::build::stage::ets_checker) fn duplicate_extends(source: &str) -> Vec<usize> {
    let mut seen: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    let mut from = 0usize;
    while let Some(at) = source[from..].find("@Extend(") {
        let start = from + at;
        let rest = &source[start + "@Extend(".len()..];
        let Some(close) = rest.find(')') else {
            break;
        };
        let component = rest[..close].trim().to_string();
        let after = &rest[close + 1..];
        if let Some(keyword) = after.find("function") {
            let tail = after[keyword + "function".len()..].trim_start();
            let name_len = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .count();
            if name_len > 0 {
                let name = tail[..name_len].to_string();
                let name_at = start
                    + "@Extend(".len()
                    + close
                    + 1
                    + keyword
                    + "function".len()
                    + (after[keyword + "function".len()..].len() - tail.len());
                seen.entry(format!("__{component}__{name}"))
                    .or_default()
                    .push(name_at);
            }
        }
        from = start + "@Extend(".len();
    }
    let mut found: Vec<usize> = seen
        .into_iter()
        .filter(|(_, offsets)| offsets.len() > 1)
        .flat_map(|(_, offsets)| offsets)
        .collect();
    found.sort_unstable();
    found
}

/// A child instantiation whose argument object hands a literal of the wrong type to a declared
/// member: `ChildCard({ label: 1 })` against `@Prop label: string` reports at the property name
/// (measured 17:19 of `fixtures/ui-component-argument`), and `ChildCard({ label: "ok" })` beside it
/// draws nothing.
pub(in crate::build::stage::ets_checker) fn component_argument_violations(
    source: &str,
    structs: &std::collections::HashMap<String, std::collections::HashMap<String, String>>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (name, fields) in structs {
        let needle = format!("{name}(");
        let mut from = 0usize;
        while let Some(at) = source[from..].find(&needle) {
            let start = from + at;
            let boundary = start == 0
                || !source[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
            let open = start + needle.len() - 1;
            let Some(close) = matching_paren(source, open) else {
                break;
            };
            from = close;
            if !boundary {
                continue;
            }
            let inside = &source[open + 1..close];
            let trimmed = inside.trim_start();
            let Some(body) = trimmed.strip_prefix('{') else {
                continue;
            };
            let Some(end) = body.rfind('}') else {
                continue;
            };
            let body_start = open + 1 + (inside.len() - trimmed.len()) + 1;
            for item in split_top_level(&body[..end]) {
                let item_start = body[..end]
                    .find(&item)
                    .map(|at| body_start + at)
                    .unwrap_or(body_start);
                let Some(colon) = item.find(':') else {
                    continue;
                };
                let key = item[..colon].trim();
                let value = item[colon + 1..].trim();
                let Some(expected) = fields.get(key) else {
                    continue;
                };
                let spelled = literal_spelling(value);
                if spelled.is_empty() || &spelled == expected {
                    continue;
                }
                let key_at = item_start + item[..colon].find(key).unwrap_or(0);
                found.push((
                    key_at,
                    trace_rule(
                        "L13781",
                        format!("Type '{spelled}' is not assignable to type '{expected}'."),
                    ),
                ));
            }
        }
    }
    found.sort_unstable();
    found
}
