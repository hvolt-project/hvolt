//! Binding patterns — the tree a declaration, a parameter or an assignment target binds.
//!
//! Two node families spell the same thing, and this module answers both through one
//! type. The split is the grammar's, not this layer's:
//!
//! * the **pattern** family — `variable_declarator`'s `( identifier / _destructuring_pattern )`
//!   (`grammar/typescript.abnf:434`): `OBJECT_PATTERN` / `ARRAY_PATTERN`, whose entries are
//!   `PAIR_PATTERN` / `SHORTHAND_PROPERTY_IDENTIFIER_PATTERN` / `OBJECT_ASSIGNMENT_PATTERN` /
//!   `REST_PATTERN` (`:545-563`), with `ASSIGNMENT_PATTERN` for a default (`:549`);
//! * the **expression** family — `pattern = ( _lhs_expression / rest_pattern )` (`:866`),
//!   the shape a **parameter** and an **assignment target** write: `OBJECT` / `ARRAY`, whose
//!   entries are `PAIR` / `SHORTHAND_PROPERTY_IDENTIFIER` / `SPREAD_ELEMENT` (`:540-557`),
//!   with an `ASSIGNMENT_EXPRESSION` tail for a default.
//!
//! The consumer's target shape is `aim::BindingPattern`
//! (`src/aim/node.rs:679`: `Identifier` / `Object` / `Array` / `Assignment` / `Member`) plus
//! its three span-carrying children (`ObjectBinding` / `ArrayBinding` / `BindingAssignment`).
//! Every one of those is answerable here, and the two families are flattened into the same
//! answer:
//!
//! | AIM field | pattern family | expression family |
//! |---|---|---|
//! | `Identifier(name)` | `identifier` token | `_IDENTIFIER` below `PRIMARY_EXPRESSION` |
//! | `ObjectBinding.properties` | `PAIR_PATTERN` / `SHORTHAND_…_PATTERN` | `PAIR` / `SHORTHAND_…` |
//! | `ObjectBinding.rest` | `REST_PATTERN` | `SPREAD_ELEMENT` |
//! | `ArrayBinding.elements` | `ARRAY_PATTERN`'s `PATTERN`s (holes are commas) | `ARRAY`'s `EXPRESSION`s |
//! | `BindingAssignment{left,right,span}` | `ASSIGNMENT_PATTERN` / `OBJECT_ASSIGNMENT_PATTERN` | `ASSIGNMENT_EXPRESSION` tail |
//! | `Member(Expression)` | — (grammar forbids) | a member expression as an array target |
//!
//! A rest element keeps its **target** rather than a name here: `aim::ObjectBinding.rest` /
//! `aim::ArrayBinding.rest` are `Option<String>`, so only an identifier target fits, and the
//! consumer decides that. A default keeps its right-hand side as an [`Expr`] handle, because
//! the two bases lower expressions through their own handle and this layer must not lower.

use crate::syntax::generated::{SyntaxKind, SyntaxNode};

use super::decl::first_name_token;
use super::expr::Expr;
use super::{child_of_kind, content_span, content_text, structural_children, structural_tokens};

/// One written binding pattern, flattened to the shape `aim::BindingPattern` stores.
#[derive(Debug, Clone)]
pub struct BindingPattern {
    kind: BindingKind,
}

/// What a binding position binds — the five shapes `aim::BindingPattern` has.
#[derive(Debug, Clone)]
pub enum BindingKind {
    /// A plain name. The span is the name token's own range (the range the declarator's
    /// name occupies), carried because a caller that needs a coordinate should not have to
    /// recover it from the declarator's start plus a length.
    Identifier { name: String, span: (usize, usize) },
    /// `{ … }`
    Object(ObjectBindingPattern),
    /// `[ … ]`
    Array(ArrayBindingPattern),
    /// `a = expr` / `a: b = expr` — a default. `left` is the binding the default attaches
    /// to, `span` the whole `a = expr` range (the `ASSIGNMENT_PATTERN` /
    /// `OBJECT_ASSIGNMENT_PATTERN` / `ASSIGNMENT_EXPRESSION` extent, which is what `oxc`
    /// reports as `AssignmentPattern.span`).
    Assignment(AssignmentBindingPattern),
    /// `...x` — a rest element. The parent object / array owns it; a top-level rest is a
    /// rest **parameter**, whose `...` is
    /// [`Parameter::is_rest`](super::decl::Parameter::is_rest)'s bit and whose binding is
    /// [`BindingPattern::without_rest`].
    Rest {
        target: Box<BindingPattern>,
        span: (usize, usize),
    },
    /// A **member target** on the left of a destructuring assignment (`[a.b] = xs`).
    /// `aim::BindingPattern` keeps it as the expression it is (`Member(Expression)`), and the
    /// grammar reaches it only through the expression family.
    Expression(Expr),
}

