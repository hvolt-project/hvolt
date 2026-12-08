use super::*;

/// The frame a body needs: the argument count the producer gives it and the register count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::aim::backend::abc::body) struct Frame {
    pub(in crate::aim::backend::abc::body) num_args: u32,
    pub(in crate::aim::backend::abc::body) num_vregs: u32,
}

pub(in crate::aim::backend::abc::body) fn frame(params: usize, locals: u32) -> Option<Frame> {
    let num_args = u32::try_from(params).ok()?.checked_add(FRAME_ARGS)?;
    let num_vregs = num_args.checked_add(1)?.checked_add(locals)?;
    if num_args > MAX_REGISTER || num_vregs > MAX_REGISTER {
        return None;
    }
    Some(Frame {
        num_args,
        num_vregs,
    })
}

/// How a class constructor's body differs from a plain function body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Constructor {
    /// `class X` — the implicit tail loads `this` and returns it (`Return`/'this' instead of
    /// `returnundefined`).
    Base,
    /// `class X extends Y` — the same tail, with `throw.ifsupernotcorrectcall` in a try block
    /// (`PandaGen::CheckIfSuperCorrectCallBeforeReturn`,
    /// `compiler/core/pandagen.cpp:1269-1277`; the handler is emitted by
    /// `PandaGen::AddCatchBlockForImplicitSuperCallChecks`, `:1286-1296`).
    Derived,
}

/// What the method header contributes to the body: the argument count, the entry work the
/// producer runs before the first statement, and how the body ends.
///
/// The entry work modelled here is [`compile_function_parameter_declaration`] — the parameter
/// copy is the frame itself, but a parameter with a default value gets a branch-and-store
/// prologue of its own (`compiler/core/function.cpp:67-140`). A header that brings machinery
/// the walker does not model keeps its body out: an `async` method is a coroutine, a
/// generator is not a straight-line function, a destructuring pattern has its own store path,
/// and a rest parameter changes how arguments arrive.
#[derive(Clone)]
pub(crate) struct Header {
    /// Declared parameter count; `num_args` is this plus [`FRAME_ARGS`].
    pub(crate) params: usize,
    /// The declared parameter names, in order. The walker resolves an `Identifier` to the
    /// register the prologue copied that parameter into, so the names have to travel with
    /// the frame.
    pub(crate) names: Vec<String>,
    /// The default value of each parameter, `None` where it declares none.
    pub(in crate::aim::backend::abc::body) defaults: Vec<Option<aim::Expression>>,
    /// `Some(..)` when the body is a class constructor.
    pub(in crate::aim::backend::abc::body) constructor: Option<Constructor>,
    /// `Some(reason)` when the header itself rules the body out.
    pub(in crate::aim::backend::abc::body) refusal: Option<&'static str>,
    /// `true` when the body is an `async` function's.
    ///
    /// `CompileFunctionOrProgram` gives it a `TryContext` and
    /// `FunctionBuilder::Prepare`/`CleanUp` wrap the body in the coroutine's
    /// enter/resolve/reject shape (`compiler/core/function.cpp:270-286`,
    /// `compiler/function/asyncFunctionBuilder.cpp:46-73`).
    pub(in crate::aim::backend::abc::body) is_async: bool,
    /// `true` when the body is a `function*`'s.
    ///
    /// `FunctionInit` builds a `GeneratorFunctionBuilder` for it
    /// (`compiler/core/pandagen.cpp:237-240`): `Prepare` creates the generator object and
    /// suspends into its resume loop, `yield` suspends it again, and the implicit return is
    /// a bare `return` (`compiler/function/generatorFunctionBuilder.cpp:24-81`).
    pub(in crate::aim::backend::abc::body) is_generator: bool,
    /// `true` when the function binds its own `this`.
    ///
    /// A `function () {}` expression does -- `FUNCTION_MANDATORY_PARAMS` holds `this`
    /// (`binder/binder.h:192-193`) -- so `this` is the frame register `v2`
    /// (`PandaGen::GetThis`, `compiler/core/pandagen.cpp:350-353`). An **arrow** does not: its
    /// mandatory params are `{4funcObj, 0newTarget, 0this}` (`:195-196`), so a `this` inside an
    /// arrow is a reference to the enclosing function's binding, captured into a lexical slot
    /// (`LookupReference(MANDATORY_PARAM_THIS)`, `binder/binder.cpp:1064-1066`). This walker
    /// does not load a captured `this` yet, so such a body refuses as `this` instead of loading
    /// a frame register the arrow does not have.
    pub(in crate::aim::backend::abc::body) has_this: bool,
    /// `@Concurrent` fact (`DirectiveFlags.concurrent`): the body carries the `"use concurrent"`
    /// directive prologue and `callruntime.notifyconcurrentresult` before each return.
    pub(crate) concurrent: bool,
    /// `@Sendable` fact (`DirectiveFlags.sendable`) on a function: the body carries the
    /// `"use sendable"` directive prologue (`build/ets/sendable.rs` `inject_sendable`).
    pub(crate) sendable: bool,
}

impl core::fmt::Debug for Header {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // `aim::Expression` is not `Debug`, and the defaults' shape is not what a diagnostic
        // needs: the count is.
        f.debug_struct("Header")
            .field("params", &self.params)
            .field("names", &self.names)
            .field(
                "defaults",
                &self
                    .defaults
                    .iter()
                    .filter(|default| default.is_some())
                    .count(),
            )
            .field("constructor", &self.constructor)
            .field("refusal", &self.refusal)
            .field("is_async", &self.is_async)
            .field("is_generator", &self.is_generator)
            .field("has_this", &self.has_this)
            .finish()
    }
}

impl Header {
    /// The header of a function or method AIM describes fully.
    pub(crate) fn new(params: &[aim::Parameter], is_async: bool, is_generator: bool) -> Header {
        // `async` used to be refused here as a whole; the coroutine wrapper is modelled
        // now (`asyncFunctionBuilder.cpp`), and a plain generator takes the
        // `GeneratorFunctionBuilder` state machine modelled here. An `async function*` is
        // `AsyncGeneratorFunctionBuilder` (`pandagen.cpp:227-231`), a different state
        // machine, so it still keeps its body out.
        let refusal = if is_generator && is_async {
            Some("async-generator")
        } else if params.iter().any(|parameter| parameter.rest) {
            Some("parameter-rest")
        } else if params
            .iter()
            .any(|parameter| !matches!(parameter.binding, aim::BindingPattern::Identifier(_)))
        {
            Some("parameter-pattern")
        } else {
            None
        };
        let names = params
            .iter()
            .map(|parameter| match &parameter.binding {
                aim::BindingPattern::Identifier(name) => name.clone(),
                _ => String::new(),
            })
            .collect();
        // `CompileFunctionParameterDeclaration` walks `func->Params()` in order and only owns
        // a branch for `AssignmentPattern`, so only those parameters carry entry work.
        let defaults = params
            .iter()
            .map(|parameter| parameter.default.clone())
            .collect();
        Header {
            params: params.len(),
            names,
            defaults,
            constructor: None,
            refusal,
            is_async: is_async && !is_generator,
            is_generator: is_generator && !is_async,
            has_this: true,
            concurrent: false,
            sendable: false,
        }
    }

    /// Set the `@Concurrent` fact on a function header (the mask erased the decorator, the
    /// `DirectiveFlags` carry the fact); the body emits the `"use concurrent"` prologue.
    pub(crate) fn with_concurrent(mut self, concurrent: bool) -> Header {
        self.concurrent = concurrent;
        self
    }

    /// Set the `@Sendable` fact on a function header; the body emits the `"use sendable"` prologue.
    pub(crate) fn with_sendable(mut self, sendable: bool) -> Header {
        self.sendable = sendable;
        self
    }

    /// The header of a class constructor. `derived` is `ClassDefinition::Super() != nullptr`,
    /// which decides both the `super` call shape and the implicit-return check.
    pub(crate) fn constructor(params: &[aim::Parameter], derived: bool) -> Header {
        let mut header = Header::new(params, false, false);
        header.constructor = Some(if derived {
            Constructor::Derived
        } else {
            Constructor::Base
        });
        header
    }

    /// The header of the constructor `ParserImpl::CreateImplicitMethod` synthesises for a class
    /// that declares none (`parser/parserImpl.cpp:3182-3250`).
    ///
    /// A **derived** class gets one rest parameter (`:3191-3199`), which is why its frame is one
    /// argument wider; `CompileFunctionParameterDeclaration` emits nothing for it because the
    /// constructor carries `GENERATED_CONSTRUCTOR` (`compiler/core/function.cpp:124-133`, the
    /// `continue` at the end of the loop body), so the parameter never materialises a value.
    pub(crate) fn implicit_constructor(derived: bool) -> Header {
        Header {
            params: usize::from(derived),
            names: Vec::new(),
            defaults: Vec::new(),
            constructor: Some(if derived {
                Constructor::Derived
            } else {
                Constructor::Base
            }),
            refusal: None,
            is_async: false,
            is_generator: false,
            has_this: true,
            concurrent: false,
            sendable: false,
        }
    }

    /// The header of the parser's static initializer (`ParserImpl::CreateImplicitMethod`,
    /// `parser/parserImpl.cpp:3166-3168`, `:3182-3214`).
    ///
    /// It declares no parameter, so its frame is the three mandatory registers
    /// (`Compiler::CompileClassInitializer`, `compiler/core/function.cpp:167-213`), and it is
    /// not a constructor, so its implicit return is `ldundefined; returnundefined`
    /// (`FunctionBuilder::ImplicitReturn`, `compiler/function/functionBuilder.cpp:39-58`).
    pub(crate) fn static_initializer() -> Header {
        Header::plain(0)
    }

    /// The header of a hoisted closure: a `function () {}` expression or an arrow.
    ///
    /// The frame is the same one a method gets -- three mandatory registers in front of the
    /// declared parameters (`ARROW_MANDATORY_PARAMS` / `FUNCTION_MANDATORY_PARAMS` both have
    /// three entries, `binder/binder.h:192-196`) -- so only the `this` binding differs, and it
    /// travels with the header because [`Walker::this_expression`] reads it.
    pub(crate) fn closure(params: &[aim::Parameter], has_this: bool, is_async: bool) -> Header {
        let mut header = Header::new(params, is_async, false);
        header.has_this = has_this;
        header
    }

    /// The header of the function the transformer wraps an `enum` in
    /// (`Transformer::CreateCallExpressionForTsEnum`, `parser/transformer/transformer.cpp:2125-2180`):
    /// one `FunctionExpression` parameter, the enum object the member assignments fill.
    ///
    /// It declares exactly one parameter, so its frame is one declared argument wider than a
    /// plain function's and its `FormalParamsLength()` is 1 -- the immediate the module body's
    /// `definefunc` carries.
    pub(crate) fn enumeration(name: &str) -> Header {
        Header {
            params: 1,
            names: vec![String::from(name)],
            defaults: Vec::new(),
            constructor: None,
            refusal: None,
            is_async: false,
            is_generator: false,
            has_this: true,
            concurrent: false,
            sendable: false,
        }
    }

    /// The header of a `namespace` declaration's IIFE: the transformer wraps the body in a
    /// function expression whose only parameter is the namespace object (`VisitTsModuleDeclaration`,
    /// `parser/transformer/transformer.cpp:2052-2066`, `CreateCallExpressionForTsModule`).
    pub(crate) fn namespace(name: &str) -> Header {
        Header {
            params: 1,
            names: vec![name.to_string()],
            defaults: vec![None],
            constructor: None,
            refusal: None,
            is_async: false,
            is_generator: false,
            has_this: true,
            concurrent: false,
            sendable: false,
        }
    }

