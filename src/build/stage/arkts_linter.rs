//! `arkts_linter`: ArkTS 1.1's rule table, and the rules a single-file AST walk can decide.
//!
//! **The reference runs ArkTS 1.1, and that is measured, not assumed.**
//!
//! `lib/ets_checker.js:4`'s `getArkTSVersion()` returns `ArkTS_1_0` only when
//! `projectConfig.arkTSVersion` is the literal `"1.0"` — or, in partial-update mode, when the
//! metadata item `"ArkTSVersion"` is (`main.js:1190`; its default is `undefined`, `main.js:1264`).
//! Every other path falls through to `return ArkTS_1_1`, and `lib/do_arkTS_linter.js:1` then
//! dispatches to `ts.ArkTSLinter_1_1.runArkTSLinter` (`typescript.js:159756`, i.e.
//! `runArkTSLinter2`). No fixture sets the key.
//!
//! The dispatcher is not the proof, though — the goldens are, in two independent ways:
//!
//! * **1.1-only codes.** `fixtures/*/golden/diagnostics.txt` contains 17 codes only 1.1 can
//!   spell (`10605152` … `10605180`, 22 lines). 1.0's `faultsAttrs` tops out at `cookBookRef`
//!   151, so `formatNumber()` cannot produce any of them.
//! * **1.1-only levels.** Six `WARN` lines exist that 1.0 cannot produce either:
//!   `'Function.bind' is not supported (arkts-no-func-bind)` ×3 — that wording only exists in
//!   `cookBookTag2`, 1.0 words ref 140 as apply+bind+call — plus
//!   `Classes cannot be used as objects (arkts-no-classes-as-obj)` ×2 and
//!   `"globalThis" is not supported (arkts-no-globalthis)` ×1, where refs 149 and 137 are
//!   **errors** in 1.0's `faultsAttrs` and only 1.1's `severity: 1` demotes them. `WARN` lines
//!   carry no code, which is why counting codes alone never saw them.
//!
//! In the other direction the goldens contain **zero** 1.0-only codes
//! (`10605037/049/119/120/148`): the five rules 1.1 dropped never fire anywhere in the
//! 557-fixture corpus. That is also why a green gate could never have told us which version the
//! reference runs — it had nothing to disagree about.
//!
//! The tables all live in `typescript.js` under `src/linter/ArkTSLinter_1_1/`:
//!
//! * `cookBookTag2[ref]` — the diagnostic's `messageText`, verbatim, ending in `(arkts-xxx)`
//!   (`typescript.js:159785-159976`, refs 1..184);
//! * `faultsAttrs2[faultId]` — `cookBookRef`, `migratable`, `severity`
//!   (`typescript.js:162425-162538`);
//! * `FaultID2` — the fault names (`typescript.js:162301-162417`);
//! * `LinterConfig2.incrementOnlyTokens` — the faults a node kind alone decides
//!   (`typescript.js:162857-162880`), plus the `TypeScriptLinter2` handlers for the rest
//!   (`typescript.js:162882-164949`) and `InteropTypescriptLinter` (`164949-165337`).
//!
//! `fault_id` is 1.1's numbering: the 113 rows cover `0..=112` exactly, once each. It is
//! **internal only** (node counters, `nodeDesc` lookup) and is not comparable across versions —
//! 70 of the 77 shared fault names moved, and 1.1's id `49` is `EnumMemberNonConstInit`, not
//! 1.0's `LambdaWithTypeParameters`. The key that reaches the console is `cookBookRef`, which is
//! what [`Rule::code`] derives.
//!
//! The code itself is computed, never written down: `lib/do_arkTS_linter.js:1`'s `formatNumber()`
//! returns `LINTER_SUBSYSTEM_CODE + ERROR_TYPE_CODE + pad3(cookBookRef)` with `"106"` / `"05"`
//! from `lib/hvigor_error_code/hvigor_error_info.js:1`, and a ref above `STRICT_MODE_MIN_CODE =
//! 1000` collapses to `LINTER_EXTENSION_CODE = "999"`. [`Rule::code`] therefore derives
//! `10605008` from ref `8` instead of repeating the literal in 113 places.
//!
//! Every row carries a [`Criterion`], and the tag is a **switch, not a note**:
//!
//! * [`Criterion::Kind`] — the node kind alone decides it, exactly as
//!   `LinterConfig2.incrementOnlyTokens` says. Implemented.
//! * [`Criterion::Syntax`] — a handler whose whole guard is syntax (a modifier, a binding
//!   pattern, a comment body). Implemented: `implemented()` returns true for it, so it **must**
//!   produce something, and `tests::every_implemented_row_fires_somewhere` holds it to that.
//!   The string keeps the 1.0 guard line, prefixed `1.0 `, and ends with the 1.1 handler that
//!   produces the same fault (`1.1 产出点：…`).
//! * [`Criterion::Semantic`] — the handler asks the type checker or the symbol table
//!   (`getTypeAtLocation`, `getContextualType`, `trueSymbolAtLocation`, signature resolution).
//!   Not implemented, and the string names the missing primitive so the gap is a list rather
//!   than a hope.
//! * [`Criterion::Unproduced`] — `faultsAttrs2` carries the fault but no `incrementCounters`
//!   call site exists in this SDK (`10605145`, spec §4.2). Implementing it would be invention.
//!
//! 34 of the 113 rows are 1.1's own additions (refs 152–184, 181 unused; refs 154 and 163 each
//! carry an `ERROR`/`WARN` pair). Only one of them is decidable from a single file's AST —
//! ref 162 `SharedNoSideEffectImport`, `"use shared"` plus a bare `import "x";` (implemented
//! here). The other 33 are `Semantic`: refs 152/155/158/163/180 are already produced by
//! `ets_checker.rs`'s checker channel (the `note` on each row says so, and re-wiring them here
//! would put two anchor algorithms on one code), while 164/165/166/167/168/169/170/182 need
//! module resolution or `compilerOptions`, which [`lint`] never sees.
//!
//! Three refs — `10605118`, `10605127`, `10605147` — have no fault at all: only a `cookBookTag`
//! string survives (spec §4.1). They live in [`NO_FAULT_RULES`] so the table covers the whole
//! 1..184 ref range instead of quietly skipping three numbers.

mod rules_table;
pub(crate) use rules_table::*;

/// `LINTER_SUBSYSTEM_CODE` (`lib/hvigor_error_code/hvigor_error_info.js:1`).
pub(crate) const LINTER_SUBSYSTEM_CODE: &str = "106";
/// `ERROR_TYPE_CODE` (`lib/hvigor_error_code/hvigor_error_info.js:1`).
pub(crate) const ERROR_TYPE_CODE: &str = "05";
/// `LINTER_EXTENSION_CODE` (`lib/hvigor_error_code/hvigor_error_info.js:1`).
pub(crate) const LINTER_EXTENSION_CODE: &str = "999";
/// `STRICT_MODE_MIN_CODE` (`lib/do_arkTS_linter.js:1`): above it `formatNumber` uses 999.
pub(crate) const STRICT_MODE_MIN_CODE: u32 = 1000;

/// `SUBSYSTEM_CODE` of the TSC namespace (`typescript.js:42320`), the sibling of `"106"`.
// Provenance: only the gate test spells `10505001` out of these two halves.
#[allow(dead_code)]
pub(crate) const TSC_SUBSYSTEM_CODE: &str = "105";
/// `EXTENSION_CODE` of the TSC namespace (`typescript.js:42322`). `10505001` — the code hvolt
/// already prints next to `Type 'string' is not assignable to type 'number'.` — is
/// `TSC_SUBSYSTEM_CODE + ERROR_TYPE_CODE + TSC_EXTENSION_CODE`: the fallback `getErrorCode()`
/// returns for every TSC diagnostic that is not one of the two entries in `newTscCodeMap`
/// (`typescript.js:42334-42348`). It is **not** an ArkTS fault, so no appendix row owns it.
#[allow(dead_code)] // same provenance pair as `TSC_SUBSYSTEM_CODE`.
pub(crate) const TSC_EXTENSION_CODE: &str = "001";

/// The reference's diagnostic severity (`faultsAttrs[faultId].warning ? WARNING : ERROR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Error,
    Warning,
}

impl Level {
    /// The severity word the reference prints in front of the code.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warning => "WARN",
        }
    }
}

/// How the reference produces a fault, and whether this module reproduces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Criterion {
    /// `LinterConfig.incrementOnlyTokens`: the node kind alone decides the fault.
    Kind,
    /// A handler whose entire guard is syntax; the string names it and its `typescript.js` line.
    Syntax(&'static str),
    /// A handler that needs the type checker or the symbol table; not implemented here.
    Semantic(&'static str),
    /// Declared in `faultsAttrs2`, produced nowhere in this SDK (spec §4.2).
    Unproduced(&'static str),
}

impl Criterion {
    /// Whether [`lint`] can emit this fault.
    #[allow(dead_code)] // reached only from `Rule::implemented`, whose only reader is the gate test.
    pub(crate) fn implemented(self) -> bool {
        matches!(self, Criterion::Kind | Criterion::Syntax(_))
    }
}

/// One row of the appendix: ref + fault + level + message + how it is produced.
///
/// The `fault` / `tag_line` / `attrs_line` / `criterion` / `note` fields and the readers that
/// index them (`implemented_rules`, `semantic_rules`, `rule_for_code`, `Rule::implemented`) are
/// the table's provenance: the gate tests read them, the pipeline does not. They stay declared
/// because the table is audited against `typescript.js` through them.
#[allow(dead_code)]
pub(crate) struct Rule {
    /// The `FaultID2` value (`typescript.js:162301-162417`). Internal only — see the header.
    pub(crate) fault_id: u8,
    /// `FaultID2[fault_id]`, the enum member's name.
    pub(crate) fault: &'static str,
    /// `faultsAttrs2[fault_id].cookBookRef` as a number; the code is derived from it.
    pub(crate) cook_book_ref: u16,
    /// `faultsAttrs2[fault_id].severity`: seven rows are warnings (refs 134, 137, 140, 149,
    /// 151, plus the `WARN` half of refs 154 and 163), the rest errors.
    pub(crate) level: Level,
    /// The `(arkts-xxx)` tail of the message, i.e. the cookbook rule's own name.
    pub(crate) rule_name: &'static str,
    /// `cookBookTag2[cook_book_ref]` verbatim, tail included.
    pub(crate) message: &'static str,
    /// The `cookBookTag2[...] = ...` line in `typescript.js`.
    pub(crate) tag_line: u32,
    /// The `faultsAttrs2[fault_id] = ...` line in `typescript.js`.
    pub(crate) attrs_line: u32,
    /// How the fault is produced.
    pub(crate) criterion: Criterion,
    /// A second, unimplemented production site for the same fault, where one exists.
    pub(crate) note: &'static str,
}

#[allow(dead_code)] // the provenance readers are test-only; `code` and `semantic_lite` are not.
impl Rule {
    /// `formatNumber(cookBookRef)`: `"106" + "05" + pad3(ref)`, or `10605999` above 1000.
    pub(crate) fn code(&self) -> String {
        code_of(self.cook_book_ref)
    }

    /// Whether [`SemanticLite`] judges this row.
    ///
    /// The row is named by `(cook_book_ref, fault_id)` and neither is invented here: the ref is
    /// what [`Rule::code`] prints and the 552 goldens pin it, the fault id names the row inside the
    /// table. The list lives **outside** [`RULES`] on purpose — the table's own description (its
    /// `criterion` strings, its order, its fault numbering) belongs to the ArkTS 1.1 alignment, and
    /// a second editor rewriting rows there would collide with it. A stale list fails loudly: the
    /// count test compares it against the rows in both directions, so a renumbered `fault_id` turns
    /// into a red test instead of a silently dead pass.
    pub(crate) fn semantic_lite(&self) -> bool {
        SEMANTIC_LITE_RULES
            .iter()
            .any(|rule| rule.cook_book_ref == self.cook_book_ref && rule.fault_id == self.fault_id)
    }

    /// Whether [`lint`] can emit this fault: a syntax row, or one the semantic-lite pass judges.
    pub(crate) fn implemented(&self) -> bool {
        self.criterion.implemented() || self.semantic_lite()
    }
}

/// `formatNumber(r)` (`lib/do_arkTS_linter.js:1`).
pub(crate) fn code_of(cook_book_ref: u16) -> String {
    let digits = u32::from(cook_book_ref);
    let body = if digits > STRICT_MODE_MIN_CODE {
        LINTER_EXTENSION_CODE.to_string()
    } else {
        format!("{digits:03}")
    };
    format!("{LINTER_SUBSYSTEM_CODE}{ERROR_TYPE_CODE}{body}")
}

/// The three refs that survive only as `cookBookTag` text (spec §4.1).
#[allow(dead_code)] // the three-ref coverage record; the table-integrity test reads it.
pub(crate) const NO_FAULT_RULES: [NoFaultRule; 3] = [
    NoFaultRule {
        cook_book_ref: 118,
        rule_name: "arkts-no-special-imports",
        message: r##"Special import type declarations are not supported (arkts-no-special-imports)"##,
        tag_line: 155975,
        reason: r##"1.0 与 1.1 的 faultsAttrs 都没有 ref 118，全文件只剩 cookBookTag 文案（155975 / 159908）"##,
    },
    NoFaultRule {
        cook_book_ref: 127,
        rule_name: "arkts-no-special-exports",
        message: r##"Special "export type" declarations are not supported (arkts-no-special-exports)"##,
        tag_line: 155984,
        reason: r##"1.0 与 1.1 的 faultsAttrs 都没有 ref 127，全文件只剩 cookBookTag 文案（155984 / 159917）"##,
    },
    NoFaultRule {
        cook_book_ref: 147,
        rule_name: "arkts-no-ts-deps",
        message: r##"No dependencies on TypeScript code are currently allowed (arkts-no-ts-deps)"##,
        tag_line: 156004,
        reason: r##"1.0 与 1.1 的 faultsAttrs 都没有 ref 147，全文件只剩 cookBookTag 文案（156004 / 159937）"##,
    },
];

/// One row [`SemanticLite`] judges: the ref the console prints and the row's key in [`RULES`].
///
/// Two named fields rather than a `(u16, u8)` pair: a tuple cannot say which half is the rule code
/// and which is the internal fault id, and swapping them would still compile. It is the same
/// standard the module already uses for its code arithmetic ([`LINTER_SUBSYSTEM_CODE`],
/// [`ERROR_TYPE_CODE`], [`STRICT_MODE_MIN_CODE`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SemanticLiteRule {
    /// `faultsAttrs2[fault_id].cookBookRef`; the printed code is `formatNumber(cook_book_ref)`.
    pub(crate) cook_book_ref: u16,
    /// `FaultID2` value, the row's key inside [`RULES`]; it disambiguates the one code two rows
    /// share (`10605001`).
    pub(crate) fault_id: u8,
}

/// The rows [`SemanticLite`] judges, sorted by ref.
///
/// A list rather than a count, so `tests::criterion_split_is_counted` can compare it against the
/// table in both directions: a row missing from here, or an entry with no row, is a red test
/// instead of a number nobody re-reads.
pub(crate) const SEMANTIC_LITE_RULES: [SemanticLiteRule; 29] = [
    SemanticLiteRule {
        cook_book_ref: 1,
        fault_id: 4,
    },
    // P4: the same code's second row — an object literal's numeric key is legal exactly when its
    // contextual type says so.
    SemanticLiteRule {
        cook_book_ref: 1,
        fault_id: 5,
    },
    SemanticLiteRule {
        cook_book_ref: 4,
        fault_id: 31,
    },
    SemanticLiteRule {
        cook_book_ref: 29,
        fault_id: 47,
    },
    SemanticLiteRule {
        cook_book_ref: 51,
        fault_id: 50,
    },
    SemanticLiteRule {
        cook_book_ref: 52,
        fault_id: 51,
    },
    // P3: an operand's literal type, and an initializer's constant value.
    SemanticLiteRule {
        cook_book_ref: 55,
        fault_id: 32,
    },
    SemanticLiteRule {
        cook_book_ref: 65,
        fault_id: 60,
    },
    // P5: the inheritance chain. Whether a thrown value derives from the stdlib `Error`.
    SemanticLiteRule {
        cook_book_ref: 87,
        fault_id: 15,
    },
    // P4: whether the callee's own declaration writes a return type.
    SemanticLiteRule {
        cook_book_ref: 90,
        fault_id: 24,
    },
    SemanticLiteRule {
        cook_book_ref: 99,
        fault_id: 74,
    },
    SemanticLiteRule {
        cook_book_ref: 102,
        fault_id: 54,
    },
    SemanticLiteRule {
        cook_book_ref: 103,
        fault_id: 10,
    },
    SemanticLiteRule {
        cook_book_ref: 104,
        fault_id: 12,
    },
    SemanticLiteRule {
        cook_book_ref: 111,
        fault_id: 49,
    },
    SemanticLiteRule {
        cook_book_ref: 113,
        fault_id: 11,
    },
    SemanticLiteRule {
        cook_book_ref: 114,
        fault_id: 42,
    },
    // B1 (`work/spec/rescan_semantic.md` §B1): the built-in module object `globalThis` (ref 137),
    // the member-symbol flags `Method|Assignment` (ref 139) and the fully-qualified name
    // `Function.bind` (ref 140). The three primitives live in `semantic_types`, and each judge
    // reads one of them and stays silent unless the reading is positive — see their doc comments
    // and `semantic_types::BuiltinSymbol` / `MemberFlags` / `member_fully_qualified_name`.
    SemanticLiteRule {
        cook_book_ref: 137,
        fault_id: 67,
    },
    SemanticLiteRule {
        cook_book_ref: 138,
        fault_id: 68,
    },
    SemanticLiteRule {
        cook_book_ref: 139,
        fault_id: 69,
    },
    SemanticLiteRule {
        cook_book_ref: 140,
        fault_id: 71,
    },
    SemanticLiteRule {
        cook_book_ref: 144,
        fault_id: 75,
    },
    // B3: the class value that is legal because the call it is an argument of is dynamic. The two
    // questions are `isAnyType(callee)` / `hasLibraryType(callee)` (`typescript.js:164208`), read
    // by `semantic_types::SemanticTypes::is_any_type` / `has_library_type`.
    SemanticLiteRule {
        cook_book_ref: 149,
        fault_id: 43,
    },
    SemanticLiteRule {
        cook_book_ref: 151,
        fault_id: 79,
    },
    // B2: `isSendableType` / `isSendableTypeNode` 的三个用户。ref 156 是 `@Sendable` 类的类型
    // 参数**默认值**与 `new C<…>` 的**类型实参**；ref 161 是 `as` 断言的**目标**是 sendable
    // 类/接口而断言的值不是。
    SemanticLiteRule {
        cook_book_ref: 156,
        fault_id: 83,
    },
    SemanticLiteRule {
        cook_book_ref: 161,
        fault_id: 88,
    },
    // §5 A 档的两条，语料里 0 份正例（验收靠全量不新增诊断 + 单测）。ref 177 是同一批同名
    // `function` 声明里 `@Sendable` 不一致 —— 实测 oxc 对「函数声明上的装饰器」是**致命**解析
    // 错误（文件余下部分没有 AST），所以这条读源码文本，见 `sendable_function_overloads`；
    // ref 183 是 `new taskpool.<API>(…)` 的实参没有 `@Concurrent`，走符号层 + 装饰器文本。
    SemanticLiteRule {
        cook_book_ref: 177,
        fault_id: 104,
    },
    // B2 的第三条：`hasSendableTypeAlias` 要「带 `@Sendable` 的 typeAlias」，而它在 oxc 下同样是
    // **致命**解析错误，所以那条也读源码文本，见 `sendable_function_as_expr`。
    SemanticLiteRule {
        cook_book_ref: 179,
        fault_id: 106,
    },
    SemanticLiteRule {
        cook_book_ref: 183,
        fault_id: 111,
    },
];

/// One diagnostic, as the reference prints it: `<severity> <code> <line>:<col> <message>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    pub(crate) code: String,
    pub(crate) level: Level,
    pub(crate) rule_name: &'static str,
    pub(crate) message: &'static str,
    pub(crate) line: usize,
    pub(crate) column: usize,
}

/// A fault at a position, before the table turns it into a [`Diagnostic`].
struct Finding {
    fault_id: u8,
    start: u32,
}

/// Which source view a lint run reads — hvolt's own enum, not `oxc`'s source type.
///
/// C12 replaced the `oxc_span::SourceType` parameter of the public API
/// ([`ets_source_language`], [`lint_with`], [`lint_with_imports`]) with this enum.
/// The only choice a caller ever made was "the `.ets` view", "the `tsx` view" or "a
/// `cjs`/CommonJS script"; `oxc`'s type additionally carried module kind and
/// dialect bits no caller set. [`SourceLanguage::oxc`] is where the two
/// vocabularies meet, and it is private: no path through this module hands an
/// `oxc` type to a caller.
#[allow(dead_code)] // `Tsx` / `Script` are constructed by the tests only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceLanguage {
    /// The `.ets` view the rest of the tree parses with (`ets_checker.rs:1417`).
    Ets,
    /// `tsx`: the TypeScript view that also accepts JSX (`let e = <div />`).
    Tsx,
    /// A TypeScript *script*: `with` and other sloppy-mode syntax only parse there.
    Script,
}

impl SourceLanguage {}

/// [`lint_with_imports`] on the typed arm — the production linter entry under `--features syntax`
/// (C14's rewire; the default build keeps `lint_with_imports`' `oxc` parse).
///
/// The three passes are `lint_findings`' three, in the same order: C12's syntax rows, C13's
/// semantic-lite rows, then `error_suppression`. Both arms end in the same
/// [`findings_to_diagnostics`], so a finding cannot carry a table lookup of its own.
#[cfg(feature = "syntax")]
pub(crate) fn lint_with_imports_typed(
    source: &str,
    imported_bases: &std::collections::HashMap<String, Vec<String>>,
    index: &DeclarationIndex,
) -> Vec<Diagnostic> {
    findings_to_diagnostics(source, lint_findings_typed(source, imported_bases, index))
}

#[cfg(feature = "syntax")]
fn lint_findings_typed(
    source: &str,
    imported_bases: &std::collections::HashMap<String, Vec<String>>,
    index: &DeclarationIndex,
) -> Vec<Finding> {
    let Ok(tree) = crate::syntax::ast::SyntaxTree::parse(source) else {
        // Unreachable from the production entry: it is called only for a view
        // `entry_typed::typed_tree` already parsed. An unavailable tree is never
        // "no violations" — the entry answers those files with
        // `text_only_diagnostics` before reaching here. D-1 (CMIG-2, task-261): the two
        // refusals below used to be silent, so this line and the one in `Err` name them.
        eprintln!(
            "LINT-SYNTAX-REFUSED the typed syntax arm had no tree for a {} byte text",
            source.len()
        );
        return Vec::new();
    };
    let mut findings = syntax_arm::lint_tree(source, &tree);
    match typed_semantic_arm::lint_tree(source, &tree, imported_bases, index) {
        Ok(semantic) => findings.extend(semantic),
        // D-1 (CMIG-2, task-261): a refusal is not "no violations". This arm used to drop the
        // `Err` on the floor (`if let Ok(..)`), which silently lost the 28 C13 semantic rows of
        // that file while its syntax rows still came out. The production entry only reaches this
        // with a text `entry_typed::typed_tree` already parsed, and the gate
        // `c13_the_typed_arm_refuses_nothing_the_entry_lets_through` holds that to 0 refusals, so
        // the line names the degradation instead of hiding it (the `oxc` answer is not silently
        // substituted: the syntax rows still print, the semantic rows are visibly missing).
        Err(reason) => eprintln!(
            "LINT-SEMANTIC-REFUSED the typed semantic arm answered nothing for a {} byte text: {reason}",
            source.len()
        ),
    }
    findings.extend(syntax_arm::error_suppression(source, &tree));
    findings.sort_unstable_by_key(|finding| (finding.start, finding.fault_id));
    findings.dedup_by_key(|finding| (finding.start, finding.fault_id));
    findings
}

/// One rule-table lookup and one line/column computation per finding — the single conversion both
/// arms go through.
fn findings_to_diagnostics(source: &str, findings: Vec<Finding>) -> Vec<Diagnostic> {
    findings
        .into_iter()
        .filter_map(|finding| {
            let rule = rule_for_fault(finding.fault_id)?;
            let (line, column) = line_column(source, finding.start);
            Some(Diagnostic {
                code: rule.code(),
                level: rule.level,
                rule_name: rule.rule_name,
                message: rule.message,
                line,
                column,
            })
        })
        .collect()
}

/// 1-based line and column (counted in characters) of a byte offset.
///
/// 口径只有一份：`crate::build::compile::ets_source_map::line_column`。这里只是适配 linter 自己
/// 的 `u32` span 偏移（`Finding::start` / `UiSyntaxJudge::report`）：`u32 as usize` 在 32 位和
/// 64 位目标上都无损，而越界截断与「非字符边界退到前一个边界」两条规则归真源所有，不在这里
/// 重复第二遍。
fn line_column(source: &str, offset: u32) -> (usize, usize) {
    let position = crate::build::compile::ets_source_map::line_column(source, offset as usize);
    (position.line, position.column)
}

/// The decorator names 1.0's `handleDecorators` allowed (`ARKUI_DECORATORS`,
/// `typescript.js:156937-156963`). 1.1 用 `handleDecoratorsSendableClass` 取代了它，只判
/// `@Sendable` 相关的那几条（`validate_ui_syntax` 侧另有一套），`UnsupportedDecorators`
/// （ref 148）在 1.1 的 `faultsAttrs2` 里没有条目，所以白名单不再决定任何诊断；
/// 552 份金标里 `arkts-decorator-obj-literal`、`arkts-sendable-class-decorator` 等 139 处
/// 非 ArkUI 装饰器一条都不打。留着它只为对照 1.0 的表。
#[allow(dead_code)] // kept only to mirror the 1.0 table; the doc above says no rule reads it.
const ARKUI_DECORATORS: [&str; 25] = [
    "AnimatableExtend",
    "Builder",
    "BuilderParam",
    "Component",
    "Concurrent",
    "Consume",
    "CustomDialog",
    "Entry",
    "Extend",
    "Link",
    "LocalStorageLink",
    "LocalStorageProp",
    "ObjectLink",
    "Observed",
    "Preview",
    "Prop",
    "Provide",
    "Reusable",
    "State",
    "StorageLink",
    "StorageProp",
    "Styles",
    "Watch",
    "Require",
    "Track",
];

/// What kind of class-like node encloses the code being visited.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassLike {
    Declaration,
    Expression,
    Interface,
}

// [semantic-lite:begin] generated by ~/hvwork/semimpl-fix/fix_semantic_lite_base.py
// ── the semantic-lite pass ──────────────────────────────────────────────────────────────────────
//
// The A 档 of `work/spec/semantic_gap.md` §3.1: the rows whose verdict needs the symbol table, the
// declaration AST or a type's **text**, and nothing beyond them (`Criterion::SemanticLite`). Each
// `visit_*` below is one reference handler, with its `typescript.js` anchor in the comment; each
// emission goes through [`SemanticLite::hit`], which drops the finding unless
// [`SEMANTIC_LITE_RULES`] wires the row. The list therefore stays the single switch for what this
// pass may report — a judge whose row is not in it produces nothing, which is what keeps the wiring
// a one-line edit instead of a rewrite of the table.
//
// What is deliberately NOT here: anything that needs a type (assignability, contextual typing,
// generic instantiation, `typeToTypeNode`). Those are the 5 C 档 rules and the B 档 stragglers,
// and they stay `Criterion::Semantic` (`work/spec/semantic_gap.md` §1 class ③, §5 第 5 步).
//
// P3 (`semantic_gap.md` §4.2, "字面量→类型 + 常量求值") is the one piece of the B 档 that this pass
// did adopt: `10605055` (`+`/`-`/`~` on a non-number) and `10605111` (an enum member whose constant
// kind differs from the first member's) are judged off `semantic_types`' literal readings and its
// constant fold. Both are *readings* of the source — see `semantic_types::ConstValue` — so neither
// turns this pass into the type layer §5 rules out.
//
// P5 (`semantic_gap.md` §2, 「继承链 / 声明图」) adds the one query that removes **false reports**
// instead of adding missed ones: `isOrDerivedFrom` as `semantic_types::SemanticTypes::
// derives_from_any`, i.e. 名字 → 声明 → `extends`/`implements` 边 → 闭包. `10605087` is wired on it
// (`throw new MyError()` is the commonest legal spelling of `throw`); the two `10905xxx` criteria it
// is also needed for are written and tested at the bottom of this module but **not** wired, because
// they print on a different channel — see the section comment there.
//
// P4 (`semantic_gap.md` §2, 「上下文类型 / 被调签名」) is the last B-档 primitive. Both of its
// questions are **readings of a declaration**, not type computations: which declaration a call's
// callee names, and what that declaration writes (`semantic_types::SemanticTypes::
// resolved_signature`), and which declaration a literal's *position* names (`contextual_type`).
// Two rows are wired on them: `10605090` asks only `!getDeclaration().type` (the reference's
// cheapest signature question), and `10605001`(5) asks whether an object literal's contextual type
// exempts its numeric key. What P4 deliberately still cannot answer is the reference's *other*
// half of `10605090` — `getReturnTypeOfSignature` + `isUnsupportedType2` — which is class ③, so a
// function whose return type is unrepresentable but whose calls are all annotated stays silent
// here; `ets_checker.rs:9848` already covers the measured shapes of that half.

use crate::build::stage::declaration_index::DeclarationIndex;

