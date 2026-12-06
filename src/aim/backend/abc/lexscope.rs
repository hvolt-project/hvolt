//! The binder's lexical `VariableScope` model, reconstructed from AIM.
//!
//! `newlexenv` / `newlexenvwithname` are emitted exactly where a `binder::VariableScope` needed
//! one, and the count they carry is that scope's `LexicalSlots()`. So the only way to know
//! whether a body needs an env — and what the scope-info literal holds — is to reproduce the
//! binder's own binding rules. This module does that from the AIM tree; it reads no `.abc` and
//! infers nothing from one.
//!
//! # What makes a variable lexical (source)
//!
//! | fact | source |
//! |---|---|
//! | a variable is lexical once it is referenced from a scope whose `ScopeFindResult::level` is non-zero: `res.variable->SetLexical(res.scope, …)` | `es2panda/binder/binder.cpp:320-327` (`LookupIdentReference`), `:253-259` (`LookupReference`) |
//! | `level` counts **function boundaries**, not blocks: it stays `0` across `LocalScope`s and rises by one for every `VariableScope` passed after the function's own | `binder/scope.cpp:94-146` (`Scope::Find`: `:115-117` sets `lexical` at the function scope, `:125-132` counts the enclosing ones) |
//! | the slot lands on the scope that owns the variable: the function scope when the variable was found in a param scope, otherwise `res.scope->EnclosingVariableScope()` — the nearest enclosing **VariableScope**, which for a plain block is the function's own | `binder/variable.cpp:48-53` (`LocalVariable::SetLexical`), `binder/scope.cpp:24-37` |
//! | slots are `slotIndex_++`, so they are numbered in the order `SetLexical` runs, i.e. **first captured reference in source order** | `binder/scope.h:548-551` (`NextSlot`) |
//! | a slot belongs to the **variable**, not to its spelling: `SetLexical` returns early on `LexicalBound()`, so two references to one variable share a slot while two sibling blocks that each declare the same name hold two variables and take two slots | `binder/variable.cpp:42-46` (`LocalVariable::SetLexical`) |
//! | an **exported** module-level declaration is a `ModuleVariable`, whose `SetLexical` is a no-op: it takes no lexical slot and no scope-info entry | `binder/scope.cpp:744-793` (`ModuleScope::AddBinding`), `binder/variable.cpp:82` |
//! | a **sendable** class or function of the module scope is made lexical in the module's **sendable** env: `NextSendableSlot()`, `IN_SENDABLE_ENV`, and a `return` before `AddLexicalVarNameAndType`, so it consumes no `slotIndex_` and is not named in the scope-info buffer | `binder/declaration.cpp:25-45` (`Decl::NeedSetInSendableEnv`), `binder/variable.cpp:63-73`, `binder/scope.h:553-586` |
//! | an env is needed iff at least one slot was taken | `binder/scope.h:566-569` (`NeedLexEnv`) |
//! | name and slot are recorded for the scope-info buffer, keyed by slot (an `ArenaMap`, so iteration is slot order) | `binder/scope.h:578-586` (`AddLexicalVarNameAndType`) |
//! | the function's own env is created at entry, before the parameter copies | `compiler/core/pandagen.cpp:272-283` (`InitializeLexEnv`), `:285-297` (`CopyFunctionArguments`) |
//! | the delayed slots (`new.target`, `this`, `arguments`) are resolved per arrow scope **after** the whole-program reference pass, in `new.target` -> `this` -> `arguments` -> `func` order, so they land after every identifier slot | `binder/binder.cpp:203-210`, `:1021-1074` |
//!
//! The consequence that decides the whole model: **a nested block does not create a lexical
//! slot by itself.** `function m(params) { if (c) { this.x = params.x; } }` reads both `params`
//! and `this` from inside a block and still has `level == 0`, so the producer emits no
//! `newlexenv` for it — measured on the reference bodies, and the reason this module walks
//! function boundaries instead of counting braces.
//!
//! # What this model covers, and what it refuses
//!
//! Covered: the function scope itself (its parameter bindings and the `let`/`const`/`class`/
//! `function` declarations at the top level of the body, plus every `var`), references from a
//! nested block that land on that scope, and references from a nested arrow / function / class
//! member. A reference that crosses a function boundary to a binding owned by a **loop** scope
//! belongs to that loop's own env, which this batch does not create, so it is counted under
//! [`LexModel::nested_scope_slots`] instead of being emitted.
//!
//! Refused, and counted as a reason instead of guessed: `with`, a destructuring declaration,
//! a computed object key (AIM keeps only its source text), namespaces, and every expression or
//! declaration shape the walker does not model. A refused model emits nothing — a wrong
//! `newlexenv` puts a real instruction into a body, which is worse than a missing one.

use crate::aim::node as aim;
use crate::aim::span::AimSpan;

/// One lexical slot of the function scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LexSlot {
    /// The bound name, spelled as `binder::LocalVariable::Name()` spells it.
    pub(crate) name: String,
    /// `Declaration::IsLetOrConstOrClassDecl()`: `ExpandLoadLexVar` follows the load with
    /// `throw.undefinedifholewithname` for those three kinds and no other
    /// (`compiler/base/lexenv.cpp:38-68`).
    pub(crate) check_hole: bool,
}

/// One class scope's own env, when the class body opens one.
///
/// `ClassScope : VariableScope` (`binder/scope.h:850-863`), so `VariableEnvScope classEnvScope`
/// in `ClassDefinition::Compile` creates an env exactly when the scope's `NeedLexEnv()` holds
/// (`ir/base/classDefinition.cpp:392`, `compiler/core/envScope.cpp:48-57`), and every reference
/// that `SetLexical`s a class-scope binding takes a slot of it (`binder/variable.cpp:42-73`).
/// The class's own name is the one binding the parser puts in the class scope
/// (`ParserImpl::SetIdentNodeInClassDefinition`, `parser/parserImpl.cpp:3307-3336`), so a
/// method or a closure in the class body that reads the class name makes it lexical **here**
/// rather than in the enclosing module's env.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClassEnv {
    /// `ClassDeclaration::span.start`: the key the emission site finds this env by.
    pub(crate) start: u32,
    /// The class env's slots in `NextSlot()` order. `BuildClassEnvironment` fills the scope's
    /// `slotIndex_` with computed keys and `#` names **before** any reference is resolved
    /// (`ir/base/classDefinition.cpp:461-514`), and those two tables are emitted by code paths
    /// this backend does not model yet, so only a class with neither is given a [`ClassEnv`];
    /// its single slot is thus the class's own name.
    pub(crate) slots: Vec<LexSlot>,
}

impl ClassEnv {
    /// `VariableScope::NeedLexEnv()` — `slotIndex_ != 0` (`binder/scope.h:566-569`).
    pub(crate) fn need_env(&self) -> bool {
        !self.slots.is_empty()
    }
}

/// The function scope's lexical slots, in `NextSlot()` order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LexModel {
    pub(crate) slots: Vec<LexSlot>,
    /// The binding identity of each [`LexModel::slots`] entry, aligned with it: an anchor
    /// inside the scope that owns the binding -- a block's **entry** position for a name the
    /// block declares (see [`block_declarations`]), the declaring node's span for the function
    /// scope's own declarations -- or the empty span for a binding with no declaration of its
    /// own (`this`, a hoisted `var` shared by repeated declarations). Two static slots can
    /// share a name -- two sibling blocks that each declare `const deep` and are each captured
    /// -- and a store to either one has to reach **its** slot, so the walker matches on this
    /// identity rather than on the spelling (`binder/variable.cpp:42-46`).
    pub(crate) slot_sites: Vec<AimSpan>,
    /// The class envs whose definition sites this body contains, in walk order.
    pub(crate) classes: Vec<ClassEnv>,
    /// The same scope's **sendable** env slots, in `NextSendableSlot()` order.
    ///
    /// A variable is made lexical in this second env instead of the ordinary one when
    /// `Decl::NeedSetInSendableEnv(varScope)` held: the owning scope is a **module** scope, the
    /// program targets API 12 or later, and the declaration is a sendable class or a sendable
    /// function (`binder/declaration.cpp:25-45`). `LocalVariable::SetLexical` then takes
    /// `varScope->NextSendableSlot()`, sets `IN_SENDABLE_ENV` and **returns** before
    /// `AddLexicalVarNameAndType` (`binder/variable.cpp:63-73`), so the variable
    /// - consumes no `slotIndex_` (it is not in [`LexModel::slots`], the env the entry creates
    ///   with `newlexenvwithname` and the buffer the scope-info literal names), and
    /// - is absent from the scope-info name list.
    ///
    /// It lives in an env of its own, sized `SendableSlots()` and created by
    /// `callruntime.newsendableenv`, and its loads and stores are
    /// `LoadSendableVar`/`StoreSendableVar` at `ScopeFindResult::sendableLevel`
    /// (`compiler/base/lexenv.cpp:57-61`, `:112-116`; `binder/scope.h:548-568`).
    pub(crate) sendable: Vec<LexSlot>,
    /// `Some(reason)` when the walk could not decide — the caller then emits nothing.
    pub(crate) refused: Option<&'static str>,
    /// Captures whose owner is a loop scope: not modelled, counted.
    pub(crate) nested_scope_slots: usize,
}

impl LexModel {
    /// `VariableScope::NeedLexEnv()` — `slotIndex_ != 0` (`binder/scope.h:566-569`).
    pub(crate) fn need_env(&self) -> bool {
        self.refused.is_none() && !self.slots.is_empty()
    }

    /// `VariableScope::LexicalSlots()` (`binder/scope.h:553-556`).
    pub(crate) fn slot_count(&self) -> u32 {
        self.slots.len() as u32
    }

    /// `VariableScope::NeedSendableEnv()` / `SendableSlots()` (`binder/scope.h:571-581`).
    pub(crate) fn sendable_count(&self) -> u32 {
        self.sendable.len() as u32
    }
}

/// Build the model for one function body.
///
/// `params` are the declared parameter names in source order. `has_this` says whether the
/// function binds `this`: every non-arrow function does (`FunctionParamScope` always binds it,
/// which is why a captured `this` shows up as an ordinary lexical variable named `this`), the
/// module entry does not.
///
/// This entry point models a scope that is **not** the module scope. Use [`model_module`] for
/// `func_main_0`, whose function scope *is* the module scope; the two differ on exactly one
/// source rule, the sendable env (see [`LexModel::sendable`]).
pub(crate) fn model(params: &[String], statements: &[aim::Statement], has_this: bool) -> LexModel {
    model_with(params, statements, &[], has_this, false)
}

/// [`model`] plus the class-property initialisers the parser moves **into** this body.
///
/// `Transformer::VisitInstanceProperty` (`parser/transformer/transformer.cpp:670-735`) turns
/// every initialised instance property into a `this.<key> = <value>` statement of the class's
/// constructor, and the binder runs on the **TS** tree before that rewrite -- so a `this` read
/// inside a closure in one of those values is a capture of the constructor's function scope,
/// exactly as if the statement had been written in its body (`binder/binder.cpp:1021-1074`:
/// `this` is `MANDATORY_PARAM_THIS` and becomes `LexicalBound()` once an inner scope reads it,
/// which is what gives the constructor a `newlexenvwithname` and a `stlexvar` of `this`).
/// AIM keeps the `.ts` shape -- the property list -- so those values never reach `statements`
/// and the caller has to hand them over separately.
pub(crate) fn model_with_moved(
    params: &[String],
    statements: &[aim::Statement],
    moved: &[&aim::Expression],
    has_this: bool,
) -> LexModel {
    model_with(params, statements, moved, has_this, false)
}

