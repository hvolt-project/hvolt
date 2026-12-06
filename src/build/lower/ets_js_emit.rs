//! The JavaScript emit half — **the `#[cfg(test)]` oracle since D11-4**; production is
//! [`crate::aim::pass::js_half`] (P5 `js_half_emit`).
//!
//! [`crate::build::ets_transform::emits_js`] answers the reference's
//! `shouldEmitJs = project.shouldEmitJs || (hasTsNoCheckOrTsIgnoreFlag(file) && !checkHasKeepTs(file))`
//! (`lib/fast_build/ets_ui/rollup-plugin-ets-typescript.js`), and that answer picks which half of
//! the reference writes the file the back end compiles:
//!
//! - **false** — the transformed tree is printed back *as TypeScript* (`printSourceFile`), the
//!   shape this pipeline reproduces everywhere: type annotations, `import type` and a non-`const`
//!   `enum` declaration all reach the back end.
//! - **true** — TypeScript emits **JavaScript** for the file (`program.emit`), and the reference
//!   stages it as `.js` (`ark_compiler/utils.writeFileContent`:
//!   `isSpecifiedExt(id, EXTNAME_JS) || (target = changeFileExtension(target, EXTNAME_JS))`).
//!
//! This module used to be that second half: a type eraser plus the one downlevel the emit performs
//! on a non-`const` `enum`, applied by spans over the text the lowering produced. D11-4 retired it
//! from the production path: the parts AIM can carry are P5's two arms (`const enum` declaration
//! dropped, non-`const` enum lowered to the object the emit builds — with P3's settled member
//! values, not a slice of the initializer text), and the parts AIM cannot carry (annotations,
//! `as`/`!` assertions, class modifiers) have no object at all, because types never reach AIM
//! (S9). What the back end reads is the AIM, so both halves of the reference produce one program.
//!
//! **Why the code stays.** It is the oracle the pass is held to: the shapes below are the
//! reference's own emit, measured by running it
//! (`…/ets-loader/node_modules/typescript/lib/typescript.js`, `program.emit`, target ES2021,
//! module ESNext) over them, and
//! `js_half::tests::the_settled_file_is_the_lowering_of_the_emitted_text` lowers this module's
//! output and requires P5's AIM to be the same tree. It is deleted when the text bridge is
//! (D11-6), not before.
//!
//! `fixtures/probe-tsnocheck-ts` is the probe that decides the record name, and its whole emitted
//! file is
//!
//! ```text
//! export const v = 7 /* E.A */;
//! ```
//!
//! from a source that carried an `import type`, an `export type` and a `const enum` (the enum
//! declaration and its uses are settled by P4/P5).
//!
//! What is *not* reproduced, on purpose: the reference re-prints the whole file (its indent unit
//! and quote style are the printer's, while this keeps the text it was given); it moves an
//! initialised class field into the constructor and injects `__classPrivateFieldGet`-style helpers
//! for `#private` members; and a `namespace`, an `import … = require(…)` or an `export =` has no
//! JavaScript spelling at all — those are reported as errors rather than written out as syntax
//! the back end cannot parse.

#[cfg(test)]
use oxc_ast::ast::{
    AccessorProperty, BindingPattern, Class, ClassElement, Declaration, Decorator,
    ExportDefaultDeclarationKind, Expression, FormalParameters, Function, ImportDeclaration,
    ImportOrExportKind, MethodDefinition, MethodDefinitionKind, MethodDefinitionType,
    PropertyDefinitionType, Statement, TSEnumDeclaration, TSEnumMemberName, TSModuleDeclaration,
    TSModuleDeclarationKind, TSNamespaceExportDeclaration, TSThisParameter, VariableDeclaration,
};
#[cfg(test)]
use oxc_ast_visit::{walk, Visit};
#[cfg(test)]
use oxc_span::{GetSpan, Span};
#[cfg(test)]
use oxc_syntax::scope::ScopeFlags;

/// The indentation this emit writes for the statements it synthesises. TypeScript's emitter prints
/// four spaces, which is also the layout the lowering's printer uses.
#[cfg(test)]
const INDENT: &str = "    ";

/// The modifiers that exist only in TypeScript's grammar. `static`, `async`, `get` and `set` are
/// JavaScript and stay; these are erased wherever they sit in front of a declaration's key. The
/// list is also what erases `declare`/`abstract` in front of a `class`.
#[cfg(test)]
const TS_MODIFIERS: &[&str] = &[
    "public",
    "private",
    "protected",
    "readonly",
    "abstract",
    "override",
    "declare",
    // An auto-accessor (`accessor x = 1`) is a stage-3 proposal with no `es2abc` spelling: the
    // getter/setter pair is what the reference's emit synthesises, and this one keeps the field.
    "accessor",
];

