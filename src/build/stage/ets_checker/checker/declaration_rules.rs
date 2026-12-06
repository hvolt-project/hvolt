//! The declaration and statement rules.
//!
//! Declarators, parameters, methods, functions, `return`/`throw`/`for-in` and enums —
//! the rules that read what a name is declared to be. `checker/dispatch.rs` forwards
//! `visit_*` to them.
//!
//! Split out of `ets_checker.rs`; the rules themselves are unchanged.

use super::super::*;

impl Checker<'_> {
    /// `throw "boom"` — only an `Error` may be thrown (`arkts-limited-throw`, 10605087 at the
    /// `throw` — 2:3 of `fixtures/arkts-throw-as-const`).
    pub(in crate::build::stage::ets_checker) fn r_visit_throw_statement<'a>(
        &mut self,
        it: &oxc_ast::ast::ThrowStatement<'a>,
    ) {
        if self.lints {
            let arbitrary = matches!(
                &it.argument,
                Expression::StringLiteral(_)
                    | Expression::NumericLiteral(_)
                    | Expression::BooleanLiteral(_)
                    | Expression::TemplateLiteral(_)
            );
            if arbitrary {
                self.push(
                    "ERROR",
                    "10605087",
                    it.span.start as usize,
                    "\"throw\" statements cannot accept values of arbitrary types (arkts-limited-throw)"
                        .to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_throw_statement(self, it);
    }

    /// `for (const key in obj)` — at the `in` keyword (measured 2:18 of
    /// `fixtures/arkts-for-in`).
    pub(in crate::build::stage::ets_checker) fn r_visit_for_in_statement<'a>(
        &mut self,
        it: &oxc_ast::ast::ForInStatement<'a>,
    ) {
        if self.lints {
            let from = it.left.span().end as usize;
            let to = it.right.span().start as usize;
            let window = self.source.get(from..to).unwrap_or("");
            let at = window.find("in").map(|found| from + found).unwrap_or(from);
            self.push(
                "ERROR",
                "10605080",
                at,
                "\"for .. in\" is not supported (arkts-no-for-in)".to_string(),
            );
        }
        oxc_ast_visit::walk::walk_for_in_statement(self, it);
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_formal_parameter<'a>(
        &mut self,
        it: &FormalParameter<'a>,
    ) {
        self.remember_class_type(&it.pattern);
        if self.lints {
            if let Some(offset) = destructuring_parameter(it) {
                self.push(
                    "ERROR",
                    "10605091",
                    offset,
                    "Destructuring parameter declarations are not supported (arkts-no-destruct-params)"
                        .to_string(),
                );
            }
        }
        if self.lints
            && self.arrow_depth == 0
            && it.pattern.type_annotation.is_none()
            && matches!(
                it.pattern.kind,
                oxc_ast::ast::BindingPatternKind::BindingIdentifier(_)
            )
        {
            self.push(
                "ERROR",
                "10605008",
                it.pattern.span().start as usize,
                "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                    .to_string(),
            );
        }
        if self.lints
            && (it.accessibility.is_some()
                || it.readonly
                || it.r#override
                || !it.decorators.is_empty())
        {
            self.push(
                "ERROR",
                "10605025",
                it.span.start as usize,
                "Declaring fields in \"constructor\" is not supported (arkts-no-ctor-prop-decls)"
                    .to_string(),
            );
        }
        oxc_ast_visit::walk::walk_formal_parameter(self, it);
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_ts_enum_declaration<'a>(
        &mut self,
        it: &TSEnumDeclaration<'a>,
    ) {
        if self.lints {
            // An enum that takes a name the SDK already declares: the merge is refused, and each
            // of its members is a duplicate identifier (measured 1:1 and 2:3/3:3 of
            // `fixtures/arkts-enum-merging` with `enum Color { Red, Green }`).
            let name = it.id.name.to_string();
            if sdk_declares(&name) == Some(true) {
                self.push(
                    "ERROR",
                    "10605113",
                    it.span.start as usize,
                    "\"enum\" declaration merging is not supported (arkts-no-enum-merging)"
                        .to_string(),
                );
                for member in &it.body.members {
                    let member_name = match &member.id {
                        oxc_ast::ast::TSEnumMemberName::Identifier(identifier) => {
                            identifier.name.to_string()
                        }
                        oxc_ast::ast::TSEnumMemberName::String(name) => name.value.to_string(),
                        _ => continue,
                    };
                    self.push(
                        "ERROR",
                        "10505001",
                        member.id.span().start as usize,
                        format!("Duplicate identifier '{member_name}'."),
                    );
                }
            }
            let kind_of = |member: &oxc_ast::ast::TSEnumMember<'a>| -> u8 {
                match member.initializer.as_ref() {
                    Some(Expression::NumericLiteral(_)) => 1,
                    Some(Expression::StringLiteral(_)) => 2,
                    _ => 0,
                }
            };
            let first = it.body.members.first().map(kind_of).unwrap_or(0);
            // The rule is reported at the member that breaks the kind, not at the first one
            // (`fixtures/arkts-classes-and-enums`: `A = 1` is fine, `B = "b"` is 3:3).
            let offender = it.body.members.iter().find(|member| {
                let kind = kind_of(member);
                kind != 0 && first != 0 && kind != first
            });
            if let Some(member) = offender.filter(|_| first != 0) {
                {
                    // The parser's span for an enum member does not land on the member's name
                    // (measured: it pointed into the `enum` keyword), so the name is found in the
                    // source from the body's start instead.
                    let name = match &member.id {
                        oxc_ast::ast::TSEnumMemberName::Identifier(id) => id.name.to_string(),
                        oxc_ast::ast::TSEnumMemberName::String(literal) => {
                            literal.value.to_string()
                        }
                        _ => String::new(),
                    };
                    let from = it.body.span.start as usize;
                    let offset = self
                        .source
                        .get(from..)
                        .and_then(|rest| rest.find(&name))
                        .map(|found| from + found)
                        .unwrap_or(from);
                    self.push(
                        "ERROR",
                        "10605111",
                        offset,
                        "Enumeration members can be initialized only with compile time expressions of the same type (arkts-no-enum-mixed-types)"
                            .to_string(),
                    );
                }
            }
        }
        oxc_ast_visit::walk::walk_ts_enum_declaration(self, it);
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_variable_declarator<'a>(
        &mut self,
        it: &VariableDeclarator<'a>,
    ) {
        // A type *literal* annotation declares no class or interface, so the initialiser still has
        // no contextual type: the reference reports both the type literal (10605040) and this
        // (measured at 17:16 and 17:32 of `fixtures/arkts-type-shapes`).
        self.remember_class_type(&it.id);
        if let (oxc_ast::ast::BindingPatternKind::BindingIdentifier(name), Some(initialiser)) =
            (&it.id.kind, &it.init)
        {
            // `const x: any = 1` — at the annotation (2:12), and `const y = 2 as any` at both the
            // declarator's name and the assertion's type (3:9 and 3:18 of
            // `fixtures/arkts-any-unknown`).
            if let Some(annotation) = &it.id.type_annotation {
                let is_any = matches!(
                    annotation.type_annotation,
                    TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                );
                if is_any {
                    self.push(
                        "ERROR",
                        "10605008",
                        annotation.type_annotation.span().start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
            if let Some(Expression::TSAsExpression(assertion)) = &it.init {
                let is_any = matches!(
                    assertion.type_annotation,
                    TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                );
                if is_any {
                    self.push(
                        "ERROR",
                        "10605008",
                        name.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                    self.push(
                        "ERROR",
                        "10605008",
                        assertion.type_annotation.span().start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
            // `const t: Tone = "s"` where `Tone` is an enum: the literal is spelled as written,
            // quotes included (`Type '"s"' is not assignable to type 'Tone'.`, 7:9 of
            // `fixtures/type-enum`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSTypeReference(reference) = &annotation.type_annotation {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                        &reference.type_name
                    {
                        let spelled = type_name.name.to_string();
                        if self.enums.contains(&spelled) {
                            if let Expression::StringLiteral(literal) = initialiser {
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    name.span.start as usize,
                                    trace_rule(
                                        "L8392",
                                        format!(
                                            "Type '\"{}\"' is not assignable to type '{}'.",
                                            literal.value, spelled
                                        ),
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            // `const h: Holder = { count: "s" }` — at the property name (measured 10:23 of
            // `fixtures/type-object-shape`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSTypeReference(reference) = &annotation.type_annotation {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(type_name) =
                        &reference.type_name
                    {
                        let spelled = type_name.name.to_string();
                        if let Some(expected) = self.member_types.get(&spelled).cloned() {
                            if let Expression::ObjectExpression(literal) = initialiser {
                                // A member the literal leaves out is reported at the declarator's
                                // name (measured 6:9 of `fixtures/type-missing-member`); the struct
                                // field of `fixtures/type-field-shape` anchors at its own name.
                                self.judge_literal(
                                    &spelled,
                                    &expected,
                                    literal,
                                    name.span.start as usize,
                                );
                            }
                        }
                    }
                }
            }
            // `const n: number = "s"` — at the declarator's name (measured 2:9 of
            // `fixtures/type-declaration`); `const s: string = 1` at 10:9 of
            // `fixtures/type-call-argument`.
            // `let u: number | string = 1` — remember the union so a later assignment can be
            // judged against it (`fixtures/type-union`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSUnionType(union) = &annotation.type_annotation {
                    let members: Vec<String> = union
                        .types
                        .iter()
                        .filter_map(|member| match member {
                            TSType::TSNumberKeyword(_) => Some("number".to_string()),
                            TSType::TSStringKeyword(_) => Some("string".to_string()),
                            TSType::TSBooleanKeyword(_) => Some("boolean".to_string()),
                            _ => None,
                        })
                        .collect();
                    if !members.is_empty() {
                        self.union_types.insert(name.name.to_string(), members);
                    }
                }
            }
            if let Some(annotation) = &it.id.type_annotation {
                let mismatch = match (&annotation.type_annotation, initialiser) {
                    (TSType::TSNumberKeyword(_), Expression::StringLiteral(_)) => {
                        Some(("string", "number"))
                    }
                    (TSType::TSStringKeyword(_), Expression::NumericLiteral(_)) => {
                        Some(("number", "string"))
                    }
                    _ => None,
                };
                if let Some((found, expected)) = mismatch {
                    self.push(
                        "ERROR",
                        "10505001",
                        name.span.start as usize,
                        trace_rule(
                            "L8463",
                            format!("Type '{found}' is not assignable to type '{expected}'."),
                        ),
                    );
                }
            }
            // Only an *unannotated* declaration infers its type from the initialiser: `let u:
            // number | string = 1` is a union, not a number (`fixtures/type-union` caught this —
            // the union local drew a spurious `string is not assignable to number`).
            if it.id.type_annotation.is_none()
                && matches!(initialiser, Expression::NumericLiteral(_))
            {
                self.inferred_numbers.insert(name.name.to_string());
            }
            // `const arr: number[] = ["a"]` — the literal is refused at the `[` (measured 8:26 of
            // `fixtures/type-assign`).
            if let Some(annotation) = &it.id.type_annotation {
                if let TSType::TSArrayType(array) = &annotation.type_annotation {
                    if matches!(array.element_type, TSType::TSNumberKeyword(_)) {
                        if let Expression::ArrayExpression(literal) = initialiser {
                            let offending = literal.elements.iter().any(|element| {
                                matches!(
                                    element,
                                    oxc_ast::ast::ArrayExpressionElement::StringLiteral(_)
                                )
                            });
                            if offending {
                                // The reference anchors the offending element, not the bracket:
                                // `["a"]` is refused at the `"a"` (8:26).
                                let anchor = literal
                                    .elements
                                    .iter()
                                    .find_map(|element| match element {
                                        oxc_ast::ast::ArrayExpressionElement::StringLiteral(
                                            string,
                                        ) => Some(string.span.start as usize),
                                        _ => None,
                                    })
                                    .unwrap_or(literal.span.start as usize);
                                self.push(
                                    "ERROR",
                                    "10505001",
                                    anchor,
                                    "Type 'string' is not assignable to type 'number'.".to_string(),
                                );
                            }
                        }
                    }
                }
            }
        }
        // `arkts-no-destruct-decls` (10605074): a destructured declaration, at the pattern
        // (measured 12:9 and 17:9 of `fixtures/arkts-destructuring`).
        if self.lints
            && matches!(
                it.id.kind,
                oxc_ast::ast::BindingPatternKind::ObjectPattern(_)
                    | oxc_ast::ast::BindingPatternKind::ArrayPattern(_)
            )
        {
            self.push(
                "ERROR",
                "10605074",
                it.id.span().start as usize,
                "Destructuring variable declarations are not supported (arkts-no-destruct-decls)"
                    .to_string(),
            );
        }
        if let (
            oxc_ast::ast::BindingPatternKind::BindingIdentifier(name),
            Some(oxc_ast::ast::TSType::TSStringKeyword(_)),
        ) = (
            &it.id.kind,
            it.id.type_annotation.as_ref().map(|a| &a.type_annotation),
        ) {
            self.primitives.insert(name.name.to_string(), "string");
        }
        if let (
            oxc_ast::ast::BindingPatternKind::BindingIdentifier(name),
            Some(oxc_ast::ast::TSType::TSNumberKeyword(_)),
        ) = (
            &it.id.kind,
            it.id.type_annotation.as_ref().map(|a| &a.type_annotation),
        ) {
            self.primitives.insert(name.name.to_string(), "number");
        }
        // The table is keyed by name alone, so a later declaration with a non-primitive type has to
        // clear an earlier one: `const uploaded: string` then
        // `const uploaded: XmaxUploadedFile = …` made the second one's members judged against
        // `string` (`uploaded.url` reported as missing on `string`).
        if let (oxc_ast::ast::BindingPatternKind::BindingIdentifier(name), Some(annotation)) = (
            &it.id.kind,
            it.id.type_annotation.as_ref().map(|a| &a.type_annotation),
        ) {
            let primitive = matches!(
                annotation,
                oxc_ast::ast::TSType::TSStringKeyword(_) | oxc_ast::ast::TSType::TSNumberKeyword(_)
            );
            if !primitive {
                self.primitives.remove(name.name.as_str());
            }
        }
        // `arkts-no-any-unknown` also covers a declaration that has to take its type from something
        // that is `any`: a call of a member the primitive does not have has no type, so the local
        // that receives it is `any` (measured 3:9 of `fixtures/type-any-cascade`, next to the
        // member error at 3:20).
        if self.lints {
            let untyped = it.id.type_annotation.is_none();
            let missing_member_call = matches!(&it.init, Some(Expression::CallExpression(call))
                if matches!(&call.callee, Expression::StaticMemberExpression(member)
                    if matches!(&member.object, Expression::Identifier(object)
                        if self
                            .primitives
                            .get(object.name.as_str())
                            .is_some_and(|kind| primitive_has_member(kind, member.property.name.as_str()) == Some(false)))));
            if untyped && missing_member_call {
                if let oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) = &it.id.kind {
                    self.push(
                        "ERROR",
                        "10605008",
                        name.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
        }
        let typed = matches!(
            it.id.type_annotation.as_ref().map(|annotation| &annotation.type_annotation),
            Some(annotation) if !matches!(annotation, TSType::TSTypeLiteral(_))
        );
        if self.lints && !typed {
            if let Some(Expression::ObjectExpression(object)) = &it.init {
                self.push(
                    "ERROR",
                    "10605038",
                    object.span.start as usize,
                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)".to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_variable_declarator(self, it);
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_return_statement<'a>(
        &mut self,
        it: &ReturnStatement<'a>,
    ) {
        if self.lints {
            // `return "s"` in a function declared to return `number`: at the `return`
            // (measured 8:3 of `fixtures/type-return`).
            if let Some(expected) = self.return_spelling.clone() {
                if let Some(argument) = &it.argument {
                    let found = match argument {
                        Expression::StringLiteral(_) => "string",
                        Expression::NumericLiteral(_) => "number",
                        Expression::BooleanLiteral(_) => "boolean",
                        _ => "",
                    };
                    if !found.is_empty() && found != expected {
                        self.push(
                            "ERROR",
                            "10505001",
                            it.span.start as usize,
                            trace_rule(
                                "L8606",
                                format!("Type '{found}' is not assignable to type '{expected}'."),
                            ),
                        );
                    }
                }
            }
            // A class returned as a value: `arkts-no-classes-as-obj`, a warning. Only this
            // position is measured (`fixtures/arkts-classes-and-enums`, 13:10); a class named in
            // a type position (`new () => Holder`) draws nothing.
            if let Some(Expression::Identifier(id)) = &it.argument {
                if self.class_names.contains(id.name.as_str()) {
                    self.push(
                        "WARN",
                        "-",
                        id.span.start as usize,
                        "Classes cannot be used as objects (arkts-no-classes-as-obj)".to_string(),
                    );
                }
            }
            // A returned literal whose function declares a return type of this file has a
            // contextual type, so it is a typed literal like any other
            // (`fixtures/type-declaration`, where the interface answers for it).
            if let Some(Expression::ObjectExpression(object)) = &it.argument {
                if self.return_type.is_some() {
                    oxc_ast_visit::walk::walk_return_statement(self, it);
                    return;
                }
                self.push(
                    "ERROR",
                    "10605038",
                    object.span.start as usize,
                    "Object literal must correspond to some explicitly declared class or interface (arkts-no-untyped-obj-literals)".to_string(),
                );
            }
        }
        oxc_ast_visit::walk::walk_return_statement(self, it);
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_method_definition<'a>(
        &mut self,
        it: &MethodDefinition<'a>,
    ) {
        if self.lints {
            // 静态方法里的 `this` 与独立函数里的同义：参考侧报
            // `Using "this" inside stand-alone functions is not supported
            // (arkts-no-standalone-this)`，锚在 `this`
            // （`fixtures/arkts-standalone-this-in-static` 的 5:12）。
            if it.r#static {
                {
                    let function = &it.value;
                    for span in this_spans(function) {
                        let line = self.position(span).0;
                        self.standalone_this_lines.insert(line);
                        self.push(
                            "ERROR",
                            "10605093",
                            span,
                            "Using \"this\" inside stand-alone functions is not supported (arkts-no-standalone-this)".to_string(),
                        );
                    }
                }
            }
            // `@Watch("onCount")` 装饰在方法上：`'@Watch("onCount")' can not decorate the method.`
            // （10905112，锚点在装饰器起始，`fixtures/ui-watch-method` 的 11:3）。
            for decorator in &it.decorators {
                let Expression::CallExpression(call) = &decorator.expression else {
                    continue;
                };
                let Expression::Identifier(callee) = &call.callee else {
                    continue;
                };
                if callee.name.as_str() != "Watch" {
                    continue;
                }
                let text = &self.source[decorator.span.start as usize..decorator.span.end as usize];
                let name = text
                    .split('(')
                    .nth(1)
                    .map(|rest| rest.trim_end_matches(')').trim())
                    .unwrap_or("");
                self.push(
                    "ERROR",
                    "10905112",
                    decorator.span.start as usize,
                    format!("'@Watch({name})' can not decorate the method."),
                );
            }
        }
        self.method_depth += 1;
        // A method's declared return type answers for a literal it returns, the same way a
        // function's does (`fixtures/type-field-assign`: 6:5).
        let previous_spelling = self.return_spelling.clone();
        if let Some(annotation) = &it.value.return_type {
            self.return_spelling = match &annotation.type_annotation {
                TSType::TSNumberKeyword(_) => Some("number".to_string()),
                TSType::TSStringKeyword(_) => Some("string".to_string()),
                TSType::TSBooleanKeyword(_) => Some("boolean".to_string()),
                _ => None,
            };
        }
        oxc_ast_visit::walk::walk_method_definition(self, it);
        self.return_spelling = previous_spelling;
        self.method_depth -= 1;
    }

    /// Two rules about functions, both anchored on the function itself:
    ///
    /// · `arkts-no-standalone-this` (10605093) — `this` in a function that is not a method, at the
    ///   `this` (15:10 in the fixture);
    /// · `arkts-no-implicit-return-types` (10605090) — a function with no return type that
    ///   returns `this` or a call to another unannotated function, at the function name (14:10).
    pub(in crate::build::stage::ets_checker) fn r_visit_function<'a>(
        &mut self,
        it: &Function<'a>,
        flags: oxc_syntax::scope::ScopeFlags,
    ) {
        // The declared return type decides what an object literal returned here must look like.
        let previous_return = self.return_type.clone();
        let previous_spelling = self.return_spelling.clone();
        self.return_spelling = None;
        if let Some(annotation) = &it.return_type {
            match &annotation.type_annotation {
                TSType::TSNumberKeyword(_) => self.return_spelling = Some("number".to_string()),
                TSType::TSStringKeyword(_) => self.return_spelling = Some("string".to_string()),
                TSType::TSBooleanKeyword(_) => self.return_spelling = Some("boolean".to_string()),
                TSType::TSTypeReference(reference) => {
                    if let oxc_ast::ast::TSTypeName::IdentifierReference(name) =
                        &reference.type_name
                    {
                        let spelling = name.name.to_string();
                        // 返回类型不必是本文件声明的类型：`static isClickEffect(): ClickEffect`
                        // 的 `ClickEffect` 来自 SDK，标注同样给了上下文类型，参考侧不报无类型
                        // 字面量（`fixtures/configuration-page` 的 138:12）。
                        self.return_type = Some(spelling);
                    }
                }
                _ => {}
            }
            // A qualified name (`audio.AudioRendererOptions`) and a union
            // (`PresetMatch | undefined`) declare a return type just as a bare identifier does,
            // and a returned object literal takes its context from it. Leaving these unset made
            // every `return { … }` in such a function an untyped literal.
            if self.return_type.is_none() {
                let span = annotation.type_annotation.span();
                self.return_type = self
                    .source
                    .get(span.start as usize..span.end as usize)
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty());
            }
        }
        // `arkts-no-nested-funcs` (10605092). `handleFunctionDeclaration` (`typescript.js:163688`)
        // decides it by the parent's kind alone: a declaration whose parent is neither the file
        // nor a namespace block is a local one. Judged here, on the node, rather than by scanning
        // lines for `function` at an indent — indentation is not nesting, and a `function` inside
        // a template literal is text, not a `FunctionDeclaration`
        // (`migrate-align/WebReader-flat/entry/pages/Index.ets` 28:5 is HTML in `ERROR_PAGE_HTML`).
        // Not gated on `self.lints`: ArkTS 1.1 judges `.ts` too, and this rule did before.
        if matches!(
            it.r#type,
            oxc_ast::ast::FunctionType::FunctionDeclaration
                | oxc_ast::ast::FunctionType::TSDeclareFunction
        ) && !self.module_functions.contains(&(it.span.start as usize))
        {
            // `getLocalFunctionHighlightRange` (`typescript.js:160148`) is
            // `getKeywordHighlightRange(node, "function")`: the anchor is the keyword, not the
            // declaration's first byte (a decorator or `export` may precede it).
            let at =
                function_keyword_offset(self.source, it.span.start as usize, it.span.end as usize);
            self.push(
                "ERROR",
                "10605092",
                at,
                "Nested functions are not supported (arkts-no-nested-funcs)".to_string(),
            );
        }
        if self.lints {
            if self.method_depth == 0 {
                for span in this_spans(it) {
                    self.push(
                        "ERROR",
                        "10605093",
                        span,
                        "Using \"this\" inside stand-alone functions is not supported (arkts-no-standalone-this)".to_string(),
                    );
                }
            }
            if it.return_type.is_none() {
                if let (Some(id), Some(body)) = (&it.id, &it.body) {
                    let any_params: std::collections::HashSet<String> = it
                        .params
                        .items
                        .iter()
                        .filter(|parameter| parameter.pattern.type_annotation.is_none())
                        .filter_map(|parameter| match &parameter.pattern.kind {
                            oxc_ast::ast::BindingPatternKind::BindingIdentifier(name) => {
                                Some(name.name.to_string())
                            }
                            _ => None,
                        })
                        .collect();
                    if returns_limited_type(
                        body,
                        &self.unannotated_fns,
                        &any_params,
                        &self.array_elements,
                        &self.any_locals,
                    ) {
                        self.push(
                            "ERROR",
                            "10605090",
                            id.span.start as usize,
                            "Function return type inference is limited (arkts-no-implicit-return-types)"
                                .to_string(),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_function(self, it, flags);
        self.return_type = previous_return;
        self.return_spelling = previous_spelling;
    }

    pub(in crate::build::stage::ets_checker) fn r_visit_catch_clause<'a>(
        &mut self,
        it: &CatchClause<'a>,
    ) {
        if self.lints {
            if let Some(parameter) = &it.param {
                if let Some(annotation) = &parameter.pattern.type_annotation {
                    // The reference anchors the rule at the parameter itself (`e`), one column
                    // before the `:` the annotation span starts at.
                    self.push(
                        "ERROR",
                        "10605079",
                        parameter.pattern.span().start as usize,
                        "Type annotation in catch clause is not supported (arkts-no-types-in-catch)"
                            .to_string(),
                    );
                    // The type system rejects the annotation too, unless it names `any` or
                    // `unknown`; the reference prints both diagnostics.
                    let allowed = matches!(
                        annotation.type_annotation,
                        TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_)
                    );
                    if !allowed {
                        self.push(
                            "ERROR",
                            "10505001",
                            annotation.type_annotation.span().start as usize,
                            "Catch clause variable type annotation must be 'any' or 'unknown' if specified."
                                .to_string(),
                        );
                    }
                }
            }
        }
        oxc_ast_visit::walk::walk_catch_clause(self, it);
    }

    /// `arkts-no-var`: a `var` declaration, which ArkTS rejects in favour of `let`.
    /// Measured on `fixtures/var-declaration` (11:1, the keyword).
    pub(in crate::build::stage::ets_checker) fn r_visit_variable_declaration<'a>(
        &mut self,
        it: &VariableDeclaration<'a>,
    ) {
        if self.lints && it.kind == VariableDeclarationKind::Var {
            self.push(
                "ERROR",
                "10605005",
                it.span.start as usize,
                "Use \"let\" instead of \"var\" (arkts-no-var)".to_string(),
            );
        }
        // `const x: string = compute()`（`compute(): number`）：
        // `Type 'number' is not assignable to type 'string'.`，锚在绑定名
        // （`fixtures/type-return-mismatch` 的 6:7）。
        if self.lints {
            for declarator in &it.declarations {
                let Some(init) = &declarator.init else {
                    continue;
                };
                let Expression::CallExpression(call) = init else {
                    continue;
                };
                let Expression::Identifier(callee) = &call.callee else {
                    continue;
                };
                let Some(returned) = self.fn_returns.get(callee.name.as_str()).cloned() else {
                    continue;
                };
                let Some(annotation) = &declarator.id.type_annotation else {
                    continue;
                };
                let Some(declared) = primitive_name(&annotation.type_annotation) else {
                    continue;
                };
                if declared != returned {
                    self.push(
                        "ERROR",
                        "10505001",
                        declarator.id.kind.span().start as usize,
                        trace_rule(
                            "L8945",
                            format!("Type '{returned}' is not assignable to type '{declared}'."),
                        ),
                    );
                }
            }
        }
        // `let untyped;`（既无注解也无初值）与 `const x = untyped;`：参考侧各报一条
        // `arkts-no-any-unknown`，锚在绑定名
        // （`fixtures/type-implicit-any` 的 2:5、4:7）。
        if self.lints {
            for declarator in &it.declarations {
                let oxc_ast::ast::BindingPatternKind::BindingIdentifier(id) = &declarator.id.kind
                else {
                    continue;
                };
                // `for (const k in obj)` / `for (const v of list)` 的绑定不算隐式 any
                // （`fixtures/arkts-for-in` 对 `const key in obj` 不报）。
                let line_start = self.source[..id.span.start as usize]
                    .rfind('\n')
                    .map(|index| index + 1)
                    .unwrap_or(0);
                let line_of = self.source[line_start..].lines().next().unwrap_or("");
                let in_for_header = line_of.contains("for (");
                if in_for_header {
                    continue;
                }
                if declarator.init.is_none() && declarator.id.type_annotation.is_none() {
                    self.push(
                        "ERROR",
                        "10605008",
                        id.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                    self.any_locals.insert(id.name.to_string());
                    continue;
                }
                let Some(Expression::Identifier(source)) = &declarator.init else {
                    continue;
                };
                if declarator.id.type_annotation.is_none()
                    && self.any_locals.contains(source.name.as_str())
                {
                    self.push(
                        "ERROR",
                        "10605008",
                        id.span.start as usize,
                        "Use explicit types instead of \"any\", \"unknown\" (arkts-no-any-unknown)"
                            .to_string(),
                    );
                }
            }
        }
        for declarator in &it.declarations {
            let oxc_ast::ast::BindingPatternKind::BindingIdentifier(_) = &declarator.id.kind else {
                continue;
            };
            self.judge_array_initializer(
                declarator.id.type_annotation.as_deref(),
                declarator.init.as_ref(),
            );
        }
        oxc_ast_visit::walk::walk_variable_declaration(self, it);
    }
}