/// Build the model for the **module** scope, which is what `func_main_0`'s function scope is.
///
/// The module scope is a `VariableScope` like any other, so the walk is the same one
/// [`model`] does. What the flag adds is the one rule that asks *which* scope owns the variable:
/// `Decl::NeedSetInSendableEnv(scope)` is true only for a **module** scope (`scope->
/// IsModuleScope()`, `binder/declaration.cpp:25-45`). A sendable class or function declared
/// inside any other function therefore keeps an ordinary lexical slot, and modelling the module
/// scope without the flag would silently move those names out of the env.
///
/// The flag cannot be derived from the statement list: a no-parameter, no-`this` arrow body has
/// the same shape as the module entry, and a module with neither an `import` nor an `export` has
/// no module-only statement either. It is a fact about the caller, so the caller passes it.
pub(crate) fn model_module(statements: &[aim::Statement]) -> LexModel {
    model_with(&[], statements, &[], false, true)
}

fn model_with(
    params: &[String],
    statements: &[aim::Statement],
    moved: &[&aim::Expression],
    has_this: bool,
    module_scope: bool,
) -> LexModel {
    let mut walker = Walker {
        function_scope: Default::default(),
        kinds: Default::default(),
        blocks: Vec::new(),
        slots: Vec::new(),
        slot_ids: Vec::new(),
        slot_sites: Vec::new(),
        classes: Vec::new(),
        class_slot_ids: Vec::new(),
        sendable: Vec::new(),
        sendable_ids: Vec::new(),
        delayed_ids: Default::default(),
        next_binding: 0,
        module_scope,
        refused: None,
        nested_scope_slots: 0,
        delayed: Vec::new(),
        open_arrows: Vec::new(),
    };
    if has_this {
        walker.bind(String::from("this"), false);
    }
    for name in params {
        walker.bind(name.clone(), false);
    }
    if let Err(reason) = walker.declare_function_scope(statements) {
        return LexModel {
            slots: Vec::new(),
            slot_sites: Vec::new(),
            classes: Vec::new(),
            sendable: Vec::new(),
            refused: Some(reason),
            nested_scope_slots: 0,
        };
    }
    walker.walk_statements(
        statements,
        Depth {
            fn_level: 0,
            own_this: has_this,
        },
    );
    // A moved initialiser is a statement of this body that AIM carries outside the statement
    // list (see [`model_with_moved`]). It is walked **after** the body's own statements: the
    // binder numbered `NextSlot()` in source order, and the fields of a class sit after its
    // constructor in the file, so a slot the body and a field both ask for keeps the body's
    // number.
    for expression in moved {
        walker.walk_expression(
            expression,
            Depth {
                fn_level: 0,
                own_this: has_this,
            },
        );
    }
    walker.take_delayed_slots();
    LexModel {
        slots: walker.slots,
        slot_sites: walker.slot_sites,
        classes: walker.classes,
        sendable: walker.sendable,
        refused: walker.refused,
        nested_scope_slots: walker.nested_scope_slots,
    }
}

/// Build the model for a function whose body is a single **expression** (`() => expr`).
///
/// There is no statement list, so nothing can be declared at the body's own level, but a
/// closure nested in the expression still captures this function's parameters across a
/// function boundary, exactly as it would inside a block body
/// (`binder/binder.cpp:320-327`, `binder/scope.cpp:94-146`).
pub(crate) fn model_expression(
    params: &[String],
    expression: &aim::Expression,
    has_this: bool,
) -> LexModel {
    let mut walker = Walker {
        function_scope: Default::default(),
        kinds: Default::default(),
        blocks: Vec::new(),
        slots: Vec::new(),
        slot_ids: Vec::new(),
        slot_sites: Vec::new(),
        classes: Vec::new(),
        class_slot_ids: Vec::new(),
        sendable: Vec::new(),
        sendable_ids: Vec::new(),
        delayed_ids: Default::default(),
        next_binding: 0,
        // An arrow body is never the module scope, so a sendable declaration inside it keeps an
        // ordinary lexical slot (`binder/declaration.cpp:27-29`).
        module_scope: false,
        refused: None,
        nested_scope_slots: 0,
        delayed: Vec::new(),
        open_arrows: Vec::new(),
    };
    if has_this {
        walker.bind(String::from("this"), false);
    }
    for name in params {
        walker.bind(name.clone(), false);
    }
    walker.walk_expression(
        expression,
        Depth {
            fn_level: 0,
            own_this: has_this,
        },
    );
    walker.take_delayed_slots();
    LexModel {
        slots: walker.slots,
        slot_sites: walker.slot_sites,
        classes: walker.classes,
        sendable: walker.sendable,
        refused: walker.refused,
        nested_scope_slots: walker.nested_scope_slots,
    }
}

/// How far a reference sits from the modelled function scope.
#[derive(Clone, Copy)]
struct Depth {
    /// Number of **function** boundaries crossed; blocks do not change it.
    fn_level: usize,
    /// `true` while `this` at this point still resolves to the modelled function.
    own_this: bool,
}

impl Depth {
    /// Inside a nested arrow, a nested function or a class member: one function boundary down.
    const fn function(self, own_this: bool) -> Depth {
        Depth {
            fn_level: self.fn_level + 1,
            own_this,
        }
    }
}

/// Which `VariableScope` a block's captured bindings land on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    /// A plain block, `catch` or `switch` scope is a `LocalScope`, which is **not** a
    /// `VariableScope`, so `EnclosingVariableScope()` skips it: its captures land on the
    /// enclosing function's scope.
    Function,
    /// A `for` / `for-in` / `for-of` head scope is a `LoopScope`, which **is** a
    /// `VariableScope` (`binder/scope.h:970-990`): its captures land on the loop's own env.
    Loop,
    /// A class scope, which **is** a `VariableScope` (`binder/scope.h:850-863`): its captures
    /// land on the class env the definition site creates, indexed into [`Walker::classes`].
    Class(usize),
}

/// The three delayed captures `AddMandatoryParams` resolves on every arrow scope, in the
/// order it resolves them (`binder/binder.cpp:1060-1069`): `USE_NEW_TARGET`, then
/// `USE_THIS`/`USE_SUPER`, then `USE_ARGS`.
#[derive(Clone, Copy)]
enum DelayedCapture {
    NewTarget,
    This,
    Arguments,
}

/// One arrow scope's delayed captures, filled while its body is walked.
#[derive(Clone, Copy, Default)]
struct ArrowDelayed {
    new_target: bool,
    this: bool,
    arguments: bool,
}

/// `Binder::MANDATORY_PARAM_NEW_TARGET` (`binder/binder.h:167`): the mandatory parameter whose
/// name the scope-info buffer records when an arrow captures `new.target`.
const MANDATORY_NEW_TARGET: &str = "4newTarget";
/// `Binder::FUNCTION_ARGUMENTS` (`binder/binder.h:165`).
const FUNCTION_ARGUMENTS: &str = "arguments";

/// One `LocalVariable`'s identity inside the model.
///
/// A slot is taken **per variable**, not per spelling: `SetLexical` returns early on
/// `LexicalBound()`, so two references to one variable share a slot, while two different
/// variables that happen to share a name do not. That is not a corner case: the reference's own
/// scope-info buffer names `deepRenderFunction` and `itemCreation` twice each when two sibling
/// blocks declare a `const` of the same name and each is captured, because the two blocks hold
/// two distinct `LocalVariable`s. Deduplicating on the name would collapse them into one slot.
type BindingId = usize;

/// One binding of a scope the model tracks, with everything a captured reference to it needs.
#[derive(Clone, Copy)]
struct Binding {
    id: BindingId,
    /// `Decl::IsLetOrConstOrClassDecl()`: the load is followed by
    /// `throw.undefinedifholewithname` (`compiler/base/lexenv.cpp:49-68`).
    check_hole: bool,
    /// `Decl::NeedSetInSendableEnv` held when the variable was made lexical, so its slot comes
    /// from `NextSendableSlot()` and not from `NextSlot()` (`binder/variable.cpp:63-73`).
    sendable: bool,
    /// The declaring node's span, or the empty span for a binding with no one declaration
    /// (`this`, `4newTarget`, `arguments`, a hoisted `var`). It is the walker's handle on the
    /// variable when two slots share a spelling.
    site: AimSpan,
}

/// One open scope of the model: how many function boundaries it sits below, which
/// `VariableScope` a capture from it lands on, and the bindings it holds.
type OpenScope = (usize, Owner, Vec<(String, Binding)>);

struct Walker {
    function_scope: std::collections::BTreeSet<String>,
    /// The binding of every name in `function_scope`, with the TDZ bit of its declaration:
    /// `true` for `let`/`const`/`class` (`Decl::IsLetOrConstOrClassDecl`), `false` for a
    /// parameter, `var`, `function` or `this`.
    kinds: std::collections::BTreeMap<String, Binding>,
    /// `(fn_level, owner, (name, binding))` for every block, loop, catch, class and function
    /// scope open.
    blocks: Vec<OpenScope>,
    slots: Vec<LexSlot>,
    /// The binding that owns each entry of [`Walker::slots`], in the same order: `NextSlot()`
    /// hands a slot out once per variable, so this is what decides whether a capture is new.
    slot_ids: Vec<BindingId>,
    /// The declaring site of each entry of [`Walker::slots`], aligned with it.
    slot_sites: Vec<AimSpan>,
    /// Class envs whose definition sites this walk contains, in walk order.
    classes: Vec<ClassEnv>,
    /// The binding that owns each entry of each [`Walker::classes`] slot list, aligned the same
    /// way [`Walker::slot_ids`] is.
    class_slot_ids: Vec<Vec<BindingId>>,
    sendable: Vec<LexSlot>,
    /// [`Walker::sendable`]'s owners, in `NextSendableSlot()` order.
    sendable_ids: Vec<BindingId>,
    /// The identity of the three delayed captures, so that two arrows of one scope capturing
    /// `this` share the one `this` variable's slot (`binder/binder.cpp:1021-1074`).
    delayed_ids: std::collections::BTreeMap<&'static str, BindingId>,
    next_binding: BindingId,
    /// `true` only for [`model_module`]: `Decl::NeedSetInSendableEnv` requires a module scope
    /// (`binder/declaration.cpp:25-45`).
    module_scope: bool,
    refused: Option<&'static str>,
    nested_scope_slots: usize,
    /// One record per **arrow** scope, in the creation order of `functionScopes_`
    /// (`binder/binder.cpp:380-386`): `AddMandatoryParams` (`:1021-1074`) resolves each
    /// arrow's `new.target` / `this` / `arguments` captures **after** the whole-program
    /// `ResolveReferences` pass (`:203-210`), so these slots land after every identifier
    /// slot; the caller takes them once the walk is done.
    delayed: Vec<ArrowDelayed>,
    /// Indices into `delayed` of the arrow scopes currently open, innermost last.
    open_arrows: Vec<usize>,
}

impl Walker {
    /// Open an arrow scope: a new delayed-capture record, appended in creation (pre-)order.
    fn open_arrow(&mut self) {
        self.open_arrows.push(self.delayed.len());
        self.delayed.push(ArrowDelayed::default());
    }

    fn close_arrow(&mut self) {
        self.open_arrows.pop();
    }

