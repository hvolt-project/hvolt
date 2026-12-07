use super::*;

impl<'a> Walker<'a> {
    // -- literals and hoisted closures ----------------------------------------

    /// `PandaGen::DefineFunction` (`compiler/core/pandagen.cpp:1516-1529`).
    ///
    /// Two call sites reach it, and both are the same instruction: a `function` expression
    /// (`ir/expressions/functionExpression.cpp:1687-1690`) and an arrow
    /// (`ir/expressions/arrowFunctionExpression.cpp:1734-1737`), each passing the closure's
    /// own `Scope()->InternalName()` as the method operand and its `FormalParamsLength()` as
    /// the second immediate. The closure's body is not compiled here -- `CompileFuncQueue`
    /// schedules it as its own method item -- so this walk only names it.
    pub(super) fn define_function(
        &mut self,
        params: &[aim::Parameter],
        node: usize,
    ) -> Result<(), &'static str> {
        let name = match self
            .context
            .as_ref()
            .and_then(|context| context.closure_method(node))
        {
            Some(name) => name,
            None => return Err("closure-method"),
        };
        let count = formal_params_length(params);
        self.emit(
            "definefunc",
            OP_IMM1_8_ID_16_IMM2_8,
            &[
                Operand::Imm(0),
                Operand::Symbol(IdRef::Method(name)),
                Operand::Imm(count as i64),
            ],
        )
    }

    // -- object and array literals --------------------------------------------

    /// `ObjectExpression::Compile` (`ir/expressions/objectExpression.cpp:437-453`).
    ///
    /// The producer builds the literal in two passes, and a non-constant property value is what
    /// connects them.
    ///
    /// `CompileStaticProperties` (`:265-324`) walks the properties from the front and stops at
    /// the first spread element, the first key that is not constant and the first `__proto__`
    /// entry (`:275-281`). Each property it takes costs two literal-buffer values -- the name
    /// (`LiteralToPropName`, `util/helpers.cpp:68-93`) and the value -- plus the method's
    /// `FormalParamsLength()` when the property is a method shorthand (`:311-317`).
    /// `CreateLiteral` (`:232-263`) decides the value: a constant expression (number, string,
    /// boolean or `null`; `Helpers::IsConstantExpr`, `util/helpers.cpp:399-410`) is itself, a
    /// method shorthand is a `METHOD` naming the closure's method item, and **every other value
    /// is a `NULL_VALUE` placeholder whose property is left unclaimed** (`compiled` stays clear
    /// at `:262`). Duplicate keys collapse into the slot of their first occurrence
    /// (`FillInLiteralBuffer`, `:205-217`), the last value winning. `EmitCreateObjectWithBuffer`
    /// (`:220-230`) then emits `createobjectwithbuffer`, or `createemptyobject` when the buffer
    /// stayed empty.
    ///
    /// `CompileRemainingProperties` (`:389-435`) installs every unclaimed property against a
    /// register holding the object, which is why the accumulator is spilled and loaded back even
    /// when there are none. There the value is an ordinary expression: `CompilePropertyWithInit`
    /// (`:352-387`) compiles it and `PandaGen::DefineOwnProperty`
    /// (`compiler/core/pandagen.cpp:497-516`) installs it. A non-computed key is a `StringView`
    /// operand (`ToNamedPropertyKey`, `:2197-2232`), so the instruction is `definepropertybyname`
    /// (`:610-621`): the target here is API 60 (`fixtures/v2-member-order/actual/module.json`,
    /// `targetAPIVersion` 60000020), far past the default API 12 of
    /// `Helpers::DEFAULT_TARGET_API_VERSION` (`util/helpers.h:233`), so the default-API
    /// `definefieldbyname` is never the one emitted.
    pub(super) fn object_literal(
        &mut self,
        object: &aim::ObjectExpression,
    ) -> Result<(), &'static str> {
        // `CreateEmptyObject` and return: no register is taken and the accumulator is left
        // alone (`ir/expressions/objectExpression.cpp:439-442`).
        if object.properties.is_empty() {
            return self.emit("createemptyobject", OP_NONE, &[]);
        }
        let count = object.properties.len();
        // `util::BitSet compiled(properties_.size())` (`:444`): the properties the buffer
        // already carries, so the second pass can skip them.
        let mut compiled = vec![false; count];
        // `tempLiteralBuffer`: one slot per property, keyed by the name's **first** occurrence
        // (`propNameMap`, `:268-271`), which is what collapses duplicate keys.
        let mut slots: Vec<Vec<LiteralValue>> = vec![Vec::new(); count];
        let mut first_of_name: Vec<(String, usize)> = Vec::new();
        // The static prefix: it stops at the first property it cannot take, and everything it
        // did not claim stays for the second pass (the `compiled` bitset is the only record).
        'prefix: for (index, property) in object.properties.iter().enumerate() {
            let Some(spelling) = property.key.clone() else {
                // `{...o}`: a spread element ends the static prefix (`:275-277`).
                break 'prefix;
            };
            // The buffer records the property **name**, not the key's source spelling:
            // `LiteralToPropName` (`util/helpers.cpp:68-93`) turns `"id"` into `id`.
            let key = property_name(&spelling);
            if matches!(property.kind, aim::PropertyKind::Spread)
                || property.computed
                || key == "__proto__"
            {
                // A spread element, a non-constant key, or a `__proto__` entry (`:278-281`).
                // The node carries no `PROTO` kind, so a plain `__proto__` key *is* that entry.
                break 'prefix;
            }
            // An accessor costs an `ACCESSOR` literal (`:239-243`) and then
            // `definegettersetterbyvalue` (`:326-350`); neither is emitted here.
            if !matches!(property.kind, aim::PropertyKind::Init) {
                return Err("object-literal-accessor");
            }
            let value = property.value.as_ref().ok_or("object-literal-value")?;
            let slot = match first_of_name.iter().find(|(name, _)| *name == key) {
                Some((_, first)) => *first,
                None => {
                    first_of_name.push((key.clone(), index));
                    index
                }
            };
            let mut values = vec![LiteralValue::Str(key.clone())];
            if let Some(literal) = constant_literal(value) {
                compiled[index] = true;
                values.push(literal);
            } else if property.method {
                // `CreateLiteral`'s method arm (`:244-259`) plus the affiliate pushed right
                // after it (`:311-317`).
                let Some(node) = closure_node(value) else {
                    return Err("object-literal-method");
                };
                let name = match self
                    .context
                    .as_ref()
                    .and_then(|context| context.closure_method(node))
                {
                    Some(name) => name,
                    None => return Err("closure-method"),
                };
                compiled[index] = true;
                values.push(LiteralValue::Method(name));
                values.push(LiteralValue::MethodAffiliate(formal_params_length(
                    closure_params(value).ok_or("object-literal-method")?,
                ) as u16));
            } else {
                // The `NullLiteral` placeholder (`:262`): the buffer records the name and a
                // `NULL_VALUE`, and the property stays unclaimed for the second pass.
                values.push(LiteralValue::Null);
            }
            slots[slot] = values;
        }
        let mut values: Vec<LiteralValue> = Vec::new();
        for slot in slots {
            if slot.is_empty() {
                continue;
            }
            values.extend(slot);
        }
        if values.is_empty() {
            self.emit("createemptyobject", OP_NONE, &[])?;
        } else {
            let index = match self
                .context
                .as_mut()
                .and_then(|context| context.push_literal(LiteralArray::new(values)))
            {
                Some(index) => index,
                None => return Err("literal-table"),
            };
            self.emit(
                "createobjectwithbuffer",
                OP_IMM_8_ID_16,
                &[Operand::Imm(0), Operand::Symbol(IdRef::LiteralArray(index))],
            )?;
        }
        // `RegScope` + the object's single register, taken *after* the buffer is emitted
        // (`:446-451`).
        let base = self.enter();
        let object_register = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(object_register)])?;
        for (index, property) in object.properties.iter().enumerate() {
            if compiled[index] {
                continue;
            }
            // `CompileRemainingProperties` opens one `RegScope` per property (`:397`).
            let property_base = self.enter();
            match property.kind {
                aim::PropertyKind::Init => {}
                aim::PropertyKind::Get | aim::PropertyKind::Set => {
                    self.exit(property_base);
                    return Err("object-literal-accessor");
                }
                aim::PropertyKind::Spread => {
                    // `CopyDataProperties` (`:400-407`), which this batch does not emit.
                    self.exit(property_base);
                    return Err("object-literal-spread");
                }
            }
            let key = property_name(&property.key.clone().ok_or("object-literal-property")?);
            if property.computed {
                self.exit(property_base);
                return Err("object-literal-computed-key");
            }
            // An index-like key reaches `DefineFieldByIndex` -> `callruntime.definefieldbyindex`
            // (`compiler/core/pandagen.cpp:659-662`), which this batch does not emit.
            if is_array_index(&key) {
                self.exit(property_base);
                return Err("object-literal-index-key");
            }
            let value = property.value.as_ref().ok_or("object-literal-value")?;
            self.expression(value)?;
            if is_anon_class_or_func_expr(value) && is_legal_name_format(&key) {
                // `StoreOwnProperty` with `nameSetting` (`:364-381`, `pandagen.cpp:518-531`).
                self.emit(
                    "stownbynamewithnameset",
                    OP_IMM_8_ID_16_V_8,
                    &[
                        Operand::Imm(0),
                        Operand::Symbol(IdRef::Text(key)),
                        Operand::Reg(object_register),
                    ],
                )?;
            } else {
                self.emit(
                    "definepropertybyname",
                    OP_IMM_8_ID_16_V_8,
                    &[
                        Operand::Imm(0),
                        Operand::Symbol(IdRef::Text(key)),
                        Operand::Reg(object_register),
                    ],
                )?;
            }
            self.exit(property_base);
        }
        self.emit("lda", OP_V_8, &[Operand::Reg(object_register)])?;
        self.exit(base);
        Ok(())
    }

    /// `ArrayExpression::Compile` (`ir/expressions/arrayExpression.cpp:140-146`) and
    /// `PandaGen::CreateArray` (`compiler/core/pandagen.cpp:1716-1790`).
    ///
    /// The constant elements from the front go into one literal buffer; the instruction is
    /// `createarraywithbuffer` when that buffer has anything in it and `createemptyarray`
    /// otherwise, and the object register is stored in both cases. When the constants run out
    /// before the elements do, each remaining element is compiled and stored by its index
    /// (`StOwnByIndex`, `:677-684`); an empty slot is skipped and a spread element switches the
    /// producer to an accumulating form this batch does not emit. A trailing empty slot makes
    /// the array's `length` an explicit store (`:1766-1773`), and the accumulator is loaded back
    /// from the object register at the end (`:1789`).
    pub(super) fn array_literal(
        &mut self,
        array: &aim::ArrayExpression,
    ) -> Result<(), &'static str> {
        let base = self.enter();
        let object = self.alloc()?;
        if array.elements.is_empty() {
            self.emit("createemptyarray", OP_IMM_8, &[Operand::Imm(0)])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(object)])?;
            self.exit(base);
            return Ok(());
        }
        // `while (i < elements.size() && util::Helpers::IsConstantExpr(elements[i]))` (`:1729`).
        let mut values: Vec<LiteralValue> = Vec::new();
        let mut index = 0;
        while index < array.elements.len() {
            let aim::ArrayElement::Expression(expression) = &array.elements[index] else {
                break;
            };
            let Some(literal) = constant_literal(expression) else {
                break;
            };
            values.push(literal);
            index += 1;
        }
        if values.is_empty() {
            self.emit("createemptyarray", OP_IMM_8, &[Operand::Imm(0)])?;
        } else {
            let slot = match self
                .context
                .as_mut()
                .and_then(|context| context.push_literal(LiteralArray::new(values)))
            {
                Some(slot) => slot,
                None => {
                    self.exit(base);
                    return Err("literal-table");
                }
            };
            self.emit(
                "createarraywithbuffer",
                OP_IMM_8_ID_16,
                &[Operand::Imm(0), Operand::Symbol(IdRef::LiteralArray(slot))],
            )?;
        }
        self.emit("sta", OP_V_8, &[Operand::Reg(object)])?;
        if index == array.elements.len() {
            // The constant prefix covered the array: no element work and no reload (`:1747-1749`).
            self.exit(base);
            return Ok(());
        }
        // The elements before the first spread: each one is installed at its own index
        // (`:1751-1769`).
        let mut has_spread = false;
        while index < array.elements.len() {
            match &array.elements[index] {
                // `if (elem->IsOmittedExpression()) { continue; }` (`:1759-1761`).
                aim::ArrayElement::Elision(_) => {}
                // `hasSpread = true; break;` (`:1763-1767`): the rest of the array is the
                // accumulating form below.
                aim::ArrayElement::Spread(_) => {
                    has_spread = true;
                    break;
                }
                aim::ArrayElement::Expression(expression) => {
                    self.expression(expression)?;
                    self.emit(
                        "stownbyindex",
                        OP_IMM1_8_V_8_IMM2_16,
                        &[
                            Operand::Imm(0),
                            Operand::Reg(object),
                            Operand::Imm(index as i64),
                        ],
                    )?;
                }
            }
            index += 1;
        }
        // `RegScope rs(this)` (`:1771`): one register, allocated only when a spread element
        // was found, holds the index the accumulating form appends at (`:1771-1776`).
        let inner = self.enter();
        let mut index_register = None;
        if has_spread {
            let register = self.alloc()?;
            self.emit("ldai", OP_IMM_32, &[Operand::Imm(index as i64)])?;
            self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
            index_register = Some(register);
        }
        while index < array.elements.len() {
            match &array.elements[index] {
                aim::ArrayElement::Spread(spread) => {
                    // `StoreArraySpread` (`compiler/core/pandagen.cpp:1856-1859`), then the
                    // array's new `length` becomes the index (`:1776-1783`).
                    let register = index_register.ok_or("array-literal-spread")?;
                    self.expression(&spread.argument)?;
                    self.emit(
                        "starrayspread",
                        OP_V1_8_V2_8,
                        &[Operand::Reg(object), Operand::Reg(register)],
                    )?;
                    self.load_object_property(object, "length")?;
                    self.emit("sta", OP_V_8, &[Operand::Reg(register)])?;
                }
                // `elem->Compile(); StOwnByValue(elem, obj, idxReg)` (`:1785-1788`), then the
                // index is bumped with `Unary(++, idxReg)` (`compiler/core/pandagen.cpp:1860-1888`:
                // `lda v(idx)`, `inc 0`, `sta v(idx)`).
                aim::ArrayElement::Expression(expression) => {
                    let register = index_register.ok_or("array-literal-spread")?;
                    self.expression(expression)?;
                    self.emit(
                        "stownbyvalue",
                        OP_IMM_8_V1_8_V2_8,
                        &[
                            Operand::Imm(0),
                            Operand::Reg(object),
                            Operand::Reg(register),
                        ],
                    )?;
                    self.bump_index(register)?;
                }
                // An omitted element after a spread only moves the index (`:1783-1791`).
                aim::ArrayElement::Elision(_) => {
                    let register = index_register.ok_or("array-literal-spread")?;
                    self.bump_index(register)?;
                }
            }
            index += 1;
        }
        // A trailing empty slot is closed by writing the length (`:1795-1805`). After a spread
        // the accumulator already holds it (`:1798-1800`), so the `ldai` is skipped there.
        if matches!(array.elements.last(), Some(aim::ArrayElement::Elision(_))) {
            if !has_spread {
                self.emit(
                    "ldai",
                    OP_IMM_32,
                    &[Operand::Imm(array.elements.len() as i64)],
                )?;
            }
            self.emit(
                "stownbyname",
                OP_IMM_8_ID_16_V_8,
                &[
                    Operand::Imm(0),
                    Operand::Symbol(IdRef::Text(String::from("length"))),
                    Operand::Reg(object),
                ],
            )?;
        }
        self.emit("lda", OP_V_8, &[Operand::Reg(object)])?;
        self.exit(inner);
        self.exit(base);
        Ok(())
    }

    /// `TemplateLiteral::Compile` (`ir/expressions/templateLiteral.cpp:38-72`).
    ///
    /// The first quasi goes into the accumulator, **one** register is taken for the whole
    /// expression, and the holes and the remaining quasis then alternate: every step spills
    /// the accumulator into that register (`StoreAccumulator`), loads or compiles the next
    /// fragment or hole, and folds it in with `PandaGen::Binary(.., PUNCTUATOR_PLUS, lhs)`.
    /// The register is taken **before** the loop
    /// (`compiler::RegScope rs(pg); compiler::VReg lhs = pg->AllocReg();`, `:45-46`), so a
    /// template with no hole still raises the frame by one: `RegScope::~RegScope` folds
    /// `usedRegs_` into `totalRegs_` (`compiler/core/regScope.cpp:27-31`), which is what
    /// becomes the code item's `num_vregs`.
    ///
    /// The fragments are the producer's **cooked** text: the lexer scans the source with
    /// `ScanString<LEX_CHAR_BACK_TICK>` and the parser stores `Cooked()`
    /// (`parser/expressionParser.cpp:869-876`). AIM keeps the raw spelling of the same
    /// fragment, so [`cook_template`] replays that scan; a fragment it cannot replay refuses
    /// the body rather than putting a string in the file the producer never produced.
    pub(super) fn template_literal(
        &mut self,
        template: &aim::TemplateLiteral,
    ) -> Result<(), &'static str> {
        // `quasis.size() == expressions.size() + 1` is the shape the production guarantees
        // (`parser/expressionParser.cpp:861-911`), and the loop below walks the two in step,
        // so a payload that is not that shape has nothing to lower.
        if template.quasis.len() != template.expressions.len() + 1 {
            return Err("template-literal");
        }
        let mut quasis = template.quasis.iter();
        let first = quasis.next().ok_or("template-literal")?;
        self.load_string(&template_fragment(first)?)?;
        let base = self.enter();
        let lhs = self.alloc()?;
        for (index, expression) in template.expressions.iter().enumerate() {
            // The hole: `StoreAccumulator(element, lhs)`, `element->Compile(pg)`, `Binary`.
            self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
            self.expression(expression)?;
            self.fold_plus(lhs)?;
            // The quasi that follows it: `StoreAccumulator`, `LoadAccumulatorString`,
            // `Binary` (`:52-58`). The pair is consumed in this order because the producer
            // starts with `isQuais = false` and flips it after every step (`:59-70`).
            self.emit("sta", OP_V_8, &[Operand::Reg(lhs)])?;
            let quasi = template.quasis.get(index + 1).ok_or("template-literal")?;
            self.load_string(&template_fragment(quasi)?)?;
            self.fold_plus(lhs)?;
        }
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::LoadAccumulatorString` (`compiler/core/pandagen.cpp:728-732`):
    /// `lda.str <string_id>`, and the producer's `strings_.insert(text)` behind it.
    pub(super) fn load_string(&mut self, text: &str) -> Result<(), &'static str> {
        self.emit(
            "lda.str",
            OP_ID_16,
            &[Operand::Symbol(IdRef::Text(text.to_string()))],
        )
    }

    /// `PandaGen::Binary(.., lexer::TokenType::PUNCTUATOR_PLUS, lhs)`
    /// (`compiler/core/pandagen.cpp:1065-1071`): the left operand already in `lhs`, the
    /// type-info immediate zero, the sum left in the accumulator.
    pub(super) fn fold_plus(&mut self, lhs: u32) -> Result<(), &'static str> {
        self.emit("add2", OP_IMM_8_V_8, &[Operand::Imm(0), Operand::Reg(lhs)])
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn span() -> crate::aim::span::AimSpan {
        crate::aim::span::AimSpan::new(0, 0)
    }

    fn ident(name: &str) -> aim::Expression {
        aim::Expression::Identifier(aim::Identifier {
            name: name.to_string(),
            span: span(),
        })
    }

    fn string(value: &str) -> aim::Expression {
        aim::Expression::String(aim::StringLiteral {
            value: value.to_string(),
            span: span(),
        })
    }

    fn member(object: aim::Expression, property: &str) -> aim::Expression {
        aim::Expression::StaticMember(aim::StaticMemberExpression {
            object: Box::new(object),
            property: property.to_string(),
            optional: false,
            span: span(),
        })
    }

    fn call(callee: aim::Expression, arguments: Vec<aim::Expression>) -> aim::Statement {
        aim::Statement::Expression(aim::ExpressionStatement {
            expression: aim::Expression::Call(aim::CallExpression {
                callee: Box::new(callee),
                arguments: arguments
                    .into_iter()
                    .map(aim::Argument::Expression)
                    .collect(),
                optional: false,
                span: span(),
            }),
            span: span(),
        })
    }

    fn block(statements: Vec<aim::Statement>) -> aim::Block {
        aim::Block {
            directives: Vec::new(),
            statements,
            span: span(),
        }
    }

    fn file_with(function: aim::FunctionDeclaration) -> aim::AimFile {
        aim::AimFile {
            directives: Vec::new(),
            statements: vec![aim::Statement::Declaration(aim::Declaration::Function(
                function,
            ))],
            components: Vec::new(),
            comments: Vec::new(),
        }
    }

    fn arrow(value: bool) -> aim::Expression {
        aim::Expression::Arrow(aim::ArrowFunctionExpression {
            params: Vec::new(),
            return_type_facts: aim::TypeFacts::none(),
            body: aim::ArrowBody::Expression(Box::new(aim::Expression::Boolean(
                aim::BooleanLiteral {
                    value,
                    span: span(),
                },
            ))),
            is_async: false,
            span: span(),
        })
    }

    /// A **hand-built** closure inside an object literal is filed by the same chain the parsed
    /// nodes use: `record.rs` keys `tables.closures` by the AIM node's **address**, and
    /// `mangle` names every closure it walks, so a synthesized arrow answers
    /// `closure_method(node)` like any other.
    ///
    /// The stake: the literal's method arm (`literal.rs`) takes `closure_method` and refuses the
    /// whole object when it answers `None` (`Err("closure-method")`), which degrades the body.
    /// `method: true` is the flag that selects that arm, so it is what this test sets.
    #[test]
    fn a_hand_built_object_method_is_filed_by_node() {
        let descriptor = aim::Expression::Object(aim::ObjectExpression {
            properties: vec![aim::ObjectProperty {
                kind: aim::PropertyKind::Init,
                key: Some("get".to_string()),
                computed: false,
                value: Some(arrow(true)),
                method: true,
                shorthand: false,
                span: span(),
            }],
            span: span(),
        });
        let define = call(
            member(ident("Reflect"), "defineProperty"),
            vec![
                member(ident("BaseClass"), "prototype"),
                string("isReusable_"),
                descriptor,
            ],
        );
        let function = aim::FunctionDeclaration {
            name: "__ReusableV2_Inner_Decorator__".to_string(),
            is_declare: false,
            params: vec![aim::Parameter {
                binding: aim::BindingPattern::Identifier("BaseClass".to_string()),
                type_facts: aim::TypeFacts::none(),
                default: None,
                rest: false,
                optional: false,
                accessibility: None,
                readonly: false,
                is_override: false,
                span: span(),
            }],
            return_type_facts: aim::TypeFacts::none(),
            body: Some(block(vec![define])),
            is_async: false,
            is_generator: false,
            decorators: Vec::new(),
            directives: aim::DirectiveFlags::default(),
            span: span(),
        };
        let file = file_with(function);
        let mut lowering = crate::aim::backend::abc::lower::ProgramLowering::new(false);
        let report = lowering
            .push(&file, RECORD)
            .expect("the hand-built file must lower");
        // A missing name would show up as this refusal, and the body would be a degraded one.
        assert!(
            !report.body_degraded.contains_key("closure-method"),
            "the hand-built closure was not filed: {:?}",
            report.body_degraded
        );
        assert!(
            !report.body_degraded.contains_key("object-literal-method"),
            "the literal's method arm refused: {:?}",
            report.body_degraded
        );
        assert_eq!(
            report.mangle_mismatch, 0,
            "the mangle walk and the flatten walk must agree"
        );
    }
}
