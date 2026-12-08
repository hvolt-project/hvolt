use super::*;

// ---------------------------------------------------------------------------
// The walker
// ---------------------------------------------------------------------------

/// Which control-flow construct a generated body used, for the readings.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Features {
    pub(super) if_statement: bool,
    pub(super) while_statement: bool,
    pub(super) do_while: bool,
    pub(super) for_statement: bool,
    pub(super) switch_statement: bool,
    pub(super) try_statement: bool,
    pub(super) logical: bool,
    pub(super) conditional: bool,
    pub(super) throw_statement: bool,
    pub(super) await_expression: bool,
}

impl Features {
    /// The label a body with these features is counted under; `None` when it used none.
    ///
    /// Precedence is the order of this function (a body that both loops and branches is
    /// counted as a loop), so the per-construct counts are "bodies whose strongest new
    /// construct is this one".
    pub(super) fn label(&self) -> Option<&'static str> {
        if self.await_expression {
            Some("await")
        } else if self.try_statement {
            Some("try")
        } else if self.switch_statement {
            Some("switch")
        } else if self.for_statement {
            Some("for")
        } else if self.do_while {
            Some("do-while")
        } else if self.while_statement {
            Some("while")
        } else if self.if_statement {
            Some("if")
        } else if self.logical {
            Some("logical")
        } else if self.conditional {
            Some("conditional")
        } else if self.throw_statement {
            Some("throw")
        } else {
            None
        }
    }
}