/// Judges written and tested but **not** wired, with the goldens that keep them out.
///
/// [`SemanticLite::hit`] refuses a row [`SEMANTIC_LITE_RULES`] does not name, so an entry here
/// cannot emit. The list is empty: the last B-batch judge, `149` (`arkts-no-classes-as-obj`), was
/// wired in B3 once its two type questions (`isAnyType` / `hasLibraryType`) had primitives — see
/// [`SemanticLite::allowed_class_value_context`] and the narrowing at its call site.
///
/// It stays as the one place a future retreat records itself, and `tests` reads it so a retreat
/// cannot rot into a comment.
#[allow(dead_code)] // the retreat record: empty today, read by the gate test so it cannot rot.
pub(crate) const SEMANTIC_LITE_UNWIRED: [u16; 0] = [];

/// `TYPED_ARRAYS2` (`typescript.js:161080`): the array spellings whitelisted by name.
pub(crate) const TYPED_ARRAY_NAMES: [&str; 11] = [
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
];

/// `LIMITED_STANDARD_UTILITY_TYPES` (`typescript.js:156113`): the utility types ArkTS refuses,
/// matched by **name text** (`handleTypeReference`, `typescript.js:164564`).
const LIMITED_STANDARD_UTILITY_TYPES: [&str; 17] = [
    "Awaited",
    "Pick",
    "Omit",
    "Exclude",
    "Extract",
    "NonNullable",
    "Parameters",
    "ConstructorParameters",
    "ReturnType",
    "InstanceType",
    "ThisParameterType",
    "OmitThisParameter",
    "ThisType",
    "Uppercase",
    "Lowercase",
    "Capitalize",
    "Uncapitalize",
];

/// `LIMITED_STD_OBJECT_API2` (`typescript.js:160967`). `Object.keys` is absent from the reference's
/// list on purpose (`fixtures/arkts-object-shapes` has no `10605144` for it), so the list is copied
/// rather than approximated.
const LIMITED_STD_OBJECT_APIS: [&str; 26] = [
    "__proto__",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "assign",
    "create",
    "defineProperties",
    "defineProperty",
    "freeze",
    "fromEntries",
    "getOwnPropertyDescriptor",
    "getOwnPropertyDescriptors",
    "getOwnPropertySymbols",
    "getPrototypeOf",
    "hasOwnProperty",
    "is",
    "isExtensible",
    "isFrozen",
    "isPrototypeOf",
    "isSealed",
    "preventExtensions",
    "propertyIsEnumerable",
    "seal",
    "setPrototypeOf",
    "toString",
];

/// `LIMITED_STD_REFLECT_API2` (`typescript.js:160994`).
const LIMITED_STD_REFLECT_APIS: [&str; 9] = [
    "apply",
    "construct",
    "defineProperty",
    "deleteProperty",
    "getOwnPropertyDescriptor",
    "getPrototypeOf",
    "isExtensible",
    "preventExtensions",
    "setPrototypeOf",
];

/// `LIMITED_STD_PROXYHANDLER_API2` (`typescript.js:161004`).
const LIMITED_STD_PROXY_HANDLER_APIS: [&str; 13] = [
    "apply",
    "construct",
    "defineProperty",
    "deleteProperty",
    "get",
    "getOwnPropertyDescriptor",
    "getPrototypeOf",
    "has",
    "isExtensible",
    "ownKeys",
    "preventExtensions",
    "set",
    "setPrototypeOf",
];

/// `LIMITED_STD_GLOBAL_FUNC2` (`typescript.js:160966`): the free functions called out by name.
const LIMITED_STD_GLOBAL_FUNCS: [&str; 1] = ["eval"];

/// `listFunctionBindApis` (`typescript.js:164935`): the fully-qualified names whose `bind` is the
/// lib's `Function` interface's, so a call on any function value is the rule's target. The sibling
/// list `listFunctionApplyCallApis` (`:164929`) is ref 152, which this table registers without
/// producing — the checker channel prints it (`ets_checker.rs:8748`) with its own wording, so a
/// judge here that fired on `apply`/`call` would print the *bind* message at those positions.
const FUNCTION_BIND_APIS: [&str; 2] = ["Function.bind", "CallableFunction.bind"];

/// The member names ref 140's judge looks at. `apply`/`call` are deliberately absent — see
/// [`FUNCTION_BIND_APIS`].
const FUNCTION_BIND_MEMBERS: [&str; 1] = ["bind"];

/// `isStdErrorType` (`typescript.js:161165`) is a comparison against this one name; the whole P5
/// rule for `10605087` is "is the thrown type, or one of its bases, named this".
const ERROR_TYPE_NAME: &str = "Error";

/// `SENDABLE_DECORATOR` / `CONCURRENT_DECORATOR` / `USE_CONCURRENT` (`typescript.js:160014`,
/// `:160037`, `:160038`): the three strings refs 177 and 183 turn on.
const SENDABLE_DECORATOR: &str = "Sendable";
const CONCURRENT_DECORATOR: &str = "Concurrent";
const USE_CONCURRENT_DIRECTIVE: &str = "use concurrent";

/// `TASKPOOL` / `TASKGROUP` (`typescript.js:160034-160035`): the base names `isTaskPoolApi`
/// (`:161877`) accepts. The second is the reference's `typeToString(getTypeOfSymbol(base))`
/// branch, approximated by the symbol's own name (see `SemanticLite::is_taskpool_base`).
const TASKPOOL_BASE_NAMES: [&str; 2] = ["taskpool", "TaskGroup"];

/// `TASKPOOL_API` (`typescript.js:160036`): the members `isTaskPoolApi` accepts.
const TASKPOOL_APIS: [&str; 5] = ["Task", "LongTask", "GenericsTask", "execute", "addTask"];

/// `"function"`, as [`word_at`] reads it.
const FUNCTION_KEYWORD: &str = "function";

/// Words that may stand between a decorator and the `function` it decorates. The reference finds
/// the declaration by walking the modifier list (`hasDecorator` / `isFunctionDeclaration`), never
/// by the decorator's position, so all of these decorate the same declaration.
const DECLARATION_MODIFIERS: [&str; 5] = ["export", "default", "declare", "async", "abstract"];

/// One identifier-shaped word of a line: `(start, end, word)`, the two offsets being byte offsets
/// into the line. Leading non-word bytes are skipped, so `word_at(" * f()", 0)` is `f`.
fn word_at(line: &str, at: usize) -> (usize, usize, &str) {
    let bytes = line.as_bytes();
    let word_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
    let mut start = at.min(bytes.len());
    while start < bytes.len() && !word_byte(bytes[start]) {
        start += 1;
    }
    let mut end = start;
    while end < bytes.len() && word_byte(bytes[end]) {
        end += 1;
    }
    (start, end, &line[start..end])
}

/// The identifier that ends exactly at byte offset `end` of `line`, with its start.
///
/// The left-hand counterpart of [`word_at`]: an `as` assertion's operand is the token in front of
/// the keyword, so the scan runs backwards from the space before it.
fn word_ending_at(line: &str, end: usize) -> Option<(usize, &str)> {
    let bytes = line.as_bytes();
    let word_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
    let mut start = end.min(bytes.len());
    while start > 0 && word_byte(bytes[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    Some((start, &line[start..end]))
}

/// The decorators written at the head of one line of source, plus the offset of whatever follows
/// them — `None` when the line holds decorators and nothing else, which is the shape a decorator
/// block takes when it is written one per line. `@name(...)` skips its argument list.
fn declaration_head(line: &str) -> (Vec<&str>, Option<usize>) {
    let bytes = line.as_bytes();
    let mut names = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at >= bytes.len() || bytes[at] != b'@' {
            break;
        }
        let (_, end, name) = word_at(line, at + 1);
        if name.is_empty() {
            break;
        }
        names.push(name);
        at = end;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at < bytes.len() && bytes[at] == b'(' {
            let mut depth = 0usize;
            while at < bytes.len() {
                match bytes[at] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            at += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                at += 1;
            }
        }
    }
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    if at >= bytes.len() {
        (names, None)
    } else {
        (names, Some(at))
    }
}

// ── the `10905xxx` channel: the two P5 criteria that cannot be wired from here ─────────────────
//
// Two of the three rows P5 unlocks do not print on this module's channel. `10905251`
// (`validateEnvType`) and `10905366` (`validateSyncMonitorArgExist`) are `validate_ui_syntax.js`
// codes: the reference pushes them into `transformLog.errors` (`:62397`, `:39222`), hvolt's
// equivalent is `validate_rules.rs`'s judges, and those reach the console through
// `ets_checker::validate_ui_syntax_rules` — **not** through `linter_diagnostics`, which carries
// `10605xxx` alone (`ets_checker.rs:7014` and its `LINTER_CODES`).
//
// So what is here is the *criterion*: the decision each code turns on, written against the same
// `semantic_types` queries the linter judges use, plus the anchor the reference reports on. Both
// are exercised by tests and by the corpus census; neither is called by [`lint`].
//
// Wiring either one is **one call** from `ets_checker::validate_ui_syntax_rules(file, source)`
// (`ets_checker.rs:1440`; it needs `parser_view(source)` for these two, since both parse an AST)
// — the function that already calls the two sibling producers of the same reference entry point
// (`validate_rules::env_in_non_component_struct` for `10905250`, which is the `checkEnvDecorator`
// arm `10905251` sits next to, and `validate_rules::monitor_decorator_arguments` for
// `10905365`/`10905367`/`10905372`, from the same `checkMonitorDecorators`). The unmapped part is
// the fixture corpus: `fixtures/*/golden/diagnostics.txt` carries **zero** lines for either code,
// so a wired judge has nothing to be checked against until a fixture with `@Env x: MySize` or a
// nested `@SyncMonitor('a.b.c')` path exists.

/// One fault of the `10905xxx` (validate_ui_syntax) channel: the code, the message the reference
/// prints with it, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UiSyntaxFault {
    pub(crate) code: &'static str,
    pub(crate) message: &'static str,
    pub(crate) line: usize,
    pub(crate) column: usize,
}

/// `envAllowTypesAndArgs` (`validate_ui_syntax.js:8244`) read as a name whitelist: the five
/// classes whose **children** are allowed, plus the two primitives. `string` is deliberately
/// absent — the reference reports `@Env x: string` and the corpus of accepted spellings says so.
const ENV_ALLOWED_TYPES: [&str; 7] = [
    "WindowSizeLayoutBreakpointInfo",
    "SizeInVP",
    "Size",
    "UIEnvWindowAvoidAreaInfoPX",
    "UIEnvWindowAvoidAreaInfoVP",
    "number",
    "boolean",
];

/// The two `@Env` argument-key prefixes that take the `checkNonSystemEnvDecoratorExp` arm instead
/// of the type whitelist (`preCheckEnvDecoratorArg`, `validate_ui_syntax.js:66283`).
const ENV_KEY_PREFIXES: [&str; 2] = ["WritableEnvKey", "ReadonlyEnvKey"];

const ENV_TYPE_MESSAGE: &str = "The '@Env' decorator can only decorate \
'WindowSizeLayoutBreakpointInfo', 'SizeInVP', 'Size', 'UIEnvWindowAvoidAreaInfoPX', \
'UIEnvWindowAvoidAreaInfoVP' classes or their child classes.";

const SYNC_MONITOR_PATH_MESSAGE: &str = "'@SyncMonitor' cannot observe non-existent variables or \
non-state variables, except in wildcard-based monitoring scenarios.";

/// The V2 member decorators `findPropertyInStruct` accepts as "this is a state variable"
/// (`validate_ui_syntax.js:36754`).
const V2_STATE_DECORATORS: [&str; 5] = ["Local", "Param", "Provider", "Consumer", "Once"];

/// The decorators `findPropertyInClass` accepts on a member a path may drill through: `@Trace` on
/// a property, `@Computed` on a getter (`validate_ui_syntax.js:37411`).
const TRACED_DECORATORS: [&str; 2] = ["Trace", "Computed"];

/// `env_type_faults` / `sync_monitor_path_faults` on the **typed** arm — the production wiring of
/// `10905251` / `10905366` since CMIG-1 (task-261; it was the `--features syntax` wiring before).
/// `typed_semantic_arm::ui_syntax_faults` is the C13 judge that the C13 gate compares with
/// `UiSyntaxJudge` on 13 UI sources; the parsing happens once per call (the same shape as the two
/// `oxc` wrappers, each of which parses too). A text the typed grammar cannot parse answers no
/// faults: the production entry reaches this only for files whose same view parsed
/// (`entry_typed::typed_tree`).
///
/// **D-2 (CMIG-2, task-261).** `unwrap_or_default` used to answer that refusal with an empty list
/// and no trace, which silently dropped the two codes. It is a trace now: the answer is still "no
/// faults" (the reference has no fallback channel for them), and the gate
/// `c13_the_typed_arm_refuses_nothing_the_entry_lets_through` holds the corpus to 0 refusals.
#[cfg(feature = "typed-checker")]
pub(crate) fn ui_syntax_faults_typed(view: &str) -> Vec<UiSyntaxFault> {
    let arm = typed_semantic_arm::ui_syntax_faults(view);
    match arm.faults {
        Some(faults) => faults,
        None => {
            eprintln!(
                "LINT-UI-SYNTAX-REFUSED the typed UI-syntax arm answered nothing for a {} byte view: {}",
                view.len(),
                arm.parse_error.as_deref().unwrap_or("no parse message")
            );
            Vec::new()
        }
    }
}

#[cfg(feature = "typed-checker")]
pub(crate) fn env_type_faults_typed(view: &str) -> Vec<UiSyntaxFault> {
    ui_syntax_faults_typed(view)
        .into_iter()
        .filter(|fault| fault.code == "10905251")
        .collect()
}

#[cfg(feature = "typed-checker")]
pub(crate) fn sync_monitor_path_faults_typed(view: &str) -> Vec<UiSyntaxFault> {
    ui_syntax_faults_typed(view)
        .into_iter()
        .filter(|fault| fault.code == "10905366")
        .collect()
}

// [semantic-lite:end]
// ═════════════════════════ C12 · the typed syntax arm ═════════════════════
//
// `Linter` above judges the syntax rows on an `oxc` AST through `oxc_ast_visit`.
// This module asks the same questions of hvolt's own tree: one C0 walker pass
// (`crate::syntax::query::walk`) over the `SyntaxTree`, every node dispatched on
// the facade view it carries (`Item` / `Member` / `Expr` / `Atom` / `Ty`) instead
// of on an `oxc` visitor method. The `oxc` arm stays compiled and untouched: both
// arms run on the same source, and `typed_arm_gate` compares their diagnostics
// field by field (severity, code, byte offset, line, column, message, order)
// through C0's `compare_diagnostics`.
//
// The arm is behind `feature = "syntax"` (the tree only exists there) and is not
// wired into `lint_with_imports`: C12's criterion is parity on the syntax rows,
// the default arm's product must not move, and C14 owns the integration.
//
// Four rows are not reachable from the facade yet. `TYPED_ARM_GAPS` in the gate
// names each one with the fact it needs, and the gate asserts the gap case's
// exact difference instead of hiding it.
#[cfg(feature = "syntax")]
mod syntax_arm {
    #![allow(dead_code)] // C14 wires this arm; C12 reaches it from the gate only.

    use crate::syntax::ast::{
        Argument, Atom, AtomKind, BinaryOp, BindingKind, BindingPattern, CastOp, ClassElementKind,
        Expr, ExprTree, ForInOf, ForInStatement, ForInTarget, Item, ItemKind, Member,
        NamespaceKind, Parameters, PrefixOp, StatementShape, SyntaxTree, Ty, TyForm, TyTailKind,
        VarKind,
    };
    use crate::syntax::query::walk::{
        self, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
    };

    use super::{ClassLike, Finding};

    /// What one typed-arm run answered.
    ///
    /// `findings` is `None` when the tree could not be produced, and the parse
    /// message is carried beside it — the same rule as C0's `ArmOutcome`: an
    /// unavailable tree is never "no violations".
    pub(super) struct SyntaxArm {
        pub(super) findings: Option<Vec<Finding>>,
        pub(super) recovery_regions: usize,
        pub(super) parse_error: Option<String>,
    }

    /// Lint one source text on the typed arm.
    ///
    /// The syntax rows need no `extends` edge and no declaration index — those
    /// two inputs exist for `SemanticLite` (C13), so this entry takes the source
    /// alone.
    pub(super) fn lint(source: &str) -> SyntaxArm {
        let tree = match SyntaxTree::parse(source) {
            Ok(tree) => tree,
            Err(error) => {
                return SyntaxArm {
                    findings: None,
                    recovery_regions: 0,
                    parse_error: Some(error.to_string()),
                }
            }
        };
        let recovery_regions = tree.errors().len();
        let mut findings = lint_tree(source, &tree);
        findings.extend(error_suppression(source, &tree));
        findings.sort_unstable_by_key(|finding| (finding.start, finding.fault_id));
        findings.dedup_by_key(|finding| (finding.start, finding.fault_id));
        SyntaxArm {
            findings: Some(findings),
            recovery_regions,
            parse_error: None,
        }
    }

    /// The syntax rows over an already-parsed tree — the half of [`lint`] the
    /// production fold shares with the C12/C13 gates (one parse for the syntax
    /// rows, the semantic rows and the comment pass).
    pub(super) fn lint_tree(source: &str, tree: &SyntaxTree) -> Vec<Finding> {
        let mut linter = TypedLinter::new(source);
        linter.program(tree);
        walk::walk(tree, &mut linter);
        linter.finish();
        linter.findings
    }

    /// `handleComments` → `checkErrorSuppressingAnnotation` (`typescript.js:159205`):
    /// a comment whose trimmed body starts with `@ts-ignore` / `@ts-nocheck` /
    /// `@ts-expect-error`, anchored at the comment's first byte.
    ///
    /// The `oxc` arm reads `Program::comments`; the typed tree keeps comments as
    /// `COMMENT` trivia and [`SyntaxTree::comments`] is the facade answer, so the
    /// body bounds are the `oxc` arm's (`error_suppression`): a `//` body runs to
    /// the token end, a block body stops two bytes before `*/`, and a body ending
    /// in `\n` (a block comment whose content ends with a newline) is skipped.
    pub(super) fn error_suppression(source: &str, tree: &SyntaxTree) -> Vec<Finding> {
        let mut findings = Vec::new();
        for comment in tree.comments() {
            let body = match comment.kind {
                crate::syntax::ast::CommentKind::Block => {
                    let end = comment.end.saturating_sub(2);
                    source.get(comment.start + 2..end).unwrap_or("")
                }
                crate::syntax::ast::CommentKind::Line => {
                    source.get(comment.start + 2..comment.end).unwrap_or("")
                }
            };
            if body.ends_with('\n') {
                continue;
            }
            let trimmed = body.trim();
            if trimmed.starts_with("@ts-ignore")
                || trimmed.starts_with("@ts-nocheck")
                || trimmed.starts_with("@ts-expect-error")
            {
                findings.push(Finding {
                    fault_id: 76,
                    start: comment.start as u32,
                });
            }
        }
        findings
    }

