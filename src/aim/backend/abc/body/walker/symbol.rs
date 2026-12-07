use super::*;

impl<'a> Walker<'a> {
    // -- symbol-id instructions -----------------------------------------------

    /// `PandaGen::GetThis` (`compiler/core/pandagen.cpp:350-353`) reaches `this` through
    /// `LoadAccFromLexEnv`. It is `binder::Binder::MANDATORY_PARAM_THIS`, and the mandatory
    /// parameters are bound in the order `{4funcObj, 4newTarget, this}`
    /// (`binder/binder.h:192-193`), so it is the last of the three frame registers the
    /// producer reserves in front of the declared parameters.
    pub(super) fn this_expression(&mut self) -> Result<(), &'static str> {
        // An arrow binds no `this` of its own: `this` in it is the enclosing function's
        // binding (`LookupReference(MANDATORY_PARAM_THIS)`, `binder/binder.cpp:1064-1066`),
        // which `GetThis` loads through `LoadAccFromLexEnv` like any other lexical variable
        // (`compiler/core/pandagen.cpp:350-353`). `v2` holds the arrow's own `0this`, which
        // would be `undefined` at run time, so reading the frame is never the answer: the
        // enclosing slot is, and a body without a modelled chain refuses instead.
        if !self.has_this {
            let Some((level, slot, _)) = self.captured("this") else {
                return Err("this");
            };
            // `this` is a mandatory parameter, never a `let`/`const`/`class` binding, so the
            // load carries no TDZ check (`ExpandLoadLexVar`, `compiler/base/lexenv.cpp:38-68`).
            self.lex_load("this", level, slot, false)?;
            // `ThisExpression::Compile` (`ir/expressions/thisExpression.cpp:38-49`) follows
            // **every** `this` load with the guard when
            // `Helpers::GetContainingConstructor` (`util/helpers.cpp:318-335`) walks the node's
            // enclosing functions through arrows only and lands on a constructor whose class
            // has a super. `Captures::build` recorded that fact for this body's frame chain,
            // including the transformer's move boundary
            // (`EnclosingFrame::from_moved_initializer`), so an arrow either stops at the
            // constructor or at its `ClassProperty`.
            if self
                .captures
                .as_ref()
                .is_some_and(|captures| captures.super_guard)
            {
                self.emit(
                    "throw.ifsupernotcorrectcall",
                    OP_PREF_IMM_8,
                    &[Operand::Imm(0)],
                )?;
            }
            return Ok(());
        }
        self.load_this()?;
        // `ThisExpression::Compile` (`ir/expressions/thisExpression.cpp:38-49`): inside a
        // derived constructor every `this` load is followed by the guard, because reading
        // `this` before the `super` call is a runtime error. A `this` written inside a moved
        // instance-property initialiser is the exception: its parent chain still ends at the
        // `ClassProperty`, so `GetContainingConstructor` finds no constructor
        // (`util/helpers.cpp:318-335`, `parser/transformer/transformer.cpp:670-735`).
        if self.constructor == Some(Constructor::Derived) && !self.moved_initializer {
            self.emit(
                "throw.ifsupernotcorrectcall",
                OP_PREF_IMM_8,
                &[Operand::Imm(0)],
            )?;
        }
        Ok(())
    }

    /// The bare `this` load: `PandaGen::GetThis` (`compiler/core/pandagen.cpp:350-353`)
    /// without the derived-constructor guard.
    pub(super) fn load_this(&mut self) -> Result<(), &'static str> {
        // A captured `this` is `LexicalBound()` like any other binding: `GetThis` goes through
        // `LoadAccFromLexEnv` (`compiler/core/pandagen.cpp:350-353`), so the frame register is
        // never written and the env slot is the only readable copy.
        if self.has_this {
            if let Some((slot, _)) = self.own_slot("this") {
                return self.lex_load("this", 0, slot, false);
            }
        }
        self.emit("lda", OP_V_8, &[Operand::Reg(FRAME_ARGS - 1)])
    }

    /// `MemberExpression::CompileObject` (`ir/expressions/memberExpression.cpp:42-47`): the
    /// object is evaluated and parked in `dest`. `CheckNullish` only runs for `?.`, which this
    /// walker still refuses as `optional-chain`.
    /// `ChainExpression::Compile` (`ir/expressions/chainExpression.cpp:32-43`) with
    /// `compiler::OptionalChain` (`compiler/base/optionalChain.cpp:21-34`).
    ///
    /// The chain compiles as its wrapped element; what it adds is **one** label shared by
    /// every `?.` step inside it. `OptionalChain::label_` is allocated by the first
    /// `CheckNullish` and placed by the destructor, i.e. after the element is compiled
    /// (`:30-34`), which is what makes a nullish step leave `undefined` in the accumulator and
    /// skip the rest of the chain.
    pub(super) fn chain(&mut self, chain: &aim::ChainExpression) -> Result<(), &'static str> {
        let previous = self.optional_label.take();
        let result = self.expression(&chain.expression);
        let end = self.optional_label;
        self.optional_label = previous;
        if let Some(label) = end {
            self.place(label);
        }
        result
    }

    /// `OptionalChain::CheckNullish` (`compiler/base/optionalChain.cpp:36-61`), emitted after
    /// the object of a `?.` step has been stored in its register.
    ///
    /// Two `null`/`undefined` tests guard the step, both written as
    /// `LoadConst` + `Condition(.., PUNCTUATOR_NOT_STRICT_EQUAL, obj, nullish)`
    /// (`:47-49`), i.e. `ldnull` / `ldundefined` then `strictnoteq 0x0, obj` and `jeqz`
    /// (`compiler/core/pandagen.cpp:885-927`, `:1130-1133`). A nullish object leaves
    /// `undefined` in the accumulator and jumps to the chain's label (`:52-56`); otherwise the
    /// object is loaded back (`:58-59`).
    pub(super) fn check_nullish(
        &mut self,
        optional: bool,
        object: u32,
    ) -> Result<(), &'static str> {
        if !optional {
            return Ok(());
        }
        let end = match self.optional_label {
            Some(label) => label,
            None => {
                let label = self.label();
                self.optional_label = Some(label);
                label
            }
        };
        let not_nullish = self.label();
        let nullish = self.label();
        for constant in ["ldnull", "ldundefined"] {
            self.emit(constant, OP_NONE, &[])?;
            self.emit(
                "strictnoteq",
                OP_IMM_8_V_8,
                &[Operand::Imm(0), Operand::Reg(object)],
            )?;
            self.emit("jeqz", "op_imm_8", &[Operand::Label(nullish)])?;
        }
        self.branch(not_nullish)?;
        self.place(nullish);
        self.emit("ldundefined", OP_NONE, &[])?;
        self.branch(end)?;
        self.place(not_nullish);
        self.emit("lda", OP_V_8, &[Operand::Reg(object)])
    }

    pub(super) fn compile_object(
        &mut self,
        object: &aim::Expression,
        dest: u32,
    ) -> Result<(), &'static str> {
        self.expression(object)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(dest)])
    }

    /// `PandaGen::LoadObjByName` (`compiler/core/pandagen.cpp:597-601`): the object register is
    /// loaded into the accumulator, then `ldobjbyname <ic-slot>, <name>` reads the property.
    ///
    /// The name is a `StringItem` reference, so the operand is an [`Operand::Symbol`] and the
    /// writer fills the id in once the module's entity-id table exists. The first immediate is
    /// the inline-cache slot [`assign_ic_slots`] gives the instruction.
    /// `PandaGen::Unary(.., PUNCTUATOR_PLUS_PLUS, operand)` (`compiler/core/pandagen.cpp:1875-1878`)
    /// followed by `StoreAccumulator(operand)`: `lda v`, `inc 0`, `sta v`.
    pub(super) fn bump_index(&mut self, register: u32) -> Result<(), &'static str> {
        self.emit("lda", OP_V_8, &[Operand::Reg(register)])?;
        self.emit("inc", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(register)])
    }

    pub(super) fn load_object_property(
        &mut self,
        object: u32,
        name: &str,
    ) -> Result<(), &'static str> {
        self.emit("lda", OP_V_8, &[Operand::Reg(object)])?;
        self.emit(
            "ldobjbyname",
            OP_IMM_8_ID_16,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Text(name.to_string())),
            ],
        )
    }

    /// `PandaGen::LoadSuperProperty`'s `StringView` arm (`compiler/core/pandagen.cpp:2004-2021`):
    /// `LdSuperByName` loads the object and reads the base-class property.
    pub(super) fn load_super_property(
        &mut self,
        object: u32,
        name: &str,
    ) -> Result<(), &'static str> {
        self.emit("lda", OP_V_8, &[Operand::Reg(object)])?;
        self.emit(
            "ldsuperbyname",
            OP_IMM_8_ID_16,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Text(name.to_string())),
            ],
        )
    }

    /// `PandaGen::StoreObjByName` (`compiler/core/pandagen.cpp:604-608`): the value is already
    /// in the accumulator, `stobjbyname <ic-slot>, <name>, <object>` stores it. It also does
    /// the producer's `strings_.insert(prop)`.
    pub(super) fn store_object_property(
        &mut self,
        object: u32,
        name: &str,
    ) -> Result<(), &'static str> {
        self.emit(
            "stobjbyname",
            OP_IMM_8_ID_16_V_8,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Text(name.to_string())),
                Operand::Reg(object),
            ],
        )
    }

    /// `MemberExpression::Compile` (`ir/expressions/memberExpression.cpp:54-61`) for a
    /// non-computed property.
    ///
    /// One `RegScope`, the object in a fresh register, then `CompileKey` — for an identifier
    /// key that is a `StringView`, so it emits nothing — and `LoadObjProperty`, which for a
    /// name operand is `LoadObjByName`.
    pub(super) fn static_member(
        &mut self,
        member: &aim::StaticMemberExpression,
    ) -> Result<(), &'static str> {
        let base = self.enter();
        let object = self.alloc()?;
        self.compile_object(&member.object, object)?;
        // `MemberExpression::CompileObject` (`ir/expressions/memberExpression.cpp:41-46`) guards
        // the step right after the object is stored, before the property is read.
        self.check_nullish(member.optional, object)?;
        // `MemberExpression::Compile` (`ir/expressions/memberExpression.cpp:93-98`): a
        // `super` object goes through `LoadSuperProperty` instead of `LoadObjProperty`.
        if matches!(&*member.object, aim::Expression::Super(_)) {
            self.load_super_property(object, &member.property)?;
        } else {
            self.load_object_property(object, &member.property)?;
        }
        self.exit(base);
        Ok(())
    }

    /// `MemberExpression::Compile` (`ir/expressions/memberExpression.cpp:54-61`) for a
    /// computed property.
    ///
    /// `CompileKey` is `PandaGen::ToPropertyKey` (`compiler/core/pandagen.cpp:2237-2260`), and a
    /// computed key never collapses to a constant: `ToNamedPropertyKey` (`:2197-2235`) returns a
    /// register on its very first branch, `if (isComputed) return res;`. `ToPropertyKey` then
    /// allocates the key register, compiles the key into it (`:2254-2256`) and
    /// `LoadObjProperty` (`:464-479`) takes its `VReg` branch: `LoadAccumulator(key)` then
    /// `LoadObjByValue`, i.e. `lda <key>` + `ldobjbyvalue <ic-slot>, <object>`.
    pub(super) fn computed_member(
        &mut self,
        member: &aim::ComputedMemberExpression,
    ) -> Result<(), &'static str> {
        let base = self.enter();
        let object = self.alloc()?;
        self.compile_object(&member.object, object)?;
        // `MemberExpression::CompileObject` (`:41-46`) guards the step right after the object
        // is stored, before the key is read.
        self.check_nullish(member.optional, object)?;
        let key = self.computed_key(&member.expression)?;
        self.load_object_by_value(object, key)?;
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::ToPropertyKey`'s computed branch (`compiler/core/pandagen.cpp:2246-2259`):
    /// the key register is allocated first, the key expression runs next, and its accumulator
    /// is stored into the register.
    pub(super) fn computed_key(
        &mut self,
        expression: &aim::Expression,
    ) -> Result<u32, &'static str> {
        let key = self.alloc()?;
        self.expression(expression)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(key)])?;
        Ok(key)
    }

    /// `PandaGen::LoadObjByValue` (`compiler/core/pandagen.cpp:634-637`): the key is already in
    /// the accumulator, `ldobjbyvalue <ic-slot>, <object>` reads the property.
    pub(super) fn load_object_by_value(
        &mut self,
        object: u32,
        key: u32,
    ) -> Result<(), &'static str> {
        self.emit("lda", OP_V_8, &[Operand::Reg(key)])?;
        self.emit(
            "ldobjbyvalue",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(object)],
        )
    }

    /// `PandaGen::StoreObjByValue` (`compiler/core/pandagen.cpp:639-642`): the value is already
    /// in the accumulator, `stobjbyvalue <ic-slot>, <object>, <key>` stores it.
    pub(super) fn store_object_by_value(
        &mut self,
        object: u32,
        key: u32,
    ) -> Result<(), &'static str> {
        self.emit(
            "stobjbyvalue",
            OP_IMM_8_V1_8_V2_8,
            &[Operand::Imm(0), Operand::Reg(object), Operand::Reg(key)],
        )
    }

    /// `AssignmentExpression::Compile` (`ir/expressions/assignmentExpression.cpp:108-155`)
    /// with a member `LReference` (`compiler/base/lreference.cpp:36-48`, `:50-92`, `:95-135`).
    ///
    /// The reference's constructor compiles the object *before* the right side runs, so the
    /// object register is the first one allocated; `SetValue` then stores whatever the right
    /// side left in the accumulator. A compound operator reads the property first
    /// (`lref.GetValue()`), keeps it in a register and applies the binary instruction.
    pub(super) fn member_assignment(
        &mut self,
        assignment: &aim::AssignmentExpression,
        member: &aim::StaticMemberExpression,
    ) -> Result<(), &'static str> {
        if member.optional {
            return Err("optional-chain");
        }
        // `LReference::SetValue` has a `StoreSuperProperty` arm of its own
        // (`compiler/base/lreference.cpp:105-108`), which this walker does not model: a
        // `super.x = v` must not come out as `stobjbyname`.
        if matches!(&*member.object, aim::Expression::Super(_)) {
            return Err("super");
        }
        let base = self.enter();
        let object = self.alloc()?;
        self.compile_object(&member.object, object)?;
        if assignment.operator == "=" {
            self.expression(&assignment.right)?;
        } else {
            let Some(operator) = assignment.operator.strip_suffix('=') else {
                self.exit(base);
                return Err("assignment");
            };
            let Some(opcode) = binary_opcode(operator) else {
                self.exit(base);
                return Err("assignment");
            };
            self.load_object_property(object, &member.property)?;
            let lhs = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
            self.expression(&assignment.right)?;
            self.emit(opcode, OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(lhs)])?;
        }
        self.store_object_property(object, &member.property)?;
        self.exit(base);
        Ok(())
    }

    /// `AssignmentExpression::Compile` (`ir/expressions/assignmentExpression.cpp:108-155`)
    /// with a computed-member `LReference` (`compiler/base/lreference.cpp:36-48`, `:95-135`).
    ///
    /// The reference's constructor allocates the object register first and compiles the key
    /// into a second register; both live for the whole assignment because the `RegScope` is the
    /// assignment's (`assignmentExpression.cpp:112`). `SetValue` then stores whatever the right
    /// side left in the accumulator through `StoreObjProperty`'s `VReg` branch (`:481-496`).
    pub(super) fn computed_member_assignment(
        &mut self,
        assignment: &aim::AssignmentExpression,
        member: &aim::ComputedMemberExpression,
    ) -> Result<(), &'static str> {
        if member.optional {
            return Err("optional-chain");
        }
        if matches!(&*member.object, aim::Expression::Super(_)) {
            return Err("super");
        }
        let base = self.enter();
        let object = self.alloc()?;
        self.compile_object(&member.object, object)?;
        let key = self.computed_key(&member.expression)?;
        if assignment.operator == "=" {
            self.expression(&assignment.right)?;
        } else {
            let Some(operator) = assignment.operator.strip_suffix('=') else {
                self.exit(base);
                return Err("assignment");
            };
            let Some(opcode) = binary_opcode(operator) else {
                self.exit(base);
                return Err("assignment");
            };
            self.load_object_by_value(object, key)?;
            let lhs = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
            self.expression(&assignment.right)?;
            self.emit(opcode, OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(lhs)])?;
        }
        self.store_object_by_value(object, key)?;
        self.exit(base);
        Ok(())
    }

    /// `CallExpression::Compile` (`ir/expressions/callExpression.cpp:136-238`).
    ///
    /// `PandaGen::CallThis*` and `PandaGen::Call` derive their registers from the callee's
    /// (`compiler/core/pandagen.cpp:1342-1470`): `this` is `callee + 1`, the first argument
    /// follows `this`, and each further argument is the next register. The producer therefore
    /// allocates the callee, then the `this` register, then one register per argument — each
    /// *after* the argument's own expression, so a nested call hands its temporaries back
    /// first. This walker allocates in the same order and refuses a layout that does not line
    /// up, because the instruction names `callee + 1` rather than the register we chose.
    ///
    /// A member callee goes through `MemberExpression::Compile(pg, thisReg)`: the object lands
    /// in the `this` register, the property value in the accumulator, and
    /// `StoreAccumulator(property, callee)` parks that value in the callee register. Its name
    /// is also the operand of the `*withname` call instruction — the path the producer always
    /// takes when `--enable-callable-name` is on, which the reference build has
    /// (`aot/options.cpp:600`, gated on `targetApiVersion >= FUNCNAME_NOT_CALLABLE_SUPPORTED_API_VERSION`
    /// and the flag, `aot/options.cpp:893-895`).
    pub(super) fn call(&mut self, call: &aim::CallExpression) -> Result<(), &'static str> {
        if call
            .arguments
            .iter()
            .any(|argument| matches!(argument, aim::Argument::Spread(_)))
        {
            return Err("spread");
        }
        let base = self.enter();
        // `CallExpression::Compile` tests the callee before allocating the callee register
        // (`ir/expressions/callExpression.cpp:150-160`): a `super(...)` call has no callee
        // value, only the argument range.
        if matches!(&*call.callee, aim::Expression::Super(_)) {
            let result = self.super_call(&call.arguments);
            self.exit(base);
            return result;
        }
        let callee = self.alloc()?;
        let mut member_call: Option<MemberCall> = None;
        if let aim::Expression::ComputedMember(member) = &*call.callee {
            // The `this` register is the callee's next one (`callExpression.cpp:164-166`),
            // and `MemberExpression::Compile(pg, thisReg)` runs in its own `RegScope`
            // (`:167`: `compiler::RegScope mrs(pg)`), so the key register it allocates is
            // released before the arguments. `isLdName` is false for a computed property
            // (`:169-171`), so the call is the unnamed `callthisN`/`callthisrange`.
            let this_reg = self.alloc()?;
            if this_reg != callee + 1 {
                self.exit(base);
                return Err("call-registers");
            }
            let member_scope = self.enter();
            self.compile_object(&member.object, this_reg)?;
            self.check_nullish(member.optional, this_reg)?;
            let key = self.computed_key(&member.expression)?;
            self.load_object_by_value(this_reg, key)?;
            self.exit(member_scope);
            self.emit("sta", OP_V_8, &[Operand::Reg(callee)])?;
            member_call = Some(MemberCall::Computed(this_reg));
        } else if let aim::Expression::StaticMember(member) = &*call.callee {
            let this_reg = self.alloc()?;
            if this_reg != callee + 1 {
                self.exit(base);
                return Err("call-registers");
            }
            self.compile_object(&member.object, this_reg)?;
            // `MemberExpression::Compile(pg, objReg)` guards its own `?.` inside the `this`
            // register (`ir/expressions/memberExpression.cpp:41-46`, `:54-58`).
            self.check_nullish(member.optional, this_reg)?;
            if matches!(&*member.object, aim::Expression::Super(_)) {
                self.load_super_property(this_reg, &member.property)?;
            } else {
                self.load_object_property(this_reg, &member.property)?;
            }
            self.emit("sta", OP_V_8, &[Operand::Reg(callee)])?;
            member_call = Some(MemberCall::Named(member.property.clone(), this_reg));
        } else {
            self.expression(&call.callee)?;
            self.emit("sta", OP_V_8, &[Operand::Reg(callee)])?;
        }
        // The call's **own** `?.` guards the callee register, after the callee value is
        // stored (`ir/expressions/callExpression.cpp:184-185`).
        self.check_nullish(call.optional, callee)?;
        let arguments = match self.call_arguments(&call.arguments) {
            Ok(arguments) => arguments,
            Err(reason) => {
                self.exit(base);
                return Err(reason);
            }
        };
        // The registers the call instruction will name have to be the ones we allocated:
        // `this` at `callee + 1`, then the arguments from `this + 1` on (plain calls from
        // `callee + 1`).
        let first = match &member_call {
            Some(MemberCall::Named(_, this_reg)) | Some(MemberCall::Computed(this_reg)) => {
                this_reg + 1
            }
            None => callee + 1,
        };
        if arguments
            .iter()
            .enumerate()
            .any(|(index, register)| *register != first + index as u32)
        {
            self.exit(base);
            return Err("call-registers");
        }
        // `LoadAccumulator(node, startReg)`: the callee is loaded right before the call.
        self.emit("lda", OP_V_8, &[Operand::Reg(callee)])?;
        match member_call {
            // `PandaGen::CallThis` (`es2panda/compiler/core/pandagen.cpp:1298`) emits the
            // unnamed `Callthis0/1/2/3/range` for every member call -- the reference product
            // carries no `callthisNwithname` at all (measured: sendable/builder-param-proxy/
            // kit-export-from/create-new-config goldens, 0 withname / all unnamed). The name
            // the property load already carried is not repeated on the call.
            Some(MemberCall::Named(_, this_reg)) | Some(MemberCall::Computed(this_reg)) => {
                self.call_this_unnamed(this_reg, &arguments)
            }
            None => self.call_plain(&arguments),
        }?;
        self.exit(base);
        Ok(())
    }

    /// `CallExpression::CompileSuperCall` (`ir/expressions/callExpression.cpp:89-135`) for a
    /// `super(...)` call written in a derived constructor.
    ///
    /// The argument registers start at `NextReg()` and each argument is stored into the next
    /// one; `PandaGen::SuperCall` (`compiler/core/pandagen.cpp:1462-1481`) then names the first
    /// register and the count. The call's result is the new `this`, which the producer stores,
    /// checks with `throw.ifsupernotcorrectcall 1` (a `this` read before the call is an
    /// error) and installs as the frame's `this` through `SetThis`.
    pub(super) fn super_call(&mut self, arguments: &[aim::Argument]) -> Result<(), &'static str> {
        if self.constructor != Some(Constructor::Derived) {
            return Err("super");
        }
        // `Transformer::GetInsertPosForConstructor` (`parser/transformer/transformer.cpp:645-669`)
        // looks for this call to know where the moved instance-property initialisers go.
        self.saw_super_call = true;
        // `compiler::RegScope paramScope(pg)` (`:91`).
        let base = self.enter();
        let arg_start = if arguments.is_empty() {
            let register = self.alloc()?;
            self.emit("ldundefined", OP_NONE, &[])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            register
        } else {
            // `argStart = pg->NextReg()` (`:97`).
            self.used
        };
        for argument in arguments {
            let aim::Argument::Expression(expression) = argument else {
                self.exit(base);
                return Err("spread");
            };
            self.expression(expression)?;
            let register = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
        }
        if arguments.len() > MAX_INT8_COUNT as usize {
            self.exit(base);
            return Err("call-too-many-arguments");
        }
        self.emit(
            "supercallthisrange",
            OP_IMM1_8_IMM2_8_V_8,
            &[
                Operand::Imm(0),
                Operand::Imm(arguments.len() as i64),
                Operand::Reg(arg_start),
            ],
        )?;
        // The argument scope closes here, so `newThis` reuses the argument registers
        // (`:113`).
        self.exit(base);
        let new_this = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(new_this)])?;
        self.load_this()?;
        self.emit(
            "throw.ifsupernotcorrectcall",
            OP_PREF_IMM_8,
            &[Operand::Imm(1)],
        )?;
        self.emit("lda", OP_V_8, &[Operand::Reg(new_this)])?;
        // `SetThis`: `StoreAccToLexEnv` on the mandatory `this` variable (`:117-118`).
        self.store_this()
    }

    /// One `sta` per argument, each into a register allocated *after* the argument's own
    /// expression (`ir/expressions/callExpression.cpp:204-208`).
    pub(super) fn call_arguments(
        &mut self,
        arguments: &[aim::Argument],
    ) -> Result<Vec<u32>, &'static str> {
        let mut registers = Vec::with_capacity(arguments.len());
        for argument in arguments {
            let aim::Argument::Expression(expression) = argument else {
                return Err("spread");
            };
            self.expression(expression)?;
            let register = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            registers.push(register);
        }
        Ok(registers)
    }

    /// `PandaGen::CallThisWithName` (`compiler/core/pandagen.cpp:1382-1421`): up to three
    /// arguments get their own encoding, the rest the range encoding, whose second immediate
    /// is the argument count.
    pub(super) fn call_this(
        &mut self,
        name: &str,
        this_reg: u32,
        arguments: &[u32],
    ) -> Result<(), &'static str> {
        let symbol = || Operand::Symbol(IdRef::Text(name.to_string()));
        let mut operands = vec![Operand::Imm(0), symbol(), Operand::Reg(this_reg)];
        match arguments {
            [] => self.emit("callthis0withname", OP_IMM_8_ID_16_V_8, &operands),
            [first] => {
                operands.push(Operand::Reg(*first));
                self.emit("callthis1withname", OP_IMM_8_ID_16_V1_8_V2_8, &operands)
            }
            [first, second] => {
                operands.push(Operand::Reg(*first));
                operands.push(Operand::Reg(*second));
                self.emit(
                    "callthis2withname",
                    OP_IMM_8_ID_16_V1_8_V2_8_V3_8,
                    &operands,
                )
            }
            [first, second, third] => {
                operands.push(Operand::Reg(*first));
                operands.push(Operand::Reg(*second));
                operands.push(Operand::Reg(*third));
                self.emit(
                    "callthis3withname",
                    OP_IMM_8_ID_16_V1_8_V2_8_V3_8_V4_8,
                    &operands,
                )
            }
            many => {
                if many.len() > MAX_INT8_COUNT as usize {
                    return Err("call-too-many-arguments");
                }
                self.emit(
                    "callthisrangewithname",
                    OP_IMM1_8_IMM2_8_ID_16_V_8,
                    &[
                        Operand::Imm(0),
                        Operand::Imm(many.len() as i64),
                        symbol(),
                        Operand::Reg(this_reg),
                    ],
                )
            }
        }
    }

    /// `PandaGen::CallThis` (`compiler/core/pandagen.cpp:1360-1421`) for a callee whose
    /// property is not an identifier name.
    ///
    /// The `withname` family is chosen only when `isLdName` holds, i.e. a non-computed member
    /// whose property is an identifier (`ir/expressions/callExpression.cpp:169-171`); a
    /// computed property takes `callthisN` / `callthisrange`, whose operands are the ic-slot,
    /// the callee and the argument registers -- no `string_id`.
    pub(super) fn call_this_unnamed(
        &mut self,
        this_reg: u32,
        arguments: &[u32],
    ) -> Result<(), &'static str> {
        let mut operands = vec![Operand::Imm(0), Operand::Reg(this_reg)];
        match arguments {
            [] => self.emit("callthis0", OP_IMM_8_V_8, &operands),
            [first] => {
                operands.push(Operand::Reg(*first));
                self.emit("callthis1", OP_IMM_8_V1_8_V2_8, &operands)
            }
            [first, second] => {
                operands.push(Operand::Reg(*first));
                operands.push(Operand::Reg(*second));
                self.emit("callthis2", OP_IMM_8_V1_8_V2_8_V3_8, &operands)
            }
            [first, second, third] => {
                operands.push(Operand::Reg(*first));
                operands.push(Operand::Reg(*second));
                operands.push(Operand::Reg(*third));
                self.emit("callthis3", "op_imm_8_v1_8_v2_8_v3_8_v4_8", &operands)
            }
            many => {
                if many.len() > MAX_INT8_COUNT as usize {
                    return Err("call-too-many-arguments");
                }
                self.emit(
                    "callthisrange",
                    OP_IMM1_8_IMM2_8_V_8,
                    &[
                        Operand::Imm(0),
                        Operand::Imm(many.len() as i64),
                        Operand::Reg(this_reg),
                    ],
                )
            }
        }
    }

    /// `PandaGen::Call` (`compiler/core/pandagen.cpp:1423-1457`): the callee is in the
    /// accumulator, the arguments start one register above the callee.
    pub(super) fn call_plain(&mut self, arguments: &[u32]) -> Result<(), &'static str> {
        match arguments {
            [] => self.emit("callarg0", OP_IMM_8, &[Operand::Imm(0)]),
            [first] => self.emit(
                "callarg1",
                OP_IMM_8_V_8,
                &[Operand::Imm(0), Operand::Reg(*first)],
            ),
            [first, second] => self.emit(
                "callargs2",
                OP_IMM_8_V1_8_V2_8,
                &[Operand::Imm(0), Operand::Reg(*first), Operand::Reg(*second)],
            ),
            [first, second, third] => self.emit(
                "callargs3",
                OP_IMM_8_V1_8_V2_8_V3_8,
                &[
                    Operand::Imm(0),
                    Operand::Reg(*first),
                    Operand::Reg(*second),
                    Operand::Reg(*third),
                ],
            ),
            many => {
                if many.len() > MAX_INT8_COUNT as usize {
                    return Err("call-too-many-arguments");
                }
                self.emit(
                    "callrange",
                    OP_IMM1_8_IMM2_8_V_8,
                    &[
                        Operand::Imm(0),
                        Operand::Imm(many.len() as i64),
                        Operand::Reg(many[0]),
                    ],
                )
            }
        }
    }
}
