//! The declaration-side inference the rules share: [`TypeShape`] (what an indexed
//! receiver is), [`DeclaredShapes`] (the declarations it is read from), and the
//! `Checker` methods that judge literals, conversions and call sites against them.
//!
//! Split out of `ets_checker.rs`; every judge is unchanged.

use super::super::*;
#[cfg(any(test, not(feature = "typed-checker")))]
use crate::build::stage::trace;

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
    /// 数组字面量的每个元素都要能赋给元素类型（`numbers: number[] = [1, 'two']` 报在
    /// `'two'`，9:27 of `fixtures/type-assign-return-element`）。
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(in crate::build::stage::ets_checker) fn judge_array_initializer(
        &mut self,
        annotation: Option<&TSTypeAnnotation<'_>>,
        init: Option<&Expression<'_>>,
    ) {
        let Some(annotation) = annotation else {
            return;
        };
        let TSType::TSArrayType(array) = &annotation.type_annotation else {
            return;
        };
        let element = match array.element_type {
            TSType::TSNumberKeyword(_) => "number",
            TSType::TSStringKeyword(_) => "string",
            TSType::TSBooleanKeyword(_) => "boolean",
            _ => return,
        };
        let Some(Expression::ArrayExpression(literal)) = init else {
            return;
        };
        for item in &literal.elements {
            let spelling = match item {
                oxc_ast::ast::ArrayExpressionElement::NumericLiteral(_) => "number",
                oxc_ast::ast::ArrayExpressionElement::StringLiteral(_) => "string",
                oxc_ast::ast::ArrayExpressionElement::BooleanLiteral(_) => "boolean",
                _ => continue,
            };
            if spelling == element {
                continue;
            }
            self.push(
                "ERROR",
                "10505001",
                item.span().start as usize,
                trace_rule(
                    "L6694",
                    format!("Type '{spelling}' is not assignable to type '{element}'."),
                ),
            );
        }
    }

    /// `process_system_module.js`: an `@ohos.*` / `@system.*` request the SDK does not declare
    /// has no declaration file behind it. The reference reports it at the specifier instead of
    /// letting the runtime fail to resolve it (measured on `fixtures/ohos-missing-module`).
    /// Records `name -> class` when the annotation names a class of this file, so a member access
    /// through it can be judged (`Property 'notAReal' does not exist on type 'Holder'.`).
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(in crate::build::stage::ets_checker) fn remember_class_type(
        &mut self,
        pattern: &oxc_ast::ast::BindingPattern<'_>,
    ) {
        let (oxc_ast::ast::BindingPatternKind::BindingIdentifier(name), Some(annotation)) =
            (&pattern.kind, pattern.type_annotation.as_ref())
        else {
            return;
        };
        let oxc_ast::ast::TSType::TSTypeReference(reference) = &annotation.type_annotation else {
            return;
        };
        let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) = &reference.type_name else {
            return;
        };
        if self.members.contains_key(type_name.name.as_str()) {
            // The reference prints the type as written, arguments included
            // (`Property 'notAReal' does not exist on type 'Box<number>'.`, 10:41 of
            // `fixtures/type-generic-member`).
            let mut display = type_name.name.to_string();
            if let Some(arguments) = &reference.type_arguments {
                let rendered: Vec<String> = arguments
                    .params
                    .iter()
                    .map(|argument| match argument {
                        oxc_ast::ast::TSType::TSNumberKeyword(_) => "number".to_string(),
                        oxc_ast::ast::TSType::TSStringKeyword(_) => "string".to_string(),
                        oxc_ast::ast::TSType::TSBooleanKeyword(_) => "boolean".to_string(),
                        oxc_ast::ast::TSType::TSTypeReference(reference) => {
                            match &reference.type_name {
                                oxc_ast::ast::TSTypeName::IdentifierReference(identifier) => {
                                    identifier.name.to_string()
                                }
                                _ => "_".to_string(),
                            }
                        }
                        _ => "_".to_string(),
                    })
                    .collect();
                display = format!("{display}<{}>", rendered.join(", "));
            }
            // 同名局部在多处按不同类型声明时按名字全局映射会串台：
            // `fixtures/configuration-page` 里 `options` 既被标成本文件的 `ToastOptions`，
            // 又在新行上是 `new picker.DocumentSaveOptions()`，后者的成员在 SDK 里，
            // 于是 `options.newFileNames` 被报成「ToastOptions 没有该成员」（1282:13）。
            // 冲突时不登记，宁可不判。
            if self.class_locals.remove(name.name.as_str()).is_none() {
                self.class_locals.insert(name.name.to_string(), display);
            }
        } else {
            // The annotation names a type this file does not declare, so its members are unknown
            // here. An earlier declaration of the same name must not decide this one: two locals
            // called `budget` with different classes reported a field of the second as missing
            // from the first.
            if trace::Switch::ClassTrace.on() {
                eprintln!(
                    "[class] cleared {} (annotation {})",
                    name.name.as_str(),
                    type_name.name
                );
            }
            self.class_locals.remove(name.name.as_str());
        }
    }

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

    /// The shape of an indexed receiver, from this file's declarations. See [`TypeShape`] for why
    /// an unresolvable receiver is not judged instead of being assumed to be a field.
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(in crate::build::stage::ets_checker) fn receiver_shape(
        &self,
        receiver: &Expression<'_>,
    ) -> TypeShape {
        match receiver {
            Expression::Identifier(identifier) => self
                .shapes
                .values
                .get(identifier.name.as_str())
                .copied()
                .unwrap_or(TypeShape::Unknown),
            // `isStringType` is whitelisted, and so is `isArrayLiteralExpression`.
            Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => TypeShape::Indexable,
            Expression::ArrayExpression(_) => TypeShape::Sequence,
            Expression::ParenthesizedExpression(parenthesized) => {
                self.receiver_shape(&parenthesized.expression)
            }
            // `this.<field>[i]`: the field's annotation is the only declaration to read.
            Expression::StaticMemberExpression(member) => {
                if !matches!(&member.object, Expression::ThisExpression(_)) {
                    return TypeShape::Unknown;
                }
                let field = member.property.name.as_str();
                let own = self
                    .current_class
                    .as_ref()
                    .and_then(|class| self.shapes.fields.get(class))
                    .and_then(|fields| fields.get(field));
                own.or_else(|| {
                    self.shapes
                        .fields
                        .values()
                        .find_map(|fields| fields.get(field))
                })
                .copied()
                .unwrap_or(TypeShape::Unknown)
            }
            Expression::NewExpression(new) => match &new.callee {
                Expression::Identifier(identifier) => self
                    .shapes
                    .types
                    .get(identifier.name.as_str())
                    .copied()
                    .unwrap_or(TypeShape::Unknown),
                _ => TypeShape::Unknown,
            },
            _ => TypeShape::Unknown,
        }
    }

    /// Judges an object literal against the interface it is declared to be: value mismatches, a
    /// member the interface does not declare (with the untyped-literal rule), and a member the
    /// literal leaves out. `anchor` is where the missing-member line points — the declarator's name
    /// (`fixtures/type-missing-member`: 6:9) or the field's name
    /// (`fixtures/type-field-shape`: 8:10).
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(in crate::build::stage::ets_checker) fn judge_literal(
        &mut self,
        spelled: &str,
        expected: &std::collections::HashMap<String, String>,
        literal: &oxc_ast::ast::ObjectExpression<'_>,
        anchor: usize,
    ) {
        // An empty table is no information: judging a literal against it calls every property
        // excess and raises the untyped-literal rule as well.
        if expected.is_empty() {
            return;
        }
        // An index-signature interface answers every key, so the member tables do not describe it:
        // its literals are covered by `index_signature_literal_violations`.
        if self.index_signatures.contains_key(spelled) {
            return;
        }
        // A merged declaration has no single member list either; the reference reports the merge
        // itself and stops (`fixtures/type-declaration-merge`).
        if self.merged_types.contains(spelled) {
            return;
        }
        for (offset, message) in object_literal_violations(literal, expected) {
            self.push("ERROR", "10505001", offset, message);
        }
        let provided: std::collections::HashSet<&str> = literal
            .properties
            .iter()
            .filter_map(|property| match property {
                ObjectPropertyKind::ObjectProperty(property) => match &property.key {
                    PropertyKey::StaticIdentifier(key) => Some(key.name.as_str()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let mut excess: Vec<&str> = provided
            .iter()
            .copied()
            .filter(|member| !expected.contains_key(*member))
            .collect();
        excess.sort_unstable();
        if let Some(member) = excess.first() {
            let start = literal.span.start as usize;
            let at = self
                .source
                .get(start..)
                .and_then(|rest| rest.find(member))
                .map(|found| start + found)
                .unwrap_or(start);
            self.push(
                "ERROR",
                "10505001",
                at,
                trace_rule("L7003", format!(
                    "Type '{}' is not assignable to type '{spelled}'. Object literal may only specify known properties, and '{member}' does not exist in type '{spelled}'.",
                    object_spelling(literal)
                )),
            );
            self.push(
                "ERROR",
                "10605038",
                start,
                "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)"
                    .to_string(),
            );
        }
        // 字面量里带展开（`{ ...input }`）时字段来源在运行时才知道，不判缺字段
        // （`fixtures/arkts-spread-object` 只有 `arkts-no-spread` 一条）。
        if self
            .source
            .get(literal.span.start as usize..literal.span.end as usize)
            .is_some_and(|text| text.contains("..."))
        {
            return;
        }
        let optional = self
            .optional_members
            .get(spelled)
            .cloned()
            .unwrap_or_default();
        let mut missing: Vec<&String> = expected
            .keys()
            .filter(|member| !provided.contains(member.as_str()))
            .filter(|member| !optional.contains(member.as_str()))
            .collect();
        missing.sort();
        if let Some(member) = missing.first() {
            self.push(
                "ERROR",
                "10505001",
                anchor,
                format!(
                    "Property '{member}' is missing in type '{}' but required in type '{spelled}'.",
                    object_spelling(literal)
                ),
            );
        }
    }

    /// A cast that cannot be honest: `"s" as number` reports at the expression
    /// (`Conversion of type 'string' to type 'number' may be a mistake …`, 8:13 of
    /// `fixtures/type-union`). `as const` keeps its own rule.
    #[cfg(any(test, not(feature = "typed-checker")))]
    pub(in crate::build::stage::ets_checker) fn judge_conversion(
        &mut self,
        it: &oxc_ast::ast::TSAsExpression<'_>,
    ) {
        let found = match &it.expression {
            Expression::StringLiteral(_) => "string",
            Expression::NumericLiteral(_) => "number",
            Expression::BooleanLiteral(_) => "boolean",
            _ => return,
        };
        let wanted = match &it.type_annotation {
            TSType::TSNumberKeyword(_) => "number",
            TSType::TSStringKeyword(_) => "string",
            TSType::TSBooleanKeyword(_) => "boolean",
            _ => return,
        };
        if found == wanted {
            return;
        }
        self.push(
            "ERROR",
            "10505001",
            it.expression.span().start as usize,
            format!(
                "Conversion of type '{found}' to type '{wanted}' may be a mistake because neither type sufficiently overlaps with the other. If this was intentional, convert the expression to 'unknown' first."
            ),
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
