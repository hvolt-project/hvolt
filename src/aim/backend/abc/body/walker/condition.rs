use super::*;

impl<'a> Walker<'a> {
    // -- conditions -----------------------------------------------------------

    /// `TryStatement::Compile` (`ir/statements/tryStatement.cpp:130-142`), one arm per shape:
    ///
    /// * `catch` only -- `CompileTryCatch` (`:115-128`): one `TryContext`, whose label set is
    ///   the whole try block and whose handler is the catch clause;
    /// * `finally` only -- `CompileTryFinally` (`:90-113`): an outer `TryContext` carrying the
    ///   finalizer-run register plus an inner one whose handler rethrows
    ///   (`pg->EmitThrow`, `:107`);
    /// * both -- `CompileTryCatchFinally` (`:63-88`): the same two contexts, with the catch
    ///   clause as the inner handler.
    ///
    /// `PandaGen::SortCatchTables` orders the emitted table by depth, deepest first
    /// (`compiler/core/pandagen.cpp:2191-2195`), so the inner table is recorded before the
    /// outer one.
    pub(super) fn try_statement(
        &mut self,
        statement: &aim::TryStatement,
    ) -> Result<(), &'static str> {
        self.features.try_statement = true;
        if statement.handler.is_none() && statement.finalizer.is_none() {
            return Err("try");
        }
        self.try_depth += 1;
        // `TryContext tryCtx(pg, this)` (`ir/statements/tryStatement.cpp:96`) lives while the
        // protected region and the handler compile, so a `return` in either runs the
        // finalizer (`TryContext::AbortContext`, `compiler/core/dynamicContext.cpp:238-247`).
        if let Some(finalizer) = &statement.finalizer {
            self.open_finalizers.push((finalizer.clone(), false));
        }
        let result = if let Some(finalizer) = &statement.finalizer {
            self.try_with_finalizer(statement, finalizer)
        } else {
            self.try_with_catch(statement)
        };
        if statement.finalizer.is_some() {
            self.open_finalizers.pop();
        }
        self.try_depth -= 1;
        result
    }

    /// `CompileTryCatch` (`ir/statements/tryStatement.cpp:115-128`).
    pub(super) fn try_with_catch(
        &mut self,
        statement: &aim::TryStatement,
    ) -> Result<(), &'static str> {
        let try_begin = self.label();
        let try_end = self.label();
        let handler_begin = self.label();
        let handler_end = self.label();
        self.place(try_begin);
        self.try_block(&statement.block)?;
        self.place(try_end);
        self.try_blocks
            .push((try_begin, try_end, handler_begin, handler_end));
        // `pg->Branch(this, labelSet.CatchEnd())`.
        self.branch(handler_end)?;
        self.place(handler_begin);
        let handler = statement.handler.as_ref().ok_or("try")?;
        self.catch_clause(handler)?;
        self.place(handler_end);
        Ok(())
    }

    /// `CompileTryFinally` (`ir/statements/tryStatement.cpp:90-113`) and
    /// `CompileTryCatchFinally` (`:63-88`), whose inner handler is the catch clause instead of
    /// the rethrow.
    pub(super) fn try_with_finalizer(
        &mut self,
        statement: &aim::TryStatement,
        finalizer: &aim::Block,
    ) -> Result<(), &'static str> {
        // `TryContext::InitFinalizer` (`compiler/core/dynamicContext.cpp:200-210`): the
        // finalizer-run register starts as `undefined`, before the try region opens.
        let finalizer_run = self.alloc()?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(finalizer_run)])?;
        let outer_try_begin = self.label();
        let outer_try_end = self.label();
        let outer_catch_begin = self.label();
        let outer_catch_end = self.label();
        self.place(outer_try_begin);
        // The inner `TryContext(pg, this, false)` (`:70`, `:97`): no finalizer machinery of its
        // own, so its label set is the try block and the handler alone.
        let inner_try_begin = self.label();
        let inner_try_end = self.label();
        let inner_catch_begin = self.label();
        let inner_catch_end = self.label();
        self.place(inner_try_begin);
        self.try_block(&statement.block)?;
        self.place(inner_try_end);
        self.try_blocks.push((
            inner_try_begin,
            inner_try_end,
            inner_catch_begin,
            inner_catch_end,
        ));
        self.branch(inner_catch_end)?;
        self.place(inner_catch_begin);
        match &statement.handler {
            Some(handler) => self.catch_clause(handler)?,
            // `pg->EmitThrow(this)` (`:107`).
            None => self.emit("throw", OP_PREF_NONE, &[])?,
        }
        self.place(inner_catch_end);
        // `pg->SetLabel(this, labelSet.TryEnd())`: the outer region ends where the inner
        // handler ends, which is why the two labels share a pc.
        self.place(outer_try_end);
        self.compile_finally(
            finalizer,
            finalizer_run,
            outer_try_begin,
            outer_try_end,
            outer_catch_begin,
            outer_catch_end,
        )
    }

    /// `TryStatement::CompileFinally` (`ir/statements/tryStatement.cpp:40-61`).
    pub(super) fn compile_finally(
        &mut self,
        finalizer: &aim::Block,
        finalizer_run: u32,
        outer_try_begin: usize,
        outer_try_end: usize,
        outer_catch_begin: usize,
        outer_catch_end: usize,
    ) -> Result<(), &'static str> {
        // `compiler::RegScope rs(pg)` + `compiler::VReg exception = pg->AllocReg()` (`:42-43`).
        let base = self.enter();
        let exception = self.alloc()?;
        // `pg->StoreConst(this, exception, Constant::JS_HOLE)`.
        self.emit("ldhole", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(exception)])?;
        self.branch(outer_catch_end)?;
        self.place(outer_catch_begin);
        // `pg->StoreAccumulator(this, exception)`: the exception the runtime left behind.
        self.emit("sta", OP_V_8, &[Operand::Reg(exception)])?;
        self.place(outer_catch_end);
        self.try_blocks.push((
            outer_try_begin,
            outer_try_end,
            outer_catch_begin,
            outer_catch_end,
        ));
        let done = self.label();
        // `pg->BranchIfNotUndefined(this, label)` from the finalizer-run register: the finalizer
        // runs once per abort site, guarded by that register (`:52-57`).
        self.emit("lda", OP_V_8, &[Operand::Reg(finalizer_run)])?;
        self.branch_if_not_undefined(done)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(finalizer_run)])?;
        // `tryCtx->EmitFinalizer()` (`compiler/core/dynamicContext.cpp:238-247`):
        // `FinallyBlock()->Compile(pg)` is `BlockStatement::Compile`, i.e. a `LocalRegScope`
        // around the block's statements (`ir/statements/blockStatement.cpp:42-53`). This
        // context is marked `inFinalizer_` while its block compiles, so a `return` inside it
        // cannot re-enter the same finalizer (`compiler/core/dynamicContext.h:232`).
        let top = self.open_finalizers.len().checked_sub(1);
        if let Some(index) = top {
            self.open_finalizers[index].1 = true;
        }
        let emitted = self.try_block(finalizer);
        if let Some(index) = top {
            self.open_finalizers[index].1 = false;
        }
        if let Err(reason) = emitted {
            self.exit(base);
            return Err(reason);
        }
        self.place(done);
        self.emit("lda", OP_V_8, &[Operand::Reg(exception)])?;
        self.emit_rethrow()?;
        self.exit(base);
        Ok(())
    }

    /// `ControlFlowChangeReturn`'s finalizer pass (`compiler/core/pandagen.cpp:887-900`):
    /// every open `TryContext`'s `AbortContext` compiles its finalizer, innermost first
    /// (`compiler/core/dynamicContext.cpp:238-247`). A context already inside its own
    /// finalizer is skipped (`inFinalizer_`, `compiler/core/dynamicContext.h:232`).
    pub(super) fn emit_open_finalizers(&mut self) -> Result<(), &'static str> {
        for index in (0..self.open_finalizers.len()).rev() {
            if self.open_finalizers[index].1 {
                continue;
            }
            let block = self.open_finalizers[index].0.clone();
            self.open_finalizers[index].1 = true;
            let result = self.try_block(&block);
            if let Some(entry) = self.open_finalizers.get_mut(index) {
                entry.1 = false;
            }
            result?;
        }
        Ok(())
    }

    /// `BlockStatement::Compile` for the protected block (`ir/statements/blockStatement.cpp:42-53`):
    /// a `LocalRegScope` for the block's own bindings, then its statements. It is not a
    /// `CompileSourceBlock`, so it emits no directive prologue.
    pub(super) fn try_block(&mut self, block: &aim::Block) -> Result<(), &'static str> {
        let names = lexical_locals(&block.statements)?;
        let base = self.enter();
        for (name, assignable) in &names {
            let _ = self.declare(name, *assignable)?;
        }
        let result = self.statements(&block.statements);
        self.exit(base);
        result
    }

    /// `CatchClause::Compile` (`ir/base/catchClause.cpp:43-56`): a `LocalRegScope` for the
    /// parameter scope -- the exception arrives in the accumulator, so the parameter's
    /// `LReference::SetValue()` is its store -- then the body's own scope.
    pub(super) fn catch_clause(&mut self, clause: &aim::CatchClause) -> Result<(), &'static str> {
        let param_base = self.enter();
        let result = (|| -> Result<(), &'static str> {
            if let Some(binding) = &clause.binding {
                let aim::BindingPattern::Identifier(name) = binding else {
                    return Err("catch-pattern");
                };
                let register = self.declare(name, true)?.ok_or("catch-parameter")?;
                self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            }
            let names = lexical_locals(&clause.body.statements)?;
            let body_base = self.enter();
            for (name, assignable) in &names {
                let _ = self.declare(name, *assignable)?;
            }
            let body = self.statements(&clause.body.statements);
            self.exit(body_base);
            body
        })();
        self.exit(param_base);
        result
    }

    /// `PandaGen::BranchIfNotUndefined` (`compiler/core/pandagen.cpp:1161-1169`): the value is
    /// parked, `undefined` loaded, `eq` compared against the parked value and `jeqz` taken, so
    /// the branch is followed when the value was **not** `undefined`.
    pub(super) fn branch_if_not_undefined(&mut self, target: usize) -> Result<(), &'static str> {
        let base = self.enter();
        let tmp = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(tmp)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit("eq", OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(tmp)])?;
        self.emit("jeqz", OP_IMM_8, &[Operand::Label(target)])?;
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::EmitRethrow` (`compiler/core/pandagen.cpp:1221-1241`): rethrow the saved
    /// exception unless it is the hole, which the catch-all handler writes when the try region
    /// completed normally.
    pub(super) fn emit_rethrow(&mut self) -> Result<(), &'static str> {
        let base = self.enter();
        let skip_throw = self.label();
        let exception = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(exception)])?;
        let hole = self.alloc()?;
        self.emit("ldhole", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(hole)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(exception)])?;
        self.emit(
            "noteq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(hole)],
        )?;
        self.emit("jeqz", OP_IMM_8, &[Operand::Label(skip_throw)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(exception)])?;
        self.emit("throw", OP_PREF_NONE, &[])?;
        self.place(skip_throw);
        self.exit(base);
        Ok(())
    }

    /// `Condition::Compile` (`compiler/base/condition.cpp`): compile an expression so that
    /// control jumps to `false_label` when it is falsy.
    ///
    /// The comparison case is why this is not just `expression() + branch_if_false()`: the
    /// producer merges the comparison into a compare instruction with the left operand in a
    /// register, then tests the accumulator with `jeqz`.
    ///
    /// A parenthesised test is unwrapped first: `es2panda`'s parser keeps no parenthesis node
    /// at all, so `Condition::Compile` sees the logical or comparison expression directly and
    /// its register-free logical cases apply. Without the unwrap a parenthesised `a && b`
    /// would fall through to `expression()`, which compiles the value form and spends a
    /// register on the left operand, making `num_vregs` one too large.
    pub(super) fn condition(
        &mut self,
        expression: &aim::Expression,
        false_label: usize,
    ) -> Result<(), &'static str> {
        let mut expression = expression;
        while let aim::Expression::Parenthesized(parenthesized) = expression {
            expression = &parenthesized.expression;
        }
        match expression {
            aim::Expression::Binary(binary) => {
                if let Some(mnemonic) = compare_opcode(&binary.operator) {
                    let base = self.enter();
                    let lhs = self.alloc()?;
                    self.expression(&binary.left)?;
                    self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
                    self.expression(&binary.right)?;
                    self.emit(
                        mnemonic,
                        OP_IMM_8_V_8,
                        &[Operand::Imm(0), Operand::Reg(lhs)],
                    )?;
                    self.emit("jeqz", "op_imm_8", &[Operand::Label(false_label)])?;
                    self.exit(base);
                    return Ok(());
                }
                match binary.operator.as_str() {
                    "&&" => {
                        self.features.logical = true;
                        self.expression(&binary.left)?;
                        self.branch_if_false(false_label)?;
                        self.expression(&binary.right)?;
                        self.branch_if_false(false_label)?;
                        return Ok(());
                    }
                    "||" => {
                        self.features.logical = true;
                        let end = self.label();
                        self.expression(&binary.left)?;
                        self.branch_if_true(end)?;
                        self.expression(&binary.right)?;
                        self.branch_if_false(false_label)?;
                        self.place(end);
                        return Ok(());
                    }
                    _ => {}
                }
            }
            aim::Expression::Logical(logical) => {
                self.features.logical = true;
                match logical.operator.as_str() {
                    "&&" => {
                        self.expression(&logical.left)?;
                        self.branch_if_false(false_label)?;
                        self.expression(&logical.right)?;
                        self.branch_if_false(false_label)?;
                        return Ok(());
                    }
                    "||" => {
                        let end = self.label();
                        self.expression(&logical.left)?;
                        self.branch_if_true(end)?;
                        self.expression(&logical.right)?;
                        self.branch_if_false(false_label)?;
                        self.place(end);
                        return Ok(());
                    }
                    _ => return Err("logical"),
                }
            }
            aim::Expression::Unary(unary) if unary.operator == "!" => {
                self.expression(&unary.argument)?;
                self.negate()?;
                self.branch_if_false(false_label)?;
                return Ok(());
            }
            _ => {}
        }
        self.expression(expression)?;
        self.branch_if_false(false_label)
    }

    /// `PandaGen::Negate`: `istrue`-branch, `ldtrue`, jump over, `ldfalse`.
    pub(super) fn negate(&mut self) -> Result<(), &'static str> {
        let false_label = self.label();
        let end_label = self.label();
        self.branch_if_true(false_label)?;
        self.emit("ldtrue", OP_NONE, &[])?;
        self.branch(end_label)?;
        self.place(false_label);
        self.emit("ldfalse", OP_NONE, &[])?;
        self.place(end_label);
        Ok(())
    }
}