/// The statement walker: expressions become instructions whose value ends up in the
/// accumulator, statements become sequences of them, and the registers the producer's own
/// register scopes would hand out are handed out here in the same order.
///
/// # Register model, from `compiler/core/regScope.cpp`
///
/// * Parameters live in `v(FRAME_ARGS + i)` — the prologue copies them there.
/// * A function-scope local lives in `v(num_args + rank)` where `rank` is its position in
///   `FunctionScope::Bindings()`, which is a `std::map` keyed by name: **name order**.
/// * One register after the locals is the function object (`FunctionBuilder::funcObj_`).
/// * A temporary starts right after that and is recycled when its register scope ends, so a
///   binary expression's left operand is `v(num_args + locals + 1)` and a nested one is one
///   register higher.
/// * `num_vregs` is the high-water mark, which is the earlier frame rule with scopes counted
///   the way the producer counts them.
pub(super) struct Walker<'a> {
    /// The record this body is compiled into: the literal sequence and the two names
    /// (`defineclasswithbuffer`'s class buffer, a closure's method item) the walker cannot
    /// derive from the body itself.
    pub(super) context: Option<&'a mut dyn BodyContext>,
    pub(super) num_args: u32,
    /// `usedRegs_`: the next register number the next `AllocReg()` would return.
    pub(super) used: u32,
    /// `totalRegs_`: the high-water mark, which becomes `num_vregs`.
    pub(super) high: u32,
    /// Declared parameter names, in order.
    pub(super) params: Vec<String>,
    /// `true` when this function binds its own `this`; an arrow does not
    /// ([`Header::has_this`]). A `this` inside a body that does not bind it is the enclosing
    /// function's binding, loaded through [`Walker::captures`], never `v2`.
    pub(super) has_this: bool,
    /// The function's **own** lexical-env slots, in `NextSlot()` order
    /// (`VariableScope::LexicalSlots`, `binder/scope.h:553-556`).
    ///
    /// A name in this list is `LexicalBound()`: the producer gave it no register
    /// (`FunctionRegScope` calls `AllocReg` for a parameter but skips `BindVReg`, and for a
    /// non-parameter local it skips `AllocReg` outright, `compiler/core/regScope.cpp:88-124`),
    /// so every read is `ExpandLoadLexVar` and every write is `ExpandStoreLexVar` at
    /// `level 0` -- the scope that owns it is this function's own env
    /// (`compiler/base/lexenv.cpp:38-152`).
    pub(super) own_slots: Vec<lexscope::LexSlot>,
    /// The declaring site of each [`Walker::own_slots`] entry, aligned with it. A reference or
    /// a store whose name matches several slots (two sibling blocks that each declare a
    /// `const itemCreation`) is matched to the declaration nearest at or before its source
    /// position instead of to the first one with that spelling (`binder/variable.cpp:42-46`).
    pub(super) own_sites: Vec<aim::AimSpan>,
    /// Whether each own-env binding may be assigned to, for the names the walker declares as
    /// locals. A `const` is not, and `ExpandStoreLexVar` raises `throwconstassignment` for it
    /// (`compiler/base/lexenv.cpp:100-112`); this walker keeps refusing that body instead.
    pub(super) own_assignable: std::collections::BTreeMap<String, bool>,
    /// The class envs whose definition sites this body contains, in walk order
    /// (`lexscope::ClassEnv`): `class_value` finds its own env here.
    pub(super) class_envs: Vec<lexscope::ClassEnv>,
    /// The module scope's **sendable** env slots, `(name, slot, check_hole)`, in
    /// `NextSendableSlot()` order (`binder/scope.h:553-568`). A separate index space from
    /// [`Walker::module_slots`], addressed by `callruntime.ldsendablevar` /
    /// `callruntime.stsendablevar` at `sendableLevel`, which is `0` for every scope below the
    /// module (`compiler/base/lexenv.cpp:57-61`, `:112-116`).
    pub(super) sendable_slots: Vec<(String, u32, bool)>,
    /// The scope chain above a closure body (`Some` only while walking a hoisted closure):
    /// what a name this body does not bind resolves to, and how far the env walk is.
    pub(super) captures: Option<Captures>,
    /// The default value of each parameter, `None` where it declares none. Emitted at entry
    /// by [`Walker::parameter_defaults`].
    pub(super) defaults: Vec<Option<aim::Expression>>,
    /// `Some(..)` when the body is a class constructor: it changes the implicit tail and adds
    /// the `throw.ifsupernotcorrectcall` guard after every `this` load.
    pub(super) constructor: Option<Constructor>,
    /// `true` once this body has emitted a `super(...)` call. A derived constructor's moved
    /// instance-property initialisers are spliced **after** the statement that carries the
    /// call (`parser/transformer/transformer.cpp:625-633`), so the body walk needs the fact
    /// once that statement is finished.
    pub(super) saw_super_call: bool,
    /// The try blocks the body's instruction list carries, as `(start, end, handler start,
    /// handler end)` label ids. The producer emits them through `TryContext`
    /// (`compiler/core/pandagen.cpp:1269-1277`), and a `catchall` handler follows the last
    /// instruction (`PandaGen::AddCatchBlockForImplicitSuperCallChecks`, `:1286-1296`).
    pub(super) try_blocks: Vec<(usize, usize, usize, usize)>,
    /// Block scopes, outermost first. `scopes[0]` is the function scope; each entry is one
    /// scope's bindings as `(name, register, assignable)`. A `const` binding is not
    /// assignable: assigning to one makes the producer emit `throwconstassignment`, which
    /// takes a string id.
    pub(super) scopes: Vec<Vec<(String, u32, bool)>>,
    /// The label an enclosing optional chain's `?.` steps jump to, while inside one
    /// (`compiler::OptionalChain::label_`, `compiler/base/optionalChain.cpp:21-24`).
    pub(super) optional_label: Option<usize>,
    /// `PandaGen::IsConcurrent()` (`compiler/core/pandagen.h:228-231`): the function's
    /// directive prologue carries `"use concurrent"`, which the parser turns into the
    /// `CONCURRENT` script-function flag (`ir/base/scriptFunction.h:217-220`). Every return
    /// of such a function is preceded by `callruntime.notifyconcurrentresult`
    /// (`FunctionBuilder::DirectReturn` / `ImplicitReturn`,
    /// `compiler/function/functionBuilder.cpp:34-73`).
    pub(super) concurrent: bool,
    /// `@Sendable` function fact: emit the `"use sendable"` prologue.
    pub(super) sendable_directive: bool,
    /// Break targets, innermost last.
    pub(super) breaks: Vec<usize>,
    /// Continue targets, innermost last.
    pub(super) continues: Vec<usize>,
    pub(super) items: Vec<Item>,
    pub(super) label_count: usize,
    pub(super) features: Features,
    /// `true` when the body is `func_main_0`: the scope is the module scope, so module-scope
    /// names resolve to the module env's slots and a class declaration is a statement this
    /// walker lowers (`ClassDeclaration::Compile`, `ir/statements/classDeclaration.cpp:46-70`).
    /// (`ClassDeclaration::Compile`, `ir/statements/classDeclaration.cpp:46-70`).
    pub(super) module: bool,
    /// The finalizer blocks whose `TryContext` is open, outermost first, each with the
    /// `inFinalizer_` bit of `TryContext` (`compiler/core/dynamicContext.h:232`). A `return`
    /// inside the protected region or its handler runs every open finalizer, innermost first
    /// (`ControlFlowChangeReturn`, `compiler/core/pandagen.cpp:887-900` ->
    /// `TryContext::AbortContext` -> `EmitFinalizer`,
    /// `compiler/core/dynamicContext.cpp:238-247`); the block currently being compiled is
    /// marked so a `return` inside it cannot re-enter that same finalizer.
    pub(super) open_finalizers: Vec<(aim::Block, bool)>,
    /// `true` while walking the **value** of an instance-property initialiser that
    /// `Transformer::VisitInstanceProperty` (`parser/transformer/transformer.cpp:670-735`)
    /// moved into the constructor: the reused initialiser subtree keeps its `ClassProperty`
    /// parent, so `Helpers::GetContainingConstructor` (`util/helpers.cpp:318-335`) finds no
    /// constructor and `ThisExpression::Compile` (`ir/expressions/thisExpression.cpp:38-49`)
    /// emits **no** `throw.ifsupernotcorrectcall` for a `this` inside it. The synthesised
    /// `this` of the store target is a new node whose parent is the constructor body, so it
    /// keeps the guard ([`Walker::field_initializer`]).
    pub(super) moved_initializer: bool,
    /// `true` when this body is an `async` function's: it runs inside the coroutine wrapper
    /// (`AsyncFunctionBuilder`, `compiler/function/asyncFunctionBuilder.cpp:46-73`).
    pub(super) is_async: bool,
    /// `true` when the body is a `function*`'s: `GeneratorFunctionBuilder` prepares the
    /// generator object, `yield` suspends it, and the implicit return is a bare `return`
    /// (`compiler/function/generatorFunctionBuilder.cpp:24-81`).
    pub(super) is_generator: bool,
    /// The function-level `TryBegin` of a generator body. The producer leaves that label
    /// unbound, and the assembler resolves it to 0
    /// (`runtime_core/assembler/assembly-emitter.cpp:1810-1812`); [`finish_body`] keeps the
    /// walker's label at the body's start for the same reason.
    pub(super) generator_try: Option<usize>,
    /// `FunctionBuilder::funcObj_` (`compiler/function/functionBuilder.cpp:29`): the register
    /// the coroutine object is parked in after `asyncfunctionenter`.
    pub(super) function_object: Option<u32>,
    /// The `async` body's try-region start, whose handler is `CleanUp`'s reject path.
    pub(super) async_try: Option<usize>,
    /// How many `TryContext`s are open (`PandaGen::dynamicContext_`).
    ///
    /// `PandaGen::CheckControlFlowChange` (`compiler/core/pandagen.cpp:821-835`) walks that
    /// chain and answers true when any context reports `HasFinalizer()`; every shape
    /// `TryStatement::Compile` builds opens at least one `TryContext` with the default
    /// `hasFinalizer = true` (`compiler/core/dynamicContext.h:185`), so the counter is what
    /// decides whether a `return` parks its value first.
    pub(super) try_depth: u32,
    /// The module scope's lexical slots, `(name, slot, check_hole)`, in `NextSlot()` order.
    pub(super) module_slots: Vec<(String, u32, bool)>,
    /// The module scope's register bindings, `(name, assignable)` in `Bindings()` (name) order.
    pub(super) module_registers: Vec<(String, bool)>,
    /// A regular `import` binding's module-record index, the operand `ldexternalmodulevar`
    /// takes (`compiler/core/pandagen.cpp:1903-1940`).
    pub(super) module_variables: std::collections::HashMap<String, u32>,
    /// The module record's namespace import table: `(local name, module request index)`.
    pub(super) namespace_imports: Vec<(String, u16)>,
    /// A top-level declaration the file exports: its `ldlocalmodulevar` index and whether the
    /// declaration is a `let`/`const`/`class` (which adds the hole check).
    pub(super) local_module_vars: std::collections::HashMap<String, (u32, bool)>,
    /// How many env-bearing scopes lie between this function and the module scope: the
    /// `lexLevel` a module-scope `ldlexvar` takes (`Scope::Find`, `binder/scope.cpp:94-146`).
    /// `func_main_0`'s body **is** the module scope, so it is `0` there
    /// (`VariableScope::NextSlot`, `binder/scope.h:548`).
    pub(super) module_level: u32,
    /// The names `Hoisting::HoistVar` / `HoistFunction` bound at the module entry
    /// (`compiler/base/hoisting.cpp:33-123`). A declaration statement whose binding the hoist
    /// already wrote must not write it a second time.
    pub(super) module_hoisted_vars: std::collections::BTreeSet<String>,
    /// The variables the decorator transform adds to the module scope, in the transform's
    /// creation order (see [`decorator_plan`]). `module_body` binds one register per name
    /// before the first statement, so the frame is fixed before the class is reached.
    pub(super) decorator_vars: Vec<String>,
    /// How many of [`Walker::decorator_vars`] the walk has consumed: the transform creates
    /// them in statement order, so a cursor reproduces the numbering.
    pub(super) decorator_cursor: usize,
    /// `true` while the walk emits a statement the decorator transform synthesised. Those name
    /// `Object` (`transformer.cpp:1500-1543`), which no source identifier does, so the global
    /// fallback in [`Walker::identifier`] has to accept it on their account.
    pub(super) synthetic_decorator: bool,
    /// The current node-span stack. Each node dispatch pushes its `AimSpan` (and an
    /// `Item::Span` marker) on entry and pops it on exit, restoring the enclosing span, so
    /// every instruction carries the span of the node being compiled — the walker's copy of
    /// `IRNode::Node()` (`FunctionEmitter::GenInstructionDebugInfo`, `emitter.cpp:171-243`).
    pub(super) span_stack: Vec<aim::AimSpan>,
    /// The number of `Item::Insn` emitted so far (labels and span markers emit no instruction).
    /// This is the index `Function::BuildLineNumberProgram` walks: it skips `Opcode::INVALID`
    /// labels (`assembler/assembly-emitter.cpp:1764`), so a label never advances the byte cursor
    /// and the instruction ordinal equals the decoded-stream index. Additive: it only feeds the
    /// local-variable debug carrier, never the body bytes.
    pub(super) insn_count: usize,
    /// The register scopes currently open, parallel to [`Walker::scopes`], each recording the
    /// instruction ordinal at the `LocalRegScope` construction (`regScope.cpp:64`
    /// `insStartIndex_ = pg_->insns_.size()`) and the register-bound bindings `declare` files.
    pub(super) debug_scope_stack: Vec<reg::DebugScope>,
    /// The closed block scopes that own register-bound bindings, in scope-close order: the
    /// walker copy of `pg_->Debuginfo().variableDebugInfo` minus the function scope
    /// (`FunctionEmitter::GenVariablesDebugInfo`, `emitter.cpp:569-582`). `finish_body` turns
    /// them into the LNPS `StartLocalExtended`/`EndLocal` carrier.
    pub(super) debug_scopes: Vec<reg::DebugScope>,
    /// The function's full source span end (`ScriptFunction.Range().end`): the byte offset
    /// `UpdateForReturnIns` (`compiler/core/emitter/emitter.cpp:181-196`) gives every
    /// RETURN/RETURNUNDEFINED. A function body block's span ends at the same closing brace
    /// (`aim::Block.span` = oxc `FunctionBody.span`, `aim/frontend/statement.rs:205`), so the
    /// body walk carries it here. The module entry has no `ScriptFunction` ancestor and keeps
    /// `u32::MAX`, which the writer renders as `INVALID_LINE`. Additive: debug-only.
    pub(super) function_end: u32,
}

