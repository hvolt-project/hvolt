use super::*;
use std::fs;
use std::path::{Path, PathBuf};

/// 六条规则各点名的 fixture。`#36` 覆盖两个（`function` 与 `typeAlias` 两条消息）。
/// `#32` 的文本底座早已退役（stage-retire 批），不在表里。
const TREE_PARITY: [&str; 6] = [
    "arkts-entry-on-function",
    "arkts-sendable-function-decorator",
    "arkts-sendable-typealias-decorator",
    "arkts-sendable-function-assignment",
    "arkts-sendable-function-capture",
    "arkts-sendable-function-property",
];

/// 走 early 分支的 6 个 fixture：判据 3 点名的就是它们。`ui-build-with-return` 不在里面
/// —— 掩码修好之后它走主路径（`checker/class_rules.rs` 发 10905210）。
const SIX_HARD_BLOCKED: [&str; 6] = [
    "arkts-entry-on-function",
    "arkts-sendable-function-decorator",
    "arkts-sendable-typealias-decorator",
    "arkts-sendable-function-assignment",
    "arkts-sendable-function-capture",
    "arkts-sendable-function-property",
];

fn fixture_source(name: &str) -> String {
    let path = format!("fixtures/{name}/project/src/pages/Index.ets");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// 一只 fixture 的源码与树的六组读数。
///
/// X4 全量版（2026-12-06）删掉了文本底座，这只门禁的第二个底座不再存在，读数只剩树这一份。
fn tree_bases(name: &str) -> (String, EarlyRules) {
    let source = fixture_source(name);
    let typed = typed_base::early_rules_from_tree(&source).expect("typed tree");
    (source, typed)
}

/// 一条读数的打印形状：`text_diags` 用同一个 `position_of` 把字节锚点换成行列，所以
/// 「锚点相同」可以直接用 `(line, column, code)` 比，不用比字节偏移。
fn printed(source: &str, findings: &[TextFinding]) -> Vec<(usize, usize, &'static str)> {
    let mut rows: Vec<(usize, usize, &'static str)> = findings
        .iter()
        .map(|(at, _, code, _)| {
            let (line, column) = match at {
                Some(at) => position_of(source, *at),
                None => (0, 0),
            };
            (line, column, *code)
        })
        .collect();
    // `early_diagnostics` 末尾按 `(line, column, code)` 排一次，所以这里也排 —— 比的是
    // 打印出来的顺序，不是每条规则内部的插入顺序。
    rows.sort();
    rows
}

/// 一条规则的树读数与 golden 的 `(line, column, code)` 逐条相等。
///
/// 旧门禁比的是「树 vs 文本」两只底座；文本底座退役后，对拍对象改为参考侧 golden ——
/// 判据仍是同一份，只是等式的一边换成参考输出（`FRONTEND-OXC-SURVEY.md:44`：
/// 「在 oxc 测试底座删除时改写为单底座 golden 门禁」）。
fn assert_tree_matches_golden(
    fixture: &str,
    rule: &str,
    golden: &[(usize, usize, &'static str)],
    typed: &[TextFinding],
) {
    let source = fixture_source(fixture);
    assert_eq!(
        printed(&source, typed),
        golden.to_vec(),
        "{fixture} / {rule}: 树判据与 golden 不同"
    );
}

/// #32 `build(): number`（非 `void`）→ `10905210` @ 5:20。
///
/// 文本底座那一份已于 2026-12-01 退役（stage-retire 批），所以这条一直是「树 ⟷ 参考侧」。
#[test]
fn the_ui_build_with_return_tree_rule_matches_the_golden() {
    let (source, typed) = tree_bases("ui-build-with-return");
    assert_eq!(
        printed(&source, &typed.ui_build_with_return),
        vec![(5, 20, "10905210")],
        "ui-build-with-return / ui_build_with_return: 树判据与 golden 不同"
    );
}

/// #33 `entry_on_non_struct_text`（文本实现已退役）：`@Entry` 挂 `function` →
/// `10505001` @ 16:1 + `10905337` @ 16:2。
#[test]
fn the_entry_on_non_struct_tree_rule_matches_the_golden() {
    let (_, typed) = tree_bases("arkts-entry-on-function");
    assert_tree_matches_golden(
        "arkts-entry-on-function",
        "entry_on_non_struct",
        &[(16, 1, "10505001"), (16, 2, "10905337")],
        &typed.entry_on_non_struct,
    );
}

/// #36 `sendable_only_decorator_text`（文本实现已退役）：`@markIt` + `@Sendable` 挂 `function`
/// → 10605173 / 10505001 / 10905117 三条，全部锚在 5:1；`typeAlias` 上是 10605174 + 10505001。
#[test]
fn the_sendable_only_decorator_tree_rule_matches_the_golden() {
    for (fixture, code) in [
        ("arkts-sendable-function-decorator", "10605173"),
        ("arkts-sendable-typealias-decorator", "10605174"),
    ] {
        let (_, typed) = tree_bases(fixture);
        let golden: &[(usize, usize, &'static str)] = if code == "10605173" {
            &[(5, 1, "10505001"), (5, 1, "10605173"), (5, 1, "10905117")]
        } else {
            &[(5, 1, "10505001"), (5, 1, "10605174")]
        };
        assert_tree_matches_golden(
            fixture,
            "sendable_only_decorator",
            golden,
            &typed.sendable_only_decorator,
        );
    }
}

/// #40 `sendable_function_assignment_text`（文本实现已退役）：`const used: SharedFn = (…) => …`
/// → 10605176 @ 5:7（绑定名）。
#[test]
fn the_sendable_function_assignment_tree_rule_matches_the_golden() {
    let (_, typed) = tree_bases("arkts-sendable-function-assignment");
    assert_tree_matches_golden(
        "arkts-sendable-function-assignment",
        "sendable_function_assignment",
        &[(5, 7, "10605176")],
        &typed.sendable_function_assignment,
    );
}

/// #41 `sendable_function_capture_text`（文本实现已退役）：`return outside;` → 10605172
/// @ 6:10（用点）。
#[test]
fn the_sendable_function_capture_tree_rule_matches_the_golden() {
    let (_, typed) = tree_bases("arkts-sendable-function-capture");
    assert_tree_matches_golden(
        "arkts-sendable-function-capture",
        "sendable_function_capture",
        &[(6, 10, "10605172")],
        &typed.sendable_function_capture,
    );
}

/// #42 `sendable_function_property_text`（文本实现已退役）：`shared.extra = 2;` → 10605178
/// @ 7:1（语句起点）。
#[test]
fn the_sendable_function_property_tree_rule_matches_the_golden() {
    let (_, typed) = tree_bases("arkts-sendable-function-property");
    assert_tree_matches_golden(
        "arkts-sendable-function-property",
        "sendable_function_property",
        &[(7, 1, "10605178")],
        &typed.sendable_function_property,
    );
}

/// 判据 3 的机械证据：这 6 个 fixture 由树回答六条规则（`early_rules` 的分支判定是
/// `"typed_tree"`），不存在文本扫描这条退路。
///
/// CMIG-2 (2026-12-06, task-261): the typed base is the **production** base now (`typed-checker`
/// joined the default feature set in CMIG-1), so this test is the assertion about which base
/// production takes and no longer needs a feature gate of its own. The module itself is
/// `#[cfg(all(test, feature = "syntax"))]`, so the build without the typed front end does not
/// compile it at all; the rest of the module judges the tree rules themselves.
#[test]
fn the_six_hard_blocked_fixtures_take_the_typed_base() {
    for name in SIX_HARD_BLOCKED {
        let source = fixture_source(name);
        let (_, base) = early_rules(&source);
        // `--nocapture` 下这就是「分支判定」的原始日志：`early_diagnostics` 在
        // `HVLT_TYPE_CHECK_DEBUG=1` 时打的是同一行。
        println!("[typecheck] ets/pages/Index.ets ({name}): early_rules={base}");
        assert_eq!(base, "typed_tree", "{name}: 六条规则不再由树回答");
    }
}

/// 判据 3 的端到端证据：走**真的入口**
/// （`check_a_snippet` → `check_with_declarations_tree` → typed 入口判 `loader_syntax_unparsable`
/// → `early_diagnostics`），这 6 个 fixture 打出来的行与 `golden/diagnostics.txt` 逐字节
/// 相同（FAQ 那行 `WARN - -:-:-` 是 `fail_on_types` 打的，不在 checker 的返回里，排除）。
#[test]
fn the_early_path_prints_the_golden_lines_for_the_six_fixtures() {
    for name in SIX_HARD_BLOCKED {
        let source = fixture_source(name);
        let golden = fs::read_to_string(format!("fixtures/{name}/golden/diagnostics.txt"))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let expected: Vec<&str> = golden
            .lines()
            .filter(|line| !line.starts_with("WARN - "))
            .collect();
        let printed: Vec<String> = check_a_snippet("ets/pages/Index.ets", &source)
            .into_iter()
            .map(|diagnostic| diagnostic.line())
            .collect();
        assert_eq!(printed, expected, "{name}: 打印行与 golden 不同");
    }
}

/// 一行 golden 的 `(line, column, code)`；`WARN - -:-:-` 行返回 `None`。
fn golden_row(line: &str) -> Option<(usize, usize, String)> {
    let mut parts = line.split_whitespace();
    let _severity = parts.next()?;
    let code = parts.next()?.to_string();
    let position = parts.next()?;
    let mut at = position.rsplitn(3, ':');
    let column: usize = at.next()?.parse().ok()?;
    let line_no: usize = at.next()?.parse().ok()?;
    Some((line_no, column, code))
}

/// 六条规则的读数**并起来**与 6 个 hard-blocked fixture 的 golden 的 early 行逐条相等。
///
/// 逐规则测试钉住每条规则；这一条钉住「诊断顺序 = 规则调用顺序」在并集上的形状：把六组
/// 读数按 `early_diagnostics` 的顺序并起来、换算成同一个 `(line, column, code)` 口径、排序，
/// 与 golden 行（`WARN -` 除外）逐条比。这是旧「两底座整语料对拍」在文本底座退役后落成
/// 「树 vs golden」的那一半。
#[test]
fn the_six_fixtures_early_rows_union_matches_the_golden() {
    for name in TREE_PARITY {
        let (source, typed) = tree_bases(name);
        let golden = fs::read_to_string(format!("fixtures/{name}/golden/diagnostics.txt"))
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let mut expected: Vec<(usize, usize, String)> =
            golden.lines().filter_map(golden_row).collect();
        expected.sort();
        let mut findings: Vec<TextFinding> = Vec::new();
        findings.extend(typed.sendable_only_decorator);
        findings.extend(typed.sendable_function_assignment);
        findings.extend(typed.sendable_function_capture);
        findings.extend(typed.sendable_function_property);
        findings.extend(typed.ui_build_with_return);
        findings.extend(typed.entry_on_non_struct);
        let mut actual: Vec<(usize, usize, String)> = findings
            .iter()
            .map(|(at, _, code, _)| {
                let (line, column) = match at {
                    Some(at) => position_of(&source, *at),
                    None => (0, 0),
                };
                (line, column, code.to_string())
            })
            .collect();
        actual.sort();
        assert_eq!(
            actual, expected,
            "{name}: 六条规则的 early 行并集与 golden 不同"
        );
    }
}

fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            // 符号链接不跟：`fixtures/**` 有 316 个（链接到 `project/`、`golden/` 的视图
            // 目录），跟进去会把同一份源码数两遍。`read_dir` 的 `file_type()` 不跟随符号
            // 链接，所以这一句就是「只数真实文件」。
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".ets"))
            {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    paths
}

/// 整份 `.ets` 语料：树都必须答得出这五条规则（0 个 fallback）。
///
/// X4 全量版删掉文本底座后，「两只底座逐条相等」没有第二个底座可比了；这条门禁保留
/// 单底座那一半的保证 —— 那五条规则在语料上**处处有判据**。旧读数是
/// `1759 file(s), 0 rule(s) diverging, 0 without a tree`（符号链接目录不跟，否则同一份
/// 源码会被数两遍）。
#[test]
fn every_corpus_source_answers_the_five_rules_from_the_tree() {
    let mut files = 0usize;
    let mut fallbacks = 0usize;
    for path in corpus() {
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        files += 1;
        if typed_base::early_rules_from_tree(&source).is_none() {
            fallbacks += 1;
        }
    }
    println!("typed-base gate: {files} file(s), {fallbacks} without a tree");
    assert_eq!(
        fallbacks, 0,
        "有 {fallbacks} 个 `.ets` 拿不到树，那五条规则在这些文件上没有判据 —— 那是「这条 \
         fixture 不再有树」的信号，应当先判定再改这个数"
    );
    assert!(files > 1500, "语料只有 {files} 个 `.ets`，扫描没走到");
}
