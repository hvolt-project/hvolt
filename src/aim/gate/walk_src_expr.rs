//! The oxc walk's expression families, their assignment targets, and the chain wrapper.

use oxc_ast::ast as ox;
use oxc_span::GetSpan;

use super::literals::{bigint_raw, numeric_raw, regexp_raw, update_key};
use super::walk_src::SrcWalk;

impl<'a> SrcWalk<'a> {
    // -- bindings and targets ---------------------------------------------

    pub(super) fn pattern(&mut self, pattern: &ox::BindingPattern) {
        match &pattern.kind {
            ox::BindingPatternKind::BindingIdentifier(identifier) => {
                self.leaf_spanless("Binding::Identifier", Some(identifier.name.to_string()))
            }
            ox::BindingPatternKind::ObjectPattern(object) => {
                self.open("Binding::Object", object.span, None);
                self.list("properties", &object.properties, |this, property| {
                    this.skip("binding pattern key (`{ a: b }`)");
                    this.pattern(&property.value)
                });
                if object.rest.is_some() {
                    self.skip("binding rest name (`...x`)");
                }
                self.close();
            }
            ox::BindingPatternKind::ArrayPattern(array) => {
                self.open("Binding::Array", array.span, None);
                self.list_opt("elements", &array.elements, |this, element| {
                    this.pattern(element)
                });
                if array.rest.is_some() {
                    self.skip("binding rest name (`...x`)");
                }
                self.close();
            }
            ox::BindingPatternKind::AssignmentPattern(assignment) => {
                self.open("Binding::Assignment", assignment.span, None);
                self.slot("left", |this| this.pattern(&assignment.left));
                self.slot("right", |this| this.expr(&assignment.right));
                self.close();
            }
        }
    }

    /// `AssignmentTarget` in an expression position (`x = …`): identifiers and members are
    /// expressions in AIM, array/object targets are bindings.
    pub(super) fn target(&mut self, target: &ox::AssignmentTarget) {
        match target {
            // `frontend/expression.rs::lower_assignment_target` maps an identifier target to
            // an `Expression::Identifier` (it has a span), unlike a destructuring element,
            // which is a `BindingPattern::Identifier` (a bare name).
            ox::AssignmentTarget::AssignmentTargetIdentifier(identifier) => self.leaf(
                "Expression::Identifier",
                identifier.span,
                Some(identifier.name.to_string()),
            ),
            ox::AssignmentTarget::TSAsExpression(n) => self.ts_expression(
                "Expression::TsAs",
                n.span,
                &n.expression,
                Some(n.type_annotation.span()),
            ),
            ox::AssignmentTarget::TSSatisfiesExpression(n) => self.ts_expression(
                "Expression::TsSatisfies",
                n.span,
                &n.expression,
                Some(n.type_annotation.span()),
            ),
            ox::AssignmentTarget::TSTypeAssertion(n) => self.ts_expression(
                "Expression::TsTypeAssertion",
                n.span,
                &n.expression,
                Some(n.type_annotation.span()),
            ),
            ox::AssignmentTarget::TSNonNullExpression(n) => {
                self.open("Expression::TsNonNull", n.span, None);
                self.slot("expression", |this| this.expr(&n.expression));
                self.close();
            }
            ox::AssignmentTarget::ComputedMemberExpression(n) => {
                self.open("Expression::ComputedMember", n.span, None);
                self.slot("object", |this| this.expr(&n.object));
                self.slot("expression", |this| this.expr(&n.expression));
                self.close();
            }
            ox::AssignmentTarget::StaticMemberExpression(n) => {
                self.open(
                    "Expression::StaticMember",
                    n.span,
                    Some(n.property.name.to_string()),
                );
                self.slot("object", |this| this.expr(&n.object));
                self.close();
            }
            ox::AssignmentTarget::PrivateFieldExpression(n) => {
                self.open(
                    "Expression::PrivateField",
                    n.span,
                    Some(n.field.name.to_string()),
                );
                self.slot("object", |this| this.expr(&n.object));
                self.close();
            }
            ox::AssignmentTarget::ArrayAssignmentTarget(array) => {
                self.open("Binding::Array", array.span, None);
                self.list_opt("elements", &array.elements, |this, element| {
                    this.maybe_default(element)
                });
                self.close();
            }
            ox::AssignmentTarget::ObjectAssignmentTarget(object) => {
                self.open("Binding::Object", object.span, None);
                self.list("properties", &object.properties, |this, property| {
                    this.target_property(property)
                });
                self.close();
            }
        }
    }

