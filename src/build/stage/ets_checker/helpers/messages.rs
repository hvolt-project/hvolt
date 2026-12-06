//! Codes, messages and the trace line: the mapping from a reference console code to the
//! `ArkTS:` form, and the diagnostic builders that wrap a rule's verdict.
//!
//! Formatting lives here so that it exists once. A rule never formats.

use super::super::*;
use crate::build::stage::trace;

/// 一次 `arkts_linter` 判定的结果，搬成这里的 [`Diagnostic`]。
///
/// 两处口径必须与参考侧的**打印形状**对齐，否则同一个 fault 会多出一行：
///
/// * 参考侧把 `faultsAttrs[..].warning` 的那几条打成 `WARN`，而它的 WARN 行不带 code
///   （`scripts/oracle/diagnostics.py` 的 `HEAD_POSITIONED` 只在 `ERROR Code:` 之后取码）。
///   `fixtures/func-expression` 的金标就是 `WARN - … (arkts-no-definite-assignment)`，
///   本文件对这条也一直打 `-`（`visit_property_definition`），所以 `Level::Warning`
///   一律搬成 code `-`。
/// * `Diagnostic::code` 是 `&'static str`，而 linter 的码由 `Rule::code()` 在运行期
///   `formatNumber(cookBookRef)` 算出来；[`LINTER_CODES`] 把同一组字面量写一遍，
///   [`linter_code`] 只是把它查回来。`every_linter_code_has_a_static_literal` 锁住两边一致。
///
/// 一个 finding 打印出来的码：ERROR 带 `10605xxx`，WARN 一个码都不带。
///
/// 两个 warning 规则（`10605134`、`10605148`）现在都标了 unwired，这条映射暂时没有接上来的
/// 产出可测，但口径仍要留着：参考侧的 WARN 行本来就不带码，谁先被接回来都得走这里。
pub(in crate::build::stage::ets_checker) fn linter_finding_code(
    finding: &crate::build::stage::arkts_linter::Diagnostic,
) -> &'static str {
    match finding.level {
        crate::build::stage::arkts_linter::Level::Error => linter_code(&finding.code),
        crate::build::stage::arkts_linter::Level::Warning => "-",
    }
}

/// `view` 里 `build()` 的 UI 体被空掉了，UI 体内的注解不判 —— 与 checker 自己同一个边界。
pub(in crate::build::stage::ets_checker) fn linter_diagnostics(
    file: &str,
    view: &str,
    model: &crate::build::stage::program::FileModel<'_>,
    typed_arm: bool,
) -> Vec<Diagnostic> {
    // 两张逐文件表原样透传给 `arkts_linter`：值没变，只是现在从 `FileModel` 上取。
    //
    // C14 的接线：`--features syntax` 下 **typed 臂**（`typed_arm == true`，只有
    // `checker::entry_typed` 这么传）走 typed linter —— C12 的 syntax 臂 + C13 的
    // semantic 臂 + typed `error_suppression`，同一份 `parser_view` 文本、同一个
    // `findings_to_diagnostics` 转换。`oxc` 参考臂（C14 门禁的比较臂）走 `oxc` 的
    // `lint_with_imports`；CMIG-3（2026-12-06, task-263）起该臂只在 test / `typed-checker`
    // 关的构建里编译，默认生产构建只有 typed 一条路（生产里 `typed_arm` 恒为 true，被忽略）。
    #[cfg(not(feature = "syntax"))]
    let diagnostics = {
        let _ = typed_arm;
        crate::build::stage::arkts_linter::lint_with_imports(
            view,
            crate::build::stage::arkts_linter::ets_source_language(),
            model.bases(),
            model.declarations(),
        )
    };
    #[cfg(feature = "syntax")]
    let diagnostics = {
        // CMIG-3 (2026-12-06, task-263): the `oxc` linter arm is reference-only. It is
        // compiled for tests and the `typed-checker`-off build; the default production build
        // always takes the typed entry (production passes `typed_arm == true`).
        #[cfg(any(test, not(feature = "typed-checker")))]
        {
            if typed_arm {
                crate::build::stage::arkts_linter::lint_with_imports_typed(
                    view,
                    model.bases(),
                    model.declarations(),
                )
            } else {
                crate::build::stage::arkts_linter::lint_with_imports(
                    view,
                    crate::build::stage::arkts_linter::ets_source_language(),
                    model.bases(),
                    model.declarations(),
                )
            }
        }
        #[cfg(not(any(test, not(feature = "typed-checker"))))]
        {
            let _ = typed_arm;
            crate::build::stage::arkts_linter::lint_with_imports_typed(
                view,
                model.bases(),
                model.declarations(),
            )
        }
    };
    diagnostics
        .into_iter()
        .filter(|finding| !UNWIRED_LINTER_CODES.contains(&finding.code.as_str()))
        .map(|finding| Diagnostic {
            severity: finding.level.as_str(),
            code: linter_finding_code(&finding),
            file: file.to_string(),
            line: finding.line,
            column: finding.column,
            message: finding.message.to_string(),
        })
        .collect()
}