    /// Why the header rules the body out, if it does.
    pub(crate) fn refusal(&self) -> Option<&'static str> {
        self.refusal
    }

    /// A header with no parameter names, for call sites whose body never resolves one.
    pub(crate) fn plain(params: usize) -> Header {
        Header {
            params,
            names: Vec::new(),
            defaults: Vec::new(),
            constructor: None,
            refusal: None,
            is_async: false,
            is_generator: false,
            has_this: true,
            concurrent: false,
            sendable: false,
        }
    }

    /// A body whose frame AIM does not describe: a component `LifecycleMember` carries its
    /// kind and its body, but not the parameter list the producer's frame is built from.
    pub(crate) fn unknown_frame(reason: &'static str) -> Header {
        Header {
            params: 0,
            names: Vec::new(),
            defaults: Vec::new(),
            constructor: None,
            refusal: Some(reason),
            is_async: false,
            is_generator: false,
            has_this: true,
            concurrent: false,
            sendable: false,
        }
    }
}

/// What a body item needs from the record it is compiled into.
///
/// A body is compiled before the record's items exist, and the two instructions that name a
/// literal array take the record's next `NewLiteralIndex()` at the moment they are emitted
/// (`PandaGen::AddLiteralBuffer`, `compiler/core/pandagen.cpp:306-312`), so the body cannot
/// build the literal itself: it asks the record, which owns the creation order. The same
/// argument holds for the two names a body cannot derive -- the class buffer a
/// `defineclasswithbuffer` addresses and the method item a hoisted closure is filed under --
/// both of which are `mangle`'s output, not the walker's.
pub(crate) trait BodyContext {
    /// Append `[count, (name, slot)...]` and return its index in `SkeletonProgram::literals`.
    fn push_scope_info(&mut self, slots: &[lexscope::LexSlot]) -> usize;

    /// `PandaGen::AddLiteralBuffer` (`compiler/core/pandagen.cpp:306-312`): append a tagged
    /// literal array -- an object or array literal's buffer -- and return its index.
    ///
    /// `None` when the caller has no literal table to append to (a unit test's bare body), in
    /// which case the body refuses instead of emitting an operand that cannot resolve.
    fn push_literal(&mut self, _values: LiteralArray) -> Option<usize> {
        None
    }

    /// The method item a class member is filed under, addressed by its AIM node. A generated
    /// class declaration names it in `definemethod` and `definegettersetterbyvalue`
    /// (`ir/base/classDefinition.cpp:271-321`). `None` when the member has no method item.
    fn member_method(&self, _node: usize) -> Option<String> {
        None
    }

    /// The record method a class's static initializer is filed under. The name is
    /// `mangle`'s, not the walker's, the way a member's is
    /// (`ClassDefinition::StaticInitialize`, `ir/base/classDefinition.cpp:330-332`).
    fn static_initializer_method(&self, _class: &str) -> Option<String> {
        None
    }

    /// The method item an `enum` declaration's call expression names, by the enum's source
    /// name: the synthesised function `#%#<name>` the transformer wraps the members in
    /// (`parser/transformer/transformer.cpp:2125-2180`).
    fn enum_method(&self, _name: &str) -> Option<String> {
        None
    }

    /// The record's literal index of a class's `defineclasswithbuffer` buffer, by the class'
    /// source name. `None` when the file has no such class (or has two with that name).
    fn class_buffer(&self, _class: &str) -> Option<usize> {
        None
    }

    /// The method item a hoisted closure is filed under, addressed by its AIM node.
    fn closure_method(&self, _node: usize) -> Option<String> {
        None
    }

    /// `true` when the module binds `name` anywhere the binder would find it, so the name is
    /// a module variable or a capture and **not** a global.
    fn declares(&self, _name: &str) -> bool {
        true
    }

    /// `true` when `name` has no binding anywhere in the module, which is the only case
    /// `Identifier::Compile` (`ir/expressions/identifier.cpp:38-65`) reaches
    /// `pg->TryLoadGlobalByName` (`compiler/core/pandagen.cpp:2304-2312`) with.
    fn is_global(&self, _name: &str) -> bool {
        false
    }

    /// The module-record index a regular `import` binding loads with.
    ///
    /// `LoadVar` sends a `ModuleVariable` that carries the `IMPORT` flag to
    /// `LoadExternalModuleVariable` (`compiler/core/pandagen.cpp:363-383`), whose operand is the
    /// binding's slot in the module record's **regular import** table
    /// (`compiler/core/pandagen.cpp:1903-1940`). `AssignIndexToModuleVariable` numbers that
    /// table from zero in its own order
    /// (`parser/module/sourceTextModuleRecord.cpp:175-205`), and the table is keyed on the
    /// local name, so the numbering is the record's sorted entry order
    /// (`compiler/core/emitter/moduleRecordEmitter.cpp:40-61`).
    fn external_module_vars(&self) -> std::collections::HashMap<String, u32> {
        std::collections::HashMap::new()
    }

    /// The module-record index a top-level declaration the file **exports** loads with, and
    /// whether the declaration is a `let`/`const`/`class` (which adds the hole check).
    ///
    /// `DeclFlagToVariableFlag` turns the declaration's `EXPORT` flag into
    /// `VariableFlags::LOCAL_EXPORT` (`binder/scope.h:1207-1218`), and `LoadVar` sends such a
    /// `ModuleVariable` to `LoadLocalModuleVariable` (`compiler/core/pandagen.cpp:363-383`,
    /// `:1888-1901`). `AssignIndexToModuleVariable` numbers the **local export** table from
    /// zero, one index per distinct local name in its sorted order
    /// (`parser/module/sourceTextModuleRecord.cpp:175-193`; the emitter reproduces the same
    /// numbering, `compiler/core/emitter/moduleRecordEmitter.cpp:82-113`).
    fn local_module_vars(&self) -> std::collections::HashMap<String, (u32, bool)> {
        std::collections::HashMap::new()
    }

    /// The module record's **namespace import** table, `(local name, module request index)`,
    /// in record order. `Hoisting::HoistNameSpaceImports`
    /// (`compiler/base/hoisting.cpp:92-104`) stores each entry at the end of the hoist with
    /// `getmodulenamespace <moduleRequestIdx_>`; a namespace import lives in a table of its own
    /// and takes no `ldexternalmodulevar` slot (`parser/module/sourceTextModuleRecord.cpp:187-193`).
    fn namespace_imports(&self) -> Vec<(String, u16)> {
        Vec::new()
    }

    /// The method item a `namespace` declaration's IIFE is filed under, keyed by the
    /// namespace's source name: the module entry's `definefunc` names it.
    fn namespace_method(&self, _name: &str) -> Option<String> {
        None
    }

    /// The method item a namespace member function is filed under, keyed by the AIM node:
    /// the IIFE body's hoisted `definefunc` names it.
    fn namespace_member(&self, _node: usize) -> Option<String> {
        None
    }

    /// The module scope's lexical slots, in `NextSlot()` order, as `(name, slot, check_hole)`.
    ///
    /// A module-scope `let`/`const`/`class` that some nested scope captured is stored in the
    /// module's own env (`func_main_0` is the module scope): `stlexvar 0x0, <slot>` /
    /// `ldlexvar 0x0, <slot>`, and the load is followed by
    /// `throw.undefinedifholewithname` for the three declared kinds
    /// (`compiler/base/lexenv.cpp:38-68`, `ExpandLoadLexVar`).
    fn module_slots(&self) -> Vec<(String, u32, bool)> {
        Vec::new()
    }

    /// The module scope's **sendable** env slots, `(name, slot, check_hole)`, in
    /// `NextSendableSlot()` order.
    ///
    /// A sendable class or function of the module scope is made lexical in this second env
    /// instead of the module's ordinary one (`binder/declaration.cpp:25-45`,
    /// `binder/variable.cpp:63-73`), so its loads and stores are
    /// `callruntime.ldsendablevar` / `callruntime.stsendablevar` at `sendableLevel`
    /// (`compiler/base/lexenv.cpp:57-61`, `:112-116`) rather than `ldlexvar` / `stlexvar`.
    fn sendable_slots(&self) -> Vec<(String, u32, bool)> {
        Vec::new()
    }

    /// Every module-scope binding the binder filed as a `ModuleVariable`: the `import`
    /// bindings and the top-level declarations the file exports.
    ///
    /// Such a binding has no register and no env slot (`ModuleScope::AddBinding`,
    /// `binder/scope.cpp:744-793`; `ModuleVariable::SetLexical` is a no-op,
    /// `binder/variable.cpp:82`), so the module env's `newlexenvwithname` count and its
    /// scope-info buffer must leave them out.
    fn module_variable_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// The module scope's register bindings, `(name, assignable)` in `Bindings()` (name) order:
    /// every module-level binding no nested scope captured (`FunctionRegScope`,
    /// `compiler/core/regScope.cpp:88-125`).
    fn module_registers(&self) -> Vec<(String, bool)> {
        Vec::new()
    }

    /// The method item a module-level function declaration is filed under, which its hoisted
    /// `definefunc` names (`Hoisting::HoistFunction`, `compiler/base/hoisting.cpp:69-90`).
    fn function_method(&self, _name: &str) -> Option<String> {
        None
    }

    /// The constructor's filed method name and `FormalParamsLength()`, the two names
    /// `defineclasswithbuffer` carries (`PandaGen::DefineClassWithBuffer`,
    /// `compiler/core/pandagen.cpp:1865-1875`).
    fn class_ctor(&self, _class: &str) -> Option<(String, u32)> {
        None
    }

    /// The length of the literal sequence, before a body that may refuse starts emitting.
    fn literal_mark(&self) -> usize {
        0
    }

    /// Drop every literal appended since `mark`.
    ///
    /// `NewLiteralIndex()` (`compiler/core/compilerContext.h:71`) is a creation counter, so a
    /// buffer left behind by a body that then refuses would move every later literal's index
    /// without anything referring to it: the whole file's literal ids would be off. The
    /// refusal path therefore puts the sequence back exactly where it was, the same way it
    /// throws the body's half-written instructions away.
    fn truncate_literals(&mut self, _mark: usize) {}
}

/// The literal array `AddLexicalVarNamesForDebugInfo` builds: the count first, then one
/// `(name, slot)` pair per entry, iterated in slot order because the producer's map is keyed
/// by the slot (`compiler/core/pandagen.cpp:317-325`, `binder/scope.h:578-586`).
pub(crate) fn scope_info_literal(slots: &[lexscope::LexSlot]) -> LiteralArray {
    let mut values = Vec::with_capacity(1 + 2 * slots.len());
    values.push(LiteralValue::Integer(slots.len() as u32));
    for (slot, entry) in slots.iter().enumerate() {
        values.push(LiteralValue::Str(entry.name.clone()));
        values.push(LiteralValue::Integer(slot as u32));
    }
    LiteralArray::new(values)
}

/// The function-entry lexical env a frame opens with, before its scope-info literal exists.
///
/// `Function::Compile` compiles the body first and calls `PandaGen::InitializeLexEnv` last
/// (`compiler/core/function.cpp:298-310`: body `:302`, env `:305`). The instruction itself is
/// front-allocated (`compiler/core/pandagen.cpp:276`), so it lands in front of the parameter
/// copies, but the buffer it names takes its `NewLiteralIndex()` at that later moment:
/// `NewLexicalEnv`'s debug branch calls `AddLexicalVarNamesForDebugInfo`
/// (`compiler/core/pandagen.cpp:2137-2146`), whose `AddLiteralBuffer`
/// (`:317-323`) is a creation counter. The bytes are therefore built before the body walk,
/// while the index they name is taken after it, so this type carries the two halves apart.
pub(in crate::aim::backend::abc::body) struct EntryEnv {
    /// The `newlexenv*` / `callruntime.newsendableenv` bytes, in emission order.
    instructions: Vec<u8>,
    /// The literal operand of `newlexenvwithname`, when the debug form was selected: the byte
    /// offset an `IdPatch` applies to, plus the slots `[count, (name, slot)...]` holds.
    scope_info: Option<(usize, Vec<lexscope::LexSlot>)>,
}

