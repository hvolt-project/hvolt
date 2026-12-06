//! The `oxc` base: today's production parser, behind the neutral [`AstInput`] trait.
//!
//! Nothing here decides anything about AIM — it only answers "which category is this, and
//! where is it". The AIM node is built once, in `frontend::lower_statement`.
//!
//! This file is **not** feature-gated: `oxc` is a default dependency. Keeping the `oxc`
//! adapter in the default build is deliberate — it is the side that stays after the typed AST
//! takes over (as the oracle), and while both exist the gate can run both without the
//! `syntax` feature being involved in the production path at all.

use super::{
    AccessIn, ArgumentIn, ArrayElementIn, ArrowBodyIn, AssignmentTargetIn, AstInput,
    BindingPatternIn, BlockIn, BlockListIn, CastIn, CatchClauseIn, ClassElementIn, ClassIn, DeclIn,
    DeclarationIn, DecoratorIn, EnumMemberIn, ExportIn, ExportedDeclIn, ExprIn, ForInitIn,
    ForTargetIn, ImportSpecifierIn, MethodKindIn, ModuleIn, NamespaceKindIn, ObjectEntryIn,
    ParamIn, PropertyKindIn, StatementIn, SwitchCaseIn, TypeAnnIn, TypeParamIn, VarDeclIn,
    VarKindIn,
};
use crate::aim::node as aim;
use crate::aim::span::AimSpan;
use oxc_ast::ast as ox;
use oxc_span::GetSpan;

/// A whole `oxc` program, viewed through the trait.
pub(crate) struct OxcInput<'p, 'a> {
    program: &'p ox::Program<'a>,
    /// The file's source. One payload is not a `&str` on the node: an object property's key is
    /// stored by AIM as its **source spelling** (`{ 'a': 1 }` keeps its quotes), which
    /// production takes from the key's range — so this base needs the same bytes.
    source: &'p str,
}

impl<'p, 'a> OxcInput<'p, 'a> {
    pub(crate) fn new(program: &'p ox::Program<'a>, source: &'p str) -> Self {
        Self { program, source }
    }

    /// The bytes of an `oxc` span.
    fn text(&self, span: oxc_span::Span) -> &str {
        self.source
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
    }

    /// An `oxc` assignment target as one neutral expression node, or `None` for a target the
    /// typed base cannot answer (a destructuring pattern, a private field, a cast).
    ///
    /// `oxc` models `a.b = c`'s left side as an `AssignmentTarget` rather than as an
    /// `Expression`, which is why this is a second entry point and not a cast: the identifier
    /// and member forms are lifted here by the same rules that lift them as expressions.
    fn assignment_target(
        &self,
        target: &'p ox::AssignmentTarget<'a>,
    ) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        use ox::AssignmentTarget as T;
        self.target_node(match target {
            T::AssignmentTargetIdentifier(identifier) => TargetNode::Identifier(identifier),
            T::StaticMemberExpression(member) => TargetNode::StaticMember(member),
            T::ComputedMemberExpression(member) => TargetNode::ComputedMember(member),
            _ => return None,
        })
    }

    /// The same for the target of `x++` / `--x`, which `oxc` types as a
    /// `SimpleAssignmentTarget`.
    fn simple_assignment_target(
        &self,
        target: &'p ox::SimpleAssignmentTarget<'a>,
    ) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        use ox::SimpleAssignmentTarget as T;
        self.target_node(match target {
            T::AssignmentTargetIdentifier(identifier) => TargetNode::Identifier(identifier),
            T::StaticMemberExpression(member) => TargetNode::StaticMember(member),
            T::ComputedMemberExpression(member) => TargetNode::ComputedMember(member),
            _ => return None,
        })
    }

    /// One assignment target's **three leaf shapes**, in the vocabulary both
    /// `AssignmentTarget` and `SimpleAssignmentTarget` answer.
    ///
    /// The two `oxc` enums share these three variants verbatim (only the enclosing enum
    /// differs), so the identifier / static-member / computed-member lifting lives here once
    /// and each entry point matches its own enum down to this node.
    fn target_node(&self, target: TargetNode<'p, 'a>) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        Some(match target {
            TargetNode::Identifier(identifier) => ExprIn::Identifier {
                name: identifier.name.to_string(),
                span: identifier.span.into(),
            },
            TargetNode::StaticMember(member) => ExprIn::StaticMember {
                object: Box::new(self.expression(&member.object)?),
                property: member.property.name.to_string(),
                optional: member.optional,
                span: member.span.into(),
            },
            TargetNode::ComputedMember(member) => ExprIn::ComputedMember {
                object: Box::new(self.expression(&member.object)?),
                index: Box::new(self.expression(&member.expression)?),
                optional: member.optional,
                span: member.span.into(),
            },
        })
    }

    /// One `ox::VariableDeclaration` as the neutral payload.
    ///
    /// Two positions answer it — a statement of its own and a C-style `for`'s `init` clause —
    /// and the typed base answers both through the same [`VarDeclIn`], so the shared lowering
    /// can build the AIM node once. `declare const x = 1` is refused here, and so are `using`
    /// and `await using`; a **statement-level** `using` is answered by [`declaration_in`] as
    /// `DeclarationIn::Using` (the keyword is a `VariableDeclarationKind`, not a declaration
    /// variant), so the only positions that reach this payload with a `using` kind are a
    /// C-style `for` init clause and a `for … in/of` left, which stay outside the slice on both
    /// bases.
    fn var_decl_in(
        &self,
        variable: &'p ox::VariableDeclaration<'a>,
    ) -> Option<VarDeclIn<&'p ox::VariableDeclarator<'a>>> {
        // `declare const x = 1`: outside the slice. Refusing on *both* bases keeps the
        // boundary symmetric, so the gate reports it as "skipped" and never as a difference.
        if variable.declare {
            return None;
        }
        let kind = match variable.kind {
            ox::VariableDeclarationKind::Var => VarKindIn::Var,
            ox::VariableDeclarationKind::Let => VarKindIn::Let,
            ox::VariableDeclarationKind::Const => VarKindIn::Const,
            // A statement-level `using` is `DeclarationIn::Using` (see `declaration_in`);
            // this payload is the C-style `for` init clause and the `for … in/of` left, where
            // AIM's `VariableDeclaration` cannot carry the keyword without a façade answer on
            // the typed side, so the pair stays outside the slice on both bases.
            ox::VariableDeclarationKind::Using | ox::VariableDeclarationKind::AwaitUsing => {
                return None
            }
        };
        Some(VarDeclIn {
            kind,
            declarations: variable.declarations.iter().collect(),
            span: variable.span.into(),
        })
    }

    /// A `try` / `finally` block as the prologue-less `aim::Block` AIM stores there.
    fn block_list(&self, block: &'p ox::BlockStatement<'a>) -> BlockListIn<&'p ox::Statement<'a>> {
        BlockListIn {
            items: block.body.iter().collect(),
            span: block.span.into(),
        }
    }

    /// One `FormalParameters` list, in AIM's `Parameter` vocabulary.
    ///
    /// An **arrow**, a **function expression / declaration** and a **method** are all the same
    /// `FormalParameters` node in `oxc`, so all three reach this one lowering — the three call
    /// sites used to carry a copy each.
    ///
    /// `oxc` splits the list in two — `FormalParameters::items` plus one `rest` — exactly as
    /// production's `lower_parameters` reassembles it, and it wraps a defaulted parameter in an
    /// `AssignmentPattern` (`x: T = v` is `AssignmentPattern { left: x: T, right: v }`) with the
    /// annotation on either the outer pattern or the inner one; production checks the outer
    /// first, and so does this (`aim::frontend::declaration::lower_parameter_pattern`).
    fn formal_parameters_in(
        &self,
        parameters: &'p ox::FormalParameters<'a>,
    ) -> Option<Vec<ParamIn<&'p ox::Statement<'a>>>> {
        let mut lowered: Vec<ParamIn<&'p ox::Statement<'a>>> = Vec::new();
        for parameter in &parameters.items {
            lowered.push(self.parameter_in(
                &parameter.pattern,
                parameter.span,
                false,
                parameter.accessibility,
                parameter.readonly,
                parameter.r#override,
            )?);
        }
        if let Some(rest) = parameters.rest.as_ref() {
            lowered.push(self.parameter_in(&rest.argument, rest.span, true, None, false, false)?);
        }
        Some(lowered)
    }

    /// The parameters of an `oxc` **function expression** (a `Function` node, whose
    /// parameter list is a `FormalParameters` like an arrow's).
    fn function_expression_parameters(
        &self,
        function: &'p ox::Function<'a>,
    ) -> Option<Vec<ParamIn<&'p ox::Statement<'a>>>> {
        self.formal_parameters_in(&function.params)
    }

    /// One `FunctionBody` as the prologue-bearing [`BlockIn`] the shared lowering turns into an
    /// `aim::Block`.
    ///
    /// A **function declaration** and a **method** body are the same `FunctionBody` node, so
    /// both call sites reach this one lowering (`span`, the directive prologue's raw spelling
    /// and the statements — the three fields `aim::Block` stores; G34 made the typed base
    /// answer the same block through `Item::block_body()`).
    fn function_body_in(&self, body: &'p ox::FunctionBody<'a>) -> BlockIn<&'p ox::Statement<'a>> {
        BlockIn::new(
            body.statements.iter().collect(),
            body.directives
                .iter()
                .map(|directive| directive.directive.to_string())
                .collect(),
            body.span.into(),
        )
    }

    /// One `oxc` parameter (or a rest argument, which has no `FormalParameter` wrapper).
    fn parameter_in(
        &self,
        pattern: &'p ox::BindingPattern<'a>,
        span: oxc_span::Span,
        rest: bool,
        accessibility: Option<ox::TSAccessibility>,
        readonly: bool,
        is_override: bool,
    ) -> Option<ParamIn<&'p ox::Statement<'a>>> {
        let (binding, default) = match &pattern.kind {
            ox::BindingPatternKind::AssignmentPattern(assignment) => {
                (&assignment.left, Some(&assignment.right))
            }
            _ => (pattern, None),
        };
        // The binding is a plain name or a destructuring pattern (`function f({ x })`),
        // answered by [`OxcInput::binding_in_expr`] — the payload is already [`ExprIn`],
        // exactly like the parameter's `default`.
        let annotation = pattern
            .type_annotation
            .as_ref()
            .or(binding.type_annotation.as_ref());
        Some(ParamIn {
            binding: self.binding_in_expr(binding)?,
            type_annotation: annotation.map(|annotation| TypeAnnIn {
                span: annotation.span.into(),
                type_span: annotation.type_annotation.span().into(),
                facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                    self.source,
                    &annotation.type_annotation,
                ),
            }),
            default: match default {
                Some(default) => Some(Box::new(self.expression(default)?)),
                None => None,
            },
            rest,
            optional: binding.optional,
            // `constructor(public readonly x: T)`: `oxc` keeps the three modifiers on the
            // `FormalParameter`, which is where production reads them too.
            accessibility: accessibility.map(accessibility_in),
            readonly,
            is_override,
            span: span.into(),
        })
    }
}