/// Emit the JavaScript TypeScript's own emit would produce for `text`.
///
/// `text` is the lowering's output — the TypeScript the `.ts` half would have staged — and the
/// answer is the text the reference stages as `.js`. Production no longer calls this (P5 settles
/// the two arms on AIM); it is the oracle the pass is held to. An unparsable text, or a construct
/// with no JavaScript spelling, is an error: the alternative is a `.js` file the back end refuses
/// to merge, which names neither the file nor the construct.
#[cfg(test)]
pub(crate) fn emit_js(text: &str) -> Result<String, String> {
    let allocator = oxc_allocator::Allocator::default();
    let ret = oxc_parser::Parser::new(&allocator, text, oxc_span::SourceType::ts()).parse();
    if ret.panicked || !ret.errors.is_empty() {
        let first = ret
            .errors
            .first()
            .map(|error| format!("{error:?}"))
            .unwrap_or_else(|| "parser panicked".to_string());
        return Err(format!("JavaScript emit: the text does not parse: {first}"));
    }
    let mut eraser = Eraser {
        text,
        edits: Vec::new(),
        classes: Vec::new(),
        unsupported: None,
    };
    eraser.visit_program(&ret.program);
    if let Some(reason) = eraser.unsupported {
        return Err(format!("JavaScript emit: {reason}"));
    }
    Ok(apply_edits(text, eraser.edits))
}

/// The JavaScript half of a lowering's tail — **the oracle**, not production (D11-4).
///
/// One gate decides both of its steps, because the reference's `shouldEmitJs` decides both: a file
/// it sends through `program.emit` has no `const enum` left (the declaration goes and the uses are
/// already literals by then — [`crate::build::lower::enum_init::drop_const_enums`]) and no
/// TypeScript left either. The branch that prints the tree back keeps the text exactly as the
/// lowering wrote it. P5 (`aim::pass::js_half`) is what production runs now; this chain is what
/// `js_half::tests::the_settled_file_is_the_lowering_of_the_emitted_text` holds it to.
#[cfg(test)]
pub(crate) fn js_half(source: &str, text: &str) -> Result<String, String> {
    if !crate::build::ets_transform::emits_js(source) {
        return Ok(text.to_string());
    }
    let erased = crate::build::lower::enum_init::drop_const_enums(text);
    emit_js(&erased)
}

/// One replacement over the source text: `[start, end)` becomes `replacement`.
#[cfg(test)]
struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

/// The collector: a walk over the parsed text that records what the emit removes.
#[cfg(test)]
struct Eraser<'t> {
    text: &'t str,
    edits: Vec<Edit>,
    /// One entry per class currently being walked: whether it extends another class. A parameter
    /// property's assignment goes after `super(...)` in a derived class and at the top otherwise.
    classes: Vec<bool>,
    /// The first construct with no JavaScript spelling. Reported once, as the build's error.
    unsupported: Option<String>,
}