impl EntryEnv {
    /// No entry env: the function scope needs none, or its model refused.
    fn none() -> EntryEnv {
        EntryEnv {
            instructions: Vec::new(),
            scope_info: None,
        }
    }

    /// Take the scope-info literal's index and build the prelude the body prepends.
    ///
    /// This runs where the producer reaches `InitializeLexEnv`, i.e. after the body walk, so
    /// the buffer's `NewLiteralIndex()` is the next one the body's own literals left. A body
    /// that refuses calls it after [`roll_back_literals`], so the placeholder's env names the
    /// index that is current on that path.
    fn resolve(&self, context: Option<&mut dyn BodyContext>) -> Prelude {
        let mut patches = Vec::new();
        if let Some((at, slots)) = &self.scope_info {
            let Some(sink) = context else {
                // The debug form needs a literal table; without one there is nothing to name.
                return (Vec::new(), Vec::new());
            };
            let index = sink.push_scope_info(slots);
            patches.push(IdPatch::new(*at, IdRef::LiteralArray(index)));
        }
        (self.instructions.clone(), patches)
    }
}

/// Reborrow a `BodyContext` for [`EntryEnv::resolve`].
///
/// `Option::as_deref_mut` on `Option<&'a mut dyn BodyContext>` keeps `'a` on the returned
/// reference, which would outlive the binding; this helper reborrows for the call instead.
fn resolve_env(env: &EntryEnv, context: &mut Option<&mut dyn BodyContext>) -> Prelude {
    match context.as_mut() {
        Some(sink) => env.resolve(Some(&mut **sink)),
        None => env.resolve(None),
    }
}

/// Build the function-entry lexical-env instructions, when the function scope needs an env.
///
/// `PandaGen::InitializeLexEnv` runs before `PandaGen::CopyFunctionArguments` and both prepend
/// through a `FrontAllocator` (`compiler/core/pandagen.cpp:276-297`), which is why every
/// reference body puts `newlexenv*` in front of the parameter copies. The scope-info buffer's
/// index is not taken here: see [`EntryEnv`] and [`EntryEnv::resolve`].
fn entry_env(model: &LexModel, report: &mut LowerReport, has_literal_table: bool) -> EntryEnv {
    let mut instructions = Vec::new();
    if let Some(reason) = model.refused {
        *report.lex_refused.entry(reason).or_default() += 1;
        return EntryEnv::none();
    }
    let mut scope_info = None;
    if model.need_env() {
        let count = model.slot_count();
        if has_literal_table {
            // `NewLexicalEnv` takes the scope-info branch when `IsDebug()`
            // (`compiler/core/pandagen.cpp:2139-2142`). The product build is a debug build:
            // every method of every reference file carries a DEBUG_INFO tag, so the branch is
            // live. The operand is left for `resolve`; its patch position comes from the emit,
            // so the layout stays the ISA table's business.
            let mut patches = Vec::new();
            if newlexenv_with_scope_info(&mut instructions, &mut patches, count, 0).is_err() {
                return EntryEnv::none();
            }
            scope_info = patches.pop().map(|patch| (patch.at, model.slots.clone()));
        // No literal table to append to: `NewLexEnv`, the non-debug branch (`:2145`).
        } else if newlexenv(&mut instructions, count).is_err() {
            return EntryEnv::none();
        }
        report.lex_envs += 1;
    }
    // `InitializeLexEnv` creates the **sendable** env right after the ordinary one
    // (`compiler/core/pandagen.cpp:287-293`: `NewLexicalEnv` first, `NewSendableEnv` second),
    // with the scope's `SendableSlots()`. It has no scope-info buffer -- the sendable names are
    // absent from `AddLexicalVarNameAndType` (`binder/variable.cpp:63-73`) -- so it is the
    // unprefixed count form either way. The two envs are independent: a scope with sendable
    // slots and no ordinary ones still opens the sendable env.
    if model.sendable_count() > 0
        && new_sendable_env(&mut instructions, model.sendable_count()).is_err()
    {
        return EntryEnv::none();
    }
    EntryEnv {
        instructions,
        scope_info,
    }
}

/// `PandaGen::NewSendableEnv` (`compiler/core/pandagen.cpp:2153-2158`):
/// `callruntime.newsendableenv <count>`, `callruntime.widenewsendableenv` above `MAX_INT8`.
fn new_sendable_env(out: &mut Vec<u8>, count: u32) -> Result<(), &'static str> {
    if count <= MAX_INT8_COUNT {
        emit(
            out,
            "callruntime.newsendableenv",
            OP_PREF_IMM_8,
            &[u64::from(count)],
        )
    } else {
        emit(
            out,
            "callruntime.widenewsendableenv",
            OP_PREF_IMM_16,
            &[u64::from(count)],
        )
    }
}

/// `PandaGen::NewLexEnv` (`compiler/core/pandagen.cpp:2063-2066`): 8-bit form, `wide.` above
/// `MAX_INT8`.
pub(in crate::aim::backend::abc::body) fn newlexenv(
    out: &mut Vec<u8>,
    count: u32,
) -> Result<(), &'static str> {
    if count <= MAX_INT8_COUNT {
        emit(out, "newlexenv", OP_IMM_8, &[u64::from(count)])
    } else {
        emit(out, "wide.newlexenv", OP_PREF_IMM_16, &[u64::from(count)])
    }
}

/// `PandaGen::NewLexEnvWithScopeInfo` (`compiler/core/pandagen.cpp:2074-2080`): the count, then
/// the `literalarray_id` of the scope-info buffer.
pub(in crate::aim::backend::abc::body) fn newlexenv_with_scope_info(
    out: &mut Vec<u8>,
    patches: &mut Vec<IdPatch>,
    count: u32,
    literal: usize,
) -> Result<(), &'static str> {
    let (mnemonic, format) = if count <= MAX_INT8_COUNT {
        ("newlexenvwithname", OP_IMM_8_ID_16)
    } else {
        ("wide.newlexenvwithname", OP_PREF_IMM_16_ID_16)
    };
    let at = out.len();
    emit(out, mnemonic, format, &[u64::from(count), 0])?;
    // The id operand is the second one; where its bytes start is the ISA table's business.
    let field = id_field(mnemonic, format, 1)?;
    patches.push(IdPatch::new(at + field, IdRef::LiteralArray(literal)));
    Ok(())
}

/// A method item for a source method: `<static>`, with a body only when the source had one.
pub(crate) fn record_method(
    name: &str,
    body: Option<&aim::Block>,
    header: Header,
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    let method = SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC);
    match body {
        None => method,
        Some(block) => {
            let (code, outcome) = method_body(block, header, report, context);
            method.with_code(code).with_outcome(outcome)
        }
    }
}

/// A method item the product has but AIM only describes structurally.
///
/// A component's `build` becomes `initialRender`, whose body is the render frame: AIM carries
/// the frame, not the statement list the producer compiled it from. The body therefore degrades
/// (and is counted as `component-build`).
pub(crate) fn synthesised_method(
    name: &str,
    header: Header,
    report: &mut LowerReport,
) -> SkeletonMethod {
    degraded_method(name, "component-build", header.params, report)
}

/// The constructor the parser synthesises for a class with none
/// (`ParserImpl::CreateImplicitMethod`, `parser/parserImpl.cpp:3182-3250`).
///
/// The shape is the parser's `super(...args)` for a derived class plus the field statements the
/// transformer moved in, and it ends with the constructor's implicit `this` return
/// (`FunctionBuilder::ImplicitReturn`, `compiler/function/functionBuilder.cpp:39-73`). A body
/// this walker cannot lower refuses as a whole, exactly like any other body.
pub(crate) fn implicit_constructor_body(
    name: &str,
    derived: bool,
    fields: &[(&str, &aim::Expression)],
    sendable: bool,
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    let header = Header::implicit_constructor(derived);
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let module_variables = external_module_vars(&context);
    let local_export_vars = local_module_vars(&context);
    let module_slots = module_env_slots(&context);
    let mut walker = match Walker::new(&header, context) {
        // A field initialiser reads the same names a method body does: an `import` binding is
        // a module variable (`compiler/core/pandagen.cpp:363-383`) and a module-scope
        // `let`/`const`/`class` is one env up (`binder/scope.cpp:94-146`). This frame opens no
        // env of its own, so the module env is at level 0.
        Ok(walker) => walker
            .with_module_variables(module_variables)
            .with_local_module_vars(local_export_vars)
            .with_module_env(module_slots, 0),
        Err(reason) => return degraded_method(name, reason, header.params, report),
    };
    let walked = walker.implicit_constructor(fields, sendable);
    let label = match walked {
        Ok(label) => label,
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            return degraded_method(name, reason, header.params, report);
        }
    };
    match finish_body(walker, label, EntryEnv::none(), mark) {
        Ok((label, code)) => {
            *report.body_shapes.entry(label).or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(code)
                .with_outcome(label)
        }
        Err((reason, _)) => degraded_method(name, reason, header.params, report),
    }
}

/// The class's static initializer body: `Compiler::CompileClassInitializer`
/// (`compiler/core/function.cpp:167-213`) with `isStatic = true` (`:236-240`).
///
/// `GetThis` into a register, one `CompileField` per static property in class-body order, then
/// the producer's implicit return. The `finally`-less, `catch`-less body has no entry env: the
/// function binds nothing of its own.
pub(crate) fn static_initializer_body(
    name: &str,
    items: &[StaticItem<'_>],
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    let header = Header::static_initializer();
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let module_variables = external_module_vars(&context);
    let local_export_vars = local_module_vars(&context);
    let module_slots = module_env_slots(&context);
    let mut walker = match Walker::new(&header, context) {
        // A static field initialiser reads module bindings the way any body does, and this
        // frame opens no env of its own, so a module-scope binding is at level 0
        // (`binder/scope.cpp:94-146`).
        Ok(walker) => walker
            .with_module_variables(module_variables)
            .with_local_module_vars(local_export_vars)
            .with_module_env(module_slots, 0),
        Err(reason) => return degraded_method(name, reason, header.params, report),
    };
    let label = match walker.static_initializer(items) {
        Ok(()) => "static-initializer",
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            return degraded_method(name, reason, header.params, report);
        }
    };
    match finish_body(walker, label, EntryEnv::none(), mark) {
        Ok((label, code)) => {
            *report.body_shapes.entry(label).or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(code)
                .with_outcome(label)
        }
        Err((reason, _)) => degraded_method(name, reason, header.params, report),
    }
}

/// The body of the function an `enum` is wrapped in: one assignment per member.
///
/// `Transformer::CreateCallExpressionForTsEnum` (`parser/transformer/transformer.cpp:2125-2180`)
/// builds a `ScriptFunction` whose body is the members' statements, and
/// `CreateTsEnumMember*` (`:2240-2320`) gives each of them the shape the reference body has:
/// a numeric member is `E[E["<name>"] = <value>] = "<name>"`, a string member is
/// `E["<name>"] = "<value>"`. The function's implicit return is the usual
/// `ldundefined; returnundefined` (`FunctionBuilder::ImplicitReturn`,
/// `compiler/function/functionBuilder.cpp:39-58`).
pub(crate) fn enum_body(
    name: &str,
    enumeration: &aim::EnumDeclaration,
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    let header = Header::enumeration(&enumeration.name);
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let mut walker = match Walker::new(&header, context) {
        Ok(walker) => walker,
        Err(reason) => return degraded_method(name, reason, header.params, report),
    };
    let label = match walker.enumeration_body(enumeration) {
        Ok(()) => "enum",
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            return degraded_method(name, reason, header.params, report);
        }
    };
    match finish_body(walker, label, EntryEnv::none(), mark) {
        Ok((label, code)) => {
            *report.body_shapes.entry(label).or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(code)
                .with_outcome(label)
        }
        Err((reason, _)) => degraded_method(name, reason, header.params, report),
    }
}