    /// The typed linter. State is the same state the `oxc` visitor keeps, read
    /// off the event stack instead of pushed by visitor overrides:
    ///
    /// * `class_likes` — `hasPredecessor(node, isClassLike) ||
    ///   hasPredecessor(node, isInterfaceDeclaration)`; pushed/popped on the
    ///   class and interface items (`Linter::visit_class` /
    ///   `visit_ts_interface_declaration`).
    /// * `in_shared_module` — `isSharedModule(sourceFile)`; read once from the
    ///   program's directives.
    /// * `last_member_end` — where the previous member event ended. The grammar
    ///   writes an interface method as a `PROPERTY_SIGNATURE` **plus** a
    ///   following sibling `CALL_SIGNATURE` (two nodes, one member; the facade
    ///   joins them), and the walker emits an event for both. A `CALL_SIGNATURE`
    ///   that starts exactly where the previous member ended is the joined
    ///   sibling, not a call signature of its own.
    struct TypedLinter<'s> {
        source: &'s str,
        findings: Vec<Finding>,
        class_likes: Vec<ClassLike>,
        in_shared_module: bool,
        last_member_end: Option<usize>,
    }

    impl<'s> TypedLinter<'s> {
        fn new(source: &'s str) -> TypedLinter<'s> {
            TypedLinter {
                source,
                findings: Vec::new(),
                class_likes: Vec::new(),
                in_shared_module: false,
                last_member_end: None,
            }
        }

        /// Record one fault anchored on a node's start — the anchor every
        /// visitor rule in `Linter` uses (`self.hit(fault, node.span)`).
        fn hit(&mut self, fault_id: u8, span: (usize, usize)) {
            self.findings.push(Finding {
                fault_id,
                start: span.0 as u32,
            });
        }

        /// A fault anchored on a token instead of on the node that contains it.
        fn hit_at(&mut self, fault_id: u8, start: usize) {
            self.findings.push(Finding {
                fault_id,
                start: start as u32,
            });
        }

        /// The first `token` in the gap between two nodes — `Linter::token_between`.
        fn token_between(&self, from: usize, to: usize, token: &str) -> Option<usize> {
            let from = from.min(self.source.len());
            let to = to.min(self.source.len()).max(from);
            self.source
                .get(from..to)?
                .find(token)
                .map(|found| found + from)
        }

        /// The first `token` at or after `from` — `Linter::token_after`.
        fn token_after(&self, from: usize, token: &str) -> Option<usize> {
            let from = from.min(self.source.len());
            self.source
                .get(from..)?
                .find(token)
                .map(|found| found + from)
        }

        /// Order and de-duplicate exactly as `lint_with_imports` does, so the two
        /// arms' sequences are comparable element by element.
        fn finish(&mut self) {
            self.findings
                .sort_unstable_by_key(|finding| (finding.start, finding.fault_id));
            self.findings
                .dedup_by_key(|finding| (finding.start, finding.fault_id));
        }

        /// The program-level half of `Linter::visit_program`: the shared-module
        /// flag, then the misplaced-import scan over `Program::body`.
        fn program(&mut self, tree: &SyntaxTree) {
            self.in_shared_module = tree
                .directives()
                .any(|directive| directive.value().as_deref() == Some("use shared"));
            let body: Vec<Item> = tree.body().collect();
            self.misplaced_imports(body);
        }

        /// `handleImportDeclaration`'s first loop: an import after a non-import
        /// statement (`Linter::misplaced_imports`).
        fn misplaced_imports(&mut self, statements: Vec<Item>) {
            let mut seen_other = false;
            for statement in statements {
                if statement.kind() == ItemKind::Import {
                    if seen_other {
                        self.hit(78, statement.span());
                    }
                } else {
                    seen_other = true;
                }
            }
        }

        /// `handleFunctionDeclaration`: `!isSourceFile(parent) && !isModuleBlock(parent)`.
        ///
        /// The reference answers from its explicit container stack. Here the
        /// nearest enclosing *statement-list* container decides: a block is
        /// either a plain block or a namespace body (oxc's `ModuleBlock`), a
        /// function-like container is oxc's `FunctionBody`, and a namespace
        /// container is a module block too. Contexts oxc does not push (an `if`
        /// without braces) are looked through, which is why this walks the frame
        /// list rather than asking `nearest_container()`.
        fn function_at_top_level(&self, stack: &WalkStack<'_>) -> bool {
            enum List {
                Block,
                FunctionBody,
                ModuleBlock,
            }
            let mut last_container: Option<ContainerKind> = None;
            let mut list: Option<List> = None;
            for frame in stack.frames() {
                let Some(container) = frame.container() else {
                    continue;
                };
                match container {
                    ContainerKind::Block => {
                        list = Some(if last_container == Some(ContainerKind::Namespace) {
                            List::ModuleBlock
                        } else {
                            List::Block
                        });
                    }
                    ContainerKind::Namespace => list = Some(List::ModuleBlock),
                    ContainerKind::Program => list = None,
                    c if c.is_function_like() => list = Some(List::FunctionBody),
                    _ => {}
                }
                last_container = Some(container);
            }
            matches!(list, None | Some(List::ModuleBlock))
        }

        fn in_interface(&self, stack: &WalkStack<'_>) -> bool {
            stack
                .frames()
                .iter()
                .any(|frame| frame.container() == Some(ContainerKind::Interface))
        }

        /// The nearest class-like container's item kind, so a member rule can tell
        /// a class body from an interface body.
        fn enclosing_class_kind(&self, stack: &WalkStack<'_>) -> Option<ItemKind> {
            for frame in stack.frames().iter().rev() {
                if frame.container().is_some_and(ContainerKind::is_class_like) {
                    return frame.node().item().map(|item| item.kind());
                }
            }
            None
        }

        /// `hasSendableDecorator` on the enclosing class — the `@Sendable` guard
        /// `handleDefiniteAssignmentAssertion` reads.
        fn enclosing_class_is_sendable(&self, stack: &WalkStack<'_>) -> bool {
            for frame in stack.frames().iter().rev() {
                if frame.container().is_some_and(ContainerKind::is_class_like) {
                    return frame.node().item().is_some_and(|item| {
                        item.decorators()
                            .any(|decorator| decorator.name().as_deref() == Some("Sendable"))
                    });
                }
            }
            false
        }

        /// `class {}` (expression position) versus `class A {}` (declaration).
        ///
        /// Both spellings are the same facade `Item` (`ItemKind::Class`); the
        /// expression is the one the facade also classifies as an atom, which is
        /// the walker's `CLASS` node and `atom_of_node`'s `ClassExpression`. No
        /// string or fixture name takes part.
        fn class_is_expression(&self, node: &WalkNode, stack: &WalkStack<'_>) -> bool {
            node.atom().and_then(|atom| atom.kind()) == Some(AtomKind::ClassExpression)
                && !self.class_expression_is_statement_payload(node, stack)
        }

        /// `class { … }` **at statement position** is a *declaration* in TypeScript: the parser
        /// takes the declaration branch at the `class` keyword (`parse_class_statement` →
        /// `parse_class_declaration`,
        /// `oxc_parser-0.75.1/src/js/class.rs:20-35`), and `parse_class` leaves `id` empty with
        /// **no error** when no binding identifier follows (`:77-81`). This grammar has no
        /// nameless class-declaration rule, so the same bytes arrive here as an expression
        /// statement whose whole payload is a class expression; the typed arm must read them the
        /// way the `oxc` arm parsed them — as a declaration, i.e. no `10605050`
        /// (`fixtures/struct-unnamed` is exactly this shape: `parser_view` blanks the decorators
        /// and rewrites `struct` to `class `, leaving `class  { … }`, and `oxc` parses it as a
        /// nameless declaration while this arm would otherwise call it a class expression).
        fn class_expression_is_statement_payload(
            &self,
            node: &WalkNode,
            stack: &WalkStack<'_>,
        ) -> bool {
            let Some(item) = stack
                .frames()
                .iter()
                .rev()
                .find_map(|frame| frame.node().item())
            else {
                return false;
            };
            let Some(StatementShape::Expression(statement)) = item.statement_shape() else {
                return false;
            };
            statement
                .expression()
                .is_some_and(|expression| expression.span() == node.content_span())
        }

        /// The nearest class-like container is a class *declaration* — the guard
        /// `handleClassStaticBlockDeclaration` reads (`class_likes.last() ==
        /// ClassLike::Declaration`).
        ///
        /// The pushed stack already holds that answer: `enter_class_like` records
        /// `ClassLike::Expression` / `Declaration` for exactly the spelling
        /// [`class_is_expression`] decided, so re-deriving it from the ancestor nodes here
        /// would have to skip the class frame itself and could only disagree with the value
        /// that was pushed. `Interface` is a declaration for this question.
        fn enclosing_class_is_declaration(&self, _stack: &WalkStack<'_>) -> bool {
            self.class_likes
                .last()
                .is_some_and(|kind| *kind != ClassLike::Expression)
        }

        /// `TypeScriptLinter2.reportThisKeywordsInScope`, asked per `this` token.
        ///
        /// The reference collects a function body, a static method's body and a
        /// static block's body, stopping at a nested function / class / module;
        /// arrows are transparent (its `ThisCollector` has no arrow override).
        /// On the event stack that is: the nearest function-like, class-like,
        /// namespace or static-block ancestor owns the `this`; `in_body` says the
        /// token sits under that owner's body block and not under its parameter
        /// list; a class-like ancestor turns a function *expression* off
        /// (`hasValidContext`) but not a function *declaration* (whose handler
        /// reports unconditionally).
        fn this_is_reported(&self, stack: &WalkStack<'_>) -> bool {
            let in_class = stack
                .frames()
                .iter()
                .any(|frame| frame.container().is_some_and(ContainerKind::is_class_like));
            let mut saw_arrow = false;
            let mut in_body = false;
            for frame in stack.frames().iter().rev() {
                let Some(container) = frame.container() else {
                    continue;
                };
                match container {
                    ContainerKind::Arrow => saw_arrow = true,
                    ContainerKind::Block => in_body = true,
                    ContainerKind::Function => {
                        let is_declaration = frame
                            .node()
                            .item()
                            .is_some_and(|item| item.kind() == ItemKind::Function);
                        return if is_declaration {
                            in_body
                        } else {
                            in_body && !in_class
                        };
                    }
                    ContainerKind::Method
                    | ContainerKind::Constructor
                    | ContainerKind::Getter
                    | ContainerKind::Setter => {
                        let is_static = frame
                            .node()
                            .member()
                            .is_some_and(|member| member.is_static());
                        return in_body && is_static;
                    }
                    ContainerKind::StaticBlock => {
                        return in_body && self.enclosing_class_is_declaration(stack)
                    }
                    ContainerKind::Program => return saw_arrow,
                    c if c.is_class_like() => return false,
                    _ => {}
                }
            }
            saw_arrow
        }

        /// `handleParameter`: a destructuring binding (`10605091`) and a
        /// `public`/`private`/`protected`/`readonly` modifier (`10605025`).
        fn parameters(&mut self, parameters: Parameters) {
            for parameter in parameters {
                if let Some(binding) = parameter.binding() {
                    if is_destructuring(&binding) {
                        self.hit(8, parameter.span());
                    }
                }
                if parameter.accessibility().is_some() || parameter.is_readonly() {
                    self.hit(59, parameter.span());
                }
            }
        }

        // ── items ────────────────────────────────────────────────────────────

        fn enter_item(&mut self, item: &Item, node: &WalkNode, stack: &WalkStack<'_>) {
            match item.kind() {
                ItemKind::Import => {
                    if self.in_shared_module && item.is_side_effect_import() {
                        self.hit(89, item.span());
                    }
                    if item.import_equals().is_some() {
                        self.hit(57, item.span());
                    }
                }
                ItemKind::Export => {
                    if item.export_assignment().is_some() {
                        self.hit(56, item.span());
                    }
                    if item.export_as_namespace().is_some() {
                        self.hit(63, item.span());
                    }
                }
                ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                    self.enter_class_like(item, node, stack);
                }
                ItemKind::Interface => self.class_likes.push(ClassLike::Interface),
                ItemKind::Function | ItemKind::ArktsFunction => {
                    if item.is_generator() {
                        self.hit(45, item.span());
                    }
                    if !self.function_at_top_level(stack) {
                        self.hit(39, item.span());
                    }
                    self.parameters(item.parameters());
                }
                ItemKind::VariableDeclaration
                | ItemKind::LexicalDeclaration
                | ItemKind::UsingDeclaration => {
                    if item.variable_kind() == Some(VarKind::Var) {
                        self.hit(28, item.span());
                    }
                    for declarator in item.declarators() {
                        if let Some(binding) = declarator.binding() {
                            if is_destructuring(&binding) {
                                self.hit(27, declarator.span());
                            }
                        }
                    }
                }
                ItemKind::Namespace => self.enter_namespace(item),
                ItemKind::AmbientDeclaration => self.enter_ambient(item),
                ItemKind::Statement => {
                    if let Some(shape) = item.statement_shape() {
                        match shape {
                            StatementShape::With(_) => self.hit(14, item.span()),
                            StatementShape::ForIn(statement) => {
                                self.enter_for_in(&statement, item);
                            }
                            // `handleCatchClause` (`typescript.js:163908`): a typed catch
                            // parameter, anchored on the parameter name
                            // (`getCatchWithUnsupportedTypeHighlightRange`, `:160093`).
                            StatementShape::Try(statement) => {
                                if let Some(handler) = statement.handler() {
                                    if handler.parameter_type().is_some() {
                                        if let Some((start, _)) = handler.parameter_span() {
                                            self.hit_at(29, start);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        /// `handleClassDeclaration`: the second static block (`10605016`), the
        /// class-expression row (`10605050`) and the `class_likes` push.
        fn enter_class_like(&mut self, item: &Item, node: &WalkNode, stack: &WalkStack<'_>) {
            let is_expression = self.class_is_expression(node, stack);
            if is_expression {
                self.hit(25, item.span());
            }
            self.class_likes.push(if is_expression {
                ClassLike::Expression
            } else {
                ClassLike::Declaration
            });
            let mut seen_static_block = false;
            for member in item.members() {
                if member.class_element_kind() == ClassElementKind::StaticBlock {
                    if seen_static_block {
                        self.hit(52, member.span());
                    } else {
                        seen_static_block = true;
                    }
                }
            }
        }

        /// `handleModuleDeclaration`: the namespace body's allowed statements
        /// (`10605116`) and its own misplaced-import scan.
        fn enter_namespace(&mut self, item: &Item) {
            let body: Vec<Item> = item.block_items().collect();
            for statement in &body {
                if !is_allowed_in_namespace(statement) {
                    self.hit(44, statement.span());
                }
            }
            self.misplaced_imports(body);
        }

        /// `declare module "m" {}` (`10605128`) and its `"*"` name (`10605129`).
        ///
        /// The facade writes the ambient wrapper and the module declaration as two
        /// items where oxc has one node with `declare: true`; the wrapper's span is
        /// the anchor both rows print, so the rules fire on the wrapper and the
        /// inner namespace item keeps the body rules.
        fn enter_ambient(&mut self, item: &Item) {
            let Some(inner) = item.declaration() else {
                return;
            };
            if inner.namespace_kind() != Some(NamespaceKind::Module) {
                return;
            }
            self.hit(61, item.span());
            if inner.namespace_name_is_string() {
                if let Some(name) = inner.name() {
                    if name.contains('*') {
                        self.hit(62, item.span());
                    }
                }
            }
        }

        /// `handleForInStatement`: the destructuring head (`10605069`) and the
        /// `in` anchor (`10605080`). The reference only visits `for … in`
        /// (`ForOfStatement` has its own visitor, not overridden).
        fn enter_for_in(&mut self, statement: &ForInStatement, item: &Item) {
            if statement.kind() != Some(ForInOf::In) {
                return;
            }
            let Some(target) = statement.target() else {
                return;
            };
            let (destructuring, left) = match &target {
                ForInTarget::Binding {
                    name,
                    name_span,
                    declaration_span,
                    ..
                } => (name.is_none(), declaration_span.or(*name_span)),
                ForInTarget::Expression(expression) => (
                    matches!(
                        expression.tree().atom().and_then(|atom| atom.kind()),
                        Some(AtomKind::Array) | Some(AtomKind::Object)
                    ),
                    Some(expression.span()),
                ),
            };
            let Some(iterable) = statement.iterable() else {
                return;
            };
            let at = match &left {
                Some(left) => self
                    .token_between(left.1, iterable.span().0, "in")
                    .unwrap_or(item.span().0),
                // A destructuring binding answers no declaration range
                // (`ForInTarget::Binding { name: None, name_span: None,
                // declaration_span: None }`), so the keyword is read from the
                // iterable backwards instead of from the head's last byte.
                None => self
                    .source
                    .get(..iterable.span().0)
                    .and_then(|prefix| prefix.rfind("in"))
                    .unwrap_or(item.span().0),
            };
            if let Some(left) = left {
                if destructuring {
                    self.hit(26, left);
                }
            }
            self.hit_at(18, at);
        }

        // ── members ──────────────────────────────────────────────────────────

        fn enter_member(&mut self, member: &Member, node: &WalkNode, stack: &WalkStack<'_>) {
            let start = node.span().0;
            let kind = member.class_element_kind();
            let joined = kind == ClassElementKind::CallSignature
                && self.last_member_end.is_some_and(|end| {
                    end <= start
                        && self
                            .source
                            .get(end..start)
                            .is_some_and(|gap| gap.trim().is_empty())
                });
            self.last_member_end = Some(node.content_span().1);
            match kind {
                ClassElementKind::CallSignature if !joined => self.hit(36, member.span()),
                ClassElementKind::IndexSignature => self.hit(13, member.span()),
                ClassElementKind::ConstructSignature => {
                    if self.in_interface(stack) {
                        self.hit(34, member.span());
                    } else {
                        self.hit(33, member.span());
                    }
                }
                ClassElementKind::Method
                | ClassElementKind::Constructor
                | ClassElementKind::Getter
                | ClassElementKind::Setter
                    if member.is_generator() =>
                {
                    self.hit(45, member.span());
                }
                _ => {}
            }
            if matches!(
                kind,
                ClassElementKind::Method
                    | ClassElementKind::Constructor
                    | ClassElementKind::Getter
                    | ClassElementKind::Setter
                    | ClassElementKind::CallSignature
                    | ClassElementKind::ConstructSignature
            ) {
                self.parameters(member.parameters());
            }
            if member.is_private() {
                if let Some((start, _)) = member.name_span() {
                    self.hit_at(38, start);
                }
            }
            if member.is_definite()
                && matches!(
                    self.enclosing_class_kind(stack),
                    Some(ItemKind::Class | ItemKind::Component | ItemKind::Struct)
                )
                && !self.enclosing_class_is_sendable(stack)
            {
                self.hit(65, member.span());
            }
        }

        // ── types ────────────────────────────────────────────────────────────

        fn enter_type(&mut self, ty: &Ty) {
            match ty.form() {
                TyForm::Predefined => match ty.name().as_deref() {
                    Some("any") => self.hit(0, ty.span()),
                    Some("unknown") => self.hit(17, ty.span()),
                    Some("symbol") => self.hit(1, ty.span()),
                    _ => {}
                },
                TyForm::This => self.hit(53, ty.span()),
                TyForm::TypeQuery => self.hit(6, ty.span()),
                TyForm::TypePredicate => self.hit(7, ty.span()),
                TyForm::Constructor => self.hit(35, ty.span()),
                TyForm::Mapped => self.hit(41, ty.span()),
                TyForm::Object => self.hit(22, ty.span()),
                _ => {}
            }
            for tail in ty.tails() {
                match tail.kind() {
                    TyTailKind::Lookup => self.hit(16, ty.span()),
                    TyTailKind::Intersection => self.hit(21, ty.span()),
                    TyTailKind::Conditional => self.hit(40, ty.span()),
                    _ => {}
                }
            }
        }

        // ── expressions ──────────────────────────────────────────────────────

        fn enter_expression(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            if let Some(expression) = node.expr() {
                self.enter_expr(&expression);
            }
            if let Some(atom) = node.atom() {
                self.enter_atom(&atom, stack);
            }
        }

        fn enter_expr(&mut self, expression: &Expr) {
            let tree = expression.tree();
            match &tree {
                ExprTree::Binary(binary) => {
                    if binary.operator() == BinaryOp::In {
                        let at = self
                            .token_between(binary.left().span().1, binary.right().span().0, "in")
                            .unwrap_or(tree.span().0);
                        self.hit_at(19, at);
                    }
                }
                ExprTree::Assign(assignment) => {
                    let target = assignment.left().atom().and_then(|atom| atom.kind());
                    if matches!(target, Some(AtomKind::Array) | Some(AtomKind::Object)) {
                        self.hit(26, tree.span());
                    }
                }
                ExprTree::Prefix(prefix) => match prefix.operator() {
                    PrefixOp::Delete => self.hit(30, tree.span()),
                    PrefixOp::Yield | PrefixOp::YieldStar => self.hit(9, tree.span()),
                    PrefixOp::TypeAssertion => {
                        let is_const = prefix
                            .type_assertion_span()
                            .and_then(|span| self.source.get(span.0..span.1))
                            .is_some_and(|text| text.trim() == "const");
                        self.hit(if is_const { 72 } else { 37 }, tree.span());
                    }
                    _ => {}
                },
                ExprTree::Cast(cast)
                    if cast.operator() == CastOp::As
                        && cast.cast_type().is_some_and(|ty| ty.text() == "const") =>
                {
                    let at = self
                        .token_after(cast.operand().span().1, "as")
                        .unwrap_or(tree.span().0);
                    self.hit_at(72, at);
                }
                _ => {}
            }
            for tail in expression.tails() {
                if tail.is_private_name() {
                    if let Some(name) = tail.member_name() {
                        let end = tail.node().end();
                        self.hit_at(38, end.saturating_sub(name.len()));
                    }
                }
            }
        }

        fn enter_atom(&mut self, atom: &Atom, stack: &WalkStack<'_>) {
            match atom.kind() {
                Some(AtomKind::ArrowFunction) => {
                    if let Some(parts) = atom.arrow_parts() {
                        for parameter in parts.params() {
                            if let Some(binding) = parameter.binding() {
                                if is_destructuring(&binding) {
                                    self.hit(8, parameter.span());
                                }
                            }
                        }
                    }
                }
                Some(AtomKind::FunctionExpression) | Some(AtomKind::GeneratorFunction) => {
                    self.hit(20, atom.span());
                    if atom
                        .function_parts()
                        .is_some_and(|parts| parts.is_generator())
                    {
                        self.hit(45, atom.span());
                    }
                }
                Some(AtomKind::MetaProperty) => {
                    if atom.meta_property_text().as_deref() == Some("new.target") {
                        self.hit(64, atom.span());
                    }
                }
                Some(AtomKind::ImportExpression) => self.import_call(atom),
                Some(AtomKind::Yield) => self.hit(9, atom.span()),
                Some(AtomKind::Parenthesized) if atom.parenthesized_sequence().is_some() => {
                    let Some(sequence) = atom.parenthesized_sequence() else {
                        return;
                    };
                    self.hit(23, sequence.span());
                }
                Some(AtomKind::This) if self.this_is_reported(stack) => {
                    self.hit(46, atom.span());
                }
                _ => {}
            }
        }

        /// `handleImportCall`: `import("m", { assert: … })` (`10605143`).
        fn import_call(&mut self, atom: &Atom) {
            let Some(parts) = atom.import_parts() else {
                return;
            };
            let arguments = parts.arguments();
            let Some(Argument::Expression(options)) = arguments.get(1) else {
                return;
            };
            let Some(options_atom) = options.tree().atom() else {
                return;
            };
            if options_atom.kind() != Some(AtomKind::Object) {
                return;
            }
            for entry in options_atom.object_entries() {
                if entry.key_text().as_deref() == Some("assert") {
                    self.hit(73, entry.span());
                    return;
                }
            }
        }
    }

    impl<'s> WalkVisitor for TypedLinter<'s> {
        fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            match node.class() {
                WalkClass::Declaration | WalkClass::Statement => {
                    if let Some(item) = node.item() {
                        self.enter_item(&item, node, stack);
                    }
                }
                WalkClass::ClassMember => {
                    if let Some(member) = node.member() {
                        self.enter_member(&member, node, stack);
                    }
                }
                WalkClass::Expression => self.enter_expression(node, stack),
                WalkClass::Type => {
                    if let Some(ty) = node.ty() {
                        self.enter_type(&ty);
                    }
                }
                WalkClass::Program
                | WalkClass::Pattern
                | WalkClass::Parameter
                | WalkClass::Other => {}
            }
        }

        fn exit(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
            if let Some(item) = node.item() {
                if matches!(
                    item.kind(),
                    ItemKind::Class | ItemKind::Component | ItemKind::Struct | ItemKind::Interface
                ) {
                    self.class_likes.pop();
                }
            }
        }
    }

    /// `isArrayBindingPattern(name) || isObjectBindingPattern(name)`.
    fn is_destructuring(binding: &BindingPattern) -> bool {
        matches!(
            binding.kind(),
            BindingKind::Object(_) | BindingKind::Array(_)
        )
    }

    /// `is_allowed_in_namespace` (`handleModuleDeclaration`): the reference's
    /// `switch` over the statements a namespace body may hold.
    fn is_allowed_in_namespace(statement: &Item) -> bool {
        matches!(
            statement.kind(),
            ItemKind::LexicalDeclaration
                | ItemKind::VariableDeclaration
                | ItemKind::UsingDeclaration
                | ItemKind::Function
                | ItemKind::ArktsFunction
                | ItemKind::Class
                | ItemKind::Component
                | ItemKind::Struct
                | ItemKind::Interface
                | ItemKind::TypeAlias
                | ItemKind::Enum
                | ItemKind::Export
                | ItemKind::Namespace
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every produced code, sorted, so a test reads as a set.
    fn codes(source: &str) -> Vec<String> {
        let mut codes: Vec<String> = lint(source)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect();
        codes.sort();
        codes
    }

    fn codes_in(source: &str, language: SourceLanguage) -> Vec<String> {
        let mut codes: Vec<String> = lint_with(source, language)
            .into_iter()
            .map(|diagnostic| diagnostic.code)
            .collect();
        codes.sort();
        codes
    }

    /// A TypeScript *script*: `with` and other sloppy-mode syntax only parse there.
    fn ts_script() -> SourceLanguage {
        SourceLanguage::Script
    }

    /// The row a `cook_book_ref` names, provided the semantic-lite pass has wired it.
    fn semantic_lite_rule(cook_book_ref: u16) -> &'static Rule {
        RULES
            .iter()
            .find(|rule| rule.cook_book_ref == cook_book_ref && rule.semantic_lite())
            .unwrap_or_else(|| panic!("{cook_book_ref} is not wired by the semantic-lite pass"))
    }

    /// No judge of the B batch is left unwired — `137`, `139`, `140` and `149` each ask the
    /// reading its primitive provides — and the list stays, empty, as the place a retreat records
    /// itself.
    #[test]
    fn every_semantic_lite_judge_is_wired() {
        assert!(
            SEMANTIC_LITE_UNWIRED.is_empty(),
            "{SEMANTIC_LITE_UNWIRED:?}"
        );
        for cook_book_ref in SEMANTIC_LITE_UNWIRED {
            assert!(
                !SEMANTIC_LITE_RULES
                    .iter()
                    .any(|rule| rule.cook_book_ref == cook_book_ref),
                "{cook_book_ref} must stay unwired"
            );
        }
    }

    /// `10605149` (ref 149, fault 43) and its **measured** narrowing. The reference's
    /// `handleRestrictedValues` reports any class in a value context; the goldens accept two bare
    /// references, so the judge keeps only the position they measure:
    ///
    /// * `const alias = PointX;` (`fixtures/class-as-value`, empty golden) — silent;
    /// * `AppStorageV2.connect(ProbeStore, 'probe', …)` (`fixtures/kit-arkui-state`, empty golden)
    ///   — `isAllowedClassValueContext`'s `hasLibraryType(callee)` answer, i.e. the primitive;
    /// * `return Holder;` (`fixtures/arkts-classes-and-enums` 13:10) — the trigger.
    #[test]
    fn rule_10605149_is_judged_by_the_allowed_class_value_context() {
        assert_semantic_rule(
            149,
            "class Holder {\n  secret: number = 1;\n}\nfunction useClassValue() {\n  return Holder;\n}\n",
            "class PointX {\n  x: number = 0;\n}\nconst alias = PointX;\n",
        );
        // A class handed to an SDK call: the callee's declared type lives in a d.ts, so the
        // reference's allowed context calls the value dynamic.
        let library_callee = codes(
            "import { AppStorageV2 } from '@kit.ArkUI';\nclass Store {\n  value: number = 1;\n}\nconst connected: Store = AppStorageV2.connect(Store, 'k', () => new Store())!;\n",
        );
        assert!(
            !library_callee.contains(&"10605149".to_string()),
            "a class argument of an SDK call is allowed: {library_callee:?}"
        );
        // ... and one handed to an `any`-typed callee (`isAnyType`).
        let any_callee = codes(
            "class Store {\n  value: number = 1;\n}\nconst call: any = undefined;\nconst made = call(Store);\n",
        );
        assert!(
            !any_callee.contains(&"10605149".to_string()),
            "a class argument of an `any` callee is allowed: {any_callee:?}"
        );
    }

    /// One `Criterion::SemanticLite` row: it must fire on its trigger, and it must stay quiet on
    /// the legal counterpart that looks like the trigger. The row has to be wired for the first
    /// half to mean anything, which is why a batch flips the table together with adding the pair.
    fn assert_semantic_rule(cook_book_ref: u16, trigger: &str, negative: &str) {
        let rule = semantic_lite_rule(cook_book_ref);
        let produced = codes(trigger);
        assert!(
            produced.contains(&rule.code()),
            "{} did not fire on its trigger: {produced:?}",
            rule.code()
        );
        let quiet = codes(negative);
        assert!(
            !quiet.contains(&rule.code()),
            "{} fired on the legal counterpart: {quiet:?}",
            rule.code()
        );
    }

    /// `10605177` (ref 177, fault 104): the overload set of one function symbol spells
    /// `@Sendable` on one declaration and not on another.
    ///
    /// The judge is `hasSendableDecoratorFunctionOverload` (`typescript.js:161746`) plus its other
    /// half `!hasSendableDecorator(decl)` (`:163708`); the `compatibleSdkVersion > 12` gate is the
    /// documented assumption (`SemanticLite::sendable_overload_decorator`).
    #[test]
    fn rule_10605177_is_judged_by_the_overload_set() {
        assert_semantic_rule(
            177,
            "@Sendable\nfunction shared6(a: number): number;\nfunction shared6(a: number): number {\n  return a;\n}\n",
            "@Sendable\nfunction shared6(a: number): number;\n@Sendable\nfunction shared6(a: number): number {\n  return a;\n}\n",
        );
        // 一条声明时重载集就是它自己：有 `@Sendable` 与没有 `@Sendable` 都不构成这条。
        for source in [
            "@Sendable\nfunction alone6(): number {\n  return 1;\n}\n",
            "function alone6(): number {\n  return 1;\n}\n",
        ] {
            let produced = codes(source);
            assert!(
                !produced.contains(&"10605177".to_string()),
                "a lone declaration cannot disagree with itself: {produced:?}"
            );
        }
        // 没有 `@Sendable` 的重载集不是这条（参考侧那句 `hasSendableDecoratorFunctionOverload`
        // 为假，整个 cluster 不进）。
        let plain = codes(
            "function plain6(a: number): number;\nfunction plain6(a: number): number {\n  return a;\n}\n",
        );
        assert!(
            !plain.contains(&"10605177".to_string()),
            "an overload set with no `@Sendable` is legal: {plain:?}"
        );
    }

    /// `10605183` (ref 183, fault 111): `new taskpool.<API>(…)` hands its first non-string-like
    /// argument to `checkTaskpoolFunction`, which wants `@Concurrent` (`isConcurrentFunction`,
    /// `typescript.js:161895`) or the `"use concurrent"` directive.
    #[test]
    fn rule_10605183_is_judged_by_the_concurrent_decorator() {
        assert_semantic_rule(
            183,
            "import taskpool from \"@ohos.taskpool\";\nfunction work6(): void {}\nnew taskpool.Task(work6);\n",
            "import taskpool from \"@ohos.taskpool\";\n@Concurrent\nfunction work6(): void {}\nnew taskpool.Task(work6);\n",
        );
        // `"use concurrent"` 是 `isConcurrentFunction` 的另一半（oxc 把它读成 directive）。
        let directive = codes(
            "import taskpool from \"@ohos.taskpool\";\nfunction work7(): void {\n  \"use concurrent\";\n}\nnew taskpool.Task(work7);\n",
        );
        assert!(
            !directive.contains(&"10605183".to_string()),
            "a `use concurrent` body is concurrent: {directive:?}"
        );
        // 字符串名字是第一、函数是第二：第一个 string-like 实参让位给第二个。
        let second = codes(
            "import taskpool from \"@ohos.taskpool\";\nfunction work8(): void {}\nnew taskpool.Task(\"name\", work8);\n",
        );
        assert!(
            second.contains(&"10605183".to_string()),
            "the first non-string-like argument is the judged one: {second:?}"
        );
        // `taskpool` 不是 import 绑定时不判（工程自己的同名局部变量）。
        let local = codes(
            "const taskpool = { Task: class {} };\nfunction work9(): void {}\nnew taskpool.Task(work9);\n",
        );
        assert!(
            !local.contains(&"10605183".to_string()),
            "a local object named `taskpool` is not the SDK: {local:?}"
        );
        // 管线里 `@Concurrent` 被 `process_ui_syntax::mask` 抹成等长空格（`Growth::Forbidden`
        // 不写生成文本），只剩一个空格行 —— 那是 `blanked_decorator_before` 读的证据。方向是
        // 「当成并发」，所以这一路只会少报，不会多报；下面这份 view 就是它的形状（11 个空格
        // = `@Concurrent` 的字节数）。
        let masked = codes(
            "import taskpool from \"@ohos.taskpool\";\nfunction workB(): void {}\n           \nfunction workC(): void {}\nnew taskpool.Task(workC);\n",
        );
        assert!(
            !masked.contains(&"10605183".to_string()),
            "a blanked decorator reads as concurrency evidence: {masked:?}"
        );
        // 成员名不在 `TASKPOOL_API` 里不判。
        let member = codes(
            "import taskpool from \"@ohos.taskpool\";\nfunction workA(): void {}\nnew taskpool.Other(workA);\n",
        );
        assert!(
            !member.contains(&"10605183".to_string()),
            "only the five API members are judged: {member:?}"
        );
    }

    /// `10605156` (ref 156, fault 83): the types handed to a `@Sendable` class must themselves be
    /// sendable, at both of the reference's production sites.
    #[test]
    fn rule_10605156_is_judged_by_the_type_arguments() {
        // Site 2, `handleSendableGenericTypes` (`typescript.js:164494`): a `new` of a sendable
        // class reports each type argument `isSendableTypeNode` rejects.
        assert_semantic_rule(
            156,
            "@Sendable\nclass Gossip6<T> {}\nclass Plain6 {}\nconst made6 = new Gossip6<Plain6>();\n",
            "@Sendable\nclass Gossip6<T> {}\n@Sendable\nclass Shared6 {}\nconst made6 = new Gossip6<Shared6>();\n",
        );
        // Site 1, `checkSendableTypeParameter` (`:164066`): the default of a `@Sendable` class's
        // type parameter, anchored on that default.
        assert_semantic_rule(
            156,
            "@Sendable\nclass Gossip6<T = Plain6> {}\nclass Plain6 {}\n",
            "@Sendable\nclass Gossip6<T = number> {}\n",
        );
        // A **plain** class with an unsendable default is silent: the reference only enters this
        // check under `if (isSendableClass)`.
        let plain = codes("@SendableSend\nclass Gossip6<T = Plain6> {}\nclass Plain6 {}\n");
        assert!(
            !plain.contains(&"10605156".to_string()),
            "only a `@Sendable` class's parameters are checked: {plain:?}"
        );
        // 原始类型与联合都有确定的答案：`number|string` 两个成员都 sendable，`number|Plain6` 不是。
        let union = codes(
            "@Sendable\nclass Gossip6<T> {}\nclass Plain6 {}\nconst ok6 = new Gossip6<number | string>();\n",
        );
        assert!(
            !union.contains(&"10605156".to_string()),
            "every member of the union is sendable: {union:?}"
        );
        let mixed = codes(
            "@Sendable\nclass Gossip6<T> {}\nclass Plain6 {}\nconst bad6 = new Gossip6<number | Plain6>();\n",
        );
        assert!(
            mixed.contains(&"10605156".to_string()),
            "one unsendable member makes the union unsendable: {mixed:?}"
        );
    }

    /// `10605161` (ref 161, fault 88): the assertion's **target** is a sendable class/interface and
    /// the asserted value is not.
    #[test]
    fn rule_10605161_is_judged_by_the_assertion_target() {
        assert_semantic_rule(
            161,
            "@Sendable\nclass Shared8 {}\nclass Plain8 {}\nconst value8: Plain8 = new Plain8();\nconst cast8 = value8 as Shared8;\n",
            "@Sendable\nclass Shared8 {}\nconst same8: Shared8 = new Shared8();\nconst cast8 = same8 as Shared8;\n",
        );
        // `ISendable` 的继承链也是 sendable 的目标（`isOrDerivedFrom`, `:160388`）。
        assert_semantic_rule(
            161,
            "interface Shared9 extends ISendable {}\nclass Plain9 {}\nconst value9: Plain9 = new Plain9();\nconst cast9 = value9 as Shared9;\n",
            "interface Plain9b {}\nclass Plain9c {}\nconst value9b: Plain9c = new Plain9c();\nconst cast9b = value9b as Plain9b;\n",
        );
        // 目标不是 sendable 类/接口时整条不判（另一条规则的领地）。
        let quiet = codes(
            "@Sendable\nclass Shared8 {}\nclass Plain8 {}\nconst value8: Plain8 = new Plain8();\nconst cast8 = value8 as Plain8;\n",
        );
        assert!(
            !quiet.contains(&"10605161".to_string()),
            "the target has to be the sendable one: {quiet:?}"
        );
        // 文字量是最便宜的一侧：`1 as Shared8` 的源类型是 `number`，不是 sendable 类/接口。
        let literal = codes("@Sendable\nclass Shared8 {}\nconst cast8 = 1 as Shared8;\n");
        assert!(
            literal.contains(&"10605161".to_string()),
            "a number assertion to a sendable class reports: {literal:?}"
        );
    }

    /// `10605179` (ref 179, fault 106): a **non-`@Sendable` function** asserted to a type alias
    /// that *does* spell `@Sendable`.
    ///
    /// The judge is `isWrongSendableFunctionAssignment` (`typescript.js:161815`); both of its facts
    /// are read from the source text, because the `@Sendable` on a type alias is a fatal oxc parse
    /// error (see `sendable_function_as_expr`).
    #[test]
    fn rule_10605179_is_judged_by_the_sendable_alias_target() {
        assert_semantic_rule(
            179,
            "@Sendable\ntype SharedFn7 = () => number;\nfunction plainFn7(): number {\n  return 1;\n}\nconst cast7 = plainFn7 as SharedFn7;\n",
            "@Sendable\ntype SharedFn7 = () => number;\n@Sendable\nfunction shared7(): number {\n  return 1;\n}\nconst cast7 = shared7 as SharedFn7;\n",
        );
        // 目标别名没有 `@Sendable` 时这条不进（`hasSendableTypeAlias` 为假）。
        let plain_alias = codes(
            "type PlainFn7 = () => number;\nfunction plainFn7(): number {\n  return 1;\n}\nconst cast7 = plainFn7 as PlainFn7;\n",
        );
        assert!(
            !plain_alias.contains(&"10605179".to_string()),
            "the alias itself has to spell `@Sendable`: {plain_alias:?}"
        );
        // 右值不是函数值时不判（`isInvalidSendableFunctionAssignmentType` 要 call signature）。
        let value = codes(
            "@Sendable\ntype SharedFn7 = () => number;\nlet n7 = 1;\nconst cast7 = n7 as SharedFn7;\n",
        );
        assert!(
            !value.contains(&"10605179".to_string()),
            "a number is not a function value: {value:?}"
        );
        // `const f = (…) => …` 也是函数值，且它不是 `@Sendable` 函数声明。
        let arrow = codes(
            "@Sendable\ntype SharedFn7 = () => number;\nconst arrow7 = (value: number): number => value;\nconst cast7 = arrow7 as SharedFn7;\n",
        );
        assert!(
            arrow.contains(&"10605179".to_string()),
            "a function-valued variable is an unsendable function: {arrow:?}"
        );
    }

    // ── the table itself ─────────────────────────────────────────────────────────────────────

    /// 113 rows covering `0..=112` exactly once, 108 distinct codes, and the seven warnings
    /// `faultsAttrs2` marks (`severity: 1`): refs 134, 137, 140, 149, 151 and the `WARN` half of
    /// refs 154 and 163. Two rows per shared code exist for refs 1, 8, 94, 154 and 163, which is
    /// why 113 rows print only 108 codes.
    #[test]
    fn table_shape_matches_the_reference() {
        assert_eq!(RULES.len(), 113);
        let mut codes: Vec<String> = RULES.iter().map(Rule::code).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), 108, "five refs are shared by two faults each");
        let mut faults: Vec<u8> = RULES.iter().map(|rule| rule.fault_id).collect();
        faults.sort_unstable();
        faults.dedup();
        assert_eq!(faults.len(), 113);
        assert_eq!(faults.first(), Some(&0));
        assert_eq!(faults.last(), Some(&112));
        assert_eq!(faults, (0..113u8).collect::<Vec<u8>>(), "0..=112 once each");
        let mut warnings: Vec<&str> = RULES
            .iter()
            .filter(|rule| rule.level == Level::Warning)
            .map(|rule| rule.rule_name)
            .collect();
        warnings.sort_unstable();
        warnings.dedup();
        assert_eq!(
            warnings,
            [
                "arkts-limited-esobj",
                "arkts-no-classes-as-obj",
                "arkts-no-definite-assignment",
                "arkts-no-func-bind",
                "arkts-no-globalthis",
                "arkts-sendable-prop-types",
                "arkts-shared-module-exports",
            ]
        );
        assert_eq!(
            RULES
                .iter()
                .filter(|rule| rule.level == Level::Warning)
                .count(),
            7,
            "seven WARN rows: refs 134, 137, 140, 149, 151 and the WARN halves of 154 and 163"
        );
        // ref 170 的 cookbook 名在参考侧自己就拼错了（`artkts-no-side-effect-import-in-ts-import-ets`），
        // 金标照这个错拼打，表也照抄 —— 改「对」它就与参考侧对不上了。
        assert!(RULES
            .iter()
            .all(|rule| rule.rule_name.starts_with("arkts-")
                || rule.rule_name.starts_with("artkts-")));
        assert_eq!(
            RULES
                .iter()
                .filter(|rule| !rule.rule_name.starts_with("arkts-"))
                .map(|rule| rule.cook_book_ref)
                .collect::<Vec<u16>>(),
            [170],
            "the only misspelled cookbook name in the table is ref 170's"
        );
    }

    /// The code is computed from `cookBookRef`; the 1000 cutoff is part of the algorithm.
    #[test]
    fn codes_are_computed_from_the_cook_book_ref() {
        assert_eq!(code_of(1), "10605001");
        assert_eq!(code_of(8), "10605008");
        assert_eq!(code_of(94), "10605094");
        assert_eq!(code_of(151), "10605151");
        assert_eq!(code_of(1000), "106051000", "only above 1000 does 999 apply");
        assert_eq!(code_of(1001), "10605999");
        for rule in RULES.iter() {
            assert_eq!(rule.code(), format!("10605{:03}", rule.cook_book_ref));
        }
    }

    /// Every message is `cookBookTag[ref]` verbatim, so it ends with `(rule name)`; the row keeps
    /// both the tag line and the attrs line, so a claim can be re-read in `typescript.js`.
    #[test]
    fn messages_carry_the_rule_name_verbatim() {
        for rule in RULES.iter() {
            let tail = format!(" ({})", rule.rule_name);
            assert!(
                rule.message.ends_with(&tail),
                "{} does not end with {tail:?}: {:?}",
                rule.fault,
                rule.message
            );
            let head = &rule.message[..rule.message.len() - tail.len()];
            assert!(!head.is_empty(), "{}: empty message", rule.fault);
            let first = head.chars().next().unwrap();
            assert!(
                first.is_ascii_uppercase() || first == '"' || first == '\'',
                "{}: message starts with {first:?}",
                rule.fault
            );
            assert!(rule.tag_line > 155_000 && rule.attrs_line > 157_000);
        }
        for rule in NO_FAULT_RULES.iter() {
            let tail = format!(" ({})", rule.rule_name);
            assert!(rule.message.ends_with(&tail), "{:?}", rule.message);
        }
    }

    /// The split is a number, not a hope: implemented + semantic + unproduced = 113.
    ///
    /// The two baselines moved with the 1.1 alignment: `implemented` is 50 (20 kind-only rows +
    /// 30 syntax handlers — ref 49 is gone, refs 17/66 left `Kind` for `Syntax`, ref 162 arrived)
    /// and `semantic` is 62 (29 kept + 33 of 1.1's own rows), out of which `SEMANTIC_LITE_RULES`
    /// wires `N` rows through the semantic-lite pass.
    #[test]
    fn criterion_split_is_counted() {
        let implemented = implemented_rules().count();
        let semantic = semantic_rules().count();
        let unproduced = unproduced_rules().count();
        assert_eq!(
            implemented,
            50 + SEMANTIC_LITE_RULES.len(),
            "20 kind-only rows + 30 syntax handlers + the rows the semantic-lite pass wires"
        );
        assert_eq!(
            semantic,
            62 - SEMANTIC_LITE_RULES.len(),
            "handlers that still need a type computation"
        );
        assert_eq!(
            unproduced, 1,
            "10605145 是 1.1 里唯一 declared-but-not-produced 的 ref"
        );
        assert_eq!(implemented + semantic + unproduced, RULES.len());
        assert_eq!(NO_FAULT_RULES.len(), 3);
        let refs: Vec<u16> = NO_FAULT_RULES
            .iter()
            .map(|rule| rule.cook_book_ref)
            .collect();
        assert_eq!(refs, [118, 127, 147]);
        assert_eq!(code_of(refs[0]), "10605118");
        assert_eq!(code_of(refs[1]), "10605127");
        assert_eq!(code_of(refs[2]), "10605147");
        for rule in semantic_rules() {
            assert!(
                matches!(rule.criterion, Criterion::Semantic(reason) if !reason.is_empty()),
                "{} has no reason",
                rule.fault
            );
        }
        let mut wired: Vec<(u16, u8)> = RULES
            .iter()
            .filter(|rule| rule.semantic_lite())
            .map(|rule| (rule.cook_book_ref, rule.fault_id))
            .collect();
        wired.sort_unstable();
        let declared: Vec<(u16, u8)> = SEMANTIC_LITE_RULES
            .iter()
            .map(|rule| (rule.cook_book_ref, rule.fault_id))
            .collect();
        assert_eq!(
            wired, declared,
            "the wired rows and SEMANTIC_LITE_RULES must name the same (code, fault) pairs"
        );
        for rule in SEMANTIC_LITE_RULES {
            let row = RULES
                .iter()
                .find(|row| {
                    row.cook_book_ref == rule.cook_book_ref && row.fault_id == rule.fault_id
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{} has no row for fault {}",
                        rule.cook_book_ref, rule.fault_id
                    )
                });
            assert!(
                matches!(row.criterion, Criterion::Semantic(_)),
                "{} was already produced by the syntax pass",
                row.code()
            );
        }
    }

    /// `10605145` (`arkts-strict-typing`) is the one fault with a `faultsAttrs` entry and a
    /// message but no `incrementCounters` call site, so it must never be produced.
    #[test]
    fn strict_diagnostic_is_marked_unproduced() {
        let rule = rule_for_code("10605145").expect("arkts-strict-typing row");
        assert_eq!(rule.fault, "StrictDiagnostic");
        assert_eq!(rule.code(), "10605145");
        assert_eq!(rule.level, Level::Error);
        assert!(matches!(rule.criterion, Criterion::Unproduced(reason) if reason.contains("§4.2")));
        assert!(!rule.criterion.implemented());
    }

    /// hvolt's existing `10605008` is the table's `AnyType`/`UnknownType` rows: same code, same
    /// message, anchored on the type the way `ets_checker.rs` already anchors it.
    #[test]
    fn hvolt_existing_any_unknown_rule_is_in_the_table() {
        let any = rule_for_fault(0).expect("AnyType");
        let unknown = RULES
            .iter()
            .find(|rule| rule.fault == "UnknownType")
            .expect("UnknownType");
        assert_eq!(any.code(), "10605008");
        assert_eq!(unknown.code(), "10605008");
        assert_eq!(any.rule_name, "arkts-no-any-unknown");
        assert_eq!(any.message, unknown.message);
        let found = lint("let a: any;\nlet b: unknown;\n");
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].line, found[0].column), (1, 8));
        assert_eq!((found[1].line, found[1].column), (2, 8));
        assert_eq!(found[0].level, Level::Error);
        assert_eq!(
            found[0].message,
            r#"Use explicit types instead of "any", "unknown" (arkts-no-any-unknown)"#
        );
    }

    /// hvolt's other existing code, `10505001`, is not an ArkTS fault: it is the TSC namespace's
    /// fallback code (`SUBSYSTEM_CODE + ERROR_TYPE_CODE + EXTENSION_CODE`, `typescript.js:42320`),
    /// printed for TypeScript's own diagnostics, so no appendix row owns it.
    #[test]
    fn tsc_code_10505001_is_not_an_arkts_rule() {
        assert_eq!(
            format!("{TSC_SUBSYSTEM_CODE}{ERROR_TYPE_CODE}{TSC_EXTENSION_CODE}"),
            "10505001"
        );
        assert!(rule_for_code("10505001").is_none());
        assert!(!RULES.iter().any(|rule| rule.code() == "10505001"));
        // The TSC namespace remaps exactly two TS codes, and 10505127 is not 10605127.
        assert!(rule_for_code("10505127").is_none());
        assert!(NO_FAULT_RULES.iter().any(|rule| rule.cook_book_ref == 127));
    }

    // ── kind-only rules (`LinterConfig.incrementOnlyTokens`) ─────────────────────────────────

    #[test]
    fn rule_10605002_symbol_type() {
        assert_eq!(codes("let s: symbol;"), ["10605002"]);
    }

    #[test]
    fn rule_10605003_private_identifier() {
        assert_eq!(codes("class A { #x = 1; }"), ["10605003"]);
    }

    #[test]
    fn rule_10605014_call_signature() {
        assert_eq!(codes("let f: { (): void };"), ["10605014", "10605040"]);
    }

    #[test]
    fn rule_10605015_constructor_type() {
        assert_eq!(codes("let f: { new (): void };"), ["10605015", "10605040"]);
    }

    #[test]
    fn rule_10605017_index_member() {
        assert_eq!(codes("interface I { [k: string]: number }"), ["10605017"]);
        assert_eq!(codes("class A { [k: string]: number }"), ["10605017"]);
    }

    #[test]
    fn rule_10605019_intersection_type() {
        assert_eq!(codes("type T = A & B;"), ["10605019"]);
    }

    #[test]
    fn rule_10605021_this_type() {
        assert_eq!(
            codes("class A { m(): this { return this; } }"),
            ["10605021"]
        );
    }

    #[test]
    fn rule_10605022_conditional_type() {
        assert_eq!(codes("type T<U> = U extends string ? 1 : 2;"), ["10605022"]);
    }

    #[test]
    fn rule_10605028_indexed_access_type() {
        assert_eq!(codes("type T = A[B];"), ["10605028"]);
    }

    #[test]
    fn rule_10605060_type_query() {
        // `typeof` in a *type* position; the expression form is allowed (`158805`).
        assert_eq!(codes("type T = typeof o;"), ["10605060"]);
        assert_eq!(codes("const t = typeof o;"), Vec::<String>::new());
    }

    /// `10605037` 没有行：1.1 的 `incrementOnlyTokens`（`typescript.js:162857-162880`）没有
    /// `RegularExpressionLiteral`，`faultsAttrs2`（`162425-162538`）也没有 `cookBookRef` 37，
    /// 所以正则字面量在参考侧一声不响。语料触发次数 **0**（557 个 fixture 的金标 0 行）。
    #[test]
    fn rule_10605037_regexp_literal_is_not_produced() {
        assert_eq!(codes("const r = /a/;"), Vec::<String>::new());
        assert_eq!(codes("const r = /ab+c/gi;"), Vec::<String>::new());
        assert!(rule_for_code("10605037").is_none(), "ref 37 has no row");
    }

    #[test]
    fn rule_10605040_object_type_literal() {
        assert_eq!(codes("type T = { a: number };"), ["10605040"]);
    }

    #[test]
    fn rule_10605054_jsx() {
        // JSX only reaches the AST through a `tsx` view; `.ets` files never parse it.
        assert_eq!(codes("let e = 1;"), Vec::<String>::new());
        assert_eq!(
            codes_in("let e = <div a=\"1\" />;", SourceLanguage::Tsx),
            ["10605054"]
        );
    }

    #[test]
    fn rule_10605059_delete_operator() {
        assert_eq!(codes("let o: any; delete o.x;"), ["10605008", "10605059"]);
    }

    #[test]
    fn rule_10605066_in_operator() {
        assert_eq!(codes("let o = {}; if (\"a\" in o) {}"), ["10605066"]);
        // 锚是 `in` token（金标 `fixtures/arkts-in-operator` 7:19；表达式起点在 7:11）。
        let source = "let o = {}; if (\"a\" in o) {}";
        let found = lint(source);
        let at = found
            .iter()
            .find(|diagnostic| diagnostic.code == "10605066")
            .expect("in operator");
        assert_eq!(at.column, source.find("in").unwrap() + 1);
    }

    #[test]
    fn rule_10605083_mapped_type() {
        assert_eq!(codes("type T = { [K in \"a\"]: number };"), ["10605083"]);
    }

    #[test]
    fn rule_10605084_with_statement() {
        // `with` only parses outside strict mode, so this needs the script view.
        assert_eq!(codes_in("with (o) {}", ts_script()), ["10605084"]);
    }

    #[test]
    fn rule_10605094_generators() {
        // `YieldExpression` (fault 10) and `GeneratorFunction` (fault 48) share this code.
        assert_eq!(
            codes("function* g() { yield 1; }"),
            ["10605094", "10605094"]
        );
        assert_eq!(codes("class A { *m() {} }"), ["10605094"]);
    }

    #[test]
    fn rule_10605096_is_operator() {
        assert_eq!(
            codes("function f(x: unknown): x is string { return true; }"),
            ["10605008", "10605096"]
        );
    }

    #[test]
    fn rule_10605106_constructor_funcs() {
        assert_eq!(codes("type T = new () => void;"), ["10605106"]);
    }

    #[test]
    fn rule_10605121_import_assignment() {
        assert_eq!(codes("import x = require(\"y\");"), ["10605121"]);
    }

    #[test]
    fn rule_10605130_umd_module_definition() {
        assert_eq!(codes("export as namespace Foo;"), ["10605130"]);
    }

    // ── handler rules with a syntax-only guard ───────────────────────────────────────────────

    #[test]
    fn rule_10605005_no_var() {
        assert_eq!(codes("var a = 1;"), ["10605005"]);
        assert_eq!(codes("let a = 1; const b = 2;"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605016_multiple_static_blocks() {
        assert_eq!(codes("class A { static {} static {} }"), ["10605016"]);
        assert_eq!(codes("class A { static {} }"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605025_parameter_properties() {
        assert_eq!(
            codes("class A { constructor(public x: number) {} }"),
            ["10605025"]
        );
        assert_eq!(
            codes("class A { constructor(readonly x: number) {} }"),
            ["10605025"]
        );
        assert_eq!(
            codes("class A { constructor(x: number) {} }"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn rule_10605046_function_expressions() {
        assert_eq!(codes("const f = function () { return 1; };"), ["10605046"]);
    }

    /// `10605049` 没有行 —— 1.0-only 的五条里，只有这一条**曾经真的在产出**，也就是唯一真制造过
    /// 假阳性的那一条：1.1 的 `FaultID2`（`162301-162417`）没有 `LambdaWithTypeParameters`，
    /// `cookBookTag2[49]` 是空串，`faultsAttrs2` 没有 `FaultAttributes(49)`，`TypeScriptLinter2`
    /// 里也没有任何以它为目标的产出点（1.1 的数值 id `49` 是 `EnumMemberNonConstInit`，两回事）。
    ///
    /// 所以泛型箭头函数在参考侧不报，这里也不许报。删掉它之前，`<T>(x: T) => x` 会让 hvolt 打一条
    /// 参考侧不会打的 `10605049`。语料触发次数 **0**（金标 0 行）—— 这正是它没被门禁抓到的原因。
    #[test]
    fn rule_10605049_generic_lambdas_are_not_produced() {
        // 1.1 只在函数表达式上报 `FunctionExpression`（ref 46 / id 20），泛型不额外算一条。
        assert_eq!(
            codes("const f = function <T>(x: T) { return x; };"),
            ["10605046"]
        );
        // 负例：1.0 会给它 `10605049`，1.1 什么都不给。
        assert_eq!(codes("const g = <T>(x: T) => x;"), Vec::<String>::new());
        assert_eq!(codes("const g = <T,>(x: T): T => x;"), Vec::<String>::new());
        assert_eq!(codes("const g = (x: number) => x;"), Vec::<String>::new());
        assert_eq!(
            codes("const h = async <T>(x: T): Promise<T> => x;"),
            Vec::<String>::new()
        );
        assert!(rule_for_code("10605049").is_none(), "ref 49 has no row");
    }

    #[test]
    fn rule_10605050_class_literals() {
        assert_eq!(codes("const C = class {};"), ["10605050"]);
    }

    #[test]
    fn rule_10605053_type_assertion() {
        assert_eq!(
            codes("let y: any; let x = <number>y;"),
            ["10605008", "10605053"]
        );
    }

    #[test]
    fn rule_10605069_destructuring_assignment() {
        assert_eq!(
            codes("let a = 1; let b = 2; [a, b] = [b, a];"),
            ["10605069"]
        );
        assert_eq!(codes("let a = 1; a = 2;"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605071_comma_outside_for_loops() {
        assert_eq!(codes("let a = (1, 2);"), ["10605071"]);
        // The for-header exemption (`typescript.js:158530-158560`).
        assert_eq!(
            codes("for (let i = 0, j = 1; i < 2; i++, j++) {}"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn rule_10605074_destructuring_declarations() {
        assert_eq!(codes("let { a } = o;"), ["10605074"]);
        assert_eq!(codes("let [a] = o;"), ["10605074"]);
        assert_eq!(codes("let a = o;"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605079_types_in_catch() {
        assert_eq!(codes("try {} catch (e: any) {}"), ["10605008", "10605079"]);
        assert_eq!(codes("try {} catch (e) {}"), Vec::<String>::new());
        // 锚是 catch 子句的参数名（金标 `fixtures/unsupported-syntax` 12:12，`catch` 在 12:5）。
        let source = "try {} catch (e: any) {}";
        let found = lint(source);
        let at = found
            .iter()
            .find(|diagnostic| diagnostic.code == "10605079")
            .expect("catch");
        assert_eq!(at.column, source.find("e:").unwrap() + 1);
    }

    #[test]
    fn rule_10605080_for_in() {
        assert_eq!(codes("for (const k in o) {}"), ["10605080"]);
        // 锚是 `in`（金标 `fixtures/arkts-for-in` 8:18，`for` 在 8:3）。
        let source = "for (const k in o) {}";
        let found = lint(source);
        let at = found
            .iter()
            .find(|diagnostic| diagnostic.code == "10605080")
            .expect("for-in");
        assert_eq!(at.column, source.find("in").unwrap() + 1);
    }

    #[test]
    fn rule_10605091_destructuring_parameters() {
        assert_eq!(
            codes("function f({ a }: { a: number }) {}"),
            ["10605040", "10605091"]
        );
        assert_eq!(codes("function f(a: number) {}"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605092_nested_functions() {
        assert_eq!(
            codes("function outer() { function inner() {} }"),
            ["10605092"]
        );
        assert_eq!(codes("function f() {}"), Vec::<String>::new());
        assert_eq!(
            codes("namespace N { function f() {} }"),
            Vec::<String>::new(),
            "a module block is not a local scope for this rule"
        );
    }

    #[test]
    fn rule_10605093_standalone_this() {
        assert_eq!(codes("function f() { return this; }"), ["10605093"]);
        // 锚是 `this` 本身（金标 `fixtures/ts-standalone-this` 3:10、`arkts-object-shapes`
        // 15:10、`class-static-this` 6:12），不是函数声明。
        let source = "function f() { return this; }";
        let found = lint(source);
        assert_eq!(found[0].column, source.find("this").unwrap() + 1);
        // `reportThisKeywordsInScope` 逐个别：同一个函数里两处 `this` 两条。
        assert_eq!(
            codes("function f() { return [this, this]; }"),
            ["10605093", "10605093"]
        );
        // 静态方法里的 `this`（金标 `class-static-this`），同样锚在 `this`。
        let source = "class A { static m() { return this; } }";
        let found = lint(source);
        assert_eq!(
            found
                .iter()
                .filter(|diagnostic| diagnostic.code == "10605093")
                .map(|diagnostic| diagnostic.column)
                .collect::<Vec<_>>(),
            [source.find("this").unwrap() + 1]
        );
        // `hasValidContext` (`typescript.js:163665`): inside a class, no report.
        assert_eq!(
            codes("class A { m() { const g = function () { return this; }; return g; } }"),
            ["10605046"]
        );
    }

    #[test]
    fn rule_10605116_ns_statements() {
        assert_eq!(codes("namespace N { if (true) {} }"), ["10605116"]);
        assert_eq!(codes("namespace N { let x = 1; }"), Vec::<String>::new());
    }

    /// `10605119` 在参考侧不产出：1.1 的 `faultsAttrs2` 没有 cookBookRef 119，
    /// 裸 import 由 `10311008` 报（`fixtures/kit-empty-import`）。
    #[test]
    fn rule_10605119_side_effects_imports_is_not_produced() {
        assert_eq!(codes("import \"mod\";"), Vec::<String>::new());
        assert_eq!(codes("import x from \"mod\";"), Vec::<String>::new());
        assert!(rule_for_code("10605119").is_none(), "ref 119 has no row");
    }

    /// `10605120` 同理：1.1 没有 cookBookRef 120，`default as` 由 `10505001` 报
    /// （`fixtures/import-default-as` 2:10）。
    #[test]
    fn rule_10605120_import_default_as_is_not_produced() {
        assert_eq!(
            codes("import { default as d } from \"mod\";"),
            Vec::<String>::new()
        );
        assert_eq!(codes("import d from \"mod\";"), Vec::<String>::new());
        assert!(rule_for_code("10605120").is_none(), "ref 120 has no row");
    }

    #[test]
    fn rule_10605126_export_assignment() {
        assert_eq!(codes("export = 1;"), ["10605126"]);
    }

    #[test]
    fn rule_10605128_ambient_module_declaration() {
        assert_eq!(codes("declare module \"m\" {}"), ["10605128"]);
        assert_eq!(codes("declare namespace N {}"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605129_module_wildcards() {
        assert_eq!(codes("declare module \"a*b\" {}"), ["10605128", "10605129"]);
        assert_eq!(codes("declare module \"ab\" {}"), ["10605128"]);
    }

    #[test]
    fn rule_10605132_new_target() {
        assert_eq!(codes("function f() { new.target; }"), ["10605132"]);
    }

    #[test]
    fn rule_10605134_definite_assignment() {
        let found = lint("class A { x!: number; }");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "10605134");
        assert_eq!(
            found[0].level,
            Level::Warning,
            "the reference's warning bit"
        );
        assert_eq!(codes("class A { x: number; }"), Vec::<String>::new());
        // `@Sendable` 类的字段归 10605155（`fixtures/arkts-sendable-definite` 金标只有 4:3）。
        assert_eq!(
            codes("@Sendable\nclass S { ready!: number; }"),
            Vec::<String>::new()
        );
        // 局部变量不判（`fixtures/definite-assign` 金标 0 字节）。
        assert_eq!(
            codes("function f() { let v!: number; return v; }"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn rule_10605142_const_assertion() {
        assert_eq!(codes("let x = { a: 1 } as const;"), ["10605142"]);
        assert_eq!(codes("let y: any; let x = y as number;"), ["10605008"]);
        // 锚是 `as`（金标 `fixtures/arkts-as-const` 3:23；表达式起点在 3:16）。
        let source = "let x = { a: 1 } as const;";
        let found = lint(source);
        let at = found
            .iter()
            .find(|diagnostic| diagnostic.code == "10605142")
            .expect("as const");
        assert_eq!(at.column, source.find("as").unwrap() + 1);
    }

    #[test]
    fn rule_10605143_import_assertions() {
        assert_eq!(
            codes("const p = import(\"m\", { assert: { type: \"json\" } });"),
            ["10605143"]
        );
        assert_eq!(codes("const p = import(\"m\");"), Vec::<String>::new());
    }

    #[test]
    fn rule_10605146_error_suppression() {
        assert_eq!(codes("// @ts-ignore\nlet a = 1;"), ["10605146"]);
        assert_eq!(codes("/* @ts-nocheck */\nlet a = 1;"), ["10605146"]);
        assert_eq!(codes("// @ts-expect-error\nlet a = 1;"), ["10605146"]);
        assert_eq!(
            codes("// a plain comment\nlet a = 1;"),
            Vec::<String>::new()
        );
        let found = lint("// @ts-ignore\nlet a = 1;");
        assert_eq!(
            (found[0].line, found[0].column),
            (1, 1),
            "anchored at `comment.pos`"
        );
    }

    /// `10605148` 在参考侧不产出：1.1 的 `faultsAttrs2` 没有 cookBookRef 148，
    /// 552 份金标里非 ArkUI 装饰器 139 处一条不打。
    #[test]
    fn rule_10605148_unsupported_decorators_is_not_produced() {
        assert_eq!(codes("@Foo() class A {}"), Vec::<String>::new());
        assert_eq!(codes("@Component class A {}"), Vec::<String>::new());
        assert_eq!(codes("@Builder() function f() {}"), Vec::<String>::new());
        assert!(rule_for_code("10605148").is_none(), "ref 148 has no row");
    }

    /// `10605162` 是 1.1 那 34 行里唯一真接线的规则：`"use shared"` 模块里的裸 import。
    /// 语料触发次数 **0**（557 个 fixture 没有 shared 模块），所以只能靠这条单测锁住。
    #[test]
    fn rule_10605162_shared_module_side_effect_import() {
        // shared 模块 + 裸 import → 10605162（同一语句还会撞上 misplaced-import，故用 contains）
        let found = codes("\"use shared\";\nimport \"m\";\n");
        assert!(found.contains(&"10605162".to_string()), "{found:?}");
        // 不是 shared 模块：不许报
        assert_eq!(codes("import \"m\";\n"), Vec::<String>::new());
        // 有 importClause 就不是 side-effect-only
        let found = codes("\"use shared\";\nimport x from \"m\";\n");
        assert!(!found.contains(&"10605162".to_string()), "{found:?}");
        // 指令不在第一条非 import 位置（`let` 之后只是普通表达式语句，进不了 directives）
        let found = codes("let a = 1;\n\"use shared\";\nimport \"m\";\n");
        assert!(!found.contains(&"10605162".to_string()), "{found:?}");
        assert_eq!(
            rule_for_code("10605162").map(|rule| rule.level),
            Some(Level::Error)
        );
    }

    #[test]
    fn rule_10605150_misplaced_imports() {
        assert_eq!(
            codes("let a = 1; import * as m from \"mod\";"),
            ["10605150"]
        );
        assert_eq!(
            codes("import * as m from \"mod\"; let a = 1;"),
            Vec::<String>::new()
        );
        // A bare import that is also misplaced is only the misplaced one: `10605119`
        // 不属于参考侧跑的这套 linter（1.1 没有 cookBookRef 119）。
        assert_eq!(codes("let a = 1; import \"mod\";"), ["10605150"]);
    }

    /// Every implemented row must actually fire on some snippet: the guard against a row that is
    /// claimed in the table but unreachable in [`lint`].
    #[test]
    fn every_implemented_row_fires_somewhere() {
        let sources = [
            "class A { #x = 1; }",
            "let a: any; let b: unknown; let s: symbol;",
            "type Q = typeof o;",
            "let f: { (): void; new (): void };",
            "interface I { [k: string]: number; new (): void; }",
            "type T = A & B; type C = A extends B ? 1 : 2;",
            "class A { m(): this {} }",
            "type T = A[B]; type M = { [K in \"a\"]: 1 };",
            "const r = /a/; const o = {}; delete o.x; if (\"a\" in o) {}",
            "function* g() { yield 1; } class B { *m() {} }",
            "function f(x: unknown): x is string { return true; }",
            "type T = new () => void; import x = require(\"y\");",
            "export as namespace Foo; export = 1;",
            "var a = 1; class C { static {} static {} }",
            "class D { constructor(public x: number) {} }",
            "const f = function <T>(x: T) { return x; }; const g = <T>(y: T) => y;",
            "const C2 = class {};",
            "let y: any; let x = <number>y; let z = { a: 1 } as const;",
            "let a2 = 1; let b2 = 2; [a2, b2] = [b2, a2]; let c = (1, 2);",
            "let { a: a3 } = o; try {} catch (e: any) {} for (const k in o) {}",
            "function h({ a }: { a: number }) {} function outer() { function inner() {} }",
            "function self() { return this; }",
            "namespace N { if (true) {} }",
            "declare module \"a*b\" {}",
            "import \"m1\"; import { default as d } from \"m2\";",
            "let q = 1; import * as m2 from \"m3\";",
            "\"use shared\";\nimport \"m\";\n",
            "function nt() { new.target; }",
            "class E { x!: number; }",
            "// @ts-ignore\n@Foo() class F {}",
            "const p = import(\"m\", { assert: { type: \"json\" } });",
            // [semantic-lite-snippets:append-here]
            // B3 row: a class handed back as a value — the one position the goldens measure.
            "class Holder9 {}\nfunction hand9() {\n  return Holder9;\n}\n",
            // B1 三条：内置 `globalThis`（读成值）、赋值建出的 `Method|Assignment` 成员、以及
            // `Function.bind` 的全限定名。
            "function touch8(): void {\n  globalThis.anything = 1;\n}\n",
            "function tagged8(): void {}\ntagged8.extra = function (): void {};\n",
            "function plain8(): number {\n  return 1;\n}\nconst bound8 = plain8.bind(null);\n",
            // §5 A 档：重载集里 `@Sendable` 不一致，与 `new taskpool.Task(fn)` 的并发实参。
            "@Sendable\nfunction share5(): number;\nfunction share5(): number {\n  return 1;\n}\n",
            "import taskpool from \"@ohos.taskpool\";\nfunction work5(): void {}\nnew taskpool.Task(work5);\n",
            // B2 三条：`isSendableType` 的类型实参、`as` 断言的目标、`@Sendable` 别名的断言。
            "@Sendable\nclass Gossip5B<T = Plain5B> {}\nclass Plain5B {}\n",
            "@Sendable\nclass Shared5B {}\nclass Plain5C {}\nconst cast5B = new Plain5C() as Shared5B;\n",
            "@Sendable\ntype SharedFn5B = () => number;\nfunction plain5B(): number {\n  return 1;\n}\nconst cast5C = plain5B as SharedFn5B;\n",
            // P5 row: a thrown class that derives from nothing the stdlib calls an error.
            "class Thing5 {}\nfunction boom5(): void {\n  throw new Thing5();\n}\n",
            // P3 rows: the unary operand and the mixed enum member.
            "const text1 = \"42\";\nconst parsed1 = +text1;\n",
            "enum Mixed1 {\n  A = 1,\n  B = \"b\",\n}\n",
            // batch 4 snippets
            "type Alias5 = ESObject;\n",
            // batch 3 snippets
            "const key4 = \"a\";\nclass Computed4 { [key4]: number = 1; }\n",
            "class Point4 { x: number = 0; }\nfunction readPoint4(p: Point4) { return p[\"x\"]; }\n",
            "class Host4 { m(): number { return 1; } }\nfunction reassign4(h: Host4) { h.m = () => 2; }\n",
            "const one4 = 1;\nconst check4 = one4 instanceof Number;\n",
            "function spread4(source: Record<string, number>) { return { ...source }; }\n",
            // batch 2 snippets
            "namespace Box1 { export const v = 1; }\nconst asObject1 = Box1;\n",
            "type Only1 = Exclude<string, number>;\n",
            "const frozen1 = Object.freeze({});\n",
            "interface P1 { m(): number; }\ninterface P2 { m(): string; }\ninterface P3 extends P1, P2 {}\n",
            // P4 row: a function that writes no return type, handing back a call to one that
            // writes none either.
            "function p4Callee() {\n  return 1;\n}\nfunction p4Caller() {\n  return p4Callee();\n}\n",
            // P4 row: an object literal's numeric key with no `Record` context.
            "function p4Keys() {\n  return { 1: 2 };\n}\n",
            // batch 1 snippets
            "interface Shape1 {}\nclass Shape1 {}\n",
            "interface Double1 { x: number; }\ninterface Double1 { y: string; }\n",
            "enum Colour1 { Red }\nenum Colour1 { Blue }\n",
            "class Holder1 {}\ninterface Reader1 extends Holder1 {}\n",
            "class ImplBase1 {}\nclass Impl1 implements ImplBase1 {}\n",
        ];
        let mut produced: HashSet<String> = HashSet::new();
        for source in sources {
            produced.extend(codes(source));
        }
        // The script-only and tsx views are separate parses.
        produced.extend(codes_in("with (o) {}", ts_script()));
        produced.extend(codes_in("let e = <div />;", SourceLanguage::Tsx));
        let missing: Vec<String> = implemented_rules()
            .map(Rule::code)
            .filter(|code| !produced.contains(code))
            .collect();
        assert!(
            missing.is_empty(),
            "implemented but never produced: {missing:?}"
        );
    }

    // ── the semantic-lite pass: one trigger and one legal counterpart per rule ────────────────

    /// `10605090` (ref 90, fault 24): P4's cheapest signature question — the **callee's own
    /// declaration** writes no return type. The negative is the same shape with an annotated
    /// callee, which the reference accepts.
    #[test]
    fn rule_10605090_is_judged_by_the_callee_declaration() {
        assert_semantic_rule(
            90,
            "function p4Inner() {\n  return 1;\n}\nfunction p4Outer() {\n  return p4Inner();\n}\n",
            "function p4Typed(): number {\n  return 1;\n}\nfunction p4Quiet() {\n  return p4Typed();\n}\n",
        );
        // A method is the same question with the method's name as the anchor.
        let method = codes("class P4Host {\n  m() {\n    return 1;\n  }\n}\n");
        assert!(
            !method.contains(&"10605090".to_string()),
            "a method returning a literal is not limited: {method:?}"
        );
        let limited = codes(
            "function p4Free() {\n  return 1;\n}\nclass P4Host2 {\n  m() {\n    return p4Free();\n  }\n}\n",
        );
        assert!(
            limited.contains(&"10605090".to_string()),
            "a method handing back an unannotated call is limited: {limited:?}"
        );
    }

    /// `10605001`(5) `LiteralAsPropertyName`: the two AST-only sites, and the object-literal site
    /// that P4's contextual type decides. `Record` is the reference's `isStdRecordType2`
    /// exemption; a `Record`-typed literal is the legal counterpart.
    #[test]
    fn rule_10605001_fault_5_is_judged_by_the_contextual_type() {
        let class_field = codes("class P4Keys1 { 1: number = 0; }\n");
        assert!(
            class_field.contains(&"10605001".to_string()),
            "a numeric class field is a literal property name: {class_field:?}"
        );
        let interface_member = codes("interface P4Keys2 { 1: number; }\n");
        assert!(
            interface_member.contains(&"10605001".to_string()),
            "a numeric interface property is a literal property name: {interface_member:?}"
        );
        let untyped = codes("function p4Literal() {\n  return { 1: 2 };\n}\n");
        assert!(
            untyped.contains(&"10605001".to_string()),
            "an object literal with no contextual type has no exemption: {untyped:?}"
        );
        let record =
            codes("function p4Record(): Record<string, number> {\n  return { 1: 2 };\n}\n");
        assert!(
            !record.contains(&"10605001".to_string()),
            "a `Record` context exempts the numeric key: {record:?}"
        );
    }

    /// `10605004`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605004_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            4,
            "interface Shape1 {}\nclass Shape1 {}\n",
            "interface Quiet1 {}\ninterface Quiet1 {}\n",
        );
    }

    /// `10605103`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605103_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            103,
            "interface Double1 { x: number; }\ninterface Double1 { y: string; }\n",
            "interface Single1 { x: number; }\n",
        );
    }

    /// `10605113`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605113_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            113,
            "enum Colour1 { Red }\nenum Colour1 { Blue }\n",
            "enum Only1 { Red }\n",
        );
    }

    /// `10605104`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605104_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            104,
            "class Holder1 {}\ninterface Reader1 extends Holder1 {}\n",
            "interface Base1 {}\ninterface Child1 extends Base1 {}\n",
        );
    }

    /// `10605051`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605051_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            51,
            "class ImplBase1 {}\nclass Impl1 implements ImplBase1 {}\n",
            "interface Iface1 {}\nclass Impl2 implements Iface1 {}\n",
        );
    }

    /// `10605114`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605114_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            114,
            "namespace Box1 { export const v = 1; }\nconst asObject1 = Box1;\n",
            "namespace Box2 { export const v = 1; }\nconst member2 = Box2.v;\n",
        );
    }

    /// `10605138`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605138_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            138,
            "type Only1 = Exclude<string, number>;\n",
            "type Items1 = Array<number>;\n",
        );
    }

    /// `10605144`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605144_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            144,
            "const frozen1 = Object.freeze({});\n",
            "const box3 = { freeze() { return 1; } };\nconst value3 = box3.freeze();\n",
        );
    }

    /// `10605102`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605102_is_judged_by_the_symbol_table() {
        assert_semantic_rule(102, "interface P1 { m(): number; }\ninterface P2 { m(): string; }\ninterface P3 extends P1, P2 {}\n", "interface Q1 { m(): number; }\ninterface Q2 { m(): number; }\ninterface Q3 extends Q1, Q2 {}\n");
    }

    /// `10605001`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605001_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            1,
            "const key4 = \"a\";\nclass Computed4 { [key4]: number = 1; }\n",
            "class Computed5 { [\"a\"]: number = 1; }\n",
        );
    }

    /// `10605029`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605029_is_judged_by_the_symbol_table() {
        assert_semantic_rule(29, "class Point4 { x: number = 0; }\nfunction readPoint4(p: Point4) { return p[\"x\"]; }\n", "function readItems4(items: number[]) { return items[0]; }\n");
    }

    /// `10605052`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605052_is_judged_by_the_symbol_table() {
        assert_semantic_rule(52, "class Host4 { m(): number { return 1; } }\nfunction reassign4(h: Host4) { h.m = () => 2; }\n", "class Host5 { x: number = 0; }\nfunction setField5(h: Host5) { h.x = 1; }\n");
    }

    /// `10605137`: the built-in module object, read as a value. B1's primitive is
    /// [`semantic_types::SemanticTypes::builtin_symbol`] — the `Module|Transient` symbol the
    /// runtime installs, which no declaration here introduces — and the judge asks for it **and**
    /// for a member-access base, because that is the shape the 552 goldens carry
    /// (`fixtures/unsupported-syntax` 6:3) while the bare name is accepted
    /// (`fixtures/globalthis-decl`, whose golden is empty).
    #[test]
    fn rule_10605137_is_judged_by_the_built_in_symbol() {
        assert_semantic_rule(
            137,
            "function touch8(): void {\n  globalThis.anything = 1;\n}\n",
            "function read8(): number {\n  const anyValue = globalThis;\n  return 1;\n}\n",
        );
        // 本地同名绑定不是那个内置符号。
        let shadowed =
            codes("class Box8 {}\nconst globalThis = new Box8();\nglobalThis.anything = 1;\n");
        assert!(
            !shadowed.contains(&"10605137".to_string()),
            "a local `globalThis` is somebody's variable: {shadowed:?}"
        );
    }

    /// `10605139`: the member symbol the binder creates for `f.x = …` on a **function symbol**,
    /// with the two flags `isMethodAssignment2` reads. `Method` follows the value written
    /// (`Property` for anything else) and `Assignment` is unconditional, because the member exists
    /// only because of the assignment — which is why the number-valued shape the corpus carries is
    /// silent.
    #[test]
    fn rule_10605139_is_judged_by_the_member_flags() {
        assert_semantic_rule(
            139,
            "function tagged8(): void {}\ntagged8.extra = function (): void {};\n",
            "function tagged9(): void {}\ntagged9.extra = 1;\n",
        );
        // 不是函数符号的基座：`const alias = target` 的初始化式是名字而不是函数表达式，binder 的
        // `isFunctionSymbol` 为假，成员符号根本不存在。
        let alias = codes(
            "function target9(): void {}\nconst alias9: () => void = target9;\nalias9.extra = function (): void {};\n",
        );
        assert!(
            !alias.contains(&"10605139".to_string()),
            "an annotated alias is not a function symbol: {alias:?}"
        );
    }

    /// `10605140`: the callee's fully-qualified name. `f.bind` on a function value is the lib's
    /// `Function.bind` (`listFunctionBindApis`, `:164935`); a class that declares its own `bind`
    /// resolves to `C.bind`, which that list does not carry.
    #[test]
    fn rule_10605140_is_judged_by_the_fully_qualified_name() {
        assert_semantic_rule(
            140,
            "function plain8(): number {\n  return 1;\n}\nconst bound8 = plain8.bind(null);\n",
            "class Host8 { bind(): void {} }\nconst host8 = new Host8();\nhost8.bind();\n",
        );
        // `apply` / `call` 是 ref 152，由 checker 通道打（`10605152`），这条判据不许碰：
        // 打出来会是 `'Function.bind'` 的措辞。
        let siblings = codes(
            "function plain9(): number {\n  return 1;\n}\nplain9.apply(null, []);\nplain9.call(null);\n",
        );
        assert!(
            !siblings.contains(&"10605140".to_string()),
            "apply/call are ref 152: {siblings:?}"
        );
        assert!(
            !siblings.contains(&"10605152".to_string()),
            "152 is printed by the checker channel, not the linter: {siblings:?}"
        );
    }

    /// `10605065`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605065_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            65,
            "const one4 = 1;\nconst check4 = one4 instanceof Number;\n",
            "class Box6 {}\nconst boxed6 = new Box6();\nconst check6 = boxed6 instanceof Box6;\n",
        );
    }

    /// `10605099`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605099_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            99,
            "function spread4(source: Record<string, number>) { return { ...source }; }\n",
            "function spread5(items: number[]) { return [...items]; }\n",
        );
    }

    /// `10605151`: the judge fires on its trigger and stays quiet on the legal
    /// counterpart.
    #[test]
    fn rule_10605151_is_judged_by_the_symbol_table() {
        assert_semantic_rule(
            151,
            "type Alias5 = ESObject;\n",
            "let value5: ESObject = 1;\n",
        );
    }
    /// `10605055`: the judge fires on its trigger and stays quiet on the legal counterpart.
    #[test]
    fn rule_10605055_is_judged_by_the_operand_type() {
        assert_semantic_rule(
            55,
            "const text1 = \"42\";\nconst parsed1 = +text1;\n",
            "const count1 = 7;\nconst negated1 = -count1;\n",
        );
    }

    /// The anchor is the **operator** (`fixtures/arkts-polymorphic-unops` 2:18 and 3:17), not the
    /// operand and not the declaration.
    #[test]
    fn rule_10605055_anchors_on_the_operator() {
        let source = "const text2 = \"42\";\nconst parsed2 = +text2;\nconst negated2 = -text2;\n";
        // 两行的运算符列，从源码里数出来，不写死。
        let expected: Vec<(usize, usize)> = source
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let offset = line.find(['+', '-'])?;
                Some((index + 1, line[..offset].chars().count() + 1))
            })
            .collect();
        let found = lint(source);
        let columns: Vec<(usize, usize)> = found
            .iter()
            .filter(|diagnostic| diagnostic.code == "10605055")
            .map(|diagnostic| (diagnostic.line, diagnostic.column))
            .collect();
        assert_eq!(columns, expected, "the `+` and the `-`");
    }

    /// The three operators the rule owns, and the operands P3 now types: a literal, a `!`
    /// (boolean), a template string, an array, and a `~` on a fractional literal.
    #[test]
    fn rule_10605055_reads_literal_and_operator_operands() {
        for source in [
            "const negated3 = -true;\n",
            "const negated4 = +`x`;\n",
            "const negated5 = -[1, 2];\n",
            "const negated6 = ~1.5;\n",
        ] {
            assert!(
                codes(source).contains(&"10605055".to_string()),
                "{source:?} must report"
            );
        }
        // 负例：`~1` 是整数常量，`!0` 是 boolean 但不在 `+ - ~` 三条之内，`-1` 是 number。
        for source in [
            "const masked7 = ~1;\n",
            "const flipped7 = !0;\n",
            "const negated7 = -1;\n",
            "const added7 = -1 + -2;\n",
            "let untyped7: any;\nconst negated8 = -untyped7;\n",
        ] {
            assert!(
                !codes(source).contains(&"10605055".to_string()),
                "{source:?} must stay quiet"
            );
        }
    }

    /// `10605111`: the judge fires on its trigger and stays quiet on the legal counterpart.
    #[test]
    fn rule_10605111_is_judged_by_the_folded_member_values() {
        assert_semantic_rule(
            111,
            "enum Mixed1 {\n  A = 1,\n  B = \"b\",\n}\n",
            "enum Numeric1 {\n  A = 1,\n  B = A + 1,\n}\n",
        );
    }

    /// The fold itself: `A + 1` is what makes `fixtures/enum-initializers` legal, and an implicit
    /// member continues the previous number. The first member's kind is the one every other member
    /// is compared with, so a `number` enum that ends in a string reports once, at that member.
    #[test]
    fn rule_10605111_folds_members_before_comparing_them() {
        let legal = [
            // 隐式初值：第一个是 0，后面的 +1（`fixtures/enum-initializers` 的 `Mode`）。
            "enum Mode2 {\n  Off,\n  On,\n}\n",
            // 显式 + 隐式混排。
            "enum Mixed2 {\n  A,\n  B = 5,\n  C,\n}\n",
            // 前一个成员引用后一个的常量表达式。
            "enum Expr2 {\n  A = 1,\n  B = A + 1,\n  C = (B * 2) % 5,\n}\n",
            // 全字符串。
            "enum Named2 {\n  X = 'x',\n  Y = 'y',\n}\n",
        ];
        for source in legal {
            assert_eq!(
                codes(source),
                Vec::<String>::new(),
                "{source:?} is a legal enum"
            );
        }
        // 一个 number 枚举末尾接一个 string 成员：只报那一个成员（金标 3:3）。
        let source = "enum Mixed3 {\n  A = 1,\n  B = 2,\n  C = \"c\",\n}\n";
        let found = lint(source);
        let reported: Vec<(usize, usize)> = found
            .iter()
            .filter(|diagnostic| diagnostic.code == "10605111")
            .map(|diagnostic| (diagnostic.line, diagnostic.column))
            .collect();
        assert_eq!(reported, [(4, 3)], "the member's own name");
        // 反向：string 枚举里接一个 number 成员。
        assert_eq!(
            codes("enum Mixed4 {\n  A = 'a',\n  B = 2,\n}\n"),
            ["10605111"],
            "a number member after a string one is the same fault"
        );
    }

    /// P3 also closes the residual of `10605065` (`InstanceofUnsupported`): its left operand used to
    /// be readable only for numeric/boolean literals — now a unary expression reads back as the
    /// number or boolean it is (`isPrimitiveType2`, `typescript.js:160335`).
    #[test]
    fn rule_10605065_reads_unary_operands() {
        assert!(
            codes("const flag5 = true;\nconst check5 = !flag5 instanceof Boolean;\n")
                .contains(&"10605065".to_string()),
            "`!flag` is a boolean"
        );
        assert!(
            codes("const check6 = -1 instanceof Number;\n").contains(&"10605065".to_string()),
            "`-1` is a number"
        );
        // 负例：字符串不是 `isPrimitiveType2` 认的原始类型。
        assert!(
            !codes("const text6 = \"x\";\nconst check7 = text6 instanceof String;\n")
                .contains(&"10605065".to_string()),
            "a string operand is not `isPrimitiveType2`"
        );
    }
    // [semantic-lite-tests:append-here]

    // ── P5: the inheritance chain ─────────────────────────────────────────────────────────────

    /// The 1-based `(line, column)` a byte offset lands on: the linter's own measurement, read
    /// from the one implementation in `ets_source_map` so a test cannot drift from it. (The
    /// helper used to count *bytes* here; on the ASCII views below the two agree, but only this
    /// spelling stays right for a column that is counted in characters.)
    fn line_of(source: &str, offset: usize) -> (usize, usize) {
        let position = crate::build::compile::ets_source_map::line_column(source, offset);
        (position.line, position.column)
    }

    /// `throw new MyError()` — the commonest legal spelling of `throw`, and the reason P5 is the
    /// one primitive that removes false reports (`work/spec/semantic_gap.md` §4.2).
    #[test]
    fn p5_a_thrown_error_subclass_is_not_a_fault() {
        let source =
            "class MyError extends Error {}\nfunction boom(): void {\n  throw new MyError();\n}\n";
        assert!(
            !codes(source).contains(&"10605087".to_string()),
            "{:?}",
            codes(source)
        );
    }

    /// The same shape two hops up: `isOrDerivedFrom` is transitive.
    #[test]
    fn p5_a_thrown_grandchild_error_is_not_a_fault() {
        let source = "class BaseError extends Error {}\nclass MyError extends BaseError {}\nfunction boom(): void {\n  throw new MyError();\n}\n";
        assert!(!codes(source).contains(&"10605087".to_string()));
    }

    /// A class that derives from nothing the stdlib calls an error is the report.
    #[test]
    fn p5_a_thrown_non_error_class_is_10605087() {
        let source = "class Thing {}\nfunction boom(): void {\n  throw new Thing();\n}\n";
        assert!(
            codes(source).contains(&"10605087".to_string()),
            "{:?}",
            codes(source)
        );
    }

    /// The anchor is the `throw` keyword — `incrementCounters(node, 15)` reports the statement's
    /// `getStart()`, and `fixtures/arkts-throw-as-const` pins that byte at 2:3.
    #[test]
    fn p5_the_throw_fault_is_anchored_on_the_keyword() {
        let source = "function boom(): void {\n  throw \"boom\";\n}\n";
        let diagnostic = lint(source)
            .into_iter()
            .find(|diagnostic| diagnostic.code == "10605087")
            .expect("a string is not an Error");
        assert_eq!((diagnostic.line, diagnostic.column), (2, 3));
    }

    /// A reading the source does not give stays silent: `getTypeAtLocationForLinter` would judge
    /// `box.value`, this layer cannot, and reporting it is the false-report direction (§6.1).
    #[test]
    fn p5_an_unreadable_thrown_type_is_left_alone() {
        let source = "class Box { value: Error = new Error(); }\nfunction boom(box: Box): void {\n  throw box.value;\n}\n";
        assert!(!codes(source).contains(&"10605087".to_string()));
    }

    /// P5 residual for `10605029` (spec §3.1 #4): `isElementAcessAllowed` asks every whitelist
    /// branch through `isOrDerivedFrom`, so a class extending `Array` is indexable.
    #[test]
    fn p5_a_class_extending_an_array_is_indexable() {
        for source in [
            "class Bag extends Array<number> {}\nfunction read(bag: Bag): number {\n  return bag[0];\n}\n",
            "class Table extends Record<string, number> {}\nfunction read(table: Table): number {\n  return table[\"a\"];\n}\n",
        ] {
            assert!(
                !codes(source).contains(&"10605029".to_string()),
                "{source:?} reported {:?}",
                codes(source)
            );
        }
    }

    /// …and a class that reaches nothing whitelisted is still the report, so the residual did not
    /// turn the rule off.
    #[test]
    fn p5_a_class_with_no_whitelisted_base_is_still_reported() {
        let source = "class Point { x: number = 0; }\nfunction read(point: Point): number {\n  return point[0];\n}\n";
        assert!(
            codes(source).contains(&"10605029".to_string()),
            "{:?}",
            codes(source)
        );
    }

    /// P5 residual for `10605099` (spec §3.1 #15): `handleSpreadOp` asks
    /// `isOrDerivedFrom(…, Array | CollectionArray)`.
    #[test]
    fn p5_a_class_extending_an_array_may_be_spread() {
        let source = "class Bag extends Array<number> {}\nfunction fill(bag: Bag): number[] {\n  return [...bag];\n}\n";
        assert!(
            !codes(source).contains(&"10605099".to_string()),
            "{:?}",
            codes(source)
        );
    }

    /// `10905251`: an `@Env` property whose type is none of the five classes — or a child of one.
    /// The accepted shape is the whole point of P5: `MySize extends Size`.
    #[test]
    fn p5_an_env_property_of_a_size_subclass_is_accepted() {
        for view in [
            "@ComponentV2\nclass V {\n  @Env('a.b') size: MySize = new MySize();\n}\nclass Size {}\nclass MySize extends Size {}\n",
            "@ComponentV2\nclass V {\n  @Env('a.b') size: Size = new Size();\n}\nclass Size {}\n",
            "@ComponentV2\nclass V {\n  @Env('a.b') count: number = 0;\n}\n",
            "@ComponentV2\nclass V {\n  @Env('a.b') count = 0;\n}\n",
            "@ComponentV2\nclass V {\n  @Env(WritableEnvKey.fontSize) size: Scroller = new Scroller();\n}\n",
        ] {
            assert_eq!(env_type_faults(view), Vec::new(), "{view:?}");
        }
    }

    #[test]
    fn p5_an_env_property_of_a_non_whitelisted_type_is_10905251() {
        // Anchored on the property's first token, the `@` of `@Env` (`o.getStart()`).
        let view = "@ComponentV2\nclass V {\n  @Env('a.b') size: Scroller = new Scroller();\n}\n";
        let found = env_type_faults(view);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "10905251");
        let (line, column) = line_of(view, view.find("@Env").expect("@Env"));
        assert_eq!((found[0].line, found[0].column), (line, column));
        // `string` is absent from `envAllowTypesAndArgs` on purpose: the reference reports it.
        let string_view = "@ComponentV2\nclass V {\n  @Env('a.b') name: string = '';\n}\n";
        assert_eq!(env_type_faults(string_view).len(), 1);
    }

    /// `10905366`: the nested path must drill down through member types, and the last hop is the
    /// inheritance chain — `Model` inherits `@Trace size` from `BaseModel`.
    #[test]
    fn p5_a_sync_monitor_path_drills_through_the_chain() {
        let accepted = "@ObservedV2\nclass BaseModel {\n  @Trace size: number = 0;\n}\n@ObservedV2\nclass Model extends BaseModel {\n}\n@ComponentV2\nclass V {\n  @Local model: Model = new Model();\n  @SyncMonitor('model.size') onSize() {}\n}\n";
        assert_eq!(sync_monitor_path_faults(accepted), Vec::new());

        // …and each of the three ERROR arms the reference has.
        for view in [
            // a segment nothing declares
            // a segment nothing declares
            "@ObservedV2\nclass Model {\n  @Trace size: number = 0;\n}\n@ComponentV2\nclass V {\n  @Local model: Model = new Model();\n  @SyncMonitor('model.missing') onSize() {}\n}\n",
            // the first segment is not a state variable of the struct
            "@ComponentV2\nclass V {\n  plain: number = 0;\n  @SyncMonitor('plain.size') onSize() {}\n}\n",
            // the path walks into a basic type
            "@ComponentV2\nclass V {\n  @Local count: number = 0;\n  @SyncMonitor('count.size') onSize() {}\n}\n",
        ] {
            let found = sync_monitor_path_faults(view);
            assert_eq!(found.len(), 1, "{view:?} → {found:?}");
            assert_eq!(found[0].code, "10905366");
            // The anchor is `e.pos`: the argument's raw position, i.e. the opening quote —
            // everything between it and the `(` is trivia the reference does not skip.
            let at = view.find("@SyncMonitor('").expect("@SyncMonitor") + "@SyncMonitor(".len();
            let (line, column) = line_of(view, at);
            assert_eq!(
                (found[0].line, found[0].column),
                (line, column),
                "10905366 anchors on `e.pos`: {view:?}"
            );
        }
    }

    /// A name that exists but is not a traced state variable is the reference's **WARN** arm,
    /// which prints no code — so nothing is reported for `10905366`.
    #[test]
    fn p5_an_untraced_member_is_not_10905366() {
        let view = "@ObservedV2\nclass Model {\n  size: number = 0;\n}\n@ComponentV2\nclass V {\n  @Local model: Model = new Model();\n  @SyncMonitor('model.size') onSize() {}\n}\n";
        assert_eq!(sync_monitor_path_faults(view), Vec::new());
    }

    /// Neither `10905xxx` criterion is on this module's channel: `lint` must stay silent for both,
    /// and both must still answer.
    #[test]
    fn p5_the_two_validate_ui_criteria_are_not_on_the_linter_channel() {
        let env = "@ComponentV2\nclass V {\n  @Env('a.b') size: Scroller = new Scroller();\n}\n";
        let monitor = "@ComponentV2\nclass V {\n  @Local count: number = 0;\n  @SyncMonitor('count.size') onSize() {}\n}\n";
        for view in [env, monitor] {
            let produced = codes(view);
            assert!(
                !produced.contains(&"10905251".to_string())
                    && !produced.contains(&"10905366".to_string()),
                "the linter channel carries 10605xxx only: {produced:?}"
            );
        }
        assert_eq!(env_type_faults(env).len(), 1);
        assert_eq!(sync_monitor_path_faults(monitor).len(), 1);
    }
}

