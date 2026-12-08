//! Type navigation: the four-hop wrapper chain, answered in one call.
//!
//! `TYPE-FAMILY-REPORT.md` A.6 is `Map<string, number>`:
//!
//! ```text
//! TYPE > _TYPE_HEAD > PRIMARY_TYPE > GENERIC_TYPE > [_TYPE_IDENTIFIER "Map"][TYPE_ARGUMENTS]
//! ```
//!
//! Four wrappers, each with exactly one child, to reach two facts: the name and
//! the arguments. [`Ty::name`] and [`Ty::type_arguments`] are those facts, one
//! call each; the four layers are proven correct once, here, instead of at
//! every call site.
//!
//! ## Heads and tails are kept apart on purpose
//!
//! `type = _type_head *( _ _type_tail )`, exactly like expressions. `string |
//! number` is `[head string][tail union number]`. S3 exposes that as
//! [`Ty::tails`] and [`Ty::members`] (a flat member list, no precedence claim);
//! turning the chain into a precedence tree — `A | B & C` → `|(A, &(B, C))` —
//! is S4 and is deliberately *not* done here, because a half-restored tree is
//! worse than an honest chain.

use rowan::NodeOrToken;

use crate::syntax::generated::{SyntaxKind, SyntaxNode};

use super::prec::{self, Assoc, TypeOp};
use super::{
    child_of_kind, children_of_kind, structural_children, structural_tokens, token_text, Node,
};

/// The shape of a type's head, at the altitude a consumer cares about. The
/// grammar has 16 `primary_type` alternatives plus 7 `_type_head` ones; the
/// facade keeps the ones that answer a real question and folds the rest into
/// [`TyForm::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TyForm {
    /// `Foo`
    Identifier,
    /// `A.B`
    Nested,
    /// `string`, `number`, `void`, …
    Predefined,
    /// `Map<string, number>`
    Generic,
    /// `"a"`, `42`, `true`
    Literal,
    /// `typeof x`
    TypeQuery,
    /// `keyof K`
    Keyof,
    /// `(a: string) => number`
    Function,
    /// `{ a: number }`
    Object,
    /// `{ [K in T]: U }` — a **mapped** type (`mapped_type`). The parser routes
    /// `{` through `lookAhead(isStartOfMappedType)` before the object-type
    /// branch (TypeScript `typescript.js:34760`), so the two never share a node
    /// kind; `10605083` is anchored on this form and `10605040` on
    /// [`TyForm::Object`].
    Mapped,
    /// `[A, B]`
    Tuple,
    /// `` `a${T}` ``
    TemplateLiteral,
    /// `readonly T`
    Readonly,
    /// `infer T`
    Infer,
    /// `new () => T`
    Constructor,
    /// `this`
    This,
    /// `(T)`
    Parenthesized,
    /// `v is string` — a type **predicate**. `_call_signature` allows
    /// `type_predicate_annotation` where a return type goes
    /// (`typescript.abnf:643`), and this is the form the head then has.
    TypePredicate,
    Other,
}

/// The tail variants of `_type_tail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TyTailKind {
    Conditional,
    Union,
    Intersection,
    Lookup,
    Array,
}

/// One `_TYPE_TAIL`, split to its concrete node.
#[derive(Debug, Clone)]
pub struct TyTail {
    kind: TyTailKind,
    node: Node,
}

impl TyTail {
    pub fn kind(&self) -> TyTailKind {
        self.kind
    }

    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// A `TYPE` node, a bare `_TYPE_HEAD` (which is what a union/intersection tail
/// carries as its member), or a `TYPE_PREDICATE` (the one annotation that is not a
/// `type`: `: value is string` on a signature). A `Ty` from [`Ty::new_reference`]
/// wraps a type **reference** instead — the three spellings an interface heritage
/// writes, which are not `type`s.
#[derive(Debug, Clone)]
pub struct Ty {
    node: SyntaxNode,
}

impl Ty {
    /// Wrap a `TYPE`, `_TYPE_HEAD` or `TYPE_PREDICATE` node.
    ///
    /// `TYPE_PREDICATE` is here because it is what a `: value is string` return
    /// annotation holds, which is the node the return-type accessors hand out
    /// ([`crate::syntax::ast::Member::return_type`]). Its
    /// [`Ty::span`] is the predicate's own range (`value is string`), which is the range
    /// `oxc` reports as a `TSType`'s span, and its [`Ty::form`] is
    /// [`TyForm::TypePredicate`].
    pub(crate) fn new(node: &SyntaxNode) -> Option<Ty> {
        match node.kind() {
            SyntaxKind::TYPE | SyntaxKind::_TYPE_HEAD | SyntaxKind::TYPE_PREDICATE => {
                Some(Ty { node: node.clone() })
            }
            _ => None,
        }
    }