/// A namespace's IIFE body: the transformer's synthesized statement list, generated from the
/// declaration (`VisitTsModuleDeclaration`, `parser/transformer/transformer.cpp:2052-2066`).
///
/// The body is the namespace's own function scope: the hoist defines every member function
/// (`Hoisting::HoistFunction`, `compiler/base/hoisting.cpp:69-90`), the statements run in
/// source order, and each exported member is installed by the `Ns.member = member` statement
/// `VisitExportNamedVariable` (`:1815-1847`) appends after its declaration.
pub(crate) fn namespace_body(
    name: &str,
    namespace: &aim::NamespaceDeclaration,
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    let header = Header::namespace(&namespace.name);
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let (statements, members) = namespace_statements(namespace);
    let replaced = namespace_replaced_bindings(namespace);
    let model = lexscope::model(&header.names, &statements, true);
    // `InitializeLexEnv` is the last step of `Function::Compile`
    // (`compiler/core/function.cpp:298-310`), so the scope-info buffer's index is taken after
    // the body walk: the instructions are built here, the index by `finish_body`.
    let env = entry_env(&model, report, context.is_some());
    let module_variables = external_module_vars(&context);
    let module_slots = module_env_slots(&context);
    let sendable_slots = sendable_env_slots(&context);
    let local_export_vars = local_module_vars(&context);
    let mut walker = match Walker::new(&header, context) {
        Ok(walker) => walker
            .with_own_slots(model.slots.clone(), model.slot_sites.clone())
            .with_class_envs(model.classes.clone())
            .with_sendable_slots(sendable_slots)
            .with_module_variables(module_variables)
            .with_local_module_vars(local_export_vars)
            .with_module_env(module_slots, u32::from(model.need_env())),
        Err(reason) => return degraded_method(name, reason, header.params, report),
    };
    let label = match walker.namespace_body(&statements, &members, &replaced) {
        Ok(()) => "namespace",
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            return degraded_method(name, reason, header.params, report);
        }
    };
    match finish_body(walker, label, env, mark) {
        Ok((label, code)) => {
            *report.body_shapes.entry(label).or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(code)
                .with_outcome(label)
        }
        Err((reason, _)) => degraded_method(name, reason, header.params, report),
    }
}

/// The transformer's view of a namespace body: each exported declaration followed by the
/// member store `VisitExportNamedVariable` builds, and every other statement as written.
/// The returned map keys a hoisted function's source name to `(AIM node, params)` -- the
/// **original** declaration's node, because that is the address the record's method table is
/// keyed by -- so the IIFE's `definefunc` can name its method item.
fn namespace_statements(
    namespace: &aim::NamespaceDeclaration,
) -> (
    Vec<aim::Statement>,
    std::collections::HashMap<String, (usize, usize)>,
) {
    let mut statements = Vec::new();
    let mut members = std::collections::HashMap::new();
    let span = namespace.span;
    for statement in &namespace.body {
        let aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) =
            statement
        else {
            statements.push(statement.clone());
            continue;
        };
        let Some(declaration) = export.declaration.as_deref() else {
            continue;
        };
        match declaration {
            aim::Declaration::Function(function) => {
                members.insert(
                    function.name.clone(),
                    (
                        function as *const aim::FunctionDeclaration as usize,
                        function.params.len(),
                    ),
                );
                statements.push(aim::Statement::Declaration(aim::Declaration::Function(
                    function.clone(),
                )));
                statements.push(namespace_member_store(
                    &namespace.name,
                    &function.name,
                    namespace_member_reference(&function.name, span),
                    span,
                ));
            }
            aim::Declaration::Class(class) => {
                statements.push(aim::Statement::Declaration(aim::Declaration::Class(
                    class.clone(),
                )));
                statements.push(namespace_member_store(
                    &namespace.name,
                    &class.name,
                    namespace_member_reference(&class.name, span),
                    span,
                ));
            }
            aim::Declaration::Variable(variable) => {
                for declarator in &variable.declarations {
                    let Some(init) = &declarator.init else {
                        continue;
                    };
                    let aim::BindingPattern::Identifier(member) = &declarator.binding else {
                        statements.push(aim::Statement::Declaration(aim::Declaration::Variable(
                            variable.clone(),
                        )));
                        continue;
                    };
                    statements.push(namespace_member_store(
                        &namespace.name,
                        member,
                        (*init).clone(),
                        span,
                    ));
                }
            }
            other => statements.push(aim::Statement::Declaration(other.clone())),
        }
    }
    (statements, members)
}

/// The names an **exported** namespace member declaration binds whose declaration statement the
/// transformer replaces.
///
/// `VisitExportNamedVariable` (`parser/transformer/transformer.cpp:1815-1847`) rewrites
/// `export const X = 1` into the single statement `Ns.X = 1`: the declaration itself is dropped,
/// so no instruction ever stores `X`. The binder, however, ran on the **TS** body before that
/// rewrite (`Binder::BuildTSModule` files the block's declarations in the module declaration's
/// function scope, `binder/scope.cpp:110-132`) and the name stays a `LocalVariable` of the
/// IIFE's scope, which `FunctionRegScope` hands a register (`compiler/core/regScope.cpp:104-119`).
/// That register is allocated and never touched -- measured on the reference, whose
/// `#&#NsHost` body has a frame one register wider than its instruction stream needs (7 vs the
/// 6 `reusable-guard-boundary` bodies of the same shape use).
///
/// Function and class declarations are **not** in this list: `VisitExportNamedVariable` keeps
/// their declaration (`res.push_back(VisitTSNode(decl))`), so their binding is emitted and reads
/// its own register.
fn namespace_replaced_bindings(namespace: &aim::NamespaceDeclaration) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for statement in &namespace.body {
        let aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(export)) =
            statement
        else {
            continue;
        };
        if export.source.is_some() {
            continue;
        }
        let Some(aim::Declaration::Variable(variable)) = export.declaration.as_deref() else {
            continue;
        };
        // `var` is assignable, `let` is assignable, `const` is not
        // (`DeclFlagToVariableFlag`, `binder/scope.h:1207-1218`); the flag only matters if the
        // body reads the name, which the transform leaves possible.
        let assignable = matches!(
            variable.kind,
            aim::VariableKind::Var | aim::VariableKind::Let
        );
        for declarator in &variable.declarations {
            if let aim::BindingPattern::Identifier(name) = &declarator.binding {
                out.push((name.clone(), assignable));
            }
        }
    }
    out
}

/// `Ns.member = value;` -- `VisitExportNamedVariable`'s member store
/// (`parser/transformer/transformer.cpp:1815-1847`).
fn namespace_member_store(
    namespace: &str,
    member: &str,
    value: aim::Expression,
    span: aim::AimSpan,
) -> aim::Statement {
    let object = namespace_member_reference(namespace, span);
    let target = aim::Expression::StaticMember(aim::StaticMemberExpression {
        object: Box::new(object),
        property: member.to_string(),
        optional: false,
        span,
    });
    aim::Statement::Expression(aim::ExpressionStatement {
        expression: aim::Expression::Assignment(aim::AssignmentExpression {
            left: aim::AssignmentTarget::Expression(Box::new(target)),
            operator: "=".to_string(),
            right: Box::new(value),
            span,
        }),
        span,
    })
}

fn namespace_member_reference(name: &str, span: aim::AimSpan) -> aim::Expression {
    aim::Expression::Identifier(aim::Identifier {
        name: name.to_string(),
        span,
    })
}

/// The IIFE argument `Ns || (Ns = {})` (`CreateCallExpressionArguments`,
/// `parser/transformer/transformer.cpp:2180-2212`).
pub(in crate::aim::backend::abc::body) fn namespace_argument(
    name: &str,
    span: aim::AimSpan,
) -> aim::Expression {
    let read = || namespace_member_reference(name, span);
    let value = aim::Expression::Object(aim::ObjectExpression {
        properties: Vec::new(),
        span,
    });
    let assignment = aim::Expression::Assignment(aim::AssignmentExpression {
        left: aim::AssignmentTarget::Expression(Box::new(read())),
        operator: "=".to_string(),
        right: Box::new(value),
        span,
    });
    aim::Expression::Logical(aim::LogicalExpression {
        left: Box::new(read()),
        operator: "||".to_string(),
        right: Box::new(assignment),
        span,
    })
}

/// What a body contributes **before** its statement code: the function-entry env bytes and the
/// id operands inside them, already resolved (see [`EntryEnv::resolve`]).
type Prelude = (Vec<u8>, Vec<IdPatch>);

/// The producer's `{}` body bytes, preceded by the function-entry env when the scope needs one.
///
/// `InitializeLexEnv` is part of a function's entry, not of its statement code
/// (`compiler/core/pandagen.cpp:272-283`), so a body whose statements this batch cannot lower
/// still opens with the env its bindings call for. The rest of the placeholder is unchanged.
fn placeholder_body(params: usize, prelude: Prelude, stores: &[Option<u32>]) -> SkeletonCode {
    let base = undefined_body_with(params, stores);
    let (mut instructions, patches) = prelude;
    if instructions.is_empty() {
        return base;
    }
    instructions.extend_from_slice(&base.instructions);
    SkeletonCode::new(base.num_vregs, base.num_args, instructions).with_id_patches(patches)
}

/// The record's entry, `func_main_0`.
///
/// Its **function scope is the module scope**, and the module scope is where the top-level
/// `let`/`const`/`class` bindings live. A reference to one of those from a class method or an
/// arrow is an ordinary capture (`binder/binder.cpp:320-327`), so the env belongs at the entry
/// of this body (`compiler/core/pandagen.cpp:272-283`).
///
/// The body is the file's top-level statement list, compiled in the module scope:
/// `ClassDeclaration::Compile` (`ir/statements/classDeclaration.cpp:46-70`) stores the class
/// through an `LReference` after `ClassDefinition::Compile` (`ir/base/classDefinition.cpp:377-405`)
/// emitted `defineclasswithbuffer`, module-level function declarations are hoisted with
/// `definefunc` (`compiler/base/hoisting.cpp:69-90`), and a module-scope binding is a register,
/// a lexical-env slot, or (for imports and exports) a module variable this batch does not
/// index. Anything else keeps the whole body degraded, counted under its reason.
pub(crate) fn module_entry_body(
    name: &str,
    statements: &[aim::Statement],
    params: usize,
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    // The module entry's function scope **is** the module scope, and that is the one scope for
    // which `Decl::NeedSetInSendableEnv` can hold: a sendable class or function of the module
    // takes `NextSendableSlot()` and is never named in this env
    // (`binder/declaration.cpp:25-45`, `binder/variable.cpp:63-73`). Modelling the scope without
    // the flag would put those names in `newlexenvwithname` and shift every later slot.
    let mut model = lexscope::model_module(statements);
    // The module entry's scope **is** the module scope, so its env holds exactly that scope's
    // `LocalVariable`s: a `ModuleVariable` never takes a slot (`binder/variable.cpp:82`,
    // `binder/scope.h:548`), and counting one would also shift every later slot's index.
    if let Some(context) = context.as_deref() {
        let module_variables = context.module_variable_names();
        model
            .slots
            .retain(|slot| !module_variables.contains(&slot.name));
    }
    if let Some(reason) = model.refused {
        *report.body_degraded.entry(reason).or_default() += 1;
        return SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
            .with_code(undefined_body(params))
            .with_outcome(reason);
    }
    let env = entry_env(&model, report, context.is_some());
    match generate_module_entry(&model, statements, params, env, context) {
        Ok(code) => {
            *report.body_shapes.entry("module-entry").or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(code)
                .with_outcome("module-entry")
        }
        Err((reason, prelude)) => {
            *report.body_degraded.entry(reason).or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(placeholder_body(params, prelude, &[]))
                .with_outcome(reason)
        }
    }
}