// ═══════════════════ C12 · the oxc / typed dual-arm gate ═══════════════════
//
// Every source below is run through both arms: the retained `oxc` `Linter` and
// the typed `syntax_arm`. `compare_diagnostics` (C0, `query::walk`) compares the
// two diagnostic sequences field by field — severity, code, byte offset, line,
// column, message — and order-sensitively; a parse failure or a recovery region
// is carried on the arm and never read as "no violation".
//
// The comparable set is mechanical: every row `implemented()` and not
// `semantic_lite()` — the syntax rows. The 29 semantic-lite rows (C13) and the
// two UI judges (`UiSyntaxJudge` / `ui_syntax_faults`) are out of this batch on
// purpose.
// ═══════════════════ C13 · the typed semantic-lite arm ═══════════════════
//
// `SemanticLite` above judges the 29 rows of `SEMANTIC_LITE_RULES` on an `oxc`
// AST through `oxc_ast_visit`. This module asks the same questions of hvolt's
// own tree: one C0 walker pass (`crate::syntax::query::walk`) over the
// `SyntaxTree`, every node dispatched on the facade view it carries, and every
// semantic reading taken from the typed face (`TypedSemantics`, `TypedSymbols`,
// `query::lite::LiteTypes`) instead of `SemanticTypes`. The two UI judges
// (`UiSyntaxJudge` / `ui_syntax_faults`) get the same treatment in
// `TypedUiJudge` below. The `oxc` arm stays compiled and untouched: both arms
// run on the same source, and `typed_semantic_gate` compares their findings
// field by field (code, byte offset, line, column, severity, message, order)
// through C0's `compare_diagnostics`.
//
// The arm is behind `feature = "syntax"` (the tree only exists there) and is
// not wired into `lint_with_imports`: C14 owns the integration and the default
// arm's product must not move.
#[cfg(feature = "syntax")]
mod typed_semantic_arm {
    #![allow(dead_code)] // C14 wires the arm; C13 reaches it from the gate only.