/// `process_ui_syntax.js` 末尾那批诊断（9 条码，`10904336` 除外）。
///
/// 判的是 `source` 而不是 `view`：这一批规则看的是页面自己的写法（`wrapBuilder(…)`、
/// `builder:`、`$r(…)`），而 `view` 把 `build()` 的体空掉了，那些调用就看不见了。
/// 判据全在 `process_ui_syntax::diagnostics` 里，这里只做搬运与排序。
pub(in crate::build::stage::ets_checker) fn ui_syntax_diagnostics(
    file: &str,
    source: &str,
) -> Vec<Diagnostic> {
    let builders = crate::build::stage::process_ui_syntax::mask_builder_decorators(source).builders;
    // `card` resolves per file (`projectConfig.cardObj[resourceFileName]`, from the
    // module's `[[module.forms]]`); the two preview switches have no source, so `for_file`
    // leaves them `false`.
    let switches =
        crate::build::stage::process_ui_syntax::diagnostics::ProjectSwitches::for_file(file);
    let mut out: Vec<Diagnostic> =
        crate::build::stage::process_ui_syntax::diagnostics::diagnostics(
            source, &builders, &switches,
        )
        .into_iter()
        .filter(|finding| !UNWIRED_UI_SYNTAX_CODES.contains(&finding.code))
        .map(|finding| {
            // 没有 `pos` 的条目（`10904336` / `10906401`）打印成 `-:-`，与文件级诊断同一个形状。
            let (line, column) = finding
                .position
                .map_or((0, 0), |position| (position.line, position.column));
            Diagnostic {
                severity: finding.severity,
                code: finding.code,
                file: file.to_string(),
                line,
                column,
                message: finding.message,
            }
        })
        .collect();
    out.sort_by(|a, b| (a.line, a.column, a.code).cmp(&(b.line, b.column, b.code)));
    out
}

