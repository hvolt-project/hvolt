//! The string-id names a module's source names, per body, and its binding tables.
//!
//! The creation order is **not** decided here. The producer creates a body's string items
//! while it walks `func.ins` (`AsmEmitter::AddBytecodeIndexDependencies`,
//! `assembler/assembly-emitter.cpp:540-592`), i.e. in instruction order, and the merged path
//! clears `program.strings` (`:1411`), so no second pass may add a body's names. This walk is
//! kept for two things that are **not** ordering inputs:
//!
//! * the module's binding tables ([`module_binding_names`], [`global_names`]), which the
//!   body generator needs to decide register vs module variable vs global; and
//! * [`string_groups`], the per-body provenance the lowering compares against each generated
//!   instruction stream to count the body-generation gap
//!   ([`super::lower::LowerReport::string_gap_bodies`]: a `STRING_ID` this batch did not
//!   generate).
//!
//! The walk order is the AIM walker's visit order, which is *not* the producer's instruction
//! order in general; using it as a creation order is the "AIM fallback" `A-BUCKET-SOURCE.md`
//! §3.3/§5.2 removed.
//!
//! # What names count
//!
//! Only names that reach `pandasm::Program::strings` through a **string-id operand**
//! (`es2panda/compiler/core/pandagen.cpp`, the `strings_.insert` sites). The rules below are
//! read off that file:
//!
//! | source construct | producer | inserts |
//! |---|---|---|
//! | `<string literal>` evaluated as a value | `LoadAccumulatorString` (`:720`) | the text |
//! | every quasi of an untagged template | `LoadAccumulatorString` (`templateLiteral.cpp:48`) | the text |
//! | `a.b` / `a.b = v` / `a.b()` | `LoadObjByName` (`:590`), `StoreObjByName` (`:596`), `StOwnByName` (`:657`) | the property name |
//! | `super.b` | `LdSuperByName` (`:1882`) | the property name |
//! | a getter/setter key | `LoadPropertyKey` (`:2180`) → `LoadAccumulatorString` | the key |
//! | a free name (global, import, module `let`/`const`/`class`) | `TryLoadGlobalByName` (`:555`), `LoadGlobalVar` (`:698`), `ThrowUndefinedIfHole` (`:2027`) | the name |
//! | `<bigint literal>` evaluated as a value | `LoadAccumulatorBigInt` (`:741`) | the text |
//!
//! # What must not count
//!
//! * A literal stored **inside** an array or object literal: those become literal-array
//!   entries, not `lda.str` operands (the producer builds them with `MakeLiteralItems`).
//! * A name bound in a *function* scope: `LoadVar` (`:349`) reaches it as a local register
//!   and inserts nothing.
//! * A module-level `var` or `function` binding: `IsLetOrConstOrClassDecl()` is false, so
//!   `ThrowUndefinedIfHole` does not run (`:364-368`).
//! * `undefined` / `NaN` / `Infinity` / `globalThis`: constants, not global names
//!   (`Identifier::Compile`, `ir/expressions/identifier.cpp:47-80`).
//! * A method name: `DefineFunction` inserts it (`:1444`) but the operand is a *method* id,
//!   and the item is the `MethodItem`'s name field, not a `STRING_ID` operand.

use std::collections::BTreeSet;

use crate::aim::node as aim;

/// The same walk, grouped **per function body** in AST pre-order: entry 0 is the module
/// scope (`func_main_0`'s body), then one entry per function/method/closure body in the
/// order [`super::record`]'s `flattened_sources` visits them.
///
/// **Provenance, not an ordering rule.** The producer creates a generated body's string items
/// while it walks `func.ins` (`assembler/assembly-emitter.cpp:540-592`), and
/// [`super::item_container`] takes that order from the body's `IdPatch` list. A group's
/// sequence is the AIM walker's visit order, which is *not* the instruction order in general;
/// it is kept so the body-generation gap stays countable
/// ([`super::lower::LowerReport::string_gap_bodies`]) -- the names a body's source has that
/// its generated stream does not carry. It must never be consumed as a creation order.
pub(crate) fn string_groups(file: &aim::AimFile) -> Vec<Vec<String>> {
    let mut collector = Collector::default();
    collector.collect_file(file);
    collector.groups
}

/// The names one body loads through `TryLoadGlobalByName`, grouped exactly like
/// [`string_groups`].
///
/// `Identifier::Compile` (`ir/expressions/identifier.cpp:38-65`) asks the binder first and
/// only reaches `pg->TryLoadGlobalByName` (`compiler/core/pandagen.cpp:2304-2312`) when the
/// name has **no binding anywhere in the module** -- not a local, not a module `var` or
/// `function`, and not a module variable (an import, or a module-level `let`/`const`/`class`,
/// which load through `ldexternalmodulevar` / `ldlexvar` instead). That is the one case whose
/// load is `tryldglobalbyname <ic>, "<name>"`.
///
/// `undefined`, `NaN`, `Infinity` and `globalThis` never appear here: they compile to
/// `ldundefined` / `ldnan` / `ldinfinity` / `ldglobal` (`:47-63`), which name no item.
pub(crate) fn global_groups(file: &aim::AimFile) -> Vec<Vec<String>> {
    let mut collector = Collector::default();
    collector.collect_file(file);
    collector.globals
}