#[cfg(test)]
impl<'t> Eraser<'t> {
    /// The text one span covers.
    fn slice(&self, span: Span) -> &'t str {
        let text: &'t str = self.text;
        let (start, end) = (span.start as usize, span.end as usize);
        if start <= end && end <= text.len() && text.is_char_boundary(start) {
            &text[start..end]
        } else {
            ""
        }
    }

    fn push(&mut self, start: usize, end: usize, replacement: &str) {
        if start <= end
            && end <= self.text.len()
            && self.text.is_char_boundary(start)
            && self.text.is_char_boundary(end)
        {
            self.edits.push(Edit {
                start,
                end,
                replacement: replacement.to_string(),
            });
        }
    }

    fn erase_range(&mut self, start: usize, end: usize) {
        if start < end {
            self.push(start, end, "");
        }
    }

    fn erase_span(&mut self, span: Span) {
        self.erase_range(span.start as usize, span.end as usize);
    }

    /// Delete a statement, taking its line with it: the indentation in front and the line break
    /// behind. A file whose type declarations are all erased then does not accumulate blank lines,
    /// and the reference's emit writes no blank line for an erased statement either.
    fn erase_statement(&mut self, span: Span) {
        self.erase_statement_from(span.start as usize, span.end as usize);
    }

    fn erase_statement_from(&mut self, start: usize, end: usize) {
        let mut start = start;
        while start > 0 && matches!(self.text.as_bytes()[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        let mut end = end;
        while matches!(self.text.as_bytes().get(end), Some(b' ' | b'\t')) {
            end += 1;
        }
        if self.text[end..].starts_with("\r\n") {
            end += 2;
        } else if self.text[end..].starts_with('\n') {
            end += 1;
        }
        self.push(start, end, "");
    }

    /// Delete a declaration, taking the keywords in front of it with it: `declare` and `const` sit
    /// outside the span oxc reports for the declaration they modify.
    fn erase_declaration(&mut self, span: Span, keywords: &[&str]) {
        let mut start = span.start as usize;
        loop {
            let mut word_end = start;
            while word_end > 0 && matches!(self.text.as_bytes()[word_end - 1], b' ' | b'\t') {
                word_end -= 1;
            }
            let mut word_start = word_end;
            while word_start > 0 && is_ident_byte(self.text.as_bytes()[word_start - 1]) {
                word_start -= 1;
            }
            if word_start < word_end && keywords.contains(&&self.text[word_start..word_end]) {
                start = word_start;
            } else {
                break;
            }
        }
        self.erase_statement_from(start, span.end as usize);
    }

    /// Erase declaration keywords written in front of `at` — `abstract class`, `declare class` —
    /// for the nodes whose span starts behind them.
    fn drop_keywords_before(&mut self, at: usize, keywords: &[&str]) {
        let mut cursor = at;
        loop {
            let mut word_end = cursor;
            while word_end > 0 && matches!(self.text.as_bytes()[word_end - 1], b' ' | b'\t') {
                word_end -= 1;
            }
            let mut word_start = word_end;
            while word_start > 0 && is_ident_byte(self.text.as_bytes()[word_start - 1]) {
                word_start -= 1;
            }
            if word_start == word_end || !keywords.contains(&&self.text[word_start..word_end]) {
                break;
            }
            let mut end = word_end;
            while matches!(self.text.as_bytes().get(end), Some(b' ' | b'\t')) {
                end += 1;
            }
            self.push(word_start, end, "");
            cursor = word_start;
        }
    }

    /// Delete the TypeScript-only modifier keywords written between two positions: the region
    /// between a declaration's decorators and its key, where nothing but modifiers can sit.
    fn drop_modifiers(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let rest = &self.text[at..to];
            let Some(first) = rest.chars().next() else {
                break;
            };
            if !(first.is_ascii_alphanumeric() || first == '_' || first == '$') {
                at += first.len_utf8();
                continue;
            }
            let length = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'))
                .unwrap_or(rest.len());
            let word = &rest[..length];
            if TS_MODIFIERS.contains(&word) {
                let mut end = at + length;
                while matches!(self.text.as_bytes().get(end), Some(b' ' | b'\t')) {
                    end += 1;
                }
                self.push(at, end, "");
                at = end;
            } else {
                at += length;
            }
        }
    }

    /// The position after a computed key's closing bracket. A computed key's span covers the
    /// expression inside the brackets, so an optional marker, a definite one or a type annotation
    /// starts after the `]` rather than after the span.
    fn after_computed_key(&self, key_end: usize) -> usize {
        let mut depth = 0usize;
        for (offset, ch) in self.text[key_end..].char_indices() {
            match ch {
                '[' => depth += 1,
                ']' if depth == 0 => return key_end + offset + 1,
                ']' => depth -= 1,
                _ => {}
            }
        }
        key_end
    }

    /// The indentation of the line `pos` sits on.
    fn line_indent(&self, pos: usize) -> String {
        let start = self.text[..pos]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        self.text[start..]
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .collect()
    }

    fn line_of(&self, pos: usize) -> usize {
        self.text[..pos.min(self.text.len())]
            .matches('\n')
            .count()
            .saturating_add(1)
    }

    fn unsupported(&mut self, pos: usize, what: &str) {
        if self.unsupported.is_none() {
            self.unsupported = Some(format!("{what} (line {})", self.line_of(pos)));
        }
    }

    /// Write a class's parameter properties the way TypeScript's emit does: the parameter keeps its
    /// name, its modifiers and annotation go, and the constructor gains the assignment the
    /// modifier implied (`constructor(private x: number)` assigns `this.x = x`).
    fn constructor_assignments(&mut self, method: &MethodDefinition<'_>) {
        let derived = self.classes.last().copied().unwrap_or(false);
        let params = &method.value.params;
        let mut assignments: Vec<String> = Vec::new();
        for item in &params.items {
            if item.accessibility.is_none() && !item.readonly && !item.r#override {
                continue;
            }
            let from = decorators_end(&item.decorators, item.span.start as usize);
            self.drop_modifiers(from, item.pattern.kind.span().start as usize);
            let Some(name) = binding_name(&item.pattern) else {
                continue;
            };
            assignments.push(format!("this.{name} = {name};"));
        }
        if assignments.is_empty() {
            return;
        }
        let Some(body) = &method.value.body else {
            return;
        };
        let mut insert_at = body.span.start as usize + 1;
        let mut indent = None;
        if derived {
            // After `super(...)`, which has to run before `this` is touched.
            if let Some(first) = body.statements.first() {
                if is_super_call(first) {
                    insert_at = first.span().end as usize;
                    indent = Some(self.line_indent(insert_at));
                }
            }
        }
        let indent = indent.unwrap_or_else(|| match body.statements.first() {
            Some(first) => self.line_indent(first.span().start as usize),
            None => format!("{}{INDENT}", self.line_indent(method.span.start as usize)),
        });
        let mut text = String::new();
        for assignment in &assignments {
            text.push('\n');
            text.push_str(&indent);
            text.push_str(assignment);
        }
        self.push(insert_at, insert_at, &text);
    }

    /// A non-`const` `enum` becomes the object TypeScript's emit builds, member by member:
    ///
    /// ```text
    /// var E;
    /// (function (E) {
    ///     E[E["A"] = 7] = "A";
    /// })(E || (E = {}));
    /// ```
    ///
    /// An exported enum keeps the `export ` the source wrote in front of the declaration, so the
    /// result is `export var E;` followed by the same call — exactly what the reference writes.
    fn enumerate(&mut self, declaration: &TSEnumDeclaration<'_>) {
        if declaration.r#const {
            // `drop_const_enums` already removed every `const enum` whose uses it could inline; a
            // declaration that survived is one it could not read, and it has no runtime value.
            self.erase_declaration(declaration.span, &["const", "declare"]);
            return;
        }
        let name = declaration.id.name.to_string();
        let mut lines = String::new();
        // TypeScript's rule for a member without an initializer: the previous member's value + 1.
        let mut next: Option<f64> = Some(0.0);
        let mut failure: Option<(usize, &'static str)> = None;
        for member in &declaration.body.members {
            let key = match &member.id {
                TSEnumMemberName::Identifier(identifier) => identifier.name.to_string(),
                TSEnumMemberName::String(literal) => literal.value.to_string(),
                TSEnumMemberName::ComputedString(literal) => literal.value.to_string(),
                TSEnumMemberName::ComputedTemplateString(_) => {
                    failure = Some((
                        member.span.start as usize,
                        "an `enum` member named by a computed template string",
                    ));
                    break;
                }
            };
            let key = key_literal(&key);
            match &member.initializer {
                Some(initializer) if is_string_shaped(initializer) => {
                    let value = self.slice(initializer.span()).to_string();
                    lines.push_str(&format!("{INDENT}{name}[{key}] = {value};\n"));
                    next = None;
                }
                Some(initializer) => {
                    let value = self.slice(initializer.span()).to_string();
                    lines.push_str(&format!(
                        "{INDENT}{name}[{name}[{key}] = {value}] = {key};\n"
                    ));
                    next = numeric_value(initializer).map(|number| number + 1.0);
                }
                None => {
                    let Some(value) = next else {
                        failure = Some((
                            member.span.start as usize,
                            "an `enum` member whose value TypeScript cannot compute",
                        ));
                        break;
                    };
                    let literal = format_number(value);
                    lines.push_str(&format!(
                        "{INDENT}{name}[{name}[{key}] = {literal}] = {key};\n"
                    ));
                    next = Some(value + 1.0);
                }
            }
        }
        if let Some((pos, what)) = failure {
            self.unsupported(pos, what);
            return;
        }
        let replacement =
            format!("var {name};\n(function ({name}) {{\n{lines}}})({name} || ({name} = {{}}));");
        let span = declaration.span;
        self.push(span.start as usize, span.end as usize, &replacement);
    }

    /// Whether a declaration has nothing to keep at run time, so the statement that carries it is
    /// erased whole. The exported spellings (`export interface`, `export declare const`) are erased
    /// through the wrapper's span, which is the only one that also covers `export`.
    fn declaration_is_erasable(declaration: &Declaration<'_>) -> bool {
        match declaration {
            Declaration::VariableDeclaration(declaration) => declaration.declare,
            Declaration::FunctionDeclaration(function) => {
                function.declare || function.body.is_none()
            }
            Declaration::ClassDeclaration(class) => class.declare,
            Declaration::TSTypeAliasDeclaration(_) | Declaration::TSInterfaceDeclaration(_) => true,
            Declaration::TSEnumDeclaration(declaration) => declaration.declare,
            Declaration::TSModuleDeclaration(declaration) => {
                declaration.declare || declaration.kind != TSModuleDeclarationKind::Namespace
            }
            // `export import x = require(…)` has no JavaScript spelling either; the declaration's
            // own visit reports it rather than erasing the code silently.
            Declaration::TSImportEqualsDeclaration(_) => false,
        }
    }

    /// Elide a type-only `import`: the whole statement when every binding it brings in is a type,
    /// the type-only specifiers otherwise. TypeScript's emit drops them, and so must this: an
    /// `import type window from '@ohos:window'` left in a `.js` file is exactly what the reference's
    /// `es2abc` refuses (`SyntaxError: Unexpected token. [helper.js:1:13]`).
    fn elide_import(&mut self, import: &ImportDeclaration<'_>, statement: Span) {
        if import.import_kind == ImportOrExportKind::Type {
            self.erase_statement(statement);
            return;
        }
        let Some(specifiers) = &import.specifiers else {
            // `import 'side-effect'` keeps its statement.
            return;
        };
        let kept = specifiers
            .iter()
            .filter(|specifier| match specifier {
                oxc_ast::ast::ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                    specifier.import_kind != ImportOrExportKind::Type
                }
                _ => true,
            })
            .count();
        if kept == 0 {
            self.erase_statement(statement);
            return;
        }
        for specifier in specifiers {
            if let oxc_ast::ast::ImportDeclarationSpecifier::ImportSpecifier(specifier) = specifier
            {
                if specifier.import_kind == ImportOrExportKind::Type {
                    self.erase_list_item(specifier.span);
                }
            }
        }
    }

    /// An auto-accessor: its annotation goes like any field's, and the `accessor` keyword goes with
    /// the rest of the modifiers the emit has no JavaScript for.
    fn accessor_property(&mut self, property: &AccessorProperty<'_>) {
        if property.value.is_none() {
            self.erase_statement(property.span);
            return;
        }
        let after_decorators = decorators_end(&property.decorators, property.span.start as usize);
        self.drop_modifiers(after_decorators, property.key.span().start as usize);
        let mut from = property.key.span().end as usize;
        if property.computed {
            from = self.after_computed_key(from);
        }
        if let Some(annotation) = &property.type_annotation {
            self.erase_range(from, annotation.span.end as usize);
        }
    }

    /// A `this` parameter declares a type only: TypeScript's emit writes no parameter for it.
    fn erase_this_param(
        &mut self,
        params: &FormalParameters<'_>,
        this_param: &TSThisParameter<'_>,
    ) {
        let start = this_param.span.start as usize;
        let end = params
            .items
            .first()
            .map(|item| item.span.start as usize)
            .or_else(|| params.rest.as_ref().map(|rest| rest.span.start as usize))
            // `function f(this: T)`: up to the `)` that closes the list.
            .unwrap_or_else(|| (params.span.end as usize).saturating_sub(1));
        self.erase_range(start, end);
    }

    /// Delete one entry of a comma-separated list, taking one separator with it so the list keeps
    /// its shape.
    fn erase_list_item(&mut self, span: Span) {
        let start = span.start as usize;
        let end = span.end as usize;
        // A separator behind the entry takes the comma and the spaces after it, so the list keeps
        // one separator between the neighbours that stay.
        let mut probe = end;
        while matches!(self.text.as_bytes().get(probe), Some(b' ' | b'\t')) {
            probe += 1;
        }
        if self.text[probe..].starts_with(',') {
            let mut end = probe + 1;
            while matches!(self.text.as_bytes().get(end), Some(b' ' | b'\t')) {
                end += 1;
            }
            self.push(start, end, "");
            return;
        }
        // The last entry of the list: the separator in front of it is the one to take, and the
        // spaces behind the entry stay (they separate it from the `}` or `]`).
        let mut start = start;
        let mut probe = start;
        while probe > 0 && matches!(self.text.as_bytes()[probe - 1], b' ' | b'\t') {
            probe -= 1;
        }
        if probe > 0 && self.text.as_bytes()[probe - 1] == b',' {
            start = probe - 1;
        }
        self.push(start, end, "");
    }
}

