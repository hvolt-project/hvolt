//! The oxc half of the walk: mirrors `frontend::lower_program` node for node, so a record
//! here is a node the lowering is supposed to keep.
//!
//! Where the lowering merges (`Statement::Declaration` into the declaration, a type subtree
//! into one `Type` leaf, a member target into its expression) this walker merges
//! identically; where it splits (a parameter's annotation and default lifted onto the
//! parameter) this walker splits identically. Expression families live in
//! [`super::walk_src_expr`].

use oxc_ast::ast as ox;
use oxc_span::GetSpan;

use super::record::{Rec, Walked};
use super::render::Seg;

// ---------------------------------------------------------------------------
// Walking the oxc AST
// ---------------------------------------------------------------------------

/// Walks the oxc AST into the same record sequence as [`AimWalk`], one record per node the
/// AIM lowering produces a node for.
///
/// This walker mirrors `frontend::lower_program` **node for node**, which is the whole point:
/// a record here is a node the lowering is supposed to keep. Where the lowering merges
/// (`Statement::Declaration` into the declaration, a type subtree into one `Type` leaf, a
/// member target into its expression) this walker merges identically.
pub(super) struct SrcWalk<'a> {
    pub(super) source: &'a str,
    pub(super) path: Vec<Seg>,
    pub(super) out: Walked,
}