    /// Wrap the three **type-reference** spellings that are not a `type`: the bare name
    /// (`_TYPE_IDENTIFIER`), the qualified name (`NESTED_TYPE_IDENTIFIER`) and the instantiated
    /// name (`GENERIC_TYPE`).
    ///
    /// One grammar rule writes a reference instead of a type: `extends_type_clause =
    /// extends_kw !_idc _ ( _type_identifier / nested_type_identifier / generic_type ) _ *( _
    /// ( comma _ … ) )` (`typescript.abnf:969-970`), the `interface` heritage. The upstream
    /// parser turns each entry into a `TSTypeReference(expression, typeParamInst)` there
    /// (`ParseTsInterfaceExtends`, `parser/statementParser.cpp:845-899`).
    ///
    /// [`Ty::new`] stays the `type` reader on purpose: the C0 walk classifies every node by
    /// exactly one class and asks `Ty::new(node).is_some()` for the type class
    /// (`query/walk.rs`, `classify`), so widening that door would reclassify every
    /// `_TYPE_IDENTIFIER` / `NESTED_TYPE_IDENTIFIER` / `GENERIC_TYPE` node in the tree. This is
    /// the narrower door for the one clause that writes references; `form` / `name` /
    /// `type_arguments` / `span` / `text` answer a reference the same way they answer a type
    /// (`form` reports `Identifier` / `Nested` / `Generic`).
    pub(crate) fn new_reference(node: &SyntaxNode) -> Option<Ty> {
        match node.kind() {
            SyntaxKind::_TYPE_IDENTIFIER
            | SyntaxKind::NESTED_TYPE_IDENTIFIER
            | SyntaxKind::GENERIC_TYPE => Some(Ty { node: node.clone() }),
            _ => None,
        }
    }

    pub fn debug_name(&self) -> String {
        super::kind_name(self.node.kind())
    }

    pub fn text(&self) -> String {
        // The bytes of `span()`, not the node's raw text — see
        // `super::content_text`.
        super::content_text(&self.node)
    }

    /// The type's own byte range — the `TYPE` node, trivia trimmed. This is
    /// `aim::TypeAnnotation.raw`'s counterpart; the `: T` range that
    /// `aim::TypeAnnotation.span` holds is
    /// [`super::Declarator::type_annotation_span`] /
    /// [`super::Member::return_type_span`] / [`super::Parameter::type_annotation_span`].
    pub fn span(&self) -> (usize, usize) {
        super::content_span(&self.node)
    }

    /// The head node with every transparent wrapper looked through: for
    /// `Map<string, number>` this is the `GENERIC_TYPE`.
    ///
    /// A `TYPE_PREDICATE` is not a wrapper (`v is string` is three children), so it is its
    /// own head and [`Ty::form`] answers [`TyForm::TypePredicate`] for it.
    pub fn head(&self) -> Option<Node> {
        let head = match self.node.kind() {
            SyntaxKind::TYPE => child_of_kind(&self.node, &[SyntaxKind::_TYPE_HEAD])?,
            _ => self.node.clone(),
        };
        Some(Node::new(super::unwrap_node(&head)))
    }