#[cfg(test)]
impl<'a, 't> Visit<'a> for Eraser<'t> {
    fn visit_statement(&mut self, statement: &Statement<'a>) {
        match statement {
            Statement::ImportDeclaration(import) => {
                self.elide_import(import, statement.span());
            }
            Statement::ExportNamedDeclaration(export) => {
                if export.export_kind == ImportOrExportKind::Type {
                    self.erase_statement(statement.span());
                    return;
                }
                if let Some(declaration) = &export.declaration {
                    if Self::declaration_is_erasable(declaration) {
                        self.erase_statement(statement.span());
                        return;
                    }
                } else {
                    let kept = export
                        .specifiers
                        .iter()
                        .filter(|specifier| specifier.export_kind != ImportOrExportKind::Type)
                        .count();
                    if kept == 0 {
                        self.erase_statement(statement.span());
                        return;
                    }
                    for specifier in &export.specifiers {
                        if specifier.export_kind == ImportOrExportKind::Type {
                            self.erase_list_item(specifier.span);
                        }
                    }
                    return;
                }
                walk::walk_statement(self, statement);
            }
            Statement::ExportAllDeclaration(export) => {
                if export.export_kind == ImportOrExportKind::Type {
                    self.erase_statement(statement.span());
                }
            }
            Statement::ExportDefaultDeclaration(export) => {
                if matches!(
                    export.declaration,
                    ExportDefaultDeclarationKind::TSInterfaceDeclaration(_)
                ) {
                    self.erase_statement(statement.span());
                    return;
                }
                walk::walk_statement(self, statement);
            }
            _ => walk::walk_statement(self, statement),
        }
    }

