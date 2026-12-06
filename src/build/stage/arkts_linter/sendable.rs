//! `arkts_linter::sendable`: the `sendable` family of rules — `10605177`
//! (`SendableFunctionOverloadDecorator`) and `10605183` (`taskpool` argument checks) plus the
//! `@Sendable` constraint judgements they share (`sendable_type_parameters`,
//! `sendable_generic_arguments`, `sendable_as_expression`, `sendable_function_as_expr`).
//!
//! Step 2 of the `arkts_linter` split: these are **inherent** methods on `SemanticLite`, so the
//! `impl` block may live in its own file; the `Visit` trait impl cannot and stays in the parent.
//! They are `pub(super)` because only `arkts_linter` (and its descendants) call them.

use super::*;

impl<'s, 'a> SemanticLite<'s, 'a> {
    // ── P2/P5: 1.1 的两条新判定（`10605177` / `10605183`）──────────────────────────────────

    /// 10605177 `SendableFunctionOverloadDecorator` — `handleFunctionDeclaration`
    /// (`typescript.js:163685`):
    ///
    /// ```text
    /// if (hasSendableDecoratorFunctionOverload(tsFunctionDeclaration)) {
    ///   if (!this.isSendableDecoratorValid(tsFunctionDeclaration)) { return; }
    ///   …
    ///   if (!hasSendableDecorator(tsFunctionDeclaration)) {
    ///     this.incrementCounters(tsFunctionDeclaration, 104);
    ///   }
    /// }
    /// ```
    ///
    /// `hasSendableDecoratorFunctionOverload` (`:161746`) is 「the overload set of this function
    /// symbol — `funcDecl.symbol.getDeclarations()`, kept to the `isFunctionDeclaration` ones —
    /// spells `@Sendable` somewhere」, and the report is its other half. So the fault is exactly
    /// 「same-named `function` declarations of which only some spell `@Sendable`」, anchored on
    /// the start of the ones that do not.
    ///
    /// **Why this is a text pass rather than the `declarations()` query the spec predicted.** That
    /// shape cannot run: oxc refuses a decorator on a function declaration **fatally**.
    /// `@Sendable function f()` reaches `parse_decorated_statement`
    /// (`oxc_parser-0.75.1/src/js/statement.rs:734-748`), which accepts only `export` and `class`
    /// behind the decorators and answers `self.unexpected()` otherwise — and `unexpected` calls
    /// `set_fatal_error`, which advances the lexer to the end of the file
    /// (`oxc_parser-0.75.1/src/error_handler.rs:18-40`). Measured: [`lint`] on
    /// `@Sendable\nfunction f(): void;\nfunction f(): void {}` yields an empty program, so the
    /// decorated declaration — the only thing that can make this fault fire — is never in the
    /// AST, and the *undecorated* declarations after it are gone too. What survives is the source
    /// text, which is what `ets_checker`'s `early_diagnostics` already reads for the sibling
    /// code `10605173`; this pass reads it the same way, for the same reason.
    ///
    /// **`compatibleSdkVersion` is an assumption here, not a reproduction.**
    /// `isSendableDecoratorValid` (`:164913`) answers `false` — and the caller then `return`s
    /// before reaching 104 — when `compatibleSdkVersion < 12`, or when it is `12` and
    /// `compatibleSdkVersionStage` is `beta1`/`beta2`. Both values live in `compilerOptions`,
    /// which [`lint`] never sees (the same reason ref 182's row is still `Semantic`), so this
    /// judge takes the `compatibleSdkVersion > 12` branch: **the SDK this build targets is 26.x,
    /// i.e. always the valid side of that gate.** For an API-12-beta project the reference prints
    /// `109 arkts-sendable-beta-compatible` instead and never reaches ref 177; hvolt would print
    /// `10605177`. That difference is the assumption, written down so it is not taken for
    /// fidelity.
    pub(super) fn sendable_function_overloads(&mut self) {
        // `(name, offset of the `function` keyword, spells `@Sendable`)`, in source order.
        let mut declarations: Vec<(&'a str, u32, bool)> = Vec::new();
        // A decorator written on a line of its own decorates the declaration below it.
        let mut pending_sendable = false;
        let mut offset = 0usize;
        for line in self.source().split_inclusive('\n') {
            let this_line = offset;
            offset += line.len();
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (decorators, rest) = declaration_head(line);
            let sendable = pending_sendable || decorators.contains(&SENDABLE_DECORATOR);
            let Some(rest) = rest else {
                // Decorators and nothing else: they decorate what comes next.
                pending_sendable = sendable;
                continue;
            };
            // `function`, possibly behind the modifiers the reference peers through.
            let mut at = rest;
            let (mut start, mut end, mut word) = word_at(line, at);
            while DECLARATION_MODIFIERS.contains(&word) {
                at = end;
                let next = word_at(line, at);
                start = next.0;
                end = next.1;
                word = next.2;
            }
            // A comment or a lone `}` is not a declaration: the decorators above it still stand.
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
            // `!hasSendableDecorator(tsFunctionDeclaration)` (`:163708`): this declaration is one
            // of the ones that do not spell it, while a same-named one does.
            if *spells_it || !sendable.contains(name) {
                continue;
            }
            // `incrementCounters(tsFunctionDeclaration, 104)`: the declaration's start.
            let end = *start + FUNCTION_KEYWORD.len() as u32;
            self.hit(177, Span::new(*start, end));
        }
    }

    /// `isTaskPoolApi` (`typescript.js:161877`) + `handleTaskpooApiForNewExpression`
    /// (`:163471`), reached from `handlePropertyAccessExpression` (`:163450`) only when the
    /// property access *is* the callee of a `new` — which is why `taskpool.execute(fn)` (a plain
    /// call) is not this rule.
    pub(super) fn taskpool_function_argument(&mut self, new: &NewExpression<'a>) {
        let Expression::StaticMemberExpression(member) = &new.callee else {
            return;
        };
        // `TASKPOOL_API.includes(exprSym.name)`: this layer has no member symbols, so the member
        // is read by the name it prints — the same string the reference compares.
        if !TASKPOOL_APIS.contains(&member.property.name.as_str()) {
            return;
        }
        if !self.is_taskpool_base(&member.object) {
            return;
        }
        // `for (let i = 0; i < Math.min(args.length, 2); i++)`: the first non-string-like
        // argument among the first two is the one judged, and the loop `break`s after it either
        // way, so the second argument is only reached when the first is a string.
        for argument in new.arguments.iter().take(2) {
            if matches!(argument, Argument::SpreadElement(_)) {
                break;
            }
            let expression = argument.to_expression();
            // `isStringLikeType2` (`:160199`), as far as a single file's text goes: a string
            // literal, a template with no substitution, or a name annotated `string`.
            if matches!(
                self.types.lite_type_of(expression),
                LiteType::Primitive("string")
            ) {
                continue;
            }
            if self.non_concurrent_function_argument(expression) {
                // `incrementCounters(arg, 111)`: anchored on the argument.
                self.hit(183, expression.span());
            }
            break;
        }
    }

    /// `isTaskPoolApi`'s base test: `baseExprSym.name === TASKPOOL || === TASKGROUP`.
    ///
    /// The reference asks two more things this layer cannot: the *member* symbol
    /// (`trueSymbolAtLocation(exprSym)`) must be `isDeclarationSymbol` — declared in a `.d.ts`
    /// (`:161929`) — and its second branch spells the same idea as
    /// `typeToString(getTypeOfSymbol(base)) === "TaskGroup"`. Member symbols do not exist here, so
    /// both branches collapse into 「the base's own symbol name is one of the two」, and the
    /// `.d.ts` provenance is approximated by requiring the name to resolve to an **import
    /// binding**: that is the SDK spelling (`import taskpool from "@ohos.taskpool"`), and it keeps
    /// a project's own `const taskpool = …` out — the false report the name-only test would make
    /// (spec §5 A2 残余). The module path is deliberately not checked: the reference does not
    /// check it either.
    pub(super) fn is_taskpool_base(&self, object: &Expression<'a>) -> bool {
        let Expression::Identifier(ident) = object else {
            return false;
        };
        if !TASKPOOL_BASE_NAMES.contains(&ident.name.as_str()) {
            return false;
        }
        self.types
            .symbol_of(ident)
            .is_some_and(|symbol| self.types.has_flag(symbol, SymbolFlags::Import))
    }

    /// `checkTaskpoolFunction` (`typescript.js:161936`), the branches that survive without a type
    /// checker:
    ///
    /// ```text
    /// if (isDeclarationSymbol(argSym)) return !!decl && isObjectConstructor(decl);
    /// if (isFunctionSymbol3(argSym)) return !isConcurrentFunction(argType);
    /// return !!decl && (isMethodDeclaration(decl) || isClassDeclaration(decl));
    /// ```
    ///
    /// * an identifier naming a **function** is branch 2 (its type's symbol is the function
    ///   symbol): report unless `isConcurrentFunction`;
    /// * an identifier naming a **class** is branch 3's `isClassDeclaration` — and so is a
    ///   `new C(…)` argument, whose *type*'s symbol is the class symbol the reference reads;
    /// * a member access is `isMethodDeclaration`'s shape; oxc gives a member no symbol, so the
    ///   access itself stands in for the flag;
    /// * branch 1 needs the argument's *declaring file* (`lib.es5.d.ts`), and an SDK/ambient
    ///   argument needs a resolved type this layer does not have: both answer `false`, i.e. 漏报,
    ///   never 误报.
    pub(super) fn non_concurrent_function_argument(&self, expression: &Expression<'a>) -> bool {
        match expression {
            Expression::Identifier(ident) => {
                let Some(symbol) = self.types.symbol_of(ident) else {
                    return false;
                };
                if self.types.is_function(symbol) {
                    return !self.is_concurrent_function(symbol);
                }
                self.types.is_class(symbol)
            }
            Expression::StaticMemberExpression(_) => true,
            Expression::NewExpression(new) => match &new.callee {
                Expression::Identifier(ident) => self
                    .types
                    .symbol_of(ident)
                    .is_some_and(|symbol| self.types.is_class(symbol)),
                _ => false,
            },
            _ => false,
        }
    }

    /// `isConcurrentFunction` (`:161895`) = `hasConcurrentDecoratorFunctionOverload(decl) ||
    /// hasUseConcurrentDirective(decl)` (`:161907`, `:161920`) — over the symbol's function
    /// declarations, which is what the call signature's declaration would be.
    ///
    /// The decorator half is read from the source text ([`SemanticTypes::has_decorator_before`],
    /// because a function's decorators are not in the AST) **and** from the trace `parser_view`
    /// leaves: `process_ui_syntax::mask` blanks `@Concurrent` in place — same number of bytes, all
    /// spaces (`process_ui_syntax.rs:326-334`) — so in the pipeline there is no `@Concurrent` text
    /// to find and no `"use concurrent"` directive either (`Growth::Forbidden` writes no
    /// generated text). A whitespace-only line directly above the declaration is that blanking's
    /// only trace; reading it as concurrency evidence answers 「concurrent」 for a masked decorator
    /// that was *not* `@Concurrent` as well (a `@Builder function`, say), which turns a report
    /// into silence and never the other way round.
    ///
    /// `"use concurrent"` reaches oxc as a `Directive` (`FunctionBody::directives`), not as the
    /// first statement: the reference reads `body.statements[0]` and trims its text, so the
    /// comparison here is against the first directive.
    pub(super) fn is_concurrent_function(&self, symbol: SymbolId) -> bool {
        self.types
            .declarations(symbol)
            .into_iter()
            .any(|declaration| {
                let AstKind::Function(function) = declaration.kind else {
                    return false;
                };
                self.types
                    .has_decorator_before(declaration.span, CONCURRENT_DECORATOR)
                    || blanked_decorator_before(self.source(), declaration.span)
                    || function.body.as_ref().is_some_and(|body| {
                        body.directives.first().is_some_and(|directive| {
                            directive.directive.as_str().trim() == USE_CONCURRENT_DIRECTIVE
                        })
                    })
            })
    }

    // ── B2: `isSendableType` 的三个用户（`10605156` / `10605161` / `10605179`）───────────────

    /// 10605156 `SendableGenericTypes` (ref 156, fault 83), first site —
    /// `handleClassDeclaration` (`typescript.js:163921`) → `checkSendableTypeParameter`
    /// (`:164066`): for a `@Sendable` class, every **type parameter default** that
    /// `isSendableTypeNode` rejects, anchored on the default.
    ///
    /// The reference runs this inside `if (isSendableClass)` only, so a plain class with an
    /// unsendable default is silent — that is the negative this judge is pinned to.
    pub(super) fn sendable_type_parameters(&mut self, class: &Class<'a>) {
        // `hasSendableDecorator(tsClassDecl)`.
        if !class_carries(class, SENDABLE_DECORATOR) {
            return;
        }
        let Some(parameters) = &class.type_parameters else {
            return;
        };
        for parameter in &parameters.params {
            let Some(default) = &parameter.default else {
                continue;
            };
            // `incrementCounters(defaultTypeNode, 83)`.
            if !self.types.is_sendable_type(default) {
                self.hit(156, default.span());
            }
        }
    }

    /// 10605156, second site — `handleNewExpression` (`:164491`) → `handleSendableGenericTypes`
    /// (`:164494`): a `new C<…>()` whose **instance type** is a sendable class/interface, each type
    /// argument `isSendableTypeNode` rejects.
    ///
    /// `getTypeAtLocationForLinter(newExpr).getSymbol()` is the class the callee names, so the
    /// callee is read through the symbol table. A callee this file does not declare (an SDK
    /// constructor) is undecidable here and left alone.
    pub(super) fn sendable_generic_arguments(&mut self, new: &NewExpression<'a>) {
        let Expression::Identifier(ident) = &new.callee else {
            return;
        };
        let Some(symbol) = self.types.symbol_of(ident) else {
            return;
        };
        if !self.types.is_sendable_class_or_interface(symbol) {
            return;
        }
        let Some(arguments) = &new.type_arguments else {
            return;
        };
        for argument in &arguments.params {
            // `incrementCounters(arg, 83)`: anchored on the type argument.
            if !self.types.is_sendable_type(argument) {
                self.hit(156, argument.span());
            }
        }
    }

    /// 10605161 `SendableAsExpr` (ref 161, fault 88) — `handleAsExpression`
    /// (`typescript.js:164506`):
    ///
    /// ```text
    /// if (!isSendableClassOrInterface(exprType) && !isObject(exprType) && !isAnyType2(exprType)
    ///     && isSendableClassOrInterface(targetType)) { incrementCounters(tsAsExpr, 88); }
    /// ```
    ///
    /// The target half is the `as` type node; the other half only fires when the source **writes
    /// the type down** — a primitive literal, or a name bound in this file. `isObject` (`:160685`,
    /// `Object`/`object` only) and `isAnyType2` cannot be asked of a call result or a member read
    /// here: `any` and "the text says nothing" are the same answer ([`LiteType::Unknown`]), and
    /// reporting on that guess is the false report every other judge in this pass refuses to make.
    /// So an unknown source type is silence, not a report.
    pub(super) fn sendable_as_expression(&mut self, assertion: &oxc_ast::ast::TSAsExpression<'a>) {
        if !self
            .types
            .type_node_is_sendable_class_or_interface(&assertion.type_annotation)
        {
            return;
        }
        if self
            .types
            .expression_is_sendable_class_or_interface(&assertion.expression)
        {
            return;
        }
        // `!isObject(exprType) && !isAnyType2(exprType)`: only the two readings that pin the type
        // down. `null`/`undefined` are left to the silent side on purpose — the reference applies
        // `getNonNullableType()` first, and which type that leaves is not a text reading.
        let judged = match self.types.lite_type_of(&assertion.expression) {
            LiteType::Primitive(name) => name != "null" && name != "undefined",
            LiteType::Named {
                symbol: Some(_), ..
            } => true,
            _ => false,
        };
        if judged {
            // `incrementCounters(tsAsExpr, 88)`: the whole assertion, `x as T`.
            self.hit(161, assertion.span);
        }
    }

    /// 10605179 `SendableFunctionAsExpr` (ref 179, fault 106) — `handleAsExpression`
    /// (`typescript.js:164506`) → `isWrongSendableFunctionAssignment` (`:161815`):
    ///
    /// ```text
    /// if (!hasSendableTypeAlias(lhsType)) return false;         // :161786
    /// return isInvalidSendableFunctionAssignmentType(rhsType);  // or any union member of it
    /// ```
    ///
    /// `hasSendableTypeAlias` is `isSendableTypeAlias` (`:161782`) over the union members, and that
    /// is `hasSendableDecorator(decl)` on the **type alias declaration** the asserted type names
    /// (`getTypsAliasOriginalDecl`, `:161795`). An invalid right-hand side (`:161820`) is either a
    /// value whose type has an `aliasSymbol` naming a **function type alias without `@Sendable`**,
    /// or any value with call signatures that `isSendableFunction` (`:161771`) rejects — in
    /// practice a function that is not a `@Sendable` function declaration.
    ///
    /// **Why this one reads text.** It is ref 177's wall one declaration kind further along:
    /// `@Sendable` in front of a `type` statement reaches the same `parse_decorated_statement`
    /// (`oxc_parser-0.75.1/src/js/statement.rs:734-748`), which takes only `export` / `class` behind
    /// decorators and answers `set_fatal_error` otherwise — and that advances the lexer to the end of
    /// the file (`src/error_handler.rs:18-40`). A source that can spell this fault therefore has no
    /// AST past that point at all: no `TSTypeAliasDeclaration`, no `TSAsExpression`. `ets_checker`
    /// sends exactly those files down its pure-text entry, which is where `10605174`'s sibling
    /// criterion already lives, so both facts this fault needs are read off the source bytes.
    ///
    /// Deliberately narrow, so a miss stays a miss: only `<identifier> as <alias>` written on one
    /// line, where the identifier is a **function declaration** of this file or a variable
    /// initialised with a function/arrow. A call result, a member access, an arrow written inline
    /// and a parenthesised operand are all left alone.
    pub(super) fn sendable_function_as_expr(&mut self) {
        // The two facts: which aliases spell `@Sendable`, and which names hold a function value.
        let mut sendable_aliases: Vec<&'a str> = Vec::new();
        let mut function_values: Vec<&'a str> = Vec::new();
        let mut sendable_functions: Vec<&'a str> = Vec::new();
        // A decorator written on a line of its own decorates the declaration below it.
        let mut pending_sendable = false;
        for raw in self.source().split_inclusive('\n') {
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (decorators, rest) = declaration_head(line);
            let sendable = pending_sendable || decorators.contains(&SENDABLE_DECORATOR);
            let Some(rest) = rest else {
                pending_sendable = sendable;
                continue;
            };
            let (_, mut end, mut word) = word_at(line, rest);
            // `export type …` / `declare function …`: the reference peers through modifiers.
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
                    // A variable whose initialiser is a function value: `const f = (…) => …` or
                    // `const f = function () {…}`. Anything else (`= 1`, `= call()`) is not a
                    // function the source pins down.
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
        // `x as Alias` — the assertion keyword as its own token, on one line.
        let mut line_start = 0usize;
        for raw in self.source().split_inclusive('\n') {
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
                // `hasSendableTypeAlias(lhs)` holds; is the value an unsendable function?
                if !function_values.contains(&operand) || sendable_functions.contains(&operand) {
                    continue;
                }
                self.hit(
                    179,
                    Span::new(
                        u32::try_from(line_start + operand_start).unwrap_or_default(),
                        u32::try_from(line_start + type_end).unwrap_or_default(),
                    ),
                );
            }
            line_start += raw.len();
        }
    }
}