/// `{ a, b: c, ...rest }` — `aim::ObjectBinding`'s three fields.
#[derive(Debug, Clone)]
pub struct ObjectBindingPattern {
    /// `(key, binding)` in source order. The key is what `aim` stores: the identifier's
    /// name, or — for a string / numeric / computed key — the key's **source spelling**,
    /// which is the reduction production's `binding_key_name` makes.
    pub properties: Vec<(String, BindingPattern)>,
    pub rest: Option<Box<BindingPattern>>,
    pub span: (usize, usize),
}

/// `[a, , b]` — `aim::ArrayBinding`'s three fields.
#[derive(Debug, Clone)]
pub struct ArrayBindingPattern {
    /// One slot per written position; a hole (`[a, , b]`) is `None`.
    pub elements: Vec<Option<BindingPattern>>,
    pub rest: Option<Box<BindingPattern>>,
    pub span: (usize, usize),
}

/// `a = expr` — `aim::BindingAssignment`'s three fields.
#[derive(Debug, Clone)]
pub struct AssignmentBindingPattern {
    pub left: Box<BindingPattern>,
    pub right: Expr,
    pub span: (usize, usize),
}

impl BindingPattern {
    /// Read one binding position. `None` when the position holds something this layer does
    /// not answer (a shape no `aim::BindingPattern` variant can hold), which the consumer
    /// turns into a symmetric refusal.
    pub(crate) fn new(node: &SyntaxNode) -> Option<BindingPattern> {
        read(node)
    }

    /// A one-identifier pattern (the `let x` / `x =>` / `f(x)` spelling).
    pub(crate) fn identifier(name: String, span: (usize, usize)) -> BindingPattern {
        BindingPattern {
            kind: BindingKind::Identifier { name, span },
        }
    }

    pub fn kind(&self) -> &BindingKind {
        &self.kind
    }

    /// `...x` → `x`; every other shape answers itself. A rest **parameter**'s binding is
    /// the target, with the `...` on
    /// [`Parameter::is_rest`](super::decl::Parameter::is_rest).
    pub fn without_rest(&self) -> &BindingPattern {
        match &self.kind {
            BindingKind::Rest { target, .. } => target,
            _ => self,
        }
    }

    /// Widen a top-level object / array pattern to `end`.
    ///
    /// `oxc` hangs a binding's type annotation **on the `BindingPattern`**, so its
    /// `ObjectPattern.span` / `ArrayPattern.span` cover `{ a }: T` through the `T` —
    /// which is the range production stores in `aim::ObjectBinding.span` /
    /// `aim::ArrayBinding.span`. The grammar writes the annotation as a **sibling** of
    /// the pattern (`_PARAMETER_NAME`'s / `VARIABLE_DECLARATOR`'s `TYPE_ANNOTATION`), so
    /// the reader widens the one structural pattern the annotation attaches to and leaves
    /// every nested pattern inside it untouched. A plain identifier has no AIM span and
    /// answers itself.
    pub(crate) fn extend_to(self, end: usize) -> BindingPattern {
        let kind = match self.kind {
            BindingKind::Object(mut object) => {
                object.span.1 = object.span.1.max(end);
                BindingKind::Object(object)
            }
            BindingKind::Array(mut array) => {
                array.span.1 = array.span.1.max(end);
                BindingKind::Array(array)
            }
            other => other,
        };
        BindingPattern { kind }
    }