/// `validate_ui_syntax.js::validateUISyntax(source, path, resourceQuery)` —— 逐文件语法趟。
///
/// 判据全在 `src/build/stage/validate_rules.rs`（8 个纯函数、55 条单测、消息与构建机 shipped
/// 版 15/15 逐字比对过），这个函数只负责**按参考实现的两趟顺序**串起来：
///
/// * 第一趟 `checkComponentDecorator`：参考侧走文件的**语句**，`validateStruct` 的四条码
///   （`10905227` / `10905230` / `10905241` / `10905242`）都在这一趟出来，所以它们排在任何
///   树遍历诊断之前；
/// * 第二趟 `checkUISyntax`：参考侧走语法树，其余码在这一趟。
///
/// 位置语义判据里已经分好（`work/spec/validate_ui_syntax.md` 的三种上报形状：17 条 `addLog`
/// 当场算行列；`10905250` 走 `transformLog.errors.push`；`10905404` 无 `pos`，于是
/// `line`/`column` 都是 0，打印成 `-`）。这里只搬不改。
///
/// 两个输入来自 shipped 表而不是被扫的文件：
///
/// * `Builtins`：`10905227` 读 `INNER_COMPONENT_NAMES`（= 这里 `known_components()` 的键集，
///   `read_component_attributes` 把 `COMPONENT_MAP` 的每个键都建了条目）；`10905360` 读
///   `checkComponentAttrs`（= `style_accepts`，`None` 一律当 `false`：组件不在 `COMPONENT_MAP`
///   里就是不接受这个名字）。
///   这一条走的是**JSON 侧**（`BUILTIN_STYLE_TABLES`：`COMMON_ATTRS` + `GESTURE_ATTRS` /
///   `TRANSITION_COMMON_ATTRS` / `FOREACH_ATTRIBUTE` 三张字面量表 + 逐组件 `attrs` +
///   `has_attrs_key` 门），与 `10505001` 的 `component_accepts`（声明侧）是两张表、两个函数。
///   拆表前的口径是「`component_accepts` 缺三张表，只会少报」——那个方向不成立：改前逐组件
///   判据比参考侧**宽 3487 对、窄 2807 对**，双向都偏（`P2-SPLIT-ANALYSIS.md` §4）。
/// * `imported_component_v1`：参考侧的 `isComponentV1` 还有一条**跨文件**来源
///   （`process_import.js::parseComponentInImportNode`：struct 的装饰器里有
///   `{Component, CustomDialog, Reusable, Entry, Preview}` 之一且它是 import 进来的）。hvolt
///   的 per-file 入口拿不到那份跨文件扫描结果，这里传空集 —— 只剩 `@Component` 那一条本地判据。
///   代价是「只挂 `@Preview` / `@CustomDialog` 的 struct 带 `@Env`」会多报 `10905250`；这是个
///   已知的宽边界（另一侧）。
/// * `is_entry_page`：`10905404` 的门是 `10 < previewCount && "?entry" === resourceQuery`，
///   `?entry` 在 hvolt 里的等价物是「这个 `.ets` 是页面」，用 `file.contains("/pages/")`，
///   与本文件 `10905401` 那条（`checker.lints && file.contains("/pages/")`）同一个口径。
pub(in crate::build::stage::ets_checker) fn validate_ui_syntax_rules(
    file: &str,
    source: &str,
) -> Vec<Diagnostic> {
    use crate::build::stage::validate_rules::{
        concurrent_generator, duplicate_member_decorators, env_in_non_component_struct,
        extend_name_collision, monitor_decorator_arguments, preview_count, struct_decorators,
        type_decorator_in_class, Builtins, EnvStructRouting,
    };
    let components = known_components();
    let accepts =
        |component: &str, attribute: &str| style_accepts(component, attribute).unwrap_or(false);
    let builtins = Builtins {
        components: &components,
        accepts_attribute: &accepts,
    };
    let imported_component_v1: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out: Vec<Diagnostic> = Vec::new();
    // 第一趟：`checkComponentDecorator`（语句趟）——`validateStruct` 的四条码。
    out.extend(struct_decorators(source, file, &builtins));
    // 第二趟：`checkUISyntax`（树遍历趟）。顺序照 `validate_ui_syntax.js` 里调用点的先后，
    // 同一条判据内部按源码顺序产出。
    out.extend(duplicate_member_decorators(source, file));
    out.extend(concurrent_generator(source, file));
    // `10905250` 用默认的路由：`visitAllNode` 把 `@ComponentV2` 的 struct 送去
    // `process_struct_componentV2.parseComponentProperty`，那条路上没有 `checkEnvDecorator`，
    // 所以 `@ComponentV2` 不报 —— 这是 shipped 的行为（`EnvStructRouting::Visitor`）。
    out.extend(env_in_non_component_struct(
        source,
        file,
        &imported_component_v1,
        EnvStructRouting::Visitor,
    ));
    // `10905251`（`validateEnvType` @62397）：判据在 `arkts_linter.rs`，与上面 `10905250` 同属
    // `checkEnvDecorator` 那条链。码是 `10905xxx`，走参考侧 `transformLog.errors`，**不是**
    // `linter_code()` 那张只吃 `10605xxx` 的映射表 —— 码与消息都是判据给的静态字面量，这里只搬
    // 不改。判据要吃 AST，所以给它 `parser_view(source)`（`lint` 拿到的同一份 view）。
    let view = parser_view(source);
    // C14 的接线：`--features syntax` 下这两条 `10905xxx` 判据走 typed 臂
    // （`typed_semantic_arm::ui_syntax_faults` 的 `TypedUiJudge`，C13 已对拍 13 条
    // UI 语料两臂相同）；默认构建仍走 `oxc` 的 `env_type_faults`。
    #[cfg(feature = "typed-checker")]
    let env_faults = crate::build::stage::arkts_linter::env_type_faults_typed(&view);
    #[cfg(not(feature = "typed-checker"))]
    let env_faults = crate::build::stage::arkts_linter::env_type_faults(&view);
    out.extend(
        env_faults
            .into_iter()
            .map(|fault| ui_syntax_fault_diagnostic(file, fault)),
    );
    out.extend(type_decorator_in_class(source, file));
    out.extend(extend_name_collision(source, file, &builtins));
    out.extend(
        monitor_decorator_arguments(source, file)
            .into_iter()
            .filter(|finding| !UNWIRED_VALIDATE_RULES_CODES.contains(&finding.code)),
    );
    // `10905366`（`validateSyncMonitorArgExist` @39222）：同一批 `checkMonitorDecorators` 里的
    // ERROR 臂，与上面 `10905365` / `10905367` 同源；同样直接用判据给的 `10905xxx` 字面量。
    #[cfg(feature = "typed-checker")]
    let sync_faults = crate::build::stage::arkts_linter::sync_monitor_path_faults_typed(&view);
    #[cfg(not(feature = "typed-checker"))]
    let sync_faults = crate::build::stage::arkts_linter::sync_monitor_path_faults(&view);
    out.extend(
        sync_faults
            .into_iter()
            .map(|fault| ui_syntax_fault_diagnostic(file, fault)),
    );
    out.extend(preview_count(source, file, file.contains("/pages/")));
    out
}