    /// Record one delayed capture on the innermost arrow scope.
    ///
    /// The caller has already established that the nearest non-arrow function scope above the
    /// reference is the modelled one (`depth.own_this`): arrows bind `0newTarget` / `0this`
    /// and no `arguments` at all, so `LookupReference` walks through them and the variable is
    /// made lexical on the modelled scope (`binder/binder.cpp:1036-1074`).
    fn delayed_capture(&mut self, capture: DelayedCapture) {
        let Some(&index) = self.open_arrows.last() else {
            return;
        };
        match capture {
            DelayedCapture::NewTarget => self.delayed[index].new_target = true,
            DelayedCapture::This => self.delayed[index].this = true,
            DelayedCapture::Arguments => self.delayed[index].arguments = true,
        }
    }

    /// Take the delayed slots after the walk, in `AddMandatoryParams` order.
    ///
    /// That pass runs once the whole-program `ResolveReferences` has finished
    /// (`binder/binder.cpp:203-210`), so every delayed slot follows every identifier slot; it
    /// visits `functionScopes_` in creation order and, for each arrow, resolves new.target,
    /// then this, then arguments (`:1060-1069`).
    fn take_delayed_slots(&mut self) {
        for delayed in std::mem::take(&mut self.delayed) {
            if delayed.new_target {
                self.take_delayed_slot(MANDATORY_NEW_TARGET, false);
            }
            if delayed.this {
                self.take_delayed_slot("this", false);
            }
            if delayed.arguments {
                // `InstantiateArguments` declares `arguments` with `ConstDecl`
                // (`binder/binder.cpp:296-298`), and `ExpandLoadLexVar` follows a load of a
                // `let`/`const`/`class` declaration with `throw.undefinedifholewithname`
                // (`compiler/base/lexenv.cpp:63-67`).
                self.take_delayed_slot(FUNCTION_ARGUMENTS, true);
            }
        }
    }

    /// Record one binding of the function scope, with the TDZ bit its declaration carries.
    ///
    /// A name already bound here keeps its identity: within one scope a repeated declaration is
    /// the same variable (the binder rejects a real redeclaration), and the walk does bind a
    /// namespace twice — once as the scope's hoisted `let` and once at its `IIFE` declaration
    /// (`walk_declaration`) — which must not look like a second variable to the slot allocator.
    fn bind(&mut self, name: String, check_hole: bool) {
        self.bind_at(name, check_hole, AimSpan::default());
    }

    /// [`Walker::bind`] for a name whose declaring node is known: the span is the walker's
    /// handle on the variable when two slots share a spelling.
    fn bind_at(&mut self, name: String, check_hole: bool, site: AimSpan) {
        let binding = self.binding_for(&name, check_hole, false, site);
        self.function_scope.insert(name.clone());
        self.kinds.insert(name, binding);
    }

    /// Bind a name whose *declaration* is sendable, so its captures land in the sendable env.
    fn bind_sendable(&mut self, name: String, check_hole: bool, site: AimSpan) {
        let binding = self.binding_for(&name, check_hole, true, site);
        self.function_scope.insert(name.clone());
        self.kinds.insert(name, binding);
    }

    fn alloc_binding(&mut self) -> BindingId {
        let id = self.next_binding;
        self.next_binding += 1;
        id
    }

    /// The binding a name already has in this scope, or a fresh identity for it.
    fn binding_for(
        &mut self,
        name: &str,
        check_hole: bool,
        sendable: bool,
        site: AimSpan,
    ) -> Binding {
        if let Some(existing) = self.kinds.get(name).copied() {
            return Binding {
                check_hole,
                sendable: existing.sendable || sendable,
                site: if site.start == 0 && site.end == 0 {
                    existing.site
                } else {
                    site
                },
                ..existing
            };
        }
        Binding {
            id: self.alloc_binding(),
            check_hole,
            sendable,
            site,
        }
    }

    fn refuse(&mut self, reason: &'static str) {
        if self.refused.is_none() {
            self.refused = Some(reason);
        }
    }