impl<'a> Walker<'a> {
    /// Enter a node: push its span and mark the instruction stream, so the instructions emitted
    /// while compiling it carry this span (`assemble` tracks the latest marker).
    pub(super) fn push_span(&mut self, span: aim::AimSpan) {
        self.span_stack.push(span);
        self.items.push(Item::Span(span));
    }

    /// Leave a node: restore the enclosing span (or none) and mark it, so instructions the
    /// parent emits after this child carry the parent's span again.
    pub(super) fn pop_span(&mut self) {
        self.span_stack.pop();
        if let Some(&top) = self.span_stack.last() {
            self.items.push(Item::Span(top));
        }
    }
}

/// The source span of an expression node: every variant carries one (`aim::node`). Used by the
/// expression dispatch to push the current span.
pub(super) fn expr_span(expression: &aim::Expression) -> aim::AimSpan {
    use aim::Expression::*;
    match expression {
        Boolean(v) => v.span,
        Null(v) => v.span,
        Numeric(v) => v.span,
        BigInt(v) => v.span,
        RegExp(v) => v.span,
        String(v) => v.span,
        Template(v) => v.span,
        Identifier(v) => v.span,
        MetaProperty(v) => v.span,
        Super(v) => v.span,
        Array(v) => v.span,
        Arrow(v) => v.span,
        Assignment(v) => v.span,
        Await(v) => v.span,
        Binary(v) => v.span,
        Call(v) => v.span,
        Chain(v) => v.span,
        Class(v) => v.span,
        Conditional(v) => v.span,
        Function(v) => v.span,
        Import(v) => v.span,
        Logical(v) => v.span,
        New(v) => v.span,
        Object(v) => v.span,
        Parenthesized(v) => v.span,
        Sequence(v) => v.span,
        TaggedTemplate(v) => v.span,
        This(v) => v.span,
        Unary(v) => v.span,
        Update(v) => v.span,
        Yield(v) => v.span,
        PrivateIn(v) => v.span,
        JsxElement(v) => v.span,
        JsxFragment(v) => v.span,
        TsAs(v) => v.span,
        TsSatisfies(v) => v.span,
        TsTypeAssertion(v) => v.span,
        TsNonNull(v) => v.span,
        TsInstantiation(v) => v.span,
        ComputedMember(v) => v.span,
        StaticMember(v) => v.span,
        PrivateField(v) => v.span,
    }
}