/// `arkts_linter::UiSyntaxFault` → console `Diagnostic`：字段一一对应，`code` / `message` 直接
/// 用判据给的静态字面量。
///
/// **不走 `linter_code()`**：那张表是 `10605xxx` 的（`arkts_linter::implemented_rules()` 的行），
/// 表里没有的码会被折成 `-`，即「无码」——而 `10905251` / `10905366` 在参考侧都是带码的
/// `transformLog.errors` 条目。两条在参考侧都是 ERROR 分支。
fn ui_syntax_fault_diagnostic(
    file: &str,
    fault: crate::build::stage::arkts_linter::UiSyntaxFault,
) -> Diagnostic {
    Diagnostic {
        severity: "ERROR",
        code: fault.code,
        file: file.to_string(),
        line: fault.line,
        column: fault.column,
        message: fault.message.to_string(),
    }
}

/// 表里没有的码不是「没实现」而是接线漏了：`every_linter_code_has_a_static_literal` 让这条
/// 分支走不到，`-` 只是兜底。
pub(in crate::build::stage::ets_checker) fn linter_code(code: &str) -> &'static str {
    LINTER_CODES
        .iter()
        .copied()
        .find(|known| *known == code)
        .unwrap_or("-")
}

/// `HVOLT_UI_TRACE` 打开时，把这份视图的结局打一行（哪条路被走了、为什么）。
#[cfg(any(test, not(feature = "typed-checker")))]
pub(in crate::build::stage::ets_checker) fn ui_trace(message: &str) {
    if trace::Switch::UiTrace.on() {
        eprintln!("[ui] {message}");
    }
}

pub(in crate::build::stage::ets_checker) fn trace_rule(tag: &str, message: String) -> String {
    if trace::Switch::RuleTrace.on() {
        eprintln!("[rule] {tag} :: {message}");
    }
    message
}

