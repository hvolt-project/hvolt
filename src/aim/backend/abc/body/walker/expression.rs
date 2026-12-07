use super::*;

/// The registers of one `DestructuringIterator` (`compiler/base/iterators.h:108-133`).
///
/// `closed_`, `method_`, `iterator_` and `nextResult_` are the base `Iterator`'s and are
/// allocated **continuously** (`iterators.h:60-64`): `CallThis(method_, 1)` derives `this` as
/// `method_ + 1`, which is `iterator_`.
struct DestructuringIteratorState {
    closed: u32,
    method: u32,
    iterator: u32,
    next_result: u32,
    done: u32,
    result: u32,
}

/// The catch-table labels of one `DestructuringIteratorContext`
/// (`compiler/core/dynamicContext.h:154-170`).
struct DestructuringContext {
    begin: usize,
    end: usize,
    handler: usize,
    handler_end: usize,
}

/// The property side of a `MEMBER` `LReference`: a `StringView` asks for `stobjbyname`, a
/// register asks for `stobjbyvalue` (`compiler/base/lreference.cpp:36-48`,
/// `compiler/core/pandagen.cpp:481-495`).
enum MemberProperty {
    Named(String),
    Value(u32),
}

/// An `LReference` whose `SetValue` the destructuring state machine calls once per element
/// (`compiler/base/lreference.h:45-70`).
enum DestructuringReference<'a> {
    /// `VAR_OR_GLOBAL`: `StoreVar` / `StoreAccToLexEnv`
    /// (`compiler/core/pandagen.cpp:360-423`, `compiler/base/lexenv.cpp:93-152`).
    Identifier(&'a str),
    /// `MEMBER`: the object register (and a computed key's register) were allocated when the
    /// reference was created, before the iterator stepped (`lreference.cpp:41-48`).
    Member {
        object: u32,
        property: MemberProperty,
    },
    /// `DESTRUCTURING`: a nested array/object pattern. `SetValue` recurses into
    /// `Destructuring::Compile` with the step's result (`lreference.cpp:160-168`).
    Pattern(&'a aim::BindingPattern),
}

impl<'a> Walker<'a> {
    // -- expressions ----------------------------------------------------------

    /// Evaluate one expression. On success the value is in the accumulator.
    pub(super) fn expression(&mut self, expression: &aim::Expression) -> Result<(), &'static str> {
        self.push_span(expr_span(expression));
        let result = self.expression_inner(expression);
        self.pop_span();
        result
    }

    fn expression_inner(&mut self, expression: &aim::Expression) -> Result<(), &'static str> {
        use aim::Expression::*;
        match expression {
            Numeric(literal) => self.number_literal(literal),
            Boolean(literal) => self.emit(
                if literal.value { "ldtrue" } else { "ldfalse" },
                OP_NONE,
                &[],
            ),
            Null(_) => self.emit("ldnull", OP_NONE, &[]),
            // `PandaGen::LoadAccumulatorString` (`compiler/core/pandagen.cpp:728-732`) is
            // `lda.str <string_id>`; it also does the producer's `strings_.insert(str)`.
            String(literal) => self.emit(
                "lda.str",
                OP_ID_16,
                &[Operand::Symbol(IdRef::Text(literal.value.clone()))],
            ),
            // `PandaGen::GetThis` (`compiler/core/pandagen.cpp:350-353`).
            This(_) => self.this_expression(),
            // `MemberExpression::Compile` (`ir/expressions/memberExpression.cpp:54-58`).
            StaticMember(member) => self.static_member(member),
            // `MemberExpression::Compile` (`:54-61`) for a computed property.
            ComputedMember(member) => self.computed_member(member),
            // `CallExpression::Compile` (`ir/expressions/callExpression.cpp:136-238`).
            Call(call) => self.call(call),
            Identifier(reference) => self.identifier(reference),
            // `ImportExpression::Compile` (`ir/expressions/importExpression.cpp:41-43`):
            // the specifier is compiled, then `PandaGen::DynamicImportCall` emits
            // `dynamicimport` (`compiler/core/pandagen.cpp:1952-1955`).
            Import(import) => self.import_expression(import),
            Binary(binary) => self.binary(binary),
            Assignment(assignment) => self.assignment(assignment),
            Logical(logical) => self.logical(logical),
            Conditional(conditional) => self.conditional(conditional),
            Unary(unary) => self.unary(unary),
            Update(update) => self.update_expression(update),
            RegExp(literal) => self.regexp_literal(literal),
            // `SuperExpression::Compile` (`ir/expressions/superExpression.cpp:28-37`):
            // `GetThis`, plus the derived-constructor guard when the expression sits in
            // one. `this_expression` is exactly that pair.
            Super(_) => self.this_expression(),
            // `AwaitExpression::Compile` (`ir/expressions/awaitExpression.cpp:35-46`).
            Await(await_) => self.await_expression(&await_.argument),
            // The producer's parser has no parenthesis node, so a parenthesis is transparent.
            Parenthesized(parenthesized) => self.expression(&parenthesized.expression),
            // `SequenceExpression::Compile`: every element, the last one's value stays.
            Sequence(sequence) => {
                for expression in &sequence.expressions {
                    self.expression(expression)?;
                }
                Ok(())
            }
            // `ChainExpression::Compile` (`ir/expressions/chainExpression.cpp:32-43`).
            Chain(chain) => self.chain(chain),
            // `TemplateLiteral::Compile` (`ir/expressions/templateLiteral.cpp:38-72`).
            Template(template) => self.template_literal(template),
            // `TaggedTemplateExpression::Compile`
            // (`ir/expressions/taggedTemplateExpression.cpp:45-81`): the tag is compiled into a
            // callee register, the quasi builds a template object, and the call takes that
            // object as its first argument.
            TaggedTemplate(tagged) => self.tagged_template(tagged),
            // `TSAsExpression::Compile` (`ir/ts/tsAsExpression.cpp:37-40`): the assertion is
            // erased at run time -- `x as T` compiles to exactly `x`.
            TsAs(assertion) => self.expression(&assertion.expression),
            // `TSNonNullExpression::Compile` (`ir/ts/tsNonNullExpression.cpp:32-35`): the
            // assertion is erased at run time -- `x!` compiles to exactly `x`.
            TsNonNull(non_null) => self.expression(&non_null.expression),
            // `FunctionExpression::Compile` / `ArrowFunctionExpression::Compile`
            // (`ir/expressions/functionExpression.cpp:1687-1690`,
            // `ir/expressions/arrowFunctionExpression.cpp:1734-1737`): both are the same
            // `PandaGen::DefineFunction` call, and the closure's own body is a separate method
            // item compiled by the queue, not by this walk.
            Function(function) => {
                let node = function as *const aim::FunctionExpression as usize;
                self.define_function(&function.params, node)
            }
            Arrow(arrow) => {
                let node = arrow as *const aim::ArrowFunctionExpression as usize;
                self.define_function(&arrow.params, node)
            }
            // `ObjectExpression::Compile` (`ir/expressions/objectExpression.cpp:1437-1453`).
            Object(object) => self.object_literal(object),
            // `ArrayExpression::Compile` (`ir/expressions/arrayExpression.cpp:1636-1642`).
            Array(array) => self.array_literal(array),
            // `ClassExpression::Compile` (`ir/expressions/classExpression.cpp:29-31`) is
            // just `ClassDefinition::Compile`: the class value is the expression's value.
            Class(class) => self.class_value(&class.class),
            // `NewExpression::Compile` (`ir/expressions/newExpression.cpp:36-52`).
            New(new) => self.new_expression(new),
            // `YieldExpression::Compile` (`ir/expressions/yieldExpression.cpp:44-57`).
            Yield(yield_) => self.yield_expression(yield_),
            _ => Err(expression_reason(expression)),
        }
    }

    /// `TaggedTemplateExpression::Compile` (`ir/expressions/taggedTemplateExpression.cpp:45-81`)
    /// together with `Literals::GetTemplateObject` (`compiler/base/literals.cpp:26-79`).
    ///
    /// The producer's order is: one `RegScope`; `callee = AllocReg()`; the tag compiled (a
    /// member tag through `MemberExpression::Compile(pg, thisReg)` with its own `RegScope` and a
    /// `this` register at `callee + 1`, otherwise `tag_->Compile`); `StoreAccumulator(callee)`;
    /// `GetTemplateObject`, whose own `RegScope` allocates `templateArg`, `indexReg`, `rawArr`,
    /// `cookedArr` in that order and **releases them** when it returns; `arg0 = AllocReg()`,
    /// which therefore reuses `templateArg`'s register; one `element->Compile` + `AllocReg` +
    /// `StoreAccumulator` per interpolation; then `CallThis` (member tag, one extra `this`
    /// argument) or `Call` (plain tag).
    ///
    /// The template object is `[raw, cooked]`, and the cooked array's element is `undefined`
    /// when the quasi's escape could not be cooked (`element->EscapeError()`).
    pub(super) fn tagged_template(
        &mut self,
        tagged: &aim::TaggedTemplateExpression,
    ) -> Result<(), &'static str> {
        // `quasis.size() == expressions.size() + 1` is the shape the production guarantees
        // (`parser/expressionParser.cpp:861-911`); `cook_template`/`raw_template` walk them in
        // step, so any other payload has nothing to lower.
        if tagged.quasi.quasis.len() != tagged.quasi.expressions.len() + 1 {
            return Err("template-literal");
        }
        // `compiler::RegScope rs(pg)` (`:47`) and `VReg callee = pg->AllocReg()` (`:48`).
        let base = self.enter();
        let callee = self.alloc()?;
        // `if (tag_->IsMemberExpression())` (`:51`): the member is compiled with an explicit
        // `this` register at `callee + 1` (`compiler/core/pandagen.cpp:1342-1470` derives every
        // call register from the callee's).
        let mut this_reg: Option<u32> = None;
        match &*tagged.tag {
            aim::Expression::ComputedMember(member) => {
                let owner = self.alloc()?;
                if owner != callee + 1 {
                    self.exit(base);
                    return Err("call-registers");
                }
                // `compiler::RegScope mrs(pg)` (`:55`): the key register is released before the
                // template object's registers are handed out.
                let member_scope = self.enter();
                self.compile_object(&member.object, owner)?;
                self.check_nullish(member.optional, owner)?;
                let key = self.computed_key(&member.expression)?;
                self.load_object_by_value(owner, key)?;
                self.exit(member_scope);
                this_reg = Some(owner);
            }
            aim::Expression::StaticMember(member) => {
                let owner = self.alloc()?;
                if owner != callee + 1 {
                    self.exit(base);
                    return Err("call-registers");
                }
                self.compile_object(&member.object, owner)?;
                self.check_nullish(member.optional, owner)?;
                if matches!(&*member.object, aim::Expression::Super(_)) {
                    self.load_super_property(owner, &member.property)?;
                } else {
                    self.load_object_property(owner, &member.property)?;
                }
                this_reg = Some(owner);
            }
            tag => self.expression(tag)?,
        }
        // `StoreAccumulator(this, callee)` (`:61`): the tag value waits in the callee register.
        self.emit("sta", OP_V_8, &[Operand::Reg(callee)])?;
        // `Literals::GetTemplateObject` (`compiler/base/literals.cpp:28-32`): its own
        // `RegScope`, then `templateArg`, `indexReg`, `rawArr`, `cookedArr` in that order.
        let template_scope = self.enter();
        let template_arg = self.alloc()?;
        let index_reg = self.alloc()?;
        let raw_arr = self.alloc()?;
        let cooked_arr = self.alloc()?;
        // `CreateEmptyArray` twice, each stored (`:36-40`).
        self.emit("createemptyarray", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(raw_arr)])?;
        self.emit("createemptyarray", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(cooked_arr)])?;
        for (element, quasi) in tagged.quasi.quasis.iter().enumerate() {
            // `LoadAccumulatorInt(element, elemIndex)` then `StoreAccumulator(indexReg)`
            // (`:45-46`).
            self.emit("ldai", OP_IMM_32, &[Operand::Imm(element as i64)])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(index_reg)])?;
            // `LoadAccumulatorString(element->Raw())` then `DefineFieldByValue(rawArr)` (`:48-49`).
            self.emit(
                "lda.str",
                OP_ID_16,
                &[Operand::Symbol(IdRef::Text(raw_template(quasi)))],
            )?;
            self.define_field_by_value(index_reg, raw_arr)?;
            // `Generate ldundefined when element is escape error`; otherwise the cooked text
            // (`:50-56`).
            match cook_template(quasi) {
                Some(cooked) => self.load_string(&cooked)?,
                None => self.emit("ldundefined", OP_NONE, &[])?,
            }
            self.define_field_by_value(index_reg, cooked_arr)?;
        }
        // The template object itself: a fresh array, then `[0] = rawArr` and `[1] = cookedArr`
        // (`:61-76`).
        self.emit("createemptyarray", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(template_arg)])?;
        for (element, array) in [(0i64, raw_arr), (1i64, cooked_arr)] {
            self.emit("ldai", OP_IMM_32, &[Operand::Imm(element)])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(index_reg)])?;
            self.emit("lda", OP_V_8, &[Operand::Reg(array)])?;
            self.define_field_by_value(index_reg, template_arg)?;
        }
        // `pg->GetTemplateObject(lit, templateArg)` (`compiler/core/pandagen.cpp:1651-1655`):
        // `lda <templateArg>` then `gettemplateobject <ic-slot>`.
        self.emit("lda", OP_V_8, &[Operand::Reg(template_arg)])?;
        self.emit("gettemplateobject", OP_IMM_8, &[Operand::Imm(0)])?;
        // `RegScope::~RegScope` hands the four registers back, so the template object's own
        // register (`VReg arg0 = pg->AllocReg()`, `:64`) is `templateArg` again.
        self.exit(template_scope);
        let template_object = self.alloc()?;
        if template_object != template_arg {
            self.exit(base);
            return Err("call-registers");
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(template_object)])?;
        let mut arguments = vec![template_object];
        // `element->Compile(pg)` then `VReg arg = pg->AllocReg()` then `StoreAccumulator`
        // (`:67-71`): the register is taken **after** the interpolation's own temporaries are
        // released.
        for expression in &tagged.quasi.expressions {
            self.expression(expression)?;
            let register = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            arguments.push(register);
        }
        // The instruction names the registers from the callee's: `this` at `callee + 1`, the
        // arguments from `this + 1` (a plain call from `callee + 1`).
        let first = match this_reg {
            Some(this) => this + 1,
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
        // `PandaGen::Call`/`CallThis` load the callee first (`compiler/core/pandagen.cpp:1344`,
        // `:1425`), and `TaggedTemplateExpression::Compile` adds the template object to the
        // argument count, so a member tag passes one extra `this` (`:73-80`).
        self.emit("lda", OP_V_8, &[Operand::Reg(callee)])?;
        match this_reg {
            Some(this) => self.call_this_unnamed(this, &arguments)?,
            None => self.call_plain(&arguments)?,
        }
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::DefineFieldByValue` (`compiler/core/pandagen.cpp:654-657`): the value is in
    /// the accumulator, `callruntime.definefieldbyvalue <ic-slot>, v<property>, v<object>`
    /// stores it.
    pub(super) fn define_field_by_value(
        &mut self,
        property: u32,
        object: u32,
    ) -> Result<(), &'static str> {
        self.emit(
            "callruntime.definefieldbyvalue",
            OP_PREF_IMM_8_V1_8_V2_8,
            &[
                Operand::Imm(0),
                Operand::Reg(property),
                Operand::Reg(object),
            ],
        )
    }

    /// `ImportExpression::Compile` (`ir/expressions/importExpression.cpp:41-43`):
    /// `source_->Compile(pg)` followed by `pg->DynamicImportCall(this)`.
    ///
    /// `PandaGen::DynamicImportCall` (`compiler/core/pandagen.cpp:1952-1955`) is
    /// `ra_.Emit<Dynamicimport>(node)`. `dynamicimport` is an `op_none` encoding with
    /// `acc: inout:top` (`isa.yaml`, opcode `0xbd`): it takes the specifier from the
    /// accumulator and leaves the promise there, so it has no operand of its own and the
    /// module name reaches the string table through the `lda.str` the specifier compiles to
    /// (`StringLiteral::Compile` -> `PandaGen::LoadAccumulatorString`,
    /// `ir/expressions/literals/stringLiteral.cpp:30-33`, `compiler/core/pandagen.cpp:728-732`).
    ///
    /// `importAssertion_` is *not* compiled here: the producer's `Compile` visits only
    /// `source_`, and `Iterate`/`UpdateSelf` are its only readers of the assertion.
    pub(super) fn import_expression(
        &mut self,
        import: &aim::ImportExpression,
    ) -> Result<(), &'static str> {
        self.expression(&import.source)?;
        self.emit("dynamicimport", OP_NONE, &[])
    }

    /// `NumberLiteral::Compile` (`ir/expressions/literals/numberLiteral.cpp:35-46`).
    ///
    /// The producer holds every number as a `double` and picks the form from the value:
    /// `NaN` is `ldnan`, an infinity `ldinfinity`
    /// (`compiler/core/pandagen.cpp:734-742`), a value `Helpers::IsInteger<int32_t>` accepts is
    /// `ldai <int32>` (`PandaGen::LoadAccumulatorInt`, `:739-742`), and every other finite value
    /// is `fldai <f64 bits>` (`PandaGen::LoadAccumulatorFloat`, `:734-737`).
    ///
    /// That `IsInteger` test is why `1.0` is loaded as the integer 1 and not as a double: the
    /// spelling of the literal does not decide the form, the value does.
    pub(super) fn number_literal(
        &mut self,
        literal: &aim::NumericLiteral,
    ) -> Result<(), &'static str> {
        let value = parse_number(&literal.raw).ok_or("numeric-literal")?;
        if value.is_nan() {
            return self.emit("ldnan", OP_NONE, &[]);
        }
        if !value.is_finite() {
            return self.emit("ldinfinity", OP_NONE, &[]);
        }
        match integer_of(value) {
            // The parser spells a negative integer literal as a unary negation of its
            // magnitude (`UnaryExpression` `-` over the positive literal), so the reference
            // emits `ldai <abs>; neg` rather than a signed `ldai` immediate
            // (`fixtures/const-enum-inline` `ConstNeg.N = -1`).
            Some(number) if number < 0 => {
                self.emit("ldai", OP_IMM_32, &[Operand::Imm(i64::from(-number))])?;
                let base = self.enter();
                let operand = self.alloc()?;
                self.emit("sta", OP_V_8, &[Operand::Reg(operand)])?;
                self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
                self.emit("neg", OP_IMM_8, &[Operand::Imm(0)])?;
                self.exit(base);
                Ok(())
            }
            Some(number) => self.emit("ldai", OP_IMM_32, &[Operand::Imm(i64::from(number))]),
            // `Operand::Imm` is written as a little-endian `u64`, which is how the emitter
            // stores a `double` immediate, so the bit pattern is carried through unchanged.
            None => self.emit("fldai", OP_IMM_64, &[Operand::Imm(value.to_bits() as i64)]),
        }
    }

    /// `NewExpression::Compile` (`ir/expressions/newExpression.cpp:36-52`): the callee lands in
    /// one register, each argument in the register allocated *before* it is compiled, and
    /// `PandaGen::NewObject` (`compiler/core/pandagen.cpp:1506-1514`) names the callee's
    /// register as the start of the range with the argument count **plus the callee**.
    pub(super) fn new_expression(&mut self, new: &aim::NewExpression) -> Result<(), &'static str> {
        let base = self.enter();
        let constructor = self.alloc()?;
        self.expression(&new.callee)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(constructor)])?;
        for argument in &new.arguments {
            let register = self.alloc()?;
            self.expression(argument)?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
        }
        if new.arguments.len() > MAX_INT8_COUNT as usize {
            self.exit(base);
            return Err("call-too-many-arguments");
        }
        self.emit(
            "newobjrange",
            OP_IMM1_8_IMM2_8_V_8,
            &[
                Operand::Imm(0),
                Operand::Imm(new.arguments.len() as i64 + 1),
                Operand::Reg(constructor),
            ],
        )?;
        self.exit(base);
        Ok(())
    }

    /// `BinaryExpression::Compile` for the arithmetic and comparison operators.
    ///
    /// `lhs <op> rhs` becomes `lhs; sta temp; rhs; <op> 0x0, temp` — the left operand is
    /// stored even when it already lives in a register, because the instruction reads it from
    /// one (`compiler/core/pandagen.cpp:Binary`).
    /// `await <expr>`: `AwaitExpression::Compile` (`ir/expressions/awaitExpression.cpp:35-46`)
    /// plus `FunctionBuilder::Await` (`compiler/function/functionBuilder.cpp:127-140`) with its
    /// `SuspendResumeExecution` (`:98-107`) and the async arm of `HandleCompletion`
    /// (`:141-180`).
    ///
    /// The two registers are the completion pair the builder allocates first
    /// (`completionType` then `completionValue`), and the argument is compiled **after** them
    /// (`RegScope rs(pg_)` runs before `argument_->Compile`), so the argument's own temporaries
    /// sit above both.
    pub(super) fn await_expression(
        &mut self,
        argument: &aim::Expression,
    ) -> Result<(), &'static str> {
        self.features.await_expression = true;
        if !self.is_async {
            return Err("await");
        }
        let function_object = self.function_object.ok_or("await")?;
        // `AwaitExpression::Compile` runs the argument inside its own `RegScope` and **frees**
        // those registers before `EmitAwait` (`ir/expressions/awaitExpression.cpp:35-46`), so
        // the completion pair below starts at the same register the argument's temporaries
        // used -- the reference reuses `v4`/`v5` for both.
        let argument_scope = self.enter();
        self.expression(argument)?;
        self.exit(argument_scope);
        // `FunctionBuilder::Await` (`compiler/function/functionBuilder.cpp:127-140`): its own
        // `RegScope`, then `completionType` and `completionValue`.
        let base = self.enter();
        let completion_type = self.alloc()?;
        let completion_value = self.alloc()?;
        // `AsyncFunctionBuilder::Await`: `asyncfunctionawaituncaught <funcObj>`.
        self.emit(
            "asyncfunctionawaituncaught",
            OP_V_8,
            &[Operand::Reg(function_object)],
        )?;
        // `SuspendResumeExecution` (`:98-107`): `suspendgenerator`, then `resumeGenerator`
        // (`:108-117`): the generator object, `resumegenerator`, its result into the
        // completion value, the object again, `getresumemode`, and that into the type.
        self.emit("suspendgenerator", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("resumegenerator", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(completion_value)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("getresumemode", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(completion_type)])?;
        // `HandleCompletion`'s async arm (`:141-180`): `.throw(value)` when the resume mode is
        // `ResumeMode::THROW` (`functionBuilder.h:32-36`, `THROW = 1`), then the value itself.
        let not_throw = self.label();
        self.emit("ldai", OP_IMM_32, &[Operand::Imm(1)])?;
        self.emit(
            "eq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(completion_type)],
        )?;
        self.emit("jeqz", OP_IMM_8, &[Operand::Label(not_throw)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(completion_value)])?;
        self.emit("throw", OP_PREF_NONE, &[])?;
        self.place(not_throw);
        self.emit("lda", OP_V_8, &[Operand::Reg(completion_value)])?;
        self.exit(base);
        Ok(())
    }

    pub(super) fn binary(&mut self, binary: &aim::BinaryExpression) -> Result<(), &'static str> {
        let Some(opcode) = binary_opcode(&binary.operator) else {
            return Err("binary");
        };
        let base = self.enter();
        let lhs = self.alloc()?;
        self.expression(&binary.left)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
        self.expression(&binary.right)?;
        self.emit(opcode, OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(lhs)])?;
        self.exit(base);
        Ok(())
    }

    /// `AssignmentExpression::Compile` for an identifier target and an arithmetic operator.
    ///
    /// `x = <expr>` is just the expression and a store; `x += <expr>` reads `x` into a
    /// temporary first (`lref.GetValue()`), evaluates the right side, applies the binary
    /// instruction and stores the result. A `const` target is refused: the producer emits
    /// `throwconstassignment`, which needs a string id.
    /// `VirtualStoreVar::Expand` for a `LexicalBound()` local -- `ExpandStoreLexVar`
    /// (`compiler/base/lexenv.cpp:93-152`).
    ///
    /// A `let`/`const`/`class` binding is **read** before it is stored, and that load is where
    /// the TDZ check (and, for a `const`, `throwconstassignment`) comes from; the value being
    /// stored waits in a register across it (`:100-112`). The store itself is
    /// `StoreLexicalVar(node, 0, slot, local)`, whose own `RegScope` reuses the register the
    /// pre-read's scope just released (`compiler/core/pandagen.cpp:2090-2102`).
    /// `StoreVar`'s `IsModuleVariable()` arm for an **assignment**
    /// (`isDeclaration == false`, `compiler/core/pandagen.cpp:404-423`): a `let`/`class` binding
    /// is pre-read through its own `RegScope` -- which raises `throw.undefinedifholewithname`
    /// when the slot is still a hole -- before the store.
    pub(super) fn module_variable_assignment(
        &mut self,
        assignment: &aim::AssignmentExpression,
        name: &str,
        index: u32,
        check_hole: bool,
    ) -> Result<(), &'static str> {
        if assignment.operator != "=" {
            return Err("assignment");
        }
        let base = self.enter();
        self.expression(&assignment.right)?;
        if check_hole {
            let outer = self.enter();
            let value = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
            self.load_local_module_var(index)?;
            self.emit(
                "throw.undefinedifholewithname",
                OP_PREF_ID_16,
                &[Operand::Symbol(IdRef::Text(String::from(name)))],
            )?;
            self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
            self.exit(outer);
        }
        self.store_module_var(index)?;
        self.exit(base);
        Ok(())
    }

    /// `ExpandStoreLexVar` with `isDecl == false` (`compiler/base/lexenv.cpp:80-101`): the
    /// pre-read a module variable gets, then `StoreLexicalVar`'s value register and store.
    pub(super) fn module_lexical_assignment(
        &mut self,
        assignment: &aim::AssignmentExpression,
        name: &str,
        slot: u32,
        check_hole: bool,
    ) -> Result<(), &'static str> {
        if assignment.operator != "=" {
            return Err("assignment");
        }
        let base = self.enter();
        self.expression(&assignment.right)?;
        if check_hole {
            // `ExpandStoreLexVar`'s pre-read runs in a `RegScope` that **ends before** the
            // store is issued (`compiler/base/lexenv.cpp:80-101`), so the store's own value
            // register is numbered from the same base and reuses this one.
            let outer = self.enter();
            let value = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
            self.lex_load(name, self.module_level, slot, true)?;
            self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
            self.exit(outer);
        }
        self.store_lexical_slot(self.module_level, slot)?;
        self.exit(base);
        Ok(())
    }

    /// `StoreLexicalVar(node, level, slot, local)` (`compiler/core/pandagen.cpp:2090-2102`): a
    /// `RegScope`, one register for the value, then the store; the accumulator still holds the
    /// stored value afterwards.
    pub(super) fn store_lexical_slot(&mut self, level: u32, slot: u32) -> Result<(), &'static str> {
        let base = self.enter();
        let value = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
        self.lex_var(true, level, slot)?;
        self.exit(base);
        Ok(())
    }

    pub(super) fn lexical_assignment(
        &mut self,
        assignment: &aim::AssignmentExpression,
        name: &str,
        level: u32,
        slot: u32,
        check_hole: bool,
    ) -> Result<(), &'static str> {
        let base = self.enter();
        let mut opcode = None;
        let mut left = None;
        if assignment.operator != "=" {
            let Some(operator) = assignment.operator.strip_suffix('=') else {
                self.exit(base);
                return Err("assignment");
            };
            let Some(found) = binary_opcode(operator) else {
                self.exit(base);
                return Err("assignment");
            };
            opcode = Some(found);
            // `LReference::Compile` reads the old value: an ordinary `ExpandLoadLexVar`, TDZ
            // check included.
            let register = self.alloc()?;
            self.lex_load(name, level, slot, check_hole)?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            left = Some(register);
        }
        self.expression(&assignment.right)?;
        if let (Some(opcode), Some(register)) = (opcode, left) {
            self.emit(
                opcode,
                OP_IMM_8_V_8,
                &[Operand::Imm(0), Operand::Reg(register)],
            )?;
        }
        if check_hole {
            let inner = self.enter();
            let value = self.alloc()?;
            self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
            self.lex_load(name, level, slot, true)?;
            self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
            self.exit(inner);
        }
        self.store_slot(level, slot)?;
        self.exit(base);
        Ok(())
    }

    pub(super) fn assignment(
        &mut self,
        assignment: &aim::AssignmentExpression,
    ) -> Result<(), &'static str> {
        let target = match &assignment.left {
            aim::AssignmentTarget::Expression(target) => target,
            // `AssignmentExpression::CompilePattern`
            // (`ir/expressions/assignmentExpression.cpp:157-163`): a pattern left side is a
            // `DESTRUCTURING` reference, so the right side's value is destructured instead
            // of stored into one place.
            aim::AssignmentTarget::Pattern(pattern) => {
                return self.assignment_pattern(assignment, pattern);
            }
        };
        match &**target {
            aim::Expression::StaticMember(member) => {
                return self.member_assignment(assignment, member);
            }
            aim::Expression::ComputedMember(member) => {
                return self.computed_member_assignment(assignment, member);
            }
            _ => {}
        }
        let aim::Expression::Identifier(reference) = &**target else {
            return Err("assignment-target");
        };
        if let Some((slot, check_hole)) =
            self.own_slot_at(&reference.name, Some(reference.span.start))
        {
            // A `const` still refuses here: `ExpandStoreLexVar` would emit
            // `throwconstassignment`, which this walker does not lower, and a body must not
            // come out half-right (`compiler/base/lexenv.cpp:100-112`).
            if !self
                .own_assignable
                .get(&reference.name)
                .copied()
                .unwrap_or(true)
            {
                return Err("const-assignment");
            }
            return self.lexical_assignment(assignment, &reference.name, 0, slot, check_hole);
        }
        // `ExpandStoreLexVar`'s sendable arm (`compiler/base/lexenv.cpp:100-116`): the
        // const-assignment guard runs first for a `let`/`const`/`class`, then
        // `StoreSendableVar(node, sendableLevel, LexIdx())` with no value register.
        if let Some((slot, check_hole)) = self.sendable_slot_of(&reference.name) {
            if assignment.operator != "=" {
                return Err("assignment");
            }
            if check_hole {
                return Err("identifier");
            }
            self.expression(&assignment.right)?;
            return self.sendable_var(true, 0, slot);
        }
        // `StoreVar`'s `IsModuleVariable()` arm (`compiler/core/pandagen.cpp:404-423`): an
        // assignment to a top-level `export` binding pre-reads it before the store, while the
        // declaration store above only writes.
        if let Some((index, check_hole)) = self.local_module_vars.get(&reference.name).copied() {
            return self.module_variable_assignment(assignment, &reference.name, index, check_hole);
        }
        // The same shape for a module-scope binding the binder put in the module env: a
        // captured `let`/`const`/`class` (`ExpandStoreLexVar`, `compiler/base/lexenv.cpp:80-101`).
        if let Some((slot, check_hole)) = self.module_slot_of(&reference.name) {
            return self.module_lexical_assignment(assignment, &reference.name, slot, check_hole);
        }
        // `StoreAccToLexEnv` on a binding of an **enclosing** function scope: the variable is
        // `LexicalBound()` there and this body reaches it through its env chain, so the store
        // is `StoreLexicalVar(node, level, slot, local)` with the level `Scope::Find` returned
        // (`compiler/base/lexenv.cpp:100-152`, `compiler/core/pandagen.cpp:360-392`). Only a
        // parameter, `var` or `function` binding is taken: a `let`/`const`/`class` one needs
        // the `throw.undefinedifholewithname`/`throwconstassignment` guards this walker does
        // not lower, so it still refuses whole.
        if let Some((level, slot, check_hole)) = self.captured(&reference.name) {
            if check_hole {
                return Err("identifier");
            }
            return self.lexical_assignment(assignment, &reference.name, level, slot, check_hole);
        }
        let (register, assignable) = self.binding(&reference.name).ok_or("identifier")?;
        if !assignable {
            return Err("const-assignment");
        }
        let base = self.enter();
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
            let lhs = self.alloc()?;
            self.emit("lda", OP_V_8, &[Operand::Reg(register)])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
            self.expression(&assignment.right)?;
            self.emit(opcode, OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(lhs)])?;
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
        self.exit(base);
        Ok(())
    }

    /// `BinaryExpression::CompileLogical`: the left value survives in a register, the branch
    /// decides whether the right one is evaluated at all.
    pub(super) fn logical(&mut self, logical: &aim::LogicalExpression) -> Result<(), &'static str> {
        self.features.logical = true;
        let skip_right = self.label();
        let end = self.label();
        let base = self.enter();
        let lhs = self.alloc()?;
        self.expression(&logical.left)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
        match logical.operator.as_str() {
            "&&" => self.branch_if_false(skip_right)?,
            "||" => self.branch_if_true(skip_right)?,
            // `BinaryExpression::CompileLogical` (`ir/expressions/binaryExpression.cpp:57-66`):
            // a nullish left branch goes to a label of its own, an `undefined` left branch skips
            // the right side; the label is placed right before the right side is compiled.
            "??" => {
                let nullish = self.label();
                self.branch_if_strict_null(nullish)?;
                self.emit("lda", OP_V_8, &[Operand::Reg(lhs)])?;
                self.branch_if_strict_not_undefined(skip_right)?;
                self.place(nullish);
            }
            _ => {
                self.exit(base);
                return Err("logical");
            }
        }
        self.expression(&logical.right)?;
        self.branch(end)?;
        self.place(skip_right);
        self.emit("lda", OP_V_8, &[Operand::Reg(lhs)])?;
        self.place(end);
        self.exit(base);
        Ok(())
    }

    /// `ConditionalExpression::Compile`.
    pub(super) fn conditional(
        &mut self,
        conditional: &aim::ConditionalExpression,
    ) -> Result<(), &'static str> {
        self.features.conditional = true;
        let false_label = self.label();
        let end = self.label();
        self.condition(&conditional.test, false_label)?;
        self.expression(&conditional.consequent)?;
        self.branch(end)?;
        self.place(false_label);
        self.expression(&conditional.alternate)?;
        self.place(end);
        Ok(())
    }

    /// `UnaryExpression::Compile`.
    ///
    /// The producer always stores the operand to a fresh register before the operation
    /// (`compiler/core/pandagen.cpp:Unary`), even for `!`, whose sequence reads the
    /// accumulator — the store is what fixes the frame size.
    pub(super) fn unary(&mut self, unary: &aim::UnaryExpression) -> Result<(), &'static str> {
        // `typeof` is the one unary operator with its own arm before the default one
        // (`ir/expressions/unaryExpression.cpp:73-104`): it loads the operand through
        // `LoadVar` and emits `typeof` with no temporary register.
        if unary.operator == "typeof" {
            return self.typeof_expression(&unary.argument);
        }
        self.expression(&unary.argument)?;
        let base = self.enter();
        let operand = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(operand)])?;
        match unary.operator.as_str() {
            "!" => self.negate()?,
            "-" => {
                self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
                self.emit("neg", OP_IMM_8, &[Operand::Imm(0)])?;
            }
            "+" => {
                self.emit("tonumber", OP_IMM_8, &[Operand::Imm(0)])?;
            }
            "~" => {
                self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
                self.emit("not", OP_IMM_8, &[Operand::Imm(0)])?;
            }
            _ => {
                self.exit(base);
                return Err("unary");
            }
        }
        self.exit(base);
        Ok(())
    }

    /// `UnaryExpression::Compile`'s `typeof` arm (`ir/expressions/unaryExpression.cpp:73-104`):
    /// a resolvable name is loaded as a variable, anything else is compiled normally, and
    /// `PandaGen::TypeOf` (`compiler/core/pandagen.cpp:1532-1535`) closes with `typeof`.
    pub(super) fn typeof_expression(
        &mut self,
        argument: &aim::Expression,
    ) -> Result<(), &'static str> {
        match argument {
            aim::Expression::Identifier(reference) => {
                // The producer's arm is `pg->LoadVar(ident, res)` (`:86`), i.e. the full
                // resolution this walker keeps in `load_binding` -- a register, a lexical
                // slot, or a module variable (`ldexternalmodulevar`/`ldlocalmodulevar`).
                if !self.load_binding(&reference.name)? {
                    return Err("typeof");
                }
            }
            // The producer's other arms need the global-object load or the debugger path,
            // neither of which this walker models, so a compound operand is compiled as an
            // ordinary expression only when it is one it already lowers.
            _ => self.expression(argument)?,
        }
        self.emit("typeof", OP_IMM_8, &[Operand::Imm(0)])
    }

    /// `UpdateExpression::Compile` (`ir/expressions/updateExpression.cpp:38-55`).
    ///
    /// `LReference::CreateLRef` for a plain identifier is a `VAR_OR_GLOBAL` reference: the
    /// value comes from `LoadVar` and goes back through `StoreVar`. Only the register arm is
    /// modelled -- the shape `for (...; i++)` compiles -- and every other binding form refuses,
    /// so a body never comes out half-right.
    pub(super) fn update_expression(
        &mut self,
        update: &aim::UpdateExpression,
    ) -> Result<(), &'static str> {
        let aim::Expression::Identifier(reference) = &*update.argument else {
            return Err("update");
        };
        let Some(register) = self.lookup(&reference.name) else {
            return Err("update");
        };
        let base = self.enter();
        // `operandReg = pg->AllocReg()` and `lref.GetValue()` (`:40-44`).
        let operand = self.alloc()?;
        self.emit("lda", OP_V_8, &[Operand::Reg(register)])?;
        if !update.prefix {
            // `StoreAccumulator(operandReg); ToNumeric(operandReg)` (`:46-49`):
            // `ToNumeric` is `LoadAccumulator(arg); tonumeric 0` (`pandagen.cpp:1571-1575`).
            self.emit("sta", OP_V_8, &[Operand::Reg(operand)])?;
            self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
            self.emit("tonumeric", OP_IMM_8, &[Operand::Imm(0)])?;
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(operand)])?;
        // `PandaGen::Unary(this, operator_, operandReg)` (`:51`).
        self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
        match update.operator.as_str() {
            "++" => self.emit("inc", OP_IMM_8, &[Operand::Imm(0)])?,
            "--" => self.emit("dec", OP_IMM_8, &[Operand::Imm(0)])?,
            _ => {
                self.exit(base);
                return Err("update");
            }
        }
        // `lref.SetValue()` then the postfix `LoadAccumulator(operandReg)` (`:53-56`).
        self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
        if !update.prefix {
            self.emit("lda", OP_V_8, &[Operand::Reg(operand)])?;
        }
        self.exit(base);
        Ok(())
    }

    /// `RegExpLiteral::Compile` (`ir/expressions/literals/regExpLiteral.cpp:30-52`): the
    /// literal is a `new RegExp(pattern[, flags])` construction. AIM keeps the source spelling
    /// `/pattern/flags` in [`aim::RegExpLiteral::raw`], so the two strings are split back out.
    pub(super) fn regexp_literal(
        &mut self,
        literal: &aim::RegExpLiteral,
    ) -> Result<(), &'static str> {
        let Some((pattern, flags)) = regexp_parts(&literal.raw) else {
            return Err("regexp-literal");
        };
        let base = self.enter();
        let ctor = self.alloc()?;
        let value = self.alloc()?;
        self.emit(
            "tryldglobalbyname",
            OP_IMM_8_ID_16,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Text("RegExp".to_string())),
            ],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(ctor)])?;
        self.emit(
            "lda.str",
            OP_ID_16,
            &[Operand::Symbol(IdRef::Text(pattern.to_string()))],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
        let mut count = 2;
        if !flags.is_empty() {
            let flag = self.alloc()?;
            self.emit(
                "lda.str",
                OP_ID_16,
                &[Operand::Symbol(IdRef::Text(flags.to_string()))],
            )?;
            self.emit("sta", OP_V_8, &[Operand::Reg(flag)])?;
            count = 3;
        }
        self.emit(
            "newobjrange",
            OP_IMM1_8_IMM2_8_V_8,
            &[Operand::Imm(0), Operand::Imm(count), Operand::Reg(ctor)],
        )?;
        self.exit(base);
        Ok(())
    }

    // -- destructuring assignment (CompilePattern) ----------------------------

    /// `AssignmentExpression::CompilePattern` (`ir/expressions/assignmentExpression.cpp:157-163`):
    /// a pattern on the left gives `LReference::CreateLRef` a `DESTRUCTURING` reference, whose
    /// `SetValue` hands the right side's value to `Destructuring::Compile`
    /// (`compiler/base/lreference.cpp:160-168`, `compiler/base/destructuring.cpp:245-260`).
    ///
    /// The reference emits nothing for an array/object pattern (`LReference::LReference` only
    /// works for `MEMBER`, `lreference.cpp:33-39`), so the right side runs first and the
    /// accumulator still holds its value when the pattern is compiled.
    fn assignment_pattern(
        &mut self,
        assignment: &aim::AssignmentExpression,
        pattern: &aim::BindingPattern,
    ) -> Result<(), &'static str> {
        // `CompilePattern` is the substitution arm; a compound operator compiles through
        // `AssignmentExpression::Compile` (`:108-155`), which has no pattern reference kind.
        if assignment.operator != "=" {
            return Err("assignment-pattern");
        }
        self.expression(&assignment.right)?;
        self.destructuring(pattern)
    }

    /// `Destructuring::Compile` (`compiler/base/destructuring.cpp:245-260`).
    fn destructuring(&mut self, pattern: &aim::BindingPattern) -> Result<(), &'static str> {
        // `RegScope rs(pg); VReg rhs = pg->AllocReg(); pg->StoreAccumulator(pattern, rhs);`
        // (`:247-249`).
        let base = self.enter();
        let rhs = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(rhs)])?;
        match pattern {
            aim::BindingPattern::Array(array) => self.destructuring_array(array)?,
            // `GenObject` (`:179-243`) is the other arm of `Compile`: it needs
            // `createobjectwithexcludedkeys` for a rest property and a computed-key store the
            // `ObjectBinding` shape does not carry, so the whole body refuses instead of
            // emitting a partial object pattern.
            aim::BindingPattern::Object(_) => {
                self.exit(base);
                return Err("destructuring-object");
            }
            _ => {
                self.exit(base);
                return Err("destructuring-pattern");
            }
        }
        // `pg->LoadAccumulator(pattern, rhs)` (`:259`): the expression's value is the right
        // side's value.
        self.emit("lda", OP_V_8, &[Operand::Reg(rhs)])?;
        self.exit(base);
        Ok(())
    }

    /// `GenArray` (`compiler/base/destructuring.cpp:60-120`).
    fn destructuring_array(&mut self, array: &aim::ArrayBinding) -> Result<(), &'static str> {
        // `DestructuringIterator iterator(pg, array)` (`:62`).
        let iterator = self.destructuring_iterator()?;
        // `if (array->Elements().empty()) { iterator.Close(false); return; }` (`:64-67`).
        // in AIM the trailing rest is not an element, so "empty" means no element and no rest.
        if array.elements.is_empty() && array.rest.is_none() {
            self.iterator_close(&iterator, false)?;
            return Ok(());
        }
        // `DestructuringIteratorContext dstrCtx(pg, iterator)` (`:78`).
        let context = self.destructuring_iterator_context();
        self.place(context.begin);
        // `for (const auto *element : array->Elements()) { RegScope ers(pg); ... }` (`:80-118`).
        for element in &array.elements {
            let scope = self.enter();
            let outcome = match element {
                // `if (element->IsOmittedExpression()) { iterator.Step(); continue; }`
                // (`:87-91`).
                None => self.iterator_step(&iterator, None),
                Some(pattern) => self.destructuring_element(pattern, &iterator),
            };
            self.exit(scope);
            outcome?;
        }
        // A rest element is the source's trailing `SpreadElement`, compiled by
        // `GenRestElement` (`:32-58`) inside the same per-element `RegScope` (`:83-86`).
        if let Some(name) = &array.rest {
            let scope = self.enter();
            let outcome = self.destructuring_rest(name, &iterator);
            self.exit(scope);
            outcome?;
        }
        // The context's destructor runs after the loop (`dynamicContext.cpp:163-194`).
        self.destructuring_iterator_context_end(&iterator, &context)
    }

    /// One element of `GenArray`: an optional default, a reference created **before** the
    /// iterator steps, then `lref.SetValue()` (`compiler/base/destructuring.cpp:93-118`).
    fn destructuring_element(
        &mut self,
        pattern: &aim::BindingPattern,
        iterator: &DestructuringIteratorState,
    ) -> Result<(), &'static str> {
        // `element->IsAssignmentPattern() || element->IsAssignmentExpression()` (`:93-100`):
        // the default wraps the target.
        let (target, init) = match pattern {
            aim::BindingPattern::Assignment(assignment) => {
                (&*assignment.left, Some(&*assignment.right))
            }
            other => (other, None),
        };
        // `LReference::CreateLRef(pg, target, array->IsDeclaration())` (`:102`).
        let reference = self.destructuring_reference(target)?;
        // `iterator.Step()` (`:103`).
        self.iterator_step(iterator, None)?;
        if let Some(init) = init {
            // `:105-116`: the default runs when the stepped value is strictly `undefined`.
            let assign_value = self.label();
            let default_init = self.label();
            self.branch_if_strict_undefined(default_init)?;
            self.emit("lda", OP_V_8, &[Operand::Reg(iterator.result)])?;
            self.branch(assign_value)?;
            self.place(default_init);
            self.expression(init)?;
            self.place(assign_value);
        }
        // `lref.SetValue()` (`:118`).
        self.destructuring_store(&reference)
    }

    /// `GenRestElement` (`compiler/base/destructuring.cpp:32-58`): an accumulating array
    /// filled one `Step` at a time until the iterator is done.
    fn destructuring_rest(
        &mut self,
        name: &str,
        iterator: &DestructuringIteratorState,
    ) -> Result<(), &'static str> {
        // `VReg array = pg->AllocReg(); VReg index = pg->AllocReg();` (`:34-35`).
        let array = self.alloc()?;
        let index = self.alloc()?;
        let next = self.label();
        let done = self.label();
        // `pg->CreateEmptyArray(restElement); pg->StoreAccumulator(restElement, array);`
        // (`:46-47`).
        self.emit("createemptyarray", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(array)])?;
        // `pg->LoadAccumulatorInt(restElement, 0); pg->StoreAccumulator(restElement, index);`
        // (`:50-51`).
        self.emit("ldai", OP_IMM_32, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(index)])?;
        self.place(next);
        // `iterator.Step(done)` (`:56`): the rest variant branches to `done` on completion
        // (`DestructuringRestIterator::OnIterDone`, `compiler/base/iterators.cpp:192-195`).
        self.iterator_step(iterator, Some(done))?;
        // `pg->StoreObjByValue(restElement, array, index);` (`:57`).
        self.store_object_by_value(array, index)?;
        // `LoadAccumulatorInt(1); Binary(PLUS, index); StoreAccumulator(index); Branch(next);`
        // (`:60-63`).
        self.emit("ldai", OP_IMM_32, &[Operand::Imm(1)])?;
        self.emit(
            "add2",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(index)],
        )?;
        self.emit("sta", OP_V_8, &[Operand::Reg(index)])?;
        self.branch(next)?;
        self.place(done);
        // `LoadAccumulator(array); lref.SetValue();` (`:65-66`).
        self.emit("lda", OP_V_8, &[Operand::Reg(array)])?;
        self.destructuring_store_identifier(name)
    }

    /// `Iterator::Iterator` plus `DestructuringIterator::DestructuringIterator`
    /// (`compiler/base/iterators.cpp:27-41`, `:124-130`).
    fn destructuring_iterator(&mut self) -> Result<DestructuringIteratorState, &'static str> {
        // The base `Iterator`'s four registers, in the header's declaration order
        // (`iterators.h:60-64`).
        let closed = self.alloc()?;
        let method = self.alloc()?;
        let iterator = self.alloc()?;
        let next_result = self.alloc()?;
        // `pg_->GetIterator(node); pg_->StoreAccumulator(node, iterator_);`
        // `pg_->LoadObjByName(node_, iterator_, "next"); pg_->StoreAccumulator(node_, method_);`
        // `pg_->StoreConst(node_, closed_, Constant::JS_FALSE);` (`iterators.cpp:33-40`).
        self.emit("getiterator", OP_IMM_8, &[Operand::Imm(0)])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator)])?;
        self.load_object_property(iterator, "next")?;
        self.emit("sta", OP_V_8, &[Operand::Reg(method)])?;
        self.emit("ldfalse", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(closed)])?;
        // `done_(pg->AllocReg()), result_(pg->AllocReg())`, then
        // `StoreConst(done_, JS_FALSE); StoreConst(result_, JS_UNDEFINED);` (`:124-130`).
        let done = self.alloc()?;
        let result = self.alloc()?;
        self.emit("ldfalse", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(done)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(result)])?;
        Ok(DestructuringIteratorState {
            closed,
            method,
            iterator,
            next_result,
            done,
            result,
        })
    }

    /// `DestructuringIteratorContext::DestructuringIteratorContext`
    /// (`compiler/core/dynamicContext.cpp:156-161`): a catch table's four labels.
    fn destructuring_iterator_context(&mut self) -> DestructuringContext {
        DestructuringContext {
            begin: self.label(),
            end: self.label(),
            handler: self.label(),
            handler_end: self.label(),
        }
    }

    /// `DestructuringIteratorContext::~DestructuringIteratorContext`
    /// (`compiler/core/dynamicContext.cpp:163-194`): the normal path closes the iterator once,
    /// the handler closes it through `Close(true)` and rethrows.
    fn destructuring_iterator_context_end(
        &mut self,
        iterator: &DestructuringIteratorState,
        context: &DestructuringContext,
    ) -> Result<(), &'static str> {
        self.place(context.end);
        // `LoadAccumulator(node, iterator.Done()); BranchIfTrue(node, labelSet.CatchEnd());`
        // (`:168-171`).
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.done)])?;
        self.branch_if_true(context.handler_end)?;
        // `iterator_.Close(false); Branch(node, labelSet.CatchEnd());` (`:173-176`).
        self.iterator_close(iterator, false)?;
        self.branch(context.handler_end)?;
        // `Label *end = pg_->AllocLabel();` is allocated after the first close (`:178`).
        let end = self.label();
        self.place(context.handler);
        // `StoreAccumulator(node, iterator.Result()); LoadAccumulator(node, iterator.Done());`
        // `BranchIfTrue(node, end); LoadAccumulator(node, iterator.Result());`
        // `iterator_.Close(true);` (`:180-186`).
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.result)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.done)])?;
        self.branch_if_true(end)?;
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.result)])?;
        self.iterator_close(iterator, true)?;
        // `SetLabel(end); LoadAccumulator(node, iterator.Result()); EmitThrow(node);`
        // `SetLabel(labelSet.CatchEnd());` (`:187-193`).
        self.place(end);
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.result)])?;
        self.emit("throw", OP_PREF_NONE, &[])?;
        self.place(context.handler_end);
        self.try_blocks.push((
            context.begin,
            context.end,
            context.handler,
            context.handler_end,
        ));
        Ok(())
    }

    /// `DestructuringIterator::Step` (`compiler/base/iterators.cpp:132-176`).
    fn iterator_step(
        &mut self,
        iterator: &DestructuringIteratorState,
        done_target: Option<usize>,
    ) -> Result<(), &'static str> {
        // `TryContext tryCtx(pg_)` (four labels), then `normalClose` and `noClose` (`:134-136`).
        let try_begin = self.label();
        let try_end = self.label();
        let catch_begin = self.label();
        let catch_end = self.label();
        let normal_close = self.label();
        let no_close = self.label();
        self.place(try_begin);
        // `JumpIfDone(noClose)` (`:142`, `:206-210`).
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.done)])?;
        self.branch_if_true(no_close)?;
        // `Next()` (`:143`, `:64-75`): `CallMethod()`, the result into `nextResult_`, then
        // `ThrowIfNotObject(nextResult_)`.
        self.iterator_call_method(iterator)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.next_result)])?;
        self.emit(
            "throw.ifnotobject",
            OP_PREF_V_8,
            &[Operand::Reg(iterator.next_result)],
        )?;
        // `Complete()` (`:144`, `:77-80`): `LoadObjByName(nextResult_, "done")`.
        self.load_object_property(iterator.next_result, "done")?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.done)])?;
        // `BranchIfFalse(normalClose)` (`:146`).
        self.branch_if_false(normal_close)?;
        // `StoreConst(done_, TRUE); LoadConst(UNDEFINED); Branch(noClose);` (`:147-150`).
        self.emit("ldtrue", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.done)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.branch(no_close)?;
        self.place(normal_close);
        // `Value(); StoreAccumulator(result_); Branch(CatchEnd);` (`:152-155`).
        self.load_object_property(iterator.next_result, "value")?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.result)])?;
        self.branch(catch_end)?;
        self.place(no_close);
        // `OnIterDone(doneTarget)` (`:156-157`): the base iterator loads `undefined`, the rest
        // variant branches to the accumulating loop's `done` (`:178-195`).
        match done_target {
            None => {
                self.emit("ldundefined", OP_NONE, &[])?;
            }
            Some(target) => self.branch(target)?,
        }
        self.place(try_end);
        self.branch(catch_end)?;
        self.place(catch_begin);
        // `StoreAccumulator(result_); StoreConst(done_, TRUE); LoadAccumulator(result_);`
        // `EmitThrow();` (`:168-174`).
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.result)])?;
        self.emit("ldtrue", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.done)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.result)])?;
        self.emit("throw", OP_PREF_NONE, &[])?;
        self.place(catch_end);
        self.try_blocks
            .push((try_begin, try_end, catch_begin, catch_end));
        Ok(())
    }

    /// `Iterator::CallMethod` (`compiler/base/iterators.cpp:51-54`): `CallThis(method_, 1)`
    /// loads `method_` and calls with `method_ + 1` — the continuously allocated
    /// `iterator_` — as `this` (`compiler/core/pandagen.cpp:1342-1350`).
    fn iterator_call_method(
        &mut self,
        iterator: &DestructuringIteratorState,
    ) -> Result<(), &'static str> {
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.method)])?;
        // The producer derives `this` from `method_ + 1` rather than naming `iterator_`
        // (`pandagen.cpp:1345`); the two are the same register by construction
        // (`iterators.h:60-64`).
        debug_assert_eq!(iterator.method + 1, iterator.iterator);
        self.emit(
            "callthis0",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(iterator.method + 1)],
        )
    }

    /// `Iterator::Close` (`compiler/base/iterators.cpp:87-122`).
    fn iterator_close(
        &mut self,
        iterator: &DestructuringIteratorState,
        abrupt: bool,
    ) -> Result<(), &'static str> {
        // `RegScope rs(pg_); completion, innerResult, innerException; Label *noReturn;`
        // (`:89-94`).
        let base = self.enter();
        let completion = self.alloc()?;
        let inner_result = self.alloc()?;
        let inner_exception = self.alloc()?;
        let no_return = self.label();
        // `StoreAccumulator(completion); LoadAccumulator(closed_); BranchIfTrue(noReturn);`
        // (`:96-99`).
        self.emit("sta", OP_V_8, &[Operand::Reg(completion)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(iterator.closed)])?;
        self.branch_if_true(no_return)?;
        // `StoreConst(closed_, TRUE); StoreConst(innerResult, UNDEFINED);`
        // `StoreConst(innerException, HOLE);` (`:101-103`).
        self.emit("ldtrue", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.closed)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(inner_result)])?;
        self.emit("ldhole", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(inner_exception)])?;
        // `TryContext tryCtx(pg_)` (`:105`) with its `SetLabel(TryBegin)` (`:112`).
        let try_begin = self.label();
        let try_end = self.label();
        let catch_begin = self.label();
        let catch_end = self.label();
        self.place(try_begin);
        // `GetMethod("return")` (`:115`): `LoadObjByName(iterator_, "return")` into `method_`.
        self.load_object_property(iterator.iterator, "return")?;
        self.emit("sta", OP_V_8, &[Operand::Reg(iterator.method)])?;
        // `BranchIfUndefined(noReturn)` (`:118`).
        self.branch_if_undefined(no_return)?;
        // `CallMethod(); StoreAccumulator(innerResult);` (`:120-121`).
        self.iterator_call_method(iterator)?;
        self.emit("sta", OP_V_8, &[Operand::Reg(inner_result)])?;
        self.place(try_end);
        self.branch(catch_end)?;
        self.place(catch_begin);
        self.emit("sta", OP_V_8, &[Operand::Reg(inner_exception)])?;
        self.place(catch_end);
        // `if (abruptCompletion) { LoadAccumulator(completion); EmitThrow(); }`
        // `else { LoadAccumulator(innerException); EmitRethrow(); }` (`:114-164`).
        if abrupt {
            self.emit("lda", OP_V_8, &[Operand::Reg(completion)])?;
            self.emit("throw", OP_PREF_NONE, &[])?;
        } else {
            self.emit("lda", OP_V_8, &[Operand::Reg(inner_exception)])?;
            self.emit_rethrow()?;
        }
        // `LoadAccumulator(innerResult); ThrowIfNotObject(innerResult);` (`:121-122`).
        self.emit("lda", OP_V_8, &[Operand::Reg(inner_result)])?;
        self.emit(
            "throw.ifnotobject",
            OP_PREF_V_8,
            &[Operand::Reg(inner_result)],
        )?;
        // `SetLabel(noReturn); LoadAccumulator(completion);`
        // `if (abruptCompletion) { EmitThrow(); }` (`:124-127`).
        self.place(no_return);
        self.emit("lda", OP_V_8, &[Operand::Reg(completion)])?;
        if abrupt {
            self.emit("throw", OP_PREF_NONE, &[])?;
        }
        self.exit(base);
        self.try_blocks
            .push((try_begin, try_end, catch_begin, catch_end));
        Ok(())
    }

    /// `PandaGen::BranchIfUndefined` (`compiler/core/pandagen.cpp:1141-1149`): a `RegScope`
    /// parks the accumulator, `ldundefined; eq 0x0, tmp; jnez target`.
    fn branch_if_undefined(&mut self, target: usize) -> Result<(), &'static str> {
        let base = self.enter();
        let tmp = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(tmp)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit("eq", OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(tmp)])?;
        self.emit("jnez", OP_IMM_8, &[Operand::Label(target)])?;
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::BranchIfStrictUndefined` (`compiler/core/pandagen.cpp:1151-1158`): the same
    /// shape with `stricteq`.
    fn branch_if_strict_undefined(&mut self, target: usize) -> Result<(), &'static str> {
        let base = self.enter();
        let tmp = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(tmp)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit(
            "stricteq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(tmp)],
        )?;
        self.emit("jnez", OP_IMM_8, &[Operand::Label(target)])?;
        self.exit(base);
        Ok(())
    }

    /// `LReference::CreateLRef` for a destructuring element
    /// (`compiler/base/lreference.cpp:150-205`).
    fn destructuring_reference<'p>(
        &mut self,
        target: &'p aim::BindingPattern,
    ) -> Result<DestructuringReference<'p>, &'static str> {
        match target {
            aim::BindingPattern::Identifier(name) => Ok(DestructuringReference::Identifier(name)),
            aim::BindingPattern::Member(expression) => match &**expression {
                aim::Expression::StaticMember(member) => {
                    if member.optional {
                        return Err("optional-chain");
                    }
                    if matches!(&*member.object, aim::Expression::Super(_)) {
                        return Err("super");
                    }
                    // `LReference::LReference` (`:33-39`): `obj_ = AllocReg()` then
                    // `CompileObject` (compile, store, `?.` guard) and `CompileKey`, which for
                    // an identifier key is a `StringView` and emits nothing
                    // (`ir/expressions/memberExpression.cpp:41-51`).
                    let object = self.alloc()?;
                    self.compile_object(&member.object, object)?;
                    self.check_nullish(member.optional, object)?;
                    Ok(DestructuringReference::Member {
                        object,
                        property: MemberProperty::Named(member.property.clone()),
                    })
                }
                aim::Expression::ComputedMember(member) => {
                    if member.optional {
                        return Err("optional-chain");
                    }
                    if matches!(&*member.object, aim::Expression::Super(_)) {
                        return Err("super");
                    }
                    let object = self.alloc()?;
                    self.compile_object(&member.object, object)?;
                    self.check_nullish(member.optional, object)?;
                    // `ToPropertyKey`'s computed branch (`pandagen.cpp:2237-2260`): the key
                    // register is allocated after the object's.
                    let key = self.computed_key(&member.expression)?;
                    Ok(DestructuringReference::Member {
                        object,
                        property: MemberProperty::Value(key),
                    })
                }
                _ => Err("assignment-target"),
            },
            // A nested pattern is a `DESTRUCTURING` reference: creation emits nothing and
            // `SetValue` compiles the pattern from the step's result
            // (`compiler/base/lreference.cpp:160-168`).
            aim::BindingPattern::Array(_) | aim::BindingPattern::Object(_) => {
                Ok(DestructuringReference::Pattern(target))
            }
            _ => Err("assignment-target"),
        }
    }

    /// `LReference::SetValue` for a destructuring element (`compiler/base/lreference.cpp:95-168`).
    fn destructuring_store(
        &mut self,
        reference: &DestructuringReference<'_>,
    ) -> Result<(), &'static str> {
        match reference {
            DestructuringReference::Identifier(name) => self.destructuring_store_identifier(name),
            DestructuringReference::Member { object, property } => match property {
                MemberProperty::Named(name) => self.store_object_property(*object, name),
                // `StoreObjProperty`'s register arm (`pandagen.cpp:481-486`): the value is
                // already in the accumulator, `stobjbyvalue`.
                MemberProperty::Value(key) => self.store_object_by_value(*object, *key),
            },
            DestructuringReference::Pattern(pattern) => self.destructuring(pattern),
        }
    }

    /// `StoreVar` / `StoreAccToLexEnv` for an assignment target (`isDeclaration == false`),
    /// the shapes the walker's plain assignment already models
    /// (`compiler/core/pandagen.cpp:360-423`, `compiler/base/lexenv.cpp:93-152`).
    fn destructuring_store_identifier(&mut self, name: &str) -> Result<(), &'static str> {
        if let Some((slot, check_hole)) = self.own_slot(name) {
            // `ExpandStoreLexVar(..., isDecl == false)` (`compiler/base/lexenv.cpp:80-101`):
            // the pre-read (TDZ) runs in a scope that ends before the store.
            if !self.own_assignable.get(name).copied().unwrap_or(true) {
                return Err("const-assignment");
            }
            if check_hole {
                let outer = self.enter();
                let value = self.alloc()?;
                self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
                self.lex_load(name, 0, slot, true)?;
                self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
                self.exit(outer);
            }
            return self.store_slot(0, slot);
        }
        if let Some((slot, check_hole)) = self.sendable_slot_of(name) {
            if check_hole {
                return Err("identifier");
            }
            return self.sendable_var(true, 0, slot);
        }
        if let Some((index, check_hole)) = self.local_module_vars.get(name).copied() {
            // `StoreVar`'s module arm (`compiler/core/pandagen.cpp:404-423`): a `let`/`class`
            // export is pre-read with `throw.undefinedifholewithname`.
            if check_hole {
                let outer = self.enter();
                let value = self.alloc()?;
                self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
                self.load_local_module_var(index)?;
                self.emit(
                    "throw.undefinedifholewithname",
                    OP_PREF_ID_16,
                    &[Operand::Symbol(IdRef::Text(String::from(name)))],
                )?;
                self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
                self.exit(outer);
            }
            return self.store_module_var(index);
        }
        if let Some((slot, check_hole)) = self.module_slot_of(name) {
            if check_hole {
                let outer = self.enter();
                let value = self.alloc()?;
                self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
                self.lex_load(name, self.module_level, slot, true)?;
                self.emit("lda", OP_V_8, &[Operand::Reg(value)])?;
                self.exit(outer);
            }
            return self.store_slot(self.module_level, slot);
        }
        if let Some((level, slot, check_hole)) = self.captured(name) {
            if check_hole {
                return Err("identifier");
            }
            return self.store_slot(level, slot);
        }
        let (register, assignable) = self.binding(name).ok_or("identifier")?;
        if !assignable {
            return Err("const-assignment");
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(register)])
    }

    // -- generators -----------------------------------------------------------

    /// `YieldExpression::Compile` (`ir/expressions/yieldExpression.cpp:44-57`) with
    /// `GeneratorFunctionBuilder::Yield`
    /// (`compiler/function/generatorFunctionBuilder.cpp:64-81`).
    pub(super) fn yield_expression(
        &mut self,
        yield_: &aim::YieldExpression,
    ) -> Result<(), &'static str> {
        if !self.is_generator {
            return Err("yield");
        }
        if yield_.delegate {
            // `yield*` is `FunctionBuilder::YieldStar` (`compiler/function/functionBuilder.cpp:181-260`),
            // a delegation loop state machine of its own that this batch does not model.
            // Refusing keeps the whole body out instead of lowering a delegation as a plain
            // `yield`.
            return Err("yield-star");
        }
        // `YieldExpression::Compile` runs inside one `RegScope` (`:46`), and the argument (or
        // `undefined`) is compiled **before** the builder's registers are allocated (`:48-52`).
        let base = self.enter();
        match &yield_.argument {
            Some(argument) => self.expression(argument)?,
            None => self.emit("ldundefined", OP_NONE, &[])?,
        }
        // `GeneratorFunctionBuilder::Yield` (`:64-81`): `value`, `done`, then the completion
        // pair; `StoreAccumulator(value)`, `LoadConst(JS_FALSE)`, `StoreAccumulator(done)`,
        // `CreateIterResultObject(value, done)`.
        let value = self.alloc()?;
        let done = self.alloc()?;
        let completion_type = self.alloc()?;
        let completion_value = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(value)])?;
        self.emit("ldfalse", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(done)])?;
        self.emit(
            "createiterresultobj",
            OP_V1_8_V2_8,
            &[Operand::Reg(value), Operand::Reg(done)],
        )?;
        self.suspend_resume_execution(completion_type, completion_value)?;
        self.handle_completion(completion_type, completion_value)?;
        self.exit(base);
        Ok(())
    }

    /// `FunctionBuilder::SuspendResumeExecution`
    /// (`compiler/function/functionBuilder.cpp:98-117`): `suspendgenerator funcObj_`, then
    /// `resumegenerator` with the object and the resume mode in the completion pair.
    pub(super) fn suspend_resume_execution(
        &mut self,
        completion_type: u32,
        completion_value: u32,
    ) -> Result<(), &'static str> {
        let function_object = self.function_object.ok_or("generator")?;
        self.emit("suspendgenerator", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("resumegenerator", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(completion_value)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(function_object)])?;
        self.emit("getresumemode", OP_NONE, &[])?;
        self.emit("sta", OP_V_8, &[Operand::Reg(completion_type)])?;
        Ok(())
    }

    /// `FunctionBuilder::HandleCompletion`'s generator arm
    /// (`compiler/function/functionBuilder.cpp:141-166`): `ResumeMode::RETURN` returns the
    /// completion value, `ResumeMode::THROW` throws it, and the remaining mode (`NEXT`) leaves
    /// it in the accumulator.
    pub(super) fn handle_completion(
        &mut self,
        completion_type: u32,
        completion_value: u32,
    ) -> Result<(), &'static str> {
        // `.return(value)`: `LoadAccumulatorInt(RETURN)` then
        // `Condition(EQUAL, completionType, notRetLabel)` = `eq` + `jeqz` (`:143-148`).
        self.emit("ldai", OP_IMM_32, &[Operand::Imm(0)])?;
        let not_return = self.label();
        self.emit(
            "eq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(completion_type)],
        )?;
        self.emit("jeqz", OP_IMM_8, &[Operand::Label(not_return)])?;
        // `pg_->ControlFlowChangeReturn()` runs the open contexts' finalizers; the
        // function-level `TryContext` is the one-argument constructor whose `hasFinalizer_` is
        // false (`compiler/core/dynamicContext.h:181-195`), so nothing is emitted here.
        self.emit("lda", OP_V_8, &[Operand::Reg(completion_value)])?;
        self.emit("return", OP_NONE, &[])?;
        self.place(not_return);
        // `.throw(value)` (`:151-156`).
        self.emit("ldai", OP_IMM_32, &[Operand::Imm(1)])?;
        let not_throw = self.label();
        self.emit(
            "eq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(completion_type)],
        )?;
        self.emit("jeqz", OP_IMM_8, &[Operand::Label(not_throw)])?;
        self.emit("lda", OP_V_8, &[Operand::Reg(completion_value)])?;
        self.emit("throw", OP_PREF_NONE, &[])?;
        // `.next(value)` (`:158-161`).
        self.place(not_throw);
        self.emit("lda", OP_V_8, &[Operand::Reg(completion_value)])?;
        Ok(())
    }
}
