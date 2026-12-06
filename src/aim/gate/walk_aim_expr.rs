//! The AIM walk's expression families (`Expression`, template literals, TS wrappers).

use crate::aim::node as aim;
use crate::aim::span::AimSpan;

use super::literals::update_key;
use super::walk_aim::AimWalk;

impl<'a> AimWalk<'a> {
    // -- expressions -------------------------------------------------------

    pub(super) fn template(&mut self, template: &aim::TemplateLiteral) {
        // The quasis keep the source spelling (`\n` stays two characters), so they are the
        // key; the interpolation is a child list like any other.
        self.open(
            "Expression::Template",
            template.span,
            Some(template.quasis.join("\u{1}")),
        );
        self.list("expressions", &template.expressions, |this, expression| {
            this.expr(expression)
        });
        self.close();
    }

    pub(super) fn expr(&mut self, expression: &aim::Expression) {
        use aim::Expression as E;
        match expression {
            E::Boolean(literal) => self.leaf(
                "Expression::Boolean",
                literal.span,
                Some(literal.value.to_string()),
            ),
            E::Null(literal) => self.leaf("Expression::Null", literal.span, None),
            E::Numeric(literal) => self.leaf(
                "Expression::Numeric",
                literal.span,
                Some(literal.raw.clone()),
            ),
            E::BigInt(literal) => self.leaf(
                "Expression::BigInt",
                literal.span,
                Some(literal.raw.clone()),
            ),
            E::RegExp(literal) => self.leaf(
                "Expression::RegExp",
                literal.span,
                Some(literal.raw.clone()),
            ),
            E::String(literal) => self.leaf(
                "Expression::String",
                literal.span,
                Some(literal.value.clone()),
            ),
            E::Template(template) => self.template(template),
            E::Identifier(identifier) => self.leaf(
                "Expression::Identifier",
                identifier.span,
                Some(identifier.name.clone()),
            ),
            E::MetaProperty(property) => self.leaf(
                "Expression::MetaProperty",
                property.span,
                Some(property.raw.clone()),
            ),
            E::Super(super_expression) => {
                self.leaf("Expression::Super", super_expression.span, None)
            }
            E::Array(array) => {
                self.open("Expression::Array", array.span, None);
                self.list("elements", &array.elements, |this, element| match element {
                    aim::ArrayElement::Expression(expression) => this.expr(expression),
                    aim::ArrayElement::Spread(spread) => {
                        this.open("SpreadElement", spread.span, None);
                        this.slot("argument", |this| this.expr(&spread.argument));
                        this.close();
                    }
                    aim::ArrayElement::Elision(span) => this.leaf("Elision", *span, None),
                });
                self.close();
            }
            E::Arrow(arrow) => {
                self.open("Expression::Arrow", arrow.span, None);
                self.params(&arrow.params);
                self.ty_slot("return_type", &arrow.return_type_facts, None);
                self.slot("body", |this| match &arrow.body {
                    aim::ArrowBody::Block(block) => this.block(block),
                    aim::ArrowBody::Expression(expression) => this.expr(expression),
                });
                self.close();
            }
            E::Assignment(assignment) => {
                self.open(
                    "Expression::Assignment",
                    assignment.span,
                    Some(assignment.operator.clone()),
                );
                self.slot("left", |this| this.assignment_target(&assignment.left));
                self.slot("right", |this| this.expr(&assignment.right));
                self.close();
            }
            E::Await(await_expression) => {
                self.open("Expression::Await", await_expression.span, None);
                self.slot("argument", |this| this.expr(&await_expression.argument));
                self.close();
            }
            E::Binary(binary) => {
                self.open(
                    "Expression::Binary",
                    binary.span,
                    Some(binary.operator.clone()),
                );
                self.slot("left", |this| this.expr(&binary.left));
                self.slot("right", |this| this.expr(&binary.right));
                self.close();
            }
            E::Call(call) => {
                self.open("Expression::Call", call.span, None);
                self.slot("callee", |this| this.expr(&call.callee));
                self.list(
                    "arguments",
                    &call.arguments,
                    |this, argument| match argument {
                        aim::Argument::Expression(expression) => this.expr(expression),
                        aim::Argument::Spread(spread) => {
                            this.open("SpreadElement", spread.span, None);
                            this.slot("argument", |this| this.expr(&spread.argument));
                            this.close();
                        }
                    },
                );
                self.close();
            }
            E::Chain(chain) => {
                self.open("Expression::Chain", chain.span, None);
                self.slot("expression", |this| this.expr(&chain.expression));
                self.close();
            }
            E::Class(class) => {
                self.open("Expression::Class", class.span, None);
                self.slot("class", |this| this.class(&class.class));
                self.close();
            }
            E::Conditional(conditional) => {
                self.open("Expression::Conditional", conditional.span, None);
                self.slot("test", |this| this.expr(&conditional.test));
                self.slot("consequent", |this| this.expr(&conditional.consequent));
                self.slot("alternate", |this| this.expr(&conditional.alternate));
                self.close();
            }
            E::Function(function) => {
                self.open("Expression::Function", function.span, function.name.clone());
                self.params(&function.params);
                self.ty_slot("return_type", &function.return_type_facts, None);
                this_block(self, function);
                self.close();
            }
            E::Import(import) => {
                self.open("Expression::Import", import.span, None);
                self.slot("source", |this| this.expr(&import.source));
                self.slot_opt("options", import.options.as_deref(), |this, options| {
                    this.expr(options)
                });
                self.close();
            }
            E::Logical(logical) => {
                self.open(
                    "Expression::Logical",
                    logical.span,
                    Some(logical.operator.clone()),
                );
                self.slot("left", |this| this.expr(&logical.left));
                self.slot("right", |this| this.expr(&logical.right));
                self.close();
            }
            E::New(new) => {
                self.open("Expression::New", new.span, None);
                self.slot("callee", |this| this.expr(&new.callee));
                self.list("arguments", &new.arguments, |this, argument| {
                    this.expr(argument)
                });
                self.close();
            }
            E::Object(object) => {
                self.open("Expression::Object", object.span, None);
                self.list("properties", &object.properties, |this, property| {
                    this.open("Expression::Property", property.span, property.key.clone());
                    this.slot_opt("value", property.value.as_ref(), |this, value| {
                        this.expr(value)
                    });
                    this.close();
                });
                self.close();
            }
            E::Parenthesized(parenthesized) => {
                self.open("Expression::Parenthesized", parenthesized.span, None);
                self.slot("expression", |this| this.expr(&parenthesized.expression));
                self.close();
            }
            E::Sequence(sequence) => {
                self.open("Expression::Sequence", sequence.span, None);
                self.list("expressions", &sequence.expressions, |this, expression| {
                    this.expr(expression)
                });
                self.close();
            }
            E::TaggedTemplate(tagged) => {
                self.open("Expression::TaggedTemplate", tagged.span, None);
                self.slot("tag", |this| this.expr(&tagged.tag));
                self.slot("quasi", |this| this.template(&tagged.quasi));
                self.close();
            }
            E::This(this_expression) => self.leaf("Expression::This", this_expression.span, None),
            E::Unary(unary) => {
                self.open(
                    "Expression::Unary",
                    unary.span,
                    Some(unary.operator.clone()),
                );
                self.slot("argument", |this| this.expr(&unary.argument));
                self.close();
            }
            E::Update(update) => {
                // `prefix` is a flag, not a node, so it rides in the key: `++x` and `x++`
                // differ only there.
                self.open(
                    "Expression::Update",
                    update.span,
                    Some(update_key(&update.operator, update.prefix)),
                );
                self.slot("argument", |this| this.expr(&update.argument));
                self.close();
            }
            E::Yield(yield_expression) => {
                self.open("Expression::Yield", yield_expression.span, None);
                self.slot_opt(
                    "argument",
                    yield_expression.argument.as_deref(),
                    |this, argument| this.expr(argument),
                );
                self.close();
            }
            E::PrivateIn(private_in) => {
                self.open(
                    "Expression::PrivateIn",
                    private_in.span,
                    Some(private_in.private_name.clone()),
                );
                self.slot("right", |this| this.expr(&private_in.right));
                self.close();
            }
            E::JsxElement(element) => self.leaf(
                "Expression::JsxElement",
                element.span,
                Some(element.raw.clone()),
            ),
            E::JsxFragment(fragment) => self.leaf(
                "Expression::JsxFragment",
                fragment.span,
                Some(fragment.raw.clone()),
            ),
            E::TsAs(ts) => self.ts_wrapper("Expression::TsAs", ts.span, &ts.expression),
            E::TsSatisfies(ts) => {
                self.ts_wrapper("Expression::TsSatisfies", ts.span, &ts.expression)
            }
            E::TsTypeAssertion(ts) => {
                self.ts_wrapper("Expression::TsTypeAssertion", ts.span, &ts.expression)
            }
            E::TsNonNull(ts) => {
                self.open("Expression::TsNonNull", ts.span, None);
                self.slot("expression", |this| this.expr(&ts.expression));
                self.close();
            }
            E::TsInstantiation(ts) => {
                self.open("Expression::TsInstantiation", ts.span, None);
                self.slot("expression", |this| this.expr(&ts.expression));
                self.close();
            }
            E::ComputedMember(member) => {
                self.open("Expression::ComputedMember", member.span, None);
                self.slot("object", |this| this.expr(&member.object));
                self.slot("expression", |this| this.expr(&member.expression));
                self.close();
            }
            E::StaticMember(member) => {
                self.open(
                    "Expression::StaticMember",
                    member.span,
                    Some(member.property.clone()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
            E::PrivateField(member) => {
                self.open(
                    "Expression::PrivateField",
                    member.span,
                    Some(member.private_name.clone()),
                );
                self.slot("object", |this| this.expr(&member.object));
                self.close();
            }
        }
    }

    /// `x as T` / `x satisfies T` / `<T>x`: value shells whose type position is carried as
    /// source bytes (S9-3 keeps no type node), so the value position is walked and the type is
    /// recorded as the `Type` leaf the oxc walk emits for it.
    pub(super) fn ts_wrapper(
        &mut self,
        kind: &'static str,
        span: AimSpan,
        expression: &aim::Expression,
    ) {
        // `x as T` / `x satisfies T` / `<T>x`: the type position's carrier is gone (PR batch),
        // so the wrapper records its value position only.
        self.open(kind, span, None);
        self.slot("expression", |this| this.expr(expression));
        self.close();
    }

    pub(super) fn assignment_target(&mut self, target: &aim::AssignmentTarget) {
        match target {
            aim::AssignmentTarget::Expression(expression) => self.expr(expression),
            aim::AssignmentTarget::Pattern(pattern) => self.pattern(pattern),
        }
    }
}

/// `FunctionExpression.body` — a small helper so the arm above stays readable.
fn this_block(walk: &mut AimWalk<'_>, function: &aim::FunctionExpression) {
    walk.slot("body", |this| this.block(&function.body));
}