/// A method item the product carries whose body this batch does not generate, by reason.
///
/// The body is the producer's own `{}` bytes (parameter copies, then `returnundefined`), so
/// the item is structurally complete and only its behaviour is missing.
pub(crate) fn degraded_method(
    name: &str,
    reason: &'static str,
    params: usize,
    report: &mut LowerReport,
) -> SkeletonMethod {
    *report.body_degraded.entry(reason).or_default() += 1;
    SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
        .with_code(undefined_body(params))
        .with_outcome(reason)
}

/// The source shapes a degraded body's entry-env model reads: the statement list, or the
/// single expression an arrow's body is, plus whether the function binds `this`.
pub(crate) struct DegradedBodySource<'a> {
    pub(crate) statements: Option<&'a [aim::Statement]>,
    pub(crate) expression: Option<&'a aim::Expression>,
    pub(crate) has_this: bool,
}

/// A body this batch does not generate, but whose **entry env** the producer still creates.
///
/// `Function::Compile` compiles the body first and calls `InitializeLexEnv` afterwards
/// (`compiler/core/function.cpp:298-310`, body `:302`, env `:305`), and that call does not
/// depend on what the body compiled to. The env buffer is therefore part of the *frame*: its
/// scope-info literal is allocated whenever the function is compiled, whether or not this
/// batch can lower its statements. The model needs only the function's own scope (its
/// parameters and its top-level declarations) plus the closures nested inside it, and AIM
/// carries both even for the shapes the walker refuses.
pub(crate) fn degraded_body_with_env(
    name: &str,
    reason: &'static str,
    header: &Header,
    source: DegradedBodySource<'_>,
    report: &mut LowerReport,
    mut context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    *report.body_degraded.entry(reason).or_default() += 1;
    let model = match (source.statements, source.expression) {
        (_, Some(expression)) => {
            lexscope::model_expression(&header.names, expression, source.has_this)
        }
        (Some(statements), None) => lexscope::model(&header.names, statements, source.has_this),
        // Nothing to model (a synthesised frame with no source body): the entry env then has
        // no slots, so the body is byte-identical to the plain degraded one.
        (None, None) => lexscope::LexModel::default(),
    };
    let env = entry_env(&model, report, context.is_some());
    let prelude = resolve_env(&env, &mut context);
    let stores = entry_stores(&header.names, header.has_this, &model.slots);
    SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
        .with_code(placeholder_body(header.params, prelude, &stores))
        .with_outcome(reason)
}

/// The source shapes a closure's body has: a statement list, or the single expression an
/// arrow's body is, plus whether the closure binds `this` of its own.
#[derive(Clone, Copy)]
pub(crate) struct ClosureSource<'a> {
    pub(crate) block: Option<&'a aim::Block>,
    pub(crate) expression: Option<&'a aim::Expression>,
    pub(crate) has_this: bool,
}

/// One function a closure body is nested in, as the binder sees it.
///
/// A closure is a method item of its own (`Function::Compile`,
/// `compiler/core/function.cpp:298-316`), so a name its body does not bind is resolved up the
/// lexical chain: `Scope::Find` walks the enclosing scopes and returns the `lexLevel` an
/// `ldlexvar` needs (`binder/scope.cpp:94-146`), and `ExpandLoadLexVar` loads the variable from
/// that environment (`compiler/base/lexenv.cpp:38-68`). AIM keeps a closure inside its parent's
/// body, so the frames are rebuilt from the parent's own source: its parameters, its statements
/// and whether it binds `this`.
#[derive(Clone, Copy)]
pub(crate) struct EnclosingFrame<'a> {
    /// The declared parameters, or `None` when AIM does not carry the parameter list (a
    /// component's lifecycle member): the frame's slot numbering is then unknown.
    pub(crate) params: Option<&'a [aim::Parameter]>,
    /// The frame's body: a statement list, or the single expression an arrow body is.
    pub(crate) body: Option<&'a aim::Block>,
    pub(crate) expression: Option<&'a aim::Expression>,
    /// `true` when the frame binds its own `this`; an arrow does not
    /// (`ARROW_MANDATORY_PARAMS`, `binder/binder.h:192-196`).
    pub(crate) has_this: bool,
    /// The class body this frame receives transformer-moved instance-property initialisers
    /// from, when the frame is that class's constructor.
    ///
    /// A public instance property's initialiser is not compiled where it is written: the TS
    /// branch of `ResolveReference` files it in the constructor's scope
    /// (`binder/binder.cpp:860-872`), and `VisitInstanceProperty` rewrites it into a
    /// `this.<key> = <value>` statement at the top of the constructor body. AIM keeps the `.ts`
    /// shape -- the property list -- not the rewritten body, so a name such an initialiser
    /// captures (in practice `this`) has to be read from the members, not from the body.
    pub(crate) moved_from: Option<&'a [aim::ClassElement]>,
    /// `true` when the closures filed against this frame are a **moved** instance-property
    /// initialiser rather than statements of the constructor body.
    ///
    /// `Helpers::GetContainingConstructor` walks the `this` node's AST parents outward and
    /// returns the first enclosing function that is not an arrow (`util/helpers.cpp:318-335`);
    /// `ThisExpression::Compile` emits `throw.ifsupernotcorrectcall` only when that function is
    /// a constructor of a derived class (`ir/expressions/thisExpression.cpp:43-46`). An arrow
    /// written in the constructor body reaches it, but `Transformer::VisitInstanceProperty`
    /// (`parser/transformer/transformer.cpp:671-735`) rewrites a property initialiser into a
    /// `this.<key> = <value>` statement in that body while the initialiser's own nodes keep
    /// their `ClassProperty` parent, so an arrow inside one stops before the constructor and
    /// gets no guard. The record still files that chain against the constructor frame -- the
    /// initialiser does run in its scope, which is what the env model needs -- so this bit is
    /// what tells the two apart.
    pub(crate) from_moved_initializer: bool,
}

/// The scope chain above one closure body: what a name the body does not bind resolves to.
///
/// `level` is not a count of functions: it is the number of **env-bearing** `VariableScope`s
/// crossed before the scope that owns the variable (`binder/scope.cpp:115-132`), which is why a
/// frame that never took a slot does not raise it. The closure's own scope is the first hop when
/// it created an env (`InitializeLexEnv`, `compiler/core/pandagen.cpp:272-283`).
pub(in crate::aim::backend::abc::body) struct Captures {
    /// The closure's own env: `NeedLexEnv()` of its modelled scope.
    pub(in crate::aim::backend::abc::body) own_needs_env: bool,
    /// The enclosing functions, outermost first. `None` where the frame's scope could not be
    /// modelled; a load that would have to cross it is refused rather than guessed.
    pub(in crate::aim::backend::abc::body) frames: Vec<Option<CaptureFrame>>,
    /// The module scope's lexical slots, `(name, slot, check_hole)` (`BodyContext::module_slots`).
    pub(in crate::aim::backend::abc::body) module: Vec<(String, u32, bool)>,
    /// The compiled body's own source position, when the caller knows it: every enclosing
    /// frame resolves a name to the declaration nearest at or before this position. Without it
    /// (`None`) a name resolves to the first slot that carries it, which is what the unit tests
    /// that build a frame by hand expect.
    pub(in crate::aim::backend::abc::body) position: Option<u32>,
    /// `true` when an arrow body's captured `this` must be followed by
    /// `throw.ifsupernotcorrectcall`: the enclosing frames are arrows only and their `this`
    /// owner is a derived class constructor reached without the transformer's move
    /// (`Helpers::GetContainingConstructor`, `util/helpers.cpp:318-335`; see
    /// [`EnclosingFrame::from_moved_initializer`]).
    pub(in crate::aim::backend::abc::body) super_guard: bool,
}

pub(in crate::aim::backend::abc::body) struct CaptureFrame {
    pub(in crate::aim::backend::abc::body) slots: Vec<lexscope::LexSlot>,
    /// The declaring site of each [`CaptureFrame::slots`] entry, aligned with it.
    pub(in crate::aim::backend::abc::body) sites: Vec<aim::AimSpan>,
    pub(in crate::aim::backend::abc::body) needs_env: bool,
    /// The class scope's own env when this frame's function is a class member. `ClassScope` is
    /// a `VariableScope` (`binder/scope.h:850-863`), so it raises the level of every load that
    /// crosses it and owns the class's own name (`binder/scope.cpp:110-132`).
    pub(in crate::aim::backend::abc::body) class_slots: Vec<lexscope::LexSlot>,
    pub(in crate::aim::backend::abc::body) class_needs_env: bool,
}

/// The slot of `name` in one scope's slot list.
///
/// `site` is the declaring node's span. When it is known, a declaration **at or before** the
/// reference wins, and the nearest such declaration is the one the block scopes leave visible --
/// the four statement blocks of `list-item-comment`'s `initialRender` each declare
/// `itemCreation` / `deepRenderFunction`, and the second block's store and loads have to reach
/// their own two slots instead of the first block's. `None` keeps the older first-match rule,
/// which is what the unit tests that build frames by hand rely on.
pub(in crate::aim::backend::abc::body) fn slot_named(
    slots: &[lexscope::LexSlot],
    sites: &[aim::AimSpan],
    name: &str,
    position: Option<u32>,
) -> Option<usize> {
    let position = match position {
        Some(position) => position,
        None => return slots.iter().position(|slot| slot.name == name),
    };
    let mut best: Option<(u32, usize)> = None;
    let mut undeclared: Option<usize> = None;
    for (index, slot) in slots.iter().enumerate() {
        if slot.name != name {
            continue;
        }
        let site = sites.get(index).copied().unwrap_or_default();
        if site.start == 0 && site.end == 0 {
            // No declaration of its own: `this`, `4newTarget`, `arguments`, a hoisted `var`.
            undeclared.get_or_insert(index);
            continue;
        }
        if site.start <= position && best.is_none_or(|(start, _)| site.start >= start) {
            best = Some((site.start, index));
        }
    }
    best.map(|(_, index)| index).or(undeclared)
}

/// The mandatory captures `AddMandatoryParams` resolves on every arrow scope, in its order
/// (`binder/binder.cpp:1060-1069`). They are the only slots a moved initialiser may add: each is
/// a **delayed** slot, so its position is after every identifier slot of the scope.
const DELAYED_CAPTURES: [&str; 3] = ["4newTarget", "this", "arguments"];

/// The delayed slots the transformer-moved instance-property initialisers capture.
///
/// Each initialiser is modelled as the body of a function over the frame's own scope, which is
/// what the moved `this.<key> = <value>` statement is: the walk sees the arrows inside it one
/// function boundary down and records `this`/`new.target`/`arguments` on this scope exactly as
/// `binder/binder.cpp:1060-1069` does. `None` means the initialisers capture something this
/// model cannot place -- an identifier slot, or a shape `lexscope` refuses -- so the frame keeps
/// refusing instead of producing a slot list it cannot justify.
fn moved_initializer_slots(
    frame: &EnclosingFrame<'_>,
    names: &[String],
) -> Option<Vec<lexscope::LexSlot>> {
    let members = frame.moved_from?;
    let mut extra: Vec<lexscope::LexSlot> = Vec::new();
    for member in members {
        let aim::ClassElement::Property(property) = member else {
            continue;
        };
        // The same filter `class_methods` files the initialisers' closures under: a static or
        // `#`-private property goes to a static/instance initializer, not the constructor.
        if property.is_static || property.key.starts_with('#') {
            continue;
        }
        let Some(initializer) = &property.init else {
            continue;
        };
        let model = lexscope::model_expression(names, initializer, frame.has_this);
        if model.refused.is_some() {
            return None;
        }
        for slot in model.slots {
            if !DELAYED_CAPTURES.contains(&slot.name.as_str()) {
                return None;
            }
            if !extra.iter().any(|found| found.name == slot.name) {
                extra.push(slot);
            }
        }
    }
    Some(extra)
}