    /// Bind the names the body declares at its top level, plus every `var` at any depth.
    ///
    /// A function body's block *is* the function scope (`collect_function_scope_locals`
    /// documents the same rule from `compiler/core/function.cpp:47-72`).
    fn declare_function_scope(
        &mut self,
        statements: &[aim::Statement],
    ) -> Result<(), &'static str> {
        for statement in statements {
            match statement {
                aim::Statement::Declaration(declaration) => {
                    self.declare_declaration(declaration)?;
                }
                // `export` is a wrapper, not a separate binding rule: the binder resolves the
                // whole program AST (`binder/binder.cpp:189`, `:199` -- `ResolveReferences(
                // program_->Ast())`), so `export default class X` binds `X` in the module scope
                // exactly like a bare `class X`.
                aim::Statement::ModuleDeclaration(module) => {
                    self.declare_module_declaration(module)?;
                }
                _ => {}
            }
        }
        // `var` inside a nested block still belongs to the function scope.
        self.collect_hoisted(statements)?;
        Ok(())
    }

    /// The names one declaration binds at the body's own level.
    fn declare_declaration(&mut self, declaration: &aim::Declaration) -> Result<(), &'static str> {
        match declaration {
            aim::Declaration::Variable(declaration) => {
                let check_hole = matches!(
                    declaration.kind,
                    aim::VariableKind::Let | aim::VariableKind::Const
                );
                for declarator in &declaration.declarations {
                    self.bind_at(
                        binding_name(&declarator.binding)?,
                        check_hole,
                        declarator.span,
                    );
                }
            }
            aim::Declaration::Function(function) => {
                // A sendable **function** of the module scope is not a lexical variable of the
                // module env: `Decl::IsSendableFunctionDecl` sees `ScriptFunction::
                // IsSendable()`, which `Helpers::SetFuncFlagsForDirectives` sets from the
                // `use sendable` directive in the function's own body
                // (`util/helpers.cpp:842-855`). The front end lifts that scan into
                // `FunctionDeclaration.directives.sendable`, and `NeedSetInSendableEnv` then
                // sends `SetLexical` to `NextSendableSlot()` (`binder/declaration.cpp:25-45`,
                // `binder/variable.cpp:63-73`).
                if self.module_scope && has_sendable_directive(function) {
                    self.bind_sendable(function.name.clone(), false, function.span);
                } else {
                    self.bind_at(function.name.clone(), false, function.span);
                }
            }
            aim::Declaration::Class(class) => {
                // Same rule for a sendable **class**. `Decl::IsSendableClassDecl` reads
                // `ClassDefinition::IsSendable()`, which the same directive scan sets from the
                // **constructor's** body (`util/helpers.cpp:836-843`: only
                // `func->IsConstructor()` marks the class). The front end lifts that
                // constructor-body reading into `ClassDeclaration.directives.sendable`, which is
                // what the predicate below reads.
                if self.module_scope && is_sendable_class(class) {
                    self.bind_sendable(class.name.clone(), true, class.span);
                } else {
                    self.bind_at(class.name.clone(), true, class.span);
                }
            }
            aim::Declaration::Using(using) => {
                for declarator in &using.declarations {
                    self.bind_at(binding_name(&declarator.binding)?, false, declarator.span);
                }
            }
            // The transformer declares an `enum` binding with `var` when the declaration is at
            // the top level (`CreateVariableDeclarationForTSEnumOrTSModule`:
            // `Scope()->Parent() == nullptr ? VAR : LET`, `transformer.cpp:2113-2117`), so the
            // name is an ordinary binding of this scope: no TDZ bit, and a nested reference
            // captures it into this function's env like any local.
            aim::Declaration::Enum(declaration) => {
                self.bind_at(declaration.name.clone(), false, declaration.span)
            }
            // `CreateVariableDeclarationForTSEnumOrTSModule` declares the namespace object
            // with `let` (`Scope()->Parent() == nullptr ? VAR : LET`,
            // `parser/transformer/transformer.cpp:2113-2117`); the reference's
            // `newlexenvwithname` lists `Utils` and the entry stores it with `stlexvar`, so it
            // is a lexical binding of this scope, not a module variable.
            aim::Declaration::Namespace(namespace) => {
                self.bind_at(namespace.name.clone(), true, namespace.span)
            }
        }
        Ok(())
    }

    /// The names a **module-level** statement binds in this scope's lexical env.
    ///
    /// Every `export`ed declaration binds a `ModuleVariable`, never a `LocalVariable`:
    /// `ModuleScope::AddBinding` takes its `ModuleVariable` arm exactly when
    /// `newDecl->IsImportOrExportDecl()`, i.e. when the declaration carries the `IMPORT` or
    /// `EXPORT` flag (`binder/scope.cpp:744-793`, `binder/declaration.h:108-111`), and
    /// `ModuleVariable::SetLexical` is a no-op (`binder/variable.cpp:82`). So a name behind
    /// `export` takes no `NextSlot()` and no scope-info entry — it lives in the module record
    /// and loads through `ldexternalmodulevar` / `ldlocalmodulevar`. Binding one here would push
    /// a slot into the module env and shift every later slot's index.
    ///
    /// `export default <expression>` binds no name at all, and a regular import binds a
    /// `ModuleVariable` too (`AddImportDecl` gives its `ImportDecl` the `IMPORT` flag,
    /// `parser/statementParser.cpp:2945-2954`), so neither takes a slot. The one import this env
    /// does hold is the **namespace** one, whose binding is the `ConstDecl` the entry hoist
    /// stores from `getmodulenamespace` into a lexical slot
    /// (`compiler/base/hoisting.cpp:92-104`).
    fn declare_module_declaration(
        &mut self,
        module: &aim::ModuleDeclaration,
    ) -> Result<(), &'static str> {
        match module {
            aim::ModuleDeclaration::Import(import) => {
                for specifier in &import.specifiers {
                    if let aim::ImportSpecifier::Namespace { local, .. } = specifier {
                        self.bind(local.clone(), true);
                    }
                }
            }
            aim::ModuleDeclaration::ExportNamed(_)
            | aim::ModuleDeclaration::ExportDefault(_)
            | aim::ModuleDeclaration::ExportAll(_)
            | aim::ModuleDeclaration::TsExportAssignment(_)
            | aim::ModuleDeclaration::TsNamespaceExport(_) => {}
        }
        Ok(())
    }

    /// Every `var` at any depth — `var` is function-scoped.
    fn collect_hoisted(&mut self, statements: &[aim::Statement]) -> Result<(), &'static str> {
        let mut var_names: Vec<String> = Vec::new();
        let mut nested: Vec<&[aim::Statement]> = Vec::new();
        for statement in statements {
            collect_nested_blocks(statement, &mut nested);
            if let aim::Statement::Declaration(aim::Declaration::Variable(declaration)) = statement
            {
                if matches!(declaration.kind, aim::VariableKind::Var) {
                    for declarator in &declaration.declarations {
                        var_names.push(binding_name(&declarator.binding)?);
                    }
                }
            }
            if let aim::Statement::For(for_statement) = statement {
                if let Some(aim::ForInit::VariableDeclaration(declaration)) = &for_statement.init {
                    if matches!(declaration.kind, aim::VariableKind::Var) {
                        for declarator in &declaration.declarations {
                            var_names.push(binding_name(&declarator.binding)?);
                        }
                    }
                }
            }
        }
        for name in var_names {
            self.bind(name, false);
        }
        for block in nested {
            self.collect_hoisted(block)?;
        }
        Ok(())
    }

    /// A reference to `name` at `depth`.
    ///
    /// `level != 0` is the only thing that makes a variable lexical, and `level` counts
    /// function boundaries — so a reference that never leaves the modelled function is a plain
    /// register read and never takes a slot.
    fn reference(&mut self, name: &str, depth: Depth) {
        // The innermost block / loop / catch / class scope that binds the name owns it.
        let owner = self
            .blocks
            .iter()
            .rev()
            .find_map(|(fn_level, owner, names)| {
                names
                    .iter()
                    .find(|(bound, _)| bound == name)
                    .map(|(_, binding)| (*fn_level, *owner, *binding))
            });
        if let Some((fn_level, owner, binding)) = owner {
            if let Owner::Class(index) = owner {
                // The class scope owns the binding and **is** a `VariableScope`, so
                // `SetLexical` lands the slot on the class env the definition site creates --
                // whether the reference sits in the method body itself or in a closure one
                // function boundary further down (`binder/scope.cpp:110-132`).
                self.take_class_slot(index, name, binding);
                return;
            }
            if fn_level == depth.fn_level {
                // Same function boundary: `level == 0`, no slot.
                return;
            }
            if owner == Owner::Loop || fn_level != 0 {
                // The owner is a loop's own env, or a scope of a function this model is not
                // modelling. Neither is this function's env.
                self.nested_scope_slots += 1;
                return;
            }
            // A plain block of this function: `EnclosingVariableScope()` is this function.
            self.take_slot_for(name, binding);
            return;
        }
        if depth.fn_level == 0 {
            return;
        }
        let Some(binding) = self.kinds.get(name).copied() else {
            // A free name: a global, a module variable or an unresolved reference. Not a
            // `LocalVariable` of this scope, so `SetLexical` is never called on it.
            return;
        };
        self.take_slot_for(name, binding);
    }

    /// Record the lexical references one type position makes.
    ///
    /// The binder rule is `binder/binder.cpp:317-345`: `SetLexical` runs on the leftmost
    /// identifier of a `TSQualifiedName` (`parser/parserImpl.cpp:1138-1165`, `:1207-1218`) and
    /// never on a plain `TSTypeReference`/`TSTypeQuery` name. `TypeFacts::references` is
    /// exactly that set, read off the typed tree by the producers; this walk no longer scans a
    /// type's spelling. `depth` is the scope the type position is bound in.
    fn reference_type(&mut self, facts: &aim::TypeFacts, depth: Depth) {
        for name in &facts.references {
            self.reference(name, depth);
        }
    }

    /// [`Walker::reference_type`] for every parameter of one signature.
    fn reference_parameters(&mut self, params: &[aim::Parameter], depth: Depth) {
        for parameter in params {
            self.reference_type(&parameter.type_facts, depth);
        }
    }

    /// `NextSlot()` / `NextSendableSlot()` plus `AddLexicalVarNameAndType`: the slot number is
    /// the count so far and the name is the variable's.
    ///
    /// Which counter it comes from is the one thing `Decl::NeedSetInSendableEnv` decides
    /// (`binder/variable.cpp:63-73`): a sendable class or function of the module scope takes a
    /// **sendable** slot, which is a separate index space, keeps the lexical env's count
    /// untouched and is not added to the scope-info names. A variable already given a slot keeps
    /// it (`SetLexical` returns early on `LexicalBound()`), and the identity is the variable,
    /// not the spelling.
    fn take_slot_for(&mut self, name: &str, binding: Binding) {
        let (ids, slots) = if binding.sendable {
            (&mut self.sendable_ids, &mut self.sendable)
        } else {
            (&mut self.slot_ids, &mut self.slots)
        };
        if ids.contains(&binding.id) {
            return;
        }
        ids.push(binding.id);
        slots.push(LexSlot {
            name: String::from(name),
            check_hole: binding.check_hole,
        });
        if !binding.sendable {
            self.slot_sites.push(binding.site);
        }
    }

    /// A class env's slot: `ClassScope::NextSlot()` plus the scope-info record
    /// (`binder/variable.cpp:48-73`, `binder/scope.h:548-586`), one slot per variable.
    fn take_class_slot(&mut self, index: usize, name: &str, binding: Binding) {
        let Some(ids) = self.class_slot_ids.get_mut(index) else {
            return;
        };
        if ids.contains(&binding.id) {
            return;
        }
        ids.push(binding.id);
        self.classes[index].slots.push(LexSlot {
            name: String::from(name),
            check_hole: binding.check_hole,
        });
    }

    /// A delayed capture's slot.
    ///
    /// `AddMandatoryParams` resolves `4newTarget`, `this` and `arguments` on the scope that owns
    /// them, whichever arrow inside it captured first (`binder/binder.cpp:1021-1074`), so all of
    /// a scope's arrows share one `this` variable's slot.
    fn take_delayed_slot(&mut self, name: &'static str, check_hole: bool) {
        let id = match self.kinds.get(name).copied() {
            Some(binding) => binding.id,
            None => match self.delayed_ids.get(name).copied() {
                Some(id) => id,
                None => {
                    let id = self.alloc_binding();
                    self.delayed_ids.insert(name, id);
                    id
                }
            },
        };
        self.take_slot_for(
            name,
            Binding {
                id,
                check_hole,
                sendable: false,
                site: AimSpan::default(),
            },
        );
    }

    /// Open a scope that binds `names`; the caller walks its body and calls [`Walker::exit`].
    ///
    /// Each name gets a fresh identity: two sibling blocks that both declare `const f` declare
    /// two different variables, and both are captured by their own closures. The declaring
    /// node's span travels with the binding so the emission side can tell the two slots apart.
    fn enter(&mut self, names: Vec<(String, bool, AimSpan)>, depth: Depth, owner: Owner) {
        let mut bindings = Vec::with_capacity(names.len());
        for (name, check_hole, site) in names {
            let id = self.alloc_binding();
            bindings.push((
                name,
                Binding {
                    id,
                    check_hole,
                    sendable: false,
                    site,
                },
            ));
        }
        self.blocks.push((depth.fn_level, owner, bindings));
    }

    fn exit(&mut self) {
        self.blocks.pop();
    }

    fn walk_statements(&mut self, statements: &[aim::Statement], depth: Depth) {
        for statement in statements {
            self.walk_statement(statement, depth);
        }
    }

    fn walk_statement(&mut self, statement: &aim::Statement, depth: Depth) {
        use aim::Statement::*;
        match statement {
            Block(block) => {
                // A block is a `LocalScope`: it shadows, but adds no function boundary.
                self.enter(
                    block_declarations(&block.statements, block.span.start),
                    depth,
                    Owner::Function,
                );
                self.walk_statements(&block.statements, depth);
                self.exit();
            }
            Expression(statement) => self.walk_expression(&statement.expression, depth),
            If(statement) => {
                self.walk_expression(&statement.test, depth);
                self.walk_statement(&statement.consequent, depth);
                if let Some(alternate) = statement.alternate.as_deref() {
                    self.walk_statement(alternate, depth);
                }
            }
            While(statement) => {
                self.walk_expression(&statement.test, depth);
                self.walk_statement(&statement.body, depth);
            }
            DoWhile(statement) => {
                self.walk_statement(&statement.body, depth);
                self.walk_expression(&statement.test, depth);
            }
            For(statement) => {
                let mut names = Vec::new();
                match &statement.init {
                    Some(aim::ForInit::VariableDeclaration(declaration)) => {
                        let check_hole = matches!(
                            declaration.kind,
                            aim::VariableKind::Let | aim::VariableKind::Const
                        );
                        for declarator in &declaration.declarations {
                            if let Ok(name) = binding_name(&declarator.binding) {
                                names.push((name, check_hole, declarator.span));
                            }
                        }
                        for declarator in &declaration.declarations {
                            self.reference_type(&declarator.type_facts, depth);
                            if let Some(init) = &declarator.init {
                                self.walk_expression(init, depth);
                            }
                        }
                    }
                    Some(aim::ForInit::Expression(expression)) => {
                        self.walk_expression(expression, depth)
                    }
                    None => {}
                }
                // A `let`/`const` head belongs to the loop scope, which has its own env.
                self.enter(names, depth, Owner::Loop);
                if let Some(test) = &statement.test {
                    self.walk_expression(test, depth);
                }
                self.walk_statement(&statement.body, depth);
                if let Some(update) = &statement.update {
                    self.walk_expression(update, depth);
                }
                self.exit();
            }
            ForIn(statement) => {
                let names = for_target_names(&statement.left);
                self.walk_expression(&statement.right, depth);
                self.enter(names, depth, Owner::Loop);
                self.walk_statement(&statement.body, depth);
                self.exit();
            }
            ForOf(statement) => {
                let names = for_target_names(&statement.left);
                self.walk_expression(&statement.right, depth);
                self.enter(names, depth, Owner::Loop);
                self.walk_statement(&statement.body, depth);
                self.exit();
            }
            Labeled(statement) => self.walk_statement(&statement.body, depth),
            Return(statement) => {
                if let Some(argument) = &statement.argument {
                    self.walk_expression(argument, depth);
                }
            }
            Throw(statement) => self.walk_expression(&statement.argument, depth),
            Switch(statement) => {
                self.walk_expression(&statement.discriminant, depth);
                for case in &statement.cases {
                    if let Some(test) = &case.test {
                        self.walk_expression(test, depth);
                    }
                    self.walk_statements(&case.statements, depth);
                }
            }
            Try(statement) => {
                self.walk_statements(&statement.block.statements, depth);
                if let Some(handler) = &statement.handler {
                    let mut names = Vec::new();
                    if let Some(binding) = &handler.binding {
                        if let Ok(name) = binding_name(binding) {
                            names.push((name, false, AimSpan::default()));
                        }
                    }
                    self.enter(names, depth, Owner::Function);
                    self.walk_statements(&handler.body.statements, depth);
                    self.exit();
                }
                if let Some(finalizer) = &statement.finalizer {
                    self.walk_statements(&finalizer.statements, depth);
                }
            }
            With(_) => self.refuse("with-statement"),
            Declaration(declaration) => self.walk_declaration(declaration, depth),
            ModuleDeclaration(module) => self.walk_module_declaration(module, depth),
            Break(_) | Continue(_) | Debugger(_) | Empty(_) => {}
            #[expect(deprecated)]
            PendingDeclaration(_) => {}
        }
    }

    /// Walk the body an `export` wraps. The binder walks every node of the program AST, so a
    /// class method or a function body under `export` is an ordinary function boundary and its
    /// references to module-scope bindings are ordinary captures.
    fn walk_module_declaration(&mut self, module: &aim::ModuleDeclaration, depth: Depth) {
        match module {
            aim::ModuleDeclaration::Import(_)
            | aim::ModuleDeclaration::ExportAll(_)
            | aim::ModuleDeclaration::TsNamespaceExport(_) => {}
            aim::ModuleDeclaration::ExportNamed(export) => {
                if let Some(declaration) = &export.declaration {
                    self.walk_declaration(declaration, depth);
                }
            }
            aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                aim::ExportDefaultDeclarationKind::Class(class) => self.walk_class(class, depth),
                aim::ExportDefaultDeclarationKind::Function(function) => {
                    if let Some(body) = &function.body {
                        let inner = depth.function(false);
                        self.reference_parameters(&function.params, inner);
                        self.reference_type(&function.return_type_facts, inner);
                        self.enter(
                            block_declarations(&body.statements, body.span.start),
                            inner,
                            Owner::Function,
                        );
                        self.walk_statements(&body.statements, inner);
                        self.exit();
                    }
                }
                aim::ExportDefaultDeclarationKind::Expression(expression) => {
                    self.walk_expression(expression, depth)
                }
            },
            aim::ModuleDeclaration::TsExportAssignment(assignment) => {
                self.walk_expression(&assignment.expression, depth)
            }
        }
    }

    fn walk_declaration(&mut self, declaration: &aim::Declaration, depth: Depth) {
        match declaration {
            aim::Declaration::Variable(declaration) => {
                for declarator in &declaration.declarations {
                    // The annotation is bound in the scope the declarator sits in, so its
                    // level is this walk's `depth`; a dotted type name there is a reference
                    // from that scope (`binder/binder.cpp:317-345`).
                    self.reference_type(&declarator.type_facts, depth);
                    if let Some(init) = &declarator.init {
                        self.walk_expression(init, depth);
                    }
                }
            }
            aim::Declaration::Function(function) => {
                if let Some(body) = &function.body {
                    // A non-arrow function: `this` below it is its own.
                    let inner = depth.function(false);
                    self.reference_parameters(&function.params, inner);
                    self.reference_type(&function.return_type_facts, inner);
                    self.enter(
                        block_declarations(&body.statements, body.span.start),
                        inner,
                        Owner::Function,
                    );
                    self.walk_statements(&body.statements, inner);
                    self.exit();
                }
            }
            aim::Declaration::Class(class) => self.walk_class(class, depth),
            aim::Declaration::Using(using) => {
                for declarator in &using.declarations {
                    if let Some(init) = &declarator.init {
                        self.walk_expression(init, depth);
                    }
                }
            }
            aim::Declaration::Enum(enumeration) => {
                // `CreateCallExpressionForTsEnum` puts the member statements in a function of
                // their own (`parser/transformer/transformer.cpp:2125-2180`), so a name an
                // initializer reads is captured one function boundary below this scope.
                let inner = depth.function(true);
                for member in &enumeration.members {
                    if let Some(init) = &member.init {
                        self.walk_expression(init, inner);
                    }
                }
            }
            // The IIFE is a function boundary of its own, so a name its body reads from this
            // scope is captured across it; the declaration's own binding is the `let Ns;` the
            // module scope already binds.
            aim::Declaration::Namespace(namespace) => {
                self.bind_at(namespace.name.clone(), true, namespace.span)
            }
        }
    }

    /// A class body is a `ClassScope : VariableScope` (`binder/scope.h:850-863`), but its
    /// binding table holds **one** name: the class's own, which the parser adds while the class
    /// scope is current (`ParserImpl::SetIdentNodeInClassDefinition` calls
    /// `Binder()->AddDecl<binder::ConstDecl>` inside `ParseClassDefinition`,
    /// `parser/parserImpl.cpp:3307-3336`). Its public members are **not** variables: `this.x`
    /// is a member access, and `BuildClassEnvironment` (`ir/base/classDefinition.cpp:461-514`)
    /// puts computed keys in `computedNames_` and `#` names in `privateNames_`, two slot tables
    /// of the class env (`binder/scope.h:868-886`), never bindings `Scope::Find` can return. A
    /// TS parameter property is an ordinary constructor **parameter** (the transformer rewrites
    /// `constructor(public a: T)` into `this.a = a`,
    /// `parser/transformer/transformer.cpp:737-777`), so the method's own `FunctionParamScope`
    /// binds it, not this one.
    ///
    /// Binding the member keys shadowed the enclosing scope for no reason: with `get isON()` in
    /// a class, a `new isON()` in one of its methods resolved to the accessor key and never
    /// reached the module's `class isON`, so the module env lost a slot.
    fn walk_class(&mut self, class: &aim::ClassDeclaration, depth: Depth) {
        if let Some(parent) = &class.extends {
            self.walk_expression(parent, depth);
        }
        let class_depth = depth.function(false);
        // The class scope's binding table holds one name, the class's own; a method or a
        // closure in the class body that reads it makes it lexical **on the class scope**, so
        // the slot belongs to the class env the definition site creates
        // (`ir/base/classDefinition.cpp:392`, `compiler/core/envScope.cpp:48-57`,
        // `binder/variable.cpp:42-73`). A class whose body also adds computed-key or `#`-private
        // slots is left unmodelled (`class_env_supported`): the emission side has no code for
        // those tables yet, and a class env with a guessed slot count would be worse than the
        // current placement in the enclosing env.
        let class_env = if class_env_supported(class) && !is_sendable_class(class) {
            let index = self.classes.len();
            self.classes.push(ClassEnv {
                start: class.span.start,
                slots: Vec::new(),
            });
            self.class_slot_ids.push(Vec::new());
            // An anonymous class **expression** has no identifier and therefore no inner
            // binding (`ir/base/classDefinition.cpp:139-147` returns without one); its class
            // env, if it has one, holds only computed keys / private names.
            if class.name.is_empty() {
                None
            } else {
                Some((index, vec![(class.name.clone(), true, class.span)]))
            }
        } else {
            None
        };
        match class_env {
            Some((index, names)) => self.enter(names, class_depth, Owner::Class(index)),
            None => self.enter(Vec::new(), class_depth, Owner::Function),
        }
        for member in &class.members {
            match member {
                aim::ClassElement::Method(method) => {
                    if let Some(body) = &method.body {
                        // A parameter's or the return type's annotation is bound in the
                        // method's own `FunctionParamScope`, one function boundary below the
                        // class scope (`binder/binder.cpp:317-345`): a dotted type name there
                        // is a lexical reference from that scope, see
                        // [`Walker::reference_type`].
                        self.reference_parameters(&method.params, class_depth);
                        self.reference_type(&method.return_type_facts, class_depth);
                        // The method's parameters belong to its own `FunctionParamScope`.
                        self.enter(
                            parameter_bindings(&method.params),
                            class_depth,
                            Owner::Function,
                        );
                        self.enter(
                            block_declarations(&body.statements, body.span.start),
                            class_depth,
                            Owner::Function,
                        );
                        self.walk_statements(&body.statements, class_depth);
                        self.exit();
                        self.exit();
                    }
                }
                aim::ClassElement::Property(property) => {
                    // The annotation is parsed while the class scope is current, so a dotted
                    // type name there is a reference from the class scope
                    // (`binder/binder.cpp:317-345`).
                    self.reference_type(&property.type_facts, class_depth);
                    if let Some(init) = &property.init {
                        // A field initialiser runs inside the constructor frame.
                        self.walk_expression(init, class_depth);
                    }
                }
                aim::ClassElement::StaticBlock(block) => {
                    self.walk_statements(&block.body, class_depth);
                }
                // `accessor x = 1` keeps no initialiser in AIM; nothing to walk.
                aim::ClassElement::Accessor(_) => {}
            }
        }
        self.exit();
    }

    fn walk_expression(&mut self, expression: &aim::Expression, depth: Depth) {
        use aim::Expression::*;
        match expression {
            Identifier(identifier) => {
                if identifier.name == FUNCTION_ARGUMENTS && depth.own_this && depth.fn_level > 0 {
                    // `Binder::InstantiateArguments` (`binder/binder.cpp:288-316`) installs the
                    // `arguments` binding on the nearest **non-arrow** function scope and sets
                    // `USE_ARGS` there; `LookupReference(FUNCTION_ARGUMENTS)` (`:1067-1069`)
                    // then makes it lexical on that scope.
                    self.delayed_capture(DelayedCapture::Arguments);
                }
                self.reference(&identifier.name, depth);
            }
            This(_) => {
                if depth.own_this && depth.fn_level > 0 {
                    // `ResolveReference` only sets `USE_THIS` on the enclosing function scope
                    // (`binder/binder.cpp:974-979`); the slot comes from `AddMandatoryParams`
                    // (`:1021-1074`), which runs after every identifier was resolved, so the
                    // delayed slots land after every identifier slot.
                    self.delayed_capture(DelayedCapture::This);
                }
            }
            Parenthesized(expression) => self.walk_expression(&expression.expression, depth),
            Sequence(expression) => {
                for item in &expression.expressions {
                    self.walk_expression(item, depth);
                }
            }
            StaticMember(expression) => self.walk_expression(&expression.object, depth),
            ComputedMember(expression) => {
                self.walk_expression(&expression.object, depth);
                self.walk_expression(&expression.expression, depth);
            }
            PrivateField(expression) => self.walk_expression(&expression.object, depth),
            Call(expression) => {
                self.walk_expression(&expression.callee, depth);
                for argument in &expression.arguments {
                    match argument {
                        aim::Argument::Expression(expression) => {
                            self.walk_expression(expression, depth)
                        }
                        aim::Argument::Spread(spread) => {
                            self.walk_expression(&spread.argument, depth)
                        }
                    }
                }
            }
            New(expression) => {
                self.walk_expression(&expression.callee, depth);
                for argument in &expression.arguments {
                    self.walk_expression(argument, depth);
                }
            }
            Assignment(expression) => {
                match &expression.left {
                    aim::AssignmentTarget::Expression(target) => {
                        self.walk_expression(target, depth)
                    }
                    aim::AssignmentTarget::Pattern(pattern) => self.walk_pattern(pattern, depth),
                }
                self.walk_expression(&expression.right, depth);
            }
            Binary(expression) => {
                self.walk_expression(&expression.left, depth);
                self.walk_expression(&expression.right, depth);
            }
            Logical(expression) => {
                self.walk_expression(&expression.left, depth);
                self.walk_expression(&expression.right, depth);
            }
            Unary(expression) => self.walk_expression(&expression.argument, depth),
            Update(expression) => self.walk_expression(&expression.argument, depth),
            Conditional(expression) => {
                self.walk_expression(&expression.test, depth);
                self.walk_expression(&expression.consequent, depth);
                self.walk_expression(&expression.alternate, depth);
            }
            Array(expression) => {
                for element in &expression.elements {
                    match element {
                        aim::ArrayElement::Expression(expression) => {
                            self.walk_expression(expression, depth)
                        }
                        aim::ArrayElement::Spread(spread) => {
                            self.walk_expression(&spread.argument, depth)
                        }
                        aim::ArrayElement::Elision(_) => {}
                    }
                }
            }
            Object(expression) => {
                for property in &expression.properties {
                    if property.computed {
                        // AIM keeps a computed key as source text, not as an expression, so
                        // the name it references is not recoverable here.
                        self.refuse("computed-key");
                    }
                    if let Some(value) = &property.value {
                        self.walk_expression(value, depth);
                    }
                }
            }
            Template(expression) => {
                for item in &expression.expressions {
                    self.walk_expression(item, depth);
                }
            }
            TaggedTemplate(expression) => {
                self.walk_expression(&expression.tag, depth);
                for item in &expression.quasi.expressions {
                    self.walk_expression(item, depth);
                }
            }
            Chain(expression) => self.walk_expression(&expression.expression, depth),
            TsAs(expression) => self.walk_expression(&expression.expression, depth),
            TsSatisfies(expression) => self.walk_expression(&expression.expression, depth),
            TsTypeAssertion(expression) => self.walk_expression(&expression.expression, depth),
            TsNonNull(expression) => self.walk_expression(&expression.expression, depth),
            TsInstantiation(expression) => self.walk_expression(&expression.expression, depth),
            Await(expression) => self.walk_expression(&expression.argument, depth),
            Yield(expression) => {
                if let Some(argument) = &expression.argument {
                    self.walk_expression(argument, depth);
                }
            }
            Import(expression) => {
                self.walk_expression(&expression.source, depth);
                if let Some(options) = &expression.options {
                    self.walk_expression(options, depth);
                }
            }
            // An arrow keeps the enclosing `this` and opens its own function boundary.
            Arrow(arrow) => {
                let inner = depth.function(depth.own_this);
                // The arrow's signature is bound in its own `FunctionParamScope`, the same
                // function boundary its body sits in (`binder/binder.cpp:317-345`).
                self.reference_parameters(&arrow.params, inner);
                self.reference_type(&arrow.return_type_facts, inner);
                // `AddMandatoryParams` iterates `functionScopes_` in creation order
                // (`binder/binder.cpp:1021-1074`), which is the pre-order of this walk: an
                // arrow's delayed slots precede those of the arrows nested inside it.
                self.open_arrow();
                // The arrow's own `FunctionParamScope` owns its parameters: a reference to
                // one of them resolves at `level == 0` inside the arrow
                // (`binder/scope.cpp:94-146`), so it must not be mistaken for a capture from
                // the function being modelled.
                self.enter(parameter_bindings(&arrow.params), inner, Owner::Function);
                for parameter in &arrow.params {
                    if let Some(default) = &parameter.default {
                        self.walk_expression(default, inner);
                    }
                }
                match &arrow.body {
                    aim::ArrowBody::Block(block) => {
                        self.enter(
                            block_declarations(&block.statements, block.span.start),
                            inner,
                            Owner::Function,
                        );
                        self.walk_statements(&block.statements, inner);
                        self.exit();
                    }
                    aim::ArrowBody::Expression(expression) => {
                        self.walk_expression(expression, inner)
                    }
                }
                self.exit();
                self.close_arrow();
            }
            Function(function) => {
                let inner = depth.function(false);
                // Same `FunctionParamScope` rule as the arrow arm, signature included.
                self.reference_parameters(&function.params, inner);
                self.reference_type(&function.return_type_facts, inner);
                self.enter(parameter_bindings(&function.params), inner, Owner::Function);
                for parameter in &function.params {
                    if let Some(default) = &parameter.default {
                        self.walk_expression(default, inner);
                    }
                }
                self.enter(
                    block_declarations(&function.body.statements, function.body.span.start),
                    inner,
                    Owner::Function,
                );
                self.walk_statements(&function.body.statements, inner);
                self.exit();
                self.exit();
            }
            Class(class) => self.walk_class(&class.class, depth),
            PrivateIn(expression) => self.walk_expression(&expression.right, depth),
            MetaProperty(property) => {
                if property.raw == "new.target" && depth.own_this && depth.fn_level > 0 {
                    // `ResolveReference` sets `USE_NEW_TARGET` on the nearest enclosing
                    // function scope (`binder/binder.cpp:980-987`); the arrow's own
                    // `AddMandatoryParams` pass then resolves `MANDATORY_PARAM_NEW_TARGET`
                    // (`:1060-1062`) and the captured parameter lands on the modelled scope.
                    self.delayed_capture(DelayedCapture::NewTarget);
                }
            }
            // Leaves: no sub-expression, no reference.
            Boolean(_) | Null(_) | Numeric(_) | BigInt(_) | RegExp(_) | String(_) | Super(_)
            | JsxElement(_) | JsxFragment(_) => {}
        }
    }

    fn walk_pattern(&mut self, pattern: &aim::BindingPattern, depth: Depth) {
        match pattern {
            aim::BindingPattern::Member(expression) => self.walk_expression(expression, depth),
            aim::BindingPattern::Identifier(_) => {}
            aim::BindingPattern::Object(object) => {
                for (_, value) in &object.properties {
                    self.walk_pattern(value, depth);
                }
            }
            aim::BindingPattern::Array(array) => {
                for element in array.elements.iter().flatten() {
                    self.walk_pattern(element, depth);
                }
            }
            aim::BindingPattern::Assignment(assignment) => {
                self.walk_pattern(&assignment.left, depth);
                self.walk_expression(&assignment.right, depth);
            }
        }
    }
}

