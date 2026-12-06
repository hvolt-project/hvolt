//! Declarations and the types they spell out: heritage clauses, re-exports, free-function
//! decorators, the `@Extend` declaration family, anonymous structs, `@Observed` inheritance,
//! the three `check_with_*` entry wrappers and the literal-versus-declared-type checks
//! (`component_argument`, `spread_argument`, `builder_type`, `builder_arity`).
//!
//! Same contract as the parent: `source: &str` and/or `&Program` in, byte offsets out.

use super::super::super::*;

/// `struct X extends Base` / `struct X implements I` 的锚点（10905212），**按 AST 定位**。
///
/// 参考侧 `process_component_class.js::updateHeritageClauses` 报在 `e.heritageClauses.pos`：
/// heritage clause 数组的起点，也就是 struct 名字（有类型参数时是类型参数）结束的位置，不含
/// `extends` 关键字本身。用 SDK 自带的 typescript 核过 `heritageClauses.pos` 的四种形状：
///
///   `class X extends B`             → `name.end`
///   `class X<T> extends B`          → `<T>` 之后（`typeParameters.end`）
///   `class Y implements I`          → `name.end`
///   `class Z extends A implements B`→ `name.end`
///
/// 所以锚点取类型参数的结束位置，没有类型参数时取名字的结束位置。实测
/// `fixtures/struct-inherit` 7:21（`StructInherit` 结束处）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn struct_heritage_violations(
    program: &Program<'_>,
    source: &str,
) -> Vec<(usize, String)> {
    struct Collect<'s> {
        source: &'s str,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            let Some(id) = &it.id else {
                return;
            };
            // 只判 `struct`：`export default class EntryAbility extends UIAbility` 是普通类，
            // 参考侧一条都不报（`fixtures/struct-inherit` 的 golden 只有 pages 那一条）。
            if !declared_as_struct(self.source, id.span.start as usize) {
                return;
            }
            if it.super_class.is_none() && it.implements.is_empty() {
                return;
            }
            let at = it
                .type_parameters
                .as_ref()
                .map_or(id.span.end, |parameters| parameters.span.end);
            self.found.push((at as usize, id.name.to_string()));
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// `export = X`：两条诊断，同一位置（`export` 的行首），**按 AST 定位**。
///
/// 参考侧报 `"export = ..." assignment is not supported (arkts-no-export-assignment)`（10605126）
/// 与 `Export assignment cannot be used when targeting ECMAScript modules. Consider using
/// 'export default' or another module format instead.`（10505001），都在
/// `fixtures/arkts-export-assignment` 的 7:1。
///
/// 原来逐行扫 `export =` 前缀：注释里的 `// export = x`、字符串里的同样字样都会命中。
/// 树里这条语句是自己的节点（`Statement::TSExportAssignment`），`span.start` 就是 `export`
/// 的起始，与原来「行首跳过缩进」的位置逐字相同。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn export_assignment_violations(
    program: &Program<'_>,
) -> Vec<(usize, &'static str, &'static str)> {
    struct Collect {
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_ts_export_assignment(&mut self, it: &oxc_ast::ast::TSExportAssignment<'a>) {
            self.found.push(it.span.start as usize);
            oxc_ast_visit::walk::walk_ts_export_assignment(self, it);
        }
    }
    let mut collect = Collect { found: Vec::new() };
    collect.visit_program(program);
    let mut found = Vec::new();
    for start in collect.found {
        found.push((
            start,
            "10605126",
            "\"export = ...\" assignment is not supported (arkts-no-export-assignment)",
        ));
        found.push((
            start,
            "10505001",
            "Export assignment cannot be used when targeting ECMAScript modules. Consider using 'export default' or another module format instead.",
        ));
    }
    found
}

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
    let mut out = check_with_declarations_tree(file, source, model);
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