impl Captures {
    /// Rebuild every enclosing scope's model, the same way the frame's own body was measured.
    ///
    /// `classes` runs parallel to `enclosing`: `Some(class)` where that frame's function is a
    /// member of the class, so the chain also carries the class scope's env.
    pub(in crate::aim::backend::abc::body) fn build(
        enclosing: &[EnclosingFrame<'_>],
        classes: &[Option<&aim::ClassDeclaration>],
        own: &LexModel,
        module: Vec<(String, u32, bool)>,
    ) -> Captures {
        let mut frames = Vec::with_capacity(enclosing.len());
        // `Helpers::GetContainingConstructor` (`util/helpers.cpp:318-335`) walks the functions
        // enclosing a `this` node outward and stops at the first one that is not an arrow; the
        // guard is emitted when that function is a constructor whose class has a super
        // (`ir/expressions/thisExpression.cpp:43-46`). The frames are outermost first, so a
        // derived constructor raises the flag, every arrow above it keeps it, and any other
        // frame clears it: a plain function binds its own `this`, so the walk stops there.
        // A moved initialiser's frame does not raise it: that initialiser's nodes keep their
        // `ClassProperty` parent and never reach the constructor (see
        // [`EnclosingFrame::from_moved_initializer`]).
        let mut super_guard = false;
        for (index, frame) in enclosing.iter().enumerate() {
            let derived = classes
                .get(index)
                .copied()
                .flatten()
                .is_some_and(|class| class.extends.is_some());
            super_guard = (super_guard && !frame.has_this)
                || (frame.moved_from.is_some() && derived && !frame.from_moved_initializer);
            let Some(params) = frame.params else {
                // A frame whose scope is not modelled stops the walk above it.
                super_guard = false;
                frames.push(None);
                continue;
            };
            let names: Vec<String> = params
                .iter()
                .map(|parameter| match &parameter.binding {
                    aim::BindingPattern::Identifier(name) => name.clone(),
                    // A pattern parameter refuses the body through `Header::refusal`, so the
                    // model never needs its names; an empty one keeps the slot order.
                    _ => String::new(),
                })
                .collect();
            let model = match (frame.body, frame.expression) {
                (Some(block), _) => lexscope::model(&names, &block.statements, frame.has_this),
                (None, Some(expression)) => {
                    lexscope::model_expression(&names, expression, frame.has_this)
                }
                // No body AIM can read: the frame's scope is unknown.
                (None, None) => {
                    frames.push(None);
                    continue;
                }
            };
            if model.refused.is_some() {
                // The model refused, so `entry_lex_env` emitted no env for that frame: nothing
                // above it can be loaded.
                frames.push(None);
                continue;
            }
            let mut slots = model.slots;
            let mut sites = model.slot_sites;
            // A moved initialiser is an ordinary statement of the constructor body, so what it
            // captures is captured by that body. Only the three **delayed** mandatory captures
            // are taken here: `AddMandatoryParams` resolves them after every identifier slot
            // (`binder/binder.cpp:1021-1074`), so appending them after the body's slots is their
            // real position. An identifier slot found only inside an initialiser would have to
            // be interleaved with the body's and this model cannot see that order, and a scope
            // whose body already carries a delayed capture needs the initialisers' arrows
            // interleaved with the body's arrows -- in both cases the extension is not taken and
            // the frame keeps the model it had (`moved_initializer_slots` returns `None`).
            if let Some(extra) = moved_initializer_slots(frame, &names) {
                if !slots
                    .iter()
                    .any(|slot| DELAYED_CAPTURES.contains(&slot.name.as_str()))
                {
                    for slot in &extra {
                        sites.push(aim::AimSpan::default());
                        slots.push(slot.clone());
                    }
                }
            }
            let needs_env = !slots.is_empty();
            // The class scope this frame's function is a member of, when the caller named it.
            let class_env = classes
                .get(frames.len())
                .copied()
                .flatten()
                .and_then(lexscope::class_env);
            let (class_slots, class_needs_env) = match class_env {
                Some(env) => {
                    let needs_env = env.need_env();
                    (env.slots, needs_env)
                }
                None => (Vec::new(), false),
            };
            frames.push(Some(CaptureFrame {
                slots,
                sites,
                needs_env,
                class_slots,
                class_needs_env,
            }));
        }
        Captures {
            own_needs_env: own.need_env(),
            frames,
            module,
            position: None,
            super_guard,
        }
    }

    /// The same chain, for a closure whose source position is known: see
    /// [`slot_named`] for what the position buys.
    fn with_position(mut self, position: Option<u32>) -> Captures {
        self.position = position;
        self
    }

    /// The `(level, slot, check_hole)` an `ldlexvar` of `name` takes, when the name is a lexical
    /// binding of an enclosing scope.
    ///
    /// This is `Scope::Find`'s walk (`binder/scope.cpp:94-146`): every env-bearing scope left
    /// before the owning one raises the level, the closure's own included, and the owning
    /// scope's own env is not counted. A frame whose scope is unknown stops the walk, because
    /// the level and the slot above it would both be guesses.
    ///
    /// Within one frame the order is the scope chain's: the function scope is innermost, and
    /// the class scope it is a member of sits directly outside it (`ClassScope` is the
    /// function's parent), so its env is counted after the function's own.
    pub(in crate::aim::backend::abc::body) fn resolve(
        &self,
        name: &str,
    ) -> Option<(u32, u32, bool)> {
        self.resolve_at(name, self.position)
    }

    /// [`Captures::resolve`] for one reference's source position: the enclosing frame's
    /// declaration is the nearest one at or before the reference, which is what the block
    /// scopes leave visible (`binder/variable.cpp:42-46`, [`slot_named`]).
    pub(in crate::aim::backend::abc::body) fn resolve_at(
        &self,
        name: &str,
        position: Option<u32>,
    ) -> Option<(u32, u32, bool)> {
        let mut level = u32::from(self.own_needs_env);
        for frame in self.frames.iter().rev() {
            let Some(frame) = frame else {
                return None;
            };
            // The position predicate picks the sibling block's own slot; a reference that
            // spells a name declared later in the same block (`deepRenderFunction` inside
            // `itemCreation`) lies before every declaration site, and the binder's answer there
            // is the block's one binding -- so the first-match rule is the fallback, not a
            // guess between two visible declarations.
            let slot = slot_named(&frame.slots, &frame.sites, name, position)
                .or_else(|| slot_named(&frame.slots, &frame.sites, name, None));
            if let Some(slot) = slot {
                return Some((level, slot as u32, frame.slots[slot].check_hole));
            }
            level += u32::from(frame.needs_env);
            if let Some(slot) = slot_named(&frame.class_slots, &[], name, position) {
                return Some((level, slot as u32, frame.class_slots[slot].check_hole));
            }
            level += u32::from(frame.class_needs_env);
        }
        self.module
            .iter()
            .find(|(slot_name, _, _)| slot_name == name)
            .map(|(_, slot, check_hole)| (level, *slot, *check_hole))
    }
}

/// A hoisted closure's body, compiled as its own method item.
///
/// `es2abc` hoists every function expression and arrow into a `MethodItem` and compiles it with
/// `Function::Compile`; the parent body only names it (`PandaGen::DefineFunction`,
/// `compiler/core/pandagen.cpp:1516-1529`, see `super::record::push_closure`). The closure's
/// frame is the method frame: three mandatory registers in front of the declared parameters
/// (`ARROW_MANDATORY_PARAMS` / `FUNCTION_MANDATORY_PARAMS`, `binder/binder.h:192-196`), so
/// `num_args = params + 3` holds for it too.
///
/// The entry env comes from the closure's **own** scope and does not depend on the body being
/// generated (`compiler/core/function.cpp:304-316`: body `:308`, env `:311`), which is why a
/// refused body keeps the
/// `newlexenvwithname` its bindings call for.
pub(crate) fn closure_body(
    name: &str,
    header: &Header,
    source: ClosureSource<'_>,
    enclosing: &[EnclosingFrame<'_>],
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    closure_body_at(name, header, source, enclosing, &[], None, report, context)
}

/// [`closure_body`] with the two facts a record knows and a hand-built frame does not: the
/// class each enclosing frame is a member of, and the closure's own source position.
#[allow(clippy::too_many_arguments)]
pub(crate) fn closure_body_at(
    name: &str,
    header: &Header,
    source: ClosureSource<'_>,
    enclosing: &[EnclosingFrame<'_>],
    classes: &[Option<&aim::ClassDeclaration>],
    position: Option<u32>,
    report: &mut LowerReport,
    mut context: Option<&mut dyn BodyContext>,
) -> SkeletonMethod {
    let model = match (source.block, source.expression) {
        (_, Some(expression)) => {
            lexscope::model_expression(&header.names, expression, source.has_this)
        }
        (Some(block), None) => lexscope::model(&header.names, &block.statements, source.has_this),
        // A synthesised frame with no source body: no scope, so no entry env either.
        (None, None) => lexscope::LexModel::default(),
    };
    let env = entry_env(&model, report, context.is_some());
    // The chain above the closure, rebuilt from AIM: the closure's own env is the first hop of
    // an outer load and every enclosing function is one more (`binder/scope.cpp:94-146`). The
    // module scope ends the chain and the record already knows its slots.
    let module_slots = context
        .as_ref()
        .map(|context| context.module_slots())
        .unwrap_or_default();
    let captures =
        Captures::build(enclosing, classes, &model, module_slots).with_position(position);
    // A header that brings machinery the walker does not model -- `async`, a generator, a rest
    // parameter, a destructuring pattern -- keeps the body out, counted under that reason. The
    // env above is a frame property, so it stays (see [`closure_body`]).
    let stores = entry_stores(&header.names, header.has_this, &model.slots);
    if let Some(reason) = header.refusal {
        *report.body_degraded.entry(reason).or_default() += 1;
        let prelude = resolve_env(&env, &mut context);
        return SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
            .with_code(placeholder_body(header.params, prelude, &stores))
            .with_outcome(reason);
    }
    match generate_closure(
        header,
        source,
        captures,
        model.slots.clone(),
        model.slot_sites.clone(),
        model.classes.clone(),
        env,
        context,
    ) {
        Ok(code) => {
            *report.body_shapes.entry("closure").or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(code)
                .with_outcome("closure")
        }
        Err((reason, prelude)) => {
            if std::env::var("HVOLT_TRACE_CLOSURE").is_ok() {
                eprintln!("[CLOSURE] {name} degraded reason={reason}");
            }
            *report.body_degraded.entry(reason).or_default() += 1;
            SkeletonMethod::new(name, ACC_PUBLIC | ACC_STATIC)
                .with_code(placeholder_body(header.params, prelude, &stores))
                .with_outcome(reason)
        }
    }
}

/// Generate a method body, degrading to `returnundefined` when the source shape is outside
/// what the walker lowers.
pub(in crate::aim::backend::abc::body) fn method_body(
    block: &aim::Block,
    header: Header,
    report: &mut LowerReport,
    context: Option<&mut dyn BodyContext>,
) -> (SkeletonCode, &'static str) {
    method_body_in_class(block, header, None, report, context)
}

/// [`method_body`] for a class member: the class scope is one env hop outside the method's own
/// function scope, and it owns the class's own name (`binder/scope.cpp:110-132`), so a method
/// that reads `X` inside `class X` resolves it through the class env the definition site
/// created.
pub(crate) fn method_body_in_class(
    block: &aim::Block,
    header: Header,
    class: Option<&aim::ClassDeclaration>,
    report: &mut LowerReport,
    mut context: Option<&mut dyn BodyContext>,
) -> (SkeletonCode, &'static str) {
    // `Transformer::VisitInstanceProperty` (`parser/transformer/transformer.cpp:670-735`)
    // turns every initialised instance property into a `this.<key> = <value>` statement in
    // the constructor body. AIM keeps the `.ts` shape -- the property list -- so the body walk
    // splices them in; a property whose store this walker cannot spell refuses the body.
    //
    // They are collected **before** the model because the binder resolved the references in
    // them while they were still class members (it runs on the TS tree, before the move), so a
    // closure in one of those values captures `this` -- and any parameter -- from *this*
    // function's scope. That capture is what makes `this` `LexicalBound()`
    // (`binder/binder.cpp:1021-1074`) and gives the constructor its own env.
    let (moved, moved_error) = match (header.constructor, class) {
        (Some(_), Some(class)) => match moved_instance_fields(class) {
            Ok(moved) => (moved, None),
            Err(reason) => (Vec::new(), Some(reason)),
        },
        _ => (Vec::new(), None),
    };
    let moved_values: Vec<&aim::Expression> = moved.iter().map(|(_, value)| *value).collect();
    // The binder's lexical model is built from the body before the body walk, so a shape the
    // walker then refuses still reports its env decision instead of hiding it behind the
    // degradation reason.
    let model = lexscope::model_with_moved(&header.names, &block.statements, &moved_values, true);
    // `InitializeLexEnv` and `CopyFunctionArguments` are frame properties, not statement code
    // (`compiler/core/function.cpp:296-316`: the body is compiled first, the env and the
    // argument copies are prepended afterwards), so a header this walker refuses still opens
    // with the `newlexenv*` its bindings call for and the `stlexvar` stores of the parameters
    // its own env holds (`compiler/core/pandagen.cpp:296-308`).
    let env = entry_env(&model, report, context.is_some());
    if let Some(reason) = header.refusal {
        *report.body_degraded.entry(reason).or_default() += 1;
        let prelude = resolve_env(&env, &mut context);
        return (
            placeholder_body(
                header.params,
                prelude,
                &entry_stores(&header.names, header.has_this, &model.slots),
            ),
            reason,
        );
    }
    let slots = model.slots.clone();
    let stores = entry_stores(&header.names, header.has_this, &slots);
    let own_needs_env = model.need_env();
    if let Some(reason) = moved_error {
        *report.body_degraded.entry(reason).or_default() += 1;
        let prelude = resolve_env(&env, &mut context);
        return (placeholder_body(header.params, prelude, &stores), reason);
    }
    // The class env of the method's own class, as a one-frame chain: its function scope has no
    // slots of its own (the chain starts at the method's scope), and the class scope sits
    // outside it.
    let captures = class.map(|class| {
        let class_env = lexscope::class_env(class);
        let frame = match class_env {
            Some(env) => {
                let needs_env = env.need_env();
                CaptureFrame {
                    slots: Vec::new(),
                    sites: Vec::new(),
                    needs_env: false,
                    class_slots: env.slots,
                    class_needs_env: needs_env,
                }
            }
            None => CaptureFrame {
                slots: Vec::new(),
                sites: Vec::new(),
                needs_env: false,
                class_slots: Vec::new(),
                class_needs_env: false,
            },
        };
        Captures {
            own_needs_env,
            frames: vec![Some(frame)],
            module: Vec::new(),
            position: None,
            // A class method binds its own `this`, so no arrow chain above it is involved.
            super_guard: false,
        }
    });
    match generate(
        block,
        &header,
        slots,
        model.slot_sites.clone(),
        model.classes.clone(),
        own_needs_env,
        captures,
        &moved,
        env,
        context,
    ) {
        Ok((label, code)) => {
            *report.body_shapes.entry(label).or_default() += 1;
            (code, label)
        }
        Err((reason, prelude)) => {
            *report.body_degraded.entry(reason).or_default() += 1;
            (placeholder_body(header.params, prelude, &stores), reason)
        }
    }
}

/// The instance-property initialisers `Transformer::VisitInstanceProperty`
/// (`parser/transformer/transformer.cpp:671-735`) moves into the constructor body: every
/// property that is not static, does not use a `#`-private name, and writes an initialiser, in
/// class-body order (`:690-694`). Each becomes `this.<key> = <value>` (`:704-732`).
///
/// A computed key is refused: the producer writes it as a computed-key statement plus an
/// element-access assignment (`:704-707`, `:720-727`), which this walk stores only for a
/// static name (`stobjbyname`).
fn moved_instance_fields(
    class: &aim::ClassDeclaration,
) -> Result<Vec<(&str, &aim::Expression)>, &'static str> {
    let mut moved = Vec::new();
    for member in &class.members {
        let aim::ClassElement::Property(property) = member else {
            continue;
        };
        // A `#`-private field's initialiser runs in the instance initializer
        // (`compiler/core/function.cpp:181-191`), never in the constructor.
        if property.is_static || property.key.starts_with('#') {
            continue;
        }
        let Some(initializer) = &property.init else {
            continue;
        };
        if property.computed {
            return Err("moved-initializer");
        }
        moved.push((property.key.as_str(), initializer));
    }
    Ok(moved)
}

/// Emit a body by walking its statements and expressions. `Err(reason)` refuses the *whole*
/// body: the caller replaces it with the producer's `{}` bytes and counts the reason, so no
/// half instruction stream ever escapes.
#[allow(clippy::too_many_arguments)]
fn generate(
    block: &aim::Block,
    header: &Header,
    own_slots: Vec<lexscope::LexSlot>,
    own_sites: Vec<aim::AimSpan>,
    classes: Vec<lexscope::ClassEnv>,
    // Whether this function's own scope opens an env: the first hop of an outer load
    // (`Scope::Find`'s `lexLevel`, `binder/scope.cpp:94-146`).
    own_needs_env: bool,
    captures: Option<Captures>,
    // The `this.<key> = <value>` statements `Transformer::VisitInstanceProperty` moves into a
    // constructor body, in class-body order; empty for every other body.
    moved: &[(&str, &aim::Expression)],
    env: EntryEnv,
    context: Option<&mut dyn BodyContext>,
) -> Result<(&'static str, SkeletonCode), (&'static str, Prelude)> {
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let module_variables = external_module_vars(&context);
    let module_slots = module_env_slots(&context);
    let sendable_slots = sendable_env_slots(&context);
    let local_export_vars = local_module_vars(&context);
    // `Scope::Find` counts **every** env-bearing scope it walks past (`binder/scope.cpp:94-146`):
    // this function's own env, then, one hop at a time, each enclosing function's env and the
    // class scope it is a member of (`ClassScope` is the function scope's parent). The module
    // env is the level after all of them, so a module-scope load from a class method or from a
    // closure inside one is not at level 0.
    let class_hops: u32 = captures.as_ref().map_or(0, |captures| {
        captures
            .frames
            .iter()
            .flatten()
            .map(|frame| u32::from(frame.needs_env) + u32::from(frame.class_needs_env))
            .sum()
    });
    let module_level = u32::from(own_needs_env) + class_hops;
    let mut walker = match Walker::new(header, context) {
        Ok(walker) => walker
            .with_own_slots(own_slots, own_sites)
            .with_class_envs(classes)
            .with_sendable_slots(sendable_slots)
            .with_module_variables(module_variables)
            .with_local_module_vars(local_export_vars)
            .with_module_env(module_slots, module_level),
        // The frame never became a walker, so the body walk never ran: there is no point at
        // which the producer would take the index, and the plain form (if any) is all the
        // placeholder keeps.
        Err(reason) => return Err((reason, env.resolve(None))),
    };
    if let Some(captures) = captures {
        walker = walker.with_captures(captures);
    }
    let label = match walker.body(block, moved) {
        Ok(label) => label,
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            let prelude = resolve_env(&env, &mut walker.context);
            return Err((reason, prelude));
        }
    };
    finish_body(walker, label, env, mark)
}

/// Emit a closure's body by walking it, with the same refusal contract as [`generate`]: the
/// whole body or none of it, and the record's literal sequence is put back on a refusal.
///
/// The shape label is `closure` whoever's statements produced it. The reading wants "how many
/// closure bodies did this batch generate", and the construct mix inside one is what
/// [`Walker::shape`] measures for methods, not for this batch's subject.
#[allow(clippy::too_many_arguments)]
fn generate_closure(
    header: &Header,
    source: ClosureSource<'_>,
    captures: Captures,
    own_slots: Vec<lexscope::LexSlot>,
    own_sites: Vec<aim::AimSpan>,
    classes: Vec<lexscope::ClassEnv>,
    env: EntryEnv,
    context: Option<&mut dyn BodyContext>,
) -> Result<SkeletonCode, (&'static str, Prelude)> {
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let module_variables = external_module_vars(&context);
    let sendable_slots = sendable_env_slots(&context);
    let local_export_vars = local_module_vars(&context);
    let mut walker = match Walker::new(header, context) {
        Ok(walker) => walker
            .with_captures(captures)
            .with_own_slots(own_slots, own_sites)
            .with_class_envs(classes)
            .with_sendable_slots(sendable_slots)
            .with_module_variables(module_variables)
            .with_local_module_vars(local_export_vars),
        Err(reason) => return Err((reason, env.resolve(None))),
    };
    let walked = match (source.block, source.expression) {
        (_, Some(expression)) => walker.expression_body(expression),
        (Some(block), None) => walker.body(block, &[]).map(|_| ()),
        (None, None) => Err("closure"),
    };
    if let Err(reason) = walked {
        roll_back_literals(&mut walker, mark);
        let prelude = resolve_env(&env, &mut walker.context);
        return Err((reason, prelude));
    }
    finish_body(walker, "closure", env, mark).map(|(_, code)| code)
}

/// `func_main_0`: the file's top-level statements, compiled in the module scope.
pub(in crate::aim::backend::abc::body) fn generate_module_entry(
    model: &LexModel,
    statements: &[aim::Statement],
    params: usize,
    env: EntryEnv,
    context: Option<&mut dyn BodyContext>,
) -> Result<SkeletonCode, (&'static str, Prelude)> {
    let mark = context.as_ref().map_or(0, |context| context.literal_mark());
    let module_variables = external_module_vars(&context);
    let sendable_slots = sendable_env_slots(&context);
    let local_export_vars = local_module_vars(&context);
    let namespace_imports = namespace_imports(&context);
    let mut walker = match Walker::new_module(params, model, context) {
        Ok(walker) => walker
            .with_class_envs(model.classes.clone())
            .with_sendable_slots(sendable_slots)
            .with_module_variables(module_variables)
            .with_local_module_vars(local_export_vars)
            .with_namespace_imports(namespace_imports),
        Err(reason) => return Err((reason, env.resolve(None))),
    };
    if let Err(reason) = walker.module_body(statements) {
        roll_back_literals(&mut walker, mark);
        let prelude = resolve_env(&env, &mut walker.context);
        return Err((reason, prelude));
    }
    finish_body(walker, "module-entry", env, mark).map(|(_, code)| code)
}

/// The function-scope bindings `FunctionRegScope` leaves in `funcScope->Bindings()` besides the
/// declared parameters: the three mandatory frame registers (`binder/binder.h:176-199`) and the
/// register-bound function locals, in `Bindings()` (name) order. The mandatory `4funcObj` is
/// `MANDATORY_PARAM_FUNC_REG` 0; a non-arrow binds `4newTarget`/`this`, an arrow `0newTarget`/
/// `0this` (`regScope.cpp:96-101` gives them the frame registers the prologue copies into).
/// The decorator transform's module-scope `##var_N` names in creation order
/// (`CreateNewVariable` / `CreateUniqueName`, `parser/transformer/transformer.cpp:388-425`).
/// The record's `local_variable_debug` string table must carry them so the writer emits the
/// `StartLocalExtended` for the registers the walker's `module_body` already bound from the
/// same plan (`GenScopeVariableInfo`, `compiler/core/emitter/emitter.cpp:532-567`). This reuses
/// the canonical `decorator_plan` (the walker binds from it too), so the names never diverge.
pub(crate) fn module_decorator_variables(statements: &[aim::Statement]) -> Vec<String> {
    super::literal::decorator_plan(statements).0
}

fn function_scope_bindings(walker: &Walker<'_>) -> Vec<(String, u32)> {
    let mut bindings: Vec<(String, u32)> = vec![
        (String::from("4funcObj"), 0),
        (
            String::from(if walker.has_this {
                "4newTarget"
            } else {
                "0newTarget"
            }),
            1,
        ),
        (
            String::from(if walker.has_this { "this" } else { "0this" }),
            2,
        ),
    ];
    // The module scope (`func_main_0`) binds its own locals through `module_body`, which hands
    // out one register per non-captured binding in `Bindings()` order exactly as `FunctionRegScope`
    // does (`compiler/core/regScope.cpp:104-119`); those bindings live in `scopes[0]` with the
    // registers the body walk allocated. Carry them here the same way the function case does, so
    // the module entry's own locals reach the LNPS carrier (`GenScopeVariableInfo`,
    // `compiler/core/emitter/emitter.cpp:532-567`). A TS-only declaration the record files under
    // `#name` keeps the source spelling in `scopes[0]`; the writer's name-in-table filter drops it
    // unless the record created that exact string, so it stays a recorded residue rather than a
    // wrong register. `func_main_0` declares no parameters of its own (the three mandatory frame
    // registers above are its only params), so the parameter loop is skipped for the module case.
    if !walker.module {
        for (index, name) in walker.params.iter().enumerate() {
            if !name.is_empty() {
                bindings.push((name.clone(), FRAME_ARGS + index as u32));
            }
        }
    }
    for (name, register, _) in &walker.scopes[0] {
        bindings.push((name.clone(), *register));
    }
    bindings.sort_by(|left, right| left.0.cmp(&right.0));
    bindings.dedup_by(|left, right| left.0 == right.0);
    bindings
}

/// The LNPS local-variable carrier (`FunctionEmitter::GenScopeVariableInfo`,
/// `compiler/core/emitter/emitter.cpp:532-567`): the function scope first (start ordinal 0, end
/// ordinal the whole method), then each closed block scope that bound a register, shifted past
/// the front-allocated prelude. Ordinals count real instructions, the index
/// `Function::BuildLineNumberProgram` walks. Additive: it never touches the body bytes.
fn debug_locals(
    walker: &Walker<'_>,
    prelude_insns: usize,
    body_insns: usize,
) -> Vec<crate::aim::backend::abc::writer::LocalVar> {
    use crate::aim::backend::abc::writer::LocalVar;
    let total = u32::try_from(prelude_insns + body_insns).unwrap_or(u32::MAX);
    let mut locals: Vec<LocalVar> = Vec::new();
    for (name, reg) in function_scope_bindings(walker) {
        locals.push(LocalVar {
            name,
            reg,
            start: u32::try_from(prelude_insns).unwrap_or(u32::MAX),
            end: total,
        });
    }
    // A `for` loop opens two register scopes over one binder scope (`regScope.cpp` dedups the
    // `variableDebugInfo` push by scope pointer); both close at the same ordinals, and the inner
    // one -- which exits first -- holds the registers actually used. Keep the first per ordinal
    // pair, which is that inner scope.
    let mut seen: std::collections::BTreeSet<(usize, usize)> = std::collections::BTreeSet::new();
    for scope in &walker.debug_scopes {
        if !seen.insert((scope.start, scope.end)) {
            continue;
        }
        let start = u32::try_from(scope.start + prelude_insns).unwrap_or(u32::MAX);
        let end = u32::try_from(scope.end + prelude_insns).unwrap_or(u32::MAX);
        // `scope->Bindings()` is an `ArenaMap` = `std::map<StringView, Variable*>`
        // (`libpandabase/include/libpandabase/utils/arena_containers.h:48-49`), iterated in
        // `std::less<StringView>` byte order; `GenScopeVariableInfo` appends in that order.
        let mut scope_bindings: Vec<&(String, u32)> = scope.bindings.iter().collect();
        scope_bindings.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, reg) in scope_bindings {
            locals.push(LocalVar {
                name: name.clone(),
                reg: *reg,
                start,
                end,
            });
        }
    }
    locals
}

