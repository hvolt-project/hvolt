use super::*;

impl<'a> Walker<'a> {
    // -- identifiers ----------------------------------------------------------

    /// `Identifier::Compile` (`ir/expressions/identifier.cpp:38-65`).
    ///
    /// The order of the four cases is the producer's own:
    ///
    /// 1. the binder found a variable: a register (`LoadAccumulator`), a module variable
    ///    (`ldexternalmodulevar` / `ldlocalmodulevar`) or a lexical one (`ldlexvar`);
    /// 2. the name is one of the four language constants, which are loaded as constants;
    /// 3. otherwise it is a global: `pg->TryLoadGlobalByName` (`:65`).
    ///
    /// This walker resolves case 1 for registers only. A module variable or a lexical variable
    /// needs the module record's slot numbering and the capture chain, which are the module
    /// entry's and the closure tier's work, so those names stay `identifier` refusals; a
    /// **global** needs one fact the file already knows -- that the name is bound nowhere in it
    /// -- and that fact is what [`BodyContext::is_global`] answers.
    pub(super) fn identifier(&mut self, reference: &aim::Identifier) -> Result<(), &'static str> {
        let name = &reference.name;
        if self.load_binding_at(name, Some(reference.span.start))? {
            return Ok(());
        }
        let constant = match name.as_str() {
            "undefined" => Some("ldundefined"),
            "NaN" => Some("ldnan"),
            "Infinity" => Some("ldinfinity"),
            "globalThis" => Some("ldglobal"),
            _ => None,
        };
        if let Some(mnemonic) = constant {
            let bound = self
                .context
                .as_ref()
                .is_some_and(|context| context.declares(name));
            if !bound {
                return self.emit(mnemonic, OP_NONE, &[]);
            }
        }
        // The decorator transform synthesises `Object.getOwnPropertyDescriptor` /
        // `Object.defineProperty` (`transformer.cpp:1500-1543`). `Object` is bound nowhere in
        // the module, so `LoadVar` reaches `TryLoadGlobalByName` for it exactly as for a source
        // global; no source identifier names it, so the dependency walk cannot have put it in
        // the context's list.
        let global = self
            .context
            .as_ref()
            .is_some_and(|context| context.is_global(name))
            || (self.synthetic_decorator && name == "Object");
        if !global {
            return Err("identifier");
        }
        // `PandaGen::TryLoadGlobalByName` (`:2304-2312`) also does the producer's
        // `strings_.insert(name)`, which the item walk already accounts for.
        self.emit(
            "tryldglobalbyname",
            OP_IMM_8_ID_16,
            &[Operand::Imm(0), Operand::Symbol(IdRef::Text(name.clone()))],
        )
    }

    /// `LoadVar` (`compiler/core/pandagen.cpp:360-392`) for a name this frame resolves: a
    /// parameter or local register, a lexical slot of this function, the module scope's env
    /// slot, or a name captured from an enclosing function.
    ///
    /// The order is `Scope::Find`'s: the nearest binding wins, and `level` is the number of
    /// env-bearing scopes between. `Ok(false)` means nothing here binds the name -- a global
    /// (or a module variable), which the caller handles.
    pub(super) fn load_binding(&mut self, name: &str) -> Result<bool, &'static str> {
        self.load_binding_at(name, None)
    }

    /// [`Walker::load_binding`] for a reference whose source position is known: a name spelled
    /// twice in two sibling blocks reaches the declaration that is actually in scope
    /// (`binder/variable.cpp:42-46`, [`slot_named`]).
    pub(super) fn load_binding_at(
        &mut self,
        name: &str,
        position: Option<u32>,
    ) -> Result<bool, &'static str> {
        if let Some(register) = self.lookup(name) {
            // A register binding of the **module** scope is not necessarily a value binding:
            // an `interface` / `type` declaration is filed through `Binder::AddTsDecl`
            // (`binder/binder.h:303-320`) into the scope's TS-binding table, and
            // `Scope::Find(name)` with its default `ResolveBindingOptions::BINDINGS`
            // (`binder/scope.h:354-357`) does not see it. A value load of such a name is
            // therefore `TryLoadGlobalByName` (`compiler/core/pandagen.cpp:360-392`,
            // `ir/expressions/identifier.cpp:38-57`) even though the binding took a register
            // (`FunctionRegScope`, `compiler/core/regScope.cpp:104-119`). The record's
            // dependency walk already knows the difference: a TS-only name is no module value
            // binding (`deps.rs::module_binding_names`) and is recorded as a global.
            let declares = self
                .context
                .as_ref()
                .is_none_or(|context| context.declares(name));
            let global = self
                .context
                .as_ref()
                .is_some_and(|context| context.is_global(name));
            if !(self.module && !declares && global) {
                self.emit("lda", OP_V_8, &[Operand::Reg(register)])?;
                return Ok(true);
            }
        }
        // A `LexicalBound()` binding of this function's own scope -- a captured parameter,
        // `this`, or a local a nested closure reads -- is not in any register: `LoadVar`
        // reaches `LoadAccFromLexEnv` and `ExpandLoadLexVar` loads it from the function's own
        // env (`compiler/base/lexenv.cpp:38-68`), at `level 0`.
        if let Some((slot, check_hole)) = self.own_slot_at(name, position) {
            self.lex_load(name, 0, slot, check_hole)?;
            return Ok(true);
        }
        // `ExpandLoadLexVar`'s sendable arm comes before the lexical one in the producer
        // (`compiler/base/lexenv.cpp:49-61`): a module-scope sendable class or function is
        // loaded from the module's **sendable** env, at `sendableLevel` (`0` below the module).
        if let Some((slot, check_hole)) = self.sendable_slot_of(name) {
            self.sendable_load(name, slot, check_hole)?;
            return Ok(true);
        }
        // `LoadVar` for a `ModuleVariable` an `import` bound: the binder files it in the module
        // record, not in any env, and `LoadVar` sends it to `LoadExternalModuleVariable`
        // (`compiler/core/pandagen.cpp:363-383`). Its declaration is an `ImportDecl`, so
        // neither `let` nor `const` nor `class`: no `throw.undefinedifholewithname` follows
        // (`:370-372`).
        if let Some(index) = self.module_variables.get(name).copied() {
            self.load_external_module_var(index)?;
            // The parser files a runtime import binding as a `ConstDecl`
            // (`AddImportDecl`, `parser/statementParser.cpp:2945-2954`), so `LoadVar` follows
            // the load with `ThrowUndefinedIfHole` (`compiler/core/pandagen.cpp:370-372`).
            // A type-only import is a `TypeAliasDecl` and takes the other branch, so it is not
            // in this table either (`binder/declaration.h:83-86`).
            self.emit(
                "throw.undefinedifholewithname",
                OP_PREF_ID_16,
                &[Operand::Symbol(IdRef::Text(name.to_string()))],
            )?;
            return Ok(true);
        }
        // `LoadVar` for a `ModuleVariable` a top-level `export` bound: the decl carries
        // `VariableFlags::LOCAL_EXPORT`, so the load is `ldlocalmodulevar` rather than the
        // external form (`compiler/core/pandagen.cpp:363-383`, `:1888-1901`).
        if let Some((index, check_hole)) = self.local_module_vars.get(name).copied() {
            self.load_local_module_var(index)?;
            if check_hole {
                // `LoadVar` follows a `let`/`const`/`class` module variable with
                // `ThrowUndefinedIfHole` (`compiler/core/pandagen.cpp:370-372`).
                self.emit(
                    "throw.undefinedifholewithname",
                    OP_PREF_ID_16,
                    &[Operand::Symbol(IdRef::Text(name.to_string()))],
                )?;
            }
            return Ok(true);
        }
        // A lexical binding of an enclosing scope: `Scope::Find` walks the scope chain and
        // returns the **nearest** binding (`binder/scope.cpp:94-146`), so the enclosing
        // function's env and, for a class member, its `ClassScope` env are tried before the
        // module scope's env. A static member that reads its own class name reaches the class
        // env the definition site created (`ldlexvar 0,0`), not the module env's copy of the
        // same name (which is one hop further out, `ldlexvar 1,0`).
        if let Some((level, slot, check_hole)) = self.captured_at(name, position) {
            self.lex_load(name, level, slot, check_hole)?;
            return Ok(true);
        }
        // `LoadVar` for a module-scope binding the binder put in the module env: the class or
        // `let`/`const` captured by a nested scope (`ExpandLoadLexVar`,
        // `compiler/base/lexenv.cpp:38-68`), including its TDZ check. `func_main_0`'s body is
        // that scope itself, so the load is at level 0. This is the outermost arm: the chain
        // above has already answered every nearer binding.
        if let Some((slot, check_hole)) = self.module_slot_of(name) {
            let level = self.module_level;
            self.lex_load(name, level, slot, check_hole)?;
            return Ok(true);
        }
        Ok(false)
    }
}
