//! The AIM half of the walk: one node in, one record out, with the span checks done on the
//! way down (see [`AimWalk::check`]).
//!
//! The expression families live in [`super::walk_aim_expr`]; the split is by node family,
//! not by concern, so the shared state stays in one `impl` per file and both halves are
//! ordinary `impl` blocks on the same type.

use crate::aim::node as aim;
use crate::aim::span::AimSpan;

use super::exemptions::{prefix_attached, zero_span_exempt};
use super::record::{Bad, Rec, Walked};
use super::render::{render, Seg};

// ---------------------------------------------------------------------------
// Walking AIM
// ---------------------------------------------------------------------------

/// Walks an [`aim::AimFile`] once, checking every span and recording every node.
///
/// The span checks are done **here**, on entry, while the parent chain is still on the stack
/// — that is what makes the containment check exact instead of a second traversal.
pub(super) struct AimWalk<'a> {
    pub(super) source: &'a str,
    pub(super) path: Vec<Seg>,
    /// The spans of the nodes currently open, innermost last.
    pub(super) frames: Vec<(AimSpan, &'static str)>,
    pub(super) out: Walked,
}

impl<'a> AimWalk<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self {
            source,
            path: Vec::new(),
            frames: Vec::new(),
            out: Walked::new(),
        }
    }

    /// Walk the file and hand back what the walk found.
    pub(super) fn walk(mut self, file: &aim::AimFile) -> Walked {
        self.file(file);
        self.out
    }

    // -- span checking -----------------------------------------------------

    /// Check one node's span against the source and against its parent, then make it the
    /// frame its children are checked against.
    pub(super) fn check(&mut self, kind: &'static str, span: AimSpan) -> AimSpan {
        self.out.nodes += 1;
        let (start, end) = (span.start, span.end);
        let source_len = self.source.len() as u32;

        if start > end {
            self.bad(kind, span, format!("start {start} > end {end}"));
            return self.whole_source();
        }
        if end > source_len {
            self.bad(
                kind,
                span,
                format!("end {end} past the source's {source_len} bytes"),
            );
            return self.whole_source();
        }
        if start == 0 && end == 0 {
            if zero_span_exempt(kind) {
                // A node `ets2aim` built: no source position to be inside of, so it does not
                // constrain its children either.
                *self.out.exempt.entry(kind).or_default() += 1;
                return self.whole_source();
            }
            self.bad(
                kind,
                span,
                "0..0 span with no entry in ZERO_SPAN_EXEMPT".to_string(),
            );
            return self.whole_source();
        }
        if let Some((parent, parent_kind)) = self.frames.last().copied() {
            if !(parent.start <= start && end <= parent.end) {
                if prefix_attached(kind) && end <= parent.start {
                    // Attachment, not containment: see `PREFIX_ATTACHED`.
                    *self.out.attached.entry(kind).or_default() += 1;
                } else {
                    self.bad(
                        kind,
                        span,
                        format!(
                            "not inside its parent {parent_kind} {}..{}",
                            parent.start, parent.end
                        ),
                    );
                }
            }
        }
        span
    }

    pub(super) fn whole_source(&self) -> AimSpan {
        AimSpan::new(0, self.source.len() as u32)
    }

    pub(super) fn bad(&mut self, kind: &'static str, span: AimSpan, what: String) {
        self.out.bad.push(Bad {
            path: render(&self.path),
            kind,
            span: (span.start, span.end),
            what,
        });
    }

    // -- record plumbing ---------------------------------------------------

    /// Open a node: check its span, optionally record it, and push it as the containment
    /// frame for its children. Every `open` needs exactly one [`Self::close`].
    pub(super) fn open(&mut self, kind: &'static str, span: AimSpan, key: Option<String>) {
        let frame = self.check(kind, span);
        self.push(kind, Some((span.start, span.end)), key);
        self.frames.push((frame, kind));
    }

    pub(super) fn close(&mut self) {
        self.frames.pop();
    }

    /// A node with no children.
    pub(super) fn leaf(&mut self, kind: &'static str, span: AimSpan, key: Option<String>) {
        self.open(kind, span, key);
        self.close();
    }

    /// A node whose AIM shape is a bare name, so it has no span to check.
    pub(super) fn leaf_spanless(&mut self, kind: &'static str, key: Option<String>) {
        self.out.nodes += 1;
        self.push(kind, None, key);
    }

    pub(super) fn push(
        &mut self,
        kind: &'static str,
        span: Option<(u32, u32)>,
        key: Option<String>,
    ) {
        self.out.recs.push(Rec {
            path: self.path.clone(),
            kind,
            span,
            key,
        });
    }

    /// Descend into one named slot.
    pub(super) fn slot<R>(&mut self, role: &'static str, f: impl FnOnce(&mut Self) -> R) -> R {
        self.path.push(Seg::slot(role));
        let out = f(self);
        self.path.pop();
        out
    }

    /// Descend into an optional slot.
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

    /// Descend into a list, one indexed slot per element.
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

    /// Descend into a list of optional elements (`[a, , b]`, `{ a, ...rest }`).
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

    // -- the tree ----------------------------------------------------------

    /// The whole file.
    ///
    /// `components` comes from `ets2aim`, never from `frontend::lower_program`, so the `.ts`
    /// corpus has none. Asserted rather than skipped: if a fixture ever grows one, the walker
    /// has to cover it instead of quietly leaving it out of all three groups.
    pub(super) fn file(&mut self, file: &aim::AimFile) {
        let file_span = AimSpan::new(0, self.source.len() as u32);
        assert!(
            file.components.is_empty(),
            "the .ts corpus lowered a component ({} of them) — AimWalk has to cover \
             `AimFile::components`, which only `ets2aim` fills",
            file.components.len()
        );
        for directive in &file.directives {
            self.leaf("Directive", file_span, Some(directive.clone()));
        }
        self.list("statements", &file.statements, |this, stmt| this.stmt(stmt));
    }

    pub(super) fn stmts(&mut self, statements: &[aim::Statement]) {
        self.list("statements", statements, |this, stmt| this.stmt(stmt));
    }

    pub(super) fn block(&mut self, block: &aim::Block) {
        self.open("Block", block.span, None);
        // 指令序言是 `Block` 自己的字段，不是语句：`oxc` 把它从 `FunctionBody.statements`
        // 里单独拎出来，AIM 也照这个形状存（`Block.directives`），镜像侧在
        // `walk_src::function_body` 发同一族记录。不补这一条，重建拼错的序言在 gate 里看不见。
        for directive in &block.directives {
            self.leaf("Directive", block.span, Some(directive.clone()));
        }
        self.stmts(&block.statements);
        self.close();
    }

    pub(super) fn stmt(&mut self, stmt: &aim::Statement) {
        use aim::Statement as S;
        match stmt {
            S::Block(block) => {
                self.open("Statement::Block", block.span, None);
                self.stmts(&block.statements);
                self.close();
            }
            S::Break(s) => self.leaf("Statement::Break", s.span, s.label.clone()),
            S::Continue(s) => self.leaf("Statement::Continue", s.span, s.label.clone()),
            S::Debugger(s) => self.leaf("Statement::Debugger", s.span, None),
            S::DoWhile(s) => {
                self.open("Statement::DoWhile", s.span, None);
                self.slot("body", |this| this.stmt(&s.body));
                self.slot("test", |this| this.expr(&s.test));
                self.close();
            }
            S::Empty(s) => self.leaf("Statement::Empty", s.span, None),
            S::Expression(s) => {
                self.open("Statement::Expression", s.span, None);
                self.slot("expression", |this| this.expr(&s.expression));
                self.close();
            }
            S::ForIn(s) => {
                self.open("Statement::ForIn", s.span, None);
                self.slot("left", |this| this.for_target(&s.left));
                self.slot("right", |this| this.expr(&s.right));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::ForOf(s) => {
                self.open("Statement::ForOf", s.span, None);
                self.slot("left", |this| this.for_target(&s.left));
                self.slot("right", |this| this.expr(&s.right));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::For(s) => {
                self.open("Statement::For", s.span, None);
                self.slot_opt("init", s.init.as_ref(), |this, init| this.for_init(init));
                self.slot_opt("test", s.test.as_ref(), |this, test| this.expr(test));
                self.slot_opt("update", s.update.as_ref(), |this, update| {
                    this.expr(update)
                });
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::If(s) => {
                self.open("Statement::If", s.span, None);
                self.slot("test", |this| this.expr(&s.test));
                self.slot("consequent", |this| this.stmt(&s.consequent));
                self.slot_opt("alternate", s.alternate.as_deref(), |this, alternate| {
                    this.stmt(alternate)
                });
                self.close();
            }
            S::Labeled(s) => {
                self.open("Statement::Labeled", s.span, Some(s.label.clone()));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::Return(s) => {
                self.open("Statement::Return", s.span, None);
                self.slot_opt("argument", s.argument.as_ref(), |this, argument| {
                    this.expr(argument)
                });
                self.close();
            }
            S::Switch(s) => {
                self.open("Statement::Switch", s.span, None);
                self.slot("discriminant", |this| this.expr(&s.discriminant));
                self.list("cases", &s.cases, |this, case| {
                    this.open("Statement::SwitchCase", case.span, None);
                    this.slot_opt("test", case.test.as_ref(), |this, test| this.expr(test));
                    this.stmts(&case.statements);
                    this.close();
                });
                self.close();
            }
            S::Throw(s) => {
                self.open("Statement::Throw", s.span, None);
                self.slot("argument", |this| this.expr(&s.argument));
                self.close();
            }
            S::Try(s) => {
                self.open("Statement::Try", s.span, None);
                self.slot("block", |this| this.block(&s.block));
                self.slot_opt("handler", s.handler.as_ref(), |this, handler| {
                    this.open("Statement::CatchClause", handler.span, None);
                    this.slot_opt("binding", handler.binding.as_ref(), |this, binding| {
                        this.pattern(binding)
                    });
                    this.ty_slot("type_annotation", &handler.type_facts, None);
                    this.slot("body", |this| this.block(&handler.body));
                    this.close();
                });
                self.slot_opt("finalizer", s.finalizer.as_ref(), |this, finalizer| {
                    this.block(finalizer)
                });
                self.close();
            }
            S::While(s) => {
                self.open("Statement::While", s.span, None);
                self.slot("test", |this| this.expr(&s.test));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            S::With(s) => {
                self.open("Statement::With", s.span, None);
                self.slot("object", |this| this.expr(&s.object));
                self.slot("body", |this| this.stmt(&s.body));
                self.close();
            }
            // `Statement::Declaration` / `Statement::ModuleDeclaration` are AIM's names for
            // oxc's *inherited* statement variants: one node each, not a wrapper plus a node.
            // The declaration is what gets the record, exactly as on the oxc side.
            S::Declaration(declaration) => self.decl(declaration),
            S::ModuleDeclaration(module) => self.module(module),
            // 过渡实现：AIM 还没有 `interface` / `type` 的节点，这条语句只以原文存在。
            // 这是 `walk_src::stmts` 里同一条 `Statement::Raw` 记录的另一半：同一族名、同一
            // span、没有子节点、不带 key（原文就是源码本身，对着自己的拷贝比较没有意义）。
            #[expect(deprecated)]
            S::PendingDeclaration(pending) => self.leaf("Statement::Raw", pending.span, None),
        }
    }

    pub(super) fn for_init(&mut self, init: &aim::ForInit) {
        match init {
            aim::ForInit::VariableDeclaration(declaration) => {
                self.variable_declaration(declaration)
            }
            aim::ForInit::Expression(expression) => self.expr(expression),
        }
    }

    pub(super) fn for_target(&mut self, target: &aim::ForTarget) {
        match target {
            aim::ForTarget::VariableDeclaration(declaration) => {
                self.variable_declaration(declaration)
            }
            aim::ForTarget::Assignment(expression) => self.expr(expression),
            aim::ForTarget::Pattern(pattern) => self.pattern(pattern),
        }
    }

    // -- declarations ------------------------------------------------------

    pub(super) fn decl(&mut self, decl: &aim::Declaration) {
        use aim::Declaration as D;
        match decl {
            D::Variable(declaration) => self.variable_declaration(declaration),
            D::Using(declaration) => {
                self.open("Declaration::Using", declaration.span, None);
                self.list("declarations", &declaration.declarations, |this, item| {
                    this.declarator(item)
                });
                self.close();
            }
            D::Function(function) => {
                self.open(
                    "Declaration::Function",
                    function.span,
                    Some(function.name.clone()),
                );
                self.decorators(&function.decorators);
                self.params(&function.params);
                self.ty_slot("return_type", &function.return_type_facts, None);
                self.slot_opt("body", function.body.as_ref(), |this, body| {
                    this.block(body)
                });
                self.close();
            }
            D::Class(class) => self.class(class),
            D::Enum(enumeration) => {
                self.open(
                    "Declaration::Enum",
                    enumeration.span,
                    Some(enumeration.name.clone()),
                );
                self.list("members", &enumeration.members, |this, member| {
                    this.open(
                        "Declaration::EnumMember",
                        member.span,
                        Some(member.name.clone()),
                    );
                    this.slot_opt("init", member.init.as_ref(), |this, init| this.expr(init));
                    this.close();
                });
                self.close();
            }
            D::Namespace(namespace) => {
                self.open(
                    "Declaration::Namespace",
                    namespace.span,
                    Some(namespace.name.clone()),
                );
                self.stmts(&namespace.body);
                self.close();
            }
        }
    }

    /// `var`/`let`/`const` — the one declaration shape that also occurs outside a statement
    /// (`for (let i = 0;;)`, `for (const x of xs)`).
    pub(super) fn variable_declaration(&mut self, declaration: &aim::VariableDeclaration) {
        self.open("Declaration::Variable", declaration.span, None);
        self.list("declarations", &declaration.declarations, |this, item| {
            this.declarator(item)
        });
        self.close();
    }

    pub(super) fn declarator(&mut self, declarator: &aim::VariableDeclarator) {
        self.open("Declaration::Declarator", declarator.span, None);
        self.ty_slot("type_annotation", &declarator.type_facts, None);
        self.slot("binding", |this| this.pattern(&declarator.binding));
        self.slot_opt("init", declarator.init.as_ref(), |this, init| {
            this.expr(init)
        });
        self.close();
    }

    pub(super) fn class(&mut self, class: &aim::ClassDeclaration) {
        self.open("Declaration::Class", class.span, Some(class.name.clone()));
        self.decorators(&class.decorators);
        self.slot_opt("extends", class.extends.as_ref(), |this, extends| {
            this.expr(extends)
        });
        self.elements(&class.members);
        self.close();
    }

    pub(super) fn elements(&mut self, elements: &[aim::ClassElement]) {
        self.list("members", elements, |this, element| this.element(element));
    }

    pub(super) fn element(&mut self, element: &aim::ClassElement) {
        use aim::ClassElement as E;
        match element {
            E::StaticBlock(block) => {
                self.open("ClassElement::StaticBlock", block.span, None);
                self.stmts(&block.body);
                self.close();
            }
            E::Method(method) => {
                self.open(
                    "ClassElement::Method",
                    method.span,
                    Some(method.key.clone()),
                );
                self.decorators(&method.decorators);
                self.params(&method.params);
                self.ty_slot("return_type", &method.return_type_facts, None);
                self.slot_opt("body", method.body.as_ref(), |this, body| this.block(body));
                self.close();
            }
            E::Property(property) => {
                self.open(
                    "ClassElement::Property",
                    property.span,
                    Some(property.key.clone()),
                );
                self.decorators(&property.decorators);
                self.ty_slot(
                    "type_annotation",
                    &property.type_facts,
                    Some(property.field_type),
                );
                self.slot_opt("init", property.init.as_ref(), |this, init| this.expr(init));
                self.close();
            }
            E::Accessor(accessor) => {
                self.open(
                    "ClassElement::Accessor",
                    accessor.span,
                    Some(accessor.key.clone()),
                );
                self.decorators(&accessor.decorators);
                self.ty_slot(
                    "type_annotation",
                    &accessor.type_facts,
                    Some(accessor.field_type),
                );
                self.close();
            }
        }
    }

    pub(super) fn params(&mut self, params: &[aim::Parameter]) {
        self.list("params", params, |this, parameter| {
            this.open("Parameter", parameter.span, None);
            // A rest parameter's span is the `...rest` element's, which is inside the parent
            // — no special case needed for containment.
            this.ty_slot("type_annotation", &parameter.type_facts, None);
            this.slot("binding", |this| this.pattern(&parameter.binding));
            this.slot_opt("default", parameter.default.as_ref(), |this, default| {
                this.expr(default)
            });
            this.close();
        });
    }

    /// `@Entry` / `@Component({…})`: AIM keeps the name and the arguments as expressions, so
    /// the arguments are compared like any other expression list; the callee's *shape*
    /// (`@ns.Dec` vs `@Dec`) survives only as the name's source text.
    pub(super) fn decorators(&mut self, decorators: &[aim::Decorator]) {
        self.list("decorators", decorators, |this, decorator| {
            this.open("Decorator", decorator.span, Some(decorator.name.clone()));
            this.list("arguments", &decorator.arguments, |this, argument| {
                this.expr(argument)
            });
            this.close();
        });
    }

    /// One type slot's projection record, emitted only where the position carries a type.
    ///
    /// S9-3 deleted the type nodes: AIM keeps no `Type` leaf and no annotation span, so a type
    /// slot is one `TypeFacts` record against the oxc walk's same record
    /// (`S9-DESIGN.md` section 3.3). The record is a projection, not a node, so it carries no
    /// span to check.
    pub(super) fn ty_slot(
        &mut self,
        role: &'static str,
        facts: &aim::TypeFacts,
        field_type: Option<aim::FieldType>,
    ) {
        if facts.descriptor.is_none() {
            return;
        }
        self.slot(role, |this| {
            // `TypeFacts::spelling` is gone (PR batch): the slot records the projection only.
            // The source-side `Type` leaf for this slot is not emitted any more either
            // (`walk_src`), so group 2 still counts one record per side.
            if facts.descriptor.is_some() {
                let key = super::record::encode_type_facts(facts, field_type);
                this.leaf_spanless("TypeFacts", Some(key));
            }
        });
    }

    // -- bindings ----------------------------------------------------------

    /// A binding pattern. Not part of the counted families: AIM's binding shape (name pairs,
    /// `Member` for a target, `String` for a rest name) is a flattening of oxc's
    /// `BindingProperty` / `AssignmentPattern` / `BindingRestElement` wrappers, so the
    /// wrapper nodes have no counterpart. Spans are still checked; the embedded *values*
    /// (a destructuring default) are still recorded.
    pub(super) fn pattern(&mut self, pattern: &aim::BindingPattern) {
        match pattern {
            aim::BindingPattern::Identifier(name) => {
                self.leaf_spanless("Binding::Identifier", Some(name.clone()))
            }
            aim::BindingPattern::Object(binding) => {
                self.open("Binding::Object", binding.span, None);
                // `properties` is `(key, binding)` pairs: the key is a name, the binding is
                // the child. Same path on the oxc side, where it is `properties[i].value`.
                self.list("properties", &binding.properties, |this, (_, value)| {
                    this.pattern(value)
                });
                self.close();
            }
            aim::BindingPattern::Array(binding) => {
                self.open("Binding::Array", binding.span, None);
                self.list_opt("elements", &binding.elements, |this, element| {
                    this.pattern(element)
                });
                self.close();
            }
            aim::BindingPattern::Assignment(assignment) => {
                self.open("Binding::Assignment", assignment.span, None);
                self.slot("left", |this| this.pattern(&assignment.left));
                self.slot("right", |this| this.expr(&assignment.right));
                self.close();
            }
            // `[a.b] = xs`: AIM wraps a member target in a `Member` variant that has no span
            // and no node of its own, so the expression is the record — which is exactly what
            // the oxc side has in a target position.
            aim::BindingPattern::Member(expression) => self.expr(expression),
        }
    }

    // -- module declarations ----------------------------------------------

    pub(super) fn module(&mut self, module: &aim::ModuleDeclaration) {
        use aim::ModuleDeclaration as M;
        match module {
            M::Import(import) => {
                self.leaf("Module::Import", import.span, Some(import.source.clone()))
            }
            M::ExportNamed(export) => {
                self.open("Module::ExportNamed", export.span, None);
                self.slot_opt(
                    "declaration",
                    export.declaration.as_deref(),
                    |this, declaration| this.decl(declaration),
                );
                self.close();
            }
            M::ExportDefault(export) => {
                self.open("Module::ExportDefault", export.span, None);
                self.slot("declaration", |this| match &export.declaration {
                    aim::ExportDefaultDeclarationKind::Function(function) => {
                        this.open(
                            "Declaration::Function",
                            function.span,
                            Some(function.name.clone()),
                        );
                        this.decorators(&function.decorators);
                        this.params(&function.params);
                        this.ty_slot("return_type", &function.return_type_facts, None);
                        this.slot_opt("body", function.body.as_ref(), |this, body| {
                            this.block(body)
                        });
                        this.close();
                    }
                    aim::ExportDefaultDeclarationKind::Class(class) => this.class(class),
                    aim::ExportDefaultDeclarationKind::Expression(expression) => {
                        this.expr(expression)
                    }
                });
                self.close();
            }
            M::ExportAll(export) => self.leaf(
                "Module::ExportAll",
                export.span,
                Some(export.source.clone()),
            ),
            M::TsExportAssignment(assignment) => {
                self.open("Module::TsExportAssignment", assignment.span, None);
                self.slot("expression", |this| this.expr(&assignment.expression));
                self.close();
            }
            M::TsNamespaceExport(export) => self.leaf(
                "Module::TsNamespaceExport",
                export.span,
                Some(export.name.clone()),
            ),
        }
    }
}