    use std::collections::{HashMap, HashSet};

    use crate::build::stage::semantic_types::{
        self, BuiltinSymbol, ConstValue, HeritageKind, LiteType, SpanKey, SymbolKind,
        TypedSemantics, TypedSymbols,
    };
    use crate::syntax::ast::{
        Argument, ArrayElement, ArrowBody, AssignmentExpression, Atom, AtomKind, BinaryExpression,
        BinaryOp, CastExpression, CastOp, ClassElementKind, Decorator, Expr, ExprTree, Item,
        ItemKind, LiteralValue, Member as AstMember, NewParts, ObjectEntryKind, PrefixExpression,
        PrefixOp, ReturnStatement, Spread, StatementShape, SuffixExpression, SuffixOp, SyntaxTree,
        Ty, TyForm,
    };
    use crate::syntax::query::lite::{Answer, LiteTypes};
    use crate::syntax::query::names::import_shapes;
    use crate::syntax::query::walk::{
        self, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
    };

    use super::{
        declaration_head, word_at, word_ending_at, DeclarationIndex, Finding, UiSyntaxFault,
        CONCURRENT_DECORATOR, DECLARATION_MODIFIERS, ENV_ALLOWED_TYPES, ENV_KEY_PREFIXES,
        ENV_TYPE_MESSAGE, ERROR_TYPE_NAME, FUNCTION_BIND_APIS, FUNCTION_BIND_MEMBERS,
        FUNCTION_KEYWORD, LIMITED_STANDARD_UTILITY_TYPES, LIMITED_STD_GLOBAL_FUNCS,
        LIMITED_STD_OBJECT_APIS, LIMITED_STD_PROXY_HANDLER_APIS, LIMITED_STD_REFLECT_APIS, RULES,
        SENDABLE_DECORATOR, SYNC_MONITOR_PATH_MESSAGE, TASKPOOL_APIS, TASKPOOL_BASE_NAMES,
        TRACED_DECORATORS, TYPED_ARRAY_NAMES, USE_CONCURRENT_DIRECTIVE, V2_STATE_DECORATORS,
    };