    /// `AssignmentTargetMaybeDefault`: a default value wraps a target
    /// (`frontend/statement.rs::lower_target_maybe_default`).
    pub(super) fn maybe_default(&mut self, target: &ox::AssignmentTargetMaybeDefault) {
        match target {
            ox::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(with_default) => {
                self.open("Binding::Assignment", with_default.span, None);
                self.slot("left", |this| this.target_binding(&with_default.binding));
                self.slot("right", |this| this.expr(&with_default.init));
                self.close();
            }
            other => {
                let target = other.as_assignment_target().expect("assignment target");
                self.target(target);
            }
        }
    }

    /// The left of a default value: only a binding can appear there
    /// (`frontend/statement.rs::lower_target_to_binding`).
    pub(super) fn target_binding(&mut self, target: &ox::AssignmentTarget) {
        match target {
            ox::AssignmentTarget::ArrayAssignmentTarget(array) => {
                self.open("Binding::Array", array.span, None);
                self.list_opt("elements", &array.elements, |this, element| {
                    this.maybe_default(element)
                });
                self.close();
            }
            ox::AssignmentTarget::ObjectAssignmentTarget(object) => {
                self.open("Binding::Object", object.span, None);
                self.list("properties", &object.properties, |this, property| {
                    this.target_property(property)
                });
                self.close();
            }
            other => self.target(other),
        }
    }

    pub(super) fn target_property(&mut self, property: &ox::AssignmentTargetProperty) {
        match property {
            ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(shorthand) => {
                let name = shorthand.binding.name.to_string();
                match &shorthand.init {
                    None => self.leaf_spanless("Binding::Identifier", Some(name)),
                    Some(init) => {
                        self.open("Binding::Assignment", shorthand.span, None);
                        self.slot("left", |this| {
                            this.leaf_spanless("Binding::Identifier", Some(name.clone()))
                        });
                        self.slot("right", |this| this.expr(init));
                        self.close();
                    }
                }
            }
            ox::AssignmentTargetProperty::AssignmentTargetPropertyProperty(property) => {
                self.maybe_default(&property.binding)
            }
        }
    }

    // -- expressions -------------------------------------------------------

    /// `as` / `satisfies` / `<T>` hold a bare `TSType`, and `frontend/expression.rs::
    /// lower_ts_as` stores `type_from_span` — so the key is that type's own text.
    pub(super) fn ts_expression(
        &mut self,
        kind: &'static str,
        span: oxc_span::Span,
        expression: &ox::Expression,
        type_span: Option<oxc_span::Span>,
    ) {
        self.open(kind, span, None);
        self.slot("expression", |this| this.expr(expression));
        if let Some(type_span) = type_span {
            self.slot("type_annotation", |this| this.ty_from_span(type_span));
        }
        self.close();
    }

    pub(super) fn template(&mut self, template: &ox::TemplateLiteral) {
        let quasis: Vec<String> = template
            .quasis
            .iter()
            .map(|quasi| quasi.value.raw.to_string())
            .collect();
        self.open(
            "Expression::Template",
            template.span,
            Some(quasis.join("\u{1}")),
        );
        self.list("expressions", &template.expressions, |this, expression| {
            this.expr(expression)
        });
        self.close();
    }