/// Turn a walked body into its finished instruction stream: inline-cache slots, the prologue,
/// then the assembled body with its id patches shifted past the prelude.
fn finish_body(
    mut walker: Walker<'_>,
    label: &'static str,
    env: EntryEnv,
    mark: usize,
) -> Result<(&'static str, SkeletonCode), (&'static str, Prelude)> {
    let num_args = walker.num_args;
    let num_vregs = walker.high;
    if num_vregs > MAX_REGISTER {
        roll_back_literals(&mut walker, mark);
        let prelude = resolve_env(&env, &mut walker.context);
        return Err(("frame-too-large", prelude));
    }
    // The slot cursor runs over the finished instruction list, which is the order
    // `RegAllocator::UpdateIcSlot` sees the instructions in (`regAllocator.h:122-130`: every
    // `Alloc<T>` calls it), and `ReArrangeIc` may renumber all of them -- so it has to run
    // before the instructions are sized for the labels.
    let mut items = std::mem::take(&mut walker.items);
    // The cursor `assign_ic_slots` ends on is `PandaGen::GetCurrentSlot()` after
    // `UpdateIcSlot`/`ReArrangeIc` (`compiler/core/regAllocator.cpp:56-65`,
    // `compiler/core/pandagen.cpp:2329-2360`): it includes the `0x100` boundary padding a
    // straddling wide slot takes (`isa.h.erb:262-266`), which the naive per-instruction
    // `spec.slots` sum in `assemble` misses. `SetSlotsNum`/`GenSlotNumberAnnotation`
    // (`compiler/core/emitter/emitter.cpp:101/622-639`) report this cursor, so the SlotNumber
    // annotation carries it, not the naive sum.
    let ic_slots = match assign_ic_slots(&mut items) {
        Ok(cursor) => cursor,
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            let prelude = resolve_env(&env, &mut walker.context);
            return Err((reason, prelude));
        }
    };
    // The body walk is over, so this is where the producer reaches `InitializeLexEnv`
    // (`compiler/core/function.cpp:298-310`) and takes the scope-info buffer's
    // `NewLiteralIndex()`. In the bytes the env still comes first: it exists before the
    // arguments are copied.
    let stores = entry_stores(&walker.params, walker.has_this, &walker.own_slots);
    let (mut instructions, mut patches) = resolve_env(&env, &mut walker.context);
    if prologue(
        &mut instructions,
        Frame {
            num_args,
            num_vregs,
        },
        &stores,
    )
    .is_err()
    {
        roll_back_literals(&mut walker, mark);
        return Err(("frame-too-large", (Vec::new(), Vec::new())));
    }
    // The patches are offsets into the *body*, so everything in front of it shifts them.
    let body_start = instructions.len();
    // The prelude instruction count shifts the local-variable ordinals past the front-allocated
    // env/prologue, the way `body_start` shifts the byte offsets. Additive.
    let prelude_insns = isa::decode_stream(&instructions)
        .map(|stream| stream.len())
        .unwrap_or(0);
    // A generator's function-level `TryBegin` is never bound by the producer, and an
    // unseen label resolves to 0 (`runtime_core/assembler/assembly-emitter.cpp:1810-1812`),
    // so its protected region starts at the method's first byte and covers the
    // front-allocated prologue. The walker placed the label at the body's start, which is
    // why this one try block must not be shifted past the prelude.
    let generator_entry_try = walker.is_generator;
    let try_blocks = walker.try_blocks.clone();
    let assembled = match assemble(&items, walker.label_count, &try_blocks) {
        Ok(assembled) => assembled,
        Err(reason) => {
            roll_back_literals(&mut walker, mark);
            return Err((reason, (Vec::new(), Vec::new())));
        }
    };
    instructions.extend_from_slice(&assembled.bytes);
    patches.extend(
        assembled
            .patches
            .into_iter()
            .map(|patch| IdPatch::new(patch.at + body_start, patch.reference)),
    );
    // A try block's byte offsets are relative to the first instruction of the method, which
    // is the prelude's first byte, so only the covered range and the handler move.
    let tries = assembled
        .tries
        .into_iter()
        .map(|mut block| {
            let shift = u32::try_from(body_start).unwrap_or(u32::MAX);
            if generator_entry_try && block.start_pc == 0 {
                // The region keeps its 0 start, so its length grows by the prelude.
                block.length = block.length.saturating_add(shift);
            } else {
                block.start_pc = block.start_pc.saturating_add(shift);
            }
            for catch in &mut block.catches {
                catch.handler_pc = catch.handler_pc.saturating_add(shift);
            }
            block
        })
        .collect::<Vec<_>>();
    Ok((
        label,
        SkeletonCode::new(num_vregs, num_args, instructions)
            .with_id_patches(patches)
            .with_tries(tries)
            // Additive span carrier (lead-approved unfreeze): the per-instruction source
            // spans, shifted past the front-allocated prelude exactly like the id patches.
            // It does not touch the bytes/patches/tries copies above.
            .with_debug({
                let mut debug = assembled
                    .debug
                    .shifted(u32::try_from(body_start).unwrap_or(u32::MAX));
                debug.locals = debug_locals(&walker, prelude_insns, debug.insns.len());
                debug.function_end = walker.function_end;
                debug.slots_num = ic_slots;
                debug
            }),
    ))
}

