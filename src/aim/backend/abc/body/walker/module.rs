use super::*;

impl<'a> Walker<'a> {
    // -- the module scope -----------------------------------------------------

    /// Walk `func_main_0`: bind the module scope's registers, hoist what the binder hoists,
    /// then compile the file's top-level statements.
    ///
    /// `FunctionRegScope` binds one register per non-captured binding in `Bindings()` (name)
    /// order and then hands `Hoisting::Hoist` its turn (`compiler/core/regScope.cpp:88-125`),
    /// so both the registers and the hoist instructions are decided before the first source
    /// statement.
    pub(in crate::aim::backend::abc::body) fn module_body(
        &mut self,
        statements: &[aim::Statement],
    ) -> Result<(), &'static str> {
        // The decorator transform adds module-scope `var`/`let` variables of its own
        // (`parser/transformer/transformer.cpp:545-552`, `:1347-1406`). They are ordinary
        // locals of this scope -- the rename is bound by `AddDecl` at transform time -- so they
        // take registers in `Bindings()` order together with the source's own, and the
        // aliases are hoisted like any other `var`.
        let (decorator_variables, decorator_aliases) = decorator_plan(statements);
        self.decorator_vars = decorator_variables.clone();
        self.decorator_cursor = 0;
        // The transform pushes every `var ##var_N;` it made to **position 0** of the module's
        // statement list (`PushVariablesToNearestStatements`, `transformer.cpp:140-154`), so the
        // synthesized names are inserted into the scope before the source's own declarations and
        // take the first registers; among themselves they stay in creation order. After them
        // come the source's declarations, already in source order
        // (`compiler/core/regScope.cpp:104-119`).
        let mut registers: Vec<(String, bool)> = decorator_variables
            .iter()
            .map(|name| (name.clone(), true))
            .collect();
        registers.sort_by(|left, right| left.0.cmp(&right.0));
        registers.dedup_by(|left, right| left.0 == right.0);
        registers.extend(self.module_registers.iter().cloned());
        let mut seen = std::collections::HashSet::new();
        registers.retain(|(name, _)| seen.insert(name.clone()));
        for (name, assignable) in &registers {
            let register = self.alloc()?;
            self.scopes[0].push((name.clone(), register, *assignable));
        }
        let mut hoisted = module_hoisted(statements)?;
        // `Hoisting::HoistFunction` (`compiler/base/hoisting.cpp:64-92`) runs once per
        // `Variable` in `Scope::Bindings()` -- a map keyed by name -- and `DefineFunction`
        // names `decl->Node()`, which `AddFunctionToBinder` rebinds to the **non-overload**
        // signature (`parser/statementParser.cpp:1250-1269`: `BindNode(func)` only when
        // `!func->IsOverload()`). A TypeScript overload therefore hoists **once**, with the
        // implementation's params, not once per signature; keeping only the last declaration
        // of each name is that binding.
        let mut last_function: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for (index, binding) in hoisted.iter().enumerate() {
            if let ModuleBinding::Function { name, .. } = binding {
                last_function.insert(name.clone(), index);
            }
        }
        hoisted = hoisted
            .into_iter()
            .enumerate()
            .filter(|(index, binding)| match binding {
                ModuleBinding::Function { name, .. } => last_function.get(name) == Some(index),
                ModuleBinding::Var(_) => true,
            })
            .map(|(_, binding)| binding)
            .collect();
        for alias in &decorator_aliases {
            hoisted.push(ModuleBinding::Var(alias.clone()));
        }
        hoisted.sort_by(|left, right| left.name().cmp(right.name()));
        self.module_hoisted_vars = hoisted
            .iter()
            .map(|binding| binding.name().to_string())
            .collect();
        for binding in &hoisted {
            match binding {
                ModuleBinding::Function { name, params } => {
                    let method = self
                        .context
                        .as_ref()
                        .and_then(|context| context.function_method(name))
                        .ok_or("function-method")?;
                    self.emit(
                        "definefunc",
                        OP_IMM1_8_ID_16_IMM2_8,
                        &[
                            Operand::Imm(0),
                            Operand::Symbol(IdRef::Method(method)),
                            Operand::Imm(formal_params_length(params) as i64),
                        ],
                    )?;
                }
                // `HoistVar`: `ldundefined` then the declaration's own store.
                ModuleBinding::Var(_) => self.emit("ldundefined", OP_NONE, &[])?,
            }
            self.store_declaration_name(binding.name())?;
        }
        // `HoistNameSpaceImports` (`compiler/base/hoisting.cpp:92-104`): the namespace imports
        // are stored **last**, after the hoisted variables and functions, and each one is a
        // `getmodulenamespace` from the module record followed by the declaration's own store
        // (`StoreVar` with `isDeclaration=true`).
        for (local, index) in self.namespace_imports.clone() {
            self.get_module_namespace(index)?;
            self.store_declaration_name(&local)?;
        }
        // `FunctionBuilder::funcObj_`, allocated by `PandaGen::FunctionInit` after the
        // `FunctionRegScope` constructor has bound the module registers and run
        // `Hoisting::Hoist` -- including `HoistNameSpaceImports`
        // (`compiler/core/function.cpp:277-296`, `compiler/core/regScope.cpp:88-125`,
        // `compiler/base/hoisting.cpp:101-120`).
        let _function_object = self.alloc()?;
        self.statements(statements)?;
        self.tail()
    }

    /// The module env's slot of `name`, when the module scope holds it in its own env.
    pub(super) fn module_slot_of(&self, name: &str) -> Option<(u32, bool)> {
        self.module_slots
            .iter()
            .find(|(slot_name, _, _)| slot_name == name)
            .map(|(_, slot, check_hole)| (*slot, *check_hole))
    }

    /// `LReference::SetValue()` for a declaration: `VirtualStoreVar::Expand` picks the env slot
    /// for a lexical binding and the binding's own register otherwise
    /// (`compiler/base/lexenv.cpp:100-152`).
    pub(super) fn store_declaration_name(&mut self, name: &str) -> Result<(), &'static str> {
        self.store_declaration_name_at(name, None)
    }

    /// The same store for a declaration whose source position is known: a name spelled twice in
    /// two sibling blocks reaches **its own** slot, not the first one the model happens to list
    /// (`binder/variable.cpp:42-46`).
    pub(super) fn store_declaration_name_at(
        &mut self,
        name: &str,
        position: Option<u32>,
    ) -> Result<(), &'static str> {
        if let Some((slot, _)) = self.own_slot_at(name, position) {
            // `ExpandStoreLexVar(..., isDecl=true)`: a declaration stores without the
            // pre-read that an assignment carries (`compiler/base/lexenv.cpp:100-152`).
            return self.store_own_slot(slot);
        }
        // `ExpandStoreLexVar`'s sendable arm: `StoreSendableVar(node, sendableLevel, LexIdx())`
        // with no value register at all (`compiler/base/lexenv.cpp:100-116`).
        if let Some((slot, _)) = self.sendable_slot_of(name) {
            return self.sendable_var(true, 0, slot);
        }
        if let Some((slot, _)) = self.module_slot_of(name) {
            // `StoreLexicalVar(level, slot, local)` (`compiler/core/pandagen.cpp:2090-2102`):
            // a `RegScope`, one register for the value, then the store.
            let base = self.enter();
            let value = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
            self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
            self.lex_var(true, 0, slot)?;
            self.exit(base);
            return Ok(());
        }
        // `StoreVar`'s `IsModuleVariable()` arm (`compiler/core/pandagen.cpp:404-423`): a
        // **declaration** stores straight through `StoreModuleVariable`, with no const check
        // and no hole pre-read (those are the `!isDeclaration` arms above it).
        if let Some((index, _)) = self.local_module_vars.get(name) {
            return self.store_module_var(*index);
        }
        let register = self.lookup(name).ok_or("module-binding")?;
        self.emit("sta", OP_V_8, &[Operand::Reg(register)])
    }

    /// `PandaGen::GetModuleNamespace` (`compiler/core/pandagen.cpp:1613-1617`): the narrowest
    /// `op_imm_8` encoding while the index fits `MAX_INT8`, the `wide.` form above it.
    pub(super) fn get_module_namespace(&mut self, index: u16) -> Result<(), &'static str> {
        if u32::from(index) <= MAX_INT8 {
            self.emit(
                "getmodulenamespace",
                OP_IMM_8,
                &[Operand::Imm(i64::from(index))],
            )
        } else {
            self.emit(
                "wide.getmodulenamespace",
                OP_PREF_IMM_16,
                &[Operand::Imm(i64::from(index))],
            )
        }
    }

    /// `StoreModuleVariable` (`compiler/core/pandagen.cpp:1939-1944`): the narrowest
    /// `op_imm_8` encoding while the index fits `MAX_INT8`, the `wide.` form above it.
    pub(super) fn store_module_var(&mut self, index: u32) -> Result<(), &'static str> {
        if index <= MAX_INT8 {
            self.emit("stmodulevar", OP_IMM_8, &[Operand::Imm(i64::from(index))])
        } else {
            self.emit(
                "wide.stmodulevar",
                OP_PREF_IMM_16,
                &[Operand::Imm(i64::from(index))],
            )
        }
    }

    /// `VirtualLoadVar::Expand` for a lexical binding (`compiler/base/lexenv.cpp:38-68`):
    /// `ldlexvar <level>, <slot>`, then `throw.undefinedifholewithname` when the declaration is
    /// a `let`/`const`/`class` (`Decl::IsLetOrConstOrClassDecl`).
    pub(super) fn lex_load(
        &mut self,
        name: &str,
        level: u32,
        slot: u32,
        check_hole: bool,
    ) -> Result<(), &'static str> {
        self.lex_var(false, level, slot)?;
        if check_hole {
            self.emit(
                "throw.undefinedifholewithname",
                OP_PREF_ID_16,
                &[Operand::Symbol(IdRef::Text(String::from(name)))],
            )?;
        }
        Ok(())
    }

    /// The `(level, slot, check_hole)` of a name captured from an enclosing scope, if it is one.
    pub(super) fn captured(&self, name: &str) -> Option<(u32, u32, bool)> {
        self.captured_at(name, None)
    }

    /// [`Walker::captured`] at one reference's source position: the nearest enclosing
    /// declaration at or before it, so sibling blocks that spell a name twice each reach their
    /// own slot (`binder/variable.cpp:42-46`, [`slot_named`]).
    pub(super) fn captured_at(
        &self,
        name: &str,
        position: Option<u32>,
    ) -> Option<(u32, u32, bool)> {
        self.captures
            .as_ref()
            .and_then(|captures| captures.resolve_at(name, position))
    }

    /// `StoreLexicalVar` / `LoadLexicalVar`: the narrowest of the three encodings
    /// (`compiler/core/pandagen.cpp:2043-2078`).
    /// `StoreLexicalVar(node, level, slot, local)` (`compiler/core/pandagen.cpp:2090-2102`):
    /// a `RegScope`, one register for the value, `sta` it, `lda` it back, then the store --
    /// three instructions because the producer does not fold the pair, and the accumulator
    /// still holds the stored value afterwards.
    pub(super) fn store_own_slot(&mut self, slot: u32) -> Result<(), &'static str> {
        self.store_slot(0, slot)
    }

    /// The same store for a slot of a scope `level` envs up: `StoreLexicalVar(node, level,
    /// slot, local)` takes the level from the `ScopeFindResult` it was resolved with, so the
    /// two instructions around the `stlexvar` are unchanged and only its immediates move
    /// (`compiler/base/lexenv.cpp:100-152`).
    pub(super) fn store_slot(&mut self, level: u32, slot: u32) -> Result<(), &'static str> {
        let base = self.enter();
        let value = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
        self.lex_var(true, level, slot)?;
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::SetThis` (`compiler/core/pandagen.cpp:355-358`): `StoreAccToLexEnv` on the
    /// mandatory `this` variable, so a captured `this` is stored into the env like any other
    /// lexical binding.
    pub(super) fn store_this(&mut self) -> Result<(), &'static str> {
        if self.has_this {
            if let Some((slot, _)) = self.own_slot("this") {
                return self.store_own_slot(slot);
            }
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(FRAME_ARGS - 1)])
    }

    /// `LoadExternalModuleVariable` (`compiler/core/pandagen.cpp:1903-1940`): the narrow
    /// `op_imm_8` encoding while the index fits `MAX_INT8`, the `wide.` prefixed form above it
    /// (`util/helpers.h:212`).
    pub(super) fn load_external_module_var(&mut self, index: u32) -> Result<(), &'static str> {
        if index <= MAX_INT8 {
            self.emit(
                "ldexternalmodulevar",
                OP_IMM_8,
                &[Operand::Imm(i64::from(index))],
            )
        } else {
            self.emit(
                "wide.ldexternalmodulevar",
                OP_PREF_IMM_16,
                &[Operand::Imm(i64::from(index))],
            )
        }
    }

    /// `LoadLocalModuleVariable` (`compiler/core/pandagen.cpp:1888-1901`): the narrow
    /// `op_imm_8` encoding while the index fits `MAX_INT8`, the `wide.` prefixed form above it.
    pub(super) fn load_local_module_var(&mut self, index: u32) -> Result<(), &'static str> {
        if index <= MAX_INT8 {
            self.emit(
                "ldlocalmodulevar",
                OP_IMM_8,
                &[Operand::Imm(i64::from(index))],
            )
        } else {
            self.emit(
                "wide.ldlocalmodulevar",
                OP_PREF_IMM_16,
                &[Operand::Imm(i64::from(index))],
            )
        }
    }

    pub(super) fn lex_var(
        &mut self,
        store: bool,
        level: u32,
        slot: u32,
    ) -> Result<(), &'static str> {
        let (mnemonic, format) = lexvar_encoding(store, level, slot);
        self.emit(
            mnemonic,
            format,
            &[
                Operand::Imm(i64::from(level)),
                Operand::Imm(i64::from(slot)),
            ],
        )
    }

    /// `PandaGen::LoadSendableVar` / `StoreSendableVar`
    /// (`compiler/core/pandagen.cpp:2033-2041`, `:2080-2088`): the sendable env's slot
    /// instructions, which pick the same three widths as `ldlexvar`/`stlexvar` but carry the
    /// `callruntime.` prefix and their own mnemonics (`isa_table.rs`: `pref_op_imm1_4_imm2_4`,
    /// `pref_op_imm1_8_imm2_8`, `pref_op_imm1_16_imm2_16`; the `wide.` spelling belongs to the
    /// 16-bit form only).
    pub(super) fn sendable_var(
        &mut self,
        store: bool,
        level: u32,
        slot: u32,
    ) -> Result<(), &'static str> {
        const MAX_SENDABLE_4: u32 = 0xF;
        const MAX_SENDABLE_8: u32 = 0xFF;
        let (mnemonic, format) = match (
            store,
            level <= MAX_SENDABLE_4 && slot <= MAX_SENDABLE_4,
            level <= MAX_SENDABLE_8 && slot <= MAX_SENDABLE_8,
        ) {
            (true, true, _) => ("callruntime.stsendablevar", "pref_op_imm1_4_imm2_4"),
            (false, true, _) => ("callruntime.ldsendablevar", "pref_op_imm1_4_imm2_4"),
            (true, false, true) => ("callruntime.stsendablevar", "pref_op_imm1_8_imm2_8"),
            (false, false, true) => ("callruntime.ldsendablevar", "pref_op_imm1_8_imm2_8"),
            (true, false, false) => ("callruntime.widestsendablevar", "pref_op_imm1_16_imm2_16"),
            (false, false, false) => ("callruntime.wideldsendablevar", "pref_op_imm1_16_imm2_16"),
        };
        self.emit(
            mnemonic,
            format,
            &[
                Operand::Imm(i64::from(level)),
                Operand::Imm(i64::from(slot)),
            ],
        )
    }

    /// `ExpandLoadLexVar`'s sendable arm (`compiler/base/lexenv.cpp:57-68`): the load, then the
    /// hole check a `let`/`const`/`class` declaration adds.
    pub(super) fn sendable_load(
        &mut self,
        name: &str,
        slot: u32,
        check_hole: bool,
    ) -> Result<(), &'static str> {
        self.sendable_var(false, 0, slot)?;
        if check_hole {
            self.emit(
                "throw.undefinedifholewithname",
                OP_PREF_ID_16,
                &[Operand::Symbol(IdRef::Text(String::from(name)))],
            )?;
        }
        Ok(())
    }

    /// `import` / `export` at module scope.
    ///
    /// An import and an `export *` emit no instruction (`ImportDeclaration::Compile` and
    /// `ExportAllDeclaration::Compile` are empty, `ir/module/importDeclaration.cpp:19`,
    /// `ir/module/exportAllDeclaration.cpp:19`), but a namespace import is stored at entry by
    /// `Hoisting::HoistNameSpaceImports` (`compiler/base/hoisting.cpp:92-104`) and an exported
    /// declaration binds a `ModuleVariable`, so both need the module record's index and are
    /// refused instead.
    pub(super) fn module_declaration(
        &mut self,
        module: &aim::ModuleDeclaration,
    ) -> Result<(), &'static str> {
        match module {
            aim::ModuleDeclaration::Import(_) => {
                // Neither arm writes a new instruction here: a namespace import was already
                // stored by the hoist (`compiler/base/hoisting.cpp:92-104`, see
                // `Walker::module_body`), and a regular one is loaded where it is read
                // (`LoadExternalModuleVariable`, `compiler/core/pandagen.cpp:363-383`).
                Ok(())
            }
            aim::ModuleDeclaration::ExportNamed(export) => {
                // `ExportNamedDeclaration::Compile` is just `decl_->Compile(pg)`
                // (`ir/module/exportNamedDeclaration.cpp:52-58`); the declaration's own store
                // is `stmodulevar` because the binder filed the binding as a `ModuleVariable`
                // (`binder/scope.cpp:744-793`).
                match &export.declaration {
                    Some(declaration) => self.exported_declaration(declaration),
                    None => Ok(()),
                }
            }
            aim::ModuleDeclaration::ExportAll(_) => Ok(()),
            // `ExportDefaultDeclaration::Compile` (`ir/module/exportDefaultDeclaration.cpp:48-64`):
            // the declaration is compiled, and when it is an **expression** its value is
            // stored in the module variable `*default*` (`StoreModuleVariable` after
            // `Scope()->FindLocal(DEFAULT_LOCAL_NAME)`). A class declaration carries its own
            // store: the binder filed the class's own name as the local export whose export
            // name is `default`, so `ClassDeclaration::Compile`'s `lref.SetValue()` is the
            // `stmodulevar` the reference shows.
            aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                aim::ExportDefaultDeclarationKind::Expression(expression) => {
                    self.expression(expression)?;
                    let Some((index, _)) = self.local_module_vars.get("*default*").copied() else {
                        return Err("export-default");
                    };
                    self.store_module_var(index)
                }
                aim::ExportDefaultDeclarationKind::Class(class) => self.class_declaration(class),
                // A default-exported function declaration is bound by `HoistFunction`
                // (`compiler/base/hoisting.cpp:69-123`), which this walk does not file under
                // `*default*`; refused instead of emitted half-right.
                aim::ExportDefaultDeclarationKind::Function(_) => Err("export-default-function"),
            },
            // `export = X` is the `ExportDefaultDeclaration::Compile` expression arm
            // (`ir/module/exportDefaultDeclaration.cpp:48-64`): compile the expression, then
            // store it in the `*default*` module variable.
            aim::ModuleDeclaration::TsExportAssignment(assignment) => {
                let Some((index, _)) = self.local_module_vars.get("*default*").copied() else {
                    return Err("ts-export");
                };
                self.expression(&assignment.expression)?;
                self.store_module_var(index)
            }
            aim::ModuleDeclaration::TsNamespaceExport(_) => Err("ts-export"),
        }
    }

    /// The declaration `export <decl>` wraps: `ExportNamedDeclaration::Compile` forwards to
    /// it and nothing else (`ir/module/exportNamedDeclaration.cpp:52-58`).
    pub(super) fn exported_declaration(
        &mut self,
        declaration: &aim::Declaration,
    ) -> Result<(), &'static str> {
        match declaration {
            aim::Declaration::Variable(declaration) => self.variable_declaration(declaration),
            aim::Declaration::Class(class) => self.class_declaration(class),
            // `FunctionDeclaration::Compile` is empty (`ir/statements/functionDeclaration.cpp:9-16`)
            // and the binding was written by the hoist at entry.
            aim::Declaration::Function(_) => Ok(()),
            aim::Declaration::Enum(declaration) if self.module => {
                self.enum_declaration(declaration)
            }
            aim::Declaration::Enum(_) => Err("enum"),
            // A namespace body is its own transform; it is outside this batch.
            aim::Declaration::Namespace(_) => Err("namespace"),
            aim::Declaration::Using(_) => Err("using"),
            // `TSInterfaceDeclaration::Compile` and `TSTypeAliasDeclaration::Compile` are empty
            // (`ir/ts/tsInterfaceDeclaration.cpp`, `ir/ts/tsTypeAliasDeclaration.cpp`): the
            // binding is a TypeScript-only `LocalVariable` filed by the binder
            // (`binder/scope.cpp:782-793`) and no instruction names it, so exporting one adds
            // nothing beyond the wrapper this walk has already consumed.
            aim::Declaration::Interface(_) | aim::Declaration::TypeAlias(_) => Ok(()),
        }
    }

    /// `ClassDeclaration::Compile` (`ir/statements/classDeclaration.cpp:55-70`): an
    /// `LReference` for the class name, `ClassDefinition::Compile`, then `lref.SetValue()`.
    ///
    /// Only module scope is modelled: the class's own env (private names, computed keys, field
    /// initializers) and the decorator transform are outside this batch, and every shape they
    /// touch is refused instead of emitted half-right.
    pub(super) fn class_declaration(
        &mut self,
        class: &aim::ClassDeclaration,
    ) -> Result<(), &'static str> {
        if !self.module {
            return Err("class-declaration");
        }
        if class.is_declare {
            return Err("declare");
        }
        // The parser's transformer turns a class decorator into a `var` alias and a
        // `let C = alias = class C {}` declaration, and a member decorator into statements
        // *after* the class (`parser/transformer/transformer.cpp:1098-1260`); AIM keeps the
        // decorators on the class and its members, so this walk performs that rewrite.
        // Shapes the rewrite handles in a different position or with a key register this walk
        // does not model are refused instead of emitted half-right.
        if !class.decorators.is_empty() && mangle::static_initializer(class).is_some() {
            return Err("class-decorator-static-field");
        }
        for member in &class.members {
            match member {
                aim::ClassElement::Method(method) if !method.decorators.is_empty() => {
                    if method.is_static {
                        return Err("decorator-static-member");
                    }
                }
                aim::ClassElement::Property(property) if !property.decorators.is_empty() => {
                    if property.is_static {
                        return Err("decorator-static-member");
                    }
                    if property.computed {
                        return Err("decorator-computed");
                    }
                }
                aim::ClassElement::Accessor(accessor) if !accessor.decorators.is_empty() => {
                    return Err("decorator-accessor");
                }
                _ => {}
            }
        }
        if self.module_slot_of(&class.name).is_none()
            && self.sendable_slot_of(&class.name).is_none()
            && self.lookup(&class.name).is_none()
            && !self.local_module_vars.contains_key(&class.name)
        {
            return Err("module-binding");
        }
        let has_member_decorators = class.members.iter().any(member_has_decorators);
        if class.decorators.is_empty() {
            // `ClassDeclaration::Compile` (`ir/statements/classDeclaration.cpp:46-70`): the
            // declaration's own `lref.SetValue()` stores the class value the definition left.
            self.class_value(class)?;
            self.store_declaration_name(&class.name)?;
            if has_member_decorators {
                self.member_decorator_statements(class)?;
            }
            return Ok(());
        }
        // `var ##alias;` was hoisted at entry. The declaration itself becomes
        // `let C = (##alias = class C { … });` (`transformer.cpp:1104-1112`), and the
        // declaration's own store is still the `lref.SetValue()` of the `let`.
        let alias = self.next_decorator_variable()?;
        self.class_value(class)?;
        let alias_register = self.lookup(&alias).ok_or("class-decorator")?;
        self.emit("sta", OP_V_8, &[Operand::Reg(alias_register)])?;
        self.store_declaration_name(&class.name)?;
        if has_member_decorators {
            self.member_decorator_statements(class)?;
        }
        self.class_decorator_statements(class, &alias)
    }

    /// `ClassDefinition::Compile` (`ir/base/classDefinition.cpp:377-424`), shared by
    /// `ClassDeclaration::Compile` and `ClassExpression::Compile`
    /// (`ir/expressions/classExpression.cpp:29-31`): the definition is compiled and the class
    /// value is left in the accumulator.
    pub(super) fn class_value(
        &mut self,
        class: &aim::ClassDeclaration,
    ) -> Result<(), &'static str> {
        // `BuildClassEnvironment` turns `needStaticInitializer_` on for a static property or a
        // static block (`ir/base/classDefinition.cpp:470-493`); the initializer body is a
        // method item of its own, and only a shape `mangle::static_initializer` accepted has
        // one.
        let static_init = mangle::static_initializer(class);
        for member in &class.members {
            match member {
                aim::ClassElement::Method(method) => {
                    // `CreateClassPublicBuffer` breaks at a computed member and never takes a
                    // `#`-private one (`ir/base/classDefinition.cpp:144-176`); a computed key
                    // needs the key register `CompileComputedKeys` fills, which is not
                    // modelled, and a `#`-private element needs the private buffer.
                    //
                    // A TS `private` modifier is **not** `MethodDefinition::IsPrivate()`: the
                    // binder's private names are the `#`-signed keys (`binder/scope.cpp`
                    // `ClassScope::AddPrivateName`, reached only from `BuildClassEnvironment`'s
                    // `prop->IsPrivate()` arms, `ir/base/classDefinition.cpp:463-505`), and the
                    // buffer loop therefore takes a `private`-modified member as any other
                    // (`:152-176`). Treating the modifier as a private name refused five bodies
                    // whose reference buffers do list the member under its plain key.
                    if method.computed {
                        return Err("computed-method");
                    }
                    if method.key.starts_with('#') {
                        return Err("class-private-method");
                    }
                }
                // With `useDefineForClassFields` off, a non-static field needs no code
                // (`BuildClassEnvironment`, `:484-491`). A static field runs in the static
                // initializer, which is emitted only when its shape is modelled.
                aim::ClassElement::Property(property) => {
                    if property.is_static && static_init.is_none() {
                        return Err("static-field");
                    }
                }
                aim::ClassElement::Accessor(_) => return Err("class-accessor-property"),
                // A static block is compiled inside the static initializer whose body
                // `mangle::static_initializer` accepted (`compiler/core/function.cpp:196-212`),
                // so it adds no refusal of its own here.
                aim::ClassElement::StaticBlock(_) => {}
            }
        }
        let (ctor_method, ctor_params, buffer) = match self.context.as_ref() {
            Some(context) => {
                let Some((method, params)) = context.class_ctor(&class.name) else {
                    return Err("class-buffer");
                };
                let Some(buffer) = context.class_buffer(&class.name) else {
                    return Err("class-buffer");
                };
                (method, params, buffer)
            }
            None => return Err("class-buffer"),
        };
        let base = self.enter();
        // `RegScope` + `classReg` (`:382-383`).
        let class_reg = self.alloc()?;
        // `VariableEnvScope classEnvScope(pg, scope_, target)` (`:385`) creates the class env
        // **before** the heritage clause when the class scope's `NeedLexEnv()` holds
        // (`compiler/core/envScope.cpp:48-57`), and `LexEnvContext` closes it behind a
        // `try`/`catch` pair: `try_begin` right after the env, `try_end` after the class body,
        // `poplexenv + throw` in the handler and a final `poplexenv`
        // (`compiler/core/dynamicContext.cpp:57-100`). The env's slots are the scope's
        // `LexicalSlots()`; for a class the model supports that is the class's own name.
        let class_env = self
            .class_env_at(class.span.start)
            .filter(|env| env.need_env())
            .map(|env| (env.start, env.slots.clone()));
        let mut env_labels = None;
        if let Some((_, slots)) = &class_env {
            let Some(sink) = self.context.as_deref_mut() else {
                self.exit(base);
                return Err("class-env");
            };
            let literal = sink.push_scope_info(slots);
            let count = slots.len() as u32;
            if count <= MAX_INT8_COUNT {
                self.emit(
                    "newlexenvwithname",
                    OP_IMM_8_ID_16,
                    &[
                        Operand::Imm(i64::from(count)),
                        Operand::Symbol(IdRef::LiteralArray(literal)),
                    ],
                )?;
            } else {
                self.emit(
                    "wide.newlexenvwithname",
                    OP_PREF_IMM_16_ID_16,
                    &[
                        Operand::Imm(i64::from(count)),
                        Operand::Symbol(IdRef::LiteralArray(literal)),
                    ],
                )?;
            }
            let try_begin = self.label();
            let try_end = self.label();
            let handler_begin = self.label();
            let handler_end = self.label();
            self.place(try_begin);
            // `LexEnvContext` registers the pair as a **catch-all** with a rethrow handler
            // (`compiler/core/dynamicContext.cpp:57-100`): the handler pops the env and
            // rethrows, so the class body can never leave the env open. The try range covers
            // the class body only (`try_end` is placed after `StaticInitialize` below).
            self.try_blocks
                .push((try_begin, try_end, handler_begin, handler_end));
            env_labels = Some((try_end, handler_begin, handler_end));
        }
        // `LocalRegScope regScope_(pg, scope_)` (`:385`): the class scope's **non-lexical**
        // bindings get registers. The class's own name is one of them only when it was never
        // lexically bound; when the class env owns it, `LocalRegScope` skips it
        // (`compiler/core/regScope.cpp:57-66`) and the store below goes through `stlexvar`.
        // An anonymous class definition has no identifier, so no binding, register or store.
        let name_reg = if class_env.is_none() && !class.name.is_empty() {
            Some(self.alloc()?)
        } else {
            None
        };
        // `LocalRegScope regScope_(pg, scope_)` binds the class scope's own name to the register
        // just allocated (`compiler/core/regScope.cpp:57-66`); `GenScopeVariableInfo`
        // (`compiler/core/emitter/emitter.cpp:532-567`) then files it as a block-scope local.
        // Record it for the LNPS carrier only: the register number and the `sta` below are
        // unchanged, so the body bytes do not move (additive, lead-approved unfreeze).
        if let Some(reg) = name_reg {
            if let Some(scope) = self.debug_scope_stack.last_mut() {
                scope.bindings.push((class.name.clone(), reg));
            }
        }
        // `CompileHeritageClause` (`:113-126`): the base register holds the superclass, or the
        // hole when the class derives from nothing.
        let base_reg = self.alloc()?;
        match &class.extends {
            Some(expression) => self.expression(expression)?,
            None => self.emit("ldhole", OP_NONE, &[])?,
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(base_reg)])?;
        // `ClassDefinition::Compile` picks the sendable definition when the constructor body
        // carries `use sendable` (`:380-386` -> `CompileSendableClass`, `:669-691`).
        //
        // `CompileSendableClass` is a **shorter** program than `Compile`: after the definition
        // it stores the class value, initialises the class's own name, runs the static
        // initializer when the class has one, and returns. There is no
        // `CompileMissingProperties` -- a sendable class's public buffer keeps its
        // getters/setters (`CreateClassPublicBuffer`, `:155-176`) -- and no
        // `pg->LoadAccumulator(this, classReg)` either: the accumulator still holds the class
        // value that `ClassDeclaration::Compile`'s own `lref.SetValue()` stores next
        // (`ir/statements/classDeclaration.cpp:65-68`).
        if lexscope::is_sendable_class(class) {
            self.emit(
                "callruntime.definesendableclass",
                "pref_op_imm1_16_id1_16_id2_16_imm2_16_v_8",
                &[
                    Operand::Imm(0),
                    Operand::Symbol(IdRef::Method(ctor_method)),
                    Operand::Symbol(IdRef::LiteralArray(buffer)),
                    Operand::Imm(i64::from(ctor_params)),
                    Operand::Reg(base_reg),
                ],
            )?;
            // `pg->StoreAccumulator(this, classReg)` (`:684`).
            self.emit("sta", OP_V_8, &[Operand::Reg(class_reg)])?;
            // `InitializeClassName(pg)` (`:686`, `:118-126`): a sendable class opens no
            // lexical env of its own (`ClassScope::IsVariableScope` is false for it,
            // `binder/scope.cpp:172-177`), so its name is the register `LocalRegScope
            // lrs(pg, scope_)` allocated (`:674`).
            if let Some(name_reg) = name_reg {
                self.emit("sta", OP_V_8, &[Operand::Reg(name_reg)])?;
            }
            // `if (NeedStaticInitializer()) StaticInitialize(pg, classReg)` (`:688-690`).
            if static_init.is_some() {
                self.static_initialize(&class.name, class_reg)?;
            }
            self.exit(base);
            return Ok(());
        }
        self.emit(
            "defineclasswithbuffer",
            OP_IMM1_8_ID1_16_ID2_16_IMM2_16_V_8,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Method(ctor_method)),
                Operand::Symbol(IdRef::LiteralArray(buffer)),
                Operand::Imm(i64::from(ctor_params)),
                Operand::Reg(base_reg),
            ],
        )?;
        // `StoreAccumulator(this, classReg)` (`:403`).
        self.emit("sta", OP_V_8, &[Operand::Reg(class_reg)])?;
        // `InitializeClassName` (`:405`): `LReference::CreateLRef(pg, ident_, true).SetValue()`
        // (`:118-126`), which is `ExpandStoreLexVar` when the name is lexically bound -- the
        // class env's own slot -- and a register store otherwise (`:139-147`).
        if let Some((_, slots)) = &class_env {
            let slot = slots
                .iter()
                .position(|slot| slot.name == class.name)
                .ok_or("class-env")? as u32;
            self.store_slot(0, slot)?;
        } else if let Some(name_reg) = name_reg {
            self.emit("sta", OP_V_8, &[Operand::Reg(name_reg)])?;
        }
        // `CompileMissingProperties` (`:277-299`): `protoReg = classReg.prototype`. The loop
        // below it compiles only the members the buffer left out, and those are refused above.
        let proto_reg = self.alloc()?;
        self.emit("lda", OP_V_8, &[Operand::Reg(class_reg)])?;
        self.emit(
            "ldobjbyname",
            OP_IMM_8_ID_16,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Text(String::from("prototype"))),
            ],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(proto_reg)])?;
        // `CompileMissingProperties`'s member loop (`:283-315`): `CreateClassPublicBuffer`
        // broke at the first computed member or getter/setter (`:158-176`), so that member and
        // everything declared after it is installed here instead of through the buffer.
        let mut missing = false;
        for member in &class.members {
            let aim::ClassElement::Method(method) = member else {
                continue;
            };
            // The producer skips a `#`-private member before it looks at the break conditions
            // (`:152-156`, `:296-298`); a TS `private` modifier is not a private name and is
            // installed like any other member.
            if method.key.starts_with('#') {
                continue;
            }
            if !missing
                && (method.computed
                    || matches!(method.kind, aim::MethodKind::Get | aim::MethodKind::Set))
            {
                missing = true;
            }
            // `compiled.Set(i)` for an abstract member and for an overload declaration
            // (`:162-175`): neither is installed.
            if !missing || method.body.is_none() || method.is_abstract {
                continue;
            }
            let dest = if method.is_static {
                class_reg
            } else {
                proto_reg
            };
            self.member_definition(method, dest)?;
        }
        // `pg->LoadAccumulator(this, classReg)` (`:405`), `StaticInitialize` (`:420-423`).
        self.emit("lda", OP_V_8, &[Operand::Reg(class_reg)])?;
        if static_init.is_some() {
            self.static_initialize(&class.name, class_reg)?;
        }
        // `LexEnvContext::~LexEnvContext` (`compiler/core/dynamicContext.cpp:71-88`):
        // `try_end`, branch to the handler's end, `poplexenv + throw` in the handler, and the
        // final `poplexenv`. The class value stays in the accumulator across the pair, which is
        // what `ClassDeclaration::Compile`'s own `lref.SetValue()` stores next.
        if let Some((try_end, handler_begin, handler_end)) = env_labels {
            self.place(try_end);
            self.branch(handler_end)?;
            self.place(handler_begin);
            self.emit("poplexenv", OP_NONE, &[])?;
            self.emit("throw", OP_PREF_NONE, &[])?;
            self.place(handler_end);
            self.emit("poplexenv", OP_NONE, &[])?;
        }
        self.exit(base);
        Ok(())
    }

    /// `CompileMissingProperties`'s `METHOD` / `GET` / `SET` arms
    /// (`ir/base/classDefinition.cpp:283-315`): a member the class buffer left out is defined
    /// with `definemethod` (`PandaGen::DefineFunction`, `compiler/core/pandagen.cpp:1516-1529`)
    /// and stored on the prototype (or on the class, for a static member): `stownbyname` for a
    /// method, `definegettersetterbyvalue` for a getter/setter through
    /// `CompileGetterOrSetter` (`:693-717`).
    pub(super) fn member_definition(
        &mut self,
        method: &aim::MethodDefinition,
        dest: u32,
    ) -> Result<(), &'static str> {
        let node = method as *const aim::MethodDefinition as usize;
        let name = self
            .context
            .as_ref()
            .and_then(|context| context.member_method(node))
            .ok_or("member-method")?;
        let count = formal_params_length(&method.params);
        let base = self.enter();
        match method.kind {
            aim::MethodKind::Method => {
                self.emit("lda", OP_V_8, &[Operand::Reg(dest)])?;
                self.emit(
                    "definemethod",
                    OP_IMM1_8_ID_16_IMM2_8,
                    &[
                        Operand::Imm(0),
                        Operand::Symbol(IdRef::Method(name)),
                        Operand::Imm(count as i64),
                    ],
                )?;
                // `StoreOwnProperty` for a non-computed key (`:302-306`).
                self.emit(
                    "stownbyname",
                    OP_IMM_8_ID_16_V_8,
                    &[
                        Operand::Imm(0),
                        Operand::Symbol(IdRef::Text(method.key.clone())),
                        Operand::Reg(dest),
                    ],
                )?;
            }
            aim::MethodKind::Get | aim::MethodKind::Set => {
                // `LoadPropertyKey` (`compiler/core/pandagen.cpp:2265-2280`).
                let key = self.alloc()?;
                self.emit(
                    "lda.str",
                    OP_ID_16,
                    &[Operand::Symbol(IdRef::Text(method.key.clone()))],
                )?;
                self.emit("sta", OP_V_8, &[Operand::Reg(key)])?;
                // Both halves start from `undefined`.
                let undefined = self.alloc()?;
                self.emit("ldundefined", OP_NONE, &[])?;
                self.emit("sta", OP_V_8, &[Operand::Reg(undefined)])?;
                let mut getter = undefined;
                let mut setter = undefined;
                self.emit("lda", OP_V_8, &[Operand::Reg(dest)])?;
                let accessor = self.alloc()?;
                self.emit(
                    "definemethod",
                    OP_IMM1_8_ID_16_IMM2_8,
                    &[
                        Operand::Imm(0),
                        Operand::Symbol(IdRef::Method(name)),
                        Operand::Imm(count as i64),
                    ],
                )?;
                self.emit("sta", OP_V_8, &[Operand::Reg(accessor)])?;
                if matches!(method.kind, aim::MethodKind::Get) {
                    getter = accessor;
                } else {
                    setter = accessor;
                }
                // `DefineGetterSetterByValue` (`compiler/core/pandagen.cpp:1696-1701`): the
                // constant is the "name set" flag, `false` for the value form.
                self.emit("ldfalse", OP_NONE, &[])?;
                self.emit(
                    "definegettersetterbyvalue",
                    OP_V1_8_V2_8_V3_8_V4_8,
                    &[
                        Operand::Reg(dest),
                        Operand::Reg(key),
                        Operand::Reg(getter),
                        Operand::Reg(setter),
                    ],
                )?;
            }
            aim::MethodKind::Constructor => {
                self.exit(base);
                return Err("class-accessor");
            }
        }
        self.exit(base);
        Ok(())
    }
}
