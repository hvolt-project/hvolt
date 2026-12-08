//! Where a diagnostic is born: [`Diagnostic`], the context a rule reads
//! ([`CheckCtx`]), the two SDK tables whose readers report against them, and the
//! three `Checker` methods that turn a byte offset into a line/column and push the
//! result.
//!
//! Split out of `ets_checker.rs`; every message and diagnostic code is unchanged.

use super::super::*;
use crate::build::stage::trace;

/// One diagnostic, in the form both the console and `scripts/oracle/diagnostics.py` read:
/// `<severity> <code> <file>:<line>:<col> <message>`.
pub(crate) struct Diagnostic {
    pub(crate) severity: &'static str,
    /// The reference's console error code (`10605008`), or `-` when it prints none.
    pub(crate) code: &'static str,
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) message: String,
}

impl Diagnostic {
    pub(crate) fn line(&self) -> String {
        if trace::Switch::ObjTrace.on() && self.message.contains("arkts-no-untyped-obj-literals") {
            eprintln!(
                "[obj] {}:{} {}\n{}",
                self.file,
                self.line,
                self.column,
                std::backtrace::Backtrace::force_capture()
            );
        }
        // A diagnostic the reference reports against the whole file (`10905231`, `10905402`) has
        // no line or column; both are zero and print as `-`, the form `diagnostics.py` documents.
        let line = if self.line == 0 {
            "-".to_string()
        } else {
            self.line.to_string()
        };
        let column = if self.column == 0 {
            "-".to_string()
        } else {
            self.column.to_string()
        };
        format!(
            "{} {} {}:{}:{} {}",
            self.severity, self.code, self.file, line, column, self.message
        )
    }
}

/// What the SDK says about ArkUI components: each one's own attribute names, the names every
/// component inherits, and the parents a component may be nested in.
#[derive(Default, Clone)]
pub(crate) struct ComponentTables {
    pub(in crate::build::stage::ets_checker) attributes:
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    pub(in crate::build::stage::ets_checker) common: std::collections::HashSet<String>,
    pub(in crate::build::stage::ets_checker) parents:
        std::collections::HashMap<String, Vec<String>>,
    pub(in crate::build::stage::ets_checker) children:
        std::collections::HashMap<String, Vec<String>>,
}

/// The **JSON** side of the same metadata: what `build-tools/ets-loader/components/*.json`
/// says, which is a different set of names from the declarations above (ADR §6.4).
///
/// The reference keeps these as six JS values in `component_map.js`, and the two rules that read
/// them must not read the declarations instead: `10505001` is the declaration side's rule, and
/// P2 analysis §1.5 measures how far the two global sets are apart (56 names narrow, 208 wide).
///
/// | field | reference value | consumer |
/// |---|---|---|
/// | `buildin_style_names` | `BUILDIN_STYLE_NAMES` | `10905228` |
/// | `attrs` | `COMPONENT_MAP[c].attrs` | `10905360` |
/// | `has_attrs_key` | `!(!COMPONENT_MAP[c] \|\| !COMPONENT_MAP[c].attrs)` | `10905360` |
/// | `common` | `COMMON_ATTRS` (`components/common_attrs.json`) | `10905360` |
/// | `special` | `GESTURE_ATTRS` ∪ `TRANSITION_COMMON_ATTRS` ∪ `FOREACH_ATTRIBUTE` | `10905360` |
/// | `systemapi` | `COMPONENT_SYSTEMAPI_NAMES` | `10905228` (the exemption list) |
///
/// `attrs` keeps an entry for **every** component, including the nine whose JSON has no `attrs`
/// key at all (their set is empty). That is why `has_attrs_key` is a separate field: the
/// reference rejects every name — the shared tables included — for those nine, while a
/// component with `"attrs": []` (truthy in JS) still accepts the four shared tables.
#[derive(Default, Clone)]
pub(crate) struct BuiltinStyleTables {
    pub(in crate::build::stage::ets_checker) attrs:
        std::collections::HashMap<String, std::collections::HashSet<String>>,
    pub(in crate::build::stage::ets_checker) has_attrs_key: std::collections::HashSet<String>,
    pub(in crate::build::stage::ets_checker) common: std::collections::HashSet<String>,
    pub(in crate::build::stage::ets_checker) special: std::collections::HashSet<String>,
    pub(in crate::build::stage::ets_checker) buildin_style_names: std::collections::HashSet<String>,
    /// `COMPONENT_SYSTEMAPI_NAMES`: the attribute names the `systemApi: true` components lend,
    /// which `10905228` exempts. Derived from `components/*.json` (`systemApi`), so it is the
    /// JSON side's data even though the *rule* it serves sits next to the declaration rule.
    pub(in crate::build::stage::ets_checker) systemapi: std::collections::HashSet<String>,
}