/// The source span of a statement node. `Declaration`/`ModuleDeclaration` wrap sub-enums whose
/// variants each carry a span, so they are matched through.
pub(super) fn stmt_span(statement: &aim::Statement) -> aim::AimSpan {
    use aim::Statement::*;
    match statement {
        Block(v) => v.span,
        Break(v) => v.span,
        Continue(v) => v.span,
        Debugger(v) => v.span,
        DoWhile(v) => v.span,
        Empty(v) => v.span,
        Expression(v) => v.span,
        ForIn(v) => v.span,
        ForOf(v) => v.span,
        For(v) => v.span,
        If(v) => v.span,
        Labeled(v) => v.span,
        Return(v) => v.span,
        Switch(v) => v.span,
        Throw(v) => v.span,
        Try(v) => v.span,
        While(v) => v.span,
        With(v) => v.span,
        #[expect(deprecated)]
        PendingDeclaration(v) => v.span,
        Declaration(aim::Declaration::Variable(v)) => v.span,
        Declaration(aim::Declaration::Function(v)) => v.span,
        Declaration(aim::Declaration::Class(v)) => v.span,
        Declaration(aim::Declaration::Using(v)) => v.span,
        Declaration(aim::Declaration::Enum(v)) => v.span,
        Declaration(aim::Declaration::Namespace(v)) => v.span,
        Declaration(aim::Declaration::Interface(v)) => v.span,
        Declaration(aim::Declaration::TypeAlias(v)) => v.span,
        ModuleDeclaration(aim::ModuleDeclaration::Import(v)) => v.span,
        ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(v)) => v.span,
        ModuleDeclaration(aim::ModuleDeclaration::ExportDefault(v)) => v.span,
        ModuleDeclaration(aim::ModuleDeclaration::ExportAll(v)) => v.span,
        ModuleDeclaration(aim::ModuleDeclaration::TsExportAssignment(v)) => v.span,
        ModuleDeclaration(aim::ModuleDeclaration::TsNamespaceExport(v)) => v.span,
    }
}