    // ── the arm's entry point and result ────────────────────────────────────

    /// What one typed semantic-arm run answered.
    ///
    /// `findings` is `None` when the tree could not be produced, and the parse
    /// message is carried beside it — an unavailable tree is never "no
    /// violations" (the same rule C0's `ArmOutcome` fixes).
    pub(super) struct SemanticArm {
        pub(super) findings: Option<Vec<Finding>>,
        pub(super) recovery_regions: usize,
        pub(super) parse_error: Option<String>,
    }

    /// What one typed UI-arm run answered.
    pub(super) struct UiArm {
        pub(super) faults: Option<Vec<UiSyntaxFault>>,
        pub(super) recovery_regions: usize,
        pub(super) parse_error: Option<String>,
    }

    /// Lint one source text on the typed semantic arm.
    ///
    /// The inputs are the ones `lint_with_imports` takes: the source, the
    /// imported classes' `extends` clauses and the declaration index. Both are
    /// handed to the typed face so the arm answers the cross-file readings the
    /// oxc arm answers.
    pub(super) fn lint(
        source: &str,
        imported_bases: &HashMap<String, Vec<String>>,
        index: &DeclarationIndex,
    ) -> SemanticArm {
        let tree = match SyntaxTree::parse(source) {
            Ok(tree) => tree,
            Err(error) => {
                return SemanticArm {
                    findings: None,
                    recovery_regions: 0,
                    parse_error: Some(error.to_string()),
                }
            }
        };
        let recovery_regions = tree.errors().len();
        match lint_tree(source, &tree, imported_bases, index) {
            Ok(findings) => SemanticArm {
                findings: Some(findings),
                recovery_regions,
                parse_error: None,
            },
            Err(error) => SemanticArm {
                findings: None,
                recovery_regions,
                parse_error: Some(error),
            },
        }
    }

    /// The semantic rows over an already-parsed tree (the production fold's other
    /// half). `Err` is the typed face's message, verbatim.
    pub(super) fn lint_tree(
        source: &str,
        tree: &SyntaxTree,
        imported_bases: &HashMap<String, Vec<String>>,
        index: &DeclarationIndex,
    ) -> Result<Vec<Finding>, String> {
        let mut semantics = TypedSemantics::new(source)?;
        semantics.set_imported_bases(imported_bases.clone());
        let typed = TypedSymbols::from_tree(source, tree)?;
        let lite = LiteTypes::new(source)?;
        let imports = import_map(tree);
        let mut judge = TypedSemanticLite {
            source,
            semantics: &semantics,
            typed: &typed,
            lite: &lite,
            index,
            imports,
            findings: Vec::new(),
            seen_types: HashSet::new(),
            scans: Vec::new(),
            last_member_end: None,
        };
        judge.program(tree);
        walk::walk(tree, &mut judge);
        judge.finish();
        Ok(judge.findings)
    }

    /// The two `10905xxx` criteria, on the typed arm.
    pub(super) fn ui_syntax_faults(source: &str) -> UiArm {
        let tree = match SyntaxTree::parse(source) {
            Ok(tree) => tree,
            Err(error) => {
                return UiArm {
                    faults: None,
                    recovery_regions: 0,
                    parse_error: Some(error.to_string()),
                }
            }
        };
        let recovery_regions = tree.errors().len();
        let semantics = match TypedSemantics::new(source) {
            Ok(semantics) => semantics,
            Err(error) => {
                return UiArm {
                    faults: None,
                    recovery_regions,
                    parse_error: Some(error),
                }
            }
        };
        let typed = match TypedSymbols::from_tree(source, &tree) {
            Ok(typed) => typed,
            Err(error) => {
                return UiArm {
                    faults: None,
                    recovery_regions,
                    parse_error: Some(error),
                }
            }
        };
        let lite = match LiteTypes::new(source) {
            Ok(lite) => lite,
            Err(error) => {
                return UiArm {
                    faults: None,
                    recovery_regions,
                    parse_error: Some(error),
                }
            }
        };
        let mut judge = TypedUiJudge {
            source,
            semantics: &semantics,
            typed: &typed,
            lite: &lite,
            faults: Vec::new(),
        };
        walk::walk(&tree, &mut judge);
        judge.finish();
        UiArm {
            faults: Some(judge.faults),
            recovery_regions,
            parse_error: None,
        }
    }

    /// `import { a } from 'x'` — the top-level binding names and their module
    /// request. `has_library_type` reads the request's first byte.
    fn import_map(tree: &SyntaxTree) -> HashMap<String, Option<String>> {
        let mut map = HashMap::new();
        for shape in import_shapes(tree) {
            if shape.side_effect {
                continue;
            }
            for (_, local) in &shape.named {
                map.insert(local.clone(), shape.request.clone());
            }
            if let Some(default) = &shape.default {
                map.insert(default.clone(), shape.request.clone());
            }
            if let Some(namespace) = &shape.namespace {
                map.insert(namespace.clone(), shape.request.clone());
            }
            if let Some(equals) = &shape.equals {
                map.insert(equals.clone(), shape.request.clone());
            }
        }
        map
    }

    // ── shared readings ─────────────────────────────────────────────────────

    enum TypeDeclaration {
        Local(SpanKey),
        Imported,
        NotADeclaration,
        Unknown,
    }

