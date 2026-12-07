use super::*;

/// `Binder::MANDATORY_PARAM_FUNC_REG` (`binder/binder.h:176`): the register the mandatory
/// `4funcObj` parameter lives in. `GeneratorFunctionBuilder::Prepare` reads it as
/// `FunctionReg(node)` for `creategeneratorobj`
/// (`compiler/function/generatorFunctionBuilder.cpp:26-31`).
const MANDATORY_PARAM_FUNC_REG: u32 = 0;

impl<'a> Walker<'a> {
    // -- bodies ---------------------------------------------------------------

    /// The directive prologue's statements.
    ///
    /// The parser does not model a directive as a separate node: at the top of every statement
    /// list it parses a leading string literal as an ordinary `ExpressionStatement`
    /// (`parser/statementParser.cpp:942-966`, `ParseDirective`), so the producer compiles
    /// `"use sendable"` exactly like any other string expression: `StringLiteral::Compile` ->
    /// `PandaGen::LoadAccumulatorString` (`compiler/core/pandagen.cpp:728-732`), i.e.
    /// `lda.str <string-id>`. The reference bodies carry it verbatim -- `fixtures/sendable`
    /// `#~@0=#Point` opens with `lda.str "use sendable"` after the parameter copies.
    ///
    /// The text emitted is the one AIM stores, which is the parser's `Directive.directive`
    /// (the characters inside the quotes with their escapes untouched,
    /// `frontend/statement.rs`). For a directive written without escapes -- the only spelling
    /// this corpus has -- it is the same `StringView` the producer cooks.
    pub(super) fn directives(&mut self, directives: &[String]) -> Result<(), &'static str> {
        for directive in directives {
            self.emit(
                "lda.str",
                OP_ID_16,
                &[Operand::Symbol(IdRef::Text(directive.clone()))],
            )?;
        }
        Ok(())
    }

    /// `PandaGen::NotifyConcurrentResult` (`compiler/core/pandagen.cpp:1493-1497`): a
    /// `callruntime.notifyconcurrentresult` only for a concurrent function, i.e. one whose
    /// directive prologue says `"use concurrent"`.
    pub(super) fn notify_concurrent(&mut self) -> Result<(), &'static str> {
        if !self.concurrent {
            return Ok(());
        }
        self.emit("callruntime.notifyconcurrentresult", OP_PREF_NONE, &[])
    }

    /// Walk a function body. The label names the strongest construct for the readings.
    pub(in crate::aim::backend::abc::body) fn body(
        &mut self,
        block: &aim::Block,
        moved: &[(&str, &aim::Expression)],
    ) -> Result<&'static str, &'static str> {
        // `UpdateForReturnIns` walks every return up to the `ScriptFunction` and takes its
        // `Range().end` (`compiler/core/emitter/emitter.cpp:181-196`); the body block's span
        // ends at the same closing brace. Carry it for the writer's return line/column.
        self.function_end = block.span.end;
        // The function scope's bindings, in name order (`std::map`), exactly as
        // `FunctionRegScope` walks them.
        let mut lexical: Vec<(String, bool)> = Vec::new();
        let mut hoisted: Vec<String> = Vec::new();
        collect_function_scope_locals(&block.statements, true, &mut lexical, &mut hoisted)?;
        let mut locals: Vec<(String, bool)> = lexical;
        for name in &hoisted {
            if self.params.contains(name) {
                // `var x` where `x` is a parameter is the parameter's own variable:
                // `HoistVar` skips it and `BindVReg` is not called for it again.
                continue;
            }
            if !locals.iter().any(|(local, _)| local == name) {
                locals.push((name.clone(), true));
            }
        }
        locals.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, assignable) in &locals {
            if self.own_slot(name).is_some() {
                // `FunctionRegScope` runs `AllocReg`/`BindVReg` only for a local that is not
                // `LexicalBound()` (`compiler/core/regScope.cpp:104-112`). A captured local
                // therefore consumes **no** register, which shifts every later local down.
                self.own_assignable.insert(name.clone(), *assignable);
                continue;
            }
            let register = self.alloc()?;
            self.scopes[0].push((name.clone(), register, *assignable));
        }
        // `Hoisting::Hoist` runs here, before the first source statement: one
        // `ldundefined; sta v` per hoisted `var`, in `Bindings()` order. It runs **before**
        // `FunctionBuilder::funcObj_` is allocated: `FunctionInit` is called after the whole
        // `FunctionRegScope` constructor, whose last step is `Hoisting::Hoist`
        // (`compiler/core/function.cpp:277-296`, `compiler/core/regScope.cpp:88-125`,
        // `compiler/core/pandagen.cpp:214-222`), so the hoist's temporaries come from the
        // register after the locals and the function object takes the one after the hoist.
        for (name, _) in &locals {
            if !hoisted.contains(name) {
                continue;
            }
            if let Some((slot, _)) = self.own_slot(name) {
                // `Hoisting::HoistVar` stores `undefined` through the binding's `LReference`,
                // which is `ExpandStoreLexVar(..., isDecl=true)` for a lexical binding: no
                // pre-read, then `StoreLexicalVar(node, 0, slot, local)`
                // (`compiler/base/lexenv.cpp:100-152`, `compiler/core/pandagen.cpp:2090-2102`).
                self.emit("ldundefined", OP_NONE, &[])?;
                self.store_own_slot(slot)?;
                continue;
            }
            let register = self.lookup(name).ok_or("identifier")?;
            self.emit("ldundefined", OP_NONE, &[])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
        }
        // `FunctionBuilder::funcObj_` (`compiler/function/functionBuilder.cpp:24-27`), one
        // register, allocated by `PandaGen::FunctionInit` once the register scope has bound
        // the locals and run the hoist.
        // `CompileFunctionOrProgram` runs `CompileFunctionParameterDeclaration` **before**
        // `FunctionInit` creates the builder for a generator, and the builder's `funcObj_`
        // is allocated by `FunctionInit` (`compiler/core/function.cpp:274-286`,
        // `compiler/function/functionBuilder.cpp:24-27`), so a default's temporaries sit
        // below `funcObj_`. Plain and async functions declare theirs after the builder
        // exists (`:245-248`).
        if self.is_generator {
            self.parameter_defaults()?;
        }
        let function_object = self.alloc()?;
        self.function_object = Some(function_object);
        // `FunctionEnter` -> `GeneratorFunctionBuilder::Prepare` runs where
        // `AsyncFunctionBuilder::Prepare` does (`:241-243`).
        if self.is_generator {
            self.generator_enter()?;
        }
        // `FunctionEnter` -> `AsyncFunctionBuilder::Prepare` runs **before** the parameter
        // declarations for an async function: `CompileFunction` calls `pg->FunctionEnter()`
        // (`compiler/core/function.cpp:241-243`) and only then
        // `CompileFunctionParameterDeclaration` (`:245-248`). For a plain function the
        // declarations are the outer caller's job and `FunctionEnter` is a no-op, so only the
        // async arm is ordered here.
        if self.is_async {
            self.async_enter()?;
        }
        // `CompileFunctionParameterDeclaration` runs after `FunctionEnter` and before the
        // first statement (`compiler/core/function.cpp:245-248`, `:286-296`); a
        // generator's already ran, before `FunctionInit`.
        if !self.is_generator {
            self.parameter_defaults()?;
        }
        // The `@Concurrent` fact arrives on the header (`DirectiveFlags.concurrent`); the
        // reference injects the `"use concurrent"` prologue the mask took out of the source
        // (`build/ets/sendable.rs` `inject_concurrent`), so emit it here when the flag is set
        // and the body's own prologue does not already carry it.
        if self.sendable_directive
            && !block
                .directives
                .iter()
                .any(|directive| directive == "use sendable")
        {
            self.directives(&["use sendable".to_string()])?;
        }
        let prologue_concurrent = block
            .directives
            .iter()
            .any(|directive| directive == "use concurrent");
        if self.concurrent && !prologue_concurrent {
            self.directives(&["use concurrent".to_string()])?;
        }
        self.concurrent = self.concurrent || prologue_concurrent;
        self.directives(&block.directives)?;
        // `Transformer::VisitInstanceProperty` (`parser/transformer/transformer.cpp:670-735`)
        // rewrites every initialised instance property into a `this.<key> = <value>` statement
        // in the constructor body. AIM keeps the `.ts` shape -- the property list -- so the
        // statements are spliced here, where the body is walked.
        self.insert_moved_initializers(block, moved)?;
        // `CompileSourceBlock`: the implicit tail is omitted only when the last statement is
        // a `return`.
        if !matches!(block.statements.last(), Some(aim::Statement::Return(_))) {
            self.tail()?;
        }
        // `FunctionExit` -> `AsyncFunctionBuilder::CleanUp` closes the coroutine
        // (`compiler/core/function.cpp:300-304`, `asyncFunctionBuilder.cpp:53-73`).
        if self.is_async {
            self.async_exit()?;
        }
        // `FunctionExit` -> `GeneratorFunctionBuilder::CleanUp`
        // (`compiler/function/generatorFunctionBuilder.cpp:28-38`).
        if self.is_generator {
            self.generator_exit()?;
        }
        Ok(self.shape(block))
    }

    /// Splice the `this.<key> = <value>` statements `Transformer::VisitInstanceProperty`
    /// (`parser/transformer/transformer.cpp:670-735`) moves into a constructor body, then walk
    /// the body's own statement list.
    ///
    /// `GetInsertPosForConstructor` (`:606-636`) gives the position: after the directive
    /// prologue's string literals, and for a derived constructor after the first statement
    /// whose subtree carries the `super(...)` call. A derived constructor whose body never
    /// calls `super` cannot be positioned, so the body refuses instead of guessing.
    fn insert_moved_initializers(
        &mut self,
        block: &aim::Block,
        moved: &[(&str, &aim::Expression)],
    ) -> Result<(), &'static str> {
        if moved.is_empty() {
            return self.statements(&block.statements);
        }
        if self.constructor.is_none() {
            return Err("moved-initializer");
        }
        if self.constructor == Some(Constructor::Derived) {
            // `:625-633`: walk statements until one carries the `super(...)` call, and splice
            // right behind it.
            for (index, statement) in block.statements.iter().enumerate() {
                self.statement(statement)?;
                if self.saw_super_call {
                    self.spliced_initializers(moved)?;
                    return self.statements(&block.statements[index + 1..]);
                }
            }
            return Err("moved-initializer");
        }
        // `:621-623`: a base constructor splices right after the directive prologue.
        self.spliced_initializers(moved)?;
        self.statements(&block.statements)
    }

    /// One moved initialiser per field, in class-body order
    /// (`parser/transformer/transformer.cpp:704-732`): the producer's
    /// `this.<key> = <value>` assignment.
    fn spliced_initializers(
        &mut self,
        moved: &[(&str, &aim::Expression)],
    ) -> Result<(), &'static str> {
        for (key, value) in moved {
            self.field_initializer(key, value)?;
        }
        Ok(())
    }

    /// The statement list of a namespace IIFE, in the shape
    /// [`namespace_statements`] builds: the function-scope hoist first
    /// (`Hoisting::Hoist` iterates `scope->Bindings()`, a name-ordered map at
    /// `compiler/base/hoisting.cpp:107-128`), then the statements, then the implicit tail.
    ///
    /// A function declaration is not a statement the producer compiles -- `HoistFunction`
    /// defines it at entry and `FunctionDeclaration::Compile` is empty
    /// (`ir/statements/functionDeclaration.cpp:916`) -- so it is skipped here too.
    pub(in crate::aim::backend::abc::body) fn namespace_body(
        &mut self,
        statements: &[aim::Statement],
        members: &std::collections::HashMap<String, (usize, usize)>,
        // The names an exported member declaration bound before the transform replaced its
        // statement (`VisitExportNamedVariable`, `parser/transformer/transformer.cpp:1815-1847`).
        // The binder filed them in this function's scope, so each owns a register the emitted
        // body never touches (`FunctionRegScope`, `compiler/core/regScope.cpp:104-119`).
        replaced: &[(String, bool)],
    ) -> Result<(), &'static str> {
        let mut lexical: Vec<(String, bool)> = Vec::new();
        let mut hoisted: Vec<String> = Vec::new();
        // A member function declaration is hoisted (`Hoisting::HoistFunction`), not refused:
        // `collect_function_scope_locals` refuses it for a *generic* function body because
        // nothing would define it there, but this body's hoist below does.
        let without_functions: Vec<aim::Statement> = statements
            .iter()
            .filter(|statement| {
                !matches!(
                    statement,
                    aim::Statement::Declaration(aim::Declaration::Function(_))
                )
            })
            .cloned()
            .collect();
        collect_function_scope_locals(&without_functions, true, &mut lexical, &mut hoisted)?;
        for statement in statements {
            if let aim::Statement::Declaration(aim::Declaration::Function(function)) = statement {
                hoisted.push(function.name.clone());
            }
        }
        let mut locals: Vec<(String, bool)> = lexical;
        for name in &hoisted {
            if self.params.contains(name) {
                continue;
            }
            if !locals.iter().any(|(local, _)| local == name) {
                locals.push((name.clone(), true));
            }
        }
        // A binding whose declaration statement the transform replaced still occupies a
        // register: `Bindings()` (`std::map`, name order) is what `FunctionRegScope` walks, and
        // the rewritten declaration never stores it.
        for (name, assignable) in replaced {
            if self.params.contains(name) {
                continue;
            }
            if !locals.iter().any(|(local, _)| local == name) {
                locals.push((name.clone(), *assignable));
            }
        }
        locals.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, assignable) in &locals {
            if self.own_slot(name).is_some() {
                self.own_assignable.insert(name.clone(), *assignable);
                continue;
            }
            let register = self.alloc()?;
            self.scopes[0].push((name.clone(), register, *assignable));
        }
        for (name, _) in &locals {
            if !hoisted.contains(name) {
                continue;
            }
            if let Some((node, params)) = members.get(name) {
                let method = self
                    .context
                    .as_ref()
                    .and_then(|context| context.namespace_member(*node))
                    .ok_or("namespace")?;
                self.emit(
                    "definefunc",
                    OP_IMM1_8_ID_16_IMM2_8,
                    &[
                        Operand::Imm(0),
                        Operand::Symbol(IdRef::Method(method)),
                        Operand::Imm(*params as i64),
                    ],
                )?;
            } else {
                self.emit("ldundefined", OP_NONE, &[])?;
            }
            if let Some((slot, _)) = self.own_slot(name) {
                self.store_own_slot(slot)?;
            } else {
                let register = self.lookup(name).ok_or("identifier")?;
                self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            }
        }
        // `FunctionBuilder::funcObj_`, allocated by `FunctionInit` after the hoist
        // (`compiler/core/function.cpp:277-296`).
        let function_object = self.alloc()?;
        self.function_object = Some(function_object);
        for statement in statements {
            if matches!(
                statement,
                aim::Statement::Declaration(aim::Declaration::Function(_))
            ) {
                continue;
            }
            self.statement(statement)?;
        }
        self.tail()
    }

    /// `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`): a
    /// `let Ns;` declaration (`CreateVariableDeclarationForTSEnumOrTSModule`, `:2113-2117`)
    /// followed by the IIFE call the transformer builds (`CreateCallExpressionForTsModule`,
    /// `:2133-2180`).
    pub(super) fn namespace_declaration(
        &mut self,
        namespace: &aim::NamespaceDeclaration,
    ) -> Result<(), &'static str> {
        let name = namespace.name.clone();
        // `CreateVariableDeclarationForTSEnumOrTSModule`
        // (`parser/transformer/transformer.cpp:2099-2117`): the rewritten declaration is
        // `var Ns;` when it sits directly in the module body (`Scope()->Parent() == nullptr`)
        // and `let Ns;` otherwise. The `var` arm is already written by the module entry's
        // hoist (`Hoisting::HoistVar`, `compiler/base/hoisting.cpp:33-66`), so only the `let`
        // arm stores `undefined` here (`LoadConst(undefined)` plus the declaration store,
        // `LReference::SetValue` with `isDeclaration=true`).
        if !self.module_hoisted_vars.contains(&name) {
            self.emit("ldundefined", OP_NONE, &[])?;
            self.store_declaration_name(&name)?;
        }
        // `CallExpression::Compile` allocates the callee register first, then compiles the
        // one argument, then allocates its register (`callExpression.cpp:150-208`).
        let method = self
            .context
            .as_ref()
            .and_then(|context| context.namespace_method(&name))
            .ok_or("namespace")?;
        let base = self.enter();
        let callee = self.alloc()?;
        self.emit(
            "definefunc",
            OP_IMM1_8_ID_16_IMM2_8,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Method(method)),
                Operand::Imm(1),
            ],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(callee)])?;
        let argument = namespace_argument(&name, namespace.span);
        self.expression(&argument)?;
        let arg = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(arg)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(callee)])?;
        self.emit(
            "callarg1",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(arg)],
        )?;
        self.exit(base);
        Ok(())
    }

    /// The body of a closure whose source is a single **expression** (`(x) => x + 1`).
    ///
    /// `CompileFunction` compiles the expression and returns its value; there is no statement
    /// list and therefore no implicit `undefined` tail (`compiler/core/function.cpp:259-264`:
    /// `body->Compile(pg)` at `:260`, `pg->ExplicitReturn(decl)` at `:261`), and
    /// `FunctionBuilder::ExplicitReturn` is `DirectReturn`
    /// (`compiler/function/functionBuilder.cpp:76-79`).
    ///
    /// The entry work is the block body's without its statement scope: the function object
    /// takes one register after the parameters (`FunctionBuilder::funcObj_`,
    /// `compiler/function/functionBuilder.cpp:29`) and the parameters' default-value prologue
    /// runs before the expression (`CompileFunctionParameterDeclaration` at `:294`, definition
    /// `compiler/core/function.cpp:67-140`).
    pub(in crate::aim::backend::abc::body) fn expression_body(
        &mut self,
        expression: &aim::Expression,
    ) -> Result<(), &'static str> {
        let function_object = self.alloc()?;
        self.function_object = Some(function_object);
        // `CompileFunction`'s order is `FunctionEnter` then the parameter declarations for
        // an async function (`compiler/core/function.cpp:241-248`).
        if self.is_async {
            self.async_enter()?;
        }
        self.parameter_defaults()?;
        self.expression(expression)?;
        // `pg->ExplicitReturn(decl)` (`compiler/core/function.cpp:255-261`), which for an
        // `async` function is `AsyncFunctionBuilder::DirectReturn`.
        if self.is_async {
            self.async_return()?;
        } else {
            self.notify_concurrent()?;
            self.emit("return", OP_NONE, &[])?;
        }
        if self.is_async {
            self.async_exit()?;
        }
        Ok(())
    }

    /// The producer's implicit tail: `ldundefined; returnundefined`, or, for a constructor,
    /// `this` and a `return` (`FunctionBuilder::ImplicitReturn`,
    /// `compiler/function/functionBuilder.cpp:39-73`).
    pub(super) fn tail(&mut self) -> Result<(), &'static str> {
        if self.constructor.is_some() {
            return self.constructor_return();
        }
        // `GeneratorFunctionBuilder::ImplicitReturn`
        // (`compiler/function/generatorFunctionBuilder.cpp:50-55`): `LoadConst(UNDEFINED)`
        // then `DirectReturn`, a bare `return` (`:44-47`), not `returnundefined`.
        if self.is_generator {
            self.emit("ldundefined", OP_NONE, &[])?;
            return self.emit("return", OP_NONE, &[]);
        }
        // `AsyncFunctionBuilder::ImplicitReturn` (`asyncFunctionBuilder.cpp:34-39`): the
        // undefined value resolves the coroutine, there is no `returnundefined`.
        if self.is_async {
            self.emit("ldundefined", OP_NONE, &[])?;
            return self.async_return();
        }
        self.emit("ldundefined", OP_NONE, &[])?;
        self.notify_concurrent()?;
        self.emit("returnundefined", OP_NONE, &[])
    }

    /// `AsyncFunctionBuilder::DirectReturn` (`compiler/function/asyncFunctionBuilder.cpp:24-32`):
    /// the accumulator's value resolves the coroutine, then the frame returns.
    pub(super) fn async_return(&mut self) -> Result<(), &'static str> {
        let function_object = self.function_object.ok_or("async")?;
        self.emit(
            "asyncfunctionresolve",
            OP_V_8,
            &[Operand::Reg(function_object)],
        )?;
        self.notify_concurrent()?;
        self.emit("return", OP_NONE, &[])
    }

    /// `AsyncFunctionBuilder::Prepare` (`compiler/function/asyncFunctionBuilder.cpp:46-51`):
    /// `asyncfunctionenter`, the coroutine object into the builder's register, then the
    /// `TryBegin` label of the region the whole body runs inside (`CompileFunctionOrProgram`'s
    /// `TryContext`, `compiler/core/function.cpp:274-283`).
    pub(super) fn async_enter(&mut self) -> Result<(), &'static str> {
        let function_object = self.function_object.ok_or("async")?;
        let try_begin = self.label();
        self.emit("asyncfunctionenter", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(function_object)])?;
        self.place(try_begin);
        self.async_try = Some(try_begin);
        // The wrapper `TryContext` is the one-argument constructor
        // (`compiler/core/function.cpp:274-283`), whose `hasFinalizer_` stays `false`
        // (`compiler/core/dynamicContext.h:181-193`), so `CheckControlFlowChange`
        // (`compiler/core/pandagen.cpp:821-835`) does **not** fire for a return or a break in
        // an async body that has no `try` of its own. It therefore does not raise
        // `try_depth`; only a real `TryStatement` does.
        Ok(())
    }

    /// `AsyncFunctionBuilder::CleanUp` (`compiler/function/asyncFunctionBuilder.cpp:53-73`):
    /// the try region ends, the handler stores the exception and rejects the coroutine, and
    /// that handler is the catch-all the function's catch table points at.
    pub(super) fn async_exit(&mut self) -> Result<(), &'static str> {
        let try_begin = self.async_try.ok_or("async")?;
        let function_object = self.function_object.ok_or("async")?;
        let try_end = self.label();
        let handler_begin = self.label();
        let handler_end = self.label();
        self.place(try_end);
        // The handler begins where the protected range ends: the reference's catch table reads
        // `.catchall <try_begin>, <try_end>, <try_end>, <handler_end>`.
        self.place(handler_begin);
        let base = self.enter();
        let exception = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(exception)])?;
        self.emit(
            "asyncfunctionreject",
            OP_V_8,
            &[Operand::Reg(function_object)],
        )?;
        self.notify_concurrent()?;
        self.emit("return", OP_NONE, &[])?;
        self.exit(base);
        self.place(handler_end);
        self.try_blocks
            .push((try_begin, try_end, handler_begin, handler_end));
        Ok(())
    }

    /// `FunctionBuilder::ImplicitReturn` for a constructor: the accumulator holds `this`, and
    /// a derived constructor guards the return with a `throw.ifsupernotcorrectcall` inside a
    /// try block (`PandaGen::CheckIfSuperCorrectCallBeforeReturn`,
    /// `compiler/core/pandagen.cpp:1269-1277`), whose catch-all handler the producer appends
    /// after the body (`PandaGen::AddCatchBlockForImplicitSuperCallChecks`, `:1286-1296`).
    pub(super) fn constructor_return(&mut self) -> Result<(), &'static str> {
        self.load_this()?;
        if self.constructor != Some(Constructor::Derived) {
            return self.emit("return", OP_NONE, &[]);
        }
        let try_begin = self.label();
        let try_end = self.label();
        let handler = self.label();
        let handler_end = self.label();
        self.place(try_begin);
        self.emit(
            "throw.ifsupernotcorrectcall",
            OP_PREF_IMM_8,
            &[Operand::Imm(0)],
        )?;
        self.place(try_end);
        self.try_blocks
            .push((try_begin, try_end, handler, handler_end));
        self.emit("return", OP_NONE, &[])?;
        self.place(handler);
        self.emit("throw", OP_PREF_NONE, &[])?;
        self.place(handler_end);
        Ok(())
    }

    /// The body `ParserImpl::CreateImplicitMethod` gives a constructor-less class
    /// (`parser/parserImpl.cpp:3182-3250`), compiled the way
    /// `Transformer::VisitInstanceProperty` leaves it
    /// (`parser/transformer/transformer.cpp:670-735`): a derived class forwards its whole frame
    /// to `super` first, then every initialised field runs as `this.<key> = <value>`, and the
    /// constructor's implicit `this` return closes the body.
    pub(in crate::aim::backend::abc::body) fn implicit_constructor(
        &mut self,
        fields: &[(&str, &aim::Expression)],
        sendable: bool,
    ) -> Result<&'static str, &'static str> {
        // `FunctionBuilder`'s own register, allocated after the parameters
        // (`compiler/function/functionBuilder.cpp:29`).
        let _function_object = self.alloc()?;
        // A `@Sendable` class's generated constructor carries the `"use sendable"` directive
        // prologue the reference injects (`build/ets/sendable.rs` `constructor_insertion`):
        // `lda.str "use sendable"` ahead of the forwarded super / field initialisers.
        if sendable {
            self.directives(&["use sendable".to_string()])?;
        }
        if self.constructor == Some(Constructor::Derived) {
            self.forward_super_arguments()?;
        }
        for (key, value) in fields {
            self.field_initializer(key, value)?;
        }
        self.tail()?;
        Ok("implicit-constructor")
    }

    /// `Compiler::CompileClassInitializer`'s static arm (`compiler/core/function.cpp:167-213`):
    /// `GetThis` into `thisReg`, one field per static property, then the implicit return.
    pub(in crate::aim::backend::abc::body) fn static_initializer(
        &mut self,
        items: &[StaticItem<'_>],
    ) -> Result<(), &'static str> {
        // `FunctionBuilder`'s own register, allocated after the parameters
        // (`compiler/function/functionBuilder.cpp:29`), then `CompileClassInitializer`'s
        // `RegScope` + `auto thisReg = pg->AllocReg()` (`function.cpp:173-175`).
        let _function_object = self.alloc()?;
        let this_reg = self.alloc()?;
        // `pg->GetThis(decl)`: the class register is the call's receiver, not a derived
        // constructor's `this`, so no `throw.ifsupernotcorrectcall` follows.
        self.load_this()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(this_reg)])?;
        for item in items {
            match item {
                StaticItem::Field { key, value } => self.static_field(key, *value, this_reg)?,
                StaticItem::Block { statements } => self.static_block(statements)?,
            }
        }
        self.tail()
    }

    /// `ClassStaticBlock::Compile` (`ir/base/classStaticBlock.cpp:46-51`): a `VariableEnvScope`
    /// over the block's own scope, then `blockStatement_->Compile(pg)`.
    ///
    /// The scope's `let`/`const`/`class` registers come before the statements, the way
    /// `BlockStatement::Compile` hands a scoped block its own registers
    /// (`ir/statements/blockStatement.cpp:40-50`). A block whose scope would need a lexical env
    /// is not modelled by this walker, so the whole body refuses instead of emitting the
    /// statements without that env.
    pub(super) fn static_block(
        &mut self,
        statements: &[aim::Statement],
    ) -> Result<(), &'static str> {
        let names = lexical_locals(statements)?;
        let base = self.enter();
        for (name, assignable) in &names {
            let _ = self.declare(name, *assignable)?;
        }
        let result = self.statements(statements);
        self.exit(base);
        result
    }

    /// `CompileField` (`compiler/core/function.cpp:139-165`) for the named, non-private shape:
    /// `ToPropertyKey` answers the key string, the value compiles inside its own `RegScope`,
    /// and `DefineOwnProperty` installs it with `definepropertybyname`
    /// (`compiler/core/pandagen.cpp:497-508`, `:610-617`).
    pub(super) fn static_field(
        &mut self,
        key: &str,
        value: Option<&aim::Expression>,
        this_reg: u32,
    ) -> Result<(), &'static str> {
        // `RegScope rs(pg)` of `CompileField` (`:141`).
        let base = self.enter();
        // `RegScope rsProp(pg)` around the initializer (`:158-163`).
        let value_scope = self.enter();
        match value {
            Some(value) => self.expression(value)?,
            // `if (!prop->Value()) pg->LoadConst(prop, JS_UNDEFINED)` (`:157-159`).
            None => self.emit("ldundefined", OP_NONE, &[])?,
        }
        self.exit(value_scope);
        self.emit(
            "definepropertybyname",
            OP_IMM_8_ID_16_V_8,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Text(String::from(key))),
                Operand::Reg(this_reg),
            ],
        )?;
        self.exit(base);
        Ok(())
    }

    /// `ClassDefinition::StaticInitialize` (`ir/base/classDefinition.cpp:326-337`).
    ///
    /// `func->Compile(pg)` is `FunctionExpression::Compile` -> `PandaGen::DefineFunction` on a
    /// method, i.e. `definemethod` with the initializer's `FormalParamsLength()`
    /// (`ir/expressions/functionExpression.cpp:36-39`, `compiler/core/pandagen.cpp:1516-1529`).
    /// `CallThis(callee, 1)` then loads the callee and calls `callee + 1` as the receiver
    /// (`pandagen.cpp:1342-1350`), which is the register `MoveVreg` put the class into.
    pub(super) fn static_initialize(
        &mut self,
        class: &str,
        class_reg: u32,
    ) -> Result<(), &'static str> {
        let name = self
            .context
            .as_ref()
            .and_then(|context| context.static_initializer_method(class))
            .ok_or("static-initializer-method")?;
        let callee = self.alloc()?;
        let this_reg = self.alloc()?;
        self.emit(
            "definemethod",
            OP_IMM1_8_ID_16_IMM2_8,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Method(name)),
                // `FormalParamsLength()` of the initializer: it declares no parameter.
                Operand::Imm(0),
            ],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(callee)])?;
        let format = if this_reg <= MAX_REGISTER_4 && class_reg <= MAX_REGISTER_4 {
            OP_V1_4_V2_4
        } else {
            OP_V1_8_V2_8
        };
        self.emit(
            "mov",
            format,
            &[Operand::Reg(this_reg), Operand::Reg(class_reg)],
        )?;
        self.emit("lda", OP_V_8, &[Operand::Reg(callee)])?;
        self.emit(
            "callthis0",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(this_reg)],
        )?;
        self.emit("lda", OP_V_8, &[Operand::Reg(class_reg)])?;
        Ok(())
    }

    /// `GeneratorFunctionBuilder::Prepare`
    /// (`compiler/function/generatorFunctionBuilder.cpp:24-40`).
    ///
    /// The producer **never** binds the function-level `TryBegin` for a generator: `Prepare`
    /// has no `SetLabel`, and an unseen label resolves to offset 0
    /// (`runtime_core/assembler/assembly-emitter.cpp:1810-1812`), so the protected region
    /// starts at the method's first byte and covers the front-allocated prologue. The walker
    /// models that by placing the label at the body's start and having [`finish_body`] keep
    /// it at 0.
    pub(super) fn generator_enter(&mut self) -> Result<(), &'static str> {
        let function_object = self.function_object.ok_or("generator")?;
        let try_begin = self.label();
        self.place(try_begin);
        self.generator_try = Some(try_begin);
        // `VReg callee = FunctionReg(node); pg_->CreateGeneratorObj(node, callee);`
        // (`:26-31`): the mandatory function-object parameter.
        self.emit(
            "creategeneratorobj",
            OP_V_8,
            &[Operand::Reg(MANDATORY_PARAM_FUNC_REG)],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        // `SuspendResumeExecution` then `HandleCompletion` (`:34-38`).
        let completion_type = self.alloc()?;
        let completion_value = self.alloc()?;
        self.suspend_resume_execution(completion_type, completion_value)?;
        self.handle_completion(completion_type, completion_value)
    }

    /// `GeneratorFunctionBuilder::CleanUp`
    /// (`compiler/function/generatorFunctionBuilder.cpp:28-38`): the try region ends where the
    /// handler begins, and the handler rethrows.
    pub(super) fn generator_exit(&mut self) -> Result<(), &'static str> {
        let try_begin = self.generator_try.ok_or("generator")?;
        let try_end = self.label();
        let catch_begin = self.label();
        let catch_end = self.label();
        self.place(try_end);
        self.place(catch_begin);
        self.emit("throw", OP_PREF_NONE, &[])?;
        self.place(catch_end);
        self.try_blocks
            .push((try_begin, try_end, catch_begin, catch_end));
        Ok(())
    }
}