/// Offsets of declared type names that collide with an ArkUI component name
/// (`arkts-unique-names`, 10605004).
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn component_name_collisions(
    program: &Program<'_>,
    known: &std::collections::HashSet<String>,
) -> Vec<usize> {
    struct Collect<'k> {
        known: &'k std::collections::HashSet<String>,
        found: Vec<usize>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_ts_interface_declaration(
            &mut self,
            it: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
        ) {
            if self.known.contains(it.id.name.as_str()) {
                self.found.push(it.id.span.start as usize);
            }
            oxc_ast_visit::walk::walk_ts_interface_declaration(self, it);
        }

        fn visit_ts_type_alias_declaration(
            &mut self,
            it: &oxc_ast::ast::TSTypeAliasDeclaration<'a>,
        ) {
            if self.known.contains(it.id.name.as_str()) {
                self.found.push(it.id.span.start as usize);
            }
            oxc_ast_visit::walk::walk_ts_type_alias_declaration(self, it);
        }
    }
    let mut collect = Collect {
        known,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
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

/// `this.<builder>(<literal>)` whose literal disagrees with the declared parameter spelling:
/// the offset of the argument and the message.
/// **按 AST 定位**（调用点来自 [`UiView`]：`build()` 体与普通方法体都在里面）。
///
/// 声明侧 (名字, 是否 `function` 形式, 每个形参的拼写) 仍由 [`builder_param_spellings`] 从
/// **文本**读：`@Builder` 挂在自由函数上时被 `process_ui_syntax::mask` 抹掉（TypeScript 不接受
/// 函数声明上的装饰器），树里认不出哪个函数是 `@Builder`。调用侧是树：`this.name(…)` 与裸
/// `name(…)` 各对应表里的 `bare` 形式，实参的字面量类型直接看节点种类，锚点 = 实参起点。
/// 原来用 `source.find(needle)` 扫，注释/字符串里的同样字样也会命中。
pub(in crate::build::stage::ets_checker) fn builder_type_violations(
    program: &Program<'_>,
    view: &UiView,
    builders: &std::collections::HashMap<String, (bool, Vec<String>)>,
) -> Vec<(usize, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        builders: &'s std::collections::HashMap<String, (bool, Vec<String>)>,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            // `this.<名字>` 与裸名字两种形式。
            let (name, bare_call) = match &it.callee {
                Expression::Identifier(id) => (id.name.as_str(), true),
                Expression::StaticMemberExpression(member)
                    if matches!(&member.object, Expression::ThisExpression(_)) =>
                {
                    (member.property.name.as_str(), false)
                }
                _ => return,
            };
            let Some((bare, spellings)) = self.builders.get(name) else {
                return;
            };
            if *bare != bare_call {
                return;
            }
            for (index, argument) in it.arguments.iter().enumerate() {
                let Some(expected) = spellings.get(index) else {
                    continue;
                };
                if expected == "_" {
                    continue;
                }
                let spelled = match argument {
                    Argument::StringLiteral(_) => "string",
                    Argument::NumericLiteral(_) => "number",
                    Argument::BooleanLiteral(_) => "boolean",
                    _ => continue,
                };
                if spelled == expected {
                    continue;
                }
                let at = self.view.at(argument.span().start as usize);
                self.found.push((
                    at,
                    format!(
                        "Argument of type '{spelled}' is not assignable to parameter of type '{expected}'."
                    ),
                ));
            }
        }
    }
    let mut collect = Collect {
        view,
        builders,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found.sort_unstable();
    collect.found
}

/// `this.<builder>(...)` calls whose argument count differs from the declaration: the offset to
/// report and the message. Too few arguments are reported at the method name, too many at the
/// first extra argument (measured 13:12 and 14:22 of `fixtures/ui-builder-arity`).
/// **按 AST 定位**：只判 `this.<名字>(…)` 这种调用（与文本版一致），实参个数 = 调用节点的
/// 实参个数。锚点：太少时是方法名（`this.` 之后那一列，等价旧的 `start + "this.".len()`），
/// 太多时是第一个多出来的实参。声明侧个数仍由 [`builder_arities`] 从文本读（`@Builder` 被
/// `mask` 抹掉）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn builder_arity_violations(
    program: &Program<'_>,
    view: &UiView,
    builders: &std::collections::HashMap<String, usize>,
) -> Vec<(usize, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        builders: &'s std::collections::HashMap<String, usize>,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::StaticMemberExpression(member) = &it.callee else {
                return;
            };
            if !matches!(&member.object, Expression::ThisExpression(_)) {
                return;
            }
            let Some(expected) = self.builders.get(member.property.name.as_str()) else {
                return;
            };
            let got = it.arguments.len();
            if got < *expected {
                let at = self.view.at(member.property.span.start as usize);
                self.found
                    .push((at, format!("Expected {expected} arguments, but got {got}.")));
            } else if got > *expected {
                let extra = &it.arguments[*expected];
                let at = self.view.at(extra.span().start as usize);
                self.found
                    .push((at, format!("Expected {expected} arguments, but got {got}.")));
            }
        }
    }
    let mut collect = Collect {
        view,
        builders,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found.sort_unstable();
    collect.found
}