impl<'a> SrcWalk<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self {
            source,
            path: Vec::new(),
            out: Walked::new(),
        }
    }

    /// Walk the program and hand back what the walk found.
    pub(super) fn walk(mut self, program: &ox::Program) -> Walked {
        self.program(program);
        self.out
    }

    pub(super) fn text(&self, span: oxc_span::Span) -> String {
        self.source
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
            .to_string()
    }

    pub(super) fn rec(
        &mut self,
        kind: &'static str,
        span: Option<(u32, u32)>,
        key: Option<String>,
    ) {
        self.out.nodes += 1;
        self.out.recs.push(Rec {
            path: self.path.clone(),
            kind,
            span,
            key,
        });
    }

    pub(super) fn open(&mut self, kind: &'static str, span: oxc_span::Span, key: Option<String>) {
        self.rec(kind, Some((span.start, span.end)), key);
    }

    pub(super) fn leaf(&mut self, kind: &'static str, span: oxc_span::Span, key: Option<String>) {
        self.rec(kind, Some((span.start, span.end)), key);
    }

    /// A node the oxc side has as a real node but AIM keeps as a bare name.
    pub(super) fn leaf_spanless(&mut self, kind: &'static str, key: Option<String>) {
        self.rec(kind, None, key);
    }

    /// Count a value position AIM has no node for, so the report can say how much of the
    /// program the comparison cannot see instead of implying it sees everything.
    pub(super) fn skip(&mut self, what: &'static str) {
        *self.out.skipped.entry(what).or_default() += 1;
    }

    /// Records on this side are flat — there is no containment frame to pop — but every
    /// `open` is still paired with a `close` so the two walkers read the same.
    pub(super) fn close(&mut self) {}

    pub(super) fn slot<R>(&mut self, role: &'static str, f: impl FnOnce(&mut Self) -> R) -> R {
        self.path.push(Seg::slot(role));
        let out = f(self);
        self.path.pop();
        out
    }

    pub(super) fn slot_opt<T>(
        &mut self,
        role: &'static str,
        item: Option<&T>,
        f: impl FnOnce(&mut Self, &T),
    ) {
        if let Some(item) = item {
            self.slot(role, |this| f(this, item));
        }
    }

    pub(super) fn list<T>(
        &mut self,
        role: &'static str,
        items: &[T],
        mut f: impl FnMut(&mut Self, &T),
    ) {
        for (index, item) in items.iter().enumerate() {
            self.path.push(Seg::item(role, index as u32));
            f(self, item);
            self.path.pop();
        }
    }

    pub(super) fn list_opt<T>(
        &mut self,
        role: &'static str,
        items: &[Option<T>],
        mut f: impl FnMut(&mut Self, &T),
    ) {
        for (index, item) in items.iter().enumerate() {
            if let Some(item) = item {
                self.path.push(Seg::item(role, index as u32));
                f(self, item);
                self.path.pop();
            }
        }
    }

    // -- type slots --------------------------------------------------------

    // A type position is **not** a leaf any more. S9-3 kept the spelling and emitted one
    // `Type` leaf per position; the PR batch deleted `TypeFacts::spelling` and every printer
    // carrier, so the projection (`TypeFacts`, below) is the only record a type position has
    // on either side. Emitting the source-side `Type` leaf on its own would be one record the
    // AIM side cannot pair with -- a group-2 divergence with no defect behind it.
    pub(super) fn ty_annotation(&mut self, _annotation: &ox::TSTypeAnnotation) {}

    pub(super) fn ty_from_span(&mut self, _span: oxc_span::Span) {}

    /// One type slot's pair: the `Type` leaf, then the expected `TypeFacts` record computed
    /// **here** from the `oxc` tree (S9-0, `S9-DESIGN.md` section 3.3).
    ///
    /// `field_type` is `Some` only for a class property / accessor, whose `aim::FieldType` the
    /// AIM side carries; the expected value is the projection of the same bytes
    /// (`aim::types::field_type_from_text`).
    pub(super) fn ty_slot_with_facts(
        &mut self,
        role: &'static str,
        annotation: Option<&ox::TSTypeAnnotation>,
        field_type: Option<crate::aim::node::FieldType>,
    ) {
        let Some(annotation) = annotation else {
            return;
        };
        self.slot(role, |this| {
            this.ty_annotation(annotation);
            let key = this.expected_type_facts(&annotation.type_annotation, field_type);
            this.leaf("TypeFacts", annotation.span, Some(key));
        });
    }

    /// The expected `TypeFacts` key for one type node.
    ///
    /// Deliberately computed from the tree again instead of calling the producer's helper: the
    /// descriptor is `abc/lower.rs::type_name`'s rule over the type's own bytes, the spelling
    /// is those bytes (outer trivia trimmed), and the references are the leftmost identifiers
    /// of its `TSQualifiedName` chains -- the binder's rule (`binder/binder.cpp:317-345`) -- so
    /// a producer that misplaces or drifts a fact is caught rather than echoed.
    fn expected_type_facts(
        &self,
        ty: &ox::TSType,
        field_type: Option<crate::aim::node::FieldType>,
    ) -> String {
        let spelling = self.text(ty.span());
        let facts = crate::aim::node::TypeFacts {
            descriptor: Some(crate::aim::types::descriptor_from_text(&spelling)),
            references: qualified_roots(ty),
        };
        super::record::encode_type_facts(&facts, field_type)
    }

    /// The `aim::FieldType` the projection of this slot must be, or `None` for a slot that has
    /// no field code (a parameter, a return type, a declarator).
    fn field_type_of(
        &self,
        annotation: Option<&ox::TSTypeAnnotation>,
    ) -> Option<crate::aim::node::FieldType> {
        annotation.map(|annotation| {
            crate::aim::types::field_type_from_text(&self.text(annotation.type_annotation.span()))
        })
    }

    pub(super) fn ty_slot(
        &mut self,
        _role: &'static str,
        _annotation: Option<&ox::TSTypeAnnotation>,
    ) {
        // See `ty_annotation`: no leaf, so no slot to open.
    }

    pub(super) fn type_arguments(
        &mut self,
        role: &'static str,
        arguments: Option<&ox::TSTypeParameterInstantiation>,
    ) {
        let Some(arguments) = arguments else {
            return;
        };
        let spans: Vec<oxc_span::Span> =
            arguments.params.iter().map(|param| param.span()).collect();
        self.type_list(role, &spans);
    }

    /// One written type list (`<…>`, `implements`) was a single `Type` leaf. The carrier is
    /// gone (PR batch), so there is no record: the AIM side has nothing to pair it with.
    pub(super) fn type_list(&mut self, _role: &'static str, _spans: &[oxc_span::Span]) {}

    /// `frontend/declaration.rs::lower_decorator`: an identifier becomes a name, a call
    /// becomes a name plus its arguments, anything else becomes its source text.
    pub(super) fn decorators(&mut self, decorators: &[ox::Decorator]) {
        self.list("decorators", decorators, |this, decorator| {
            let (name, arguments): (String, Option<&[ox::Argument]>) = match &decorator.expression {
                ox::Expression::Identifier(identifier) => (identifier.name.to_string(), None),
                ox::Expression::CallExpression(call) => (
                    match &call.callee {
                        ox::Expression::Identifier(identifier) => identifier.name.to_string(),
                        other => this.text(other.span()),
                    },
                    Some(&call.arguments),
                ),
                other => (this.text(other.span()), None),
            };
            this.open("Decorator", decorator.span, Some(name));
            if let Some(arguments) = arguments {
                this.list("arguments", arguments, |this, argument| match argument {
                    ox::Argument::SpreadElement(_) => this.skip("spread decorator argument"),
                    other => this.expr(
                        other
                            .as_expression()
                            .expect("every remaining argument is an expression"),
                    ),
                });
            }
            this.close();
        });
    }

    pub(super) fn type_parameters(&mut self, parameters: Option<&ox::TSTypeParameterDeclaration>) {
        let Some(parameters) = parameters else {
            return;
        };
        self.list("type_parameters", &parameters.params, |this, parameter| {
            this.open(
                "TypeParameter",
                parameter.span,
                Some(parameter.name.name.to_string()),
            );
            this.slot_opt(
                "constraint",
                parameter.constraint.as_ref(),
                |this, constraint| this.ty_from_span(constraint.span()),
            );
            this.slot_opt("default", parameter.default.as_ref(), |this, default| {
                this.ty_from_span(default.span())
            });
            this.close();
        });
    }

    // -- names -------------------------------------------------------------

    /// `frontend/declaration.rs::member_key_name`.
    pub(super) fn member_key(&self, key: &ox::PropertyKey) -> String {
        match key {
            ox::PropertyKey::StaticIdentifier(identifier) => identifier.name.to_string(),
            ox::PropertyKey::PrivateIdentifier(identifier) => format!("#{}", identifier.name),
            other => self.text(other.span()),
        }
    }

    /// `frontend/declaration.rs::enum_member_name`.
    pub(super) fn enum_member_name(&self, name: &ox::TSEnumMemberName) -> String {
        match name {
            ox::TSEnumMemberName::Identifier(identifier) => identifier.name.to_string(),
            ox::TSEnumMemberName::String(literal) => literal.value.to_string(),
            ox::TSEnumMemberName::ComputedString(literal) => literal.value.to_string(),
            ox::TSEnumMemberName::ComputedTemplateString(template) => self.text(template.span()),
        }
    }

    /// `frontend/declaration.rs::module_name`.
    pub(super) fn module_name(&self, name: &ox::TSModuleDeclarationName) -> String {
        match name {
            ox::TSModuleDeclarationName::Identifier(identifier) => identifier.name.to_string(),
            ox::TSModuleDeclarationName::StringLiteral(literal) => literal.value.to_string(),
        }
    }

    // -- the tree ----------------------------------------------------------

    pub(super) fn program(&mut self, program: &ox::Program) {
        // `Program.directives` is the file-level prologue AIM stores as `AimFile.directives`:
        // one record per directive, in order, before the statements.
        for directive in &program.directives {
            self.leaf(
                "Directive",
                directive.span,
                Some(directive.directive.to_string()),
            );
        }
        self.stmts(&program.body);
    }

    pub(super) fn stmts(&mut self, statements: &[ox::Statement]) {
        // 一条只带类型的声明（`interface` / `type`）在 AIM 里没有节点，但它**有原文**：
        // `frontend::lower_statements` 现在把它原样存进 `Statement::PendingDeclaration`
        // （过渡实现，见该变体），所以镜像也为它发一条记录——同一族名、同一 span、不下钻。
        // 两边的语句编号因此仍然逐个对齐；`PendingDeclaration` 被真节点取代时，这一支跟着改。
        for (index, statement) in statements.iter().enumerate() {
            self.path.push(Seg::item("statements", index as u32));
            if is_type_only_statement(statement) {
                // 原文透传的语句在 AIM 侧是一个叶子，没有子节点；它的值就是源码本身，
                // 与自己的拷贝比对不构成判据，所以不带 key（AIM 侧同样不带）。
                self.leaf("Statement::Raw", statement.span(), None);
            } else {
                self.stmt(statement);
            }
            self.path.pop();
        }
    }

    pub(super) fn block(&mut self, block: &ox::BlockStatement) {
        self.open("Block", block.span, None);
        self.stmts(&block.body);
        self.close();
    }

    pub(super) fn function_body(&mut self, body: &ox::FunctionBody) {
        self.open("Block", body.span, None);
        // `FunctionBody.directives` is the list `BlockStatement` does not have; it is the AIM
        // side's `Block.directives` and the second axis of the `@Sendable` / `@Concurrent` fact
        // (`aim::DirectiveFlags` is the other). Both sides have to emit it or a rebuild that
        // misspells the prologue would pass conservation unseen.
        for directive in &body.directives {
            self.leaf(
                "Directive",
                directive.span,
                Some(directive.directive.to_string()),
            );
        }
        self.stmts(&body.statements);
        self.close();
    }

    pub(super) fn stmt(&mut self, stmt: &ox::Statement) {
        // `Declaration` and `ModuleDeclaration` are inherited variants: the declaration is
        // the node, exactly as on the AIM side.
        if let Some(declaration) = stmt.as_declaration() {
            return self.decl(declaration);
        }
        if let Some(module) = stmt.as_module_declaration() {
            return self.module(module);
        }
        use ox::Statement as S;
        match stmt {
            S::BlockStatement(block) => {
                self.open("Statement::Block", block.span, None);
                self.stmts(&block.body);
                self.close();
            }
            S::BreakStatement(s) => self.leaf(
                "Statement::Break",
                s.span,
                s.label.as_ref().map(|label| label.name.to_string()),
            ),
            S::ContinueStatement(s) => self.leaf(
                "Statement::Continue",
                s.span,
                s.label.as_ref().map(|label| label.name.to_string()),
            ),
            S::DebuggerStatement(s) => self.leaf("Statement::Debugger", s.span, None),
            S::DoWhileStatement(s) => {
                self.open("Statement::DoWhile", s.span, None);
                self.slot("body", |this| this.stmt(&s.body));
                self.slot("test", |this| this.expr(&s.test));
                self.close();
            }
            S::EmptyStatement(s) => self.leaf("Statement::Empty", s.span, None),
            S::ExpressionStatement(s) => {
                self.open("Statement::Expression", s.span, None);
                self.slot("expression", |this| this.expr(&s.expression));
                self.close();
            }
            S::ForInStatement(s) => {
                self.open("Statement::ForIn", s.span, None);
                self.slot("left", |this| this.for_left(&s.left));
                self.slot("right", |this| this.expr(&s.right));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::ForOfStatement(s) => {
                self.open("Statement::ForOf", s.span, None);
                self.slot("left", |this| this.for_left(&s.left));
                self.slot("right", |this| this.expr(&s.right));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::ForStatement(s) => {
                self.open("Statement::For", s.span, None);
                self.slot_opt("init", s.init.as_ref(), |this, init| this.for_init(init));
                self.slot_opt("test", s.test.as_ref(), |this, test| this.expr(test));
                self.slot_opt("update", s.update.as_ref(), |this, update| {
                    this.expr(update)
                });
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::IfStatement(s) => {
                self.open("Statement::If", s.span, None);
                self.slot("test", |this| this.expr(&s.test));
                self.slot("consequent", |this| this.stmt(&s.consequent));
                self.slot_opt("alternate", s.alternate.as_ref(), |this, alternate| {
                    this.stmt(alternate)
                });
                self.close();
            }
            S::LabeledStatement(s) => {
                self.open("Statement::Labeled", s.span, Some(s.label.name.to_string()));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::ReturnStatement(s) => {
                self.open("Statement::Return", s.span, None);
                self.slot_opt("argument", s.argument.as_ref(), |this, argument| {
                    this.expr(argument)
                });
                self.close();
            }
            S::SwitchStatement(s) => {
                self.open("Statement::Switch", s.span, None);
                self.slot("discriminant", |this| this.expr(&s.discriminant));
                self.list("cases", &s.cases, |this, case| {
                    this.open("Statement::SwitchCase", case.span, None);
                    this.slot_opt("test", case.test.as_ref(), |this, test| this.expr(test));
                    this.stmts(&case.consequent);
                    this.close();
                });
                self.close();
            }
            S::ThrowStatement(s) => {
                self.open("Statement::Throw", s.span, None);
                self.slot("argument", |this| this.expr(&s.argument));
                self.close();
            }
            S::TryStatement(s) => {
                self.open("Statement::Try", s.span, None);
                self.slot("block", |this| this.block(&s.block));
                self.slot_opt("handler", s.handler.as_ref(), |this, handler| {
                    this.open("Statement::CatchClause", handler.span, None);
                    this.slot_opt("binding", handler.param.as_ref(), |this, param| {
                        this.pattern(&param.pattern)
                    });
                    // `catch (e: Error)`: the caught binding's annotation is a type slot like a
                    // parameter's, and `aim::CatchClause::type_facts` keeps it -- the same
                    // `Type` + `TypeFacts` pair the AIM walk emits for the slot.
                    if let Some(param) = handler.param.as_ref() {
                        this.ty_slot_with_facts(
                            "type_annotation",
                            param.pattern.type_annotation.as_deref(),
                            None,
                        );
                    }
                    this.slot("body", |this| this.block(&handler.body));
                    this.close();
                });
                self.slot_opt("finalizer", s.finalizer.as_ref(), |this, finalizer| {
                    this.block(finalizer)
                });
                self.close();
            }
            S::WhileStatement(s) => {
                self.open("Statement::While", s.span, None);
                self.slot("test", |this| this.expr(&s.test));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::WithStatement(s) => {
                self.open("Statement::With", s.span, None);
                self.slot("object", |this| this.expr(&s.object));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            // Peeled off above.
            S::VariableDeclaration(_)
            | S::FunctionDeclaration(_)
            | S::ClassDeclaration(_)
            | S::TSTypeAliasDeclaration(_)
            | S::TSInterfaceDeclaration(_)
            | S::TSEnumDeclaration(_)
            | S::TSModuleDeclaration(_)
            | S::TSImportEqualsDeclaration(_)
            | S::ImportDeclaration(_)
            | S::ExportAllDeclaration(_)
            | S::ExportDefaultDeclaration(_)
            | S::ExportNamedDeclaration(_)
            | S::TSExportAssignment(_)
            | S::TSNamespaceExportDeclaration(_) => {
                unreachable!("`Statement::as_declaration` / `as_module_declaration` peel these off")
            }
        }
    }

    pub(super) fn for_init(&mut self, init: &ox::ForStatementInit) {
        match init {
            ox::ForStatementInit::VariableDeclaration(declaration) => {
                self.variable_declaration(declaration)
            }
            other => self.expr(other.to_expression()),
        }
    }

    pub(super) fn for_left(&mut self, left: &ox::ForStatementLeft) {
        match left {
            ox::ForStatementLeft::VariableDeclaration(declaration) => {
                self.variable_declaration(declaration)
            }
            other => {
                let target = other.as_assignment_target().expect("assignment target");
                self.target(target);
            }
        }
    }

    // -- declarations ------------------------------------------------------

    pub(super) fn decl(&mut self, declaration: &ox::Declaration) {
        match declaration {
            ox::Declaration::VariableDeclaration(declaration) => match declaration.kind {
                // `using x = a` / `await using x = a`: AIM has a distinct variant, so the
                // record's family changes here too.
                ox::VariableDeclarationKind::Using | ox::VariableDeclarationKind::AwaitUsing => {
                    self.open("Declaration::Using", declaration.span, None);
                    self.list("declarations", &declaration.declarations, |this, item| {
                        this.declarator(item)
                    });
                    self.close();
                }
                _ => self.variable_declaration(declaration),
            },
            ox::Declaration::FunctionDeclaration(function) => self.function_declaration(function),
            ox::Declaration::ClassDeclaration(class) => self.class(class),
            ox::Declaration::TSTypeAliasDeclaration(alias) => {
                self.open(
                    "Declaration::TypeAlias",
                    alias.span,
                    Some(alias.id.name.to_string()),
                );
                self.type_parameters(alias.type_parameters.as_deref());
                self.slot("aliased", |this| {
                    this.ty_from_span(alias.type_annotation.span())
                });
                self.close();
            }
            ox::Declaration::TSInterfaceDeclaration(interface) => self.interface(interface),
            ox::Declaration::TSEnumDeclaration(enumeration) => {
                self.open(
                    "Declaration::Enum",
                    enumeration.span,
                    Some(enumeration.id.name.to_string()),
                );
                self.list("members", &enumeration.body.members, |this, member| {
                    this.open(
                        "Declaration::EnumMember",
                        member.span,
                        Some(this.enum_member_name(&member.id)),
                    );
                    this.slot_opt("init", member.initializer.as_ref(), |this, init| {
                        this.expr(init)
                    });
                    this.close();
                });
                self.close();
            }
            ox::Declaration::TSModuleDeclaration(module) => self.namespace(module),
            ox::Declaration::TSImportEqualsDeclaration(declaration) => {
                // `aim::Declaration` has no import-equals variant; the lowering `todo!()`s, so
                // this line is only reachable if the lowering grows one first.
                self.leaf("Declaration::ImportEquals", declaration.span, None);
            }
        }
    }

    pub(super) fn variable_declaration(&mut self, declaration: &ox::VariableDeclaration) {
        self.open("Declaration::Variable", declaration.span, None);
        self.list("declarations", &declaration.declarations, |this, item| {
            this.declarator(item)
        });
        self.close();
    }

    pub(super) fn declarator(&mut self, declarator: &ox::VariableDeclarator) {
        self.open("Declaration::Declarator", declarator.span, None);
        self.ty_slot_with_facts(
            "type_annotation",
            declarator.id.type_annotation.as_deref(),
            None,
        );
        self.slot("binding", |this| this.pattern(&declarator.id));
        self.slot_opt("init", declarator.init.as_ref(), |this, init| {
            this.expr(init)
        });
        self.close();
    }

    pub(super) fn function_declaration(&mut self, function: &ox::Function) {
        self.open(
            "Declaration::Function",
            function.span,
            Some(
                function
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_default(),
            ),
        );
        // oxc's `Function` has no decorators: AIM's `FunctionDeclaration.decorators` is always
        // empty (its lowering says so), so there is nothing to pair here.
        if function.this_param.is_some() {
            self.skip("`this` parameter (`function f(this: T)`)");
        }
        if let Some(parameters) = function.type_parameters.as_deref() {
            let spans: Vec<oxc_span::Span> = parameters
                .params
                .iter()
                .map(|parameter| parameter.span)
                .collect();
            self.type_list("type_parameters", &spans);
        }
        self.params(&function.params);
        self.ty_slot_with_facts("return_type", function.return_type.as_deref(), None);
        self.slot_opt("body", function.body.as_ref(), |this, body| {
            this.function_body(body)
        });
        self.close();
    }

    pub(super) fn class(&mut self, class: &ox::Class) {
        self.open(
            "Declaration::Class",
            class.span,
            Some(
                class
                    .id
                    .as_ref()
                    .map(|id| id.name.to_string())
                    .unwrap_or_default(),
            ),
        );
        self.decorators(&class.decorators);
        // `class A<T>`: AIM keeps the list as the bytes between the angle brackets, so one
        // `Type` leaf (first entry's start to last entry's end) is the record it can pair with
        // -- the same shape a function's type parameters already use.
        if let Some(parameters) = class.type_parameters.as_deref() {
            let spans: Vec<oxc_span::Span> = parameters
                .params
                .iter()
                .map(|parameter| parameter.span)
                .collect();
            self.type_list("type_parameters", &spans);
        }
        if class.super_type_arguments.is_some() {
            self.skip("class heritage type arguments (`class A extends B<T>`)");
        }
        self.slot_opt("extends", class.super_class.as_ref(), |this, extends| {
            this.expr(extends)
        });
        // `implements A, B<T>`: AIM keeps the clause's source bytes from the first entry to
        // the last, which is the single `Type` leaf the AIM walk emits for the same slot.
        if !class.implements.is_empty() {
            let spans: Vec<oxc_span::Span> = class
                .implements
                .iter()
                .map(|implementation| implementation.span)
                .collect();
            self.type_list("implements", &spans);
        }
        self.members(&class.body.body);
        self.close();
    }

    /// A class body, minus the members the lowering drops.
    ///
    /// `[k: string]: T` is a type-only member: `lower_class_element` returns `None` for it, so
    /// AIM's member list skips it and the mirror has to skip it before numbering as well.
    pub(super) fn members(&mut self, elements: &[ox::ClassElement]) {
        let mut index = 0u32;
        for element in elements {
            if matches!(element, ox::ClassElement::TSIndexSignature(_)) {
                continue;
            }
            self.path.push(Seg::item("members", index));
            self.element(element);
            self.path.pop();
            index += 1;
        }
    }

    pub(super) fn interface(&mut self, interface: &ox::TSInterfaceDeclaration) {
        self.open(
            "Declaration::Interface",
            interface.span,
            Some(interface.id.name.to_string()),
        );
        self.type_parameters(interface.type_parameters.as_deref());
        self.list("extends", &interface.extends, |this, heritage| {
            this.ty_from_span(heritage.span)
        });
        self.list("members", &interface.body.body, |this, signature| {
            this.signature(signature)
        });
        self.close();
    }

    /// One interface member: `TSSignature` -> the `aim::ClassElement` family that holds it.
    pub(super) fn signature(&mut self, signature: &ox::TSSignature) {
        match signature {
            ox::TSSignature::TSPropertySignature(property) => {
                // `TSSignature` has no `decorators` field: an interface member cannot carry one.
                self.open(
                    "ClassElement::Property",
                    property.span,
                    Some(self.member_key(&property.key)),
                );
                self.ty_slot("type_annotation", property.type_annotation.as_deref());
                self.close();
            }
            ox::TSSignature::TSMethodSignature(method) => {
                self.open(
                    "ClassElement::Method",
                    method.span,
                    Some(self.member_key(&method.key)),
                );
                self.type_parameters(method.type_parameters.as_deref());
                self.params(&method.params);
                self.ty_slot("return_type", method.return_type.as_deref());
                self.close();
            }
            ox::TSSignature::TSIndexSignature(index) => self.index_signature(&index.span, index),
            ox::TSSignature::TSCallSignatureDeclaration(call) => {
                self.open("ClassElement::CallSignature", call.span, None);
                self.params(&call.params);
                self.ty_slot("return_type", call.return_type.as_deref());
                self.close();
            }
            ox::TSSignature::TSConstructSignatureDeclaration(construct) => {
                self.open("ClassElement::ConstructSignature", construct.span, None);
                self.params(&construct.params);
                self.ty_slot("return_type", construct.return_type.as_deref());
                self.close();
            }
        }
    }

    pub(super) fn index_signature(&mut self, span: &oxc_span::Span, index: &ox::TSIndexSignature) {
        self.open("ClassElement::IndexSignature", *span, None);
        // AIM keeps exactly one `Parameter`; oxc's is `parameters[0]` (`TSIndexSignatureName`).
        let name = index.parameters.first();
        self.slot("parameter", |this| {
            this.open(
                "Parameter",
                name.map(|name| name.span).unwrap_or(*span),
                None,
            );
            if let Some(name) = name {
                this.slot("type_annotation", |this| {
                    this.ty_annotation(&name.type_annotation)
                });
            }
            this.close();
        });
        self.slot("type_annotation", |this| {
            this.ty_annotation(&index.type_annotation)
        });
        self.close();
    }

    pub(super) fn element(&mut self, element: &ox::ClassElement) {
        match element {
            ox::ClassElement::StaticBlock(block) => {
                self.open("ClassElement::StaticBlock", block.span, None);
                self.stmts(&block.body);
                self.close();
            }
            ox::ClassElement::MethodDefinition(method) => {
                self.open(
                    "ClassElement::Method",
                    method.span,
                    Some(self.member_key(&method.key)),
                );
                self.decorators(&method.decorators);
                // `m<T>()`: the same one-leaf pairing a function's list gets.
                if let Some(parameters) = method.value.type_parameters.as_deref() {
                    let spans: Vec<oxc_span::Span> = parameters
                        .params
                        .iter()
                        .map(|parameter| parameter.span)
                        .collect();
                    self.type_list("type_parameters", &spans);
                }
                self.params(&method.value.params);
                self.ty_slot_with_facts("return_type", method.value.return_type.as_deref(), None);
                self.slot_opt("body", method.value.body.as_ref(), |this, body| {
                    this.function_body(body)
                });
                self.close();
            }
            ox::ClassElement::PropertyDefinition(property) => {
                self.open(
                    "ClassElement::Property",
                    property.span,
                    Some(self.member_key(&property.key)),
                );
                self.decorators(&property.decorators);
                let field_type = self.field_type_of(property.type_annotation.as_deref());
                self.ty_slot_with_facts(
                    "type_annotation",
                    property.type_annotation.as_deref(),
                    field_type,
                );
                self.slot_opt("init", property.value.as_ref(), |this, init| {
                    this.expr(init)
                });
                self.close();
            }
            ox::ClassElement::AccessorProperty(accessor) => {
                self.open(
                    "ClassElement::Accessor",
                    accessor.span,
                    Some(self.member_key(&accessor.key)),
                );
                self.decorators(&accessor.decorators);
                let field_type = self.field_type_of(accessor.type_annotation.as_deref());
                self.ty_slot_with_facts(
                    "type_annotation",
                    accessor.type_annotation.as_deref(),
                    field_type,
                );
                // `accessor x = v`: `aim::AccessorProperty` has no `value` field.
                if accessor.value.is_some() {
                    self.skip("accessor initializer (`accessor x = v`)");
                }
                self.close();
            }
            ox::ClassElement::TSIndexSignature(index) => self.index_signature(&index.span, index),
        }
    }

    pub(super) fn params(&mut self, params: &ox::FormalParameters) {
        let mut index = 0u32;
        for item in &params.items {
            self.path.push(Seg::item("params", index));
            self.param(&item.pattern, item.span);
            self.path.pop();
            index += 1;
        }
        if let Some(rest) = &params.rest {
            self.path.push(Seg::item("params", index));
            self.param(&rest.argument, rest.span);
            self.path.pop();
        }
    }

    /// One formal parameter, flattened the way `frontend::declaration.rs::
    /// lower_parameter_pattern` flattens it: the annotation and the default are lifted onto
    /// the parameter, the binding is the pattern the assignment wraps.
    pub(super) fn param(&mut self, pattern: &ox::BindingPattern, span: oxc_span::Span) {
        let annotation: Option<&ox::TSTypeAnnotation> =
            pattern
                .type_annotation
                .as_deref()
                .or_else(|| match &pattern.kind {
                    ox::BindingPatternKind::AssignmentPattern(assignment) => {
                        assignment.left.type_annotation.as_deref()
                    }
                    _ => None,
                });
        let default = match &pattern.kind {
            ox::BindingPatternKind::AssignmentPattern(assignment) => Some(&assignment.right),
            _ => None,
        };
        let binding = match &pattern.kind {
            ox::BindingPatternKind::AssignmentPattern(assignment) => &assignment.left,
            _ => pattern,
        };
        self.open("Parameter", span, None);
        self.ty_slot_with_facts("type_annotation", annotation, None);
        self.slot("binding", |this| this.pattern(binding));
        self.slot_opt("default", default, |this, default| this.expr(default));
        self.close();
    }

    // -- module declarations ----------------------------------------------

    pub(super) fn module(&mut self, module: &ox::ModuleDeclaration) {
        match module {
            ox::ModuleDeclaration::ImportDeclaration(import) => {
                for _ in import.specifiers.iter().flat_map(|list| list.iter()) {
                    self.skip("import specifier");
                }
                self.leaf(
                    "Module::Import",
                    import.span,
                    Some(import.source.value.to_string()),
                )
            }
            ox::ModuleDeclaration::ExportNamedDeclaration(export) => {
                for _ in &export.specifiers {
                    self.skip("export specifier");
                }
                self.open("Module::ExportNamed", export.span, None);
                self.slot_opt(
                    "declaration",
                    export.declaration.as_ref(),
                    |this, declaration| this.decl(declaration),
                );
                self.close();
            }
            ox::ModuleDeclaration::ExportDefaultDeclaration(export) => {
                self.open("Module::ExportDefault", export.span, None);
                self.slot("declaration", |this| match &export.declaration {
                    ox::ExportDefaultDeclarationKind::FunctionDeclaration(function) => {
                        this.function_declaration(function)
                    }
                    ox::ExportDefaultDeclarationKind::ClassDeclaration(class) => this.class(class),
                    ox::ExportDefaultDeclarationKind::TSInterfaceDeclaration(interface) => {
                        this.interface(interface)
                    }
                    other => this.expr(other.to_expression()),
                });
                self.close();
            }
            ox::ModuleDeclaration::ExportAllDeclaration(export) => self.leaf(
                "Module::ExportAll",
                export.span,
                Some(export.source.value.to_string()),
            ),
            ox::ModuleDeclaration::TSExportAssignment(assignment) => {
                self.open("Module::TsExportAssignment", assignment.span, None);
                self.slot("expression", |this| this.expr(&assignment.expression));
                self.close();
            }
            ox::ModuleDeclaration::TSNamespaceExportDeclaration(export) => self.leaf(
                "Module::TsNamespaceExport",
                export.span,
                Some(export.id.name.to_string()),
            ),
        }
    }

    pub(super) fn namespace(&mut self, module: &ox::TSModuleDeclaration) {
        self.open(
            "Declaration::Namespace",
            module.span,
            Some(self.module_name(&module.id)),
        );
        match &module.body {
            Some(ox::TSModuleDeclarationBody::TSModuleBlock(block)) => self.stmts(&block.body),
            // `namespace A.B {}` nests: the inner declaration becomes the single statement.
            Some(ox::TSModuleDeclarationBody::TSModuleDeclaration(inner)) => {
                self.path.push(Seg::item("statements", 0));
                self.namespace(inner);
                self.path.pop();
            }
            None => {}
        }
        self.close();
    }
}

/// A statement that lowers to nothing: `interface`, `type`, and the `export` forms that wrap
/// them. Kept beside [`SrcWalk::stmts`], which is its only caller.
fn is_type_only_statement(statement: &ox::Statement) -> bool {
    fn type_only(declaration: &ox::Declaration) -> bool {
        matches!(
            declaration,
            ox::Declaration::TSTypeAliasDeclaration(_) | ox::Declaration::TSInterfaceDeclaration(_)
        )
    }
    if let Some(declaration) = statement.as_declaration() {
        return type_only(declaration);
    }
    if let Some(module) = statement.as_module_declaration() {
        return match module {
            ox::ModuleDeclaration::ExportNamedDeclaration(export) => {
                export.declaration.as_ref().is_some_and(type_only)
            }
            ox::ModuleDeclaration::ExportDefaultDeclaration(export) => matches!(
                export.declaration,
                ox::ExportDefaultDeclarationKind::TSInterfaceDeclaration(_)
            ),
            _ => false,
        };
    }
    false
}

/// The leftmost identifiers of every `TSQualifiedName` inside one type, first occurrence kept,
/// source order.
///
/// `A.B.C` is a left-nested chain and only its leftmost identifier is marked as a reference
/// (`parser/parserImpl.cpp:1207-1218`); a plain `TSTypeReference` / `TSTypeQuery` marks none,
/// which is why a bare name contributes nothing. An import type's qualifier is the one chain
/// the parser does not mark (`:700-716`), so it is skipped here.
fn qualified_roots(ty: &ox::TSType) -> Vec<String> {
    struct Roots(Vec<String>);

    impl<'a> oxc_ast_visit::Visit<'a> for Roots {
        fn visit_ts_qualified_name(&mut self, it: &ox::TSQualifiedName<'a>) {
            let mut left = &it.left;
            loop {
                match left {
                    ox::TSTypeName::IdentifierReference(identifier) => {
                        let name = identifier.name.to_string();
                        if !self.0.iter().any(|seen| seen == &name) {
                            self.0.push(name);
                        }
                        break;
                    }
                    ox::TSTypeName::QualifiedName(inner) => left = &inner.left,
                }
            }
            oxc_ast_visit::walk::walk_ts_qualified_name(self, it);
        }

        fn visit_ts_import_type(&mut self, it: &ox::TSImportType<'a>) {
            // The qualifier carries no reference mark, but the argument and the type
            // arguments can carry chains.
            self.visit_ts_type(&it.argument);
            if let Some(arguments) = &it.type_arguments {
                self.visit_ts_type_parameter_instantiation(arguments);
            }
        }
    }

    let mut roots = Roots(Vec::new());
    oxc_ast_visit::Visit::visit_ts_type(&mut roots, ty);
    roots.0
}
