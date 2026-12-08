use super::*;

impl<'a> Walker<'a> {
    // -- statements -----------------------------------------------------------

    pub(super) fn statements(&mut self, statements: &[aim::Statement]) -> Result<(), &'static str> {
        for statement in statements {
            self.statement(statement)?;
        }
        Ok(())
    }

    pub(super) fn statement(&mut self, statement: &aim::Statement) -> Result<(), &'static str> {
        self.push_span(stmt_span(statement));
        let result = self.statement_inner(statement);
        self.pop_span();
        result
    }

    fn statement_inner(&mut self, statement: &aim::Statement) -> Result<(), &'static str> {
        use aim::Statement::*;
        match statement {
            Empty(_) => Ok(()),
            Expression(statement) => self.expression(&statement.expression),
            Return(statement) => self.return_statement(statement),
            Declaration(aim::Declaration::Variable(declaration)) => {
                self.variable_declaration(declaration)
            }
            Declaration(aim::Declaration::Class(class)) => self.class_declaration(class),
            // The transformer turns the declaration into a statement of its own
            // (`parser/transformer/transformer.cpp:2080-2100`): the module body calls the
            // function the enum body is filed as.
            Declaration(aim::Declaration::Enum(declaration)) if self.module => {
                self.enum_declaration(declaration)
            }
            // `FunctionDeclaration::Compile` is empty (`ir/statements/functionDeclaration.cpp:916`):
            // the binding is created by the hoist at entry, not by a statement.
            Declaration(aim::Declaration::Function(_)) if self.module => Ok(()),
            // `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`): the
            // declaration becomes `let Ns;` plus the IIFE call.
            Declaration(aim::Declaration::Namespace(namespace)) if self.module => {
                self.namespace_declaration(namespace)
            }
            ModuleDeclaration(module) if self.module => self.module_declaration(module),
            // A TypeScript-only declaration emits no code -- at module scope or in a body: the
            // binding is the binder's (`ModuleScope::AddBinding`'s `AddTSBinding` arm,
            // `binder/scope.cpp:782-793` files it under `#` + name) and no instruction ever
            // names it, while the register it takes is the record's business
            // (`record.rs::module_scope_slots`).
            Declaration(aim::Declaration::Interface(_) | aim::Declaration::TypeAlias(_)) => Ok(()),
            // The transitional carrier for a statement AIM has no node for: also no code at
            // module scope.
            #[expect(deprecated)]
            PendingDeclaration(_) if self.module => Ok(()),
            Block(block) => self.nested_block(block),
            If(statement) => self.if_statement(statement),
            While(statement) => self.while_statement(statement),
            DoWhile(statement) => self.do_while_statement(statement),
            For(statement) => self.for_statement(statement),
            Switch(statement) => self.switch_statement(statement),
            Break(statement) => self.break_statement(statement),
            Continue(statement) => self.continue_statement(statement),
            Try(statement) => self.try_statement(statement),
            Throw(statement) => {
                self.features.throw_statement = true;
                self.expression(&statement.argument)?;
                self.emit("throw", OP_PREF_NONE, &[])
            }
            other => Err(statement_reason(other)),
        }
    }

    /// `ReturnStatement::Compile`.
    pub(super) fn return_statement(
        &mut self,
        statement: &aim::ReturnStatement,
    ) -> Result<(), &'static str> {
        match &statement.argument {
            None => {
                // `ReturnStatement::Compile` with no argument loads `undefined` as the
                // return value (`ir/statements/returnStatement.cpp:49-56`) and then hands the
                // return to `FunctionBuilder::ImplicitReturn`, whose own
                // `LoadConst(JS_UNDEFINED)` (`compiler/function/functionBuilder.cpp:40-62`) is
                // the **second** one: a bare `return;` compiles to
                // `ldundefined; ldundefined; returnundefined`, not to one load.
                self.emit("ldundefined", OP_NONE, &[])?;
                // `CheckControlFlowChange` parks the value while every open context's
                // finalizer runs (`compiler/core/pandagen.cpp:887-900`), the same pair the
                // explicit-return arm below emits.
                if self.try_depth > 0 {
                    let base = self.enter();
                    let result = self.alloc()?;
                    self.emit("sta", OP_V_8, &[Operand::Reg(result)])?;
                    // `ControlFlowChangeReturn` (`compiler/core/pandagen.cpp:887-900`) runs
                    // every open context: a `try` with a finalizer compiles that block here
                    // (`TryContext::AbortContext` -> `EmitFinalizer`,
                    // `compiler/core/dynamicContext.cpp:238-247`).
                    self.emit_open_finalizers()?;
                    self.emit("lda", OP_V_8, &[Operand::Reg(result)])?;
                    self.exit(base);
                }
                self.tail()
            }
            Some(expression) => {
                self.expression(expression)?;
                // `ReturnStatement::Compile`'s control-flow arm
                // (`ir/statements/returnStatement.cpp:49-56`): an enclosing `TryContext`
                // makes `CheckControlFlowChange()` true, so the value is parked in a
                // `RegScope` register while `ControlFlowChangeReturn` runs every open
                // context's finalizer -- which is empty when the `try` has no `finally`
                // block, and is why the pair shows up for a plain `try`/`catch` too.
                if self.try_depth > 0 {
                    let base = self.enter();
                    let result = self.alloc()?;
                    self.emit("sta", OP_V_8, &[Operand::Reg(result)])?;
                    // See the argument-less arm above: every open finalizer runs while the
                    // value is parked (`ControlFlowChangeReturn`, `:887-900`).
                    self.emit_open_finalizers()?;
                    self.emit("lda", OP_V_8, &[Operand::Reg(result)])?;
                    self.exit(base);
                }
                // `FunctionBuilder::ExplicitReturn` -> `DirectReturn`
                // (`compiler/function/functionBuilder.cpp:34-38`, `:75-78`), which for an
                // `async` function resolves the coroutine first
                // (`compiler/function/asyncFunctionBuilder.cpp:24-32`).
                if self.is_async {
                    return self.async_return();
                }
                self.notify_concurrent()?;
                self.emit("return", OP_NONE, &[])
            }
        }
    }

    /// `VariableDeclaration::Compile` + `VariableDeclarator::Compile`.
    ///
    /// The register is not allocated here: the scope that owns the name allocated it at
    /// entry, in name order, exactly as the producer's `LocalRegScope` does.
    pub(super) fn variable_declaration(
        &mut self,
        declaration: &aim::VariableDeclaration,
    ) -> Result<(), &'static str> {
        if declaration.is_declare {
            return Err("declare");
        }
        for declarator in &declaration.declarations {
            let aim::BindingPattern::Identifier(name) = &declarator.binding else {
                return Err("variable-pattern");
            };
            // In the module scope a captured `let`/`const` is a lexical-env slot, and the
            // declaration's store is the same `lref.SetValue()` path as a class's.
            if self.lookup(name).is_none()
                && self.module_slot_of(name).is_none()
                && self
                    .own_slot_at(name, Some(declarator.span.start))
                    .is_none()
                && self.sendable_slot_of(name).is_none()
                && !self.local_module_vars.contains_key(name)
            {
                return Err("identifier");
            }
            match (&declarator.init, &declaration.kind) {
                (Some(init), _) => {
                    self.expression(init)?;
                }
                (None, aim::VariableKind::Var) => {
                    // The hoisting store at function entry already wrote `undefined`.
                    continue;
                }
                (None, aim::VariableKind::Let) => {
                    self.emit("ldundefined", OP_NONE, &[])?;
                }
                (None, _) => return Err("variable-without-initializer"),
            }
            self.store_declaration_name_at(name, Some(declarator.span.start))?;
        }
        Ok(())
    }

    /// `BlockStatement::Compile`: the block's own bindings get registers at entry.
    pub(super) fn nested_block(&mut self, block: &aim::Block) -> Result<(), &'static str> {
        let names = lexical_locals(&block.statements)?;
        let base = self.enter();
        for (name, assignable) in &names {
            let _ = self.declare(name, *assignable)?;
        }
        let result = self
            .directives(&block.directives)
            .and_then(|()| self.statements(&block.statements));
        self.exit(base);
        result
    }

    /// `IfStatement::Compile`.
    ///
    /// Without an `else` the test branches straight to the end of the consequent; with one,
    /// the consequent gets a `jmp` over the alternate.
    pub(super) fn if_statement(
        &mut self,
        statement: &aim::IfStatement,
    ) -> Result<(), &'static str> {
        self.features.if_statement = true;
        let consequent_end = self.label();
        let mut statement_end = consequent_end;
        self.condition(&statement.test, consequent_end)?;
        self.statement(&statement.consequent)?;
        if let Some(alternate) = &statement.alternate {
            statement_end = self.label();
            self.branch(statement_end)?;
            self.place(consequent_end);
            self.statement(alternate)?;
        }
        self.place(statement_end);
        Ok(())
    }

    /// `WhileStatement::Compile`.
    pub(super) fn while_statement(
        &mut self,
        statement: &aim::WhileStatement,
    ) -> Result<(), &'static str> {
        self.features.while_statement = true;
        // `LabelTarget(pg)`: the first label is the break target, the second the continue one.
        let brk = self.label();
        let cont = self.label();
        self.place(cont);
        self.condition(&statement.test, brk)?;
        self.breaks.push(brk);
        self.continues.push(cont);
        let result = self.statement(&statement.body);
        self.breaks.pop();
        self.continues.pop();
        result?;
        self.branch(cont)?;
        self.place(brk);
        Ok(())
    }

    /// `DoWhileStatement::Compile`.
    pub(super) fn do_while_statement(
        &mut self,
        statement: &aim::DoWhileStatement,
    ) -> Result<(), &'static str> {
        self.features.do_while = true;
        let start = self.label();
        let brk = self.label();
        let cont = self.label();
        self.place(start);
        self.breaks.push(brk);
        self.continues.push(cont);
        let result = self.statement(&statement.body);
        self.breaks.pop();
        self.continues.pop();
        result?;
        self.place(cont);
        self.condition(&statement.test, brk)?;
        self.branch(start)?;
        self.place(brk);
        Ok(())
    }

    /// `ForUpdateStatement::Compile`.
    ///
    /// The producer opens *two* register scopes over the loop's own scope: the
    /// `LocalRegScope loopRegScope(pg, scope_)` at the top, and the one inside
    /// `LoopEnvScope` (`compiler/core/envScope.h:97-110`, whose `VariableEnvScope` holds a
    /// `LocalRegScope regScope_`). Both bind the loop's `let`/`const` names, so the register
    /// that ends up in use is the second one and the first is dead — reproduced here because
    /// it is part of `num_vregs`.
    pub(super) fn for_statement(
        &mut self,
        statement: &aim::ForStatement,
    ) -> Result<(), &'static str> {
        self.features.for_statement = true;
        let mut names = Vec::new();
        if let Some(aim::ForInit::VariableDeclaration(declaration)) = &statement.init {
            names = declaration_bindings(declaration)?;
            names.sort_by(|left, right| left.0.cmp(&right.0));
        }
        let outer = self.enter();
        for (name, assignable) in &names {
            let _ = self.declare(name, *assignable)?;
        }
        let brk = self.label();
        let cont = self.label();
        let inner = self.enter();
        for (name, assignable) in &names {
            let _ = self.declare(name, *assignable)?;
        }
        if let Some(init) = &statement.init {
            match init {
                aim::ForInit::VariableDeclaration(declaration) => {
                    self.variable_declaration(declaration)?
                }
                aim::ForInit::Expression(expression) => self.expression(expression)?,
            }
        }
        let start = self.label();
        self.place(start);
        if let Some(test) = &statement.test {
            self.condition(test, brk)?;
        }
        self.breaks.push(brk);
        self.continues.push(cont);
        let result = self.statement(&statement.body);
        self.breaks.pop();
        self.continues.pop();
        result?;
        self.place(cont);
        // `LoopEnvScope::CopyPerIterationCtx` is a no-op unless the loop scope needs a lexical
        // environment, which needs a closure over the loop variable — a body this walker can
        // reach never has one, because a function expression degrades the body first.
        if let Some(update) = &statement.update {
            self.expression(update)?;
        }
        self.branch(start)?;
        self.place(brk);
        self.exit(inner);
        self.exit(outer);
        Ok(())
    }

    /// `SwitchStatement::Compile`.
    ///
    /// The producer has no jump table: it compares the tag with each case's test in source
    /// order (`SwitchBuilder::JumpIfCase`, `compiler/core/switchBuilder.cpp`), each comparison
    /// being `strictnoteq 0x0, v_tag; jeqz <case label>`.
    pub(super) fn switch_statement(
        &mut self,
        statement: &aim::SwitchStatement,
    ) -> Result<(), &'static str> {
        self.features.switch_statement = true;
        let end = self.label();
        let mut case_labels = Vec::with_capacity(statement.cases.len());
        for _ in &statement.cases {
            case_labels.push(self.label());
        }
        // `CompileTagOfSwitch`: the discriminant goes to the accumulator and is stored.
        let tag = self.alloc()?;
        self.expression(&statement.discriminant)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(tag)])?;
        // `LocalRegScope lrs(pg, scope_)`: the switch body's own `let`/`const`.
        let mut names = Vec::new();
        for case in &statement.cases {
            names.extend(lexical_locals(&case.statements)?);
        }
        names.sort_by(|left, right| left.0.cmp(&right.0));
        let base = self.enter();
        for (name, assignable) in &names {
            let _ = self.declare(name, *assignable)?;
        }
        // `if (cases_.size() == 0) return;`
        if statement.cases.is_empty() {
            self.exit(base);
            self.place(end);
            return Ok(());
        }
        let mut default_index = 0usize;
        for (index, case) in statement.cases.iter().enumerate() {
            match &case.test {
                None => default_index = index,
                Some(test) => {
                    self.expression(test)?;
                    self.emit(
                        "strictnoteq",
                        OP_IMM_8_V_8,
                        &[Operand::Imm(0), Operand::Reg(tag)],
                    )?;
                    self.emit("jeqz", "op_imm_8", &[Operand::Label(case_labels[index])])?;
                }
            }
        }
        if statement.cases[default_index].test.is_none() {
            self.branch(case_labels[default_index])?;
        } else {
            self.branch(end)?;
        }
        self.breaks.push(end);
        for (index, case) in statement.cases.iter().enumerate() {
            self.place(case_labels[index]);
            let result = self.statements(&case.statements);
            if result.is_err() {
                self.breaks.pop();
                self.exit(base);
                return result;
            }
        }
        self.breaks.pop();
        self.exit(base);
        self.place(end);
        Ok(())
    }

    /// `BreakStatement::Compile` with no label: the innermost breakable construct.
    pub(super) fn break_statement(
        &mut self,
        statement: &aim::BreakStatement,
    ) -> Result<(), &'static str> {
        if self.try_depth > 0 {
            // `ControlFlowChangeBreak` runs every open context's finalizer before it jumps
            // (`compiler/core/pandagen.cpp:845-872`); this batch only emits the empty form.
            return Err("try-break");
        }
        if statement.label.is_some() {
            return Err("labeled-break");
        }
        let target = *self.breaks.last().ok_or("break-outside-loop")?;
        self.branch(target)
    }

    /// `ContinueStatement::Compile` with no label: the innermost loop's continue label.
    pub(super) fn continue_statement(
        &mut self,
        statement: &aim::ContinueStatement,
    ) -> Result<(), &'static str> {
        if self.try_depth > 0 {
            return Err("try-continue");
        }
        if statement.label.is_some() {
            return Err("labeled-continue");
        }
        let target = *self.continues.last().ok_or("continue-outside-loop")?;
        self.branch(target)
    }
}
