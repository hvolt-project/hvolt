use super::*;

impl<'a> Walker<'a> {
    // -- decorators -----------------------------------------------------------

    /// The next variable the decorator transform created, in creation order.
    ///
    /// `CreateNewVariable` / `CreateUniqueName` name them `##var_1`, `##var_2`, … in the order
    /// the transform asks for them (`parser/transformer/transformer.cpp:388-425`), and
    /// `module_body` bound one register per name in `Bindings()` order, so the walk consumes
    /// the same list the frame was built from.
    pub(super) fn next_decorator_variable(&mut self) -> Result<String, &'static str> {
        let name = self
            .decorator_vars
            .get(self.decorator_cursor)
            .cloned()
            .ok_or("decorator-variable")?;
        self.decorator_cursor += 1;
        Ok(name)
    }

    /// The statements the transformer appends after a decorated class declaration.
    ///
    /// `VisitClassDeclaration` (`parser/transformer/transformer.cpp:1098-1260`) walks the body in
    /// source order and, for each decorated member, emits the decorator-expression
    /// declarations first and then the application statements; a class without member
    /// decorators appends nothing here.
    pub(super) fn member_decorator_statements(
        &mut self,
        class: &aim::ClassDeclaration,
    ) -> Result<(), &'static str> {
        for member in &class.members {
            match member {
                aim::ClassElement::Method(method) if !method.decorators.is_empty() => {
                    self.method_decorator_statements(class, method)?;
                }
                aim::ClassElement::Property(property) if !property.decorators.is_empty() => {
                    self.property_decorator_statements(class, property)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// `CreatePropertyDecorators` (`transformer.cpp:1454-1488`):
    ///
    /// ```text
    /// let ##var_i = <decorator i>;              # CreateVariableDeclarationForDecorators
    /// ##var_i(<target>, "<key>");               # i from last to first
    /// ```
    pub(super) fn property_decorator_statements(
        &mut self,
        class: &aim::ClassDeclaration,
        property: &aim::PropertyDefinition,
    ) -> Result<(), &'static str> {
        let mut names = Vec::new();
        for decorator in &property.decorators {
            let name = self.next_decorator_variable()?;
            self.let_declaration(&name, decorator_expression(decorator), decorator.span)?;
            names.push(name);
        }
        let target = class_decorator_target(class, property.is_static, property.span);
        for (name, decorator) in names.iter().zip(property.decorators.iter()).rev() {
            let key = string_expression(&property.key, decorator.span);
            let call = call_expression(
                identifier_expression(name, decorator.span),
                vec![target.clone(), key],
                decorator.span,
            );
            self.expression(&call)?;
        }
        Ok(())
    }

    /// `CreateMethodDecorators` (`transformer.cpp:1490-1543`), the method and accessor form:
    ///
    /// ```text
    /// let ##var_i = <decorator i>;                                       # per decorator
    /// let ##desc = Object.getOwnPropertyDescriptor(<target>, "<key>");   # per decorator
    /// Object.defineProperty(<target>, "<key>", ##var_i(<target>, "<key>", ##desc) || ##desc);
    /// ```
    pub(super) fn method_decorator_statements(
        &mut self,
        class: &aim::ClassDeclaration,
        method: &aim::MethodDefinition,
    ) -> Result<(), &'static str> {
        let mut names = Vec::new();
        for decorator in &method.decorators {
            let name = self.next_decorator_variable()?;
            self.let_declaration(&name, decorator_expression(decorator), decorator.span)?;
            names.push(name);
        }
        self.synthetic_decorator = true;
        let target = class_decorator_target(class, method.is_static, method.span);
        let key = string_expression(&method.key, method.span);
        for (name, decorator) in names.iter().zip(method.decorators.iter()).rev() {
            let descriptor = self.next_decorator_variable()?;
            let descriptor_get = call_expression(
                member_expression(
                    identifier_expression("Object", decorator.span),
                    "getOwnPropertyDescriptor",
                    decorator.span,
                ),
                vec![target.clone(), key.clone()],
                decorator.span,
            );
            self.let_declaration(&descriptor, descriptor_get, decorator.span)?;
            let call = call_expression(
                identifier_expression(name, decorator.span),
                vec![
                    target.clone(),
                    key.clone(),
                    identifier_expression(&descriptor, decorator.span),
                ],
                decorator.span,
            );
            let value = logical_expression(
                call,
                "||",
                identifier_expression(&descriptor, decorator.span),
                decorator.span,
            );
            let define = call_expression(
                member_expression(
                    identifier_expression("Object", decorator.span),
                    "defineProperty",
                    decorator.span,
                ),
                vec![target.clone(), key.clone(), value],
                decorator.span,
            );
            self.expression(&define)?;
        }
        Ok(())
    }

    /// `CreateClassDecorators` (`transformer.cpp:1645-1690`): one assignment per decorator, from
    /// the last decorator to the first:
    ///
    /// ```text
    /// C = ##alias = <decorator>(C) || C;
    /// ```
    pub(super) fn class_decorator_statements(
        &mut self,
        class: &aim::ClassDeclaration,
        alias: &str,
    ) -> Result<(), &'static str> {
        let mut names = Vec::new();
        for decorator in &class.decorators {
            let name = self.next_decorator_variable()?;
            self.let_declaration(&name, decorator_expression(decorator), decorator.span)?;
            names.push(name);
        }
        for (name, decorator) in names.iter().zip(class.decorators.iter()).rev() {
            let call = call_expression(
                identifier_expression(name, decorator.span),
                vec![identifier_expression(&class.name, decorator.span)],
                decorator.span,
            );
            let value = logical_expression(
                call,
                "||",
                identifier_expression(&class.name, decorator.span),
                decorator.span,
            );
            let inner = assignment_expression(
                identifier_expression(alias, decorator.span),
                value,
                decorator.span,
            );
            let outer = assignment_expression(
                identifier_expression(&class.name, decorator.span),
                inner,
                decorator.span,
            );
            self.expression(&outer)?;
        }
        Ok(())
    }

    /// One `let <name> = <init>;` statement, compiled through the ordinary declaration walk
    /// (`VariableDeclarator::Compile`, `ir/statements/variableDeclarator.cpp:47-68`).
    pub(super) fn let_declaration(
        &mut self,
        name: &str,
        init: aim::Expression,
        span: aim::AimSpan,
    ) -> Result<(), &'static str> {
        let statement =
            aim::Statement::Declaration(aim::Declaration::Variable(aim::VariableDeclaration {
                kind: aim::VariableKind::Let,
                declarations: vec![aim::VariableDeclarator {
                    type_facts: aim::TypeFacts::none(),
                    binding: aim::BindingPattern::Identifier(name.to_string()),
                    init: Some(init),
                    definite: false,
                    span,
                }],
                is_declare: false,
                span,
            }));
        self.statement(&statement)
    }

    /// The enum function's body: one element-access assignment per member, in source order.
    ///
    /// The parameter is the enum object: `CreateCallExpressionForTsEnum` declares it
    /// (`parser/transformer/transformer.cpp:2133-2138`) and every member statement writes into
    /// it, so the body reads its own frame register and nothing else.
    pub(in crate::aim::backend::abc::body) fn enumeration_body(
        &mut self,
        enumeration: &aim::EnumDeclaration,
    ) -> Result<(), &'static str> {
        // `FunctionBuilder`'s own register, allocated before the body's statements
        // (`compiler/function/functionBuilder.cpp:29`); the member stores never read it, but it
        // is what makes the first statement register `v(n) + 1`.
        let _function_object = self.alloc()?;
        let values = enum_member_values(enumeration)?;
        let object = self.binding(&enumeration.name).ok_or("enum-parameter")?.0;
        for (member, value) in enumeration.members.iter().zip(values.iter()) {
            self.enum_member(&member.name, value, object)?;
        }
        self.tail()
    }

    /// One member's store, in the shape `CreateTsEnumMemberWithNumberInit` /
    /// `CreateTsEnumMemberWithStringInit` builds (`parser/transformer/transformer.cpp:2240-2290`).
    ///
    /// A numeric member is `E[E["<name>"] = <value>] = "<name>"`: the outer reference allocates
    /// its object register, then `ToPropertyKey` allocates the key register **before** compiling
    /// the key expression (`compiler/core/pandagen.cpp:2236-2261`), and the key expression is the
    /// inner assignment, whose own registers come after. `LReference::SetValue` stores with
    /// `stobjbyvalue` (`compiler/core/pandagen.cpp:639-642`). A string member has no inner
    /// assignment, so its key register is the first one the call allocates.
    pub(super) fn enum_member(
        &mut self,
        name: &str,
        value: &aim::ConstValue,
        object: u32,
    ) -> Result<(), &'static str> {
        // `AssignmentExpression::Compile`'s `RegScope` (`ir/expressions/assignmentExpression.cpp:110`).
        let base = self.enter();
        // `LReference`'s `obj_ = pg_->AllocReg()` (`compiler/base/lreference.cpp:37-39`).
        let outer = self.alloc()?;
        self.emit("lda", OP_V_8, &[Operand::Reg(object)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(outer)])?;
        // `prop_ = node->CompileKey(pg_)`: the register comes before the key expression.
        let property = self.alloc()?;
        match value {
            aim::ConstValue::Number(_) => {
                // The key expression is the inner assignment, with its own `RegScope`.
                let inner = self.enter();
                let inner_object = self.alloc()?;
                self.emit("lda", OP_V_8, &[Operand::Reg(object)])?;
                self.emit("sta", OP_V_8, &[Operand::Reg(inner_object)])?;
                let inner_property = self.alloc()?;
                self.load_string(name)?;
                self.emit("sta", OP_V_8, &[Operand::Reg(inner_property)])?;
                self.load_constant(value)?;
                self.store_object_by_value(inner_object, inner_property)?;
                // The inner assignment leaves its result in the accumulator, which is the
                // outer key: `StoreAccumulator(prop, propReg)` (`pandagen.cpp:2256`).
                self.exit(inner);
                self.emit("sta", OP_V_8, &[Operand::Reg(property)])?;
                self.load_string(name)?;
                self.store_object_by_value(outer, property)?;
            }
            aim::ConstValue::String(_) => {
                self.load_string(name)?;
                self.emit("sta", OP_V_8, &[Operand::Reg(property)])?;
                self.load_constant(value)?;
                self.store_object_by_value(outer, property)?;
            }
        }
        self.exit(base);
        Ok(())
    }

    /// The literal a member's resolved value is compiled as.
    ///
    /// The producer compiles the **rewritten** declaration, so the initializer it sees is the
    /// constant literal TypeScript wrote back (`enum_init.rs` documents the rewrite). A number
    /// is `NumberLiteral::Compile` (`ir/expressions/literals/numberLiteral.cpp:35-46`); a
    /// string is `lda.str` (`compiler/core/pandagen.cpp:728-732`).
    ///
    /// A **negative** value is `-<abs>` in the rewritten source, which the parser reads as a
    /// `UnaryExpression`. `UnaryExpression::Compile`'s default arm
    /// (`ir/expressions/unaryExpression.cpp:115-122`) compiles the operand and then takes a
    /// register, and `PandaGen::Unary`'s minus branch (`compiler/core/pandagen.cpp:946-949`)
    /// emits `lda <reg>; neg`.
    pub(super) fn load_constant(&mut self, value: &aim::ConstValue) -> Result<(), &'static str> {
        match value {
            aim::ConstValue::String(text) => self.load_string(text),
            aim::ConstValue::Number(number) if *number < 0.0 => {
                self.load_number(-*number)?;
                let base = self.enter();
                let operand = self.alloc()?;
                self.emit("sta", OP_V_8, &[Operand::Reg(operand)])?;
                self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
                self.emit("neg", OP_IMM_8, &[Operand::Imm(0)])?;
                self.exit(base);
                Ok(())
            }
            aim::ConstValue::Number(number) => self.load_number(*number),
        }
    }

    /// `NumberLiteral::Compile` (`ir/expressions/literals/numberLiteral.cpp:35-46`): `NaN` is
    /// `ldnan`, an infinity `ldinfinity`, an `int32` value `ldai`, everything else `fldai`.
    pub(super) fn load_number(&mut self, value: f64) -> Result<(), &'static str> {
        if value.is_nan() {
            return self.emit("ldnan", OP_NONE, &[]);
        }
        if !value.is_finite() {
            return self.emit("ldinfinity", OP_NONE, &[]);
        }
        match integer_of(value) {
            Some(number) => self.emit("ldai", OP_IMM_32, &[Operand::Imm(i64::from(number))]),
            None => self.emit("fldai", OP_IMM_64, &[Operand::Imm(value.to_bits() as i64)]),
        }
    }

    /// `Transformer::VisitTsEnumDeclaration`'s replacement statement
    /// (`parser/transformer/transformer.cpp:2080-2100` with `CreateCallExpressionArguments`,
    /// `:2182-2215`): `var <name> = (function (<name>) { … })(<name> || (<name> = {}))`.
    ///
    /// `CallExpression::Compile` (`ir/expressions/callExpression.cpp:150-238`) allocates the
    /// callee register first, the argument is compiled inside the call's own `RegScope` and
    /// stored in a register allocated **after** it, and `PandaGen::Call`
    /// (`compiler/core/pandagen.cpp:1423-1460`) emits `callarg1` because the rewritten function
    /// takes exactly one argument. The argument is `BinaryExpression::CompileLogical` for `||`
    /// (`ir/expressions/binaryExpression.cpp:36-70`): a `RegScope`, the left value parked in a
    /// register, `BranchIfTrue`, the right side, and the left value reloaded at the branch
    /// target.
    pub(super) fn enum_declaration(
        &mut self,
        enumeration: &aim::EnumDeclaration,
    ) -> Result<(), &'static str> {
        // `VisitTsEnumDeclaration` replaces the declaration with **two** statements
        // (`parser/transformer/transformer.cpp:2078-2101`): the variable declaration the
        // transformer synthesizes first (`CreateVariableDeclarationForTSEnumOrTSModule`,
        // `:2099-2122`) and then the call expression this function's rest builds.
        // `CreateVariableDeclarationForTSEnumOrTSModule` picks the kind with
        // `Scope()->Parent() == nullptr ? VAR : LET` (`:2102`), and
        // `VariableDeclarator::Compile` writes nothing for a `var` because the module entry's
        // hoist already stored `undefined` (`Hoisting::HoistVar`,
        // `compiler/base/hoisting.cpp:33-66`); only a binding the hoist did not take stores
        // `LoadConst(JS_UNDEFINED)` plus the declaration store here
        // (`ir/statements/variableDeclarator.cpp:49-62`). That is the same rule the namespace
        // rewrite follows for its synthesized `var Ns;` (`walker/body.rs:344-352`).
        if !self.module_hoisted_vars.contains(&enumeration.name) {
            self.emit("ldundefined", OP_NONE, &[])?;
            self.store_declaration_name(&enumeration.name)?;
        }
        let method = self
            .context
            .as_ref()
            .and_then(|context| context.enum_method(&enumeration.name))
            .ok_or("enum-method")?;
        // `CallExpression::Compile` opens one `compiler::RegScope` **before** it takes the
        // callee register and closes it after the call
        // (`ir/expressions/callExpression.cpp:156`, `:238`), so the callee and the argument
        // registers are handed back to the next statement. The transformer's replacement for
        // an enum declaration is such a call, so the whole declaration sits in that scope.
        let call_base = self.enter();
        // `FunctionExpression::Compile` is `PandaGen::DefineFunction`
        // (`ir/expressions/functionExpression.cpp:36-39`): a function expression is not a
        // method, so `definefunc`, with `FormalParamsLength()` = 1.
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
        // `CompileLogical`'s `RegScope` (`binaryExpression.cpp:38-40`) and its left register.
        let base = self.enter();
        let lhs = self.alloc()?;
        if !self.load_binding(&enumeration.name)? {
            self.exit(base);
            self.exit(call_base);
            return Err("enum-binding");
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
        let skip_right = self.label();
        let end = self.label();
        self.branch_if_true(skip_right)?;
        // `<name> = {}`: `AssignmentExpression::Compile` with a plain variable reference.
        self.emit("createemptyobject", OP_NONE, &[])?;
        self.store_declaration_name(&enumeration.name)?;
        self.branch(end)?;
        self.place(skip_right);
        self.emit("lda", OP_V_8, &[Operand::Reg(lhs)])?;
        self.place(end);
        self.exit(base);
        let argument = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(argument)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(callee)])?;
        self.emit(
            "callarg1",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(argument)],
        )?;
        self.exit(call_base);
        Ok(())
    }

    /// `CallExpression::CompileSuperCallWithSpreadArgs` for a generated constructor
    /// (`ir/expressions/callExpression.cpp:57-81`): the function object is parked in a register
    /// and the runtime forwards every argument of the current frame. The call's result is the
    /// new `this`, stored and installed exactly as an explicit `super(...)` does
    /// (`CompileSuperCall`, `:113-134`).
    ///
    /// Both register scopes are modelled: `paramScope` (the argument register, closed before
    /// `newThis` takes the same number) and `CallExpression::Compile`'s own `RegScope`, which
    /// holds `newThis` until the call statement ends — that is what hands the register back to
    /// the next statement's field assignment.
    pub(super) fn forward_super_arguments(&mut self) -> Result<(), &'static str> {
        // `compiler::RegScope rs(pg)` of `CallExpression::Compile` (`:150`).
        let call_scope = self.enter();
        // `compiler::RegScope paramScope(pg)` (`:59`).
        let argument_scope = self.enter();
        // `CallExpression::CompileSuperCallWithSpreadArgs` (`ir/expressions/callExpression.cpp:62-87`):
        // the `callruntime.supercallforwardallargs` optimization is gated on
        // `TargetApiVersion >= SUPER_CALL_OPT_MIN_SUPPORTED_API_VERSION` (18, `util/helpers.h:240`).
        // The device runtime api these products target is the compatible api (17), below the
        // threshold, so the generated constructor forwards its arguments through the spread
        // path: `CopyRestArgs` collects the rest arguments, then `SuperCallSpread` calls super
        // with them (`compiler/core/pandagen.cpp:1483/1657`), carrying the two inline-cache
        // slots the reference's `SlotNumber` annotation reports.
        let args_obj = self.alloc()?;
        self.emit("copyrestargs", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(args_obj)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(args_obj)])?;
        let spread = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(spread)])?;
        self.load_function_object()?;
        self.emit(
            "supercallspread",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(spread)],
        )?;
        // The argument scope closes here, so `newThis` reuses the register (`:113`).
        self.exit(argument_scope);
        let new_this = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(new_this)])?;
        self.load_this()?;
        self.emit(
            "throw.ifsupernotcorrectcall",
            OP_PREF_IMM_8,
            &[Operand::Imm(1)],
        )?;
        self.emit("lda", OP_V_8, &[Operand::Reg(new_this)])?;
        self.store_this()?;
        self.exit(call_scope);
        Ok(())
    }

    /// One `this.<key> = <value>` statement the transformer moved out of the class body
    /// (`parser/transformer/transformer.cpp:670-735`, the `AssignmentExpression` it builds at
    /// `:727-731`): an ordinary member assignment, so the `this` load carries the
    /// derived-constructor guard (`ir/expressions/thisExpression.cpp:38-49`) and the store is
    /// `stobjbyname` (`PandaGen::StoreObjByName`, `compiler/core/pandagen.cpp:604-608`).
    pub(super) fn field_initializer(
        &mut self,
        key: &str,
        value: &aim::Expression,
    ) -> Result<(), &'static str> {
        let base = self.enter();
        let object = self.alloc()?;
        self.this_expression()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(object)])?;
        // The value is the **reused** `ClassProperty` initialiser: its parent chain stops at
        // the `ClassProperty`, so `GetContainingConstructor` answers `nullptr` for a `this`
        // written inside it and the guard is not emitted
        // (`ir/expressions/thisExpression.cpp:38-49`, `util/helpers.cpp:318-335`).
        let previous = self.moved_initializer;
        self.moved_initializer = true;
        let value_result = self.expression(value);
        self.moved_initializer = previous;
        value_result?;
        self.store_object_property(object, key)?;
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::GetFunctionObject` (`compiler/core/pandagen.cpp:340-343`): `LoadAccFromLexEnv`
    /// on the mandatory `func` parameter, which `CopyFunctionArguments` copied into `v0`
    /// (`:285-297`, `Binder::MANDATORY_PARAM_FUNC`).
    pub(super) fn load_function_object(&mut self) -> Result<(), &'static str> {
        self.emit("lda", OP_V_8, &[Operand::Reg(0)])
    }

    /// `CompileFunctionParameterDeclaration` (`compiler/core/function.cpp:93-140`): for every
    /// parameter declared as an `AssignmentPattern`, load it, branch past the default when it
    /// is not `undefined`, compile the default and store it back through the parameter's own
    /// `LReference`. The producer's `RegScope` (one around the block, one inside
    /// `BranchIfStrictNotUndefined`) is what makes both temporary slots the same register.
    ///
    /// Both ends of that `LReference` follow `LexicalBound()`. A captured parameter has no frame
    /// register to read or write -- `FunctionRegScope` allocates one but skips `BindVReg`
    /// (`compiler/core/regScope.cpp:96-101`) -- so `GetValue` is `ExpandLoadLexVar`
    /// (`compiler/base/lreference.cpp:50-53` -> `compiler/base/lexenv.cpp:82-89`): `ldlexvar 0,
    /// <slot>` at level 0, with **no** TDZ check because a parameter's declaration is not
    /// `let`/`const`/`class` (`compiler/base/lexenv.cpp:65-67`). `SetValue` is `StoreVar(...,
    /// isDeclaration=true)` -> `ExpandStoreLexVar(node, result, true)`, which skips the pre-read
    /// and stores through `StoreLexicalVar(node, level, slot, local)` -- `sta; lda; stlexvar`
    /// (`compiler/base/lreference.cpp:95-99`, `compiler/base/lexenv.cpp:93-118`,
    /// `compiler/core/pandagen.cpp:2090-2102`).
    pub(super) fn parameter_defaults(&mut self) -> Result<(), &'static str> {
        for index in 0..self.defaults.len() {
            let Some(default) = self.defaults[index].clone() else {
                continue;
            };
            let name = self.params.get(index).cloned().ok_or("parameter-default")?;
            let captured = self.own_slot(&name);
            let register = FRAME_ARGS + u32::try_from(index).map_err(|_| "frame-too-large")?;
            if captured.is_none() && register >= self.used {
                return Err("parameter-default");
            }
            let base = self.enter();
            match captured {
                Some((slot, check_hole)) => self.lex_load(&name, 0, slot, check_hole)?,
                None => self.emit("lda", OP_V_8, &[Operand::Reg(register)])?,
            }
            // `PandaGen::BranchIfStrictNotUndefined` (`compiler/core/pandagen.cpp:1171-1179`).
            let skip = self.label();
            let inner = self.enter();
            let temporary = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(temporary)])?;
            self.emit("ldundefined", OP_NONE, &[])?;
            self.emit(
                "stricteq",
                OP_IMM_8_V_8,
                &[Operand::Imm(0), Operand::Reg(temporary)],
            )?;
            self.emit("jeqz", OP_IMM_8, &[Operand::Label(skip)])?;
            self.exit(inner);
            self.expression(&default)?;
            match captured {
                // `LReference::SetValue()` on the captured parameter.
                Some((slot, _)) => self.store_own_slot(slot)?,
                // `sta v(3 + i)`.
                None => self.emit("sta", OP_V_8, &[Operand::Reg(register)])?,
            }
            self.place(skip);
            self.exit(base);
        }
        Ok(())
    }

    /// The label a body is counted under.
    pub(super) fn shape(&self, block: &aim::Block) -> &'static str {
        if let Some(label) = self.features.label() {
            return label;
        }
        match block.statements.as_slice() {
            [] => "empty",
            [aim::Statement::Return(statement)] => self.return_label(&statement.argument),
            [aim::Statement::Expression(_)] => "expression",
            _ => "sequence",
        }
    }

    /// The label a `return <expression>;` body is counted under.
    ///
    /// A returned identifier is `return-local` when it names a declared local and
    /// `return-parameter` when it names a parameter; the two are the same instruction
    /// (`lda v`) but different register families, and keeping them apart keeps the earlier
    /// `return-local` reading stable.
    pub(super) fn return_label(&self, argument: &Option<aim::Expression>) -> &'static str {
        let Some(expression) = argument else {
            return "return-void";
        };
        match expression {
            aim::Expression::Numeric(_) => "return-immediate",
            aim::Expression::Boolean(_) => "return-boolean",
            aim::Expression::Null(_) => "return-null",
            aim::Expression::Identifier(reference) => match self.lookup(&reference.name) {
                Some(register) if register >= self.num_args => "return-local",
                _ => "return-parameter",
            },
            aim::Expression::Binary(_) => "return-binary",
            _ => "return-expression",
        }
    }
}