/// `Decl::IsSendableFunctionDecl`: `ScriptFunction::IsSendable()`.
///
/// `Helpers::SetFuncFlagsForDirectives` (`util/helpers.cpp:806-864`) scans the function's own
/// directive prologue and sets `ScriptFunctionFlags::SENDABLE` on `"use sendable"`; the front end
/// lifts that scan into `DirectiveFlags` — the text population reads the prologue it lowered
/// (`aim/frontend/declaration.rs`: `directives_of`), the transpile population takes it from the
/// mask name table (`aim_stage`), the typed population from the `.ets` decorator — so the flag
/// **is** the source fact. This model therefore reads the flag instead of re-parsing
/// `Block.directives`, which keeps the same spelling for the printer and is the other axis
/// (`src/aim/node.rs:366-372`).
fn has_sendable_directive(function: &aim::FunctionDeclaration) -> bool {
    function.directives.sendable
}

/// `Decl::IsSendableClassDecl`: `ClassDefinition::IsSendable()`.
///
/// The directive scan sets that bit only when the function it scans is the class's
/// **constructor** (`util/helpers.cpp:836-843`: `if (func->IsConstructor()) classDef->
/// SetSendable()`), and the front end's `directives_of` lifts exactly the constructor body's
/// prologue into `ClassDeclaration.directives.sendable`, so the flag carries the fact the class
/// node itself does not spell.
pub(crate) fn is_sendable_class(class: &aim::ClassDeclaration) -> bool {
    class.directives.sendable
}