/// Every name the module loads as a global, in first-reference order over the whole file.
///
/// The set is a **module** property: the binder resolves the whole program AST before any body
/// compiles (`binder/binder.cpp:189`, `:199`), so `Identifier::Compile` reaches
/// `pg->TryLoadGlobalByName` (`ir/expressions/identifier.cpp:38-65`) exactly when the name has
/// no binding anywhere in the module -- not merely nowhere in the body being compiled. A name
/// is in some body's [`global_groups`] group whenever any body references it, so the union of
/// the groups is that set.
pub(crate) fn global_names(file: &aim::AimFile) -> Vec<String> {
    let mut collector = Collector::default();
    collector.collect_file(file);
    let mut names: Vec<String> = Vec::new();
    for group in collector.globals {
        for name in group {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The names `undefined`, `NaN`, `Infinity` and `globalThis` compile to constants.
fn is_language_constant(name: &str) -> bool {
    matches!(name, "undefined" | "NaN" | "Infinity" | "globalThis")
}

/// Every name the module binds where the binder would find it: module-level
/// `let`/`const`/`var`/`class`/`function`/`enum`/`namespace` declarations and every import
/// binding. A reference to one of them is a module variable or a capture.
pub(crate) fn module_binding_names(file: &aim::AimFile) -> BTreeSet<String> {
    let mut collector = Collector::default();
    collector.collect_file(file);
    collector.module_bindings
}

#[derive(Default)]
struct Collector {
    /// Module-level names whose load emits no string: `var` and `function` bindings.
    quiet: BTreeSet<String>,
    /// Function-local bindings, innermost last. A name found here loads as a register.
    scopes: Vec<BTreeSet<String>>,
    /// Per-body names in AIM visit order (AST pre-order). Entry 0 is the module scope.
    /// Provenance only: the body-generation gap counter reads it, and it is never an order.
    groups: Vec<Vec<String>>,
    /// Every name the module binds anywhere the binder would find it: module-level
    /// `let`/`const`/`var`/`class`/`function`/`enum`/`namespace` and every import binding.
    /// A referenced name in this set is a module variable or a capture, never a global.
    module_bindings: BTreeSet<String>,
    /// The module-level names this module *declares* (imports excluded). A reference inside
    /// `func_main_0` itself loads one of these from a register, so it is a local of that body
    /// and inserts no name; only a capture from a nested body reaches the module env and
    /// inserts it (`ThrowUndefinedIfHole`, `compiler/core/pandagen.cpp:2027`).
    module_locals: BTreeSet<String>,
    /// Per-body global names, in first-reference order, aligned with [`Collector::groups`].
    globals: Vec<Vec<String>>,
    /// Indices into `groups`: the innermost body being walked is on top.
    stack: Vec<usize>,
}

impl Collector {
    fn collect_file(&mut self, file: &aim::AimFile) {
        // Group 0 is the module scope, i.e. `func_main_0`'s body.
        self.groups.push(Vec::new());
        self.globals.push(Vec::new());
        self.stack.push(0);
        for statement in &file.statements {
            self.module_bindings(statement);
        }
        // Module-level statements are `func_main_0`'s body: their expressions are compiled,
        // so they contribute names, but module-scope declarations are module variables rather
        // than registers.
        for statement in &file.statements {
            self.statement(statement);
        }
        for component in &file.components {
            self.open_body();
            self.component(component);
            self.close_body();
        }
    }

    // -- module-level binding kinds ----------------------------------------

    fn module_bindings(&mut self, statement: &aim::Statement) {
        match statement {
            aim::Statement::Declaration(declaration) => {
                self.module_bindings_declaration(declaration)
            }
            aim::Statement::ModuleDeclaration(module) => {
                if let aim::ModuleDeclaration::Import(import) = module {
                    // A **type-only** import binds nothing at run time: the TS transform erases
                    // the declaration, so `Scope::Find` reaches no variable for the name and
                    // `LoadVar` ends in `TryLoadGlobalByName`
                    // (`compiler/core/pandagen.cpp:360-392`, `:2304-2312`). `module_record`
                    // already skips these (`record.rs::module_record`), so the name is not a
                    // module variable either -- counting it here would make the name look
                    // bound and turn a global load into a refusal.
                    // An import binding is a `ModuleVariable`: `LoadExternalModuleVariable`
                    // (`compiler/core/pandagen.cpp:3648-3682`), never a global.
                    // The statement's `runtime_referenced` carries the same fact one level up
                    // (P6, `aim::pass::imports`): a plain clause whose every binding the final
                    // code stopped reading is a type alias too, and so is each binding of one.
                    if !(import.is_type_only || !import.runtime_referenced) {
                        for specifier in &import.specifiers {
                            if !specifier.value_used() {
                                continue;
                            }
                            let local = match specifier {
                                aim::ImportSpecifier::Named { local, .. } => local,
                                aim::ImportSpecifier::Default { local, .. } => local,
                                aim::ImportSpecifier::Namespace { local, .. } => local,
                            };
                            self.module_bindings.insert(local.clone());
                        }
                    }
                }
                if let aim::ModuleDeclaration::ExportNamed(export) = module {
                    if let Some(declaration) = &export.declaration {
                        self.module_bindings_declaration(declaration);
                    }
                }
                if let aim::ModuleDeclaration::ExportDefault(export) = module {
                    match &export.declaration {
                        aim::ExportDefaultDeclarationKind::Function(function) => {
                            if !function.name.is_empty() {
                                self.quiet.insert(function.name.clone());
                                self.module_bindings.insert(function.name.clone());
                                self.module_locals.insert(function.name.clone());
                            }
                        }
                        // A default-exported class is a module variable of class kind, so a
                        // reference to it does insert its name; nothing quiet to record.
                        aim::ExportDefaultDeclarationKind::Class(class) => {
                            self.module_bindings.insert(class.name.clone());
                            self.module_locals.insert(class.name.clone());
                        }
                        aim::ExportDefaultDeclarationKind::Expression(_) => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn module_bindings_declaration(&mut self, declaration: &aim::Declaration) {
        match declaration {
            aim::Declaration::Variable(declaration) => {
                for declarator in &declaration.declarations {
                    let mut names = Vec::new();
                    binding_names(&declarator.binding, &mut names);
                    if matches!(declaration.kind, aim::VariableKind::Var) {
                        self.quiet.extend(names.iter().cloned());
                    }
                    self.module_bindings.extend(names.iter().cloned());
                    self.module_locals.extend(names);
                }
            }
            aim::Declaration::Function(function) if !function.name.is_empty() => {
                self.quiet.insert(function.name.clone());
                self.module_bindings.insert(function.name.clone());
                self.module_locals.insert(function.name.clone());
            }
            // A class / enum / namespace binding is loaded through `ThrowUndefinedIfHole`
            // or `TryLoadGlobalByName`, both of which insert its name; nothing to record here.
            aim::Declaration::Class(class) => {
                self.module_bindings.insert(class.name.clone());
                self.module_locals.insert(class.name.clone());
            }
            // An enum or namespace binding is `EnumDecl` / `NamespaceDecl`, and `LoadVar`
            // only reaches `ThrowUndefinedIfHole` for `IsLetOrConstOrClassDecl()`
            // (`compiler/core/pandagen.cpp:378`, `:419`, `compiler/base/lexenv.cpp:66`), so a
            // reference to one never inserts its name -- not even from a nested body.
            aim::Declaration::Enum(declaration) => {
                self.quiet.insert(declaration.name.clone());
                self.module_bindings.insert(declaration.name.clone());
                self.module_locals.insert(declaration.name.clone());
            }
            aim::Declaration::Namespace(declaration) => {
                self.quiet.insert(declaration.name.clone());
                self.module_bindings.insert(declaration.name.clone());
                self.module_locals.insert(declaration.name.clone());
            }
            _ => {}
        }
    }

    // -- scope helpers ----------------------------------------------------

    fn is_local(&self, name: &str) -> bool {
        self.scopes.iter().any(|scope| scope.contains(name))
    }

    /// Record an identifier reference: a register load emits nothing, a module variable of
    /// `let`/`const`/`class` kind and an unresolved global both emit the name.
    fn reference(&mut self, name: &str) {
        if self.is_local(name) || self.quiet.contains(name) || is_language_constant(name) {
            return;
        }
        // Inside `func_main_0` itself a module-level declaration is a **local register**
        // (`const items = [...]` compiles to `createarraywithbuffer` / `sta vN`, and
        // `items[index]` loads `lda vN`), so the name is not a string-id operand there. A
        // nested body captures the same binding through the module env instead, where
        // `LoadLexicalVar` + `ThrowUndefinedIfHole` (`compiler/core/pandagen.cpp:2027`)
        // insert the name.
        if self.stack.last() == Some(&0) && self.module_locals.contains(name) {
            return;
        }
        self.record_name(name.to_string());
        if !self.module_bindings.contains(name) {
            self.record_global(name.to_string());
        }
    }

    /// Record one name in the current body's global group, keeping its first position.
    fn record_global(&mut self, text: String) {
        let index = *self
            .stack
            .last()
            .expect("collect_file opens the module group first");
        let group = &mut self.globals[index];
        if !group.contains(&text) {
            group.push(text);
        }
    }

    /// Record one name in the current body group, keeping its first position.
    fn record_name(&mut self, text: String) {
        let index = *self
            .stack
            .last()
            .expect("collect_file opens the module group first");
        let group = &mut self.groups[index];
        if !group.contains(&text) {
            group.push(text.clone());
        }
    }

    /// Start a new body group; `close_body` restores the enclosing one.
    fn open_body(&mut self) {
        self.groups.push(Vec::new());
        self.globals.push(Vec::new());
        let index = self.groups.len() - 1;
        self.stack.push(index);
    }

    fn close_body(&mut self) {
        self.stack.pop();
    }

    fn push_scope(&mut self, names: impl IntoIterator<Item = String>) {
        self.scopes.push(names.into_iter().collect());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    /// A decorator is **evaluated as a value** by the parser's decorator transform.
    ///
    /// `Transformer::VisitClassDeclaration` (`parser/transformer/transformer.cpp:1098-1253`)
    /// rewrites every decorator of the class, of each member and of each constructor parameter
    /// into `let __decorator_n = <decorator expression>;` (`CreateVariableDeclarationForDecorators`,
    /// `:1347-1405`), so the decorator's own expression is compiled in the record's module body
    /// and an unresolved name reaches `TryLoadGlobalByName`. That is why `tryldglobalbyname
    /// "Local"` exists for `@Local first: number;`: `Local` is the operand of the call the
    /// transform builds, not a decorator-metadata string.
    fn decorators(&mut self, decorators: &[aim::Decorator]) {
        for decorator in decorators {
            self.reference(&decorator.name);
            for argument in &decorator.arguments {
                self.expression(argument, false);
            }
        }
    }

    // -- declarations -----------------------------------------------------

    fn declaration(&mut self, declaration: &aim::Declaration) {
        match declaration {
            aim::Declaration::Variable(declaration) => self.variable_declaration(declaration),
            aim::Declaration::Function(function) => {
                self.decorators(&function.decorators);
                for parameter in &function.params {
                    if let Some(default) = &parameter.default {
                        // Defaults are evaluated in the callee's scope, before the body.
                        self.push_scope(Vec::new());
                        self.expression(default, false);
                        self.pop_scope();
                    }
                }
                if let Some(body) = &function.body {
                    let mut scope = Vec::new();
                    for parameter in &function.params {
                        let mut names = Vec::new();
                        binding_names(&parameter.binding, &mut names);
                        scope.extend(names);
                    }
                    if !function.name.is_empty() {
                        scope.push(function.name.clone());
                    }
                    var_names(&body.statements, &mut scope);
                    self.push_scope(scope);
                    self.open_body();
                    self.block(body);
                    self.close_body();
                    self.pop_scope();
                }
            }
            aim::Declaration::Class(class) => self.class(class),
            aim::Declaration::Using(declaration) => {
                for declarator in &declaration.declarations {
                    if let Some(init) = &declarator.init {
                        self.expression(init, false);
                    }
                }
            }
            // `TSEnumDeclaration::Compile` is empty (`ir/ts/tsEnumDeclaration.cpp:45`): the
            // member initialisers are compiled into the synthesised enum function the record
            // files as this declaration's own method item, so their names belong to that body
            // and not to the enclosing `func_main_0`.
            aim::Declaration::Enum(enumeration) => {
                self.open_body();
                for member in &enumeration.members {
                    if let Some(init) = &member.init {
                        self.expression(init, false);
                    }
                }
                self.close_body();
            }
            // `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`)
            // wraps the namespace body in a function expression, so the IIFE is a body of its
            // own: its group comes before the groups of the member declarations it contains,
            // the same order `record::flattened_sources` files its methods in. Each exported
            // member's store (`Ns.member = value`, `:1815-1847`) is a `stobjbyname` whose name
            // operand is a string of this body.
            aim::Declaration::Namespace(namespace) => {
                self.open_body();
                self.push_scope(vec![namespace.name.clone()]);
                for statement in &namespace.body {
                    match statement {
                        aim::Statement::ModuleDeclaration(aim::ModuleDeclaration::ExportNamed(
                            export,
                        )) => {
                            let Some(declaration) = export.declaration.as_deref() else {
                                continue;
                            };
                            match declaration {
                                aim::Declaration::Function(function) => {
                                    self.record_name(function.name.clone());
                                    self.declaration(declaration);
                                }
                                aim::Declaration::Class(class) => {
                                    self.record_name(class.name.clone());
                                    self.declaration(declaration);
                                }
                                aim::Declaration::Variable(variable) => {
                                    for declarator in &variable.declarations {
                                        if let aim::BindingPattern::Identifier(name) =
                                            &declarator.binding
                                        {
                                            self.record_name(name.clone());
                                        }
                                        if let Some(init) = &declarator.init {
                                            self.expression(init, false);
                                        }
                                    }
                                }
                                other => self.declaration(other),
                            }
                        }
                        other => self.statement(other),
                    }
                }
                self.pop_scope();
                self.close_body();
            }
        }
    }

    fn variable_declaration(&mut self, declaration: &aim::VariableDeclaration) {
        for declarator in &declaration.declarations {
            if let Some(init) = &declarator.init {
                self.expression(init, false);
            }
            let mut names = Vec::new();
            binding_names(&declarator.binding, &mut names);
            if let Some(scope) = self.scopes.last_mut() {
                scope.extend(names);
            }
        }
    }

    fn class(&mut self, class: &aim::ClassDeclaration) {
        if let Some(extends) = &class.extends {
            self.expression(extends, false);
        }
        self.decorators(&class.decorators);
        // A class member's name is **class-buffer content**, not a string-id operand.
        //
        // `ClassDefinition::CreateClassPublicBuffer` (`ir/base/classDefinition.cpp:129-220`)
        // writes every method it keeps into the buffer as three literal-array values: the
        // method name as a `StringLiteral` (`:180`), the method item as a `TaggedLiteral`
        // (`:194`) and a `METHODAFFILIATE` (`:197`). The `StringItem` behind that
        // `StringLiteral` exists as an item, but no instruction names it:
        // `AsmEmitter::AddBytecodeIndexDependencies` (`assembler/assembly-emitter.cpp:540-592`)
        // adds a dependency only for an operand carrying `STRING_ID` / `METHOD_ID` /
        // `LITERALARRAY_ID`, and the class buffer is reached through a `LITERALARRAY_ID`
        // operand that names the **array**, not its content. So the name never reaches
        // `program.strings` and never reaches the shared `METHOD_STRING_LITERAL` table.
        //
        // The buffer is *not* the whole member list. `CreateClassPublicBuffer` skips a
        // private method (`:147`), breaks at the first computed key (`:151`), breaks at the
        // first accessor of a non-sendable class (`:155`), and marks abstract (`:159`) and
        // overload (`:164`) methods as compiled without writing them. Every member it did not
        // keep is defined afterwards by `ClassDefinition::CompileMissingProperties`
        // (`:271-322`) or, for an accessor, `CompileGetterOrSetter`: those name the member
        // through `ToPropertyKey` / `LoadPropertyKey` -> `LoadAccumulatorString`
        // (`compiler/core/pandagen.cpp:2265`), which is a `STRING_ID` operand. Those names
        // are recorded below, next to their bodies. A sendable class keeps its accessors in
        // the buffer (`:155`) instead; this walk has no sendable flag and records an accessor
        // key either way.
        //
        // A field is never in the public buffer -- the loop at `:140-146` only visits
        // `IsMethodDefinition()` -- so a field name is a string operand exactly when an
        // initialiser installs it (`DefineFieldByName`, `compiler/core/pandagen.cpp:610-625`)
        // and nothing otherwise (`ClassProperty::Compile` is empty, `ir/base/classProperty.cpp:59`).
        // Which body installs it is decided by the transformer and by `BuildClassEnvironment`:
        // the static-initializer and constructor walks below record the names, not this
        // enclosing `func_main_0` body.
        // The buffer loop `breaks` at the first computed member (`:151`) or, for a
        // non-sendable class, the first accessor (`:155`), so every member after that break is
        // left to `CompileMissingProperties` and names its key there. A `#`-private member is
        // skipped (`:147`) and defined through the private buffer, and an abstract member is
        // marked compiled without being written (`:159`): neither names its key in this body.
        let mut buffer_open = true;
        for element in &class.members {
            match element {
                aim::ClassElement::Method(method) => {
                    if matches!(method.kind, aim::MethodKind::Constructor) {
                        continue;
                    }
                    if !buffer_open {
                        if !method.computed && !method.is_abstract && !method.key.starts_with('#') {
                            self.record_name(method.key.clone());
                        }
                        continue;
                    }
                    if method.key.starts_with('#') {
                        continue;
                    }
                    if method.computed {
                        buffer_open = false;
                        continue;
                    }
                    if matches!(method.kind, aim::MethodKind::Get | aim::MethodKind::Set) {
                        buffer_open = false;
                        self.record_name(method.key.clone());
                        continue;
                    }
                    if method.is_abstract {
                        continue;
                    }
                }
                aim::ClassElement::Property(_) | aim::ClassElement::StaticBlock(_) => {}
                aim::ClassElement::Accessor(accessor) => {
                    buffer_open = false;
                    if !accessor.computed {
                        self.record_name(accessor.key.clone());
                    }
                }
            }
        }

        // `Compiler::CompileClassInitializer` (`compiler/core/function.cpp:167-213`) is the
        // body of the class's static initializer, a method item of its own. Its operands are
        // this body's, not `func_main_0`'s:
        //
        // * a static `ClassProperty` installs itself through `CompileField` (`:120-165`):
        //   `ToPropertyKey` -> `LoadAccumulatorString` inserts the key, and a property with no
        //   value installs `undefined` and still names the key;
        // * a `ClassStaticBlock` compiles its statements where they stand (`:196-212`).
        //
        // `mangle::static_initializer` is the same walk `record` files the method item from
        // (`record::push_static_initializer`), so its items are the body's items in body order.
        // A class it rejects has no such method item and therefore no group here either.
        if let Some(static_init) = super::mangle::static_initializer(class) {
            self.open_body();
            for item in &static_init.items {
                match item {
                    super::mangle::StaticItem::Field { key, value } => {
                        self.record_name((*key).to_string());
                        if let Some(value) = value {
                            self.expression(value, false);
                        }
                    }
                    super::mangle::StaticItem::Block { statements } => {
                        let mut scope = Vec::new();
                        var_names(statements, &mut scope);
                        self.push_scope(scope);
                        for statement in statements.iter() {
                            self.statement(statement);
                        }
                        self.pop_scope();
                    }
                }
            }
            self.close_body();
        }

        // The constructor body. `Transformer::VisitInstanceProperty`
        // (`parser/transformer/transformer.cpp:671-743`) moves every non-static, non-`#`
        // `ClassProperty` *with a value* into the constructor as `this.<key> = <value>` (the
        // element-access form for a computed key) at the top of the body, so the field key and
        // everything the initializer names are this body's operands. `BuildClassEnvironment`
        // skips a non-static public field when `useDefineSemantic` is off
        // (`ir/base/classDefinition.cpp:484-491`), and the transformer has already copied the
        // value, so the copy is the only install site.
        //
        // A class with no declared constructor gets the parser's implicit one
        // (`ParserImpl::CreateImplicitMethod`, `parser/parserImpl.cpp:3182-3250`), which
        // `record::implicit_constructor_is_modelled` says the record files a body for.
        let constructor = class.members.iter().find_map(|member| match member {
            aim::ClassElement::Method(method)
                if matches!(method.kind, aim::MethodKind::Constructor) =>
            {
                Some(method)
            }
            _ => None,
        });
        match (
            constructor,
            constructor.and_then(|method| method.body.as_ref()),
        ) {
            (Some(method), Some(body)) => {
                let mut scope = Vec::new();
                for parameter in &method.params {
                    let mut names = Vec::new();
                    binding_names(&parameter.binding, &mut names);
                    scope.extend(names);
                }
                var_names(&body.statements, &mut scope);
                self.push_scope(scope);
                self.open_body();
                self.instance_field_initialisers(class);
                // A parameter default is evaluated by `CompileFunctionParameterDeclaration`
                // (`compiler/core/function.cpp:246-248`) **inside** the function body, after
                // `FunctionEnter`, so its names belong to this body too.
                for parameter in &method.params {
                    if let Some(default) = &parameter.default {
                        self.expression(default, false);
                    }
                }
                self.block(body);
                self.close_body();
                self.pop_scope();
            }
            // A bodyless constructor (a `declare` class) has no method body for the record to
            // file a group for; its field initialisers still name the enclosing body.
            (Some(_), None) => self.instance_field_initialisers(class),
            (None, _) => {
                if super::record::implicit_constructor_is_modelled(class) {
                    self.open_body();
                    self.push_scope(Vec::new());
                    self.instance_field_initialisers(class);
                    self.pop_scope();
                    self.close_body();
                }
            }
        }

        // The rest of the class body in source order. Only a method has a body of its own
        // left: a field's initializer ran under the constructor above, a static block under
        // the static initializer, and an accessor's key was recorded next to
        // `CompileMissingProperties` in the enclosing body.
        for element in &class.members {
            match element {
                aim::ClassElement::StaticBlock(_) => {}
                aim::ClassElement::Method(method) => {
                    // The constructor is filed first by `record::class_methods`, whatever its
                    // position in the class body; it was already walked above.
                    if matches!(method.kind, aim::MethodKind::Constructor) {
                        continue;
                    }
                    self.decorators(&method.decorators);
                    // Only an implemented method has a body, and only a body has a group:
                    // `record::class_methods` files an abstract or `declare` member with a
                    // `None` body and `has_group` leaves it without a group.
                    let Some(body) = &method.body else {
                        continue;
                    };
                    let mut scope = Vec::new();
                    for parameter in &method.params {
                        let mut names = Vec::new();
                        binding_names(&parameter.binding, &mut names);
                        scope.extend(names);
                    }
                    var_names(&body.statements, &mut scope);
                    self.push_scope(scope);
                    self.open_body();
                    for parameter in &method.params {
                        if let Some(default) = &parameter.default {
                            self.expression(default, false);
                        }
                    }
                    self.block(body);
                    self.close_body();
                    self.pop_scope();
                }
                aim::ClassElement::Property(property) => {
                    // The initializer itself was walked under the constructor.
                    self.decorators(&property.decorators);
                }
                aim::ClassElement::Accessor(accessor) => {
                    // The accessor's key was recorded in the buffer loop above, in the
                    // enclosing body, where `CompileGetterOrSetter` names it.
                    self.decorators(&accessor.decorators);
                }
            }
        }
    }

    /// The stores `Transformer::VisitInstanceProperty` inserts at the top of a constructor
    /// body (`parser/transformer/transformer.cpp:671-743`): `this.<key> = <value>` for every
    /// non-static, non-`#` property that has a value. A computed key stores through the key
    /// register, which names no string; a property with no value is not moved at all.
    fn instance_field_initialisers(&mut self, class: &aim::ClassDeclaration) {
        for member in &class.members {
            let aim::ClassElement::Property(property) = member else {
                continue;
            };
            if property.is_static || property.key.starts_with('#') {
                continue;
            }
            let Some(init) = &property.init else {
                continue;
            };
            if !property.computed {
                self.record_name(property.key.clone());
            }
            self.expression(init, false);
        }
    }

    fn component(&mut self, component: &aim::Component) {
        for member in &component.methods {
            self.class_method(member);
        }
        for lifecycle in &component.lifecycle {
            if let Some(body) = &lifecycle.body {
                let mut scope = Vec::new();
                var_names(&body.statements, &mut scope);
                self.push_scope(scope);
                self.open_body();
                self.block(body);
                self.close_body();
                self.pop_scope();
            }
        }
    }

    fn class_method(&mut self, method: &aim::MethodDefinition) {
        for parameter in &method.params {
            if let Some(default) = &parameter.default {
                self.expression(default, false);
            }
        }
        if matches!(method.kind, aim::MethodKind::Get | aim::MethodKind::Set) {
            self.record_name(method.key.clone());
        }
        if let Some(body) = &method.body {
            let mut scope = Vec::new();
            for parameter in &method.params {
                let mut names = Vec::new();
                binding_names(&parameter.binding, &mut names);
                scope.extend(names);
            }
            var_names(&body.statements, &mut scope);
            self.push_scope(scope);
            self.open_body();
            self.block(body);
            self.close_body();
            self.pop_scope();
        }
    }

    // -- statements -------------------------------------------------------

    fn block(&mut self, block: &aim::Block) {
        let mut scope = Vec::new();
        lexical_names(&block.statements, &mut scope);
        self.push_scope(scope);
        for statement in &block.statements {
            self.statement(statement);
        }
        self.pop_scope();
    }

    fn statement(&mut self, statement: &aim::Statement) {
        use aim::Statement as S;
        match statement {
            S::Block(block) => self.block(block),
            S::Break(_) | S::Continue(_) | S::Debugger(_) | S::Empty(_) => {}
            S::DoWhile(statement) => {
                self.statement(&statement.body);
                self.expression(&statement.test, false);
            }
            S::Expression(statement) => self.expression(&statement.expression, false),
            S::ForIn(statement) => {
                self.for_target(&statement.left);
                self.expression(&statement.right, false);
                self.statement(&statement.body);
            }
            S::ForOf(statement) => {
                self.for_target(&statement.left);
                self.expression(&statement.right, false);
                self.statement(&statement.body);
            }
            S::For(statement) => {
                match &statement.init {
                    Some(aim::ForInit::VariableDeclaration(declaration)) => {
                        self.variable_declaration(declaration)
                    }
                    Some(aim::ForInit::Expression(expression)) => {
                        self.expression(expression, false)
                    }
                    None => {}
                }
                if let Some(test) = &statement.test {
                    self.expression(test, false);
                }
                if let Some(update) = &statement.update {
                    self.expression(update, false);
                }
                self.statement(&statement.body);
            }
            S::If(statement) => {
                self.expression(&statement.test, false);
                self.statement(&statement.consequent);
                if let Some(alternate) = &statement.alternate {
                    self.statement(alternate);
                }
            }
            S::Labeled(statement) => self.statement(&statement.body),
            S::Return(statement) => {
                if let Some(argument) = &statement.argument {
                    self.expression(argument, false);
                }
            }
            S::Switch(statement) => {
                self.expression(&statement.discriminant, false);
                for case in &statement.cases {
                    if let Some(test) = &case.test {
                        self.expression(test, false);
                    }
                    for statement in &case.statements {
                        self.statement(statement);
                    }
                }
            }
            S::Throw(statement) => self.expression(&statement.argument, false),
            S::Try(statement) => {
                self.block(&statement.block);
                if let Some(handler) = &statement.handler {
                    let mut scope = Vec::new();
                    if let Some(binding) = &handler.binding {
                        binding_names(binding, &mut scope);
                    }
                    self.push_scope(scope);
                    self.block(&handler.body);
                    self.pop_scope();
                }
                if let Some(finalizer) = &statement.finalizer {
                    self.block(finalizer);
                }
            }
            S::While(statement) => {
                self.expression(&statement.test, false);
                self.statement(&statement.body);
            }
            S::With(statement) => {
                self.expression(&statement.object, false);
                self.statement(&statement.body);
            }
            S::Declaration(declaration) => self.declaration(declaration),
            S::ModuleDeclaration(module) => self.module_declaration(module),
            #[expect(deprecated)]
            S::PendingDeclaration(_) => {}
        }
    }

    fn module_declaration(&mut self, module: &aim::ModuleDeclaration) {
        match module {
            aim::ModuleDeclaration::ExportNamed(export) => {
                if let Some(declaration) = &export.declaration {
                    self.declaration(declaration);
                }
            }
            aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                aim::ExportDefaultDeclarationKind::Function(function) => {
                    if let Some(body) = &function.body {
                        let mut scope = Vec::new();
                        for parameter in &function.params {
                            let mut names = Vec::new();
                            binding_names(&parameter.binding, &mut names);
                            scope.extend(names);
                        }
                        var_names(&body.statements, &mut scope);
                        self.push_scope(scope);
                        self.open_body();
                        self.block(body);
                        self.close_body();
                        self.pop_scope();
                    }
                }
                aim::ExportDefaultDeclarationKind::Class(class) => self.class(class),
                aim::ExportDefaultDeclarationKind::Expression(expression) => {
                    self.expression(expression, false)
                }
            },
            aim::ModuleDeclaration::TsExportAssignment(export) => {
                self.expression(&export.expression, false)
            }
            _ => {}
        }
    }

    fn for_target(&mut self, target: &aim::ForTarget) {
        match target {
            aim::ForTarget::VariableDeclaration(declaration) => {
                self.variable_declaration(declaration)
            }
            aim::ForTarget::Assignment(expression) => self.expression(expression, false),
            aim::ForTarget::Pattern(pattern) => {
                let mut names = Vec::new();
                binding_names(pattern, &mut names);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.extend(names);
                }
            }
        }
    }

    // -- expressions ------------------------------------------------------

    /// `in_literal` is true inside an array or object literal, where a bare literal becomes a
    /// literal-array entry instead of an `lda.str`/`ldbigint` operand.
    fn expression(&mut self, expression: &aim::Expression, in_literal: bool) {
        use aim::Expression as E;
        match expression {
            E::String(literal) => {
                if !in_literal {
                    self.record_name(literal.value.clone());
                }
            }
            E::BigInt(literal) => {
                if !in_literal {
                    self.record_name(literal.raw.clone());
                }
            }
            E::Template(template) => {
                // `TemplateLiteral::Compile` loads every quasi with
                // `LoadAccumulatorString` (`templateLiteral.cpp:48-56`).
                for quasi in &template.quasis {
                    // The string the instruction names is the **cooked** fragment, not the
                    // raw source spelling (see `body::cook_template`).
                    self.record_name(
                        super::body::cook_template(quasi).unwrap_or_else(|| quasi.clone()),
                    );
                }
                for expression in &template.expressions {
                    self.expression(expression, false);
                }
            }
            E::Identifier(identifier) => self.reference(&identifier.name),
            E::StaticMember(member) => {
                self.expression(&member.object, false);
                // `LoadObjByName` / `StoreObjByName` (`pandagen.cpp:590,596`), and the
                // `callthis*withname` family: the property is a string-id operand.
                self.record_name(member.property.clone());
            }
            E::ComputedMember(member) => {
                self.expression(&member.object, false);
                self.expression(&member.expression, false);
            }
            E::PrivateField(member) => self.expression(&member.object, false),
            E::Array(array) => {
                for element in &array.elements {
                    if let aim::ArrayElement::Expression(expression) = element {
                        self.expression(expression, true);
                    } else if let aim::ArrayElement::Spread(spread) = element {
                        self.expression(&spread.argument, false);
                    }
                }
            }
            E::Object(object) => {
                for property in &object.properties {
                    if let Some(value) = &property.value {
                        self.expression(value, true);
                    }
                }
            }
            E::Arrow(arrow) => {
                for parameter in &arrow.params {
                    if let Some(default) = &parameter.default {
                        self.expression(default, false);
                    }
                }
                let mut scope = Vec::new();
                for parameter in &arrow.params {
                    let mut names = Vec::new();
                    binding_names(&parameter.binding, &mut names);
                    scope.extend(names);
                }
                match &arrow.body {
                    aim::ArrowBody::Block(block) => {
                        var_names(&block.statements, &mut scope);
                        self.push_scope(scope);
                        self.open_body();
                        self.block(block);
                        self.close_body();
                        self.pop_scope();
                    }
                    aim::ArrowBody::Expression(expression) => {
                        // An arrow's expression body **is** its own function body
                        // (`Function::Compile`, `compiler/core/function.cpp:298-316`): the
                        // producer compiles it as a separate method item, so its names go in
                        // that body's group, not the parent's. The record walks it as its own
                        // source too, and a group missed here shifts every later body's.
                        self.push_scope(scope);
                        self.open_body();
                        self.expression(expression, false);
                        self.close_body();
                        self.pop_scope();
                    }
                }
            }
            E::Function(function) => {
                let mut scope = Vec::new();
                for parameter in &function.params {
                    if let Some(default) = &parameter.default {
                        self.expression(default, false);
                    }
                    let mut names = Vec::new();
                    binding_names(&parameter.binding, &mut names);
                    scope.extend(names);
                }
                if let Some(name) = &function.name {
                    if !name.is_empty() {
                        scope.push(name.clone());
                    }
                }
                var_names(&function.body.statements, &mut scope);
                self.push_scope(scope);
                self.open_body();
                self.block(&function.body);
                self.close_body();
                self.pop_scope();
            }
            E::Assignment(assignment) => {
                self.assignment_target(&assignment.left);
                self.expression(&assignment.right, false);
            }
            E::Call(call) => {
                self.expression(&call.callee, false);
                for argument in &call.arguments {
                    match argument {
                        aim::Argument::Expression(expression) => self.expression(expression, false),
                        aim::Argument::Spread(spread) => self.expression(&spread.argument, false),
                    }
                }
            }
            E::New(new) => {
                self.expression(&new.callee, false);
                for argument in &new.arguments {
                    self.expression(argument, false);
                }
            }
            E::Binary(binary) => {
                self.expression(&binary.left, false);
                self.expression(&binary.right, false);
            }
            E::Logical(logical) => {
                self.expression(&logical.left, false);
                self.expression(&logical.right, false);
            }
            E::Conditional(conditional) => {
                self.expression(&conditional.test, false);
                self.expression(&conditional.consequent, false);
                self.expression(&conditional.alternate, false);
            }
            E::Unary(unary) => self.expression(&unary.argument, false),
            E::Update(update) => self.expression(&update.argument, false),
            E::Await(await_expression) => self.expression(&await_expression.argument, false),
            E::Yield(yield_expression) => {
                if let Some(argument) = &yield_expression.argument {
                    self.expression(argument, false);
                }
            }
            E::Sequence(sequence) => {
                for expression in &sequence.expressions {
                    self.expression(expression, false);
                }
            }
            E::Parenthesized(parenthesized) => self.expression(&parenthesized.expression, false),
            E::Chain(chain) => self.expression(&chain.expression, false),
            E::TaggedTemplate(tagged) => {
                self.expression(&tagged.tag, false);
                // A tagged template's quasis land in a literal array, so only the
                // interpolations are evaluated as values.
                for expression in &tagged.quasi.expressions {
                    self.expression(expression, false);
                }
            }
            E::Import(import) => {
                self.expression(&import.source, false);
                if let Some(options) = &import.options {
                    self.expression(options, false);
                }
            }
            E::Class(class) => self.class(&class.class),
            E::TsAs(ts) => self.expression(&ts.expression, false),
            E::TsSatisfies(ts) => self.expression(&ts.expression, false),
            E::TsTypeAssertion(ts) => self.expression(&ts.expression, false),
            E::TsNonNull(ts) => self.expression(&ts.expression, false),
            E::TsInstantiation(ts) => self.expression(&ts.expression, false),
            E::PrivateIn(private_in) => self.expression(&private_in.right, false),
            E::Boolean(_) | E::Null(_) | E::Numeric(_) => {}
            E::RegExp(literal) => {
                // `RegExpLiteral::Compile` loads the pattern and (when present) the flags with
                // `LoadAccumulatorString` (`ir/expressions/literals/regExpLiteral.cpp:36-46`),
                // and that call does the producer's `strings_.insert` for each of them.
                if let Some((pattern, flags)) = super::body::regexp_parts(&literal.raw) {
                    self.record_name(pattern.to_string());
                    if !flags.is_empty() {
                        self.record_name(flags.to_string());
                    }
                }
            }
            E::MetaProperty(_) | E::Super(_) | E::This(_) => {}
            E::JsxElement(_) | E::JsxFragment(_) => {}
        }
    }

    fn assignment_target(&mut self, target: &aim::AssignmentTarget) {
        match target {
            aim::AssignmentTarget::Expression(expression) => self.expression(expression, false),
            aim::AssignmentTarget::Pattern(pattern) => {
                let mut names = Vec::new();
                binding_names(pattern, &mut names);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.extend(names);
                }
            }
        }
    }
}

/// Every identifier a binding pattern introduces, member targets included.
fn binding_names(pattern: &aim::BindingPattern, out: &mut Vec<String>) {
    match pattern {
        aim::BindingPattern::Identifier(name) => out.push(name.clone()),
        aim::BindingPattern::Object(object) => {
            for (_, pattern) in &object.properties {
                binding_names(pattern, out);
            }
            if let Some(rest) = &object.rest {
                out.push(rest.clone());
            }
        }
        aim::BindingPattern::Array(array) => {
            for pattern in array.elements.iter().flatten() {
                binding_names(pattern, out);
            }
            if let Some(rest) = &array.rest {
                out.push(rest.clone());
            }
        }
        aim::BindingPattern::Assignment(assignment) => binding_names(&assignment.left, out),
        aim::BindingPattern::Member(_) => {}
    }
}

/// `var` names anywhere under a statement list: `var` is function-scoped.
fn var_names(statements: &[aim::Statement], out: &mut Vec<String>) {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
                if matches!(declaration.kind, aim::VariableKind::Var) {
                    for declarator in &declaration.declarations {
                        binding_names(&declarator.binding, out);
                    }
                }
            }
            aim::Statement::Block(block) => var_names(&block.statements, out),
            aim::Statement::If(statement) => {
                var_names(std::slice::from_ref(&statement.consequent), out);
                if let Some(alternate) = &statement.alternate {
                    var_names(std::slice::from_ref(alternate), out);
                }
            }
            aim::Statement::While(statement) => {
                var_names(std::slice::from_ref(&statement.body), out)
            }
            aim::Statement::DoWhile(statement) => {
                var_names(std::slice::from_ref(&statement.body), out)
            }
            aim::Statement::For(statement) => var_names(std::slice::from_ref(&statement.body), out),
            aim::Statement::ForIn(statement) => {
                var_names(std::slice::from_ref(&statement.body), out)
            }
            aim::Statement::ForOf(statement) => {
                var_names(std::slice::from_ref(&statement.body), out)
            }
            aim::Statement::Labeled(statement) => {
                var_names(std::slice::from_ref(&statement.body), out)
            }
            aim::Statement::Switch(statement) => {
                for case in &statement.cases {
                    var_names(&case.statements, out);
                }
            }
            aim::Statement::Try(statement) => {
                var_names(&statement.block.statements, out);
                if let Some(handler) = &statement.handler {
                    var_names(&handler.body.statements, out);
                }
                if let Some(finalizer) = &statement.finalizer {
                    var_names(&finalizer.statements, out);
                }
            }
            _ => {}
        }
    }
}

/// `let`/`const`/`function`/`class` names a block introduces.
fn lexical_names(statements: &[aim::Statement], out: &mut Vec<String>) {
    for statement in statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
                if !matches!(declaration.kind, aim::VariableKind::Var) {
                    for declarator in &declaration.declarations {
                        binding_names(&declarator.binding, out);
                    }
                }
            }
            aim::Statement::Declaration(aim::Declaration::Function(function)) => {
                if !function.name.is_empty() {
                    out.push(function.name.clone());
                }
            }
            aim::Statement::Declaration(aim::Declaration::Class(class)) => {
                if !class.name.is_empty() {
                    out.push(class.name.clone());
                }
            }
            aim::Statement::Declaration(aim::Declaration::Enum(enumeration)) => {
                out.push(enumeration.name.clone())
            }
            _ => {}
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::lower::ets2aim::frontend::legacy as frontend;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    fn aim_file(source: &str) -> aim::AimFile {
        let alloc = Allocator::default();
        let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
        assert!(
            !parsed.panicked && parsed.errors.is_empty(),
            "the test source must parse cleanly: {:?}",
            parsed.errors
        );
        let ctx = frontend::LowerCtx::new(source);
        frontend::lower_program(&ctx, &parsed.program)
    }

    #[test]
    fn an_expression_bodied_arrow_contributes_its_own_group() {
        // `Function::Compile` compiles an arrow's expression body as its **own** method item
        // (`compiler/core/function.cpp:298-316`), so its `tryldglobalbyname` names belong to
        // that body's group and not the parent's. A group missed here shifts every later body
        // onto the wrong list, which is what made a component's `Text`/`Column` loads refuse.
        let groups = global_groups(&aim_file(
            "function f(): number { const g = () => Text.create(); return 1; }",
        ));
        assert_eq!(
            groups.len(),
            3,
            "the module scope, `f`, and the arrow's own body"
        );
        assert_eq!(
            groups[0],
            Vec::<String>::new(),
            "the module body loads none"
        );
        assert_eq!(groups[1], Vec::<String>::new(), "`f` loads none of its own");
        assert_eq!(
            groups[2],
            vec![String::from("Text")],
            "the arrow body loads `Text` as a global"
        );
    }

    #[test]
    fn a_global_name_is_the_whole_files_unbound_set() {
        // The binder resolves the whole program before any body compiles
        // (`binder/binder.cpp:189`, `:199`), so "is this name a global" is answered over the
        // module and not over one body. `Text` is referenced in the arrow body only; the
        // module-scope reference to it must still answer `true`.
        let file = aim_file(
            "function f(): number { const g = () => Text.create(); return 1; }\nText.create();",
        );
        let names = global_names(&file);
        assert!(
            names.contains(&String::from("Text")),
            "an unbound name is a global wherever it is read: {names:?}"
        );
        assert!(
            !names.contains(&String::from("f")),
            "a bound name is never a global: {names:?}"
        );
        // The union keeps first-reference order and holds each name once.
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "no name appears twice");
    }
}