    pub(super) fn expr(&mut self, expression: &ox::Expression) {
        use ox::Expression as E;
        match expression {
            E::BooleanLiteral(literal) => self.leaf(
                "Expression::Boolean",
                literal.span,
                Some(literal.value.to_string()),
            ),
            E::NullLiteral(literal) => self.leaf("Expression::Null", literal.span, None),
            E::NumericLiteral(literal) => self.leaf(
                "Expression::Numeric",
                literal.span,
                Some(numeric_raw(literal)),
            ),
            E::BigIntLiteral(literal) => self.leaf(
                "Expression::BigInt",
                literal.span,
                Some(bigint_raw(literal)),
            ),
            E::RegExpLiteral(literal) => self.leaf(
                "Expression::RegExp",
                literal.span,
                Some(regexp_raw(literal)),
            ),
            E::StringLiteral(literal) => self.leaf(
                "Expression::String",
                literal.span,
                Some(literal.value.to_string()),
            ),
            E::TemplateLiteral(template) => self.template(template),
            E::Identifier(identifier) => self.leaf(
                "Expression::Identifier",
                identifier.span,
                Some(identifier.name.to_string()),
            ),
            E::MetaProperty(property) => self.leaf(
                "Expression::MetaProperty",
                property.span,
                Some(format!("{}.{}", property.meta.name, property.property.name)),
            ),
            E::Super(super_expression) => {
                self.leaf("Expression::Super", super_expression.span, None)
            }
            E::ArrayExpression(array) => {
                self.open("Expression::Array", array.span, None);
                self.list("elements", &array.elements, |this, element| match element {
                    ox::ArrayExpressionElement::SpreadElement(spread) => {
                        this.open("SpreadElement", spread.span, None);
                        this.slot("argument", |this| this.expr(&spread.argument));
                        this.close();
                    }
                    ox::ArrayExpressionElement::Elision(elision) => {
                        this.leaf("Elision", elision.span, None)
                    }
                    other => this.expr(
                        other
                            .as_expression()
                            .expect("every remaining array element is an expression"),
                    ),
                });
                self.close();
            }
            E::ArrowFunctionExpression(arrow) => {
                // An arrow function has no `this` parameter to lose.
                self.open("Expression::Arrow", arrow.span, None);
                if arrow.type_parameters.is_some() {
                    self.skip("arrow type parameters (`<T>(x) => x`): AIM keeps no field for them");
                }
                self.params(&arrow.params);
                self.ty_slot_with_facts("return_type", arrow.return_type.as_deref(), None);
                self.slot("body", |this| {
                    if arrow.expression {
                        match arrow.body.statements.first() {
                            Some(ox::Statement::ExpressionStatement(statement)) => {
                                this.expr(&statement.expression)
                            }
                            _ => panic!(
                                "an expression-bodied arrow holds exactly one expression statement"
                            ),
                        }
                    } else {
                        this.function_body(&arrow.body)
                    }
                });
                self.close();
            }
            E::AssignmentExpression(assignment) => {
                self.open(
                    "Expression::Assignment",
                    assignment.span,
                    Some(assignment.operator.as_str().to_string()),
                );
                self.slot("left", |this| this.target(&assignment.left));
                self.slot("right", |this| this.expr(&assignment.right));
                self.close();
            }
            E::AwaitExpression(await_expression) => {
                self.open("Expression::Await", await_expression.span, None);
                self.slot("argument", |this| this.expr(&await_expression.argument));
                self.close();
            }
            E::BinaryExpression(binary) => {
                self.open(
                    "Expression::Binary",
                    binary.span,
                    Some(binary.operator.as_str().to_string()),
                );
                self.slot("left", |this| this.expr(&binary.left));
                self.slot("right", |this| this.expr(&binary.right));
                self.close();
            }
            E::CallExpression(call) => {
                self.open("Expression::Call", call.span, None);
                self.slot("callee", |this| this.expr(&call.callee));
                self.type_arguments("type_arguments", call.type_arguments.as_deref());
                self.list(
                    "arguments",
                    &call.arguments,
                    |this, argument| match argument {
                        ox::Argument::SpreadElement(spread) => {
                            this.open("SpreadElement", spread.span, None);
                            this.slot("argument", |this| this.expr(&spread.argument));
                            this.close();
                        }
                        other => this.expr(
                            other
                                .as_expression()
                                .expect("every remaining argument is an expression"),
                        ),
                    },
                );
                self.close();
            }
            E::ChainExpression(chain) => {
                self.open("Expression::Chain", chain.span, None);
                self.slot("expression", |this| this.chain_element(&chain.expression));
                self.close();
            }
            E::ClassExpression(class) => {
                self.open("Expression::Class", class.span, None);
                self.slot("class", |this| this.class(class));
                self.close();
            }
            E::ConditionalExpression(conditional) => {
                self.open("Expression::Conditional", conditional.span, None);
                self.slot("test", |this| this.expr(&conditional.test));
                self.slot("consequent", |this| this.expr(&conditional.consequent));
                self.slot("alternate", |this| this.expr(&conditional.alternate));
                self.close();
            }
            E::FunctionExpression(function) => {
                if function.this_param.is_some() {
                    self.skip("`this` parameter (`function f(this: T)`)");
                }
                self.open(
                    "Expression::Function",
                    function.span,
                    function.id.as_ref().map(|id| id.name.to_string()),
                );
                self.params(&function.params);
                self.ty_slot_with_facts("return_type", function.return_type.as_deref(), None);
                self.slot("body", |this| {
                    this.function_body(
                        function
                            .body
                            .as_ref()
                            .expect("aim::FunctionExpression always has a block body"),
                    )
                });
                self.close();
            }
            E::ImportExpression(import) => {
                self.open("Expression::Import", import.span, None);
                self.slot("source", |this| this.expr(&import.source));
                self.slot_opt("options", import.options.as_ref(), |this, options| {
                    this.expr(options)
                });
                self.close();
            }
            E::LogicalExpression(logical) => {
                self.open(
                    "Expression::Logical",
                    logical.span,
                    Some(logical.operator.as_str().to_string()),
                );
                self.slot("left", |this| this.expr(&logical.left));
                self.slot("right", |this| this.expr(&logical.right));
                self.close();
            }
            E::NewExpression(new) => {
                self.open("Expression::New", new.span, None);
                self.slot("callee", |this| this.expr(&new.callee));
                self.type_arguments("type_arguments", new.type_arguments.as_deref());
                self.list("arguments", &new.arguments, |this, argument| {
                    this.expr(
                        argument
                            .as_expression()
                            .expect("aim::NewExpression has no spread argument slot"),
                    )
                });
                self.close();
            }
            E::ObjectExpression(object) => {
                self.open("Expression::Object", object.span, None);
                self.list(
                    "properties",
                    &object.properties,
                    |this, property| match property {
                        ox::ObjectPropertyKind::ObjectProperty(property) => {
                            if property.computed {
                                this.skip("computed object property key (`{ [k]: v }`)");
                            }
                            this.open(
                                "Expression::Property",
                                property.span,
                                Some(this.text(property.key.span())),
                            );
                            this.slot("value", |this| this.expr(&property.value));
                            this.close();
                        }
                        ox::ObjectPropertyKind::SpreadProperty(spread) => {
                            this.open("Expression::Property", spread.span, None);
                            this.slot("value", |this| this.expr(&spread.argument));
                            this.close();
                        }
                    },
                );
                self.close();
            }
            E::ParenthesizedExpression(parenthesized) => {
                self.open("Expression::Parenthesized", parenthesized.span, None);
                self.slot("expression", |this| this.expr(&parenthesized.expression));
                self.close();
            }
            E::SequenceExpression(sequence) => {
                self.open("Expression::Sequence", sequence.span, None);
                self.list("expressions", &sequence.expressions, |this, expression| {
                    this.expr(expression)
                });
                self.close();
            }
            E::TaggedTemplateExpression(tagged) => {
                if tagged.type_arguments.is_some() {
                    self.skip("tagged template type arguments (`tag<T>`x``)");
                }
                self.open("Expression::TaggedTemplate", tagged.span, None);
                self.slot("tag", |this| this.expr(&tagged.tag));
                self.slot("quasi", |this| this.template(&tagged.quasi));
                self.close();
            }
            E::ThisExpression(this_expression) => {
                self.leaf("Expression::This", this_expression.span, None)
            }
            E::UnaryExpression(unary) => {
                self.open(
                    "Expression::Unary",
                    unary.span,
                    Some(unary.operator.as_str().to_string()),
                );
                self.slot("argument", |this| this.expr(&unary.argument));
                self.close();
            }
            E::UpdateExpression(update) => {
                self.open(
                    "Expression::Update",
                    update.span,
                    Some(update_key(update.operator.as_str(), update.prefix)),
                );
                self.slot("argument", |this| this.simple_target(&update.argument));
                self.close();
            }
            E::YieldExpression(yield_expression) => {
                self.open("Expression::Yield", yield_expression.span, None);
                self.slot_opt(
                    "argument",
                    yield_expression.argument.as_ref(),
                    |this, argument| this.expr(argument),
                );
                self.close();
            }
            E::PrivateInExpression(private_in) => {
                self.open(
                    "Expression::PrivateIn",
                    private_in.span,
                    Some(private_in.left.name.to_string()),
                );
                self.slot("right", |this| this.expr(&private_in.right));
                self.close();
            }
            E::JSXElement(element) => self.leaf(
                "Expression::JsxElement",
                element.span,
                Some(self.text(element.span)),
            ),
            E::JSXFragment(fragment) => self.leaf(
                "Expression::JsxFragment",
                fragment.span,
                Some(self.text(fragment.span)),
            ),
            E::TSAsExpression(ts) => self.ts_expression(
                "Expression::TsAs",
                ts.span,
                &ts.expression,
                Some(ts.type_annotation.span()),
            ),
            E::TSSatisfiesExpression(ts) => self.ts_expression(
                "Expression::TsSatisfies",
                ts.span,
                &ts.expression,
                Some(ts.type_annotation.span()),
            ),
            E::TSTypeAssertion(ts) => self.ts_expression(
                "Expression::TsTypeAssertion",
                ts.span,
                &ts.expression,
                Some(ts.type_annotation.span()),
            ),
            E::TSNonNullExpression(ts) => {
                self.open("Expression::TsNonNull", ts.span, None);
                self.slot("expression", |this| this.expr(&ts.expression));
                self.close();
            }
            E::TSInstantiationExpression(ts) => {
                self.open("Expression::TsInstantiation", ts.span, None);
                self.slot("expression", |this| this.expr(&ts.expression));
                self.type_arguments("type_arguments", Some(&ts.type_arguments));
                self.close();
            }
            E::ComputedMemberExpression(member) => {
                self.open("Expression::ComputedMember", member.span, None);
                self.slot("object", |this| this.expr(&member.object));
                self.slot("expression", |this| this.expr(&member.expression));
                self.close();
            }
            E::StaticMemberExpression(member) => {
                self.open(
                    "Expression::StaticMember",
                    member.span,
                    Some(member.property.name.to_string()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
            E::PrivateFieldExpression(member) => {
                self.open(
                    "Expression::PrivateField",
                    member.span,
                    Some(member.field.name.to_string()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
            E::V8IntrinsicExpression(intrinsic) => {
                // `%Foo()`: the lowering `todo!()`s, so this is only reachable if it grows one.
                self.leaf("Expression::V8Intrinsic", intrinsic.span, None)
            }
        }
    }

    /// `ChainExpression`'s inner element is a `ChainElement`, not an `Expression`.
    pub(super) fn chain_element(&mut self, element: &ox::ChainElement) {
        match element {
            ox::ChainElement::CallExpression(call) => {
                self.open("Expression::Call", call.span, None);
                self.slot("callee", |this| this.expr(&call.callee));
                self.type_arguments("type_arguments", call.type_arguments.as_deref());
                self.list(
                    "arguments",
                    &call.arguments,
                    |this, argument| match argument {
                        ox::Argument::SpreadElement(spread) => {
                            this.open("SpreadElement", spread.span, None);
                            this.slot("argument", |this| this.expr(&spread.argument));
                            this.close();
                        }
                        other => this.expr(
                            other
                                .as_expression()
                                .expect("every remaining argument is an expression"),
                        ),
                    },
                );
                self.close();
            }
            ox::ChainElement::TSNonNullExpression(ts) => {
                self.open("Expression::TsNonNull", ts.span, None);
                self.slot("expression", |this| this.expr(&ts.expression));
                self.close();
            }
            ox::ChainElement::ComputedMemberExpression(member) => {
                self.open("Expression::ComputedMember", member.span, None);
                self.slot("object", |this| this.expr(&member.object));
                self.slot("expression", |this| this.expr(&member.expression));
                self.close();
            }
            ox::ChainElement::StaticMemberExpression(member) => {
                self.open(
                    "Expression::StaticMember",
                    member.span,
                    Some(member.property.name.to_string()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
            ox::ChainElement::PrivateFieldExpression(member) => {
                self.open(
                    "Expression::PrivateField",
                    member.span,
                    Some(member.field.name.to_string()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
        }
    }

    /// `SimpleAssignmentTarget` (`x++`, `x = …`'s left): only member/identifier targets.
    pub(super) fn simple_target(&mut self, target: &ox::SimpleAssignmentTarget) {
        match target {
            ox::SimpleAssignmentTarget::AssignmentTargetIdentifier(identifier) => self.leaf(
                "Expression::Identifier",
                identifier.span,
                Some(identifier.name.to_string()),
            ),
            ox::SimpleAssignmentTarget::TSAsExpression(n) => self.ts_expression(
                "Expression::TsAs",
                n.span,
                &n.expression,
                Some(n.type_annotation.span()),
            ),
            ox::SimpleAssignmentTarget::TSSatisfiesExpression(n) => self.ts_expression(
                "Expression::TsSatisfies",
                n.span,
                &n.expression,
                Some(n.type_annotation.span()),
            ),
            ox::SimpleAssignmentTarget::TSTypeAssertion(n) => self.ts_expression(
                "Expression::TsTypeAssertion",
                n.span,
                &n.expression,
                Some(n.type_annotation.span()),
            ),
            ox::SimpleAssignmentTarget::TSNonNullExpression(n) => {
                self.open("Expression::TsNonNull", n.span, None);
                self.slot("expression", |this| this.expr(&n.expression));
                self.close();
            }
            ox::SimpleAssignmentTarget::ComputedMemberExpression(member) => {
                self.open("Expression::ComputedMember", member.span, None);
                self.slot("object", |this| this.expr(&member.object));
                self.slot("expression", |this| this.expr(&member.expression));
                self.close();
            }
            ox::SimpleAssignmentTarget::StaticMemberExpression(member) => {
                self.open(
                    "Expression::StaticMember",
                    member.span,
                    Some(member.property.name.to_string()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
            ox::SimpleAssignmentTarget::PrivateFieldExpression(member) => {
                self.open(
                    "Expression::PrivateField",
                    member.span,
                    Some(member.field.name.to_string()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
        }
    }
}