/// `true` when the class body adds no slot to its class env besides the name binding.
///
/// `BuildClassEnvironment` (`ir/base/classDefinition.cpp:461-514`) fills the class scope's
/// `slotIndex_` from two tables before any reference is resolved: a computed key
/// (`AddClassVariable`) and every `#`-private name (`AddPrivateName`). Those tables are emitted
/// by code paths this backend refuses or does not model — `CompileComputedKeys`,
/// `CreateClassPrivateBuffer` / `CreatePrivateProperty` (`:396-415`,
/// `:170-201`) — so a class that has one keeps the previous placement (no class env) instead of
/// getting an env with a guessed slot count. A class accessor (`accessor x`) compiles through
/// the accessor path, which `class_value` also refuses.
fn class_env_supported(class: &aim::ClassDeclaration) -> bool {
    !class.members.iter().any(|member| match member {
        aim::ClassElement::Method(method) => method.computed || method.key.starts_with('#'),
        aim::ClassElement::Property(property) => property.computed || property.key.starts_with('#'),
        aim::ClassElement::Accessor(_) => true,
        aim::ClassElement::StaticBlock(_) => false,
    })
}

/// Model one class scope's own env, for the closure chain that crosses it.
///
/// A body compiled *inside* a class member (a closure nested in a method, in the constructor or
/// in a field initialiser) resolves an outer name through the class scope: `ClassScope` is a
/// `VariableScope`, so its `NeedLexEnv()` raises the `lexLevel` of every load that crosses it
/// (`binder/scope.cpp:110-132`), and a reference to the class's own name is owned by it. This
/// entry point walks the class body's scopes to recover exactly that slot list. `None` when the
/// class is outside the modelled set (`class_env_supported` / a sendable class, whose scope is
/// **not** a `VariableScope`, `binder/scope.cpp:173-177`).
pub(crate) fn class_env(class: &aim::ClassDeclaration) -> Option<ClassEnv> {
    if is_sendable_class(class) || !class_env_supported(class) {
        return None;
    }
    let mut walker = Walker {
        function_scope: Default::default(),
        kinds: Default::default(),
        blocks: Vec::new(),
        slots: Vec::new(),
        slot_ids: Vec::new(),
        slot_sites: Vec::new(),
        classes: Vec::new(),
        class_slot_ids: Vec::new(),
        sendable: Vec::new(),
        sendable_ids: Vec::new(),
        delayed_ids: Default::default(),
        next_binding: 0,
        module_scope: false,
        refused: None,
        nested_scope_slots: 0,
        delayed: Vec::new(),
        open_arrows: Vec::new(),
    };
    walker.walk_class(
        class,
        Depth {
            fn_level: 0,
            own_this: false,
        },
    );
    walker.classes.into_iter().next()
}

/// The names a block binds directly -- its `let`/`const`/`function`/`class` declarations --
/// each with the TDZ bit of its declaration.
///
/// The site of every name is the **scope's entry position** (`scope_start`, the block's opening
/// brace), not the declaring node's span. `Scope::Find` resolves a reference through the scope
/// chain, so a binding is visible from the moment its scope is entered: inside one block a
/// closure declared before a `const` still reaches that `const`. The emission side picks
/// between two same-named slots by comparing the reference's position with these sites
/// (`body::frame::slot_named`), so anchoring at the declaration would leave the later
/// declaration beyond the closure's own reference position and resolve it to an earlier
/// sibling block's slot; anchoring at the scope's entry is the block the reference is actually
/// in. `scope_start` is the block's `{`; `end` only has to differ from the empty span the
/// delayed slots use as "no declaration".
fn block_declarations(
    statements: &[aim::Statement],
    scope_start: u32,
) -> Vec<(String, bool, AimSpan)> {
    let site = AimSpan::new(scope_start, scope_start.max(1));
    let mut names = Vec::new();
    for statement in statements {
        if let aim::Statement::Declaration(declaration) = statement {
            match declaration {
                aim::Declaration::Variable(declaration)
                    if !matches!(declaration.kind, aim::VariableKind::Var) =>
                {
                    let check_hole = matches!(
                        declaration.kind,
                        aim::VariableKind::Let | aim::VariableKind::Const
                    );
                    for declarator in &declaration.declarations {
                        if let Ok(name) = binding_name(&declarator.binding) {
                            names.push((name, check_hole, site));
                        }
                    }
                }
                aim::Declaration::Function(function) => {
                    names.push((function.name.clone(), false, site));
                }
                aim::Declaration::Class(class) => names.push((class.name.clone(), true, site)),
                _ => {}
            }
        }
    }
    names
}

/// The names a `for`/`for-in`/`for-of` head binds to its loop scope.
fn for_target_names(target: &aim::ForTarget) -> Vec<(String, bool, AimSpan)> {
    let declaration = match target {
        aim::ForTarget::VariableDeclaration(declaration) => declaration,
        _ => return Vec::new(),
    };
    let check_hole = matches!(
        declaration.kind,
        aim::VariableKind::Let | aim::VariableKind::Const
    );
    let mut names = Vec::new();
    for declarator in &declaration.declarations {
        if let Ok(name) = binding_name(&declarator.binding) {
            names.push((name, check_hole, declarator.span));
        }
    }
    names
}

/// The names a parameter list binds, each owned by the nested function's own scope.
fn parameter_bindings(params: &[aim::Parameter]) -> Vec<(String, bool, AimSpan)> {
    let mut names = Vec::new();
    for parameter in params {
        pattern_binding_names(&parameter.binding, parameter.span, &mut names);
    }
    names
}

/// Every name a binding pattern binds (`{ a, b: [c] }` binds `a`, `c`).
fn pattern_binding_names(
    pattern: &aim::BindingPattern,
    site: AimSpan,
    out: &mut Vec<(String, bool, AimSpan)>,
) {
    match pattern {
        aim::BindingPattern::Identifier(name) => out.push((name.clone(), false, site)),
        aim::BindingPattern::Object(object) => {
            for (_, value) in &object.properties {
                pattern_binding_names(value, site, out);
            }
        }
        aim::BindingPattern::Array(array) => {
            for element in array.elements.iter().flatten() {
                pattern_binding_names(element, site, out);
            }
        }
        aim::BindingPattern::Assignment(assignment) => {
            pattern_binding_names(&assignment.left, site, out);
        }
        // A member assignment target is not a binding name.
        aim::BindingPattern::Member(_) => {}
    }
}

/// The single name a plain identifier pattern binds.
fn binding_name(pattern: &aim::BindingPattern) -> Result<String, &'static str> {
    match pattern {
        aim::BindingPattern::Identifier(name) => Ok(name.clone()),
        _ => Err("binding-pattern"),
    }
}