    /// The head's shape. One call, no `_TYPE_HEAD` in sight: the caller asks
    /// "what kind of type is this", and gets an enum it can `match` without
    /// the compiler letting a new grammar alternative through silently.
    pub fn form(&self) -> TyForm {
        let head = match self.head() {
            Some(head) => head,
            None => return TyForm::Other,
        };
        match head.raw().kind() {
            SyntaxKind::_TYPE_IDENTIFIER => TyForm::Identifier,
            SyntaxKind::NESTED_TYPE_IDENTIFIER => TyForm::Nested,
            SyntaxKind::PREDEFINED_TYPE => TyForm::Predefined,
            SyntaxKind::GENERIC_TYPE => TyForm::Generic,
            SyntaxKind::LITERAL_TYPE => TyForm::Literal,
            SyntaxKind::TYPE_QUERY => TyForm::TypeQuery,
            SyntaxKind::INDEX_TYPE_QUERY => TyForm::Keyof,
            SyntaxKind::FUNCTION_TYPE => TyForm::Function,
            SyntaxKind::MAPPED_TYPE => TyForm::Mapped,
            SyntaxKind::OBJECT_TYPE => TyForm::Object,
            SyntaxKind::TUPLE_TYPE => TyForm::Tuple,
            SyntaxKind::TEMPLATE_LITERAL_TYPE => TyForm::TemplateLiteral,
            SyntaxKind::READONLY_TYPE => TyForm::Readonly,
            SyntaxKind::INFER_TYPE => TyForm::Infer,
            SyntaxKind::CONSTRUCTOR_TYPE => TyForm::Constructor,
            SyntaxKind::THIS_TYPE => TyForm::This,
            SyntaxKind::PARENTHESIZED_TYPE => TyForm::Parenthesized,
            SyntaxKind::TYPE_PREDICATE => TyForm::TypePredicate,
            _ => TyForm::Other,
        }
    }

    /// One call: the type's name. `None` for shapes without a name
    /// (`(a) => b`, `{ a: 1 }`, `[A]`).
    pub fn name(&self) -> Option<String> {
        let head = self.head()?;
        head_name(head.raw())
    }

    /// One call: the type arguments. `Map<string, number>` → two `Ty`s. Empty
    /// for every shape that is not `GENERIC_TYPE`.
    /// The leftmost identifiers of every dotted type-name chain inside this type:
    /// `A.B` answers `["A"]`, `A.B.C` answers `["A"]`, `Array<A.B>` answers `["A"]`, and a
    /// bare `Foo` answers nothing.
    ///
    /// This is the binder's reference rule read off the tree instead of the bytes
    /// (`binder/binder.cpp:317-345`): `ParseTsTypeReferenceOrQuery`
    /// (`parser/parserImpl.cpp:1207-1218`) calls `SetReference()` on the **leftmost**
    /// identifier and `ParseTsQualifiedReference` (`:1138-1165`) nests the rest to the right,
    /// so a qualified chain's root is the reference while a plain `TSTypeReference` /
    /// `TSTypeQuery` is skipped. [`Ty::name`] cannot answer this: it returns the whole dotted
    /// name (`A.B`, `head_name:318-329`), which is the wrong side of the chain.
    ///
    /// Two node shapes carry a chain:
    ///
    /// * `NESTED_TYPE_IDENTIFIER` -- `nested_type_identifier = (identifier / nested_identifier)
    ///   _ dot _ _type_identifier` (`generated/grammar.rs:3932`), so its leftmost segment is
    ///   always an identifier;
    /// * `NESTED_IDENTIFIER` under a `TYPE_QUERY` -- `typeof ns.obj` builds the same chain one
    ///   grammar production over (`member_expression_alias`, `:444`). An import type's
    ///   qualifier is the one chain the parser does **not** mark (`:700-716` has no
    ///   `SetReference`), so it is not collected.
    ///
    /// The answer is a set in source order, first occurrence kept -- what
    /// `aim::TypeFacts::references` stores.
    pub fn qualified_roots(&self) -> Vec<String> {
        let mut roots: Vec<String> = Vec::new();
        for node in self.node.descendants() {
            let qualified = match node.kind() {
                SyntaxKind::NESTED_TYPE_IDENTIFIER => true,
                // `nested_identifier = identifier *( dot _ property_identifier )` also
                // matches a **bare** identifier (zero repetitions), which is how `typeof Foo`
                // parses; the binder marks only a dotted chain, so the dot is the test.
                SyntaxKind::NESTED_IDENTIFIER => {
                    node.children_with_tokens()
                        .any(|element| element.kind() == SyntaxKind::DOT)
                        && node
                            .ancestors()
                            .any(|ancestor| ancestor.kind() == SyntaxKind::TYPE_QUERY)
                }
                _ => false,
            };
            if !qualified {
                continue;
            }
            if let Some(root) = first_identifier_token(&node) {
                if !roots.iter().any(|seen| seen == &root) {
                    roots.push(root);
                }
            }
        }
        roots
    }