/// Which `MemberExpression` shape the callee of one call took: the `withname` family needs the
/// property's identifier text, the unnamed `callthisN`/`callthisrange` family does not
/// (`ir/expressions/callExpression.cpp:169-171`).
#[derive(Clone)]
pub(super) enum MemberCall {
    Named(String, u32),
    Computed(u32),
}

impl<'a> Walker<'a> {
    pub(in crate::aim::backend::abc::body) fn new(
        header: &Header,
        context: Option<&'a mut dyn BodyContext>,
    ) -> Result<Walker<'a>, &'static str> {
        let num_args = u32::try_from(header.params)
            .map_err(|_| "frame-too-large")?
            .checked_add(FRAME_ARGS)
            .ok_or("frame-too-large")?;
        if num_args > MAX_REGISTER {
            return Err("frame-too-large");
        }
        Ok(Walker {
            context,
            num_args,
            used: num_args,
            high: num_args,
            params: header.names.clone(),
            has_this: header.has_this,
            own_slots: Vec::new(),
            own_sites: Vec::new(),
            own_assignable: std::collections::BTreeMap::new(),
            class_envs: Vec::new(),
            sendable_slots: Vec::new(),
            captures: None,
            defaults: header.defaults.clone(),
            constructor: header.constructor,
            saw_super_call: false,
            try_blocks: Vec::new(),
            scopes: vec![Vec::new()],
            optional_label: None,
            concurrent: header.concurrent,
            sendable_directive: header.sendable,
            breaks: Vec::new(),
            continues: Vec::new(),
            items: Vec::new(),
            label_count: 0,
            features: Features::default(),
            module: false,
            is_async: header.is_async,
            is_generator: header.is_generator,
            generator_try: None,
            moved_initializer: false,
            open_finalizers: Vec::new(),
            function_object: None,
            async_try: None,
            try_depth: 0,
            module_slots: Vec::new(),
            module_registers: Vec::new(),
            module_variables: std::collections::HashMap::new(),
            namespace_imports: Vec::new(),
            local_module_vars: std::collections::HashMap::new(),
            module_level: 0,
            module_hoisted_vars: std::collections::BTreeSet::new(),
            decorator_vars: Vec::new(),
            decorator_cursor: 0,
            synthetic_decorator: false,
            span_stack: Vec::new(),
            insn_count: 0,
            debug_scope_stack: Vec::new(),
            debug_scopes: Vec::new(),
            function_end: u32::MAX,
        })
    }