/// The three leaf shapes an `oxc` assignment target can be, pulled out of the two enums that
/// spell them (`AssignmentTarget` and `SimpleAssignmentTarget`) so the lifting lives once.
enum TargetNode<'p, 'a> {
    Identifier(&'p ox::IdentifierReference<'a>),
    StaticMember(&'p ox::StaticMemberExpression<'a>),
    ComputedMember(&'p ox::ComputedMemberExpression<'a>),
}

/// `f<T>(x)` / `new C<T>()`: the type arguments' **own ranges**, which AIM stores as
/// `TypeAnnotation { raw: source[span], span }` — production slices the same range twice.
fn type_arguments_in(arguments: Option<&ox::TSTypeParameterInstantiation<'_>>) -> Vec<AimSpan> {
    arguments
        .map(|arguments| {
            arguments
                .params
                .iter()
                .map(|argument| argument.span().into())
                .collect()
        })
        .unwrap_or_default()
}
fn module_export_name(name: &ox::ModuleExportName<'_>) -> String {
    match name {
        ox::ModuleExportName::IdentifierName(identifier) => identifier.name.to_string(),
        ox::ModuleExportName::IdentifierReference(identifier) => identifier.name.to_string(),
        ox::ModuleExportName::StringLiteral(literal) => literal.value.to_string(),
    }
}

/// `import_attribute_key` from today's production lowering (`aim::frontend::declaration`): the
/// key is stored without quotes, so `type` and `"type"` answer the same string.
fn import_attribute_key(key: &ox::ImportAttributeKey<'_>) -> String {
    match key {
        ox::ImportAttributeKey::Identifier(identifier) => identifier.name.to_string(),
        ox::ImportAttributeKey::StringLiteral(literal) => literal.value.to_string(),
    }
}