    pub fn type_arguments(&self) -> Vec<Ty> {
        let head = match self.head() {
            Some(head) => head,
            None => return Vec::new(),
        };
        if head.raw().kind() != SyntaxKind::GENERIC_TYPE {
            return Vec::new();
        }
        let arguments = match child_of_kind(head.raw(), &[SyntaxKind::TYPE_ARGUMENTS]) {
            Some(arguments) => arguments,
            None => return Vec::new(),
        };
        children_of_kind(&arguments, &[SyntaxKind::TYPE])
            .iter()
            .filter_map(Ty::new)
            .collect()
    }

    /// The tail list: `string[]` → one [`TyTailKind::Array`]; `A | B` → one
    /// [`TyTailKind::Union`].
    pub fn tails(&self) -> Vec<TyTail> {
        if self.node.kind() != SyntaxKind::TYPE {
            return Vec::new();
        }
        structural_children(&self.node)
            .filter(|child| child.kind() == SyntaxKind::_TYPE_TAIL)
            .filter_map(|tail| {
                let inner = super::unwrap_node(&tail);
                let kind = match inner.kind() {
                    SyntaxKind::CONDITIONAL_TYPE => TyTailKind::Conditional,
                    SyntaxKind::UNION_TYPE => TyTailKind::Union,
                    SyntaxKind::INTERSECTION_TYPE => TyTailKind::Intersection,
                    SyntaxKind::LOOKUP_TYPE => TyTailKind::Lookup,
                    SyntaxKind::ARRAY_TYPE => TyTailKind::Array,
                    _ => return None,
                };
                Some(TyTail {
                    kind,
                    node: Node::new(inner),
                })
            })
            .collect()
    }

    /// The member list of a union / intersection, head included: `string |
    /// number` → `[string, number]` in one call. Flat by design — precedence is
    /// S4's job, and this is the layer that must not pretend otherwise.
    pub fn members(&self) -> Vec<Ty> {
        let mut members = Vec::new();
        if self.node.kind() == SyntaxKind::TYPE {
            if let Some(head) = child_of_kind(&self.node, &[SyntaxKind::_TYPE_HEAD]) {
                if let Some(ty) = Ty::new(&head) {
                    members.push(ty);
                }
            }
        } else if let Some(ty) = Ty::new(&self.node) {
            // A `_TYPE_HEAD` handed in directly is a single member.
            members.push(ty);
        }
        for tail in self.tails() {
            if matches!(tail.kind, TyTailKind::Union | TyTailKind::Intersection) {
                if let Some(inner) = child_of_kind(tail.node.raw(), &[SyntaxKind::_TYPE_HEAD]) {
                    if let Some(ty) = Ty::new(&inner) {
                        members.push(ty);
                    }
                }
            }
        }
        members
    }