    /// One member as `UiSyntaxJudge`'s `findPropertyInClass` reads it.
    struct Reading<'a> {
        decorators: Vec<String>,
        lite: LiteType<'a>,
        binding: Option<SpanKey>,
    }

    /// The raw source span of a node's name token, searched inside its own text.
    fn find_name_in_span(source: &str, span: SpanKey, name: &str) -> Option<SpanKey> {
        let text = source.get(span.0..span.1)?;
        let offset = find_word(text, name)?;
        Some((span.0 + offset, span.0 + offset + name.len()))
    }

    /// The byte range of the `word` keyword in `text`, as a whole word.
    fn find_word(text: &str, word: &str) -> Option<usize> {
        let mut from = 0usize;
        while let Some(found) = text.get(from..)?.find(word) {
            let at = from + found;
            let before_ok = at == 0
                || !text[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
            let end = at + word.len();
            let after_ok = end >= text.len()
                || !text[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
            if before_ok && after_ok {
                return Some(at);
            }
            from = at + word.len();
        }
        None
    }

    /// The name token of a declaration, read from its own text: the keyword is
    /// located as a whole word and the name is the token after it (a quoted
    /// string keeps its quotes, which is the span `TSModuleDeclarationName::
    /// StringLiteral` answers on the oxc side).
    fn declaration_name_span(source: &str, item: &Item, keywords: &[&str]) -> Option<SpanKey> {
        let span = item.span();
        let text = source.get(span.0..span.1)?;
        let at = keywords
            .iter()
            .find_map(|keyword| find_word(text, keyword))?;
        let bytes = text.as_bytes();
        let mut cursor = at;
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
        {
            cursor += 1;
        }
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            return None;
        }
        if bytes[cursor] == b'"' || bytes[cursor] == b'\'' {
            let quote = bytes[cursor];
            let mut end = cursor + 1;
            while end < bytes.len() && bytes[end] != quote {
                end += 1;
            }
            let end = (end + 1).min(bytes.len());
            return Some((span.0 + cursor, span.0 + end));
        }
        let start = cursor;
        while cursor < bytes.len()
            && !bytes[cursor].is_ascii_whitespace()
            && !matches!(
                bytes[cursor],
                b'<' | b'{' | b'(' | b';' | b':' | b'=' | b'['
            )
        {
            cursor += 1;
        }
        (cursor > start).then_some((span.0 + start, span.0 + cursor))
    }

    /// The name span of a class-like item (`class`, `struct`, `interface`, …).
    fn class_name_span(source: &str, item: &Item) -> Option<SpanKey> {
        let keywords: &[&str] = match item.kind() {
            ItemKind::Struct | ItemKind::Component => &["struct"],
            ItemKind::Interface => &["interface"],
            _ => &["class"],
        };
        declaration_name_span(source, item, keywords)
    }

    /// The oxc pass's `struct_keyword_before`: `parser_view` rewrites `struct` to
    /// `class ` six bytes for six, so a struct reads `class  Name`; on the raw
    /// source the keyword itself may still be `struct`.
    fn struct_keyword_before(source: &str, name_start: usize) -> bool {
        if let Some(start) = name_start.checked_sub(7) {
            if source.get(start..name_start) == Some("class  ") {
                return true;
            }
        }
        name_start
            .checked_sub(7)
            .and_then(|start| source.get(start..name_start))
            .is_some_and(|prefix| prefix == "struct ")
    }

    /// `has_decorator_before`: a decorator written on the lines above a
    /// declaration (a function's decorator is not in oxc's AST at all, so the
    /// oxc pass reads the bytes; this is the same scan on the same text).
    fn decorator_before(source: &str, span: SpanKey, name: &str) -> bool {
        let end = span.0.min(source.len());
        for line in source[..end].lines().rev() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(rest) = trimmed.strip_prefix('@') else {
                break;
            };
            let decorator: &str = rest
                .split(|character: char| !(character.is_alphanumeric() || character == '_'))
                .next()
                .unwrap_or("");
            if decorator.is_empty() {
                break;
            }
            if decorator == name {
                return true;
            }
        }
        false
    }

    /// `blanked_decorator_before`: the pipeline's `process_ui_syntax::mask`
    /// blanks `@Concurrent` in place, so a whitespace-only line directly above a
    /// declaration is its trace.
    fn blanked_decorator(source: &str, span: SpanKey) -> bool {
        let head = &source[..span.0.min(source.len())];
        let (above, current) = match head.rfind('\n') {
            Some(at) => (&head[..at], &head[at + 1..]),
            None => ("", head),
        };
        if !current.trim().is_empty() {
            return false;
        }
        let previous = above.rsplit('\n').next().unwrap_or("");
        !previous.is_empty() && previous.trim().is_empty()
    }

    /// The `[` of a computed property name, read back from the source.
    fn bracket_span(source: &str, key: SpanKey) -> SpanKey {
        if source.as_bytes().get(key.0) == Some(&b'[') {
            return key;
        }
        let mut at = key.0;
        while at > 0 {
            at -= 1;
            match source.as_bytes().get(at) {
                Some(b'[') => return (at, key.1),
                Some(b' ' | b'\t' | b'\n' | b'\r') => continue,
                _ => break,
            }
        }
        key
    }

    /// The absolute span of `text` inside `container` (the computed key's own
    /// expression range, without the brackets).
    fn locate_in_span(source: &str, container: SpanKey, text: &str) -> SpanKey {
        match source
            .get(container.0..container.1)
            .and_then(|body| body.find(text))
        {
            Some(offset) => (container.0 + offset, container.0 + offset + text.len()),
            None => container,
        }
    }

    /// The span of a keyword sitting between two operands.
    fn keyword_span(source: &str, from: usize, to: usize, keyword: &str) -> SpanKey {
        let start = from.min(source.len());
        let end = to.min(source.len());
        let Some(offset) = source.get(start..end).and_then(|text| text.find(keyword)) else {
            return (from, from);
        };
        let at = start + offset;
        (at, at + keyword.len())
    }

    /// `node.pos` — the end of the token before the node (the reference's
    /// `10905366` anchor, `e.pos`).
    fn raw_position(source: &str, start: usize) -> usize {
        let end = start.min(source.len());
        source[..end].trim_end().len()
    }

    /// A numeric property key's spelling: a decimal / radix integer, as the
    /// `NumericLiteral` node the oxc key would be.
    fn numeric_key_text(text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        if text.starts_with("0x")
            || text.starts_with("0X")
            || text.starts_with("0b")
            || text.starts_with("0B")
            || text.starts_with("0o")
            || text.starts_with("0O")
        {
            return true;
        }
        let mut chars = text.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_digit() && first != '.' {
            return false;
        }
        text.chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '_' | 'e' | 'E' | '+' | '-'))
    }

    // ── the semantic-lite pass ──────────────────────────────────────────────

    struct TypedSemanticLite<'s, 'a> {
        source: &'a str,
        semantics: &'s TypedSemantics<'a>,
        typed: &'s TypedSymbols<'a>,
        lite: &'s LiteTypes<'a>,
        index: &'s DeclarationIndex,
        imports: HashMap<String, Option<String>>,
        findings: Vec<Finding>,
        /// A type node is visited by the walker twice (`TYPE` then its
        /// `_TYPE_HEAD`); the head's span is the dedupe key.
        seen_types: HashSet<SpanKey>,
        /// One entry per function-like declaration whose body is being walked
        /// and whose `return`s are scanned for `10605090`.
        scans: Vec<ReturnScan>,
        /// `(end, start)` of the previous member event. The grammar writes an
        /// interface method as a `PROPERTY_SIGNATURE` followed by a sibling
        /// `CALL_SIGNATURE` (two nodes, one member), so an adjacent
        /// `CALL_SIGNATURE` is the joined sibling, not a member of its own.
        last_member_end: Option<(usize, usize)>,
    }

    struct ReturnScan {
        root: SpanKey,
        anchor: SpanKey,
        found: bool,
    }

    /// What one identifier atom is inside its expression tree.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AtomSite {
        Plain,
        MemberBase,
        SubscriptBase,
        InstanceofRight,
        NewCallee,
    }

    fn value_context(site: AtomSite) -> bool {
        site == AtomSite::Plain
    }

    /// Locate `span` inside a restored expression tree, answering what position
    /// it has — the questions `value_context` and `is_member_access_base` ask
    /// the oxc ancestor chain.
    fn atom_site(tree: &ExprTree, span: SpanKey) -> Option<AtomSite> {
        match tree {
            ExprTree::Atom(_) => {
                let atom = tree.atom()?;
                if atom.span().0 == span.0 {
                    return Some(AtomSite::Plain);
                }
                if atom.kind() == Some(AtomKind::New) {
                    if let Some(parts) = atom.new_parts() {
                        if let Some(chain) = parts.callee_chain() {
                            if atom_site(&chain, span).is_some() {
                                return Some(AtomSite::NewCallee);
                            }
                        }
                    }
                }
                None
            }
            ExprTree::Prefix(prefix) => atom_site(prefix.operand(), span),
            ExprTree::Suffix(suffix) => {
                let found = atom_site(suffix.base(), span)?;
                match suffix.operator() {
                    SuffixOp::Member if found == AtomSite::Plain => Some(AtomSite::MemberBase),
                    SuffixOp::Subscript if found == AtomSite::Plain => {
                        Some(AtomSite::SubscriptBase)
                    }
                    _ => Some(found),
                }
            }
            ExprTree::Binary(binary) => {
                if let Some(found) = atom_site(binary.left(), span) {
                    return Some(found);
                }
                let found = atom_site(binary.right(), span)?;
                if binary.operator() == BinaryOp::InstanceOf {
                    return Some(AtomSite::InstanceofRight);
                }
                Some(found)
            }
            ExprTree::Assign(assignment) => {
                atom_site(assignment.left(), span).or_else(|| atom_site(assignment.right(), span))
            }
            ExprTree::Cast(cast) => atom_site(cast.operand(), span),
            ExprTree::Ternary(ternary) => atom_site(ternary.condition(), span)
                .or_else(|| atom_site(ternary.consequence(), span))
                .or_else(|| atom_site(ternary.alternative(), span)),
        }
    }

    /// Unwrap `( … )` around a whole expression (the oxc pass's
    /// `unwrap_parenthesized`).
    fn unwrap_parens(tree: &ExprTree) -> ExprTree {
        let mut current = tree.clone();
        loop {
            let Some(atom) = current.atom() else {
                break;
            };
            if atom.kind() != Some(AtomKind::Parenthesized) {
                break;
            }
            let Some(inner) = atom.parenthesized() else {
                break;
            };
            current = inner.tree();
        }
        current
    }

    /// The call / `new` whose argument list holds `argument`, as its callee's
    /// subtree — `isAllowedClassValueContext`'s `callee !== ctx` source.
    fn call_with_argument(tree: &ExprTree, argument: SpanKey) -> Option<ExprTree> {
        match tree {
            ExprTree::Suffix(suffix) => {
                if suffix.operator() == SuffixOp::Call {
                    for item in suffix.arguments() {
                        if let Argument::Expression(expression) = item {
                            if expression.span() == argument {
                                return Some(suffix.base().clone());
                            }
                        }
                    }
                }
                call_with_argument(suffix.base(), argument)
            }
            ExprTree::Binary(binary) => call_with_argument(binary.left(), argument)
                .or_else(|| call_with_argument(binary.right(), argument)),
            ExprTree::Prefix(prefix) => call_with_argument(prefix.operand(), argument),
            ExprTree::Assign(assignment) => call_with_argument(assignment.left(), argument)
                .or_else(|| call_with_argument(assignment.right(), argument)),
            ExprTree::Cast(cast) => call_with_argument(cast.operand(), argument),
            ExprTree::Ternary(ternary) => call_with_argument(ternary.condition(), argument)
                .or_else(|| call_with_argument(ternary.consequence(), argument))
                .or_else(|| call_with_argument(ternary.alternative(), argument)),
            ExprTree::Atom(_) => {
                let atom = tree.atom()?;
                if atom.kind() == Some(AtomKind::New) {
                    if let Some(parts) = atom.new_parts() {
                        for item in parts.arguments() {
                            if let Argument::Expression(expression) = item {
                                if expression.span() == argument {
                                    return parts.callee_chain();
                                }
                            }
                        }
                    }
                }
                None
            }
        }
    }

    /// The nearest ancestor frame that is a whole expression.
    fn nearest_expression_frame(stack: &WalkStack<'_>) -> Option<(usize, ExprTree)> {
        for (index, frame) in stack.frames().iter().enumerate().rev() {
            if let Some(expression) = frame.node().expr() {
                return Some((index, expression.tree()));
            }
        }
        None
    }

    /// The nearest ancestor container atom of a given kind.
    fn container_atom(stack: &WalkStack<'_>, kind: ContainerKind) -> Option<Atom> {
        for frame in stack.frames().iter().rev() {
            if frame.container() == Some(kind) {
                return frame.node().atom();
            }
        }
        None
    }

    impl<'s, 'a> TypedSemanticLite<'s, 'a> {
        /// Record one fault — but only for a row `SEMANTIC_LITE_RULES` wired.
        fn hit(&mut self, cook_book_ref: u16, span: SpanKey) {
            let Some(rule) = RULES
                .iter()
                .find(|rule| rule.cook_book_ref == cook_book_ref && rule.semantic_lite())
            else {
                return;
            };
            self.findings.push(Finding {
                fault_id: rule.fault_id,
                start: span.0 as u32,
            });
        }

        /// Order and de-duplicate exactly as `lint_findings` does.
        fn finish(&mut self) {
            self.findings
                .sort_unstable_by_key(|finding| (finding.start, finding.fault_id));
            self.findings
                .dedup_by_key(|finding| (finding.start, finding.fault_id));
        }

        fn program(&mut self, _tree: &SyntaxTree) {
            self.sendable_function_overloads();
            self.sendable_function_as_expr();
        }

        // ── declaration entry ───────────────────────────────────────────────

        fn enter_item(&mut self, item: &Item, node: &WalkNode, stack: &WalkStack<'_>) {
            match item.kind() {
                ItemKind::Interface => {
                    self.interface_judge(item);
                    self.duplicate_name(item, SymbolKind::Interface);
                }
                ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                    self.class_judge(item);
                    self.duplicate_name(item, SymbolKind::Class);
                }
                ItemKind::Enum => {
                    self.enum_judge(item);
                    self.duplicate_name(item, SymbolKind::Enum);
                }
                ItemKind::Namespace => {
                    self.duplicate_name(item, SymbolKind::Namespace);
                }
                ItemKind::TypeAlias => {
                    self.duplicate_name(item, SymbolKind::TypeAlias);
                }
                ItemKind::Function | ItemKind::ArktsFunction => {
                    self.function_judge(item, node);
                }
                ItemKind::AmbientDeclaration => {
                    let Some(inner) = item.declaration() else {
                        return;
                    };
                    if inner.kind() == ItemKind::Function && inner.return_type().is_none() {
                        if let Some(name) =
                            declaration_name_span(self.source, &inner, &["function"])
                        {
                            self.hit(90, name);
                        }
                    }
                    // `declare` is a **modifier on one declaration node** in `oxc`: a
                    // `TSInterfaceDeclaration` carries `declare: true` and its span includes the
                    // keyword, so the semantic-lite visitors fire on `declare interface X` exactly
                    // like on the bare form. The facade splits the wrapper from its payload into
                    // two items and the symbol table's declaration identity is the module-scope
                    // item (the wrapper span), so each judge is asked with the **wrapper** item:
                    // that gives both the symbol lookup and the printed anchor the bytes `oxc`
                    // prints (`fixtures/declare-interface-merge`: `10605103` at 1:1 and 2:1).
                    match inner.kind() {
                        ItemKind::Interface => {
                            self.interface_judge(item);
                            self.duplicate_name(item, SymbolKind::Interface);
                        }
                        ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                            self.class_judge(item);
                            self.duplicate_name(item, SymbolKind::Class);
                        }
                        ItemKind::Enum => {
                            self.enum_judge(item);
                            self.duplicate_name(item, SymbolKind::Enum);
                        }
                        ItemKind::Namespace => self.duplicate_name(item, SymbolKind::Namespace),
                        ItemKind::TypeAlias => self.duplicate_name(item, SymbolKind::TypeAlias),
                        _ => {}
                    }
                }
                ItemKind::Statement => {
                    let Some(shape) = item.statement_shape() else {
                        return;
                    };
                    match shape {
                        StatementShape::Return(statement) => {
                            self.return_statement(&statement, stack);
                        }
                        StatementShape::Throw(statement) => {
                            if let Some(argument) = statement.argument() {
                                if !self.thrown_is_error(&argument) {
                                    self.hit(87, item.span());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // ── ref 4 `DeclWithDuplicateName` ───────────────────────────────────

        fn duplicate_name(&mut self, item: &Item, kind: SymbolKind) {
            let Some(symbol) = self.typed.symbol_of_declaration(item.span()) else {
                return;
            };
            let Some(declarations) = self.typed.declarations(symbol) else {
                return;
            };
            let duplicate = declarations.iter().any(|declaration| {
                if declaration.kind == kind {
                    return false;
                }
                let namespace_collision = (declaration.kind.is_type_declaration()
                    && kind == SymbolKind::Namespace)
                    || (kind.is_type_declaration() && declaration.kind == SymbolKind::Namespace);
                !namespace_collision
            });
            if !duplicate {
                return;
            }
            let Some(name) = self.item_name_span(item) else {
                return;
            };
            self.hit(4, name);
        }

        fn item_name_span(&self, item: &Item) -> Option<SpanKey> {
            // `duplicate_name` is asked with the `declare` wrapper (its span is the symbol's
            // identity and the printed anchor); the name token lives on the payload.
            let payload = if item.kind() == ItemKind::AmbientDeclaration {
                item.declaration()?
            } else {
                item.clone()
            };
            let item = &payload;
            match item.kind() {
                ItemKind::Class => declaration_name_span(self.source, item, &["class"]),
                ItemKind::Component | ItemKind::Struct => {
                    declaration_name_span(self.source, item, &["struct"])
                }
                ItemKind::Interface => declaration_name_span(self.source, item, &["interface"]),
                ItemKind::Enum => declaration_name_span(self.source, item, &["enum"]),
                ItemKind::TypeAlias => declaration_name_span(self.source, item, &["type"]),
                ItemKind::Namespace => {
                    declaration_name_span(self.source, item, &["namespace", "module", "global"])
                }
                _ => None,
            }
        }

        // ── refs 51 / 156 on a class ────────────────────────────────────────

        fn class_judge(&mut self, item: &Item) {
            self.sendable_type_parameters(item);
            for entry in self.semantics.heritage(item.span()) {
                if entry.kind != HeritageKind::Implements {
                    continue;
                }
                let entry_span = (entry.span.start as usize, entry.span.end as usize);
                if self.heritage_is_qualified(entry_span, entry.name) {
                    continue;
                }
                let Some(target) = self.heritage_symbol(entry_span, entry.name) else {
                    continue;
                };
                if self.typed.is_class(target) {
                    self.hit(51, entry_span);
                }
            }
        }

        fn sendable_type_parameters(&mut self, item: &Item) {
            if !item
                .decorators()
                .any(|decorator| decorator.name().as_deref() == Some(SENDABLE_DECORATOR))
            {
                return;
            }
            for parameter in item.type_parameters() {
                let Some(default) = parameter.default_type() else {
                    continue;
                };
                if !self.semantics.is_sendable_type(default.span()) {
                    self.hit(156, default.span());
                }
            }
        }

        // ── refs 102 / 103 / 104 on an interface ────────────────────────────

        fn interface_judge(&mut self, item: &Item) {
            if let Some(symbol) = self.typed.symbol_of_declaration(item.span()) {
                if let Some(declarations) = self.typed.declarations(symbol) {
                    if declarations
                        .iter()
                        .filter(|declaration| declaration.kind == SymbolKind::Interface)
                        .count()
                        > 1
                    {
                        self.hit(103, item.span());
                    }
                }
            }
            let mut type_texts: HashMap<&'a str, &'a str> = HashMap::new();
            let mut differed = false;
            for entry in self.semantics.heritage(item.span()) {
                if entry.kind != HeritageKind::Extends {
                    continue;
                }
                let entry_span = (entry.span.start as usize, entry.span.end as usize);
                let Some(parent) = self.heritage_symbol(entry_span, entry.name) else {
                    continue;
                };
                if self.typed.is_class(parent) {
                    self.hit(104, entry_span);
                    continue;
                }
                if !self.typed.is_interface(parent) {
                    continue;
                }
                let Some(declaration) = self.class_or_interface_decl(parent) else {
                    continue;
                };
                for member in self.semantics.members(declaration) {
                    if !member.kind.has_comparable_type() {
                        continue;
                    }
                    let Some(text) = member.type_text else {
                        continue;
                    };
                    match type_texts.get(member.name) {
                        None => {
                            type_texts.insert(member.name, text);
                        }
                        Some(previous) if *previous != text => differed = true,
                        Some(_) => {}
                    }
                }
            }
            if differed {
                self.hit(102, item.span());
            }
        }

        fn heritage_symbol(&self, entry_span: SpanKey, name: &str) -> Option<SpanKey> {
            let text = self.source.get(entry_span.0..entry_span.1)?;
            let offset = text.find(name)?;
            let name_span = (entry_span.0 + offset, entry_span.0 + offset + name.len());
            self.typed.resolve(name_span)
        }

        fn heritage_is_qualified(&self, entry_span: SpanKey, name: &str) -> bool {
            let Some(text) = self.source.get(entry_span.0..entry_span.1) else {
                return false;
            };
            let Some(offset) = text.find(name) else {
                return false;
            };
            text[..offset].trim_end().ends_with('.')
        }

        // ── refs 111 / 113 on an enum ───────────────────────────────────────

        fn enum_judge(&mut self, item: &Item) {
            if let Some(symbol) = self.typed.symbol_of_declaration(item.span()) {
                if let Some(declarations) = self.typed.declarations(symbol) {
                    if declarations
                        .iter()
                        .filter(|declaration| declaration.kind == SymbolKind::Enum)
                        .count()
                        > 1
                    {
                        self.hit(113, item.span());
                    }
                }
            }
            let members: Vec<AstMember> = item
                .members()
                .filter(|member| member.class_element_kind() == ClassElementKind::EnumMember)
                .collect();
            if members.is_empty() {
                return;
            }
            let first = self.member_constant(&members, 0);
            for (index, member) in members.iter().enumerate() {
                let constant = self.member_constant(&members, index);
                let not_constant = member.initializer().is_some_and(|initializer| {
                    !self.semantics.constant_expression(initializer.span())
                });
                let mixed = match (&constant, &first) {
                    (Some(constant), Some(first)) => constant.is_number() != first.is_number(),
                    _ => false,
                };
                if not_constant || mixed {
                    if let Some(name) = member.name_span() {
                        self.hit(111, name);
                    }
                }
            }
        }

        fn member_constant(&self, members: &[AstMember], index: usize) -> Option<ConstValue> {
            let member = members.get(index)?;
            if let Some(initializer) = member.initializer() {
                return self.semantics.const_value(initializer.span());
            }
            match index {
                0 => Some(ConstValue::Number(0.0)),
                _ => match self.member_constant(members, index - 1)? {
                    ConstValue::Number(previous) => Some(ConstValue::Number(previous + 1.0)),
                    ConstValue::String(_) => None,
                },
            }
        }

        // ── ref 90 `LimitedReturnTypeInference` ─────────────────────────────

        fn function_judge(&mut self, item: &Item, node: &WalkNode) {
            if item.return_type().is_some() || item.block_body().is_none() {
                return;
            }
            let Some(name) = declaration_name_span(self.source, item, &["function"]) else {
                return;
            };
            self.scans.push(ReturnScan {
                root: node.span(),
                anchor: name,
                found: false,
            });
        }

        fn return_statement(&mut self, statement: &ReturnStatement, stack: &WalkStack<'_>) {
            let owner = stack.enclosing_function().map(|frame| frame.node().span());
            let Some(index) = self.scans.len().checked_sub(1) else {
                return;
            };
            if owner != Some(self.scans[index].root) {
                return;
            }
            let Some(argument) = statement.argument() else {
                return;
            };
            if self.call_omits_return_type(&argument.tree()) {
                self.scans[index].found = true;
            }
        }

        fn call_omits_return_type(&self, tree: &ExprTree) -> bool {
            if let Some(atom) = tree.atom() {
                if atom.kind() == Some(AtomKind::Parenthesized) {
                    if let Some(inner) = atom.parenthesized() {
                        return self.call_omits_return_type(&inner.tree());
                    }
                }
                return false;
            }
            if let ExprTree::Suffix(suffix) = tree {
                if suffix.operator() == SuffixOp::Call {
                    return self
                        .semantics
                        .resolved_signature(tree.span())
                        .is_some_and(|signature| signature.omits_return_type());
                }
            }
            false
        }

        // ── members ─────────────────────────────────────────────────────────

        fn enter_member(&mut self, member: &AstMember, node: &WalkNode, stack: &WalkStack<'_>) {
            let start = node.span().0;
            let end = node.content_span().1;
            let kind = member.class_element_kind();
            let previous = self.last_member_end;
            let joined = kind == ClassElementKind::CallSignature
                && previous.is_some_and(|(previous_end, _)| {
                    previous_end <= start
                        && self
                            .source
                            .get(previous_end..start)
                            .is_some_and(|gap| gap.trim().is_empty())
                });
            self.last_member_end = Some((end, start));
            if joined {
                // The sibling `CALL_SIGNATURE` of an interface method: oxc reads
                // the two nodes as one `TSMethodSignature`, so the return-type
                // question and the anchor both belong to the previous node.
                if self.enclosing_class_kind(stack) == Some(ItemKind::Interface)
                    && member.return_type().is_none()
                {
                    if let Some((_, previous_start)) = previous {
                        self.hit(90, (previous_start, start));
                    }
                }
                return;
            }
            match kind {
                ClassElementKind::Method
                | ClassElementKind::Constructor
                | ClassElementKind::Getter
                | ClassElementKind::Setter => {
                    self.computed_property_name(member, stack);
                    if kind == ClassElementKind::Method {
                        let in_interface =
                            self.enclosing_class_kind(stack) == Some(ItemKind::Interface);
                        if in_interface {
                            if member.return_type().is_none() {
                                self.hit(90, member.span());
                            }
                        } else if member.return_type().is_none() && member.has_block_body() {
                            if let Some(name) = member.name_span() {
                                self.scans.push(ReturnScan {
                                    root: node.span(),
                                    anchor: name,
                                    found: false,
                                });
                            }
                        }
                    }
                }
                ClassElementKind::Field => {
                    self.computed_property_name(member, stack);
                    if !member.is_accessor() {
                        self.numeric_member_name(member);
                    }
                }
                _ => {}
            }
        }

        fn enclosing_class_kind(&self, stack: &WalkStack<'_>) -> Option<ItemKind> {
            for frame in stack.frames().iter().rev() {
                if frame.container().is_some_and(ContainerKind::is_class_like) {
                    return frame.node().item().map(|item| item.kind());
                }
            }
            None
        }

        fn in_sendable_class(&self, stack: &WalkStack<'_>) -> bool {
            for frame in stack.frames().iter().rev() {
                if frame.container().is_some_and(ContainerKind::is_class_like) {
                    return frame.node().item().is_some_and(|item| {
                        item.decorators().any(|decorator| {
                            decorator.name().as_deref() == Some(SENDABLE_DECORATOR)
                        })
                    });
                }
            }
            false
        }

        fn computed_property_name(&mut self, member: &AstMember, stack: &WalkStack<'_>) {
            if !member.is_computed() || self.in_sendable_class(stack) {
                return;
            }
            let Some(key_text) = member.computed_key_text() else {
                return;
            };
            let key_span = locate_in_span(self.source, member.span(), &key_text);
            if self.valid_computed_name(&key_text, key_span) {
                return;
            }
            self.hit(1, bracket_span(self.source, key_span));
        }

        fn numeric_member_name(&mut self, member: &AstMember) {
            if member.is_computed() {
                return;
            }
            let Some(name) = member.name() else {
                return;
            };
            if !numeric_key_text(&name) {
                return;
            }
            if let Some(span) = member.name_span() {
                self.hit(1, span);
            }
        }

        fn valid_computed_name(&self, key_text: &str, key_span: SpanKey) -> bool {
            let text = key_text.trim();
            if text.starts_with('"') || text.starts_with('\'') || text.starts_with('`') {
                return true;
            }
            if text == "Symbol.iterator" {
                let symbol_span = (key_span.0, key_span.0 + "Symbol".len());
                return self.typed.resolve(symbol_span).is_none();
            }
            self.enum_string_member(key_span)
        }

        /// `isEnumStringLiteral`: an identifier naming an enum member whose own
        /// value is a string.
        fn enum_string_member(&self, span: SpanKey) -> bool {
            let Some(declaration) = self.typed.resolve(span) else {
                return false;
            };
            if !self.typed.is_enum_member(declaration) {
                return false;
            }
            let Some(name) = self.source.get(span.0..span.1) else {
                return false;
            };
            for entry in self.semantics.declarations_entries() {
                if entry.kind() != ItemKind::Enum
                    || entry.span().0 > span.0
                    || span.1 > entry.span().1
                {
                    continue;
                }
                for member in entry.declaration().members() {
                    if member.class_element_kind() != ClassElementKind::EnumMember
                        || member.name().as_deref() != Some(name)
                    {
                        continue;
                    }
                    return member
                        .initializer()
                        .and_then(|initializer| initializer.literal())
                        .is_some_and(|literal| matches!(literal, LiteralValue::String(_)));
                }
            }
            false
        }

        // ── expressions ─────────────────────────────────────────────────────

        fn enter_expr(&mut self, expression: &Expr) {
            let tree = expression.tree();
            self.tree_judges(&tree);
        }

        fn tree_judges(&mut self, tree: &ExprTree) {
            match tree {
                ExprTree::Atom(_) => {}
                ExprTree::Prefix(prefix) => {
                    self.unary_judge(tree, prefix);
                    self.tree_judges(prefix.operand());
                }
                ExprTree::Suffix(suffix) => {
                    match suffix.operator() {
                        SuffixOp::Subscript => self.indexed_access(tree, suffix),
                        SuffixOp::Call => {
                            self.call_judge(tree, suffix);
                            for item in suffix.arguments() {
                                if let Argument::Spread(spread) = item {
                                    self.spread_judge(&spread, true);
                                }
                            }
                        }
                        _ => {}
                    }
                    self.tree_judges(suffix.base());
                }
                ExprTree::Binary(binary) => {
                    if binary.operator() == BinaryOp::InstanceOf {
                        self.instanceof_judge(binary);
                    }
                    self.tree_judges(binary.left());
                    self.tree_judges(binary.right());
                }
                ExprTree::Assign(assignment) => {
                    self.reassignment(assignment);
                    self.tree_judges(assignment.left());
                    self.tree_judges(assignment.right());
                }
                ExprTree::Cast(cast) => {
                    if cast.operator() == CastOp::As {
                        self.sendable_as_expression(tree, cast);
                    }
                    self.tree_judges(cast.operand());
                }
                ExprTree::Ternary(ternary) => {
                    self.tree_judges(ternary.condition());
                    self.tree_judges(ternary.consequence());
                    self.tree_judges(ternary.alternative());
                }
            }
        }

        fn call_judge(&mut self, tree: &ExprTree, suffix: &SuffixExpression) {
            let callee = suffix.base();
            if let ExprTree::Suffix(member) = callee {
                if member.operator() == SuffixOp::Member {
                    if let Some(spelled) = member.member_name() {
                        self.function_apply_call(member, &spelled);
                        self.limited_stdlib(member.base().span(), &spelled, tree.span());
                    }
                }
            }
            if let Some(atom) = callee.atom() {
                if atom.kind() == Some(AtomKind::Identifier) {
                    if let Some(name) = atom.identifier() {
                        if LIMITED_STD_GLOBAL_FUNCS.contains(&name.as_str())
                            && self.typed.resolve(atom.span()).is_none()
                        {
                            self.hit(144, tree.span());
                        }
                    }
                }
            }
        }

        fn function_apply_call(&mut self, member: &SuffixExpression, spelled: &str) {
            if !FUNCTION_BIND_MEMBERS.contains(&spelled) {
                return;
            }
            let Some(name) = self.member_fully_qualified_name(member.base(), spelled) else {
                return;
            };
            if FUNCTION_BIND_APIS.contains(&name.as_str()) {
                let end = member.node().end();
                let start = end.saturating_sub(spelled.len());
                self.hit(140, (start, end));
            }
        }

        fn member_fully_qualified_name(&self, base: &ExprTree, member: &str) -> Option<String> {
            if let Some(atom) = base.atom() {
                if atom.kind() == Some(AtomKind::Identifier) {
                    if let Some(spelled) = atom.identifier() {
                        if self.typed.resolve(atom.span()).is_none()
                            && (spelled == "Function" || spelled == "CallableFunction")
                        {
                            return Some(format!("{spelled}.{member}"));
                        }
                    }
                }
            }
            let answer = self.lite.lite_type_of(base.span())?;
            if let Some(owner) = self.declaring_type_name(&answer, member) {
                return Some(format!("{owner}.{member}"));
            }
            if self.is_function_value(&answer) {
                return Some(format!("Function.{member}"));
            }
            None
        }

        fn is_function_value(&self, answer: &Answer<'a>) -> bool {
            match &answer.lite {
                LiteType::Function => true,
                LiteType::Named { name, .. } => {
                    matches!(name.as_str(), "Function" | "CallableFunction")
                        && answer.binding.is_none()
                }
                _ => false,
            }
        }

        fn declaring_type_name(&self, answer: &Answer<'a>, member: &str) -> Option<String> {
            let binding = answer.binding?;
            if !self.typed.is_class_or_interface(binding) {
                return None;
            }
            let mut visited: Vec<SpanKey> = Vec::new();
            self.declaring_type_name_from(binding, member, &mut visited)
        }

        fn declaring_type_name_from(
            &self,
            binding: SpanKey,
            member: &str,
            visited: &mut Vec<SpanKey>,
        ) -> Option<String> {
            if visited.contains(&binding) {
                return None;
            }
            visited.push(binding);
            if let Some(declaration) = self.class_or_interface_decl(binding) {
                if self
                    .semantics
                    .members(declaration)
                    .iter()
                    .any(|entry| entry.name == member)
                {
                    return self.typed.symbol_name(binding).map(ToString::to_string);
                }
            }
            for base in self.semantics.base_types(binding) {
                let Some(next) = base.symbol else {
                    continue;
                };
                if let Some(owner) = self.declaring_type_name_from(next, member, visited) {
                    return Some(owner);
                }
            }
            None
        }

        fn limited_stdlib(&mut self, object_span: SpanKey, member: &str, call_span: SpanKey) {
            let Some(object) = self.source.get(object_span.0..object_span.1) else {
                return;
            };
            let restricted = match object {
                "Object" | "ObjectConstructor" => LIMITED_STD_OBJECT_APIS.contains(&member),
                "Reflect" => LIMITED_STD_REFLECT_APIS.contains(&member),
                "ProxyHandler" => LIMITED_STD_PROXY_HANDLER_APIS.contains(&member),
                _ => false,
            };
            if !restricted {
                return;
            }
            if self.typed.resolve(object_span).is_none() {
                self.hit(144, call_span);
            }
        }

        // ── the individual expression judges ────────────────────────────────

        fn instanceof_judge(&mut self, binary: &BinaryExpression) {
            let left = unwrap_parens(binary.left());
            let exempt_this = left
                .atom()
                .is_some_and(|atom| atom.kind() == Some(AtomKind::This));
            let primitive = self
                .lite
                .lite_type_of(left.span())
                .map(|answer| matches!(answer.lite, LiteType::Primitive("number" | "boolean")))
                .unwrap_or(false);
            let type_name = left.atom().is_some_and(|atom| {
                atom.kind() == Some(AtomKind::Identifier)
                    && self
                        .typed
                        .resolve(atom.span())
                        .is_some_and(|declaration| self.typed.is_class_or_interface(declaration))
            });
            if !exempt_this && (primitive || type_name) {
                let at = keyword_span(
                    self.source,
                    left.span().1,
                    binary.right().span().0,
                    "instanceof",
                );
                self.hit(65, at);
            }
        }

        fn unary_judge(&mut self, tree: &ExprTree, prefix: &PrefixExpression) {
            if !matches!(
                prefix.operator(),
                PrefixOp::Pos | PrefixOp::Neg | PrefixOp::BitNot
            ) {
                return;
            }
            let argument = prefix.operand();
            let not_a_number = match self.lite.lite_type_of(argument.span()) {
                Some(answer) => !matches!(
                    answer.lite,
                    LiteType::Primitive("number" | "bigint") | LiteType::Unknown
                ),
                None => false,
            };
            let fractional_tilde = prefix.operator() == PrefixOp::BitNot
                && unwrap_parens(argument)
                    .atom()
                    .and_then(|atom| atom.literal())
                    .is_some_and(|literal| matches!(literal, LiteralValue::Number { .. }))
                && !self.semantics.is_integer_constant(argument.span());
            if not_a_number || fractional_tilde {
                self.hit(55, tree.span());
            }
        }

        fn reassignment(&mut self, assignment: &AssignmentExpression) {
            let ExprTree::Suffix(member) = assignment.left() else {
                return;
            };
            if member.operator() != SuffixOp::Member {
                return;
            }
            let Some(base) = member.base().atom() else {
                return;
            };
            if base.kind() != Some(AtomKind::Identifier) {
                return;
            }
            let Some(spelled) = member.member_name() else {
                return;
            };
            let Some(symbol) = self.typed.resolve(base.span()) else {
                return;
            };
            if let Some(answer) = self.lite.symbol_type(symbol) {
                if let Some(declaration) = self.answer_class_or_interface(&answer) {
                    let is_method = self
                        .semantics
                        .member(declaration, &spelled)
                        .is_some_and(|entry| entry.kind.is_method());
                    if is_method {
                        self.hit(52, assignment.left().span());
                    }
                }
            }
            if self
                .semantics
                .assigned_member_flags(base.span(), assignment.right().span())
                .is_some_and(|flags| flags.is_method_assignment())
            {
                self.hit(139, assignment.left().span());
            }
        }

        fn indexed_access(&mut self, tree: &ExprTree, suffix: &SuffixExpression) {
            let base = suffix.base();
            if base
                .atom()
                .is_some_and(|atom| atom.kind() == Some(AtomKind::Array))
            {
                return;
            }
            let Some(answer) = self.lite.lite_type_of(base.span()) else {
                return;
            };
            if !matches!(self.declaration_of_type(&answer), TypeDeclaration::Local(_)) {
                return;
            }
            if answer.lite.is_array_like() {
                return;
            }
            if let Some(name) = answer.lite.name() {
                if Self::indexable_name(name) {
                    return;
                }
            }
            if let Some(binding) = answer.binding {
                if self
                    .semantics
                    .ancestor_names(binding)
                    .iter()
                    .any(|name| Self::indexable_name(name))
                {
                    return;
                }
                if self.typed.is_enum(binding) {
                    return;
                }
            }
            self.hit(29, tree.span());
        }

        fn indexable_name(name: &str) -> bool {
            matches!(
                name,
                "Array"
                    | "ReadonlyArray"
                    | "ConcatArray"
                    | "ArrayLike"
                    | "Record"
                    | "Map"
                    | "String"
                    | "Object"
                    | "object"
                    | "ESObject"
                    | "BitVector"
            ) || TYPED_ARRAY_NAMES.contains(&name)
        }

        fn spread_judge(&mut self, spread: &Spread, allowed_context: bool) {
            let allowed = allowed_context
                && match spread.argument() {
                    Some(argument) => match self.lite.lite_type_of(argument.span()) {
                        Some(answer) => match &answer.lite {
                            LiteType::Array { .. } | LiteType::Tuple | LiteType::Unknown => true,
                            LiteType::Named { name, .. } => {
                                Self::indexable_name(name)
                                    || answer.binding.is_some_and(|binding| {
                                        self.semantics
                                            .ancestor_names(binding)
                                            .iter()
                                            .any(|name| Self::indexable_name(name))
                                    })
                            }
                            _ => false,
                        },
                        None => true,
                    },
                    None => false,
                };
            if !allowed {
                self.hit(99, spread.span());
            }
        }

        fn thrown_is_error(&self, argument: &Expr) -> bool {
            match self.lite.lite_type_of(argument.span()) {
                Some(answer) => match &answer.lite {
                    LiteType::Named { name, .. } => match answer.binding {
                        Some(binding) => {
                            self.semantics.derives_from_any(binding, &[ERROR_TYPE_NAME])
                        }
                        None => name == ERROR_TYPE_NAME,
                    },
                    LiteType::Unknown => true,
                    _ => false,
                },
                None => true,
            }
        }

        fn sendable_as_expression(&mut self, tree: &ExprTree, cast: &CastExpression) {
            let Some(cast_type) = cast.cast_type() else {
                return;
            };
            if !self
                .semantics
                .type_node_is_sendable_class_or_interface(cast_type.span())
            {
                return;
            }
            if self
                .semantics
                .expression_is_sendable_class_or_interface(cast.operand().span())
            {
                return;
            }
            let judged = match self.lite.lite_type_of(cast.operand().span()) {
                Some(answer) => match &answer.lite {
                    LiteType::Primitive(name) => *name != "null" && *name != "undefined",
                    LiteType::Named { .. } => answer.binding.is_some(),
                    _ => false,
                },
                None => false,
            };
            if judged {
                self.hit(161, tree.span());
            }
        }

        // ── atoms ───────────────────────────────────────────────────────────

        fn enter_atom(&mut self, atom: &Atom, node: &WalkNode, stack: &WalkStack<'_>) {
            match atom.kind() {
                Some(AtomKind::Identifier) => self.identifier_judge(atom, stack),
                Some(AtomKind::ArrowFunction) => self.arrow_judge(atom, node),
                Some(AtomKind::FunctionExpression) => self.function_expression_judge(atom, node),
                Some(AtomKind::New) => self.new_judge(atom),
                Some(AtomKind::Array) => {
                    for element in atom.array_elements() {
                        if let ArrayElement::Spread(spread) = element {
                            self.spread_judge(&spread, true);
                        }
                    }
                }
                Some(AtomKind::Object) => {
                    for entry in atom.object_entries() {
                        let computed = entry.computed();
                        if computed {
                            if let (Some(key_text), Some(key_span)) =
                                (entry.key_text(), entry.key_span())
                            {
                                if !self.in_sendable_class(stack)
                                    && !self.valid_computed_name(&key_text, key_span)
                                {
                                    self.hit(1, bracket_span(self.source, key_span));
                                }
                            }
                        } else if let Some(key_text) = entry.key_text() {
                            if numeric_key_text(&key_text) {
                                if let Some(key_span) = entry.key_span() {
                                    self.numeric_object_property(atom, key_span);
                                }
                            }
                        }
                        if entry.kind() == ObjectEntryKind::Spread {
                            self.hit(99, entry.span());
                        }
                    }
                }
                _ => {}
            }
        }

        fn arrow_judge(&mut self, atom: &Atom, node: &WalkNode) {
            let Some(parts) = atom.arrow_parts() else {
                return;
            };
            if parts.return_type().is_some() {
                return;
            }
            match parts.body() {
                Some(ArrowBody::Expression(expression)) => {
                    if self.call_omits_return_type(&expression.tree()) {
                        self.hit(90, atom.span());
                    }
                }
                Some(ArrowBody::Block(_)) => {
                    self.scans.push(ReturnScan {
                        root: node.span(),
                        anchor: atom.span(),
                        found: false,
                    });
                }
                None => {}
            }
        }

        fn function_expression_judge(&mut self, atom: &Atom, node: &WalkNode) {
            let Some(parts) = atom.function_parts() else {
                return;
            };
            let Some(name) = parts.name() else {
                return;
            };
            if parts.return_type().is_some() || parts.body().is_none() {
                return;
            }
            let Some(anchor) = find_name_in_span(self.source, atom.span(), &name) else {
                return;
            };
            self.scans.push(ReturnScan {
                root: node.span(),
                anchor,
                found: false,
            });
        }

        fn new_judge(&mut self, atom: &Atom) {
            let Some(parts) = atom.new_parts() else {
                return;
            };
            if let Some(callee) = parts.callee() {
                if callee.kind() == Some(AtomKind::Identifier) {
                    if let Some(declaration) = self.typed.resolve(callee.span()) {
                        if self.semantics.is_sendable_class_or_interface(declaration) {
                            for argument in parts.type_arguments() {
                                if !self.semantics.is_sendable_type(argument.span()) {
                                    self.hit(156, argument.span());
                                }
                            }
                        }
                    }
                }
            }
            self.taskpool_judge(&parts);
        }

        fn taskpool_judge(&mut self, parts: &NewParts) {
            let Some(chain) = parts.callee_chain() else {
                return;
            };
            let ExprTree::Suffix(member) = &chain else {
                return;
            };
            if member.operator() != SuffixOp::Member {
                return;
            }
            let Some(spelled) = member.member_name() else {
                return;
            };
            if !TASKPOOL_APIS.contains(&spelled.as_str()) {
                return;
            }
            let Some(base) = member.base().atom() else {
                return;
            };
            if base.kind() != Some(AtomKind::Identifier) {
                return;
            }
            let Some(base_name) = base.identifier() else {
                return;
            };
            if !TASKPOOL_BASE_NAMES.contains(&base_name.as_str()) {
                return;
            }
            let Some(declaration) = self.typed.resolve(base.span()) else {
                return;
            };
            if !self
                .typed
                .has_flag(declaration, semantic_types::SymbolFlagSet::IMPORT)
            {
                return;
            }
            for argument in parts.arguments().into_iter().take(2) {
                let expression = match argument {
                    Argument::Spread(_) => break,
                    Argument::Expression(expression) => expression,
                };
                let string_like = self
                    .lite
                    .lite_type_of(expression.span())
                    .map(|answer| matches!(answer.lite, LiteType::Primitive("string")))
                    .unwrap_or(false);
                if string_like {
                    continue;
                }
                if self.non_concurrent_function_argument(&expression) {
                    self.hit(183, expression.span());
                }
                break;
            }
        }

        fn non_concurrent_function_argument(&self, expression: &Expr) -> bool {
            let tree = expression.tree();
            if let Some(atom) = tree.atom() {
                if atom.kind() == Some(AtomKind::Identifier) {
                    let Some(declaration) = self.typed.resolve(atom.span()) else {
                        return false;
                    };
                    if self.typed.is_function(declaration) {
                        return !self.is_concurrent_function(declaration);
                    }
                    return self.typed.is_class(declaration);
                }
                if atom.kind() == Some(AtomKind::New) {
                    let Some(parts) = atom.new_parts() else {
                        return false;
                    };
                    return parts.callee().is_some_and(|callee| {
                        callee.kind() == Some(AtomKind::Identifier)
                            && self
                                .typed
                                .resolve(callee.span())
                                .is_some_and(|declaration| self.typed.is_class(declaration))
                    });
                }
                return false;
            }
            if let ExprTree::Suffix(suffix) = &tree {
                if suffix.operator() == SuffixOp::Member {
                    return true;
                }
            }
            false
        }

        fn is_concurrent_function(&self, declaration: SpanKey) -> bool {
            let Some(declarations) = self.typed.declarations(declaration) else {
                return false;
            };
            declarations.iter().any(|candidate| {
                if candidate.kind != SymbolKind::Function {
                    return false;
                }
                let spelled_on_declaration = self.item_at(candidate.span).is_some_and(|item| {
                    item.decorators()
                        .any(|decorator| decorator.name().as_deref() == Some(CONCURRENT_DECORATOR))
                });
                if spelled_on_declaration
                    || decorator_before(self.source, candidate.span, CONCURRENT_DECORATOR)
                    || blanked_decorator(self.source, candidate.span)
                {
                    return true;
                }
                self.item_at(candidate.span).is_some_and(|item| {
                    item.block_items().next().is_some_and(|statement| {
                        statement
                            .statement_shape()
                            .is_some_and(|shape| match shape {
                                StatementShape::Expression(expression) => expression
                                    .expression()
                                    .and_then(|expression| expression.literal())
                                    .and_then(|literal| literal.as_str().map(str::to_owned))
                                    .is_some_and(|text| text.trim() == USE_CONCURRENT_DIRECTIVE),
                                _ => false,
                            })
                    })
                })
            })
        }

        fn identifier_judge(&mut self, atom: &Atom, stack: &WalkStack<'_>) {
            let span = atom.span();
            let Some((_, tree)) = nearest_expression_frame(stack) else {
                return;
            };
            let Some(site) = atom_site(&tree, span) else {
                return;
            };
            if self
                .typed
                .builtin_symbol(span)
                .is_some_and(|builtin| builtin == BuiltinSymbol::GlobalThis)
                && site == AtomSite::MemberBase
            {
                self.hit(137, span);
                return;
            }
            let Some(symbol) = self.typed.resolve(span) else {
                return;
            };
            let class_or_enum = self.typed.is_class(symbol) || self.typed.is_enum(symbol);
            let value_module = self.typed.is_value_module(symbol);
            if !class_or_enum && !value_module {
                return;
            }
            // `export = <expr>`: the reference's `value_context` excludes the parent kinds
            // `TSExportAssignment` / the import-export specifiers (`typescript.js:164222`'s
            // caller), so `export = Utils;` does **not** use the namespace as a value
            // (`fixtures/arkts-export-assignment`'s golden has no `10605114`). The facade keeps
            // `export =` as an `EXPORT_STATEMENT` item carrying the expression, and the walk
            // stack holds that item frame around the atom.
            if Self::in_export_assignment(span, stack) {
                return;
            }
            if value_module {
                if self.namespace_merged_with_type(symbol) || !value_context(site) {
                    return;
                }
                self.hit(114, span);
                return;
            }
            if self.declared_as_struct(symbol) {
                return;
            }
            if !value_context(site) || self.allowed_class_value_context(span, stack) {
                return;
            }
            if !self.returned_value(stack) {
                return;
            }
            self.hit(149, span);
        }

        /// Is `span` inside an `export = <expr>` payload? (see the call site)
        fn in_export_assignment(span: SpanKey, stack: &WalkStack<'_>) -> bool {
            stack.frames().iter().rev().any(|frame| {
                frame.node().item().is_some_and(|item| {
                    item.export_assignment().is_some_and(|expression| {
                        let (start, end) = expression.span();
                        start <= span.0 && span.1 <= end
                    })
                })
            })
        }

        fn namespace_merged_with_type(&self, symbol: SpanKey) -> bool {
            self.typed.declarations(symbol).is_some_and(|declarations| {
                declarations
                    .iter()
                    .any(|declaration| declaration.kind.is_type_declaration())
            })
        }

        fn declared_as_struct(&self, symbol: SpanKey) -> bool {
            let Some(declarations) = self.typed.declarations(symbol) else {
                return false;
            };
            declarations.iter().any(|declaration| {
                if declaration.kind != SymbolKind::Class {
                    return false;
                }
                let Some(item) = self.item_at(declaration.span) else {
                    return false;
                };
                if let Some(name) = class_name_span(self.source, &item) {
                    if struct_keyword_before(self.source, name.0) {
                        return true;
                    }
                }
                item.decorators().any(|decorator| {
                    matches!(
                        decorator.name().as_deref(),
                        Some(
                            "Component"
                                | "ComponentV2"
                                | "Entry"
                                | "CustomDialog"
                                | "Preview"
                                | "Reusable"
                        )
                    )
                })
            })
        }

        fn allowed_class_value_context(&self, ident_span: SpanKey, stack: &WalkStack<'_>) -> bool {
            let mut context = ident_span;
            if let Some(object) = container_atom(stack, ContainerKind::ObjectLiteral) {
                if object
                    .object_entries()
                    .iter()
                    .any(|entry| entry.value().map(|value| value.span()) == Some(context))
                {
                    context = object.span();
                }
            }
            if let Some(arrow) = container_atom(stack, ContainerKind::Arrow) {
                if let Some(parts) = arrow.arrow_parts() {
                    let body = parts.body().and_then(|body| match body {
                        ArrowBody::Expression(expression) => Some(expression.span()),
                        _ => None,
                    });
                    if body == Some(context) {
                        context = arrow.span();
                    }
                }
            }
            let Some(callee) = self.enclosing_callee_of_argument(stack, context) else {
                return false;
            };
            if callee.span() == context {
                return false;
            }
            self.is_any_type(&callee) || self.has_library_type(&callee)
        }

        fn enclosing_callee_of_argument(
            &self,
            stack: &WalkStack<'_>,
            argument_span: SpanKey,
        ) -> Option<ExprTree> {
            for frame in stack.frames().iter().rev() {
                let Some(expression) = frame.node().expr() else {
                    continue;
                };
                let tree = expression.tree();
                if let Some(callee) = call_with_argument(&tree, argument_span) {
                    return Some(callee);
                }
            }
            None
        }

        fn is_any_type(&self, callee: &ExprTree) -> bool {
            if let Some(atom) = callee.atom() {
                if atom.kind() == Some(AtomKind::Parenthesized) {
                    if let Some(inner) = atom.parenthesized() {
                        return self.is_any_type(&inner.tree());
                    }
                }
                if atom.kind() == Some(AtomKind::Identifier) {
                    let Some(declaration) = self.typed.resolve(atom.span()) else {
                        return false;
                    };
                    return self.annotation_is_any(declaration);
                }
                return false;
            }
            if let ExprTree::Cast(cast) = callee {
                if cast.operator() == CastOp::As {
                    return cast
                        .cast_type()
                        .is_some_and(|ty| self.type_text_is_any(&ty));
                }
            }
            false
        }

        fn annotation_is_any(&self, declaration: SpanKey) -> bool {
            let Some(declaration) = self.lite.symbols().declaration_at(declaration) else {
                return false;
            };
            let Some(annotation) = declaration.annotation else {
                return false;
            };
            let Some(text) = self.source.get(annotation.0..annotation.1) else {
                return false;
            };
            let mut text = text.trim();
            while let Some(inner) = text
                .strip_prefix('(')
                .and_then(|tail| tail.strip_suffix(')'))
            {
                text = inner.trim();
            }
            text == "any"
        }

        fn type_text_is_any(&self, ty: &Ty) -> bool {
            let mut text = ty.text().trim().to_owned();
            while let Some(inner) = text
                .strip_prefix('(')
                .and_then(|tail| tail.strip_suffix(')'))
            {
                text = inner.trim().to_owned();
            }
            text == "any"
        }

        fn has_library_type(&self, callee: &ExprTree) -> bool {
            if let Some(atom) = callee.atom() {
                return match atom.kind() {
                    Some(AtomKind::Parenthesized) => atom
                        .parenthesized()
                        .is_some_and(|inner| self.has_library_type(&inner.tree())),
                    Some(AtomKind::Identifier) => match self.typed.resolve(atom.span()) {
                        None => true,
                        Some(declaration) => self.imported_from_package(declaration, &atom),
                    },
                    _ => false,
                };
            }
            match callee {
                ExprTree::Suffix(suffix) => match suffix.operator() {
                    SuffixOp::Member | SuffixOp::Subscript | SuffixOp::NonNull => {
                        self.has_library_type(suffix.base())
                    }
                    _ => false,
                },
                _ => false,
            }
        }

        fn imported_from_package(&self, declaration: SpanKey, atom: &Atom) -> bool {
            let Some(declarations) = self.typed.declarations(declaration) else {
                return false;
            };
            if !declarations
                .iter()
                .all(|candidate| candidate.kind == SymbolKind::Import)
            {
                return false;
            }
            let Some(name) = atom.identifier() else {
                return false;
            };
            match self.imports.get(&name) {
                Some(Some(request)) => !request.starts_with('.') && !request.starts_with('/'),
                _ => false,
            }
        }

        fn returned_value(&self, stack: &WalkStack<'_>) -> bool {
            let Some((index, _)) = nearest_expression_frame(stack) else {
                return false;
            };
            // The grammar wraps the operands of a statement in `_expressions` /
            // `_expr_tail` nodes; those are transparent to the oxc parent chain.
            for frame in stack.frames()[..index].iter().rev() {
                if frame.node().class() == WalkClass::Other {
                    continue;
                }
                return frame.node().item().is_some_and(|item| {
                    item.statement_shape()
                        .is_some_and(|shape| matches!(shape, StatementShape::Return(_)))
                });
            }
            false
        }

        // ── types ───────────────────────────────────────────────────────────

        fn enter_ty(&mut self, ty: &Ty, stack: &WalkStack<'_>) {
            if !matches!(
                ty.form(),
                TyForm::Identifier | TyForm::Generic | TyForm::Nested
            ) {
                return;
            }
            let Some(full_name) = ty.name() else {
                return;
            };
            let name = full_name
                .rsplit('.')
                .next()
                .unwrap_or(full_name.as_str())
                .to_owned();
            let Some(head) = ty.head() else {
                return;
            };
            let anchor = (head.start(), head.end());
            if !self.seen_types.insert(anchor) {
                return;
            }
            if LIMITED_STANDARD_UTILITY_TYPES.contains(&name.as_str()) {
                self.hit(138, anchor);
            } else if name == "Partial" {
                let arguments = ty.type_arguments();
                if arguments.len() == 1 {
                    if let Some(argument) = arguments.first() {
                        let declaration = match self.lite.type_lite(argument.span()) {
                            Some(answer) => self.declaration_of_type(&answer),
                            None => TypeDeclaration::Unknown,
                        };
                        if matches!(
                            declaration,
                            TypeDeclaration::NotADeclaration | TypeDeclaration::Unknown
                        ) {
                            self.hit(138, anchor);
                        }
                    }
                }
            }
            if name == "ESObject" && !self.es_object_allowed(stack) {
                self.hit(151, anchor);
            }
        }

        /// `isEsObjectPossiblyAllowed`: the positions where an `ESObject`
        /// annotation is tolerated.
        fn es_object_allowed(&self, stack: &WalkStack<'_>) -> bool {
            for frame in stack.frames().iter().rev() {
                let node = frame.node();
                match node.class() {
                    // A type ancestor is another reference (`Array<ESObject>`) or
                    // an array type (`ESObject[]`); both positions are allowed.
                    WalkClass::Type => return true,
                    WalkClass::Other => continue,
                    WalkClass::Parameter | WalkClass::ClassMember => return true,
                    WalkClass::Declaration | WalkClass::Statement => {
                        let Some(item) = node.item() else {
                            return false;
                        };
                        return matches!(
                            item.kind(),
                            ItemKind::Function
                                | ItemKind::ArktsFunction
                                | ItemKind::LexicalDeclaration
                                | ItemKind::VariableDeclaration
                                | ItemKind::UsingDeclaration
                        );
                    }
                    WalkClass::Expression => {
                        if node
                            .atom()
                            .and_then(|atom| atom.kind())
                            .is_some_and(|kind| {
                                matches!(kind, AtomKind::New | AtomKind::ArrowFunction)
                            })
                        {
                            return true;
                        }
                        if let Some(expression) = node.expr() {
                            if let ExprTree::Cast(cast) = expression.tree() {
                                if cast.operator() == CastOp::As {
                                    return true;
                                }
                            }
                        }
                        return false;
                    }
                    WalkClass::Pattern | WalkClass::Program => return false,
                }
            }
            false
        }

        // ── typed helpers ───────────────────────────────────────────────────

        fn item_at(&self, span: SpanKey) -> Option<Item> {
            if let Some(entry) = self.semantics.entry(span) {
                return Some(entry.declaration().clone());
            }
            self.semantics
                .declarations_entries()
                .iter()
                .find(|entry| {
                    entry.span() == span
                        || entry.declaration().span() == span
                        || entry.item().span() == span
                })
                .map(|entry| entry.declaration().clone())
        }

        fn class_or_interface_decl(&self, binding: SpanKey) -> Option<SpanKey> {
            if let Some(span) = self.semantics.class_or_interface_span(binding) {
                return Some(span);
            }
            if let Some(item) = self.item_at(binding) {
                if matches!(
                    item.kind(),
                    ItemKind::Class | ItemKind::Component | ItemKind::Struct | ItemKind::Interface
                ) {
                    return Some(item.span());
                }
            }
            let name = self.typed.symbol_name(binding)?;
            self.semantics
                .declarations_entries()
                .iter()
                .find(|entry| {
                    entry.name() == Some(name)
                        && matches!(
                            entry.kind(),
                            ItemKind::Class
                                | ItemKind::Component
                                | ItemKind::Struct
                                | ItemKind::Interface
                        )
                })
                .map(|entry| entry.declaration().span())
        }

        fn answer_class_or_interface(&self, answer: &Answer<'a>) -> Option<SpanKey> {
            let binding = answer.binding?;
            self.class_or_interface_decl(binding)
        }

        fn declaration_of_type(&self, answer: &Answer<'a>) -> TypeDeclaration {
            match &answer.lite {
                LiteType::Named { name, .. } => match answer.binding {
                    Some(binding) => match self.class_or_interface_decl(binding) {
                        Some(span) => TypeDeclaration::Local(span),
                        None => match self.imported_declaration(name) {
                            TypeDeclaration::Unknown => TypeDeclaration::NotADeclaration,
                            other => other,
                        },
                    },
                    None => self.imported_declaration(name),
                },
                LiteType::Primitive(_)
                | LiteType::Array { .. }
                | LiteType::Tuple
                | LiteType::Function
                | LiteType::ObjectLiteral
                | LiteType::Union => TypeDeclaration::NotADeclaration,
                LiteType::Unknown => TypeDeclaration::Unknown,
            }
        }

        fn imported_declaration(&self, name: &str) -> TypeDeclaration {
            match self.index.lookup(name) {
                Some(declaration) if declaration.is_class_or_interface() => {
                    TypeDeclaration::Imported
                }
                Some(_) => TypeDeclaration::NotADeclaration,
                None => TypeDeclaration::Unknown,
            }
        }

        /// 10605001 fault 5, the object-literal site: legal when the literal's
        /// contextual type says so (`Record`, or a name this file does not
        /// declare).
        fn numeric_object_property(&mut self, object: &Atom, key_span: SpanKey) {
            let exempt = match self.semantics.contextual_type(object.span()) {
                Some(LiteType::Named { name, .. }) if name == "Record" => true,
                Some(LiteType::Named { .. }) => {
                    self.semantics.contextual_binding(object.span()).is_none()
                }
                _ => false,
            };
            if exempt {
                return;
            }
            self.hit(1, key_span);
        }
    }

    // ── the two text passes: refs 177 / 179 ─────────────────────────────────

    impl<'s, 'a> TypedSemanticLite<'s, 'a> {
        fn sendable_function_overloads(&mut self) {
            let mut declarations: Vec<(&'a str, u32, bool)> = Vec::new();
            let mut pending_sendable = false;
            let mut offset = 0usize;
            for line in self.source.split_inclusive('\n') {
                let this_line = offset;
                offset += line.len();
                let line = line.strip_suffix('\n').unwrap_or(line);
                let line = line.strip_suffix('\r').unwrap_or(line);
                let (decorators, rest) = declaration_head(line);
                let sendable = pending_sendable || decorators.contains(&SENDABLE_DECORATOR);
                let Some(rest) = rest else {
                    pending_sendable = sendable;
                    continue;
                };
                let mut at = rest;
                let (mut start, mut end, mut word) = word_at(line, at);
                while DECLARATION_MODIFIERS.contains(&word) {
                    at = end;
                    let next = word_at(line, at);
                    start = next.0;
                    end = next.1;
                    word = next.2;
                }
                if word.is_empty() {
                    continue;
                }
                pending_sendable = false;
                if word != FUNCTION_KEYWORD {
                    continue;
                }
                let (_, _, name) = word_at(line, end);
                if name.is_empty() {
                    continue;
                }
                declarations.push((name, (this_line + start) as u32, sendable));
            }
            let sendable: Vec<&str> = declarations
                .iter()
                .filter(|(_, _, sendable)| *sendable)
                .map(|(name, ..)| *name)
                .collect();
            for (name, start, spells_it) in &declarations {
                if *spells_it || !sendable.contains(name) {
                    continue;
                }
                let end = *start + FUNCTION_KEYWORD.len() as u32;
                self.hit(177, (*start as usize, end as usize));
            }
        }

        fn sendable_function_as_expr(&mut self) {
            let mut sendable_aliases: Vec<&'a str> = Vec::new();
            let mut function_values: Vec<&'a str> = Vec::new();
            let mut sendable_functions: Vec<&'a str> = Vec::new();
            let mut pending_sendable = false;
            for raw in self.source.split_inclusive('\n') {
                let line = raw.strip_suffix('\n').unwrap_or(raw);
                let line = line.strip_suffix('\r').unwrap_or(line);
                let (decorators, rest) = declaration_head(line);
                let sendable = pending_sendable || decorators.contains(&SENDABLE_DECORATOR);
                let Some(rest) = rest else {
                    pending_sendable = sendable;
                    continue;
                };
                let (_, mut end, mut word) = word_at(line, rest);
                while DECLARATION_MODIFIERS.contains(&word) {
                    let next = word_at(line, end);
                    end = next.1;
                    word = next.2;
                }
                if word.is_empty() {
                    continue;
                }
                pending_sendable = false;
                let (_, name_end, name) = word_at(line, end);
                if name.is_empty() {
                    continue;
                }
                match word {
                    "type" if sendable => sendable_aliases.push(name),
                    FUNCTION_KEYWORD if sendable => sendable_functions.push(name),
                    FUNCTION_KEYWORD => function_values.push(name),
                    "const" | "let" | "var" => {
                        let tail = line.get(name_end..).unwrap_or_default();
                        if tail.contains("=>") || tail.contains(FUNCTION_KEYWORD) {
                            function_values.push(name);
                        }
                    }
                    _ => {}
                }
            }
            if sendable_aliases.is_empty() || function_values.is_empty() {
                return;
            }
            let mut line_start = 0usize;
            for raw in self.source.split_inclusive('\n') {
                let line = raw.strip_suffix('\n').unwrap_or(raw);
                let line = line.strip_suffix('\r').unwrap_or(line);
                let mut from = 0usize;
                while let Some(found) = line.get(from..).and_then(|tail| tail.find(" as ")) {
                    let at = from + found;
                    from = at + 4;
                    let Some((operand_start, operand)) = word_ending_at(line, at) else {
                        continue;
                    };
                    let (_, type_end, type_name) = word_at(line, from);
                    if type_name.is_empty() || !sendable_aliases.contains(&type_name) {
                        continue;
                    }
                    if !function_values.contains(&operand) || sendable_functions.contains(&operand)
                    {
                        continue;
                    }
                    self.hit(179, (line_start + operand_start, line_start + type_end));
                }
                line_start += raw.len();
            }
        }
    }

    impl<'s, 'a> WalkVisitor for TypedSemanticLite<'s, 'a> {
        fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            match node.class() {
                WalkClass::Declaration | WalkClass::Statement => {
                    if let Some(item) = node.item() {
                        self.enter_item(&item, node, stack);
                    }
                }
                WalkClass::ClassMember => {
                    if let Some(member) = node.member() {
                        self.enter_member(&member, node, stack);
                    }
                }
                WalkClass::Expression => {
                    if let Some(expression) = node.expr() {
                        self.enter_expr(&expression);
                    }
                    if let Some(atom) = node.atom() {
                        self.enter_atom(&atom, node, stack);
                    }
                }
                WalkClass::Type => {
                    if let Some(ty) = node.ty() {
                        self.enter_ty(&ty, stack);
                    }
                }
                _ => {}
            }
        }

        fn exit(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
            if self
                .scans
                .last()
                .is_some_and(|scan| scan.root == node.span())
            {
                let scan = self.scans.pop().expect("checked above");
                if scan.found {
                    self.hit(90, scan.anchor);
                }
            }
        }
    }

    // ── the two UI judges ───────────────────────────────────────────────────

    struct TypedUiJudge<'s, 'a> {
        source: &'a str,
        semantics: &'s TypedSemantics<'a>,
        typed: &'s TypedSymbols<'a>,
        lite: &'s LiteTypes<'a>,
        faults: Vec<UiSyntaxFault>,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MonitorStatus {
        Pass,
        Warn,
        Error,
    }

    impl<'s, 'a> TypedUiJudge<'s, 'a> {
        fn finish(&mut self) {
            self.faults
                .sort_unstable_by_key(|fault| (fault.line, fault.column));
        }

        fn report(&mut self, code: &'static str, message: &'static str, offset: usize) {
            let (line, column) = super::line_column(self.source, offset as u32);
            self.faults.push(UiSyntaxFault {
                code,
                message,
                line,
                column,
            });
        }

        fn class_carries(&self, item: &Item, name: &str) -> bool {
            item.decorators()
                .any(|decorator| decorator.name().as_deref() == Some(name))
        }

        fn class_is_struct(&self, item: &Item) -> bool {
            if let Some(name) = class_name_span(self.source, item) {
                if struct_keyword_before(self.source, name.0) {
                    return true;
                }
            }
            [
                "Component",
                "ComponentV2",
                "Entry",
                "CustomDialog",
                "Preview",
                "Reusable",
            ]
            .iter()
            .any(|name| self.class_carries(item, name))
        }

        /// `checkEnvDecorator` → `checkEnvType` → `validateEnvType`.
        fn env_types(&mut self, item: &Item) {
            for member in item.members() {
                let kind = member.class_element_kind();
                if kind != ClassElementKind::Field {
                    continue;
                }
                let Some(env) = member
                    .decorators()
                    .find(|decorator| decorator.name().as_deref() == Some("Env"))
                else {
                    continue;
                };
                if env_takes_key_arm(&env) {
                    continue;
                }
                let lite = if member.is_accessor() {
                    member
                        .type_annotation()
                        .and_then(|ty| self.lite.type_lite(ty.span()))
                        .map(|answer| (answer.lite, answer.binding))
                } else {
                    match member.type_annotation() {
                        Some(ty) => self
                            .lite
                            .type_lite(ty.span())
                            .map(|answer| (answer.lite, answer.binding)),
                        None => match member.initializer() {
                            Some(initializer) => self
                                .lite
                                .lite_type_of(initializer.span())
                                .map(|answer| (answer.lite, answer.binding)),
                            None => None,
                        },
                    }
                };
                let (lite, binding) = lite.unwrap_or((LiteType::Unknown, None));
                if self.env_type_allowed(&lite, binding, 0) {
                    continue;
                }
                let anchor = member
                    .decorators()
                    .map(|decorator| decorator.start())
                    .fold(member.span().0, usize::min);
                self.report("10905251", ENV_TYPE_MESSAGE, anchor);
            }
        }

        fn env_type_allowed(
            &self,
            lite: &LiteType<'a>,
            binding: Option<SpanKey>,
            depth: usize,
        ) -> bool {
            if depth >= 4 {
                return false;
            }
            match lite {
                LiteType::Primitive(name) => ENV_ALLOWED_TYPES.contains(name),
                LiteType::Named { name, .. } => {
                    if ENV_ALLOWED_TYPES.contains(&name.as_str()) {
                        return true;
                    }
                    let Some(binding) = binding else {
                        return false;
                    };
                    if let Some(alias) = self.alias_type(binding) {
                        if let Some(answer) = self.lite.type_lite(alias) {
                            return self.env_type_allowed(&answer.lite, answer.binding, depth + 1);
                        }
                    }
                    self.semantics.derives_from_any(binding, &ENV_ALLOWED_TYPES)
                }
                LiteType::Unknown => true,
                _ => false,
            }
        }

        fn alias_type(&self, binding: SpanKey) -> Option<SpanKey> {
            let entry = self.semantics.entry(binding)?;
            if entry.kind() != ItemKind::TypeAlias {
                return None;
            }
            entry.declaration().type_alias_type().map(|ty| ty.span())
        }

        /// `checkSyncMonitorDecoratorArgInStruct` / `…InClass` →
        /// `validateSyncMonitorArgExist`.
        fn sync_monitor_paths(&mut self, item: &Item, struct_side: bool) {
            for member in item.members() {
                let kind = member.class_element_kind();
                if matches!(
                    kind,
                    ClassElementKind::EnumMember
                        | ClassElementKind::IndexSignature
                        | ClassElementKind::CallSignature
                        | ClassElementKind::ConstructSignature
                        | ClassElementKind::StaticBlock
                        | ClassElementKind::Error
                ) {
                    continue;
                }
                for decorator in member.decorators() {
                    if decorator.name().as_deref() != Some("SyncMonitor") {
                        continue;
                    }
                    if !decorator.is_call() {
                        continue;
                    }
                    let Some(argument) = decorator.arguments().into_iter().next() else {
                        continue;
                    };
                    let Some(path) = argument
                        .literal()
                        .and_then(|literal| literal.as_str().map(str::to_owned))
                    else {
                        continue;
                    };
                    if !self.path_is_unresolvable(item, struct_side, &path) {
                        continue;
                    }
                    let at = raw_position(self.source, argument.span().0);
                    self.report("10905366", SYNC_MONITOR_PATH_MESSAGE, at);
                }
            }
        }

        fn path_is_unresolvable(&self, item: &Item, struct_side: bool, path: &str) -> bool {
            let trimmed = path.trim();
            if trimmed.is_empty() || trimmed.starts_with('.') {
                return true;
            }
            let segments: Vec<&str> = trimmed.split('.').collect();
            if segments.iter().any(|segment| segment.is_empty()) {
                return true;
            }
            let class_span = item.span();
            let mut status = MonitorStatus::Pass;
            let mut current = if struct_side {
                let Some(reading) = self.member_reading(class_span, segments[0]) else {
                    return true;
                };
                if !reading
                    .decorators
                    .iter()
                    .any(|name| V2_STATE_DECORATORS.contains(&name.as_str()))
                {
                    status = MonitorStatus::Warn;
                }
                (reading.lite, reading.binding)
            } else {
                let Some(binding) = self.typed.symbol_of_declaration(class_span) else {
                    return false;
                };
                let Some(name) = self.typed.symbol_name(binding) else {
                    return false;
                };
                (
                    LiteType::Named {
                        name: name.to_owned(),
                        args: 0,
                        symbol: None,
                    },
                    Some(binding),
                )
            };
            let start = usize::from(struct_side);
            for segment in &segments[start..] {
                if self.is_basic_type(&current.0, current.1) {
                    status = MonitorStatus::Error;
                    break;
                }
                let Some(binding) = current.1 else {
                    break;
                };
                match self.find_traced_member(binding, segment) {
                    Some((reading, traced)) => {
                        if !traced {
                            status = MonitorStatus::Warn;
                        }
                        current = (reading.lite, reading.binding);
                    }
                    None => {
                        status = MonitorStatus::Error;
                        break;
                    }
                }
            }
            status == MonitorStatus::Error
        }

        fn is_basic_type(&self, lite: &LiteType<'a>, binding: Option<SpanKey>) -> bool {
            match lite {
                LiteType::Primitive(_) => true,
                LiteType::Named { .. } => {
                    binding.is_some_and(|binding| self.typed.is_enum(binding))
                }
                _ => false,
            }
        }

        fn find_traced_member(&self, binding: SpanKey, name: &str) -> Option<(Reading<'a>, bool)> {
            let mut visited: Vec<SpanKey> = Vec::new();
            self.find_traced_member_from(binding, name, &mut visited)
        }

        fn find_traced_member_from(
            &self,
            binding: SpanKey,
            name: &str,
            visited: &mut Vec<SpanKey>,
        ) -> Option<(Reading<'a>, bool)> {
            if visited.contains(&binding) {
                return None;
            }
            visited.push(binding);
            if let Some(declaration) = self.class_or_interface_decl(binding) {
                if let Some(reading) = self.member_reading(declaration, name) {
                    let traced = reading
                        .decorators
                        .iter()
                        .any(|decorator| TRACED_DECORATORS.contains(&decorator.as_str()));
                    return Some((reading, traced));
                }
            }
            let entry_span = self.entry_span(binding)?;
            for base in self.semantics.base_types(entry_span) {
                let Some(next) = base.symbol else {
                    continue;
                };
                if let Some(found) = self.find_traced_member_from(next, name, visited) {
                    return Some(found);
                }
            }
            None
        }

        /// Any span a declaration is known by → the entry span a typed query
        /// (`members` / `base_types`) is keyed by.
        fn entry_span(&self, span: SpanKey) -> Option<SpanKey> {
            if let Some(entry) = self.semantics.entry(span) {
                return Some(entry.declaration().span());
            }
            self.item_at(span).map(|item| item.span())
        }

        fn item_at(&self, span: SpanKey) -> Option<Item> {
            if let Some(entry) = self.semantics.entry(span) {
                return Some(entry.declaration().clone());
            }
            self.semantics
                .declarations_entries()
                .iter()
                .find(|entry| {
                    entry.span() == span
                        || entry.declaration().span() == span
                        || entry.item().span() == span
                })
                .map(|entry| entry.declaration().clone())
        }

        /// `findPropertyInClass` + `findPropertyInBaseTypes`: the first member
        /// named `name` reachable from `declaration`.
        fn member_reading(&self, declaration: SpanKey, name: &str) -> Option<Reading<'a>> {
            let entry = self.semantics.entry(declaration)?;
            if !matches!(
                entry.kind(),
                ItemKind::Class | ItemKind::Component | ItemKind::Struct | ItemKind::Interface
            ) {
                return None;
            }
            let item = entry.declaration();
            for member in item.members() {
                if member.name().as_deref() != Some(name) {
                    continue;
                }
                let decorators: Vec<String> = member
                    .decorators()
                    .filter_map(|decorator| decorator.name())
                    .collect();
                return match member.class_element_kind() {
                    ClassElementKind::Field => {
                        let answer = if member.is_accessor() {
                            member
                                .type_annotation()
                                .and_then(|ty| self.lite.type_lite(ty.span()))
                        } else {
                            match member.type_annotation() {
                                Some(ty) => self.lite.type_lite(ty.span()),
                                None => member.initializer().and_then(|initializer| {
                                    self.lite.lite_type_of(initializer.span())
                                }),
                            }
                        };
                        Some(match answer {
                            Some(answer) => Reading {
                                decorators,
                                lite: answer.lite,
                                binding: answer.binding,
                            },
                            None => Reading {
                                decorators,
                                lite: LiteType::Unknown,
                                binding: None,
                            },
                        })
                    }
                    ClassElementKind::Method => Some(Reading {
                        decorators,
                        lite: LiteType::Function,
                        binding: None,
                    }),
                    _ => None,
                };
            }
            None
        }

        fn class_or_interface_decl(&self, binding: SpanKey) -> Option<SpanKey> {
            if let Some(span) = self.semantics.class_or_interface_span(binding) {
                return Some(span);
            }
            if let Some(item) = self.item_at(binding) {
                if matches!(
                    item.kind(),
                    ItemKind::Class | ItemKind::Component | ItemKind::Struct | ItemKind::Interface
                ) {
                    return Some(item.span());
                }
            }
            let name = self.typed.symbol_name(binding)?;
            self.semantics
                .declarations_entries()
                .iter()
                .find(|entry| {
                    entry.name() == Some(name)
                        && matches!(
                            entry.kind(),
                            ItemKind::Class
                                | ItemKind::Component
                                | ItemKind::Struct
                                | ItemKind::Interface
                        )
                })
                .map(|entry| entry.declaration().span())
        }
    }

    /// `preCheckEnvDecoratorArg`: the argument is a `WritableEnvKey.…` /
    /// `ReadonlyEnvKey.…` access.
    fn env_takes_key_arm(decorator: &Decorator) -> bool {
        let Some(argument) = decorator.arguments().into_iter().next() else {
            return false;
        };
        let ExprTree::Suffix(member) = argument.tree() else {
            return false;
        };
        if member.operator() != SuffixOp::Member {
            return false;
        }
        let Some(base) = member.base().atom() else {
            return false;
        };
        base.kind() == Some(AtomKind::Identifier)
            && base
                .identifier()
                .is_some_and(|name| ENV_KEY_PREFIXES.contains(&name.as_str()))
    }

    impl<'s, 'a> WalkVisitor for TypedUiJudge<'s, 'a> {
        fn enter(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
            if node.class() != WalkClass::Declaration {
                return;
            }
            let Some(item) = node.item() else {
                return;
            };
            if !matches!(
                item.kind(),
                ItemKind::Class | ItemKind::Component | ItemKind::Struct
            ) {
                return;
            }
            let is_struct = self.class_is_struct(&item);
            if is_struct {
                self.env_types(&item);
            }
            let struct_v2 = is_struct && self.class_carries(&item, "ComponentV2");
            let observed_v2 = !is_struct && self.class_carries(&item, "ObservedV2");
            if struct_v2 || observed_v2 {
                self.sync_monitor_paths(&item, struct_v2);
            }
        }
    }
} // ═══════════════════ C13 · the semantic-lite / UI dual-arm gate ═══════════════════
  //
  // Every source below is run through both arms: the retained `oxc`
  // `SemanticLite` / `UiSyntaxJudge` and the typed `typed_semantic_arm`. The
  // comparison is C0's diagnostic frame — severity, code, byte offset, line,
  // column, message, order — built by the same `rule_for_fault` lookup on both
  // sides, so neither arm can win a field by carrying its own table.