    fn visit_variable_declaration(&mut self, declaration: &VariableDeclaration<'a>) {
        if declaration.declare {
            self.erase_declaration(declaration.span, &["declare"]);
            return;
        }
        walk::walk_variable_declaration(self, declaration);
    }

    fn visit_function(&mut self, function: &Function<'a>, flags: ScopeFlags) {
        if function.declare || function.body.is_none() {
            self.erase_declaration(function.span, &["declare"]);
            return;
        }
        if let Some(parameters) = &function.type_parameters {
            self.erase_span(parameters.span);
        }
        if let Some(annotation) = &function.return_type {
            self.erase_span(annotation.span);
        }
        if let Some(this_param) = &function.this_param {
            self.erase_this_param(&function.params, this_param);
        }
        walk::walk_function(self, function, flags);
    }

    fn visit_arrow_function_expression(
        &mut self,
        function: &oxc_ast::ast::ArrowFunctionExpression<'a>,
    ) {
        if let Some(parameters) = &function.type_parameters {
            self.erase_span(parameters.span);
        }
        if let Some(annotation) = &function.return_type {
            self.erase_span(annotation.span);
        }
        walk::walk_arrow_function_expression(self, function);
    }

    fn visit_class(&mut self, class: &Class<'a>) {
        if class.declare {
            self.erase_declaration(class.span, &["declare"]);
            return;
        }
        let after_decorators = decorators_end(&class.decorators, class.span.start as usize);
        self.drop_keywords_before(after_decorators, &["abstract", "declare"]);
        let id_start = class
            .id
            .as_ref()
            .map(|id| id.span.start as usize)
            .or_else(|| {
                class
                    .type_parameters
                    .as_ref()
                    .map(|parameters| parameters.span.start as usize)
            })
            .or_else(|| {
                class
                    .super_class
                    .as_ref()
                    .map(|super_class| super_class.span().start as usize)
            })
            .unwrap_or(class.body.span.start as usize);
        self.drop_modifiers(after_decorators, id_start);
        if let Some(parameters) = &class.type_parameters {
            self.erase_span(parameters.span);
        }
        if let Some(arguments) = &class.super_type_arguments {
            self.erase_span(arguments.span);
        }
        if let Some(first) = class.implements.first() {
            let previous_end = [
                class.id.as_ref().map(|id| id.span.end as usize),
                class
                    .super_class
                    .as_ref()
                    .map(|item| item.span().end as usize),
                class
                    .type_parameters
                    .as_ref()
                    .map(|parameters| parameters.span.end as usize),
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(after_decorators);
            let first_start = first.span.start as usize;
            let mut from = self.text[previous_end..first_start]
                .rfind("implements")
                .map(|offset| previous_end + offset)
                .unwrap_or(first_start);
            while from > previous_end && matches!(self.text.as_bytes()[from - 1], b' ' | b'\t') {
                from -= 1;
            }
            self.push(from, class.body.span.start as usize, " ");
        }
        self.classes.push(class.super_class.is_some());
        walk::walk_class(self, class);
        self.classes.pop();
    }

    fn visit_binding_pattern(&mut self, pattern: &BindingPattern<'a>) {
        if let Some(annotation) = &pattern.type_annotation {
            // From the colon: the parser folds the annotation into the binding's own span
            // (`oxc_parser-0.75.1/src/js/binding.rs`, `extend_binding_pattern_span_end`), so the
            // end of the name is the end of the annotation, not its start.
            let start = annotation.span.start as usize;
            self.erase_range(start, annotation.span.end as usize);
            // The optional (`x?: T`) and definite (`let x!: T`) markers are TypeScript too, and
            // they sit between the name and the colon.
            let mut probe = start;
            while probe > 0 && matches!(self.text.as_bytes()[probe - 1], b' ' | b'\t' | b'?' | b'!')
            {
                probe -= 1;
            }
            self.erase_range(probe, start);
        }
        walk::walk_binding_pattern(self, pattern);
    }

    fn visit_class_element(&mut self, element: &ClassElement<'a>) {
        match element {
            // `[keys: string]: string` declares a type, not a value.
            ClassElement::TSIndexSignature(signature) => self.erase_statement(signature.span),
            ClassElement::PropertyDefinition(property) => {
                if property.value.is_none()
                    || property.declare
                    || property.r#type == PropertyDefinitionType::TSAbstractPropertyDefinition
                {
                    self.erase_statement(property.span);
                    return;
                }
                let after_decorators =
                    decorators_end(&property.decorators, property.span.start as usize);
                self.drop_modifiers(after_decorators, property.key.span().start as usize);
                let mut from = property.key.span().end as usize;
                if property.computed {
                    from = self.after_computed_key(from);
                }
                if let Some(annotation) = &property.type_annotation {
                    self.erase_range(from, annotation.span.end as usize);
                }
                walk::walk_class_element(self, element);
            }
            ClassElement::AccessorProperty(property) => self.accessor_property(property),
            ClassElement::MethodDefinition(method) => {
                if method.r#type == MethodDefinitionType::TSAbstractMethodDefinition
                    || method.value.body.is_none()
                {
                    // An `abstract` method and an overload signature declare no code.
                    self.erase_statement(method.span);
                    return;
                }
                let after_decorators =
                    decorators_end(&method.decorators, method.span.start as usize);
                self.drop_modifiers(after_decorators, method.key.span().start as usize);
                let mut from = method.key.span().end as usize;
                if method.computed {
                    from = self.after_computed_key(from);
                }
                if method.optional {
                    let to = method
                        .value
                        .type_parameters
                        .as_ref()
                        .map(|parameters| parameters.span.start as usize)
                        .unwrap_or(method.value.params.span.start as usize);
                    self.erase_range(from, to);
                }
                if method.kind == MethodDefinitionKind::Constructor {
                    self.constructor_assignments(method);
                }
                walk::walk_class_element(self, element);
            }
            ClassElement::StaticBlock(_) => walk::walk_class_element(self, element),
        }
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        match expression {
            Expression::TSAsExpression(assertion) => {
                self.erase_range(
                    assertion.expression.span().end as usize,
                    assertion.span.end as usize,
                );
                walk::walk_expression(self, &assertion.expression);
            }
            Expression::TSSatisfiesExpression(assertion) => {
                self.erase_range(
                    assertion.expression.span().end as usize,
                    assertion.span.end as usize,
                );
                walk::walk_expression(self, &assertion.expression);
            }
            Expression::TSNonNullExpression(assertion) => {
                self.erase_range(
                    assertion.expression.span().end as usize,
                    assertion.span.end as usize,
                );
                walk::walk_expression(self, &assertion.expression);
            }
            Expression::TSTypeAssertion(assertion) => {
                self.erase_range(
                    assertion.span.start as usize,
                    assertion.expression.span().start as usize,
                );
                walk::walk_expression(self, &assertion.expression);
            }
            Expression::TSInstantiationExpression(instantiation) => {
                self.erase_range(
                    instantiation.expression.span().end as usize,
                    instantiation.span.end as usize,
                );
                walk::walk_expression(self, &instantiation.expression);
            }
            Expression::CallExpression(call) => {
                if let Some(arguments) = &call.type_arguments {
                    self.erase_span(arguments.span);
                }
                walk::walk_expression(self, expression);
            }
            Expression::NewExpression(construction) => {
                if let Some(arguments) = &construction.type_arguments {
                    self.erase_span(arguments.span);
                }
                walk::walk_expression(self, expression);
            }
            Expression::TaggedTemplateExpression(tagged) => {
                if let Some(arguments) = &tagged.type_arguments {
                    self.erase_span(arguments.span);
                }
                walk::walk_expression(self, expression);
            }
            _ => walk::walk_expression(self, expression),
        }
    }

    fn visit_ts_type_alias_declaration(
        &mut self,
        declaration: &oxc_ast::ast::TSTypeAliasDeclaration<'a>,
    ) {
        self.erase_declaration(declaration.span, &["declare"]);
    }

    fn visit_ts_interface_declaration(
        &mut self,
        declaration: &oxc_ast::ast::TSInterfaceDeclaration<'a>,
    ) {
        self.erase_declaration(declaration.span, &["declare"]);
    }

    fn visit_ts_enum_declaration(&mut self, declaration: &TSEnumDeclaration<'a>) {
        self.enumerate(declaration);
    }

    fn visit_ts_module_declaration(&mut self, declaration: &TSModuleDeclaration<'a>) {
        if declaration.declare || declaration.kind != TSModuleDeclarationKind::Namespace {
            self.erase_declaration(declaration.span, &["declare"]);
        } else {
            self.unsupported(
                declaration.span.start as usize,
                "a `namespace` declaration (its members would have to be downlevelled)",
            );
        }
    }

    fn visit_ts_import_equals_declaration(
        &mut self,
        declaration: &oxc_ast::ast::TSImportEqualsDeclaration<'a>,
    ) {
        self.unsupported(
            declaration.span.start as usize,
            "an `import … = require(…)` declaration",
        );
    }

    fn visit_ts_export_assignment(&mut self, assignment: &oxc_ast::ast::TSExportAssignment<'a>) {
        self.unsupported(assignment.span.start as usize, "an `export =` declaration");
    }

    fn visit_ts_namespace_export_declaration(
        &mut self,
        declaration: &TSNamespaceExportDeclaration<'a>,
    ) {
        self.erase_declaration(declaration.span, &["declare"]);
    }
}

/// The offset after a node's decorators: a decorator's argument list can hold any expression,
/// including the words [`TS_MODIFIERS`] names, so the modifier scan starts behind the last one.
#[cfg(test)]
fn decorators_end(decorators: &[Decorator<'_>], fallback: usize) -> usize {
    decorators
        .last()
        .map(|decorator| decorator.span.end as usize)
        .unwrap_or(fallback)
}

/// The identifier a binding pattern binds, when it binds a single name.
#[cfg(test)]
fn binding_name(pattern: &BindingPattern<'_>) -> Option<String> {
    match &pattern.kind {
        oxc_ast::ast::BindingPatternKind::BindingIdentifier(identifier) => {
            Some(identifier.name.to_string())
        }
        // `private count: number = 3` is an assignment pattern around the name.
        oxc_ast::ast::BindingPatternKind::AssignmentPattern(assignment) => {
            match &assignment.left.kind {
                oxc_ast::ast::BindingPatternKind::BindingIdentifier(identifier) => {
                    Some(identifier.name.to_string())
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether a statement is a bare `super(...)` call, the first thing a derived constructor writes.
#[cfg(test)]
fn is_super_call(statement: &Statement<'_>) -> bool {
    let Statement::ExpressionStatement(statement) = statement else {
        return false;
    };
    let Expression::CallExpression(call) = &statement.expression else {
        return false;
    };
    matches!(call.callee, Expression::Super(_))
}

/// Whether an initializer writes a string, which is an enum member without a reverse mapping:
/// TypeScript's emit writes `E["A"] = "a";` for it and the numeric pair otherwise.
#[cfg(test)]
fn is_string_shaped(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::StringLiteral(_) => true,
        Expression::TemplateLiteral(template) => template.expressions.is_empty(),
        _ => false,
    }
}

/// The number a literal initializer writes, for the implicit value of the member after it.
#[cfg(test)]
fn numeric_value(expression: &Expression<'_>) -> Option<f64> {
    match expression {
        Expression::NumericLiteral(literal) => Some(literal.value),
        Expression::UnaryExpression(unary) => match (unary.operator, &unary.argument) {
            (
                oxc_syntax::operator::UnaryOperator::UnaryNegation,
                Expression::NumericLiteral(literal),
            ) => Some(-literal.value),
            _ => None,
        },
        _ => None,
    }
}

/// How the emit writes a member value that TypeScript computed for it.
#[cfg(test)]
fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// The property key an enum member is written under, quoted the way the emit writes it.
#[cfg(test)]
fn key_literal(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 2);
    out.push('"');
    for ch in key.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Apply the edits, dropping the ones an earlier edit already covers: a statement erased whole
/// covers every annotation inside it.
#[cfg(test)]
fn apply_edits(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by(|left, right| {
        left.start
            .cmp(&right.start)
            .then_with(|| right.end.cmp(&left.end))
    });
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for edit in edits {
        if edit.start < cursor {
            continue;
        }
        out.push_str(&text[cursor..edit.start]);
        out.push_str(&edit.replacement);
        cursor = edit.end;
    }
    out.push_str(&text[cursor..]);
    out
}

#[cfg(test)]
mod tests {
    use super::emit_js;

    fn emit(source: &str) -> String {
        emit_js(source).expect("emit")
    }

    /// The record-name probe: the reference's own `program.emit` over this text is the single line
    /// `export const v = 7 /* E.A */;` (measured with the SDK's `typescript.js`, target ES2021).
    /// The `const enum` is already gone by the time this pass runs, so what is left to erase is the
    /// type-only import and the type alias.
    #[test]
    fn a_type_only_import_and_a_type_alias_are_elided() {
        let source = "import type window from '@ohos:window';\nexport type W = window.Window;\nexport const v: number = 7;\n";
        assert_eq!(emit(source), "export const v = 7;\n");
    }

    /// A binding a file only names in a type position carries no value, and a mixed import keeps
    /// the bindings that do.
    #[test]
    fn a_mixed_import_keeps_its_value_bindings() {
        let source = "import { type A, b, type C } from './x';\nexport const y: A = b;\n";
        assert_eq!(
            emit(source),
            "import { b } from './x';\nexport const y = b;\n"
        );
    }

    /// A non-`const` enum becomes the object TypeScript's emit builds. An exported enum keeps the
    /// `export` the source wrote, so its declaration reads `export var E;`.
    #[test]
    fn a_non_const_enum_becomes_an_object() {
        let source =
            "enum E {\n    A = 7,\n    B = 'g',\n}\nexport enum F {\n    A = 1,\n    B = 2,\n}\n";
        let expected = concat!(
            "var E;\n(function (E) {\n    E[E[\"A\"] = 7] = \"A\";\n    E[\"B\"] = 'g';\n})(E || (E = {}));\n",
            "export var F;\n(function (F) {\n    F[F[\"A\"] = 1] = \"A\";\n    F[F[\"B\"] = 2] = \"B\";\n})(F || (F = {}));\n",
        );
        assert_eq!(emit(source), expected);
    }

    /// The assertions, the non-null marker and a call's type arguments all go; the expression they
    /// were written around stays.
    #[test]
    fn an_assertion_keeps_its_expression() {
        let source = "let h = (x as any) as number;\nlet i = <number>h;\nlet j = fn!;\nlet k = obj satisfies I;\nlet c = call<number>(1);\nlet m = new Map<string, number>([]);\n";
        assert_eq!(
            emit(source),
            "let h = (x);\nlet i = h;\nlet j = fn;\nlet k = obj;\nlet c = call(1);\nlet m = new Map([]);\n"
        );
    }

    /// A class loses its type parameters, its `implements` clause, its member modifiers and the
    /// field declarations that initialise nothing — the reference's emit writes no statement for
    /// them — while a field that does initialise something keeps it.
    #[test]
    fn a_class_loses_its_type_only_parts() {
        let source = "abstract class A<T> extends B<T> implements I, J {\n    private readonly x: number = 1;\n    y?: string;\n    static s: number;\n    abstract foo(): void;\n    bar<U>(item: U): U {\n        return item;\n    }\n}\n";
        let expected =
            "class A extends B {\n    x = 1;\n    bar(item) {\n        return item;\n    }\n}\n";
        assert_eq!(emit(source), expected);
    }

    /// A parameter property's modifier implied an assignment, and the reference's emit writes it —
    /// after `super(...)` in a derived class, at the top of the constructor otherwise.
    #[test]
    fn a_parameter_property_assigns_in_the_constructor() {
        let source = "class Base {\n    constructor(public readonly name: string, private count: number = 3) {\n        console.log(name);\n    }\n}\n";
        let expected = "class Base {\n    constructor(name, count = 3) {\n        this.name = name;\n        this.count = count;\n        console.log(name);\n    }\n}\n";
        assert_eq!(emit(source), expected);
        let derived = "class Sub extends Base {\n    constructor(private extra: string) {\n        super(extra);\n        log();\n    }\n}\n";
        let expected = "class Sub extends Base {\n    constructor(extra) {\n        super(extra);\n        this.extra = extra;\n        log();\n    }\n}\n";
        assert_eq!(emit(derived), expected);
    }

    /// An overload signature declares no code: only the implementation is left.
    #[test]
    fn an_overload_signature_is_erased() {
        let source = "function over(a: string): void;\nfunction over(a: any): void {}\n";
        assert_eq!(emit(source), "function over(a) {}\n");
    }

    /// A declared binding is a type-level statement, and `declare` on a function or a class is the
    /// same.
    #[test]
    fn a_declared_binding_is_erased() {
        let source = "declare const D: number;\ndeclare function df(a: string): void;\ndeclare class DC {\n    x: number;\n}\nexport declare const E: number;\nlet kept = 1;\n";
        assert_eq!(emit(source), "let kept = 1;\n");
    }

    /// A decorated export keeps its decorator in front of the declaration, the shape the lowering
    /// prints (`ets_output::decorators_before_export`): the emit parses it as written.
    #[test]
    fn a_decorated_export_still_parses() {
        let source = "@Observed\nexport class Items {\n    x: number = 1;\n}\n";
        assert_eq!(
            emit(source),
            "@Observed\nexport class Items {\n    x = 1;\n}\n"
        );
    }

    /// A shape with no JavaScript spelling is reported, not written out as syntax `es2abc` would
    /// refuse: the message names the construct and the line in the staged text.
    #[test]
    fn a_namespace_is_reported() {
        let error = emit_js("namespace N {\n    export const a = 1;\n}\n").expect_err("refused");
        assert!(error.contains("namespace"), "{error}");
        assert!(error.contains("line 1"), "{error}");
    }
}