    /// Every nested `TYPE` inside this one, pre-order: `(a: string) => number`
    /// → `[string, number]`, `Map<string, Array<number>>` →
    /// `[Map<…>, string, Array<number>, number]`. The generic "what is in here"
    /// question, for callers that do not know the shape yet.
    pub fn contained(&self) -> Vec<Ty> {
        self.node
            .descendants()
            .skip(1)
            .filter(|node| node.kind() == SyntaxKind::TYPE)
            .filter_map(|node| Ty::new(&node))
            .collect()
    }
}

/// The first `IDENTIFIER` token anywhere under `node`, in source order.
fn first_identifier_token(node: &SyntaxNode) -> Option<String> {
    for child in node.children_with_tokens() {
        match child {
            NodeOrToken::Token(token) => {
                if token.kind() == SyntaxKind::IDENTIFIER {
                    return Some(token.text().to_owned());
                }
            }
            NodeOrToken::Node(inner) => {
                if let Some(name) = first_identifier_token(&inner) {
                    return Some(name);
                }
            }
        }
    }
    None
}

/// The name behind a head node, looking through the wrappers that a caller
/// should not have to know about.
fn head_name(head: &SyntaxNode) -> Option<String> {
    use SyntaxKind::*;
    match head.kind() {
        _TYPE_IDENTIFIER => token_text(head, TYPE_IDENTIFIER),
        PREDEFINED_TYPE => structural_tokens(head)
            .next()
            .map(|token| token.text().to_owned()),
        GENERIC_TYPE => {
            let inner = child_of_kind(head, &[NESTED_TYPE_IDENTIFIER, _TYPE_IDENTIFIER])?;
            head_name(&super::unwrap_node(&inner))
        }
        NESTED_TYPE_IDENTIFIER => {
            // `A . B` with the trivia inside the node: a name is its identifiers
            // and dots, so the whitespace goes (this is identifier text, one of
            // the three allowed uses of text — TYPED-AST-DESIGN §1.5).
            Some(
                head.text()
                    .to_string()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect(),
            )
        }
        INDEX_TYPE_QUERY => {
            let primary = child_of_kind(head, &[PRIMARY_TYPE])?;
            head_name(&super::unwrap_node(&primary))
        }
        // `type_query` tries four `*_ALIAS` alternatives before `identifier`,
        // and `member_expression_alias = nested_identifier` matches a *bare*
        // identifier (`nested_identifier = identifier *( dot property_identifier )`).
        // So `typeof obj` has no `IDENTIFIER` token directly under
        // `TYPE_QUERY` — one descent is needed. Measured on A.5.
        TYPE_QUERY => first_identifier_token(head),
        READONLY_TYPE | FLOW_MAYBE_TYPE | PARENTHESIZED_TYPE => {
            let inner = child_of_kind(head, &[TYPE])?;
            Ty::new(&inner)?.name()
        }
        LITERAL_TYPE => Some(head.text().to_string().trim().to_owned()),
        THIS_TYPE => Some("this".to_owned()),
        _ => None,
    }
}

// ------------------------------------------------------------- tree restoration

/// A restored type tree.
///
/// The type chain is flat for the same reason the expression chain is: `type =
/// _type_head *( _ _type_tail )`, so `A | B & C` is `[head A][tail | B][tail &
/// C]`. [`Ty::tree`] folds it with the same stack, using the type ladder from
/// `precedences[11]` (see [`crate::syntax::ast::prec`]): `&` is rank 0 and `|`
/// rank 1, so `A | B & C` is `|(A, &(B, C))`; both are `PREC_LEFT`, so `A | B |
/// C` is `|(|(A, B), C)`.
///
/// A *head* is a node, not a chain. The only type head that wraps a whole type
/// is `readonly`, and the type ladder ranks it loosest, so its nesting is
/// already the restored shape; [`Ty::inner_type`] reaches inside it.
#[derive(Debug, Clone)]
pub enum TyTree {
    /// A leaf: one primary type, however shaped.
    Atom(Ty),
    /// `T[]`
    Array { node: Node, element: Box<TyTree> },
    /// `T[K]`
    Lookup {
        node: Node,
        target: Box<TyTree>,
        index: Option<Ty>,
    },
    Union {
        node: Node,
        left: Box<TyTree>,
        right: Box<TyTree>,
    },
    Intersection {
        node: Node,
        left: Box<TyTree>,
        right: Box<TyTree>,
    },
    /// `A extends B ? C : D`
    Conditional {
        node: Node,
        left: Box<TyTree>,
        extends: Box<TyTree>,
        consequence: Box<TyTree>,
        alternative: Box<TyTree>,
    },
}

impl TyTree {
    fn of(node: &SyntaxNode) -> TyTree {
        let elements = ty_elements(node);
        if elements.is_empty() {
            return match Ty::new(node) {
                Some(ty) => TyTree::Atom(ty),
                None => TyTree::Atom(Ty { node: node.clone() }),
            };
        }
        ty_fold(elements, node)
    }