    /// Attach the function's own lexical slots: the contents of the env `newlexenv` creates
    /// at entry, which every read and write of a `LexicalBound()` name goes through, and the
    /// declaring site of each entry (see [`Walker::own_sites`]).
    pub(super) fn with_own_slots(
        mut self,
        slots: Vec<lexscope::LexSlot>,
        sites: Vec<aim::AimSpan>,
    ) -> Walker<'a> {
        self.own_slots = slots;
        self.own_sites = sites;
        self
    }

    /// Attach the class envs whose definition sites this body contains.
    pub(super) fn with_class_envs(mut self, classes: Vec<lexscope::ClassEnv>) -> Walker<'a> {
        self.class_envs = classes;
        self
    }

    /// Attach the module scope's sendable env slots.
    pub(super) fn with_sendable_slots(mut self, slots: Vec<(String, u32, bool)>) -> Walker<'a> {
        self.sendable_slots = slots;
        self
    }

    /// Attach the module record's regular import table: a body that reads an import emits
    /// `ldexternalmodulevar <index>` from here (`compiler/core/pandagen.cpp:1903-1940`).
    pub(super) fn with_module_variables(
        mut self,
        module_variables: std::collections::HashMap<String, u32>,
    ) -> Walker<'a> {
        self.module_variables = module_variables;
        self
    }

    /// Attach the module record's namespace import table: the module entry's hoist stores
    /// each one with `getmodulenamespace <request index>` (`compiler/base/hoisting.cpp:92-104`).
    pub(super) fn with_namespace_imports(
        mut self,
        namespace_imports: Vec<(String, u16)>,
    ) -> Walker<'a> {
        self.namespace_imports = namespace_imports;
        self
    }

    /// Attach the local export table: a body that reads an exported top-level declaration
    /// emits `ldlocalmodulevar <index>` from here (`compiler/core/pandagen.cpp:1888-1901`).
    pub(super) fn with_local_module_vars(
        mut self,
        local_module_vars: std::collections::HashMap<String, (u32, bool)>,
    ) -> Walker<'a> {
        self.local_module_vars = local_module_vars;
        self
    }

    /// Attach the module scope's lexical slots and the level they sit at: a method or a closure
    /// reads a module-scope `let`/`const`/`class` through `ldlexvar <level>, <slot>`
    /// (`compiler/base/lexenv.cpp:38-68`), and `Scope::Find` counts every env-bearing scope the
    /// walk passes on the way out (`binder/scope.cpp:94-146`).
    pub(super) fn with_module_env(
        mut self,
        slots: Vec<(String, u32, bool)>,
        level: u32,
    ) -> Walker<'a> {
        self.module_slots = slots;
        self.module_level = level;
        self
    }

    /// The function's own env slot of `name`, with its TDZ bit, at a source position: see
    /// [`slot_named`] for why the position decides which of two same-named slots is meant.
    pub(super) fn own_slot_at(&self, name: &str, position: Option<u32>) -> Option<(u32, bool)> {
        let index = slot_named(&self.own_slots, &self.own_sites, name, position)?;
        Some((index as u32, self.own_slots[index].check_hole))
    }

    /// The function's own env slot of `name`, with its TDZ bit.
    pub(super) fn own_slot(&self, name: &str) -> Option<(u32, bool)> {
        self.own_slot_at(name, None)
    }

    /// The module scope's sendable env slot of `name`, with its TDZ bit. The level is always
    /// `0`: `Decl::NeedSetInSendableEnv` holds only for a module scope, so the module's
    /// sendable env is the first one any scope below it crosses (`binder/scope.cpp:110-132`),
    /// and `ScopeFindResult::sendableLevel` counts the envs *before* the owning one.
    pub(super) fn sendable_slot_of(&self, name: &str) -> Option<(u32, bool)> {
        self.sendable_slots
            .iter()
            .find(|(slot_name, _, _)| slot_name == name)
            .map(|(_, slot, check_hole)| (*slot, *check_hole))
    }

    /// The class env whose definition site starts at `start`.
    pub(super) fn class_env_at(&self, start: u32) -> Option<&lexscope::ClassEnv> {
        self.class_envs.iter().find(|env| env.start == start)
    }

    /// Attach the scope chain a closure body's outer loads resolve through.
    pub(super) fn with_captures(mut self, captures: Captures) -> Walker<'a> {
        self.captures = Some(captures);
        self
    }

    /// A walker whose function scope is the module scope (`func_main_0`).
    pub(in crate::aim::backend::abc::body) fn new_module(
        params: usize,
        model: &LexModel,
        context: Option<&'a mut dyn BodyContext>,
    ) -> Result<Walker<'a>, &'static str> {
        let Some(context) = context else {
            // No record to ask: the module scope's binding layout is unknown, so nothing can
            // be resolved and the body must not be emitted.
            return Err("module-scope");
        };
        let slots = context.module_slots();
        let registers = context.module_registers();
        // A test's record may not fill the slot table: fall back to the model's names, whose
        // order *is* the slot order.
        let slots = if slots.is_empty() {
            model
                .slots
                .iter()
                .enumerate()
                .map(|(slot, entry)| (entry.name.clone(), slot as u32, false))
                .collect()
        } else {
            slots
        };
        let mut walker = Walker::new(&Header::plain(params), Some(context))?;
        walker.module = true;
        walker.module_slots = slots;
        walker.module_registers = registers;
        Ok(walker)
    }
}

mod body;
mod condition;
mod decorator;
mod expression;
mod identifier;
mod insn;
mod literal;
mod module;
mod reg;
mod statement;
mod symbol;