/// Push every nested statement list of `statement` (the recursion `collect_hoisted` needs).
fn collect_nested_blocks<'a>(statement: &'a aim::Statement, out: &mut Vec<&'a [aim::Statement]>) {
    use aim::Statement::*;
    match statement {
        Block(block) => out.push(&block.statements),
        If(statement) => {
            collect_nested_blocks(&statement.consequent, out);
            if let Some(alternate) = statement.alternate.as_deref() {
                collect_nested_blocks(alternate, out);
            }
        }
        While(statement) => collect_nested_blocks(&statement.body, out),
        DoWhile(statement) => collect_nested_blocks(&statement.body, out),
        For(statement) => collect_nested_blocks(&statement.body, out),
        ForIn(statement) => collect_nested_blocks(&statement.body, out),
        ForOf(statement) => collect_nested_blocks(&statement.body, out),
        Labeled(statement) => collect_nested_blocks(&statement.body, out),
        Switch(statement) => {
            for case in &statement.cases {
                out.push(&case.statements);
            }
        }
        Try(statement) => {
            out.push(&statement.block.statements);
            if let Some(handler) = &statement.handler {
                out.push(&handler.body.statements);
            }
            if let Some(finalizer) = &statement.finalizer {
                out.push(&finalizer.statements);
            }
        }
        With(statement) => collect_nested_blocks(&statement.body, out),
        _ => {}
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim::node as aim;
    use crate::build::lower::ets2aim::frontend::legacy as frontend;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    /// `(parameter names, body)` of the first top-level function in `source`.
    fn function_of(source: &str) -> (Vec<String>, aim::Block) {
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
        assert!(
            !parsed.panicked && parsed.errors.is_empty(),
            "the test source must parse cleanly: {:?}",
            parsed.errors
        );
        let ctx = frontend::LowerCtx::new(source);
        let file = frontend::lower_program(&ctx, &parsed.program);
        for statement in &file.statements {
            if let aim::Statement::Declaration(aim::Declaration::Function(function)) = statement {
                let names = function
                    .params
                    .iter()
                    .filter_map(|parameter| match &parameter.binding {
                        aim::BindingPattern::Identifier(name) => Some(name.clone()),
                        _ => None,
                    })
                    .collect();
                let body = function.body.clone().expect("the function has a body");
                return (names, body);
            }
        }
        panic!("no top-level function in the test source");
    }

    /// The top-level statement list of `source`: the module scope's body.
    fn module_of(source: &str) -> Vec<aim::Statement> {
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
        assert!(
            !parsed.panicked && parsed.errors.is_empty(),
            "the test source must parse cleanly: {:?}",
            parsed.errors
        );
        let ctx = frontend::LowerCtx::new(source);
        let file = frontend::lower_program(&ctx, &parsed.program);
        file.statements
    }

    /// `(parameter names, body expression)` of the first **expression-bodied** arrow inside the
    /// first top-level function of `source`.
    fn arrow_expression_of(source: &str) -> (Vec<String>, aim::Expression) {
        let (_, body) = function_of(source);
        for statement in &body.statements {
            if let aim::Statement::Declaration(aim::Declaration::Variable(declaration)) = statement
            {
                for declarator in &declaration.declarations {
                    if let Some(aim::Expression::Arrow(arrow)) = &declarator.init {
                        if let aim::ArrowBody::Expression(expression) = &arrow.body {
                            let names = arrow
                                .params
                                .iter()
                                .filter_map(|parameter| match &parameter.binding {
                                    aim::BindingPattern::Identifier(name) => Some(name.clone()),
                                    _ => None,
                                })
                                .collect();
                            return (names, (**expression).clone());
                        }
                    }
                }
            }
        }
        panic!("no expression-bodied arrow in the test source");
    }

    fn model_of(source: &str) -> LexModel {
        let (params, body) = function_of(source);
        model(&params, &body.statements, true)
    }

    fn names(model: &LexModel) -> Vec<&str> {
        model.slots.iter().map(|slot| slot.name.as_str()).collect()
    }

    #[test]
    fn an_exported_class_method_captures_a_module_binding() {
        // `export` wraps a declaration; the binder resolves the whole program AST
        // (`binder/binder.cpp:189`, `:199`), so a method under `export default class` is an
        // ordinary function boundary and `DOMAIN` is a module-scope lexical variable -- the
        // `["DOMAIN"]` entry-env literal every product record carries.
        let statements = module_of(
            "const DOMAIN = 0x0000;\nexport default class EntryAbility { onCreate(): void { log(DOMAIN); } }",
        );
        let model = model(&[], &statements, false);
        assert_eq!(names(&model), vec!["DOMAIN"]);
        assert!(model.need_env());
    }

    #[test]
    fn an_exported_function_captures_a_module_binding() {
        let statements =
            module_of("const shared = 1;\nexport function helper(): number { return shared; }");
        let model = model(&[], &statements, false);
        assert_eq!(names(&model), vec!["shared"]);
    }

    #[test]
    fn an_exported_declaration_takes_no_lexical_slot() {
        // `export class V2Order {}` binds a `ModuleVariable`, not a `LocalVariable`
        // (`binder/scope.cpp:744-793`: the CLASS arm picks `ModuleVariable` whenever the
        // declaration carries the `EXPORT` flag), and `ModuleVariable::SetLexical` is a no-op
        // (`binder/variable.cpp:82`). A closure reading it is therefore not a capture: the load
        // is `ldlocalmodulevar`, and the module env stays empty.
        let statements = module_of("export class V2Order {}\nconst make = () => new V2Order();");
        let model = model_module(&statements);
        assert!(
            names(&model).is_empty(),
            "an exported declaration takes no lexical slot: {:?}",
            names(&model)
        );
        assert!(!model.need_env());
    }

    #[test]
    fn a_sendable_class_of_the_module_scope_takes_a_sendable_slot_not_a_lexical_one() {
        // The `use sendable` directive in the **constructor** body marks the ClassDefinition
        // sendable (`util/helpers.cpp:836-843`). At module scope and api >= 12,
        // `Decl::NeedSetInSendableEnv` holds (`binder/declaration.cpp:25-45`), so `SetLexical`
        // takes `NextSendableSlot()` and returns before `AddLexicalVarNameAndType`
        // (`binder/variable.cpp:63-73`): no lexical slot, no scope-info name, and the variable
        // is captured into the sendable env by `new Point()` one boundary down.
        let statements = module_of(
            "class Point { constructor() { 'use sendable'; } }\n\
             function origin(): Point { return new Point(); }",
        );
        let model = model_module(&statements);
        assert!(
            names(&model).is_empty(),
            "a sendable class takes no lexical slot: {:?}",
            names(&model)
        );
        assert_eq!(
            model
                .sendable
                .iter()
                .map(|slot| slot.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Point"]
        );
        assert_eq!(model.sendable_count(), 1);
    }

    #[test]
    fn a_sendable_function_of_the_module_scope_takes_a_sendable_slot_too() {
        // `Decl::IsSendableFunctionDecl` reads the `ScriptFunction`'s SENDABLE flag, which the
        // same directive scan sets from the **function's own** body (`util/helpers.cpp:845-855`).
        let statements = module_of(
            "function make(n: number): number { 'use sendable'; return n; }\n\
             function use(): number { return make(1); }",
        );
        let model = model_module(&statements);
        assert!(names(&model).is_empty(), "got {:?}", names(&model));
        assert_eq!(
            model
                .sendable
                .iter()
                .map(|slot| slot.name.as_str())
                .collect::<Vec<_>>(),
            vec!["make"]
        );
    }

    #[test]
    fn a_sendable_class_below_the_module_scope_keeps_a_lexical_slot() {
        // `NeedSetInSendableEnv` requires the owning scope to be a **module** scope
        // (`binder/declaration.cpp:27-29`), so the same declaration inside a function is an
        // ordinary lexical variable of that function: modelling `host`'s own scope (which is
        // not the module scope) gives `Point` a lexical slot and no sendable one.
        let model = model_of(
            "function host(): void { class Point { constructor() { 'use sendable'; } }\n\
             const read = () => new Point(); }",
        );
        assert_eq!(names(&model), vec!["Point"]);
        assert!(model.sendable.is_empty());
    }

    #[test]
    fn two_sibling_blocks_that_declare_the_same_name_take_a_slot_each() {
        // Two `LocalVariable`s with one spelling: each `const` belongs to its own block scope
        // and each is captured by an arrow inside that block, so `NextSlot()` hands out two
        // slots. The reference's scope-info buffer names such a pair twice
        // (`fixtures/list-item-comment/actual/golden.disasm:624`:
        // `deepRenderFunction, itemCreation, deepRenderFunction, itemCreation, this`), which is
        // why slots are keyed on the variable and not on the name.
        let model = model_of(
            "function render(): void {\n\
                 { const deep = () => 1; const use = () => deep(); }\n\
                 { const deep = () => 2; const use = () => deep(); }\n\
             }",
        );
        assert_eq!(names(&model), vec!["deep", "deep"]);
    }

    #[test]
    fn an_expression_bodied_arrow_captures_its_parameter_from_a_nested_arrow() {
        // `(y) => (() => y)`: the inner arrow crosses one function boundary, so `y` is a
        // lexical slot of the outer arrow's scope (`binder/scope.cpp:94-146`).
        let (params, expression) = arrow_expression_of(
            "function f(): number { const g = (y: number) => (() => y); return 0; }",
        );
        let model = model_expression(&params, &expression, false);
        assert_eq!(names(&model), vec!["y"]);
        assert!(model.need_env());
    }

    #[test]
    fn a_captured_this_is_the_last_slot_even_when_it_is_spelled_first() {
        // `ResolveReference` only sets `USE_THIS`; the slot comes from `AddMandatoryParams`,
        // which runs after the whole-program `ResolveReferences` pass
        // (`binder/binder.cpp:203-210`, `:1021-1071`). So `id` takes slot 0 and `this` slot 1
        // although the source writes `this` first.
        let model = model_of("function f(id: string): void { g(() => { this.x; h(id); }); }");
        assert_eq!(names(&model), vec!["id", "this"]);
    }

    #[test]
    fn a_captured_new_target_and_arguments_are_delayed_slots_too() {
        // `AddMandatoryParams` resolves `USE_NEW_TARGET` then `USE_ARGS` on every arrow scope
        // (`binder/binder.cpp:1060-1069`); `LookupReference` walks up to the nearest non-arrow
        // function scope, so the slots land on the modelled function, not on the arrow.
        let model =
            model_of("function f(): void { g(() => new.target); h(() => arguments.length); }");
        assert_eq!(names(&model), vec!["4newTarget", "arguments"]);
        assert!(model.need_env());
        assert!(
            model.slots[1].check_hole,
            "`arguments` is a ConstDecl, so its load is followed by the hole check"
        );
    }

    #[test]
    fn each_arrow_takes_its_delayed_captures_in_creation_order() {
        // `functionScopes_` is creation (pre-)order (`binder/binder.cpp:380-386`, `:820-845`),
        // so the first arrow's slot precedes the second arrow's even though a fixed
        // `new.target` -> `this` -> `arguments` order would have put it last.
        let model = model_of("function f(): void { a(() => this.x); b(() => new.target); }");
        assert_eq!(names(&model), vec!["this", "4newTarget"]);
    }

    #[test]
    fn one_arrow_keeps_the_fixed_delayed_order_not_the_spelling_order() {
        // One arrow spelling `arguments` before `this`: `AddMandatoryParams` still resolves
        // this before arguments (`binder/binder.cpp:1063-1069`).
        let model = model_of("function f(): void { a(() => arguments.length + this.x); }");
        assert_eq!(names(&model), vec!["this", "arguments"]);
    }

    #[test]
    fn a_delayed_capture_inside_a_nested_function_stays_there() {
        // A non-arrow function binds its own mandatory parameters and its own `arguments`
        // (`binder/binder.cpp:1036-1040`), so the modelled scope captures nothing.
        let model = model_of(
            "function f(): void { const g = function (): number { return arguments.length; }; }",
        );
        assert_eq!(names(&model), Vec::<&str>::new());
    }

    #[test]
    fn a_direct_new_target_or_arguments_use_takes_no_slot() {
        // At level 0 the binding is the function's own mandatory parameter or its own
        // `arguments` binding: `LookupReference` returns early on `res.level == 0`
        // (`binder/binder.cpp:266-273`).
        let model = model_of("function f(): void { h(new.target, arguments.length); }");
        assert_eq!(names(&model), Vec::<&str>::new());
        assert!(!model.need_env());
    }

    #[test]
    fn a_nested_functions_own_parameter_is_not_captured() {
        // The arrow's `FunctionParamScope` binds `x`, so the reference resolves at level 0
        // inside the arrow (`binder/scope.cpp:94-146`) and never reaches the modelled scope.
        let model = model_of("function f(x: number): void { g((x: number) => x); }");
        assert_eq!(names(&model), Vec::<&str>::new());
        assert!(!model.need_env());
    }

    #[test]
    fn an_arrow_takes_no_slot_for_this() {
        // An arrow binds no `this` (`binder/binder.cpp:426-443`): `this` belongs to the
        // enclosing function, so an arrow's own env never holds it.
        let (params, expression) = arrow_expression_of(
            "function f(): number { const g = (y: number) => (() => this.x + y); return 0; }",
        );
        let model = model_expression(&params, &expression, false);
        assert_eq!(names(&model), vec!["y"]);
    }

    #[test]
    fn a_local_read_inside_its_own_scope_takes_no_slot() {
        let model = model_of("function f(): number { let a = 1; return a; }");
        assert_eq!(names(&model), Vec::<&str>::new());
        assert!(!model.need_env());
        assert_eq!(model.refused, None);
    }

    #[test]
    fn a_local_read_from_a_nested_block_is_not_a_capture() {
        // `Scope::Find`'s `level` counts function boundaries, not blocks
        // (`binder/scope.cpp:115-132`), so this stays at level 0 and `SetLexical` never runs.
        let model = model_of("function f(): number { let a = 1; { return a; } }");
        assert_eq!(names(&model), Vec::<&str>::new());
        assert_eq!(model.nested_scope_slots, 0);
    }

    #[test]
    fn a_parameter_read_from_a_nested_block_is_not_a_capture() {
        // The measured case that made this module count function boundaries: the producer
        // emits no `newlexenv` for `if (params.x !== undefined) { this.y = params.x; }`.
        let model = model_of(
            "function f(params: any): number { if (params.x !== undefined) { this.y = params.x; } return 0; }",
        );
        assert_eq!(names(&model), Vec::<&str>::new());
    }

    #[test]
    fn a_local_captured_by_an_arrow_takes_the_first_slot() {
        let model = model_of("function f(): number { let a = 1; const g = () => a; return g(); }");
        assert_eq!(names(&model), vec!["a"]);
        assert!(model.need_env());
    }

    #[test]
    fn slots_are_numbered_in_first_capture_order() {
        // `NextSlot()` runs inside `SetLexical` (`binder/scope.h:548-551`), so the order is
        // the order the binder meets the references -- here `b` before `a`.
        let model = model_of(
            "function f(): number { let a = 1; let b = 2; const g = () => b + a; return g(); }",
        );
        assert_eq!(names(&model), vec!["b", "a"]);
    }

    #[test]
    fn a_captured_this_is_an_ordinary_lexical_variable() {
        // `this` is a parameter binding of every non-arrow function, so an arrow reading it
        // captures the frame's `this` register.
        let model = model_of("function f(): number { const g = () => this.x; return g(); }");
        assert_eq!(names(&model), vec!["this"]);
    }

    #[test]
    fn a_nested_function_capturing_a_local_takes_the_slot() {
        let model = model_of(
            "function f(): number { let a = 1; return function (): number { return a; }(); }",
        );
        assert_eq!(names(&model), vec!["a"]);
    }

    #[test]
    fn a_parameter_captured_by_a_closure_takes_a_slot() {
        let model = model_of("function f(x: number): number { return (() => x)(); }");
        assert_eq!(names(&model), vec!["x"]);
    }

    #[test]
    fn a_block_declared_local_captured_by_a_closure_lands_on_the_function_scope() {
        // A plain block is a `LocalScope`, which is not a `VariableScope`, so
        // `EnclosingVariableScope()` skips it and the slot is the function's
        // (`binder/variable.cpp:48-53`, `binder/scope.cpp:24-37`).
        let model =
            model_of("function f(): number { { let a = 1; const g = () => a; g(); } return 0; }");
        assert_eq!(names(&model), vec!["a"]);
        assert_eq!(model.nested_scope_slots, 0);
    }

    #[test]
    fn a_loop_head_captured_by_a_closure_belongs_to_the_loop_scope() {
        // `for (let i …)` binds in a `LoopScope`, which *is* a `VariableScope`
        // (`binder/scope.h:970-990`), so its env is the loop's own and not this function's.
        let model = model_of(
            "function f(): number { for (let i = 0; i < 2; i++) { const g = () => i; g(); } return 0; }",
        );
        assert_eq!(names(&model), Vec::<&str>::new());
        assert_eq!(model.nested_scope_slots, 1);
    }

    #[test]
    fn a_shadowed_name_resolves_to_the_inner_block() {
        let model = model_of(
            "function f(): number { let a = 1; { let a = 2; const g = () => a; g(); } return a; }",
        );
        assert_eq!(names(&model), vec!["a"]);
    }

    #[test]
    fn the_slot_count_is_what_the_instruction_carries() {
        let model = model_of(
            "function f(): number { let a = 1; let b = 2; const g = () => a + b; return g(); }",
        );
        assert_eq!(model.slot_count(), 2);
    }

    #[test]
    fn a_module_entry_has_no_this_binding() {
        // `func_main_0` is not a `ScriptFunction`, so there is no `this` to capture.
        let (_, body) = function_of("function f(): void {}");
        let model = model(&[], &body.statements, false);
        assert_eq!(names(&model), Vec::<&str>::new());
    }

    /// The sendable fact is the `DirectiveFlags` bit, not the directive text.
    ///
    /// This pins the P12-B migration: a module-scope class whose `directives.sendable` is set is
    /// sendable with no `"use sendable"` anywhere in its constructor body, and the same class with
    /// the text spelled but the flag cleared is **not** sendable. Before the migration both
    /// answers were the opposite, because the predicate read `Block::directives` itself.
    #[test]
    fn the_sendable_fact_is_the_flag_and_not_the_directive_text() {
        // `class Point { constructor() {} }` carries no directive; the flag alone must decide.
        // The arrow one boundary down is what `SetLexical`s the binding, so it takes a slot:
        // the **sendable** one when the flag is set, the ordinary lexical one when it is not.
        let mut statements =
            module_of("class Point { constructor() {} }\nconst read = () => new Point();");
        for statement in &mut statements {
            if let aim::Statement::Declaration(aim::Declaration::Class(class)) = statement {
                assert!(
                    !class.directives.sendable,
                    "no decorator, so the flag starts clear"
                );
                class.directives.sendable = true;
            }
        }
        let model = model_module(&statements);
        assert!(
            names(&model).is_empty(),
            "a flag-marked class takes no lexical slot: {:?}",
            names(&model)
        );
        assert_eq!(
            model
                .sendable
                .iter()
                .map(|slot| slot.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Point"],
            "a set flag alone marks the module-scope class sendable"
        );

        // The text population still fills the flag from the prologue; clearing it must make the
        // class non-sendable even though the body still spells "use sendable".
        let mut statements = module_of(
            "class Plain { constructor() { 'use sendable'; } }\nconst read = () => new Plain();",
        );
        for statement in &mut statements {
            if let aim::Statement::Declaration(aim::Declaration::Class(class)) = statement {
                assert!(
                    class.directives.sendable,
                    "the text population lifts the constructor prologue into the flag"
                );
                class.directives.sendable = false;
            }
        }
        let model = model_module(&statements);
        assert!(
            model.sendable.is_empty(),
            "the directive text alone no longer marks the class sendable: {:?}",
            model
                .sendable
                .iter()
                .map(|slot| slot.name.as_str())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            names(&model),
            vec!["Plain"],
            "with the flag cleared the class is an ordinary lexical variable again"
        );
    }
    #[test]
    fn a_dotted_type_name_makes_its_leftmost_binding_lexical() {
        // `ConstMix.A` is a `TSQualifiedName`: the parser marks only its leftmost identifier as
        // a reference (`parser/parserImpl.cpp:1207-1218`, `:1138-1165`), so it has no
        // `TSTypeReference` parent and `LookupIdentReference` calls `SetLexical`
        // (`binder/binder.cpp:317-345`). This is the extra slot the reference keeps in
        // `const-enum-inline`'s module env beyond the value-referenced enums.
        let statements = module_of(
            "const enum ConstMix { A = 0 }\n\
             function takesMember(a: ConstMix.A): number { return a; }\n",
        );
        let model = model_module(&statements);
        assert_eq!(names(&model), vec!["ConstMix"]);
        assert!(!model.slots[0].check_hole, "an enum binds like `var`");
    }

    #[test]
    fn a_plain_type_name_takes_no_lexical_slot() {
        // A plain `Plain` type name's identifier has a `TSTypeReference` parent, which
        // `LookupIdentReference` skips (`binder/binder.cpp:320-327`): a type position alone
        // never makes a binding lexical, which is why `ConstKind` and friends stay out of the
        // `const-enum-inline` module env.
        let statements = module_of(
            "enum Plain { A = 0 }\n\
             function takesPlain(a: Plain): number { return a; }\n",
        );
        let model = model_module(&statements);
        assert!(
            names(&model).is_empty(),
            "no value reference, so no slot: {:?}",
            names(&model)
        );
    }

    #[test]
    fn a_declaration_anchors_at_its_scope_entry_not_its_own_position() {
        // `Scope::Find` resolves through the scope chain, so inside one block a closure
        // declared before a `const` still reaches that `const`. The site the emission side
        // compares against a reference position is therefore the block's entry: two sibling
        // blocks that each declare `deep` give each closure its own block's slot, which is
        // what `list-item-comment`'s four `<div>` blocks need.
        let source = "function render() {\n\
                        { const deep = 1; const first = () => deep; }\n\
                        { const deep = 2; const second = () => deep; }\n\
                      }";
        let model = model_of(source);
        assert_eq!(names(&model), vec!["deep", "deep"]);
        let second_block = source.rfind("{ const deep = 2").expect("two blocks") as u32;
        assert_eq!(
            model.slot_sites[1].start, second_block,
            "the second slot is anchored at its block's opening brace"
        );
        assert!(
            model.slot_sites[0].start < model.slot_sites[1].start,
            "the sibling blocks keep their source order"
        );
        assert_ne!(
            model.slot_sites[1].start,
            source.find("const deep = 2").expect("second declaration") as u32,
            "the anchor is the scope entry, not the declaration node"
        );
    }
}