    /// The chain member a union / intersection member is, restored in turn.
    fn of_head(head: &SyntaxNode) -> TyTree {
        let head = super::unwrap_node(head);
        match Ty::new(&head) {
            Some(ty) => TyTree::Atom(ty),
            None => TyTree::Atom(Ty { node: head }),
        }
    }

    pub fn node(&self) -> Node {
        match self {
            TyTree::Atom(ty) => Node::new(ty.node.clone()),
            TyTree::Array { node, .. }
            | TyTree::Lookup { node, .. }
            | TyTree::Union { node, .. }
            | TyTree::Intersection { node, .. }
            | TyTree::Conditional { node, .. } => node.clone(),
        }
    }

    /// The union's members, flattened along the left spine: `A | B | C` → three
    /// trees, `A | B & C` → two (`A`, `&(B, C)`). Empty for a non-union.
    pub fn union_terms(&self) -> Vec<&TyTree> {
        match self {
            TyTree::Union { left, right, .. } => {
                let mut terms = left.union_terms();
                terms.push(right);
                terms
            }
            _ => vec![self],
        }
    }

    /// The intersection's members, flattened the same way.
    pub fn intersection_terms(&self) -> Vec<&TyTree> {
        match self {
            TyTree::Intersection { left, right, .. } => {
                let mut terms = left.intersection_terms();
                terms.push(right);
                terms
            }
            _ => vec![self],
        }
    }

    /// How many atoms the tree has — the type-side conservation count.
    pub fn atom_count(&self) -> usize {
        match self {
            TyTree::Atom(_) => 1,
            TyTree::Array { element, .. } => element.atom_count(),
            TyTree::Lookup { target, .. } => target.atom_count(),
            TyTree::Union { left, right, .. } | TyTree::Intersection { left, right, .. } => {
                left.atom_count() + right.atom_count()
            }
            TyTree::Conditional {
                left,
                extends,
                consequence,
                alternative,
                ..
            } => {
                left.atom_count()
                    + extends.atom_count()
                    + consequence.atom_count()
                    + alternative.atom_count()
            }
        }
    }
}

/// One element of the flat type chain.
enum TyElement {
    Operand(TyTree),
    Array {
        node: Node,
    },
    Lookup {
        node: Node,
        index: Option<Ty>,
    },
    Union {
        node: Node,
    },
    Intersection {
        node: Node,
    },
    Conditional {
        node: Node,
        extends: TyTree,
        consequence: TyTree,
        alternative: TyTree,
    },
}

enum TyPending {
    Union {
        node: Node,
    },
    Intersection {
        node: Node,
    },
    Conditional {
        node: Node,
        extends: TyTree,
        consequence: TyTree,
        alternative: TyTree,
    },
}

impl TyPending {
    fn rank(&self) -> u8 {
        match self {
            TyPending::Union { .. } => TypeOp::Union.rank(),
            TyPending::Intersection { .. } => TypeOp::Intersection.rank(),
            TyPending::Conditional { .. } => prec::CONDITIONAL_RANK,
        }
    }