/// 类名当作可调用对象的那组诊断，走文本通道：写在 `build()` 体里的调用落在 ArkUI 语法上，
/// 解析失败后没有方法体的树，规则的输入只剩源码。
pub(in crate::build::stage::ets_checker) fn class_object_diagnostics(
    file: &str,
    source: &str,
) -> Vec<Diagnostic> {
    let tokens = crate::build::lex::tokenize(source);
    let mut classes: std::collections::BTreeSet<String> = Default::default();
    for pair in tokens.windows(2) {
        if pair[0].kind == crate::build::lex::Kind::Ident
            && pair[0].text == "class"
            && pair[1].kind == crate::build::lex::Kind::Ident
        {
            classes.insert(pair[1].text.to_string());
        }
    }
    if classes.is_empty() {
        return Vec::new();
    }
    let starts = line_starts(source);
    let position = |offset: usize| -> (usize, usize) {
        let idx = match starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        (idx + 1, offset - starts[idx] + 1)
    };
    let mut out: Vec<Diagnostic> = Vec::new();
    for (object_start, dot_start, member_start, call_end) in class_member_calls(source, &classes) {
        let name = source[object_start..]
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("")
            .to_string();
        let member = source[member_start..]
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("")
            .to_string();
        if name.is_empty() || member.is_empty() {
            continue;
        }
        let mut push =
            |offset: usize, severity: &'static str, code: &'static str, message: String| {
                let (line, column) = position(offset);
                out.push(Diagnostic {
                    severity,
                    code,
                    file: file.to_string(),
                    line,
                    column,
                    message,
                });
            };
        push(
            object_start,
            "ERROR",
            "10505001",
            format!(
                "Value of type 'typeof {name}' is not callable. Did you mean to include 'new'?"
            ),
        );
        push(dot_start, "ERROR", "10505001", "'(' expected.".to_string());
        push(
            member_start,
            "ERROR",
            "10505001",
            format!("Cannot find name '{member}'."),
        );
        push(call_end, "ERROR", "10505001", "',' expected.".to_string());
        push(
            object_start,
            "WARN",
            "-",
            "Classes cannot be used as objects (arkts-no-classes-as-obj)".to_string(),
        );
    }
    out
}

/// `@Sendable` 的 typeAlias 右值必须是函数类型：参考侧 `handleTypeAliasDeclaration`
/// （`typescript.js:164119`）在 `hasSendableDecorator(tsTypeAlias)` 且
/// `!isFunctionTypeNode(tsTypeAlias.type)` 时报 `SendableTypeAliasDeclaration`
/// （FaultID 102 → cookBook 175，`typescript.js:162531`），消息是
/// `Only "FunctionType" can declare "Sendable" typeAlias
/// (arkts-sendable-typeAlias-declaration)`，控制台码 10605175，锚在 `tsTypeAlias.type` 起点。
///
/// 要求右值节点**本身**是 FunctionTypeNode：括号括起来的函数类型
/// （ParenthesizedTypeNode）、指向函数 typeAlias 的引用（TypeReferenceNode）都不合格。
/// 回归验证：`probes/probe-sendable-typealias-tuple`（3:20）、
/// `probes/probe-rule-typealias-num`（3:19）、`probes/probe-sendable-typealias`（函数类型，零
/// 诊断）。
pub(in crate::build::stage::ets_checker) fn sendable_type_alias_diagnostics(
    file: &str,
    source: &str,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let lines: Vec<&str> = source.lines().collect();
    let mut offset = 0usize;
    for (index, line) in lines.iter().enumerate() {
        let this_line = offset;
        offset += line.len() + 1;
        if line.trim() != "@Sendable" {
            continue;
        }
        let Some(next) = lines.get(index + 1) else {
            continue;
        };
        let declaration = strip_declaration_modifiers(next);
        let Some(rest) = declaration.strip_prefix("type ") else {
            continue;
        };
        let Some(eq) = rest.find('=') else {
            continue;
        };
        let after_eq = &rest[eq + 1..];
        let rhs = after_eq.trim_start();
        if rhs.is_empty() || is_function_type_node(rhs) {
            continue;
        }
        let rhs_at =
            (rhs.as_ptr() as usize) - (next.as_ptr() as usize) + this_line + line.len() + 1;
        let (line_no, column) = position_of(source, rhs_at);
        out.push(Diagnostic {
            severity: "ERROR",
            code: "10605175",
            file: file.to_string(),
            line: line_no,
            column,
            message: "Only \"FunctionType\" can declare \"Sendable\" typeAlias (arkts-sendable-typeAlias-declaration)"
                .to_string(),
        });
    }
    out
}