impl BuiltinStyleTables {
    /// `GESTURE_ATTRS` — a literal in the shipped `component_map.js`.
    const GESTURE_ATTRS: [&'static str; 3] = ["gesture", "parallelGesture", "priorityGesture"];
    /// `TRANSITION_COMMON_ATTRS` — likewise a literal.
    const TRANSITION_COMMON_ATTRS: [&'static str; 4] = ["slide", "translate", "scale", "opacity"];
    /// `FOREACH_ATTRIBUTE` — likewise a literal.
    const FOREACH_ATTRIBUTE: [&'static str; 1] = ["onMove"];

    /// The JSON side as one value, with `BUILDIN_STYLE_NAMES` derived here rather than at each
    /// read: the reference fills it in one place and both rules ask the same value.
    pub(crate) fn from_parts(
        attrs: std::collections::HashMap<String, std::collections::HashSet<String>>,
        has_attrs_key: std::collections::HashSet<String>,
        common: std::collections::HashSet<String>,
        systemapi: std::collections::HashSet<String>,
    ) -> Self {
        let special: std::collections::HashSet<String> = Self::GESTURE_ATTRS
            .iter()
            .chain(Self::TRANSITION_COMMON_ATTRS.iter())
            .chain(Self::FOREACH_ATTRIBUTE.iter())
            .map(|name| (*name).to_string())
            .collect();
        // `component_map.js` fills `BUILDIN_STYLE_NAMES` in two steps: the four tables first,
        // then `COMPONENT_MAP[e].attrs && COMPONENT_MAP[e].attrs.length && forEach(add)`.
        let mut buildin_style_names = common.clone();
        buildin_style_names.extend(special.iter().cloned());
        for names in attrs.values() {
            buildin_style_names.extend(names.iter().cloned());
        }
        Self {
            attrs,
            has_attrs_key,
            common,
            special,
            buildin_style_names,
            systemapi,
        }
    }

    /// `(BUILDIN_STYLE_NAMES, COMMON_ATTRS)` sizes — the 902 / 210 of the P2 analysis §1.3.
    #[cfg(test)]
    pub(crate) fn sizes(&self) -> (usize, usize) {
        (self.buildin_style_names.len(), self.common.len())
    }
}

impl ComponentTables {
    /// The four tables the SDK scan produced, as one value.
    ///
    /// The model owns the table (`stage/program.rs`) and hands it over here, so the fields stay
    /// private to this module: no rule can reach a table except through a query, and the storage
    /// below is written exactly once, by [`set_component_attributes`].
    ///
    /// `COMPONENT_SYSTEMAPI_NAMES` is **not** one of them any more: it is derived from
    /// `components/*.json`'s `systemApi`, so it belongs to the JSON side and travels in
    /// [`BuiltinStyleTables`] (P2 leftover 2, ADR §6.4). Its only reader, `10905228`, reads that
    /// side anyway.
    pub(crate) fn from_parts(
        attributes: std::collections::HashMap<String, std::collections::HashSet<String>>,
        common: std::collections::HashSet<String>,
        parents: std::collections::HashMap<String, Vec<String>>,
        children: std::collections::HashMap<String, Vec<String>>,
    ) -> Self {
        Self {
            attributes,
            common,
            parents,
            children,
        }
    }
}

/// What a rule is allowed to read.
///
/// Deliberately narrow: `source` and the derived tables. Anything a rule needs that is not here
/// (the UI view, the semantic tables) gets added when a rule actually needs it, so the struct stays
/// a description of real needs instead of a bag of everything the old inline blocks could reach.
pub(crate) struct CheckCtx<'a> {
    pub(crate) source: &'a str,
    /// The file's function return-type table (`Checker::fn_returns`).
    /// `rules/arkts_syntax.rs`'s `ExtendsFunction` and `ClassDecoratorNotCallable` read it
    /// through the context instead of walking the parsed program (C10: `CheckCtx` no
    /// longer holds a `Program`).
    pub(crate) fn_returns: &'a std::collections::HashMap<String, String>,
    /// Classes declared in this file (`Checker::class_names`, derived from the parsed program by
    /// `DerivedTables`). `arkts-extends-only-class` reads it to tell a class heritage from an
    /// interface one, and `ts-static-member-access` to tell a class name from a value.
    pub(crate) class_names: &'a std::collections::BTreeSet<String>,
    /// `const x = new SomeClass()` bindings (`Checker::instances`): `ts-static-member-access`
    /// only reports a base that is one of these.
    pub(crate) instances: &'a std::collections::HashMap<String, String>,
    /// Class -> the members it declares `private` (`Checker::private_members`).
    pub(crate) private_members:
        &'a std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Class -> the members it declares `protected` (`Checker::protected_members`).
    pub(crate) protected_members:
        &'a std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// The diagnostics this file has already reported, in the order they were pushed.
    ///
    /// One rule reads it: `class X extends <interface>` is only reported when the earlier
    /// `arkts-unique-names` pass did not already answer the same name (`10605004`), which is
    /// what keeps `fixtures/arkts-extends-interface-name` at its single line.
    pub(crate) out: &'a [Diagnostic],
    /// `Checker::lints`: the file is `.ets`, so the ArkTS rules apply at all.
    ///
    /// One rule keeps the `if checker.lints` its block sat in ([`SendableAsType`]) — that block
    /// was the only guard around it, and a plain `.ts` file must not report it.
    pub(crate) lints: bool,
    /// The return types of the declaration files this file imports — `Checker::declarations`,
    /// which is `FileModel::returns` copied once at construction.
    ///
    /// One rule reads it ([`DeclaredReturnAssignment`]): `const n: number = helper()` where the
    /// imported `helper` returns `string`.
    pub(crate) declarations: &'a [(String, String)],
    /// The line index for `source`.
    ///
    /// A rule iterates `ctx.line_index.lines()` to get `(offset, line)` instead of keeping its
    /// own `offset += line.len() + 1` prologue — that six-line prologue was copied 120 times
    /// across the checker.
    pub(crate) line_index: &'a LineIndex<'a>,
}

impl Checker<'_> {
    /// A diagnostic that belongs to the file rather than to a position in it.
    pub(in crate::build::stage::ets_checker) fn push_file_level(
        &mut self,
        severity: &'static str,
        code: &'static str,
        message: String,
    ) {
        self.out.push(Diagnostic {
            severity,
            code,
            file: self.file.clone(),
            line: 0,
            column: 0,
            message,
        });
    }

    pub(in crate::build::stage::ets_checker) fn push(
        &mut self,
        severity: &'static str,
        code: &'static str,
        offset: usize,
        message: String,
    ) {
        // 参考侧的 FAQ 行只在真有 ArkTS linter 规则报错时出现
        // （`fixtures/ui-entry-count` 只有页面结构错误，没有这一行）。
        if message.contains("(arkts-") {
            self.linter_hit = true;
        }
        let (line, column) = self.position(offset);
        self.out.push(Diagnostic {
            severity,
            code,
            file: self.file.clone(),
            line,
            column,
            message,
        });
    }

    /// 1-based line, 1-based column counted in characters (the reference counts columns the way
    /// an editor shows them, not in bytes).
    ///
    /// The arithmetic is [`LineIndex`]'s, not this file's: the index must answer exactly what
    /// `ets_source_map::line_column` answers (that module sweeps their equality), so the clamp
    /// past the end and the retreat to a character boundary come along with it.
    pub(in crate::build::stage::ets_checker) fn position(&self, offset: usize) -> (usize, usize) {
        let position = self.line_index.line_col(offset);
        (position.line, position.column)
    }
}