    fn assoc(&self) -> Assoc {
        match self {
            TyPending::Union { .. } => TypeOp::Union.assoc(),
            TyPending::Intersection { .. } => TypeOp::Intersection.assoc(),
            TyPending::Conditional { .. } => prec::CONDITIONAL_ASSOC,
        }
    }
}

fn ty_elements(ty: &SyntaxNode) -> Vec<TyElement> {
    let mut elements = Vec::new();
    for child in structural_children(ty) {
        match child.kind() {
            SyntaxKind::_TYPE_HEAD => elements.push(TyElement::Operand(TyTree::of_head(&child))),
            SyntaxKind::_TYPE_TAIL => match super::unwrap_node(&child).kind() {
                // `union_type = pipe _ _type_head`: the member is inside the
                // tail, so it becomes the operator's right operand.
                SyntaxKind::UNION_TYPE => {
                    let node = super::unwrap_node(&child);
                    elements.push(TyElement::Union {
                        node: Node::new(node.clone()),
                    });
                    if let Some(head) = child_of_kind(&node, &[SyntaxKind::_TYPE_HEAD]) {
                        elements.push(TyElement::Operand(TyTree::of_head(&head)));
                    }
                }
                SyntaxKind::INTERSECTION_TYPE => {
                    let node = super::unwrap_node(&child);
                    elements.push(TyElement::Intersection {
                        node: Node::new(node.clone()),
                    });
                    if let Some(head) = child_of_kind(&node, &[SyntaxKind::_TYPE_HEAD]) {
                        elements.push(TyElement::Operand(TyTree::of_head(&head)));
                    }
                }
                SyntaxKind::ARRAY_TYPE => elements.push(TyElement::Array {
                    node: Node::new(super::unwrap_node(&child)),
                }),
                SyntaxKind::LOOKUP_TYPE => {
                    let node = super::unwrap_node(&child);
                    let index =
                        child_of_kind(&node, &[SyntaxKind::TYPE]).and_then(|ty| Ty::new(&ty));
                    elements.push(TyElement::Lookup {
                        node: Node::new(node),
                        index,
                    });
                }
                SyntaxKind::CONDITIONAL_TYPE => {
                    let node = super::unwrap_node(&child);
                    let mut types: Vec<SyntaxNode> = structural_children(&node)
                        .filter(|inner| inner.kind() == SyntaxKind::TYPE)
                        .collect();
                    // `extends B ? C : D` — the three `TYPE` children, in order.
                    if types.len() == 3 {
                        let alternative = types.pop();
                        let consequence = types.pop();
                        let extends = types.pop();
                        if let (Some(extends), Some(consequence), Some(alternative)) =
                            (extends, consequence, alternative)
                        {
                            elements.push(TyElement::Conditional {
                                node: Node::new(node),
                                extends: TyTree::of(&extends),
                                consequence: TyTree::of(&consequence),
                                alternative: TyTree::of(&alternative),
                            });
                        }
                    }
                }
                _ => {}
            },
            // A union / intersection tail carries its member as `_TYPE_HEAD`.
            _ => {}
        }
    }
    elements
}

fn ty_fold(elements: Vec<TyElement>, fallback: &SyntaxNode) -> TyTree {
    let mut operands: Vec<TyTree> = Vec::new();
    let mut pending: Vec<TyPending> = Vec::new();

    for element in elements {
        match element {
            TyElement::Operand(tree) => operands.push(tree),
            // `T[]` / `T[K]` bind tighter than any chain operator.
            TyElement::Array { node } => {
                if let Some(element) = operands.pop() {
                    operands.push(TyTree::Array {
                        node,
                        element: Box::new(element),
                    });
                }
            }
            TyElement::Lookup { node, index } => {
                if let Some(target) = operands.pop() {
                    operands.push(TyTree::Lookup {
                        node,
                        target: Box::new(target),
                        index,
                    });
                }
            }
            TyElement::Union { node } => {
                ty_reduce_while(&mut operands, &mut pending, TypeOp::Union.rank());
                pending.push(TyPending::Union { node });
            }
            TyElement::Intersection { node } => {
                ty_reduce_while(&mut operands, &mut pending, TypeOp::Intersection.rank());
                pending.push(TyPending::Intersection { node });
            }
            TyElement::Conditional {
                node,
                extends,
                consequence,
                alternative,
            } => {
                ty_reduce_while(&mut operands, &mut pending, prec::CONDITIONAL_RANK);
                pending.push(TyPending::Conditional {
                    node,
                    extends,
                    consequence,
                    alternative,
                });
            }
        }
    }
    while let Some(operator) = pending.pop() {
        ty_reduce_one(&mut operands, operator);
    }
    operands.pop().unwrap_or_else(|| {
        TyTree::Atom(Ty {
            node: fallback.clone(),
        })
    })
}

fn ty_reduce_while(operands: &mut Vec<TyTree>, pending: &mut Vec<TyPending>, rank: u8) {
    while let Some(top) = pending.last() {
        let tighter = top.rank() < rank || (top.rank() == rank && top.assoc() == Assoc::Left);
        if !tighter {
            break;
        }
        match pending.pop() {
            Some(operator) => ty_reduce_one(operands, operator),
            None => break,
        }
    }
}

fn ty_reduce_one(operands: &mut Vec<TyTree>, operator: TyPending) {
    match operator {
        TyPending::Union { node } => {
            if let (Some(right), Some(left)) = (operands.pop(), operands.pop()) {
                operands.push(TyTree::Union {
                    node,
                    left: Box::new(left),
                    right: Box::new(right),
                });
            }
        }
        TyPending::Intersection { node } => {
            if let (Some(right), Some(left)) = (operands.pop(), operands.pop()) {
                operands.push(TyTree::Intersection {
                    node,
                    left: Box::new(left),
                    right: Box::new(right),
                });
            }
        }
        TyPending::Conditional {
            node,
            extends,
            consequence,
            alternative,
        } => {
            if let Some(left) = operands.pop() {
                operands.push(TyTree::Conditional {
                    node,
                    left: Box::new(left),
                    extends: Box::new(extends),
                    consequence: Box::new(consequence),
                    alternative: Box::new(alternative),
                });
            }
        }
    }
}

impl std::fmt::Display for TyTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TyTree::Atom(ty) => f.write_str(ty.text().trim()),
            TyTree::Array { element, .. } => write!(f, "{element}[]"),
            TyTree::Lookup { target, node, .. } => write!(f, "{target}{}", node.text()),
            TyTree::Union { left, right, .. } => write!(f, "|({left}, {right})"),
            TyTree::Intersection { left, right, .. } => write!(f, "&({left}, {right})"),
            TyTree::Conditional {
                left,
                extends,
                consequence,
                alternative,
                ..
            } => write!(
                f,
                "?({left} extends {extends} ? {consequence} : {alternative})"
            ),
        }
    }
}