impl<'p, 'a> OxcInput<'p, 'a> {
    /// One `oxc` `SequenceExpression` as the neutral payload.
    ///
    /// Reached only from inside a `ParenthesizedExpression`: a bare sequence has no
    /// typed-base answer (the facade's tree restoration does not lift one out of an
    /// `_EXPRESSIONS` node), so admitting it here alone would turn every such statement into
    /// an `oxc`-only boundary.
    fn sequence(
        &self,
        sequence: &'p ox::SequenceExpression<'a>,
    ) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        let mut expressions: Vec<ExprIn<&'p ox::Statement<'a>>> =
            Vec::with_capacity(sequence.expressions.len());
        for expression in &sequence.expressions {
            expressions.push(self.expression(expression)?);
        }
        Some(ExprIn::Sequence {
            expressions,
            span: sequence.span.into(),
        })
    }

    /// One `oxc` binding pattern as the neutral payload — `aim::BindingPattern`'s five shapes.
    ///
    /// Every span AIM stores is the node's own (`ObjectPattern.span` / `ArrayPattern.span` /
    /// `AssignmentPattern.span`), and the key is production's `binding_key_name` reduction: an
    /// identifier's name, or a string / numeric / computed key's source spelling.
    fn binding_in<E>(
        &self,
        pattern: &'p ox::BindingPattern<'a>,
        lift: &mut dyn FnMut(&'p ox::Expression<'a>) -> Option<E>,
    ) -> Option<BindingPatternIn<E>> {
        Some(match &pattern.kind {
            ox::BindingPatternKind::BindingIdentifier(identifier) => BindingPatternIn::Identifier {
                name: identifier.name.to_string(),
            },
            ox::BindingPatternKind::ObjectPattern(object) => {
                let mut properties: Vec<(String, BindingPatternIn<E>)> =
                    Vec::with_capacity(object.properties.len());
                for property in &object.properties {
                    properties.push((
                        self.binding_key(&property.key),
                        self.binding_in(&property.value, &mut *lift)?,
                    ));
                }
                BindingPatternIn::Object {
                    properties,
                    rest: match object.rest.as_ref() {
                        Some(rest) => Some(self.rest_name(&rest.argument)?),
                        None => None,
                    },
                    span: object.span.into(),
                }
            }
            ox::BindingPatternKind::ArrayPattern(array) => {
                let mut elements: Vec<Option<BindingPatternIn<E>>> =
                    Vec::with_capacity(array.elements.len());
                for element in &array.elements {
                    elements.push(match element {
                        Some(element) => Some(self.binding_in(element, &mut *lift)?),
                        None => None,
                    });
                }
                BindingPatternIn::Array {
                    elements,
                    rest: match array.rest.as_ref() {
                        Some(rest) => Some(self.rest_name(&rest.argument)?),
                        None => None,
                    },
                    span: array.span.into(),
                }
            }
            ox::BindingPatternKind::AssignmentPattern(assignment) => BindingPatternIn::Assignment {
                left: Box::new(self.binding_in(&assignment.left, &mut *lift)?),
                right: Box::new(lift(&assignment.right)?),
                span: assignment.span.into(),
            },
        })
    }

    /// A **declarator**'s binding, with each default's expression left as `oxc`'s own handle
    /// — `DeclIn::init` is carried the same way, and the shared lowering maps both through
    /// [`AstInput::expression`].
    fn declarator_binding(
        &self,
        pattern: &'p ox::BindingPattern<'a>,
    ) -> Option<BindingPatternIn<&'p ox::Expression<'a>>> {
        self.binding_in(pattern, &mut |expression| Some(expression))
    }

    /// The same read with the payload already lowered — a **parameter**'s binding is an
    /// [`ExprIn`] tree (its default is one expression node, like `ParamIn::default`),
    /// while a declarator keeps the base's own handle for the shared lowering to map.
    fn binding_in_expr(
        &self,
        pattern: &'p ox::BindingPattern<'a>,
    ) -> Option<BindingPatternIn<ExprIn<&'p ox::Statement<'a>>>> {
        self.binding_in(pattern, &mut |expression| self.expression(expression))
    }

    /// `aim::ObjectBinding.rest` / `aim::ArrayBinding.rest` are `Option<String>`, and
    /// production's `binding_rest_name` panics on anything but an identifier — so a rest
    /// element binding a pattern is refused instead of guessed.
    fn rest_name(&self, argument: &'p ox::BindingPattern<'a>) -> Option<String> {
        let ox::BindingPatternKind::BindingIdentifier(identifier) = &argument.kind else {
            return None;
        };
        Some(identifier.name.to_string())
    }

    /// The key as AIM stores it — production's `binding_key_name`.
    fn binding_key(&self, key: &ox::PropertyKey<'a>) -> String {
        match key {
            ox::PropertyKey::StaticIdentifier(identifier) => identifier.name.to_string(),
            other => self.text(other.span()).to_string(),
        }
    }

    /// The left side of a destructuring assignment: an ordinary expression target or a
    /// pattern. `aim::AssignmentTarget`'s two arms.
    fn assignment_target_in(
        &self,
        target: &'p ox::AssignmentTarget<'a>,
    ) -> Option<AssignmentTargetIn<&'p ox::Statement<'a>>> {
        use ox::AssignmentTarget as T;
        Some(match target {
            T::ArrayAssignmentTarget(_) | T::ObjectAssignmentTarget(_) => {
                AssignmentTargetIn::Pattern(self.target_binding_in(target)?)
            }
            T::AssignmentTargetIdentifier(_)
            | T::StaticMemberExpression(_)
            | T::ComputedMemberExpression(_) => {
                AssignmentTargetIn::Expression(Box::new(self.assignment_target(target)?))
            }
            // A cast or the private-field target has no expression form here (the former is a
            // TS wrapper, the latter has no `Expression` node) — outside the slice on both
            // bases, like `assignment_target` already refuses them.
            _ => return None,
        })
    }

    /// An `oxc` assignment target as the binding AIM stores in a pattern.
    ///
    /// `AssignmentTargetIdentifier` is an `Identifier` binding; a member target is AIM's
    /// `Member(Expression)`; an array / object target recurses.
    fn target_binding_in(
        &self,
        target: &'p ox::AssignmentTarget<'a>,
    ) -> Option<BindingPatternIn<ExprIn<&'p ox::Statement<'a>>>> {
        use ox::AssignmentTarget as T;
        Some(match target {
            T::AssignmentTargetIdentifier(identifier) => BindingPatternIn::Identifier {
                name: identifier.name.to_string(),
            },
            T::StaticMemberExpression(_) | T::ComputedMemberExpression(_) => {
                BindingPatternIn::Member {
                    expression: Box::new(self.assignment_target(target)?),
                }
            }
            T::ArrayAssignmentTarget(array) => {
                let mut elements: Vec<Option<BindingPatternIn<ExprIn<&'p ox::Statement<'a>>>>> =
                    Vec::with_capacity(array.elements.len());
                for element in &array.elements {
                    elements.push(match element {
                        Some(element) => Some(self.maybe_default_in(element)?),
                        None => None,
                    });
                }
                BindingPatternIn::Array {
                    elements,
                    rest: match array.rest.as_ref() {
                        Some(rest) => Some(self.target_rest_name(&rest.target)?),
                        None => None,
                    },
                    span: array.span.into(),
                }
            }
            T::ObjectAssignmentTarget(object) => {
                let mut properties: Vec<(String, BindingPatternIn<ExprIn<&'p ox::Statement<'a>>>)> =
                    Vec::with_capacity(object.properties.len());
                for property in &object.properties {
                    match property {
                        // `({ a } = obj)` / `({ a = 1 } = obj)`: AIM's pair is the key and
                        // the identifier binding, with the default wrapped around it.
                        ox::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
                            shorthand,
                        ) => {
                            let name = shorthand.binding.name.to_string();
                            let binding = match shorthand.init.as_ref() {
                                None => BindingPatternIn::Identifier { name: name.clone() },
                                Some(init) => BindingPatternIn::Assignment {
                                    left: Box::new(BindingPatternIn::Identifier {
                                        name: name.clone(),
                                    }),
                                    right: Box::new(self.expression(init)?),
                                    span: shorthand.span.into(),
                                },
                            };
                            properties.push((name, binding));
                        }
                        ox::AssignmentTargetProperty::AssignmentTargetPropertyProperty(
                            property,
                        ) => {
                            // Production's `lower_object_assignment_target` `todo!`s on a
                            // computed assignment-target key, so the bridge could not read the
                            // node — refuse it here rather than lower a shape the other path
                            // cannot produce.
                            if property.computed {
                                return None;
                            }
                            properties.push((
                                self.binding_key(&property.name),
                                self.maybe_default_in(&property.binding)?,
                            ));
                        }
                    }
                }
                BindingPatternIn::Object {
                    properties,
                    rest: match object.rest.as_ref() {
                        Some(rest) => Some(self.target_rest_name(&rest.target)?),
                        None => None,
                    },
                    span: object.span.into(),
                }
            }
            _ => return None,
        })
    }

    /// One array element of an assignment target: a default (`[a = 1] = xs`) or a plain
    /// target. `AssignmentTargetMaybeDefault` inherits `AssignmentTarget`, so the plain
    /// shapes go through the same reader.
    fn maybe_default_in(
        &self,
        target: &'p ox::AssignmentTargetMaybeDefault<'a>,
    ) -> Option<BindingPatternIn<ExprIn<&'p ox::Statement<'a>>>> {
        if let ox::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(with_default) = target
        {
            return Some(BindingPatternIn::Assignment {
                left: Box::new(self.target_binding_in(&with_default.binding)?),
                right: Box::new(self.expression(&with_default.init)?),
                span: with_default.span.into(),
            });
        }
        self.target_binding_in(target.as_assignment_target()?)
    }

    /// A rest target's name — `AssignmentTargetRest` holds an `AssignmentTarget`, and AIM
    /// stores only a name.
    fn target_rest_name(&self, target: &'p ox::AssignmentTarget<'a>) -> Option<String> {
        let ox::AssignmentTarget::AssignmentTargetIdentifier(identifier) = target else {
            return None;
        };
        Some(identifier.name.to_string())
    }

    /// The class lowering: the head from `oxc`'s `Class` and one `ClassElementIn` per member
    /// this slice can build.
    ///
    /// The payload is [`ClassIn`] with every expression slot already [`ExprIn`], because the
    /// same function answers a class **declaration** and a class **expression** — AIM has one
    /// class node (`ClassExpression.class: ClassDeclaration`), and production's `lower_class`
    /// builds it for both.
    fn class_in(&self, class: &'p ox::Class<'a>) -> Option<ClassIn<&'p ox::Statement<'a>>> {
        // `class A extends B implements I { … }`: the head (name, `extends` **expression**,
        // `implements` as its own types, `abstract`, the `declare` wrapper, the decorators)
        // plus the members this slice can build (`ClassElementIn`). A static block and an
        // auto-accessor are still refused — on this base and on the typed one alike; see the
        // variant's doc for which accessor each one is missing.
        let decorators = self.decorator_ins(&class.decorators)?;
        let mut members: Vec<ClassElementIn<ExprIn<&'p ox::Statement<'a>>, &'p ox::Statement<'a>>> =
            Vec::new();
        for element in &class.body.body {
            match element {
                // `[key: string]: T` is a type-only member: production drops it from the
                // class body the way `interface` drops out of a statement list
                // (`lower_class_element` answers `None` for it), so dropping it here is
                // the same answer, not a refusal.
                ox::ClassElement::TSIndexSignature(_) => continue,
                // `static { … }`: `oxc`'s `StaticBlock` is a bare statement list plus its
                // range, exactly the two fields `aim::StaticBlock` stores.
                ox::ClassElement::StaticBlock(block) => {
                    members.push(ClassElementIn::StaticBlock {
                        items: block.body.iter().collect(),
                        span: block.span.into(),
                    });
                }
                ox::ClassElement::AccessorProperty(_) => return None,
                ox::ClassElement::MethodDefinition(method) => {
                    if method.computed {
                        return None;
                    }
                    // **G38 — a constructor with a parameter list is *not* refused any more.**
                    // The old guard refused the whole list; the only statement that is outside
                    // the slice is the one that writes a **parameter property**, and the
                    // per-parameter modifier test below is exactly that shape (measured: 4 of
                    // the corpus's 2733 parameter lists). The typed base asks the same three
                    // bits through `Parameter::accessibility` / `is_readonly` / `is_override`,
                    // so the two bases refuse the same 4 constructors and admit the other 2729.
                    // The key: AIM stores the same spelling, and the typed base answers it
                    // through `Member::name()`, whose `declared_name` walk reads an
                    // `IDENTIFIER` / `TYPE_IDENTIFIER` token — so a numeric, string, private or
                    // computed key cannot be answered there. Refused on both (measured: 0 in
                    // the corpus).
                    let key = match &method.key {
                        ox::PropertyKey::StaticIdentifier(identifier) => {
                            identifier.name.to_string()
                        }
                        _ => return None,
                    };
                    // `m() { … }`: the body is the `FunctionBody` itself.
                    let body = method
                        .value
                        .body
                        .as_deref()
                        .map(|body| self.function_body_in(body));
                    // The parameter list is the same `FormalParameters` an arrow writes; the
                    // per-parameter modifier test inside it is the **parameter property** shape
                    // (`constructor(public x: T)`, measured: 4 of the corpus's 2733 parameter
                    // lists), which the typed base refuses through the same three bits
                    // (`Parameter::accessibility` / `is_readonly` / `is_override`).
                    let params = self.formal_parameters_in(&method.value.params)?;
                    members.push(ClassElementIn::Method {
                        kind: match method.kind {
                            ox::MethodDefinitionKind::Constructor => MethodKindIn::Constructor,
                            ox::MethodDefinitionKind::Method => MethodKindIn::Method,
                            ox::MethodDefinitionKind::Get => MethodKindIn::Get,
                            ox::MethodDefinitionKind::Set => MethodKindIn::Set,
                        },
                        key,
                        type_parameters: method
                            .value
                            .type_parameters
                            .as_ref()
                            .map(|parameters| {
                                parameters
                                    .params
                                    .iter()
                                    .map(|parameter| parameter.span.into())
                                    .collect()
                            })
                            .unwrap_or_default(),
                        computed: false,
                        params,
                        return_type: method.value.return_type.as_ref().map(|annotation| {
                            TypeAnnIn {
                                span: annotation.span.into(),
                                type_span: annotation.type_annotation.span().into(),
                                facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                                    self.source,
                                    &annotation.type_annotation,
                                ),
                            }
                        }),
                        body,
                        is_static: method.r#static,
                        // `abstract m(): void;`: `oxc` keeps it as a method *type*, not
                        // as a boolean, which is what production reads too.
                        is_abstract: method.r#type
                            == ox::MethodDefinitionType::TSAbstractMethodDefinition,
                        is_async: method.value.r#async,
                        is_generator: method.value.generator,
                        accessibility: method.accessibility.map(accessibility_in),
                        decorators: self.decorator_ins(&method.decorators)?,
                        span: method.span.into(),
                    });
                }
                ox::ClassElement::PropertyDefinition(property) => {
                    // `[k] = 1` / `'k' = 1` / `1 = 2` / `#k = 3` are admitted: AIM stores the
                    // key's source spelling and a computed key its expression's spelling
                    // (`member_key`, the same reduction production's `member_key_name` makes),
                    // which is what the typed base answers through `Member::name()` /
                    // `Member::computed_key_text()`. `x!: T` is admitted the same way.
                    members.push(ClassElementIn::Property {
                        key: self.member_key(&property.key),
                        // `abstract name: string;` — the node type is the bit (`oxc` keeps the
                        // modifier on `PropertyDefinition.r#type`, not as a token).
                        is_abstract: property.r#type
                            == ox::PropertyDefinitionType::TSAbstractPropertyDefinition,
                        computed: property.computed,
                        type_annotation: property.type_annotation.as_ref().map(|annotation| {
                            TypeAnnIn {
                                span: annotation.span.into(),
                                type_span: annotation.type_annotation.span().into(),
                                facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                                    self.source,
                                    &annotation.type_annotation,
                                ),
                            }
                        }),
                        init: match property.value.as_ref() {
                            Some(value) => Some(self.expression(value)?),
                            None => None,
                        },
                        is_static: property.r#static,
                        readonly: property.readonly,
                        accessibility: property.accessibility.map(accessibility_in),
                        optional: property.optional,
                        definite: property.definite,
                        decorators: self.decorator_ins(&property.decorators)?,
                        span: property.span.into(),
                    });
                }
            }
        }
        Some(ClassIn {
            name: class
                .id
                .as_ref()
                .map(|identifier| identifier.name.to_string())
                .unwrap_or_default(),
            extends: match class.super_class.as_ref() {
                Some(expression) => Some(self.expression(expression)?),
                None => None,
            },
            type_parameters: class
                .type_parameters
                .as_ref()
                .map(|parameters| {
                    parameters
                        .params
                        .iter()
                        .map(|parameter| parameter.span.into())
                        .collect()
                })
                .unwrap_or_default(),
            // `TSClassImplements.span` covers `Base<T>` without the `implements`
            // keyword, which is the range AIM stores (`type_from_span`).
            implements: class
                .implements
                .iter()
                .map(|implementation| implementation.span().into())
                .collect(),
            members,
            decorators,
            is_abstract: class.r#abstract,
            is_declare: class.declare,
            span: class.span.into(),
        })
    }
}