/// V2 的成员装饰器挂在方法上（10905346）。
///
/// `@Local` 可以独占一行、成员写在下一行（`fixtures/v2-decorator-on-method` 的
/// 3:3 就是这种），所以按行对扫，而不是走成员循环。锚在装饰器的 `@`。
/// **按 AST 定位**：参考侧 `validate_ui_syntax.js::validateSingleDecorator` 的
/// `isMemberForComponentV2(n,r) && e.parent && !isPropertyDeclaration(e.parent)` 分支 →
/// `addLog(…, e.getStart(), …)`，`e` 是**装饰器节点**，所以锚点就是那个 `@`
/// （实测 `fixtures/v2-decorator-on-method` 3:3：`@Local` 独占一行、方法在下一行）。
/// 树里「挂在哪」是现成的：`PropertyDefinition` 合法，其余成员（方法/getter/setter）都报。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn v2_decorator_on_method_violations(
    program: &Program<'_>,
) -> Vec<(usize, String)> {
    // @Computed 本来就该挂 getter、@Monitor 挂方法也是正常用法，两者都不在这里判
    // （fixtures/component-v2 的 12:3 与 15:3 被误报过）。
    const V2_MEMBER: [&str; 6] = ["Local", "Param", "Once", "Event", "Provider", "Consumer"];
    struct Collect {
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            for element in &it.body.body {
                // 只有非属性成员才判；`PropertyDefinition` 是这些装饰器的合法位置。
                let ClassElement::MethodDefinition(method) = element else {
                    continue;
                };
                for decorator in &method.decorators {
                    let Some(name) = decorator_identifier(decorator) else {
                        continue;
                    };
                    if !V2_MEMBER.contains(&name) {
                        continue;
                    }
                    self.found.push((
                        decorator.span.start as usize,
                        format!("'@{name}' can only decorate member property."),
                    ));
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect { found: Vec::new() };
    collect.visit_program(program);
    collect.found
}

/// V1 组件的状态属性类型不能是 `@ObservedV2` 的类（10905348）。
///
/// 实测 `fixtures/state-of-observedv2-type` 9:4：`@State model: V2Model = new V2Model();`
/// 里 `V2Model` 被 `@ObservedV2` 装饰，锚在装饰器名的第一个字母。
/// **按 AST 定位**：参考侧 `validate_ui_syntax.js::validatePropertyInStruct`：
/// `e && i.hasObservedV2 && addLog(…, t.getStart(), …)`，`t` 是**装饰器的表达式节点**
/// （`getPropertyNodeByDecorator(t)` 拿到属性），所以锚点是装饰器名的第一个字母，即 `@`+1
/// （实测 `fixtures/state-of-observedv2-type` 9:4）。
///
/// 类型只 **按名字** 在本文件里查：参考侧走类型检查器（`getSymbolIfAliased`）能跨文件，
/// 这里看不到别的模块，跨文件类型一律不判 —— 与迁移前同一个边界。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn v1_property_of_v2_violations(
    program: &Program<'_>,
) -> Vec<(usize, String)> {
    const V1: [&str; 4] = ["State", "Prop", "Link", "Provide"];
    struct Observed(std::collections::HashSet<String>);
    impl<'a> Visit<'a> for Observed {
        fn visit_class(&mut self, it: &Class<'a>) {
            if let Some(id) = &it.id {
                if it
                    .decorators
                    .iter()
                    .any(|decorator| decorator_identifier(decorator) == Some("ObservedV2"))
                {
                    self.0.insert(id.name.to_string());
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut observed = Observed(std::collections::HashSet::new());
    observed.visit_program(program);
    let observed = observed.0;
    if observed.is_empty() {
        return Vec::new();
    }
    struct Collect<'s> {
        observed: &'s std::collections::HashSet<String>,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            for element in &it.body.body {
                let ClassElement::PropertyDefinition(property) = element else {
                    continue;
                };
                let Some(annotation) = &property.type_annotation else {
                    continue;
                };
                let Some(type_name) = reference_type_name(annotation) else {
                    continue;
                };
                if !self.observed.contains(&type_name) {
                    continue;
                }
                for decorator in &property.decorators {
                    let Some(name) = decorator_identifier(decorator) else {
                        continue;
                    };
                    if !V1.contains(&name) {
                        continue;
                    }
                    self.found.push((
                        decorator.span.start as usize + 1,
                        format!(
                            "The type of the '@{name}' property can not be a class decorated with '@ObservedV2'."
                        ),
                    ));
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        observed: &observed,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
}

/// Kit 的 namespace 导入不被支持（10311007）。
///
/// `import * as NS from '@kit.ArkUI'` 报
/// `Namespace import or export of Kit is not supported currently.`，锚在 `import` 的 `i`
/// （实测 `fixtures/kit-namespace` 1:1）。hvt 原来在重写 Kit 导入时直接把这个绑定丢掉、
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

/// 匿名 `struct {}` 的诊断（10905232 / 10905238 / 10905337）。
///
/// 参考侧对一个没有名字的 struct 同时报「必须有名」（两条，锚在它第一个装饰器的 @）和
/// 「装饰器只能用于 struct」（每条装饰器一个 10905337，锚在装饰器名），实测
/// `fixtures/struct-unnamed` 的 1:1、1:1、1:2、2:2。
/// **试试按 AST 定位**：没有名字的 class/struct 在树里就是 `Class` 且 `id.is_none()`，
/// 锚点取第一个装饰器的 `@`（参考侧 `getStart()`），`10905337` 取装饰器名第一个字母。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn anonymous_struct_violations(
    program: &Program<'_>,
    source: &str,
) -> Vec<(usize, &'static str, String)> {
    struct Collect<'s> {
        source: &'s str,
        found: Vec<(usize, &'static str, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_class(&mut self, it: &Class<'a>) {
            // 只判 `struct`：`parser_view` 把 `struct` 等长换成 `class `，而匿名 **class 表达式**
            // （`const X = class { … }`）在源文本里这个位置写的是 `class`（实测
            // `fixtures/arkts-prototype-and-class-literal` 的 7:19 一度被判成匿名 struct）。
            let window = self
                .source
                .get(it.span.start as usize..it.body.span.start as usize)
                .unwrap_or_default();
            let is_struct = match (window.rfind("struct"), window.rfind("class")) {
                (Some(at), Some(other)) => at > other,
                (Some(_), None) => true,
                _ => false,
            };
            if it.id.is_none() && is_struct {
                let anchor = it
                    .decorators
                    .first()
                    .map_or(it.span.start as usize, |decorator| {
                        decorator.span.start as usize
                    });
                self.found
                    .push((anchor, "10905232", "A struct must have a name.".to_string()));
                self.found.push((
                    anchor,
                    "10905238",
                    "A struct declaration without the 'default' modifier must have a name."
                        .to_string(),
                ));
                for decorator in &it.decorators {
                    let Some(name) = decorator_identifier(decorator) else {
                        continue;
                    };
                    if name != "Entry" && name != "Component" {
                        continue;
                    }
                    self.found.push((
                        decorator.span.start as usize + 1,
                        "10905337",
                        format!("The '@{name}' decorator can only be used with 'struct'."),
                    ));
                }
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        source,
        found: Vec::new(),
    };
    collect.visit_program(program);
    collect.found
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

/// `@Observed` 与 `@ObservedV2` 两个方向都不能互相继承（10905224 / 10905225）。
///
/// 参考侧两条，锚都在子类自己的装饰器上（实测 `fixtures/observed-inherit-v2` 6:1）。
/// **按 AST 定位**：「父子关系」在树里就是 `Class::super_class`，两个方向各一条；锚点是
/// **子类节点的起点**（`o.getStart()`，有装饰器时就是第一个装饰器的 `@`，实测
/// `fixtures/observed-inherit-v2` 6:1）。参考侧那头是 `validate_ui_syntax.js::parseInheritClass`
/// → `getClassNode` → `validateInheritClassDecorator`，父类是通过类型检查器的符号解析找到的
/// （`getSymbolIfAliased`），可以跨文件；这里只看本文件，跨文件父类一律不判 —— 与迁移前
/// 同一个边界。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn observed_heritage_violations(
    program: &Program<'_>,
) -> Vec<(usize, &'static str, String)> {
    struct Collect {
        /// (锚点, 类名, 父类名, 是否 V2)
        classes: Vec<(usize, String, Option<String>, bool)>,
    }
    impl<'a> Visit<'a> for Collect {
        fn visit_class(&mut self, it: &Class<'a>) {
            let observed =
                it.decorators
                    .iter()
                    .find_map(|decorator| match decorator_identifier(decorator) {
                        Some("Observed") => Some(false),
                        Some("ObservedV2") => Some(true),
                        _ => None,
                    });
            if let (Some(is_v2), Some(id)) = (observed, &it.id) {
                let parent = it.super_class.as_ref().and_then(|parent| match parent {
                    Expression::Identifier(name) => Some(name.name.to_string()),
                    Expression::StaticMemberExpression(member) => {
                        Some(member.property.name.to_string())
                    }
                    _ => None,
                });
                // `getStart()`：节点第一个记号，有装饰器就是第一个装饰器的 `@`。
                let at = it
                    .decorators
                    .first()
                    .map_or(it.span.start as usize, |decorator| {
                        decorator.span.start as usize
                    });
                self.classes.push((at, id.name.to_string(), parent, is_v2));
            }
            oxc_ast_visit::walk::walk_class(self, it);
        }
    }
    let mut collect = Collect {
        classes: Vec::new(),
    };
    collect.visit_program(program);
    let classes = collect.classes;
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

/// 展开实参：`f(...xs)` 只在被调函数有剩余参数（或形参是元组）时成立
/// （`A spread argument must either have a tuple type or be passed to a rest parameter.`，
/// `fixtures/type-spread-argument` 的 6:19）。
/// **按 AST 定位**：被调函数集合来自 AST（[`functions_with_rest`]），展开实参就是
/// `Argument::SpreadElement`，锚点 = `...` 的起点。整套调用点都从 [`UiView`] 取（`build()` 体
/// 与普通函数体都在里面）；原来的 `source.find("name(")` 会把注释与字符串里的同样字样也算上。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn spread_argument_violations(
    programox: &Program<'_>,
    view: &UiView,
    rest_functions: &std::collections::HashSet<String>,
) -> Vec<(usize, String)> {
    struct Collect<'s> {
        view: &'s UiView,
        rest_functions: &'s std::collections::HashSet<String>,
        found: Vec<(usize, String)>,
    }
    impl<'a> Visit<'a> for Collect<'_> {
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            oxc_ast_visit::walk::walk_call_expression(self, it);
            let Expression::Identifier(callee) = &it.callee else {
                return;
            };
            if !self.rest_functions.contains(callee.name.as_str()) {
                return;
            }
            for argument in &it.arguments {
                let Argument::SpreadElement(spread) = argument else {
                    continue;
                };
                let at = self.view.at(spread.span.start as usize);
                self.found.push((
                    at,
                    "A spread argument must either have a tuple type or be passed to a rest parameter."
                        .to_string(),
                ));
            }
        }
    }
    let mut collect = Collect {
        view,
        rest_functions,
        found: Vec::new(),
    };
    collect.visit_program(programox);
    collect.found.sort_unstable();
    collect.found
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