impl Ty {
    /// **The restored type tree.** `A | B & C` is `|(A, &(B, C))`; `A | B | C`
    /// is `|(|(A, B), C)`.
    pub fn tree(&self) -> TyTree {
        TyTree::of(&self.node)
    }

    /// The type inside a head that wraps one (`readonly T`, `(T)`,
    /// `type extends`), so a caller can ask for its tree in turn.
    pub fn inner_type(&self) -> Option<Ty> {
        let head = self.head()?;
        let inner = child_of_kind(head.raw(), &[SyntaxKind::TYPE])?;
        Ty::new(&inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::ast::SyntaxTree;

    fn ty_of(source: &str) -> Ty {
        let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
        let item = tree.items().next().expect("one item");
        if let Some(ty) = item.type_alias_type() {
            return ty;
        }
        item.declarator()
            .and_then(|declarator| declarator.type_annotation())
            .unwrap_or_else(|| panic!("{source:?} has no type annotation"))
    }

    fn roots(source: &str) -> Vec<String> {
        ty_of(source).qualified_roots()
    }

    #[test]
    fn a_qualified_name_answers_its_leftmost_identifier() {
        assert_eq!(roots("let a: A.B;"), ["A"]);
        assert_eq!(roots("let a: A.B.C;"), ["A"]);
        assert_eq!(roots("let a: A . B;"), ["A"]);
    }

    #[test]
    fn a_bare_identifier_answers_nothing() {
        assert_eq!(roots("let a: Foo;"), Vec::<String>::new());
        assert_eq!(roots("let a: string | number;"), Vec::<String>::new());
        assert_eq!(roots("let a: Map<string, number>;"), Vec::<String>::new());
    }

    #[test]
    fn nested_types_are_searched_too() {
        // A type argument carries its own chain.
        assert_eq!(roots("let a: Array<A.B>;"), ["A"]);
        // A generic whose own name is a chain.
        assert_eq!(roots("let a: A.B<C.D>;"), ["A", "C"]);
        // A union collects both members, in source order.
        assert_eq!(roots("let a: A.B | C.D;"), ["A", "C"]);
        // `typeof ns.obj` is the same chain one production over.
        assert_eq!(roots("let a: typeof ns.obj;"), ["ns"]);
        // A bare `typeof Foo` is skipped by the binder, so it is skipped here.
        assert_eq!(roots("let a: typeof Foo;"), Vec::<String>::new());
    }

    #[test]
    fn duplicates_keep_the_first_occurrence() {
        assert_eq!(roots("let a: A.B | A.C;"), ["A"]);
    }
}
