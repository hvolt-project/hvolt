//! The declaration-side inference the rules share: [`TypeShape`] (what an indexed
//! receiver is), [`DeclaredShapes`] (the declarations it is read from), and the
//! `Checker` methods that judge literals, conversions and call sites against them.
//!
//! Split out of `ets_checker.rs`; every judge is unchanged.

use super::super::*;

/// What an indexed receiver *is*, as far as `arkts-no-props-by-index` is concerned.
///
/// The reference asks its type checker (`isElementAcessAllowed`, `typescript.js:164260`); hvolt
/// has none, so the shape is read off the **declaration** — an annotation, an initialiser, or a
/// class field. Naming the four answers keeps the rule's judge one comparison wide.
///
/// Boundary, and it is this rule's honest limit: `Unknown` covers everything the declaration
/// cannot answer — a call's return value, a generic instantiation, a chain through members. Those
/// are **not judged**. Judging them was the behaviour that reported `SITES[i]`: guessing "not a
/// known array, therefore a field" is a false positive generator. Filling that gap needs a type
/// checker, not a longer list of names.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::build::stage::ets_checker) enum TypeShape {
    /// `T[]`, `[A, B]`, `Array<T>`, `ReadonlyArray<T>`, a typed array, an array or tuple literal.
    /// `isIndexableArray` / `isTuple` whitelist the index, so this is legal.
    Sequence,
    /// `Record<K, V>`, `Map<K, V>`, `string`, `any`/`unknown`, an enum, `esObject`, or a symbol
    /// from a library — every one of them is whitelisted, so the index is legal.
    Indexable,
    /// A class, an interface or an object literal this project declares: the "field" the rule
    /// reports.
    Object,
    /// No declaration in reach. Not judged; see above.
    Unknown,
}

/// The declarations [`TypeShape`] is read from — the stand-in for the type checker hvolt does not
/// have.
#[derive(Default)]
pub(in crate::build::stage::ets_checker) struct DeclaredShapes {
    /// Named types this file resolves: classes and interfaces (`Object`), enums (`Indexable`),
    /// type aliases and imported names (whatever their right-hand side says).
    pub(in crate::build::stage::ets_checker) types: std::collections::HashMap<String, TypeShape>,
    /// `const` / `let` / `var` names and function parameters, by bare name. A bare name is all the
    /// scope hvolt keeps: a shadowed name is one entry, and a wrong guess still has to resolve to
    /// `Object` before anything is reported.
    pub(in crate::build::stage::ets_checker) values: std::collections::HashMap<String, TypeShape>,
    /// Class fields: `class -> field -> shape`. `this.<field>[i]` is read from here.
    pub(in crate::build::stage::ets_checker) fields:
        std::collections::HashMap<String, std::collections::HashMap<String, TypeShape>>,
}

impl Checker<'_> {
    /// 该偏移所在行若是无注解的 `const <name> = …`，返回 `name` 的偏移。
    pub(in crate::build::stage::ets_checker) fn unannotated_binding_at(
        &self,
        at: usize,
    ) -> Option<usize> {
        let start = self.source[..at.min(self.source.len())]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = self.source[at.min(self.source.len())..]
            .find('\n')
            .map(|i| at + i)
            .unwrap_or(self.source.len());
        let line = &self.source[start..end];
        let trimmed = line.trim_start();
        let rest = trimmed.strip_prefix("const ")?;
        let eq = rest.find('=')?;
        if rest[..eq].contains(':') {
            return None;
        }
        let name = rest[..eq].trim();
        if name.is_empty() {
            return None;
        }
        Some(start + (line.len() - trimmed.len()) + "const ".len())
    }

    /// 类名当作可调用对象用的一条记录：四条 `10505001` 加一条 `arkts-no-classes-as-obj`。
    pub(in crate::build::stage::ets_checker) fn class_as_object(
        &mut self,
        object_start: usize,
        dot_start: usize,
        member_start: usize,
        call_end: usize,
        name: &str,
    ) {
        let (line, column) = self.position(object_start);
        if self
            .out
            .iter()
            .any(|d| d.line == line && d.column == column && d.message.contains("is not callable"))
        {
            return;
        }
        let member = self.source[member_start..]
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or("")
            .to_string();
        self.push(
            "ERROR",
            "10505001",
            object_start,
            format!(
                "Value of type 'typeof {name}' is not callable. Did you mean to include 'new'?"
            ),
        );
        self.push("ERROR", "10505001", dot_start, "'(' expected.".to_string());
        self.push(
            "ERROR",
            "10505001",
            member_start,
            format!("Cannot find name '{member}'."),
        );
        self.push("ERROR", "10505001", call_end, "',' expected.".to_string());
        self.push(
            "WARN",
            "-",
            object_start,
            "Classes cannot be used as objects (arkts-no-classes-as-obj)".to_string(),
        );
    }

    /// `this.name(` where `name` is a decorated data field, at the member name.
    ///
    /// The parsed tree cannot answer this: a `build()` body is blanked so the parser accepts the
    /// file at all, and that is exactly where the call site of
    /// `fixtures/member-collision` lives (line 15). The token stream has no such blind spot.
    pub(in crate::build::stage::ets_checker) fn scan_call_sites(&mut self) {
        if !self.lints || self.every_data_field.is_empty() {
            return;
        }
        use crate::build::lex::{tokenize, Kind};
        let tokens = tokenize(self.source);
        let mut index = 0usize;
        while index + 3 < tokens.len() {
            let ok = tokens[index].kind == Kind::Ident
                && self.source.get(tokens[index].start..tokens[index].end) == Some("this")
                && tokens[index + 1].is_punct('.')
                && tokens[index + 2].kind == Kind::Ident
                && tokens[index + 3].is_punct('(');
            if !ok {
                index += 1;
                continue;
            }
            let name = self
                .source
                .get(tokens[index + 2].start..tokens[index + 2].end);
            if let Some(name) = name {
                if let Some((_, display)) = self
                    .every_data_field
                    .iter()
                    .find(|(field, _)| field == name)
                {
                    let display = *display;
                    self.push(
                        "ERROR",
                        "10505001",
                        tokens[index + 2].start,
                        format!(
                            "This expression is not callable. Type '{display}' has no call signatures."
                        ),
                    );
                }
            }
            index += 4;
        }
    }
}