/// The module record's regular import table, copied out of the record before the walker borrows
/// its context: `LoadExternalModuleVariable` reads the index from it
/// (`compiler/core/pandagen.cpp:1903-1940`).
pub(in crate::aim::backend::abc::body) fn external_module_vars(
    context: &Option<&mut dyn BodyContext>,
) -> std::collections::HashMap<String, u32> {
    context
        .as_deref()
        .map(|context| context.external_module_vars())
        .unwrap_or_default()
}

/// The module record's local export table, copied out of the record before the walker borrows
/// its context (`BodyContext::local_module_vars`).
pub(in crate::aim::backend::abc::body) fn local_module_vars(
    context: &Option<&mut dyn BodyContext>,
) -> std::collections::HashMap<String, (u32, bool)> {
    context
        .as_deref()
        .map(|context| context.local_module_vars())
        .unwrap_or_default()
}

/// The module record's namespace import table, copied out of the record before the walker
/// borrows its context (`BodyContext::namespace_imports`).
pub(in crate::aim::backend::abc::body) fn namespace_imports(
    context: &Option<&mut dyn BodyContext>,
) -> Vec<(String, u16)> {
    context
        .as_deref()
        .map(|context| context.namespace_imports())
        .unwrap_or_default()
}

/// The module scope's lexical slots, copied out of the record before the walker borrows its
/// context (`BodyContext::module_slots`).
fn module_env_slots(context: &Option<&mut dyn BodyContext>) -> Vec<(String, u32, bool)> {
    context
        .as_deref()
        .map(|context| context.module_slots())
        .unwrap_or_default()
}

/// The module scope's **sendable** env slots (`BodyContext::sendable_slots`): a separate index
/// space from [`module_env_slots`], addressed with its own instructions
/// (`compiler/base/lexenv.cpp:57-61`, `:112-116`).
fn sendable_env_slots(context: &Option<&mut dyn BodyContext>) -> Vec<(String, u32, bool)> {
    context
        .as_deref()
        .map(|context| context.sendable_slots())
        .unwrap_or_default()
}

/// Put the record's literal sequence back where it was before a refused body started.
fn roll_back_literals(walker: &mut Walker<'_>, mark: usize) {
    if let Some(context) = walker.context.as_deref_mut() {
        context.truncate_literals(mark);
    }
}

/// True when a label names a body the walker generated (as opposed to a degraded reason).
pub(crate) fn generated_label(label: &str) -> bool {
    matches!(
        label,
        "empty"
            | "return-void"
            | "return-immediate"
            | "return-parameter"
            | "return-local"
            | "return-boolean"
            | "return-null"
            | "return-binary"
            | "return-expression"
            | "return-logical"
            | "expression"
            | "sequence"
            | "if"
            | "while"
            | "do-while"
            | "for"
            | "switch"
            | "logical"
            | "conditional"
            | "throw"
            | "module-entry"
            | "closure"
            | "implicit-constructor"
            | "static-initializer"
            | "try"
            | "enum"
            | "namespace"
    )
}