impl<'p, 'a> OxcInput<'p, 'a> {
    /// One written decorator list as the neutral vocabulary.
    ///
    /// The three shapes `aim::Decorator` can hold are exactly production's
    /// `lower_decorator` arms: a bare identifier (`@Entry`), a call (`@Extend(Text)` /
    /// `@Foo()` — `is_call` is the parentheses, not the argument count) and a
    /// dotted callee (`@ns.Dec(1)`, whose name is the callee's **source spelling**).
    /// Any other expression shape is refused rather than spelled as text: the typed
    /// base's `Decorator::name()` reads a name holder, so it cannot answer an
    /// arbitrary expression either, and refusing both keeps the boundary symmetric.
    fn decorator_ins(
        &self,
        decorators: &'p [ox::Decorator<'a>],
    ) -> Option<Vec<DecoratorIn<&'p ox::Statement<'a>>>> {
        let mut out: Vec<DecoratorIn<&'p ox::Statement<'a>>> = Vec::with_capacity(decorators.len());
        for decorator in decorators {
            out.push(match &decorator.expression {
                ox::Expression::Identifier(identifier) => DecoratorIn {
                    name: identifier.name.to_string(),
                    arguments: Vec::new(),
                    is_call: false,
                    span: decorator.span.into(),
                },
                ox::Expression::CallExpression(call) => DecoratorIn {
                    name: match &call.callee {
                        ox::Expression::Identifier(identifier) => identifier.name.to_string(),
                        other => self.text(other.span()).to_string(),
                    },
                    arguments: call
                        .arguments
                        .iter()
                        // A spread argument has no `aim::Expression` slot; production's
                        // `lower_decorator` skips it (`filter_map(as_expression)`), so this
                        // base skips the same ones instead of refusing the decorator.
                        .filter_map(|argument| argument.as_expression())
                        .map(|expression| self.expression(expression))
                        .collect::<Option<Vec<ExprIn<&'p ox::Statement<'a>>>>>()?,
                    is_call: true,
                    span: decorator.span.into(),
                },
                _ => return None,
            });
        }
        Some(out)
    }

    /// `function f<T>(a: T): T;` / `function f() { … }` — a callable declaration, with or
    /// without a body.
    ///
    /// The body's three `aim::Block` fields are `oxc`'s `FunctionBody` itself: `span`, the
    /// directive prologue (`Directive.directive`, the raw spelling production stores) and the
    /// statements. G34 made the typed base answer the same block through `Item::block_body()`.
    fn function_declaration(
        &self,
        function: &'p ox::Function<'a>,
    ) -> Option<DeclarationIn<&'p ox::Expression<'a>, &'p ox::Statement<'a>>> {
        let body = function
            .body
            .as_deref()
            .map(|body| self.function_body_in(body));
        // The same `FormalParameters` an arrow writes; the typed base answers the same list
        // through `Item::parameters()` / `Item::parameter_list()`.
        let params = self.formal_parameters_in(&function.params)?;
        Some(DeclarationIn::Function {
            name: function
                .id
                .as_ref()
                .map(|identifier| identifier.name.to_string())
                .unwrap_or_default(),
            is_declare: function.declare,
            type_parameters: function
                .type_parameters
                .as_ref()
                .map(|declaration| {
                    declaration
                        .params
                        .iter()
                        .map(|parameter| TypeParamIn {
                            name: parameter.name.name.to_string(),
                            // `TSType.span()` covers the type itself, not `extends` / `=`.
                            constraint: parameter
                                .constraint
                                .as_ref()
                                .map(|constraint| constraint.span().into()),
                            default: parameter
                                .default
                                .as_ref()
                                .map(|default| default.span().into()),
                            span: parameter.span.into(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            params,
            return_type: function.return_type.as_ref().map(|annotation| TypeAnnIn {
                span: annotation.span.into(),
                type_span: annotation.type_annotation.span().into(),
                facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                    self.source,
                    &annotation.type_annotation,
                ),
            }),
            body,
            is_async: function.r#async,
            is_generator: function.generator,
            // `oxc`'s `Function` has no `decorators` field: a decorated function cannot reach
            // this base (the ArkTS decorator is outside TypeScript's grammar), so the two
            // bases agree on an empty list.
            decorators: Vec::new(),
            span: function.span.into(),
        })
    }
}

/// The key of a class member, as AIM stores it: a bare `String`.
///
/// The same three spellings production's `member_key_name` distinguishes — an identifier is its
/// name, a private one keeps its `#` (the back end re-emits a `PrivateIdentifier` from it), and
/// everything else (a string / number / computed key) is the source spelling.
impl<'p, 'a> OxcInput<'p, 'a> {
    /// The `namespace` / `module` / `declare global` lowering — `aim::NamespaceDeclaration`'s
    /// five answered fields.
    ///
    /// `module.kind` is the keyword (the same three-way answer G35's `Item::namespace_kind()`
    /// gives on the typed base), `module.declare` the `declare` keyword, and the name is the
    /// **bare** spelling: `module_name`'s reduction, which drops the quotes of
    /// `module "m" { … }` and keeps `global` for `declare global { … }` (there `oxc` hands the
    /// keyword out as an identifier named `global`).
    fn namespace_declaration(
        &self,
        module: &'p ox::TSModuleDeclaration<'a>,
    ) -> Option<DeclarationIn<&'p ox::Expression<'a>, &'p ox::Statement<'a>>> {
        let (name, name_is_string) = match &module.id {
            ox::TSModuleDeclarationName::Identifier(identifier) => {
                (identifier.name.to_string(), false)
            }
            ox::TSModuleDeclarationName::StringLiteral(literal) => {
                (literal.value.to_string(), true)
            }
        };
        let body = match module.body.as_ref()? {
            ox::TSModuleDeclarationBody::TSModuleBlock(block) => block,
            // `namespace A.B { … }`: `oxc` models the path as **nested** declarations and
            // production lowers the outer one with the inner as its only statement, while the
            // typed grammar keeps one declaration whose name is a dotted `NESTED_IDENTIFIER`.
            // The two shapes cannot be made to agree, so both bases refuse it (measured: 0
            // dotted names in the corpus's 115 namespace declarations).
            ox::TSModuleDeclarationBody::TSModuleDeclaration(_) => return None,
        };
        Some(DeclarationIn::Namespace {
            name,
            kind: match module.kind {
                ox::TSModuleDeclarationKind::Namespace => NamespaceKindIn::Namespace,
                ox::TSModuleDeclarationKind::Module => NamespaceKindIn::Module,
                ox::TSModuleDeclarationKind::Global => NamespaceKindIn::Global,
            },
            is_declare: module.declare,
            name_is_string,
            // `aim::NamespaceDeclaration.body` is a statement list: production's
            // `lower_module_body` lowers `TSModuleBlock.body` and drops the block's directive
            // prologue (the node has nowhere to put it), so both lists are the same list.
            items: body.body.iter().collect(),
            // `module.span` starts at `declare` when there is one — the same range the typed
            // base reads off the `AMBIENT_DECLARATION` wrapper.
            span: module.span.into(),
        })
    }

    fn member_key(&self, key: &ox::PropertyKey<'a>) -> String {
        match key {
            ox::PropertyKey::StaticIdentifier(identifier) => identifier.name.to_string(),
            ox::PropertyKey::PrivateIdentifier(identifier) => format!("#{}", identifier.name),
            other => self.text(other.span()).to_string(),
        }
    }
}

/// One `oxc` declaration as the neutral [`DeclarationIn`] — the payload a bare declaration
/// statement and the declaration inside an `export` wrapper both use.
///
/// The arms and their comments are the batch's own record of which field of each AIM node was
/// answered by which `oxc` field; nothing here was re-derived.
fn declaration_in<'p, 'a>(
    input: &OxcInput<'p, 'a>,
    declaration: &'p ox::Declaration<'a>,
) -> Option<DeclarationIn<&'p ox::Expression<'a>, &'p ox::Statement<'a>>> {
    use ox::Declaration as D;
    match declaration {
        // `enum E { A, B = 2 }` / `const enum E { A }`. Every field AIM stores is answered
        // here; `value` is not (production leaves it `None` too — `EnumMemberIn` doc).
        D::TSEnumDeclaration(enum_declaration) => {
            let mut members: Vec<EnumMemberIn<&'p ox::Expression<'a>>> = Vec::new();
            for member in &enum_declaration.body.members {
                // AIM stores the member's **name** (`a`, no quotes) and the typed base answers
                // a member's name as its name token's text, which for a string spelling is
                // `'a'` — the two would disagree, so a non-identifier name is outside the
                // slice. The corpus has 0 of them (645/645 identifier).
                let ox::TSEnumMemberName::Identifier(identifier) = &member.id else {
                    return None;
                };
                members.push(EnumMemberIn {
                    name: identifier.name.to_string(),
                    init: member.initializer.as_ref(),
                    span: member.span.into(),
                });
            }
            Some(DeclarationIn::Enum {
                name: enum_declaration.id.name.to_string(),
                members,
                is_const: enum_declaration.r#const,
                span: enum_declaration.span.into(),
            })
        }
        // `function f<T>(a: T): T;` — a callable declaration, with or without a body.
        D::FunctionDeclaration(function) => input.function_declaration(function),
        // `class …`: `oxc`'s `ClassElement.span` covers a member's terminating `;`, and G36
        // made the typed façade's `Member::span()` cover it too, so the two bases now agree on
        // the class body's ranges; `method.value.body` is a `FunctionBody` and G34 made the
        // typed base answer the same block.
        D::ClassDeclaration(class) => input.class_in(class).map(DeclarationIn::Class),
        // `using x = y();` / `using a = open(), b = open();` — `oxc` writes the keyword as a
        // `VariableDeclarationKind` (`oxc_ast-0.75.1/src/ast/js.rs:1191`), not as declaration
        // variants, so the one `VariableDeclaration` is split into AIM's own node here. The
        // binding list is read through `AstInput::declarator`, the same payload a `let`
        // declaration uses, so the shared lowering builds one `aim::VariableDeclarator` shape.
        // `await using` stays outside the slice: the typed grammar has no `await using` rule
        // yet (`grammar/typescript.abnf:1385` covers `using` only), so admitting it here would
        // make one base answer and the other refuse.
        D::VariableDeclaration(variable) if variable.kind == ox::VariableDeclarationKind::Using => {
            let mut declarations = Vec::with_capacity(variable.declarations.len());
            for declarator in &variable.declarations {
                declarations.push(input.declarator(declarator)?);
            }
            Some(DeclarationIn::Using {
                declarations,
                is_await: false,
                span: variable.span.into(),
            })
        }
        // `namespace` / `module` / `declare global`: `aim::NamespaceDeclaration` stores the
        // keyword (`kind`) and the string-name bit, both of which G35 made the typed base
        // answer; the body is the block's statement list.
        D::TSModuleDeclaration(module) => input.namespace_declaration(module),
        _ => None,
    }
}

fn accessibility_in(accessibility: ox::TSAccessibility) -> AccessIn {
    match accessibility {
        ox::TSAccessibility::Public => AccessIn::Public,
        ox::TSAccessibility::Protected => AccessIn::Protected,
        ox::TSAccessibility::Private => AccessIn::Private,
    }
}

impl<'p, 'a> AstInput for OxcInput<'p, 'a> {
    type Item = &'p ox::Statement<'a>;
    type Declarator = &'p ox::VariableDeclarator<'a>;
    type Expr = &'p ox::Expression<'a>;

    fn items(&self) -> Vec<Self::Item> {
        self.program.body.iter().collect()
    }

    fn pending_declaration(&self, item: Self::Item) -> Option<AimSpan> {
        use ox::Declaration as D;
        // `interface I {}` / `type T = …` (and `declare interface …`, which `oxc` keeps on the
        // same declaration with `declare: true`): AIM has no node, so the shared lowering
        // carries the statement's own text.
        let pending = if let Some(declaration) = item.as_declaration() {
            matches!(
                declaration,
                D::TSInterfaceDeclaration(_) | D::TSTypeAliasDeclaration(_)
            )
        } else if let Some(ox::ModuleDeclaration::ExportNamedDeclaration(export)) =
            item.as_module_declaration()
        {
            // `export interface I {}` / `export type T = …`: today's production path drops the
            // declaration form (`lower_module_declaration` returns `None` for a type-only
            // export) and then keeps the **whole statement** verbatim.
            matches!(
                export.declaration.as_ref(),
                Some(D::TSTypeAliasDeclaration(_) | D::TSInterfaceDeclaration(_))
            )
        } else {
            false
        };
        // The **statement**'s range, not the declaration node's: that is what the production
        // passthrough stores (`lower_statements` uses `statement.span()`), and for a plain
        // `interface` the two coincide.
        pending.then(|| item.span().into())
    }

    fn module_declaration(&self, item: Self::Item) -> Option<ModuleIn<Self::Expr>> {
        use ox::ModuleDeclaration as M;
        let module = item.as_module_declaration()?;
        // The **statement**'s range: that is what the production passthrough stores for the
        // shapes it drops, and what the export nodes themselves carry.
        let span = item.span().into();
        match module {
            // `import` — every field AIM stores, including the attribute clause
            // (`with_clause` here, `import_attributes_keyword` / `import_attributes` on the
            // typed base). The two bases' answers are compared field by field over every
            // `import` in the corpus.
            M::ImportDeclaration(declaration) => Some(ModuleIn::Import {
                span,
                specifiers: declaration
                    .specifiers
                    .as_ref()
                    .map(|list| {
                        list.iter()
                            .map(|specifier| match specifier {
                                ox::ImportDeclarationSpecifier::ImportSpecifier(specifier) => {
                                    ImportSpecifierIn::Named {
                                        imported: module_export_name(&specifier.imported),
                                        local: specifier.local.name.to_string(),
                                        // `import { type a }`, the same fact the typed base
                                        // answers from `ImportSpecifier::is_type_only`.
                                        type_only: matches!(
                                            specifier.import_kind,
                                            ox::ImportOrExportKind::Type
                                        ),
                                    }
                                }
                                ox::ImportDeclarationSpecifier::ImportDefaultSpecifier(
                                    specifier,
                                ) => ImportSpecifierIn::Default {
                                    local: specifier.local.name.to_string(),
                                },
                                ox::ImportDeclarationSpecifier::ImportNamespaceSpecifier(
                                    specifier,
                                ) => ImportSpecifierIn::Namespace {
                                    local: specifier.local.name.to_string(),
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                source: declaration.source.value.to_string(),
                is_type_only: matches!(declaration.import_kind, ox::ImportOrExportKind::Type),
                attributes: declaration
                    .with_clause
                    .as_ref()
                    .map(|clause| {
                        clause
                            .with_entries
                            .iter()
                            .map(|entry| {
                                (
                                    import_attribute_key(&entry.key),
                                    // AIM stores the cooked value; the quotes are re-emitted.
                                    entry.value.value.to_string(),
                                    entry.span.into(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                keyword: declaration
                    .with_clause
                    .as_ref()
                    .map(|clause| clause.attributes_keyword.name.to_string()),
            }),
            M::ExportAllDeclaration(declaration) => Some(ModuleIn::ExportAll {
                span,
                source: declaration.source.value.to_string(),
                exported: declaration.exported.as_ref().map(module_export_name),
            }),
            M::TSNamespaceExportDeclaration(declaration) => Some(ModuleIn::ExportAsNamespace {
                span,
                name: declaration.id.name.to_string(),
            }),
            M::TSExportAssignment(declaration) => Some(ModuleIn::ExportAssignment {
                span,
                expression: &declaration.expression,
            }),
            M::ExportDefaultDeclaration(declaration) => declaration
                .declaration
                .as_expression()
                .map(|expression| ModuleIn::ExportDefaultExpression { span, expression }),
            // `export <declaration>` (`export const`, `export function`, …) is answered by the
            // declaration path, so this method must stay silent about it — the type-only ones
            // are answered by `pending_declaration` one step earlier.
            M::ExportNamedDeclaration(declaration) => {
                if declaration.declaration.is_some() {
                    return None;
                }
                Some(ModuleIn::ExportNamed {
                    span,
                    specifiers: declaration
                        .specifiers
                        .iter()
                        .map(|specifier| {
                            (
                                module_export_name(&specifier.local),
                                module_export_name(&specifier.exported),
                            )
                        })
                        .collect(),
                    source: declaration.source.as_ref().map(|s| s.value.to_string()),
                    // oxc answers the clause's kind; `export type { A }` keeps it.
                    type_only: matches!(
                        declaration.export_kind,
                        oxc_ast::ast::ImportOrExportKind::Type
                    ),
                })
            }
        }
    }

    fn variable_declaration(&self, item: Self::Item) -> Option<VarDeclIn<Self::Declarator>> {
        // The item is the declaration itself. `export const x = 1` is not this method's item:
        // [`AstInput::exported_declaration`] answers the wrapper and hands the declaration it
        // wraps to this same payload, so both spellings share one span (`const x = 1`, without
        // `export`) and one set of fields.
        let declaration = item.as_declaration()?;
        let ox::Declaration::VariableDeclaration(variable) = declaration else {
            return None;
        };
        self.var_decl_in(variable)
    }

    fn declarator(&self, declarator: Self::Declarator) -> Option<DeclIn<Self::Expr>> {
        Some(DeclIn {
            // A plain name or a destructuring pattern (`let { a } = x`): one payload for
            // both spellings, exactly as the typed base's `Declarator::binding` answers.
            binding: self.declarator_binding(&declarator.id)?,
            // `oxc` hangs the annotation on the `BindingPattern`, not on the declarator.
            type_annotation: declarator
                .id
                .type_annotation
                .as_ref()
                .map(|annotation| TypeAnnIn {
                    span: annotation.span.into(),
                    type_span: annotation.type_annotation.span().into(),
                    facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                        self.source,
                        &annotation.type_annotation,
                    ),
                }),
            init: declarator.init.as_ref(),
            // `let x!: T` — `oxc` keeps the assertion on the declarator; the typed base asks
            // `Declarator::is_definite()` (the `BANG` token kind), so the two answers are the
            // same fact and both bases build `aim::VariableDeclarator.definite`.
            definite: declarator.definite,
            span: declarator.span.into(),
        })
    }

    fn statement(&self, item: Self::Item) -> Option<StatementIn<Self::Item, Self::Declarator>> {
        // Every statement rule AIM has a real node for, and only those: a statement this base
        // refuses is outside the slice on the typed base too, so the gate counts it as skipped
        // rather than as a boundary. The two shapes the two bases refuse *together* for a
        // façade answer — a `for … in/of` binding and a `catch` clause — are refused here with
        // the reason written next to the arm.
        let span = item.span().into();
        Some(match item {
            ox::Statement::IfStatement(statement) => StatementIn::If {
                test: self.expression(&statement.test)?,
                consequent: &statement.consequent,
                alternate: statement.alternate.as_ref(),
                span,
            },
            ox::Statement::BlockStatement(block) => StatementIn::Block {
                items: block.body.iter().collect(),
                span,
            },
            ox::Statement::ExpressionStatement(statement) => StatementIn::Expression {
                expression: self.expression(&statement.expression)?,
                span,
            },
            ox::Statement::ReturnStatement(statement) => StatementIn::Return {
                argument: match &statement.argument {
                    Some(argument) => Some(self.expression(argument)?),
                    None => None,
                },
                span,
            },
            ox::Statement::ThrowStatement(statement) => StatementIn::Throw {
                argument: self.expression(&statement.argument)?,
                span,
            },
            ox::Statement::BreakStatement(statement) => StatementIn::Break {
                label: statement.label.as_ref().map(|label| label.name.to_string()),
                span,
            },
            ox::Statement::ContinueStatement(statement) => StatementIn::Continue {
                label: statement.label.as_ref().map(|label| label.name.to_string()),
                span,
            },
            ox::Statement::ForStatement(statement) => {
                let init = match &statement.init {
                    Some(ox::ForStatementInit::VariableDeclaration(declaration)) => {
                        Some(ForInitIn::Declaration(self.var_decl_in(declaration)?))
                    }
                    // Every other `ForStatementInit` variant is an inherited `Expression`, so
                    // `to_expression()` is a pointer cast.
                    Some(other) => Some(ForInitIn::Expression(
                        self.expression(other.to_expression())?,
                    )),
                    None => None,
                };
                StatementIn::For {
                    init,
                    test: match &statement.test {
                        Some(test) => Some(self.expression(test)?),
                        None => None,
                    },
                    update: match &statement.update {
                        Some(update) => Some(self.expression(update)?),
                        None => None,
                    },
                    body: &statement.body,
                    span,
                }
            }
            ox::Statement::WhileStatement(statement) => StatementIn::While {
                test: self.expression(&statement.test)?,
                body: &statement.body,
                span,
            },
            ox::Statement::DoWhileStatement(statement) => StatementIn::DoWhile {
                body: &statement.body,
                test: self.expression(&statement.test)?,
                span,
            },
            ox::Statement::SwitchStatement(statement) => {
                let mut cases: Vec<SwitchCaseIn<Self::Item>> = Vec::new();
                for case in &statement.cases {
                    cases.push(SwitchCaseIn {
                        test: match &case.test {
                            Some(test) => Some(self.expression(test)?),
                            None => None,
                        },
                        statements: case.consequent.iter().collect(),
                        span: case.span.into(),
                    });
                }
                StatementIn::Switch {
                    discriminant: self.expression(&statement.discriminant)?,
                    cases,
                    span,
                }
            }
            ox::Statement::TryStatement(statement) => {
                // The `catch` half, in `aim::CatchClause`'s three fields: the binding is the
                // caught parameter's **name**, `None` when the clause writes no parameter, and
                // a destructuring pattern is refused on both bases (the typed façade's
                // `CatchClause::parameter` answers `None` for it too).
                let handler = match statement.handler.as_ref() {
                    Some(clause) => Some(CatchClauseIn {
                        binding: match clause.param.as_ref() {
                            None => None,
                            Some(param) => match &param.pattern.kind {
                                ox::BindingPatternKind::BindingIdentifier(identifier) => {
                                    Some(identifier.name.to_string())
                                }
                                _ => return None,
                            },
                        },
                        type_annotation: clause.param.as_ref().and_then(|param| {
                            param.pattern.type_annotation.as_ref().map(|annotation| TypeAnnIn {
                                span: annotation.span.into(),
                                type_span: annotation.type_annotation.span().into(),
                                facts:
                                    crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                                        self.source,
                                        &annotation.type_annotation,
                                    ),
                            })
                        }),
                        body: self.block_list(&clause.body),
                        span: clause.span.into(),
                    }),
                    None => None,
                };
                StatementIn::Try {
                    block: self.block_list(&statement.block),
                    handler,
                    finalizer: statement.finalizer.as_ref().map(|b| self.block_list(b)),
                    span,
                }
            }
            // `for (const k in xs) body` — `aim::ForInStatement`, declaration left only (the
            // typed base answers the same spelling; see `ForTargetIn`). The declaration's and
            // its one declarator's ranges are `oxc`'s own `span` fields.
            ox::Statement::ForInStatement(statement) => {
                let ox::ForStatementLeft::VariableDeclaration(declaration) = &statement.left else {
                    return None;
                };
                let kind = match declaration.kind {
                    ox::VariableDeclarationKind::Var => VarKindIn::Var,
                    ox::VariableDeclarationKind::Let => VarKindIn::Let,
                    ox::VariableDeclarationKind::Const => VarKindIn::Const,
                    ox::VariableDeclarationKind::Using
                    | ox::VariableDeclarationKind::AwaitUsing => return None,
                };
                if declaration.declare || declaration.declarations.len() != 1 {
                    return None;
                }
                let declarator = declaration.declarations.first()?;
                let ox::BindingPatternKind::BindingIdentifier(identifier) = &declarator.id.kind
                else {
                    return None;
                };
                StatementIn::ForIn {
                    left: ForTargetIn::Variable {
                        kind,
                        name: identifier.span.into(),
                        type_annotation: declarator.id.type_annotation.as_ref().map(|annotation| {
                            TypeAnnIn {
                                span: annotation.span.into(),
                                type_span: annotation.type_annotation.span().into(),
                                facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                                    self.source,
                                    &annotation.type_annotation,
                                ),
                            }
                        }),
                        init: match declarator.init.as_ref() {
                            Some(init) => Some(self.expression(init)?),
                            None => None,
                        },
                        declaration: declaration.span.into(),
                        span: declarator.span.into(),
                    },
                    right: Box::new(self.expression(&statement.right)?),
                    body: &statement.body,
                    span: statement.span.into(),
                }
            }
            // `with (object) body` — `aim::WithStatement`: the object is an expression, the
            // body a nested statement, and both are `oxc`'s own fields.
            ox::Statement::WithStatement(statement) => StatementIn::With {
                object: Box::new(self.expression(&statement.object)?),
                body: &statement.body,
                span: statement.span.into(),
            },
            ox::Statement::LabeledStatement(statement) => StatementIn::Labeled {
                label: statement.label.name.to_string(),
                body: &statement.body,
                span,
            },
            ox::Statement::EmptyStatement(_) => StatementIn::Empty { span },
            ox::Statement::DebuggerStatement(_) => StatementIn::Debugger { span },
            _ => return None,
        })
    }

    fn declaration(&self, item: Self::Item) -> Option<DeclarationIn<Self::Expr, Self::Item>> {
        // The item is the declaration itself; an `export` wrapper is
        // [`AstInput::exported_declaration`]'s item, and it reaches this payload from there.
        declaration_in(self, item.as_declaration()?)
    }

    fn exported_declaration(
        &self,
        item: Self::Item,
    ) -> Option<ExportIn<Self::Expr, Self::Declarator, Self::Item>> {
        use ox::ModuleDeclaration as M;
        // The **statement**'s range covers `export`, which is the range production stores on
        // the wrapper; the declaration inside it keeps its own (shorter) range.
        let span = item.span().into();
        match item.as_module_declaration()? {
            M::ExportNamedDeclaration(export) => {
                let declaration = match export.declaration.as_ref()? {
                    ox::Declaration::VariableDeclaration(variable) => {
                        ExportedDeclIn::Variable(self.var_decl_in(variable)?)
                    }
                    declaration => ExportedDeclIn::Declaration(declaration_in(self, declaration)?),
                };
                Some(ExportIn::Named { span, declaration })
            }
            M::ExportDefaultDeclaration(export) => {
                let declaration = match &export.declaration {
                    ox::ExportDefaultDeclarationKind::ClassDeclaration(class) => {
                        DeclarationIn::Class(self.class_in(class)?)
                    }
                    ox::ExportDefaultDeclarationKind::FunctionDeclaration(function) => {
                        self.function_declaration(function)?
                    }
                    // `export default <expression>` is `ModuleIn::ExportDefaultExpression`, and
                    // a default-exported `interface` / `type` has no AIM node.
                    _ => return None,
                };
                Some(ExportIn::Default {
                    span,
                    declaration: ExportedDeclIn::Declaration(declaration),
                })
            }
            _ => None,
        }
    }

    fn directives(&self) -> Vec<String> {
        // `Directive.directive` holds the text *inside* the quotes (the parser strips them),
        // which is exactly what codegen re-wraps.
        self.program
            .directives
            .iter()
            .map(|directive| directive.directive.to_string())
            .collect()
    }

    fn comments(&self) -> Vec<aim::AimComment> {
        // Every attachment field is copied: `oxc_codegen` prints a comment only at the node
        // whose start equals `attached_to`, and only when the comment is leading.
        self.program
            .comments
            .iter()
            .map(|comment| aim::AimComment {
                span: comment.span.into(),
                block: matches!(comment.kind, ox::CommentKind::Block),
                attached_to: comment.attached_to,
                position: match comment.position {
                    ox::CommentPosition::Leading => aim::CommentPosition::Leading,
                    ox::CommentPosition::Trailing => aim::CommentPosition::Trailing,
                },
                newlines: aim::CommentNewlines {
                    before: comment.newlines.contains(ox::CommentNewlines::Leading),
                    after: comment.newlines.contains(ox::CommentNewlines::Trailing),
                },
            })
            .collect()
    }

    fn expression(&self, expression: Self::Expr) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        use ox::Expression as E;
        // A parenthesised operand is its own node here, exactly as on the typed base
        // (`AtomKind::Parenthesized`), so both bases build `aim::ParenthesizedExpression`.
        let built = match expression {
            E::BooleanLiteral(literal) => ExprIn::Boolean {
                span: literal.span.into(),
            },
            E::NullLiteral(literal) => ExprIn::Null {
                span: literal.span.into(),
            },
            E::NumericLiteral(literal) => ExprIn::Numeric {
                span: literal.span.into(),
            },
            E::StringLiteral(literal) => ExprIn::StringValue {
                value: literal.value.to_string(),
                span: literal.span.into(),
            },
            E::RegExpLiteral(literal) => ExprIn::Regex {
                span: literal.span.into(),
            },
            // `undefined` lowers as an ordinary identifier reference. It used to be refused here as a
            // *symmetric* refusal — this base built it while the typed façade could not name it
            // (`atom_kind` had no arm for the `UNDEFINED` token, so `Atom::identifier()` answered
            // `None`), and the two bases admit only what both can build. G31 closed that half:
            // `identifier_of` reads the `UNDEFINED` token, so both bases now answer
            // `Identifier name="undefined"` and the refusal is gone.
            E::Identifier(identifier) => ExprIn::Identifier {
                name: identifier.name.to_string(),
                span: identifier.span.into(),
            },
            E::ThisExpression(this) => ExprIn::This {
                span: this.span.into(),
            },
            // `super` — `super.read()` / `super(...)`. `aim::Super` stores only the span, and
            // both bases answer it (`E::Super` here, `AtomKind::Super` on the typed base).
            E::Super(super_expression) => ExprIn::Super {
                span: super_expression.span.into(),
            },
            E::ParenthesizedExpression(inner) => ExprIn::Parenthesized {
                // `(1, 2)`: the parens hold a `SequenceExpression`, which production lowers
                // through the same `Sequence` node the typed base builds from
                // `Atom::parenthesized_sequence()`. A bare sequence outside parentheses is
                // still refused on this base (the typed base cannot answer it either).
                expression: Box::new(match &inner.expression {
                    E::SequenceExpression(sequence) => self.sequence(sequence)?,
                    expression => self.expression(expression)?,
                }),
                span: inner.span.into(),
            },
            // `import('m')` / `import('m', { with: … })` — AIM's `ImportExpression`: the
            // source expression and the optional options expression, `oxc`'s own fields.
            E::ImportExpression(import) => ExprIn::Import {
                source: Box::new(self.expression(&import.source)?),
                options: match import.options.as_ref() {
                    Some(options) => Some(Box::new(self.expression(options)?)),
                    None => None,
                },
                span: import.span.into(),
            },
            // `new.target` / `import.meta` — the raw spelling production builds from the two
            // names of `oxc`'s `MetaProperty`.
            E::MetaProperty(meta) => ExprIn::MetaProperty {
                raw: format!("{}.{}", meta.meta.name, meta.property.name),
                span: meta.span.into(),
            },
            // `function () {}` / `function* () {}` — AIM's `FunctionExpression`: the `oxc`
            // `Function` node's own fields.
            E::FunctionExpression(function) => ExprIn::Function {
                name: function
                    .id
                    .as_ref()
                    .map(|identifier| identifier.name.to_string()),
                params: self.function_expression_parameters(function)?,
                return_type: function.return_type.as_ref().map(|annotation| TypeAnnIn {
                    span: annotation.span.into(),
                    type_span: annotation.type_annotation.span().into(),
                    facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                        self.source,
                        &annotation.type_annotation,
                    ),
                }),
                body: function.body.as_deref().map(|body| {
                    BlockIn::new(
                        body.statements.iter().collect(),
                        body.directives
                            .iter()
                            .map(|directive| directive.directive.to_string())
                            .collect(),
                        body.span.into(),
                    )
                })?,
                is_async: function.r#async,
                is_generator: function.generator,
                span: function.span.into(),
            },
            // `this.#hidden` — AIM's `PrivateField`, whose `private_name` is the bare name
            // (`PrivateIdentifier` stores it without the `#`), the same reduction the typed
            // base's `SuffixExpression::private_name()` makes.
            E::PrivateFieldExpression(field) => ExprIn::PrivateField {
                object: Box::new(self.expression(&field.object)?),
                private_name: field.field.name.to_string(),
                optional: field.optional,
                span: field.span.into(),
            },
            // `<T>x` — the asserted type is its own `TSType`, and `TSType.span()` is the
            // range production's `type_from_span` stores.
            E::TSTypeAssertion(assertion) => ExprIn::TypeAssertion {
                expression: Box::new(self.expression(&assertion.expression)?),
                type_span: assertion.type_annotation.span().into(),
                span: assertion.span.into(),
            },
            E::UnaryExpression(unary) => ExprIn::Unary {
                operator: unary.operator.as_str(),
                argument: Box::new(self.expression(&unary.argument)?),
                span: unary.span.into(),
            },
            E::AwaitExpression(await_expression) => ExprIn::Await {
                argument: Box::new(self.expression(&await_expression.argument)?),
                span: await_expression.span.into(),
            },
            E::YieldExpression(yield_expression) => ExprIn::Yield {
                argument: match yield_expression.argument.as_ref() {
                    Some(argument) => Some(Box::new(self.expression(argument)?)),
                    None => None,
                },
                delegate: yield_expression.delegate,
                span: yield_expression.span.into(),
            },
            E::BinaryExpression(binary) => ExprIn::Binary {
                operator: binary.operator.as_str(),
                left: Box::new(self.expression(&binary.left)?),
                right: Box::new(self.expression(&binary.right)?),
                span: binary.span.into(),
            },
            E::LogicalExpression(logical) => ExprIn::Logical {
                operator: logical.operator.as_str(),
                left: Box::new(self.expression(&logical.left)?),
                right: Box::new(self.expression(&logical.right)?),
                span: logical.span.into(),
            },
            // `` tag`x${y}` `` — the grammar's other `call_expression` alternative. AIM stores
            // the quasi as a `TemplateLiteral`: the **raw** static fragments (one per hole plus
            // one: `n.quasis` is exactly that, as in `aim::frontend::expression::lower_template
            // _literal`) and the hole expressions. The quasi's own range and the whole
            // `tag`…`` range are two different fields of the AIM node, so both are answered.
            //
            // `tag<T>`x`` writes type arguments, and `aim::TaggedTemplateExpression` has no
            // field for them (production erases them on purpose — see
            // `aim::frontend::expression`'s `E::TaggedTemplateExpression` arm), so they are
            // dropped here exactly as they are dropped there.
            E::TaggedTemplateExpression(tagged) => ExprIn::TaggedTemplate {
                tag: Box::new(self.expression(&tagged.tag)?),
                quasis: tagged
                    .quasi
                    .quasis
                    .iter()
                    .map(|quasi| quasi.value.raw.to_string())
                    .collect(),
                substitutions: tagged
                    .quasi
                    .expressions
                    .iter()
                    .map(|expression| self.expression(expression))
                    .collect::<Option<Vec<ExprIn<&'p ox::Statement<'a>>>>>()?,
                quasi_span: tagged.quasi.span.into(),
                span: tagged.span.into(),
            },
            // `f(…)` — the written argument list, spreads kept apart, which is what
            // `aim::CallExpression.arguments` holds (`ETS2AIM-P3B.md` §4.2 G19: the
            // expression-only view shortens the arity on `f(...xs)`).
            //
            // The shared lowering builds the AIM node, so this arm only answers the list: the
            // callee is lifted through the same expression layer as everywhere else, and a
            // callee outside the slice (`super`, an arrow, …) refuses the whole call on both
            // bases.
            E::CallExpression(call) => self.call(call)?,
            E::StaticMemberExpression(member) => ExprIn::StaticMember {
                object: Box::new(self.expression(&member.object)?),
                property: member.property.name.to_string(),
                optional: member.optional,
                span: member.span.into(),
            },
            E::ComputedMemberExpression(member) => ExprIn::ComputedMember {
                object: Box::new(self.expression(&member.object)?),
                index: Box::new(self.expression(&member.expression)?),
                optional: member.optional,
                span: member.span.into(),
            },
            E::ConditionalExpression(conditional) => ExprIn::Conditional {
                test: Box::new(self.expression(&conditional.test)?),
                consequent: Box::new(self.expression(&conditional.consequent)?),
                alternate: Box::new(self.expression(&conditional.alternate)?),
                span: conditional.span.into(),
            },
            E::AssignmentExpression(assignment) => ExprIn::Assignment {
                target: self.assignment_target_in(&assignment.left)?,
                operator: assignment.operator.as_str(),
                right: Box::new(self.expression(&assignment.right)?),
                span: assignment.span.into(),
            },
            E::UpdateExpression(update) => ExprIn::Update {
                operator: update.operator.as_str(),
                target: Box::new(self.simple_assignment_target(&update.argument)?),
                prefix: update.prefix,
                span: update.span.into(),
            },
            E::TSNonNullExpression(non_null) => ExprIn::TsNonNull {
                expression: Box::new(self.expression(&non_null.expression)?),
                span: non_null.span.into(),
            },
            // P3C: a construction. Two shapes are outside the slice (`ExprIn::New`): a spread
            // argument (AIM has no slot — production would panic on `new C(...xs)`) and a callee
            // that is neither an identifier, `this` nor a parenthesised operand (the typed base
            // answers the callee as an `Atom`, and a member chain has no `AtomKind`).
            E::NewExpression(construction) => {
                let callee = match &construction.callee {
                    E::Identifier(_) | E::ThisExpression(_) => {
                        Box::new(self.expression(&construction.callee)?)
                    }
                    E::ParenthesizedExpression(inner) => ExprIn::Parenthesized {
                        expression: Box::new(self.expression(&inner.expression)?),
                        span: inner.span.into(),
                    }
                    .into(),
                    // G24: `new a.b.C()` — the callee is a member chain, which is exactly the
                    // `StaticMember` / `ComputedMember` / `PrivateField` node this base already
                    // lowers. An **optional** step is refused on both bases: TS rejects
                    // `new a?.b()`, and the typed chain builder refuses the same `?.`.
                    E::StaticMemberExpression(member) if !member.optional => {
                        Box::new(self.expression(&construction.callee)?)
                    }
                    E::ComputedMemberExpression(member) if !member.optional => {
                        Box::new(self.expression(&construction.callee)?)
                    }
                    E::PrivateFieldExpression(field) if !field.optional => {
                        Box::new(self.expression(&construction.callee)?)
                    }
                    _ => return None,
                };
                let mut arguments: Vec<ExprIn<&'p ox::Statement<'a>>> = Vec::new();
                for argument in &construction.arguments {
                    match argument {
                        ox::Argument::SpreadElement(_) => return None,
                        other => arguments.push(self.expression(other.as_expression()?)?),
                    }
                }
                ExprIn::New {
                    callee,
                    // `type_from_span`: the type's own range, which is both the `raw` bytes and
                    // the annotation's span (production stores the same range twice).
                    type_arguments: type_arguments_in(construction.type_arguments.as_deref()),
                    arguments,
                    span: construction.span.into(),
                }
            }
            // P3C: an array literal.
            E::ArrayExpression(array) => {
                let mut elements: Vec<ArrayElementIn<&'p ox::Statement<'a>>> = Vec::new();
                for element in &array.elements {
                    match element {
                        ox::ArrayExpressionElement::SpreadElement(spread) => {
                            elements.push(ArrayElementIn::Spread {
                                argument: Box::new(self.expression(&spread.argument)?),
                                span: spread.span.into(),
                            });
                        }
                        // `[a, , b]` — outside the slice on both bases: `oxc` stores the
                        // **comma's own span** (`oxc_parser-0.75.1/src/js/expression.rs:449`,
                        // `array_expression_element_elision(self.cur_token().span())`), which is
                        // what AIM carries, while the typed base answers the **gap between the
                        // two commas** — measured on `[1, , 3]`: `14..15` versus `13..14`.
                        ox::ArrayExpressionElement::Elision(_) => return None,
                        other => elements.push(ArrayElementIn::Expression(Box::new(
                            self.expression(other.as_expression()?)?,
                        ))),
                    }
                }
                ExprIn::Array {
                    elements,
                    span: array.span.into(),
                }
            }
            // P3C: `as` / `satisfies`. AIM stores the type annotation as its own range.
            E::TSAsExpression(cast) => ExprIn::Cast {
                expression: Box::new(self.expression(&cast.expression)?),
                type_span: cast.type_annotation.span().into(),
                operator: CastIn::As,
                span: cast.span.into(),
            },
            E::TSSatisfiesExpression(cast) => ExprIn::Cast {
                expression: Box::new(self.expression(&cast.expression)?),
                type_span: cast.type_annotation.span().into(),
                operator: CastIn::Satisfies,
                span: cast.span.into(),
            },
            // P3C: the object literal's entries. A method / `get` / `set` entry (its value is
            // a function body, which the typed base answers as `None`) and a shorthand (no
            // value expression at all) are refused on both bases, for the reasons written down
            // once in `ExprIn::Object`. A **string key** is admitted: `key` is
            // `self.text(property.key.span())`, the source spelling with its quotes, which is
            // the same answer the typed base's `ObjectEntry::key_text()` gives.
            E::ObjectExpression(object) => {
                let mut entries: Vec<ObjectEntryIn<&'p ox::Statement<'a>>> = Vec::new();
                for property in &object.properties {
                    match property {
                        ox::ObjectPropertyKind::ObjectProperty(property) => {
                            let key = self.text(property.key.span()).to_string();
                            let kind = match property.kind {
                                ox::PropertyKind::Init => PropertyKindIn::Init,
                                ox::PropertyKind::Get => PropertyKindIn::Get,
                                ox::PropertyKind::Set => PropertyKindIn::Set,
                            };
                            if property.shorthand {
                                // `{ a }`: the value is a copy of the key identifier, so the
                                // key token's range is the value's too.
                                entries.push(ObjectEntryIn::Shorthand {
                                    key,
                                    key_span: property.key.span().into(),
                                    span: property.span.into(),
                                });
                            } else if property.method || kind != PropertyKindIn::Init {
                                // `{ m() {} }` / `{ get a() {} }` — `oxc`'s own `method` flag;
                                // the value is the `Function` node whose fields AIM's
                                // `FunctionExpression` stores.
                                let ox::Expression::FunctionExpression(function) = &property.value
                                else {
                                    return None;
                                };
                                let body = function.body.as_deref()?;
                                entries.push(ObjectEntryIn::Method {
                                    key,
                                    computed: property.computed,
                                    kind,
                                    params: self.function_expression_parameters(function)?,
                                    return_type: function.return_type.as_ref().map(|annotation| {
                                        TypeAnnIn {
                                            span: annotation.span.into(),
                                            type_span: annotation.type_annotation.span().into(),
                                            facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                                                self.source,
                                                &annotation.type_annotation,
                                            ),
                                        }
                                    }),
                                    body: BlockIn::new(
                                        body.statements.iter().collect(),
                                        body.directives
                                            .iter()
                                            .map(|directive| directive.directive.to_string())
                                            .collect(),
                                        body.span.into(),
                                    ),
                                    is_async: function.r#async,
                                    is_generator: function.generator,
                                    // The `Function` node's own span: it starts **after** the key
                                    // (which is why the property keeps its own range too).
                                    function_span: function.span.into(),
                                    span: property.span.into(),
                                });
                            } else {
                                entries.push(ObjectEntryIn::Pair {
                                    key,
                                    computed: property.computed,
                                    value: Box::new(self.expression(&property.value)?),
                                    // Production's rule: an `Init` property whose value is a
                                    // function expression is a method.
                                    method: kind == PropertyKindIn::Init
                                        && matches!(
                                            property.value,
                                            ox::Expression::FunctionExpression(_)
                                        ),
                                    span: property.span.into(),
                                });
                            }
                        }
                        ox::ObjectPropertyKind::SpreadProperty(spread) => {
                            entries.push(ObjectEntryIn::Spread {
                                value: Box::new(self.expression(&spread.argument)?),
                                span: spread.span.into(),
                            });
                        }
                    }
                }
                ExprIn::Object {
                    entries,
                    span: object.span.into(),
                }
            }
            // P3C/G27: the arrow's payload. One shape stays outside the slice, and it is a
            // field the typed base cannot answer (not a budget decision): a **destructuring
            // parameter** — `Parameter.binding` would be a pattern, whose fields neither base
            // answers (`ArrowParam::name` returns `None`). The **written return type** is
            // inside: `annotation.span` is the `: T` range and `type_annotation.span()` the
            // `T`, the same pair every other annotation uses.
            //
            // The body is both spellings. `oxc` marks the expression one (`arrow.expression`),
            // and a block body is its `FunctionBody`: `statements` already excludes the
            // directive prologue, which is how `aim::Block` stores the two lists, and
            // `Directive.directive` is the spelling production stores. G27 taught the typed
            // base the same three fields.
            E::ArrowFunctionExpression(arrow) => {
                // `(a): number => a` — `annotation.span` is the `: T` range (what AIM stores
                // as the annotation's span) and `type_annotation.span()` the `T` (its `raw`),
                // the same pair the field and method annotations above use.
                let return_type = arrow.return_type.as_ref().map(|annotation| TypeAnnIn {
                    span: annotation.span.into(),
                    type_span: annotation.type_annotation.span().into(),
                    facts: crate::build::lower::ets2aim::frontend::legacy::type_facts_from_oxc(
                        self.source,
                        &annotation.type_annotation,
                    ),
                });
                let body = if arrow.expression {
                    match arrow.body.statements.first() {
                        Some(ox::Statement::ExpressionStatement(statement)) => {
                            ArrowBodyIn::Expression(Box::new(
                                self.expression(&statement.expression)?,
                            ))
                        }
                        _ => return None,
                    }
                } else {
                    ArrowBodyIn::Block(BlockIn::new(
                        arrow.body.statements.iter().collect(),
                        arrow
                            .body
                            .directives
                            .iter()
                            .map(|directive| directive.directive.to_string())
                            .collect(),
                        arrow.body.span.into(),
                    ))
                };
                ExprIn::Arrow {
                    return_type,
                    params: self.formal_parameters_in(&arrow.params)?,
                    body,
                    is_async: arrow.r#async,
                    span: arrow.span.into(),
                }
            }
            // `` `a${x}b` `` — a plain template literal. AIM stores the **raw** static
            // fragments (one per hole plus one: `oxc`'s `TemplateElement.value.raw`, the
            // same spelling `aim::frontend::expression::lower_template_literal` stores) and
            // the hole expressions, so every field is answered here.
            E::TemplateLiteral(template) => ExprIn::Template {
                quasis: template
                    .quasis
                    .iter()
                    .map(|quasi| quasi.value.raw.to_string())
                    .collect(),
                substitutions: template
                    .expressions
                    .iter()
                    .map(|expression| self.expression(expression))
                    .collect::<Option<Vec<ExprIn<&'p ox::Statement<'a>>>>>()?,
                span: template.span.into(),
            },
            // `a?.b` / `a?.[k]` / `a?.b()`: `oxc` wraps the whole chain in one
            // `ChainExpression` whose `expression` is the **outermost** `ChainElement`, and a
            // `ChainElement` holds the next one down as its `object` / `callee`. That is the
            // same nesting `aim::frontend`'s `lower_chain_element` walks, so the payload is
            // built by [`OxcInput::chain_element`] — the typed base folds its flat suffix chain
            // into the identical shape (`ExprIn::Chain`).
            E::ChainExpression(chain) => ExprIn::Chain {
                expression: Box::new(self.chain_element(&chain.expression)?),
                span: chain.span.into(),
            },
            // `class { … }` / `class C { … }` in expression position: AIM's
            // `ClassExpression` wraps a whole `ClassDeclaration`, so the payload is the same
            // [`ClassIn`] a class declaration builds and both go through `lower_class`.
            E::ClassExpression(class) => ExprIn::Class {
                class: Box::new(self.class_in(class)?),
                span: class.span.into(),
            },
            // Everything still outside the slice — a function / generator expression,
            // `import(…)`, the `<T>x` assertion, `import.meta` — is refused on both bases: the
            // typed base answers the category but not the payload (`ETS2AIM-P3B.md` §4,
            // `ETS2AIM-P3C.md` §5, `ETS2AIM-CALL.md` §3).
            _ => return None,
        };
        Some(built)
    }
}
impl<'p, 'a> OxcInput<'p, 'a> {
    /// One written call: the callee lifted through the expression layer, the arguments with
    /// spreads in place, and the written type arguments (§ [`E::CallExpression`]'s comment).
    /// Shared by the plain call arm and [`OxcInput::chain_element`], because `oxc` says a
    /// chain's call element *is* a `CallExpression`.
    fn call(&self, call: &'p ox::CallExpression<'a>) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        let mut arguments: Vec<ArgumentIn<&'p ox::Statement<'a>>> = Vec::new();
        for argument in &call.arguments {
            match argument {
                ox::Argument::SpreadElement(spread) => arguments.push(ArgumentIn::Spread {
                    argument: Box::new(self.expression(&spread.argument)?),
                    span: spread.span.into(),
                }),
                other => arguments.push(ArgumentIn::Expression(Box::new(
                    self.expression(other.as_expression()?)?,
                ))),
            }
        }
        Some(ExprIn::Call {
            callee: Box::new(self.expression(&call.callee)?),
            arguments,
            // `f<T>(x)`: `type_from_span` — the type's own range is both the `raw` bytes and
            // the annotation's span, which is what production stores.
            type_arguments: type_arguments_in(call.type_arguments.as_deref()),
            optional: call.optional,
            span: call.span.into(),
        })
    }

    /// One `ChainElement` as an [`ExprIn`] — the five variants `aim::frontend`'s
    /// `lower_chain_element` also splits on. A private member step is `PrivateField` with the
    /// bare name, the same node a non-optional `a.#hidden` builds.
    fn chain_element(
        &self,
        element: &'p ox::ChainElement<'a>,
    ) -> Option<ExprIn<&'p ox::Statement<'a>>> {
        Some(match element {
            ox::ChainElement::CallExpression(call) => self.call(call)?,
            ox::ChainElement::TSNonNullExpression(non_null) => ExprIn::TsNonNull {
                expression: Box::new(self.expression(&non_null.expression)?),
                span: non_null.span.into(),
            },
            ox::ChainElement::ComputedMemberExpression(member) => ExprIn::ComputedMember {
                object: Box::new(self.expression(&member.object)?),
                index: Box::new(self.expression(&member.expression)?),
                optional: member.optional,
                span: member.span.into(),
            },
            ox::ChainElement::StaticMemberExpression(member) => ExprIn::StaticMember {
                object: Box::new(self.expression(&member.object)?),
                property: member.property.name.to_string(),
                optional: member.optional,
                span: member.span.into(),
            },
            ox::ChainElement::PrivateFieldExpression(field) => ExprIn::PrivateField {
                object: Box::new(self.expression(&field.object)?),
                private_name: field.field.name.to_string(),
                optional: field.optional,
                span: field.span.into(),
            },
        })
    }
}