    /// The name when this pattern is one identifier; `None` for every structural shape.
    pub fn identifier_name(&self) -> Option<&str> {
        match &self.kind {
            BindingKind::Identifier { name, .. } => Some(name),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// Read one binding position: a `_DESTRUCTURING_PATTERN`, a `PATTERN`, an `OBJECT` /
/// `ARRAY` expression, an `EXPRESSION` in a target position, or a bare identifier node.
fn read(node: &SyntaxNode) -> Option<BindingPattern> {
    let form = binding_form(node);
    let kind = match form.kind() {
        // The pattern family.
        SyntaxKind::OBJECT_PATTERN | SyntaxKind::OBJECT => BindingKind::Object(object(&form)?),
        SyntaxKind::ARRAY_PATTERN | SyntaxKind::ARRAY => BindingKind::Array(array(&form)?),
        SyntaxKind::ASSIGNMENT_PATTERN | SyntaxKind::OBJECT_ASSIGNMENT_PATTERN => {
            BindingKind::Assignment(assignment(&form)?)
        }
        SyntaxKind::REST_PATTERN | SyntaxKind::SPREAD_ELEMENT => {
            let target = structural_children(&form).next()?;
            BindingKind::Rest {
                target: Box::new(read(&target)?),
                span: content_span(&form),
            }
        }
        // The expression family: an `EXPRESSION` leaf whose head is an identifier, an
        // object / array literal, a default, or a member target.
        SyntaxKind::EXPRESSION => return read_expression(&form),
        // A plain name. `_IDENTIFIER` is a node (`_identifier = ( undefined !_idc /
        // identifier )`), so the token is one level down; `first_name_token` is the one
        // reader that answers both spellings and skips decorators / annotations.
        _ => {
            let name = first_name_token(&form)?;
            BindingKind::Identifier {
                name,
                span: content_span(&form),
            }
        }
    };
    Some(BindingPattern { kind })
}

/// Descend the wrappers a binding position sits behind, and stop at the node that carries
/// the shape.
///
/// `_DESTRUCTURING_PATTERN` (a declarator's pattern), `PATTERN` (`pattern = …`), and
/// `_LHS_EXPRESSION > PRIMARY_EXPRESSION` (the expression family's chain) are one-child
/// wrappers; `_PARAMETER_NAME` also carries the three parameter-property modifiers as
/// tokens, so it is descended by kind rather than by transparency.
fn binding_form(node: &SyntaxNode) -> SyntaxNode {
    let mut current = node.clone();
    loop {
        let next = match current.kind() {
            SyntaxKind::PATTERN
            | SyntaxKind::_DESTRUCTURING_PATTERN
            | SyntaxKind::_LHS_EXPRESSION
            | SyntaxKind::_EXPR_HEAD
            | SyntaxKind::PRIMARY_EXPRESSION
            | SyntaxKind::_PARAMETER_NAME => structural_children(&current).next(),
            _ => None,
        };
        match next {
            Some(child) => current = child,
            None => return current,
        }
    }
}

/// `{ … }`, from either family.
fn object(node: &SyntaxNode) -> Option<ObjectBindingPattern> {
    let mut properties: Vec<(String, BindingPattern)> = Vec::new();
    let mut rest: Option<Box<BindingPattern>> = None;
    for child in structural_children(node) {
        match child.kind() {
            // `key: binding` — the pattern family spells the same entry `PAIR_PATTERN`,
            // whose value is a `PATTERN` or an `ASSIGNMENT_PATTERN`; the expression family
            // spells it `PAIR`, whose value is an `EXPRESSION`.
            SyntaxKind::PAIR | SyntaxKind::PAIR_PATTERN => {
                let property = child_of_kind(&child, &[SyntaxKind::_PROPERTY_NAME])?;
                let key = content_text(&property);
                let value = structural_children(&child)
                    .find(|inner| inner.kind() != SyntaxKind::_PROPERTY_NAME)?;
                properties.push((key, read(&value)?));
            }
            // `{ a }` — the key and the binding are the same name token.
            SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER
            | SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER_PATTERN => {
                let name = first_name_token(&child)?;
                properties.push((
                    name.clone(),
                    BindingPattern::identifier(name, content_span(&child)),
                ));
            }
            // `{ a = 1 }` — the key is the left binding's name and the value is the
            // default. `object_assignment_pattern = ( shorthand_property_identifier_pattern
            // / _destructuring_pattern ) _ eq _ expression` (`:551`).
            SyntaxKind::OBJECT_ASSIGNMENT_PATTERN => {
                let left = structural_children(&child)
                    .find(|inner| inner.kind() != SyntaxKind::EXPRESSION)?;
                if !matches!(
                    left.kind(),
                    SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER_PATTERN
                ) {
                    return None;
                }
                let key = first_name_token(&left)?;
                properties.push((key, read(&child)?));
            }
            // `...rest` — the pattern family spells it `REST_PATTERN`, the expression
            // family `SPREAD_ELEMENT`.
            SyntaxKind::REST_PATTERN | SyntaxKind::SPREAD_ELEMENT => {
                if rest.is_some() {
                    return None;
                }
                rest = Some(Box::new(read(&child)?));
            }
            // `{ m() {} }` in a target position has no binding shape.
            _ => return None,
        }
    }
    Some(ObjectBindingPattern {
        properties,
        rest,
        span: content_span(node),
    })
}

/// `[ … ]`, from either family.
///
/// The written slots are the structural children (a `PATTERN`, an `ASSIGNMENT_PATTERN` or
/// an `EXPRESSION`); the **holes** are commas with no child between them, so a child's slot
/// index is the number of commas in front of it. A trailing comma is a separator, not a
/// hole (`[a,]` writes one element), which is why the tail contributes `commas - 1` holes.
fn array(node: &SyntaxNode) -> Option<ArrayBindingPattern> {
    let commas: Vec<usize> = structural_tokens(node)
        .filter(|token| token.kind() == SyntaxKind::COMMA)
        .map(|token| u32::from(token.text_range().start()) as usize)
        .collect();
    let children: Vec<SyntaxNode> = structural_children(node).collect();
    let mut elements: Vec<Option<BindingPattern>> = Vec::new();
    let mut rest: Option<Box<BindingPattern>> = None;
    let mut last_end: Option<usize> = None;
    for child in &children {
        let start = content_span(child).0;
        let index = commas.iter().filter(|comma| **comma < start).count();
        // `array_pattern`'s elements are `pattern`s, and a rest element is the
        // `rest_pattern` alternative of `pattern` — so it sits behind a `PATTERN` wrapper
        // here (the object pattern lists `rest_pattern` directly, which is why that loop can
        // read the child's own kind).
        let form = binding_form(child);
        if matches!(
            form.kind(),
            SyntaxKind::REST_PATTERN | SyntaxKind::SPREAD_ELEMENT
        ) {
            if rest.is_some() {
                return None;
            }
            rest = Some(Box::new(read(&form)?));
            last_end = Some(content_span(child).1);
            continue;
        }
        // A second binding in one slot is not a shape this grammar writes.
        if index < elements.len() {
            return None;
        }
        while elements.len() < index {
            elements.push(None);
        }
        elements.push(Some(read(child)?));
        last_end = Some(content_span(child).1);
    }
    // Holes with no child behind them: `[a, ,]` writes one, `[a,]` none.
    let tail = match last_end {
        Some(end) => commas.iter().filter(|comma| **comma >= end).count(),
        None => commas.len(),
    };
    let holes = if children.is_empty() {
        tail
    } else {
        tail.saturating_sub(1)
    };
    for _ in 0..holes {
        elements.push(None);
    }
    Some(ArrayBindingPattern {
        elements,
        rest,
        span: content_span(node),
    })
}

/// `a = expr`, from either family.
fn assignment(node: &SyntaxNode) -> Option<AssignmentBindingPattern> {
    let right = child_of_kind(node, &[SyntaxKind::EXPRESSION])?;
    let left = structural_children(node).find(|child| child.kind() != SyntaxKind::EXPRESSION)?;
    Some(AssignmentBindingPattern {
        left: Box::new(read(&left)?),
        right: Expr::new(&right)?,
        span: content_span(node),
    })
}

/// One `EXPRESSION` in a binding position: a default, a member target, or (through its
/// head) an identifier / object / array.
fn read_expression(node: &SyntaxNode) -> Option<BindingPattern> {
    let children: Vec<SyntaxNode> = structural_children(node).collect();
    let head = children.first()?;
    if children.len() == 1 {
        return read(head);
    }
    // `a = 1` — exactly one tail, and it is the assignment tail. The `ASSIGNMENT_EXPRESSION`
    // node's own range starts at `=`; the default's range is the whole `EXPRESSION`
    // (`a = 1`), which is the range `oxc` reports as `AssignmentPattern.span`.
    if let [tail] = &children[1..] {
        if tail.kind() == SyntaxKind::_EXPR_TAIL {
            let inner = structural_children(tail).next()?;
            if inner.kind() == SyntaxKind::ASSIGNMENT_EXPRESSION {
                return Some(BindingPattern {
                    kind: BindingKind::Assignment(AssignmentBindingPattern {
                        left: Box::new(read(head)?),
                        right: Expr::new(&child_of_kind(&inner, &[SyntaxKind::EXPRESSION])?)?,
                        span: content_span(node),
                    }),
                });
            }
        }
    }
    // Everything else with a tail is a member (or a call / cast) — an assignment target
    // AIM keeps as the expression it is.
    Some(BindingPattern {
        kind: BindingKind::Expression(Expr::new(node)?),
    })
}
