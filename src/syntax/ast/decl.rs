//! Variable declarators and class/interface members.
//!
//! A `VARIABLE_DECLARATOR` is where the grammar finally has a name:
//! `variable_declarator = (identifier | _destructuring_pattern) _ [type_annotation] _ [_initializer]`.
//! The facade turns that into three answers — [`Declarator::name`],
//! [`Declarator::type_annotation`], [`Declarator::initializer`] — and each one
//! looks through its wrapper (`_INITIALIZER` carries the `=`, `TYPE_ANNOTATION`
//! carries the `:`), which is why a caller never sees `_INITIALIZER`.

use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

use super::expr::{Atom, AtomKind, Expr, ExprTailKind};
use super::pattern::BindingPattern;
use super::shape::BlockStatement;
use super::stmt::{block_items_of, block_of, Items, Semicolon};
use super::ty::Ty;
use super::{
    child_of_kind, children_of_kind, content_span, content_text, structural_children,
    structural_tokens, token_text, transparent_child, unwrap_node, Node,
};

/// One `x = 1` part of a `let` / `const` / `var`.
#[derive(Debug, Clone)]
pub struct Declarator {
    node: SyntaxNode,
}

impl Declarator {
    fn new(node: SyntaxNode) -> Declarator {
        Declarator { node }
    }

    pub fn debug_name(&self) -> String {
        super::kind_name(self.node.kind())
    }

    pub fn text(&self) -> String {
        // The bytes of `span()`, not the node's raw text — see
        // `super::content_text`.
        super::content_text(&self.node)
    }

    /// The declarator's content range: `a: string = b` in `let a: string = b;` —
    /// the `VARIABLE_DECLARATOR` node with trailing trivia trimmed. This is the
    /// range a span-keyed comparison wants: neither the declaration keyword nor
    /// the semicolon is part of it.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(&self.node)
    }

    /// The byte offset of the declarator's first token (the variable name, for an
    /// identifier binding).
    pub fn start(&self) -> usize {
        u32::from(self.node.text_range().start()) as usize
    }

    /// The declared name. `None` for a destructuring target — [`Declarator::binding`]
    /// answers those, pattern and identifier alike.
    pub fn name(&self) -> Option<String> {
        token_text(&self.node, SyntaxKind::IDENTIFIER)
    }

    /// The declared **binding**, whichever spelling the declarator writes: a plain
    /// name, or a `_destructuring_pattern` (`let { a } = x` / `let [a] = xs`).
    ///
    /// `variable_declarator = ( identifier / _destructuring_pattern ) _
    /// [ type_annotation ] _ [ _initializer ]` (`typescript.abnf:434`), so the two
    /// spellings are alternatives at the same position; [`BindingPattern`] flattens
    /// both into the shape `aim::VariableDeclarator.binding` stores.
    pub fn binding(&self) -> Option<BindingPattern> {
        if let Some(pattern) = child_of_kind(&self.node, &[SyntaxKind::_DESTRUCTURING_PATTERN]) {
            // `let { a }: T = x` — `oxc`'s `BindingPattern.span` covers `{ a }: T`, so the
            // annotation the grammar writes beside the pattern widens its span.
            let binding = BindingPattern::new(&pattern)?;
            return Some(match self.type_annotation_span() {
                Some((_, end)) => binding.extend_to(end),
                None => binding,
            });
        }
        let name = self.name()?;
        let start = self.start();
        Some(BindingPattern::identifier(
            name.clone(),
            (start, start + name.len()),
        ))
    }

    /// The **definite assignment assertion**: the `!` in `let x!: T`.
    ///
    /// `variable_declarator = ( identifier _ bang _ type_annotation /
    /// ( identifier / _destructuring_pattern ) _ [ type_annotation ] _ [ _initializer ] )`
    /// (`typescript.abnf:434`), so the `!` is a direct token of the declarator
    /// ([`SyntaxKind::BANG`], a token rule with no node of its own) and this is a
    /// token-kind question, not a text test. The `bang` alternative is the only one
    /// that carries it and it requires the annotation, which is why `let x! = 1;`
    /// does not parse at all.
    ///
    /// [`Member::is_definite`] answers the same question for a class field
    /// (`x!: T` inside `class_body`), where the token sits on the member node.
    pub fn is_definite(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::BANG)
    }

    /// The `: T` annotation as a [`Ty`].
    pub fn type_annotation(&self) -> Option<Ty> {
        let annotation = child_of_kind(&self.node, &[SyntaxKind::TYPE_ANNOTATION])?;
        let ty = child_of_kind(&annotation, &[SyntaxKind::TYPE])?;
        Ty::new(&ty)
    }

    /// The annotation's byte range, colon included: for `let a: string = b` this
    /// covers `: string`, and [`Ty::span`] covers `string`.
    pub fn type_annotation_span(&self) -> Option<(usize, usize)> {
        type_annotation_span(&self.node)
    }

    /// The `= expr` initialiser as an [`Expr`].
    pub fn initializer(&self) -> Option<Expr> {
        let initializer = child_of_kind(&self.node, &[SyntaxKind::_INITIALIZER])?;
        let expression = child_of_kind(&initializer, &[SyntaxKind::EXPRESSION])?;
        Expr::new(&expression)
    }
}

/// Iterator over [`Declarator`]s.
#[derive(Debug, Clone)]
pub struct Declarators {
    inner: std::vec::IntoIter<Declarator>,
}

impl Declarators {
    /// The declarators of a `let` / `const` / `var` / `using` node; empty for
    /// anything else, so callers do not have to know which node they hold.
    pub(crate) fn from_owner(owner: &SyntaxNode) -> Declarators {
        let declarators: Vec<Declarator> = structural_children(owner)
            .filter(|child| child.kind() == SyntaxKind::VARIABLE_DECLARATOR)
            .map(Declarator::new)
            .collect();
        Declarators {
            inner: declarators.into_iter(),
        }
    }
}

impl FromIterator<Declarator> for Declarators {
    fn from_iter<I: IntoIterator<Item = Declarator>>(iter: I) -> Declarators {
        Declarators {
            inner: iter.into_iter().collect::<Vec<_>>().into_iter(),
        }
    }
}

impl Iterator for Declarators {
    type Item = Declarator;

    fn next(&mut self) -> Option<Declarator> {
        self.inner.next()
    }
}

/// What a class member is, at the altitude a lowering cares about.
///
/// `Member::is_method()` answered one bit ("does it have a parameter list"), so
/// a consumer could not tell a field from a constructor from a getter — the gap
/// `ETS2AIM-PHASE2` §2.3 named as the reason a class (3 692 of the corpus's
/// 14 048 statements) could not be lowered off this facade.
///
/// The mapping is one per grammar rule of `class_body` (`typescript.abnf:311`),
/// decided by **node kind** except for the three that the grammar writes as one
/// rule with a modifier token:
///
/// | member node | kind |
/// |---|---|
/// | `PUBLIC_FIELD_DEFINITION` | [`ClassElementKind::Field`] |
/// | `PROPERTY_SIGNATURE` | [`ClassElementKind::Field`] (an interface field) |
/// | `METHOD_DEFINITION` / `METHOD_SIGNATURE` / `ABSTRACT_METHOD_SIGNATURE` | method family, split below |
/// | `INDEX_SIGNATURE` | [`ClassElementKind::IndexSignature`] |
/// | `CLASS_STATIC_BLOCK` | [`ClassElementKind::StaticBlock`] |
/// | `CALL_SIGNATURE` | [`ClassElementKind::CallSignature`] |
/// | `CONSTRUCT_SIGNATURE` | [`ClassElementKind::ConstructSignature`] |
/// | `ENUM_ASSIGNMENT` / a bare `_PROPERTY_NAME` | [`ClassElementKind::EnumMember`] |
/// | `ERROR_STATEMENT` | [`ClassElementKind::Error`] |
///
/// The method family is split by the modifier **token kinds** the rule allows in
/// front of the name (`[ (get_kw / set_kw / star) ]`, `:3242`):
/// [`SyntaxKind::GET_KW`] → getter, [`SyntaxKind::SET_KW`] → setter, and a
/// non-static member named `constructor` → constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClassElementKind {
    /// A class field (`v: string;`) or an interface property (`v: string;`).
    Field,
    /// A method, including a `*` generator and an `async` method.
    Method,
    /// `constructor(…) { … }`. ECMAScript defines it by the name in a class body
    /// (`ClassElementName` `constructor` + non-static), which is the rule used
    /// here; the grammar has no separate constructor rule.
    Constructor,
    /// `get name() { … }`
    Getter,
    /// `set name(v) { … }`
    Setter,
    /// `[key: string]: T`
    IndexSignature,
    /// `static { … }`
    StaticBlock,
    /// `(x: number): string` — an interface's call signature.
    CallSignature,
    /// `new (…): T` — an interface's construct signature.
    ConstructSignature,
    /// An enum member (`A`, `B = 2`).
    EnumMember,
    /// An S6 recovery region inside a member list.
    Error,
    /// A member rule this table does not know.
    Other,
}

/// A member's accessibility modifier, when it wrote one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Accessibility {
    Public,
    Private,
    Protected,
}

impl Accessibility {
    /// The spelling, for diagnostics.
    pub fn text(self) -> &'static str {
        match self {
            Accessibility::Public => "public",
            Accessibility::Private => "private",
            Accessibility::Protected => "protected",
        }
    }
}

/// A class / component / struct / interface / enum / object-type member.
///
/// A callable member also carries a **signature** node. Two spellings, resolved
/// once here so a caller never has to know which one it holds:
///
/// * `build(x: number): void {}` — the `METHOD_DEFINITION` holds
///   `_CALL_SIGNATURE > FORMAL_PARAMETERS … [TYPE_ANNOTATION]` as a child;
/// * `m(x: string): void` inside an `interface` — the grammar writes the *name*
///   as a `PROPERTY_SIGNATURE` and the parameter list as a **following sibling**
///   `CALL_SIGNATURE` (two nodes for one member); [`members_of`] joins them.
#[derive(Debug, Clone)]
pub struct Member {
    node: Node,
    signature: Option<SyntaxNode>,
    /// The start of an **`abstract` modifier field joined onto this member** — the grammar
    /// reads `abstract name: string;` as *two* `PUBLIC_FIELD_DEFINITION`s (`abstract` is a
    /// `_property_name` there, so it wins the field alternative and the real field follows),
    /// while `oxc` has **one** `PropertyDefinition` with `is_abstract: true`. `members_in`
    /// joins the modifier the same way it joins an interface method's `CALL_SIGNATURE`, and
    /// this is the start [`Member::span`] must include so the L2 conservation gate still sees
    /// every structural child of the body inside some member.
    modifier_start: Option<usize>,
}

impl Member {
    pub(crate) fn new(node: SyntaxNode) -> Member {
        let signature = signature_of(&node);
        Member {
            node: Node::new(node),
            signature,
            modifier_start: None,
        }
    }

    /// Join an `abstract` modifier field (its own `PUBLIC_FIELD_DEFINITION` in this grammar)
    /// onto this member — see [`Member::modifier_start`].
    pub(crate) fn join_abstract_modifier(&mut self, start: usize) {
        self.modifier_start = Some(start);
    }

    pub fn debug_name(&self) -> String {
        self.node.debug_name()
    }

    /// `true` when this "member" is a recovered region (S6).
    pub fn is_error(&self) -> bool {
        self.node.raw().kind() == SyntaxKind::ERROR_STATEMENT
    }

    pub fn text(&self) -> String {
        self.node.text()
    }

    /// The member's name: `_PROPERTY_NAME` holds it as a token (identifier,
    /// string or number) or as a computed `[…]` expression.
    pub fn name(&self) -> Option<String> {
        member_name(self.node.raw())
    }

    /// The byte range of the member's **name token** — the identifier `_PROPERTY_NAME` holds,
    /// its own tokens only (a decorator written in front of a field is *not* included, which is
    /// the difference between this and [`Member::span`], and the reason it exists).
    ///
    /// `ets_component` reads a field's name offset off this range (`key.span().start` on the
    /// `oxc` side is the same byte), so a field's `position`/`offset`/`key_span` stay source
    /// coordinates once the whole-file reader moves to the typed tree (P4 batch 6). A computed
    /// name (`[k]`) answers the `[` token, exactly as `Member::name` answers `[`.
    pub fn name_span(&self) -> Option<(usize, usize)> {
        let property = property_name_of(self.node.raw())?;
        let property = unwrap_node(&property);
        let token = structural_tokens(&property).next()?;
        let range = token.text_range();
        Some((
            u32::from(range.start()) as usize,
            u32::from(range.end()) as usize,
        ))
    }

    /// `foo: T` — the annotation as a [`Ty`].
    pub fn type_annotation(&self) -> Option<Ty> {
        let annotation = child_of_kind(self.node.raw(), &[SyntaxKind::TYPE_ANNOTATION])?;
        let ty = child_of_kind(&annotation, &[SyntaxKind::TYPE])?;
        Ty::new(&ty)
    }

    /// A field's annotation byte range, colon included. `None` for a method, whose
    /// annotation is a *return* type — ask [`Member::return_type_span`] for that.
    pub fn type_annotation_span(&self) -> Option<(usize, usize)> {
        type_annotation_span(self.node.raw())
    }

    /// The **key expression** of a computed member name — `k` for `[k]: T` — as its source
    /// text, which is what `aim::PropertyDefinition.key` / `aim::MethodDefinition.key` store
    /// for a computed key: production slices the key expression's own range
    /// (`member_key_name`'s "keep the source spelling" arm), and
    /// [`Member::name`] answers the first token (`[`) instead.
    ///
    /// `None` for a non-computed name (the `COMPUTED_PROPERTY_NAME` node is what the grammar
    /// writes for `[expr]`, and nothing else has one).
    pub fn computed_key_text(&self) -> Option<String> {
        let property = property_name_of(self.node.raw())?;
        let computed = property
            .descendants()
            .find(|node| node.kind() == SyntaxKind::COMPUTED_PROPERTY_NAME)?;
        let expression = child_of_kind(&computed, &[SyntaxKind::EXPRESSION])?;
        Some(super::content_text(&expression))
    }
}

/// Iterator over [`Member`]s.
#[derive(Debug, Clone)]
pub struct Members {
    inner: std::vec::IntoIter<Member>,
}

impl Members {
    pub(crate) fn empty() -> Members {
        Members {
            inner: Vec::new().into_iter(),
        }
    }
}

impl Iterator for Members {
    type Item = Member;

    fn next(&mut self) -> Option<Member> {
        self.inner.next()
    }
}

/// The members of a class / interface / enum / object type. Accepts the owner
/// (`CLASS_DECLARATION`) as well as the body (`CLASS_BODY`) so a caller holding
/// either works.
pub(crate) fn members_of(owner: &SyntaxNode) -> Members {
    members_in(member_container(owner))
}

/// The node whose structural children are the members, if this declaration has
/// one. Split out of [`members_of`] so the L2 gate can check that **every**
/// structural child of the body is accounted for (a member, a decorator in front
/// of one, or a `;`) instead of trusting this list.
pub(crate) fn member_container(owner: &SyntaxNode) -> Option<SyntaxNode> {
    use SyntaxKind::*;
    match owner.kind() {
        CLASS_BODY | OBJECT_TYPE | ENUM_BODY => Some(owner.clone()),
        // `CLASS` is the class **expression** node: one `CLASS_BODY` child, exactly like a
        // class declaration, so the member list is read the same way (and an anonymous class
        // expression is one whose `Item::name()` answers `None`).
        CLASS
        | CLASS_DECLARATION
        | ABSTRACT_CLASS_DECLARATION
        | COMPONENT_DECLARATION
        | STRUCT_DECLARATION => child_of_kind(owner, &[CLASS_BODY]),
        INTERFACE_DECLARATION => {
            let body = child_of_kind(owner, &[INTERFACE_BODY])?;
            Some(child_of_kind(&body, &[OBJECT_TYPE]).unwrap_or(body))
        }
        ENUM_DECLARATION => child_of_kind(owner, &[ENUM_BODY]),
        _ => None,
    }
}

fn members_in(container: Option<SyntaxNode>) -> Members {
    let mut members: Vec<Member> = Vec::new();
    if let Some(container) = container {
        // The `abstract` modifier field the grammar splits off `abstract name: string;`, waiting
        // for the member behind it (see [`Member::modifier_start`]).
        let mut pending_abstract: Option<SyntaxNode> = None;
        for child in structural_children(&container) {
            // `abstract name: string;`: the grammar matches `abstract` itself as a
            // `PUBLIC_FIELD_DEFINITION` (it is a `_property_name` in this grammar), so the
            // modifier and the field are two siblings. Join the modifier onto the **next**
            // member, exactly as a `CALL_SIGNATURE` is joined onto the previous one above.
            if container.kind() == SyntaxKind::CLASS_BODY && is_abstract_modifier(&child) {
                pending_abstract = Some(child);
                continue;
            }
            if child.kind() == SyntaxKind::CALL_SIGNATURE {
                // `interface I { m(x: string): void }`: the grammar writes the
                // member's *name* as a `PROPERTY_SIGNATURE` and its parameter list
                // as a **following sibling** `CALL_SIGNATURE` — two nodes for one
                // member. Join them onto the member just pushed. A
                // `PROPERTY_SIGNATURE` that already carries `: T` is a field, not a
                // method, and keeps the `CALL_SIGNATURE` as its own member.
                let joins = members.last().is_some_and(|previous| {
                    previous.node.raw().kind() == SyntaxKind::PROPERTY_SIGNATURE
                        && previous.signature.is_none()
                        && previous.type_annotation().is_none()
                });
                if joins {
                    if let Some(previous) = members.last_mut() {
                        previous.signature = signature_of(&child);
                    }
                    continue;
                }
            }
            // `enum E { A, B }` writes a member as a bare `_PROPERTY_NAME`
            // (`enum_body = l_curly _ [ ( enum_assignment / _property_name ) … ]`),
            // so the enum body is the one container whose members are not all
            // `is_member_kind`.
            let bare_enum_member = child.kind() == SyntaxKind::_PROPERTY_NAME
                && container.kind() == SyntaxKind::ENUM_BODY;
            if !is_member_kind(child.kind()) && !bare_enum_member {
                // A non-member child (the class body's empty `_SEMICOLON` alternative, a
                // decorator run) does **not** consume the pending modifier: the modifier's
                // own element is followed by an empty `_SEMICOLON` node before the member it
                // modifies, so keeping the pending across it is what lets the join happen.
                continue;
            }
            let mut member = Member::new(child);
            if let Some(modifier) = pending_abstract.take() {
                member.join_abstract_modifier(u32::from(modifier.text_range().start()) as usize);
            }
            members.push(member);
        }
        // A trailing modifier with no member behind it stays a member of its own.
        if let Some(modifier) = pending_abstract.take() {
            members.push(Member::new(modifier));
        }
    }
    Members {
        inner: members.into_iter(),
    }
}

/// Is this member-list child the **`abstract` modifier field** of an abstract member —
/// `PUBLIC_FIELD_DEFINITION` whose whole content is the `ABSTRACT_KW` token?
///
/// `public_field_definition`'s modifier group is four **ordered** alternatives and the first is
/// all-optional, so for `abstract name: string;` the engine takes the empty first alternative,
/// reads `abstract` as the property name and commits: the modifier becomes a field of its own
/// and the real field is the next sibling. The token kind is the fact; the absent annotation /
/// initialiser distinguish it from a (grammar-legal but semantically odd) field that merely
/// carries the keyword as its name.
fn is_abstract_modifier(node: &SyntaxNode) -> bool {
    if node.kind() != SyntaxKind::PUBLIC_FIELD_DEFINITION {
        return false;
    }
    // The name is written through the transparent `_PROPERTY_NAME > PROPERTY_IDENTIFIER`
    // chain (`member_name` unwraps it the same way), so the token has to be read from the
    // unwrapped name node — `structural_tokens(node)` alone would see no token at all.
    let Some(property) = property_name_of(node) else {
        return false;
    };
    let Some(token) = structural_tokens(&unwrap_node(&property)).next() else {
        return false;
    };
    // The keyword reaches this position as an **`IDENTIFIER` token whose text is the
    // grammar's own `abstract_kw` literal** (`abstract_kw = $"abstract"`,
    // `typescript.abnf:225`; `property_identifier = identifier`, and `identifier` is one
    // token rule that accepts the word). Reading the literal here reproduces the keyword
    // test the grammar failed to route to `abstract_kw` — it is not a shape guessed from the
    // source, and the `ABSTRACT_KW` arm keeps working if a later grammar routes it there.
    let keyword = token.kind() == SyntaxKind::ABSTRACT_KW
        || (token.kind() == SyntaxKind::IDENTIFIER && token.text() == "abstract");
    keyword
        && child_of_kind(node, &ANNOTATION_KINDS).is_none()
        && child_of_kind(node, &[SyntaxKind::_INITIALIZER]).is_none()
}

/// The byte range of a `TYPE_ANNOTATION` child of `node` — **colon included**,
/// which is exactly what `aim::TypeAnnotation::span` holds. The `T` alone is
/// [`Ty::span`].
///
/// Declarators, members and parameters all answer through this one function:
/// they differ in where the annotation sits (`VARIABLE_DECLARATOR`,
/// `TYPE_ANNOTATION` directly, or inside `_CALL_SIGNATURE`), not in what the
/// range means. Before it existed, a caller had to walk the source backwards from
/// the type's first byte to find the `:` (`ETS2AIM-TYPED` §5.2 #3).
pub(crate) fn type_annotation_span(node: &SyntaxNode) -> Option<(usize, usize)> {
    let annotation = child_of_kind(node, &ANNOTATION_KINDS)?;
    Some(content_span(&annotation))
}

/// The two node kinds that spell a `: T` annotation.
///
/// `type_annotation = colon _ type` (`typescript.abnf:1068`) and
/// `type_predicate_annotation = colon _ type_predicate` (`:1069`), and
/// `_call_signature` allows either (`:643`). Asking only for `TYPE_ANNOTATION` dropped
/// a `: value is string` return annotation **silently** — measured on
/// `function isString(value: string | number): value is string`, where the annotation is
/// `TYPE_PREDICATE_ANNOTATION@198..215` and this function answered `None`.
pub(crate) const ANNOTATION_KINDS: [SyntaxKind; 2] = [
    SyntaxKind::TYPE_ANNOTATION,
    SyntaxKind::TYPE_PREDICATE_ANNOTATION,
];

pub(crate) fn is_member_kind(kind: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kind,
        METHOD_DEFINITION
            | METHOD_SIGNATURE
            | ABSTRACT_METHOD_SIGNATURE
            | PROPERTY_SIGNATURE
            | PUBLIC_FIELD_DEFINITION
            | INDEX_SIGNATURE
            | CALL_SIGNATURE
            | CONSTRUCT_SIGNATURE
            | CLASS_STATIC_BLOCK
            | ENUM_ASSIGNMENT
            // S6: a recovered region inside a member list is a member-shaped
            // hole, not silence — a caller walking `members()` must be able to
            // see that this body lost text instead of assuming it lost nothing.
            | ERROR_STATEMENT
    )
}

// ---------------------------------------------------------------- decorators

/// One `@Name` or `@Name(args)` written in front of a declaration, a class
/// member or a parameter.
///
/// **Where a decorator lives in the tree is a grammar fact with two spellings**,
/// and this type is the one place that knows both:
///
/// | decorated thing | where its `DECORATOR` node sits | grammar rule |
/// |---|---|---|
/// | `class` / `abstract class` / `type X =` / `@Component struct` | a **child** of the declaration | `class_declaration = *( _ decorator ) _ class_kw …` (`typescript.abnf:619`), `abstract_class_declaration` (`:930`), `type_alias_declaration` (`:962`), `component_declaration = +( _ decorator ) …` (`:1292`) |
/// | `@Sendable function f` (ArkTS) | a **child** of the declaration | `arkts_function_declaration = +( _ decorator ) …` (`:1304`) |
/// | an **exported** declaration | a **child of the `EXPORT_STATEMENT`**, one level above the declaration | `export_statement = … / *( _ decorator ) _ export_kw …` (`:350`) |
/// | a **field** member | a **child** of the member | `public_field_definition = *( _ decorator ) …` (`:872`) |
/// | a **method** member | a **sibling** of the member, inside `CLASS_BODY` | `class_body = l_curly _ *( _ ( *( _ decorator ) _ method_definition …` (`:831`) |
/// | a parameter | a child of the parameter's name holder | `_parameter_name = *( _ decorator ) …` (`:976`) |
///
/// `Item::decorators` covers the first three rows and `Member::decorators` the
/// two member rows; the L2 query layer (`query::decorators`) covers all of
/// them, parameters included, because the A2 rules ask by decorator name.
#[derive(Debug, Clone)]
pub struct Decorator {
    node: Node,
}

impl Decorator {
    pub(crate) fn new(node: SyntaxNode) -> Decorator {
        Decorator {
            node: Node::new(node),
        }
    }

    pub fn text(&self) -> String {
        self.node.text()
    }

    /// The decorator's spelling without `@` and without its argument list:
    /// `Sendable`, `Entry`, `Extend`, `ns.Dec`.
    ///
    /// This reads a *name* — the one use of text `TYPED-AST-DESIGN` §1.5 allows
    /// — and never decides structure with it.
    pub fn name(&self) -> Option<String> {
        let holder = structural_children(self.node.raw()).find(|child| {
            matches!(
                child.kind(),
                SyntaxKind::NESTED_IDENTIFIER | SyntaxKind::IDENTIFIER
            )
        })?;
        // `identifier` is a *token* rule here, so a dotted spelling is a token
        // sequence (`IDENTIFIER` `DOT` `IDENTIFIER`) under `NESTED_IDENTIFIER`.
        // Trivia is filtered rather than trimmed, so `@ns . Dec` reads as
        // `ns.Dec` — the spelling without the whitespace.
        let mut name = String::new();
        for element in holder.descendants_with_tokens() {
            if let rowan::NodeOrToken::Token(token) = element {
                if !token.kind().is_trivia() {
                    name.push_str(token.text());
                }
            }
        }
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }

    /// The byte range of the whole decorator with `@` included: for
    /// `@Extend(Text)` this covers the argument list as well. This is the
    /// position the text rules re-derive by hand (`{` 之后 +1 列, `@Entry` 之后
    /// +1 字节).
    ///
    /// The range **stops at the last real token**. A `DECORATOR` node absorbs the
    /// trivia after it (`decorator = at _ (nested_identifier / identifier) _
    /// [arguments]`, `typescript.abnf:823`), so `@Sendable\n` is a 10-byte node
    /// whose last byte is a newline; a diagnostic anchor must be the decorator's
    /// own text, not the whitespace that follows it.
    pub fn span(&self) -> (usize, usize) {
        let start = self.node.start();
        let mut end = start;
        for element in self.node.raw().children_with_tokens() {
            let trivia = match &element {
                rowan::NodeOrToken::Node(node) => node.kind().is_trivia(),
                rowan::NodeOrToken::Token(token) => token.kind().is_trivia(),
            };
            if trivia {
                continue;
            }
            end = end.max(u32::from(element.text_range().end()) as usize);
        }
        (start, end)
    }

    /// The offset of the `@`.
    pub fn start(&self) -> usize {
        self.node.start()
    }

    /// The argument list; empty for `@Entry`. A `...` spread argument is a
    /// `SPREAD_ELEMENT`, which is not an expression — it is counted by
    /// [`Decorator::argument_count`] but yields no [`Expr`].
    pub fn arguments(&self) -> Vec<Expr> {
        let Some(arguments) = child_of_kind(self.node.raw(), &[SyntaxKind::ARGUMENTS]) else {
            return Vec::new();
        };
        structural_children(&arguments)
            .filter(|child| child.kind() == SyntaxKind::EXPRESSION)
            .filter_map(|child| Expr::new(&child))
            .collect()
    }

    /// `@markIt()` vs `@markIt` — whether the decorator was written as a
    /// **call**. The bit is the parentheses, not the argument count:
    /// `@Extend(Text)` and `@Foo()` both answer `true` (the second one writes an
    /// empty argument list), `@Entry` answers `false`.
    ///
    /// This is the one answer that kept every decorated class and member outside
    /// the `ets2aim` slice: `aim::Decorator.is_call` stores it and the text rules
    /// re-derived it by scanning for `(`. The grammar makes it a child node
    /// (`decorator = at _ (nested_identifier / identifier) _ [arguments]`,
    /// `typescript.abnf:823`), so presence of the `ARGUMENTS` child is the rule.
    pub fn is_call(&self) -> bool {
        child_of_kind(self.node.raw(), &[SyntaxKind::ARGUMENTS]).is_some()
    }

    /// How many arguments are written: `@Extend(Text)` → 1, `@Extend` → 0,
    /// `@Extend()` → 0. Counted structurally, so `@Watch('a, b')` is **1** (one
    /// string literal), not two.
    pub fn argument_count(&self) -> usize {
        let Some(arguments) = child_of_kind(self.node.raw(), &[SyntaxKind::ARGUMENTS]) else {
            return 0;
        };
        structural_children(&arguments)
            .filter(|child| {
                matches!(
                    child.kind(),
                    SyntaxKind::EXPRESSION | SyntaxKind::SPREAD_ELEMENT
                )
            })
            .count()
    }
}

/// Iterator over [`Decorator`]s, in source order.
#[derive(Debug, Clone)]
pub struct Decorators {
    inner: std::vec::IntoIter<Decorator>,
}

impl Decorators {
    pub(crate) fn empty() -> Decorators {
        Decorators {
            inner: Vec::new().into_iter(),
        }
    }
}

impl FromIterator<Decorator> for Decorators {
    fn from_iter<I: IntoIterator<Item = Decorator>>(iter: I) -> Decorators {
        Decorators {
            inner: iter.into_iter().collect::<Vec<_>>().into_iter(),
        }
    }
}

impl Iterator for Decorators {
    type Item = Decorator;

    fn next(&mut self) -> Option<Decorator> {
        self.inner.next()
    }
}

/// Every decorator written in front of `node`, in source order.
///
/// Two spellings, one answer: the decorators that are `node`'s **own children**
/// (declarations, fields) plus the `DECORATOR` run immediately **preceding** it
/// inside a `CLASS_BODY` (methods). No position is guessed: a `DECORATOR`
/// sibling can only decorate the member after it, because `class_body` puts the
/// repetition in exactly that place (`typescript.abnf:831`).
pub(crate) fn decorators_of(node: &SyntaxNode) -> Decorators {
    let mut leading: Vec<Decorator> = Vec::new();
    let mut previous = node.prev_sibling_or_token();
    while let Some(element) = previous {
        match element {
            rowan::NodeOrToken::Node(inner) => {
                previous = inner.prev_sibling_or_token();
                if inner.kind().is_trivia() {
                    continue;
                }
                if inner.kind() != SyntaxKind::DECORATOR {
                    break;
                }
                leading.push(Decorator::new(inner));
            }
            // A direct token means the run has ended (`{`, `;`, …).
            rowan::NodeOrToken::Token(_) => break,
        }
    }
    leading.reverse();
    let mut all = leading;
    all.extend(
        super::children_of_kind(node, &[SyntaxKind::DECORATOR])
            .into_iter()
            .map(Decorator::new),
    );
    all.into_iter().collect()
}

/// A member's name: `_PROPERTY_NAME` holds it as a token (identifier, string or
/// number) or as a computed `[…]` expression.
pub(crate) fn member_name(node: &SyntaxNode) -> Option<String> {
    let property = property_name_of(node)?;
    // `_property_name = property_identifier / …`, and
    // `property_identifier = identifier` is a *node* whose only child is the
    // identifier token — so `_PROPERTY_NAME` is transparent and its own direct
    // token list is empty. Unwrap first, then read the token.
    let property = unwrap_node(&property);
    let token = structural_tokens(&property).next()?;
    Some(token.text().to_owned())
}

/// The `_PROPERTY_NAME` node a member writes its name in.
///
/// A bare enum member (`enum E { A, B }`) **is** the name node rather than something
/// that holds one, so both spellings are answered here — one place, because
/// [`member_name`] and [`member_name_is_private`] both need it.
fn property_name_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    if node.kind() == SyntaxKind::_PROPERTY_NAME {
        return Some(node.clone());
    }
    child_of_kind(node, &[SyntaxKind::_PROPERTY_NAME])
}

/// Is this member's name **computed** (`[expr]`)?
///
/// The `_PROPERTY_NAME` node is transparent over a `COMPUTED_PROPERTY_NAME` wrapper only when
/// the computed name is its single child with no tokens of its own — `[key]` has the `[` and
/// `]` tokens directly, so the wrapper stands, and the kind test is the whole answer.
pub(crate) fn member_name_is_computed(node: &SyntaxNode) -> bool {
    let Some(property) = property_name_of(node) else {
        return false;
    };
    let mut current = property;
    loop {
        if current.kind() == SyntaxKind::COMPUTED_PROPERTY_NAME {
            return true;
        }
        match super::transparent_child(&current) {
            Some(inner) => current = inner,
            None => return false,
        }
    }
}

/// Is this member's name an ECMAScript **private name** (`#hidden`)?
///
/// The token kind is the fact: `_property_name`'s second alternative is the
/// `private_property_identifier` **token** rule, so `#hidden` contributes a direct
/// [`SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER`] token to the name node while `hidden`
/// contributes an `IDENTIFIER` (under a `PROPERTY_IDENTIFIER` node), and a string /
/// number / computed name contributes something else again. No text is inspected.
pub(crate) fn member_name_is_private(node: &SyntaxNode) -> bool {
    let Some(property) = property_name_of(node) else {
        return false;
    };
    // Bound first: the iterator borrows `property`, and a tail expression's temporaries
    // outlive the block's locals (the same shape `Member::accessibility` documents).
    let found = structural_tokens(&property)
        .any(|token| token.kind() == SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER);
    found
}

impl Member {
    /// Every decorator in front of this member, in source order; empty for a
    /// member that has none.
    ///
    /// A **field**'s decorators are children of the field node, a **method**'s
    /// are siblings of it inside `CLASS_BODY` — see [`Decorator`]. Both spellings
    /// are answered here so a caller never has to know which one it is looking
    /// at, which is the whole reason the text rules scanned lines instead.
    pub fn decorators(&self) -> Decorators {
        decorators_of(self.node.raw())
    }
}

// -------------------------------------------------- member signatures (M2)

/// The next sibling **element** of `node` — node or token — skipping trivia.
///
/// The class body keeps a member's terminator as a **sibling** —
/// `class_body = l_curly _ *( _ ( … ) _ ( _semicolon / comma ) … )`
/// (`typescript.abnf:831`) — and the tree holds the grammar's trivia nodes
/// (`TRIVIA` / `_SP`) between the two, so a plain `next_sibling()` would stop on
/// whitespace and a plain token walk would lose the `_SEMICOLON` node. Both
/// shapes occur (see [`Member::semicolon`]), so this returns whichever comes
/// first.
fn next_structural_sibling(
    node: &SyntaxNode,
) -> Option<rowan::NodeOrToken<SyntaxNode, SyntaxToken>> {
    let mut current = node.next_sibling_or_token();
    while let Some(element) = current {
        let trivia = match &element {
            rowan::NodeOrToken::Node(inner) => inner.kind().is_trivia(),
            rowan::NodeOrToken::Token(_) => false,
        };
        if !trivia {
            return Some(element);
        }
        current = element.next_sibling_or_token();
    }
    None
}

impl Member {
    /// The member's byte range: the member **as the source wrote it**, its
    /// terminating `;` included when there is one. A joined interface method
    /// covers **both** halves the grammar split it into (see [`Member`]).
    ///
    /// **`SYNTAX-G34` §2 G36.** Until this batch the range stopped at the
    /// member node, and the grammar keeps the class-body terminator *outside* it:
    /// `class_body = l_curly _ *( _ ( *( _ decorator ) _ method_definition _ [
    /// _semicolon ] / … / ( abstract_method_signature / index_signature /
    /// method_signature / public_field_definition ) _ ( _semicolon / comma ) / …
    /// ) ) _ r_curly` (`typescript.abnf:831`). `oxc` counts the `;` as part of
    /// the `PropertyDefinition` / `MethodDefinition` span, so
    /// `class A { x = 1; }` answered `10..15` here against `10..16` there
    /// (measured in `ETS2AIM-SHAPES` §4.1; 500 of the 576 reachable classes in
    /// today's corpus write at least one member `;`).
    ///
    /// The relation is the one [`Item::span`] already has with a declaration's
    /// `;`: `let a = 1;` answers `0..10`, the semicolon included, because there
    /// the grammar puts the marker inside the item's node. A member's range is
    /// likewise the member as written, so the two families now answer one way.
    /// [`Member::semicolon`] is the three-state form of the same fact.
    pub fn span(&self) -> (usize, usize) {
        let mut end = self.node.end();
        if let Some(signature) = &self.signature {
            end = end.max(u32::from(signature.text_range().end()) as usize);
        }
        if let Some(token) = self
            .semicolon()
            .and_then(|verdict| verdict.token().cloned())
        {
            end = end.max(u32::from(token.text_range().end()) as usize);
        }
        // A joined `abstract` modifier starts before the member node and is part of the member
        // as written — the raw extent the L2 conservation gate compares with the body's own
        // structural children.
        let start = match self.modifier_start {
            Some(modifier) => modifier.min(self.node.start()),
            None => self.node.start(),
        };
        (start, end)
    }

    /// The range **`aim` stores** for this member — [`Member::span`] with the member node's
    /// trailing trivia trimmed, and a joined `abstract` modifier's start included.
    ///
    /// A member's node carries the trivia after it (the newline and indentation before the
    /// next member), which `oxc` never counts: measured on `context: common.Context` written
    /// on its own line, the raw range ended three bytes past the type while
    /// `PropertyDefinition.span` ended on it, and `abstract init()` (no `;`) answered three
    /// bytes past the signature for the same reason. This is the range the AIM lowering uses;
    /// [`Member::span`] keeps the raw extent because the L2 conservation gate compares it with
    /// the body's structural children (which carry that trivia).
    pub fn aim_span(&self) -> (usize, usize) {
        let (start, mut end) = super::content_span(self.node.raw());
        if let Some(signature) = &self.signature {
            end = end.max(super::content_span(signature).1);
        }
        if let Some(token) = self
            .semicolon()
            .and_then(|verdict| verdict.token().cloned())
        {
            end = end.max(u32::from(token.text_range().end()) as usize);
        }
        let start = match self.modifier_start {
            Some(modifier) => modifier.min(start),
            None => start,
        };
        (start, end)
    }

    /// [`Member::aim_span`] including the decorators written in front of a **method** (the
    /// same relation [`Member::span_with_decorators`] has with [`Member::span`]).
    pub fn aim_span_with_decorators(&self) -> (usize, usize) {
        let (start, end) = self.aim_span();
        let start = match self.decorators().next() {
            Some(decorator) => start.min(decorator.start()),
            None => start,
        };
        (start, end)
    }

    /// The member's range **including the decorators written in front of it** —
    /// the range `oxc` reports for both member shapes.
    ///
    /// [`Member::span`] is the member node's own range, and the two decorator
    /// spellings sit on different sides of it: a **field**'s decorators are
    /// children of the field node and therefore already inside [`Member::span`],
    /// while a **method**'s are siblings in `CLASS_BODY` (the grammar's
    /// `*( _ decorator ) _ method_definition`, `typescript.abnf:831`) and fall
    /// outside it. `oxc` starts `MethodDefinition.span` / `PropertyDefinition.span`
    /// at the `@` either way, and that is the range `aim::MethodDefinition.span` /
    /// `aim::PropertyDefinition.span` store, so a lowering that wants AIM's answer
    /// asks this instead of [`Member::span`].
    ///
    /// Measured: `@Computed get doubled() { … }` answers `762..836` here, which is
    /// what `oxc` reports, while [`Member::span`] alone answers `776..836`.
    pub fn span_with_decorators(&self) -> (usize, usize) {
        let (start, end) = self.span();
        let start = match self.decorators().next() {
            Some(decorator) => start.min(decorator.start()),
            None => start,
        };
        (start, end)
    }

    /// The `;` that terminates this member, in the same three states
    /// [`Item::semicolon`] answers: written, ASI-inserted, illegal.
    ///
    /// `None` when the member's rule has no terminator slot at all (a
    /// `static { … }` block, a member whose class body was cut short) **or** when
    /// the slot holds a `,` instead of a `;` — `class_body` allows
    /// `( _semicolon / comma )` for a signature-shaped member, and a comma is not
    /// a semicolon, so this accessor does not pretend it is.
    ///
    /// **Two tree spellings, one answer.** The marker is a sibling of the member
    /// (see [`Member::span`]) and it arrives as either shape:
    ///
    /// * a `_SEMICOLON` **node** — the field / signature alternatives
    ///   (`( abstract_method_signature / index_signature / method_signature /
    ///   public_field_definition ) _ ( _semicolon / comma )`, `:831`), judged by
    ///   [`super::stmt::semicolon_of_marker`] exactly like a statement's marker;
    /// * a bare `SEMICOLON` **token** — measured on `class M { m() { go(); }; }`,
    ///   where the `[ _semicolon ]` of the body-bearing method alternative is
    ///   flattened into the class body, so the `;` is a direct token of
    ///   `CLASS_BODY` and there is no marker node to judge.
    ///
    /// Both are "the member wrote `;`", so both answer [`Semicolon::Present`].
    pub fn semicolon(&self) -> Option<Semicolon> {
        // The terminator sits after **both** halves of a member: a joined
        // interface method's parameter list is a sibling that runs *after* the
        // member node, while a method's own `_CALL_SIGNATURE` is a child that runs
        // *before* its body — so "the last thing this member wrote" is whichever
        // of the two ends later, exactly the rule [`Member::span`] applies.
        let last = match &self.signature {
            Some(signature)
                if signature.text_range().end() > self.node.raw().text_range().end() =>
            {
                signature.clone()
            }
            _ => self.node.raw().clone(),
        };
        match next_structural_sibling(&last)? {
            rowan::NodeOrToken::Node(marker) if marker.kind() == SyntaxKind::_SEMICOLON => {
                Some(super::stmt::semicolon_of_marker(&marker))
            }
            rowan::NodeOrToken::Token(token) if token.kind() == SyntaxKind::SEMICOLON => {
                Some(Semicolon::Present(token))
            }
            _ => None,
        }
    }

    /// The member's body as a [`BlockStatement`], when the member writes one.
    ///
    /// `Some` for a method body (`m() { … }`), an accessor body (`get v() { … }`)
    /// and a `static { … }` block; `None` for a field, for a signature without a
    /// body (`m(): void;`, `abstract m(): void`) and for an enum member.
    ///
    /// [`Member::block_items`] and [`Member::has_block_body`] are the two halves
    /// this completes, the same way [`Item::block_body`] completes the pair on the
    /// declaration side: without it a consumer rebuilding `aim::Block` had the
    /// statements and the yes/no, but neither the span nor the directive prologue
    /// (`ETS2AIM-SHAPES` §4.1 G34: 1203 functions + the class members behind
    /// them).
    pub fn block_body(&self) -> Option<BlockStatement> {
        block_of(self.node.raw()).map(BlockStatement::new)
    }

    /// `true` when the member has a parameter list at all — a method (including
    /// an interface method joined from two nodes), not a field.
    pub fn is_method(&self) -> bool {
        self.signature.is_some()
    }

    /// The formal parameters of a method, in source order; empty for a field and
    /// for a method written without parentheses.
    pub fn parameters(&self) -> Parameters {
        match &self.signature {
            Some(signature) => parameters_of(signature),
            None => Parameters::empty(),
        }
    }

    /// The **return** type of a method: `build(): number` → `number`.
    ///
    /// Not to be confused with [`Member::type_annotation`], which is a *field's*
    /// declared type. For a method the annotation sits inside `_CALL_SIGNATURE`,
    /// not directly under the member node, which is why the old accessor answered
    /// `None` for every method (`PURGE-A2-RESULT.md` §5.3).
    pub fn return_type(&self) -> Option<Ty> {
        return_type_of(self.signature.as_ref()?)
    }

    /// The **return** annotation's byte range (`: number` in `build(): number`),
    /// colon included. The counterpart of [`Member::return_type`]: the range lives
    /// on the signature node, not on the member node.
    pub fn return_type_span(&self) -> Option<(usize, usize)> {
        let signature = self.signature.as_ref()?;
        type_annotation_span(signature)
    }

    /// The member's own `<...>` list (`identity<T>(input: T)`), one parameter at a time;
    /// empty when it writes none.
    ///
    /// A **method** keeps the list inside `_CALL_SIGNATURE` (`typescript.abnf:643`), which is
    /// the node [`Member::parameters`] / [`Member::return_type`] already read, so this is the
    /// same reader [`type_parameters_of`] gives a `function` item -- at the member's position.
    /// AIM keeps the list as the source bytes between the angle brackets
    /// (`aim::MethodDefinition::type_parameters`), which is what the ets2aim producer slices
    /// from these ranges. A field has no signature and writes no list.
    pub fn type_parameters(&self) -> TypeParameters {
        match self.signature.as_ref() {
            Some(signature) => type_parameters_of(signature),
            None => TypeParameters::empty(),
        }
    }
}

// ------------------------------------------------------ member kind (D10d)

impl Member {
    /// What this member is — field, method, constructor, getter, setter, index
    /// signature, static block, call/construct signature or enum member.
    ///
    /// One call, node-kind driven; see [`ClassElementKind`] for the table.
    pub fn class_element_kind(&self) -> ClassElementKind {
        use SyntaxKind::*;
        let kind = self.node.raw().kind();
        // An **interface** method is two grammar nodes joined into one member: a
        // `PROPERTY_SIGNATURE` (the name) and the `CALL_SIGNATURE` that follows it
        // (`members_in`, `decl.rs`). So "is this a method rule" cannot be a plain
        // kind test — `PROPERTY_SIGNATURE` is a field *or* a method, and
        // [`Member::is_method`] is exactly the bit that tells them apart.
        let method_rule = matches!(
            kind,
            METHOD_DEFINITION | METHOD_SIGNATURE | ABSTRACT_METHOD_SIGNATURE
        ) || (kind == PROPERTY_SIGNATURE && self.is_method());
        if !method_rule {
            return match kind {
                CLASS_STATIC_BLOCK => ClassElementKind::StaticBlock,
                INDEX_SIGNATURE => ClassElementKind::IndexSignature,
                CALL_SIGNATURE => ClassElementKind::CallSignature,
                CONSTRUCT_SIGNATURE => ClassElementKind::ConstructSignature,
                ERROR_STATEMENT => ClassElementKind::Error,
                ENUM_ASSIGNMENT | _PROPERTY_NAME => ClassElementKind::EnumMember,
                PUBLIC_FIELD_DEFINITION | PROPERTY_SIGNATURE => ClassElementKind::Field,
                _ => ClassElementKind::Other,
            };
        }
        // The method family: `[ ( get_kw / set_kw / star ) ]` is a direct token
        // of the rule, so the accessor form is a token-kind question.
        if self.has_token(GET_KW) {
            return ClassElementKind::Getter;
        }
        if self.has_token(SET_KW) {
            return ClassElementKind::Setter;
        }
        // ECMAScript: a **non-static** method named `constructor` in a class body
        // *is* the constructor, and the grammar has no rule of its own for it (the
        // name is a `_property_name` like any other).
        if !self.is_static() && self.name().as_deref() == Some("constructor") {
            return ClassElementKind::Constructor;
        }
        ClassElementKind::Method
    }

    /// The field's or enum member's initial value: `x: T = 1` → `1`, `A = 2` → `2`.
    pub fn initializer(&self) -> Option<Expr> {
        let initializer = child_of_kind(self.node.raw(), &[SyntaxKind::_INITIALIZER])?;
        child_of_kind(&initializer, &[SyntaxKind::EXPRESSION])
            .and_then(|expression| Expr::new(&expression))
    }

    /// `static` — a token kind ([`SyntaxKind::STATIC_KW`]), not a spelling.
    pub fn is_static(&self) -> bool {
        self.has_token(SyntaxKind::STATIC_KW)
    }

    /// `readonly`
    pub fn is_readonly(&self) -> bool {
        self.has_token(SyntaxKind::READONLY_KW)
    }

    /// `abstract`
    pub fn is_abstract(&self) -> bool {
        // Either the member's own rule wrote the keyword (`abstract m(): void;` is one
        // `ABSTRACT_METHOD_SIGNATURE`) or the modifier was a split-off field joined onto this
        // member (`abstract name: string;` — see [`Member::modifier_start`]).
        self.modifier_start.is_some() || self.has_token(SyntaxKind::ABSTRACT_KW)
    }

    /// `override`
    pub fn is_override(&self) -> bool {
        self.has_token(SyntaxKind::OVERRIDE_KW)
    }

    /// `declare`
    pub fn is_declare(&self) -> bool {
        self.has_token(SyntaxKind::DECLARE_KW)
    }

    /// `async`
    pub fn is_async(&self) -> bool {
        self.has_token(SyntaxKind::ASYNC_KW)
    }

    /// `*` — a generator method (`*gen()`, `async *gen()`).
    pub fn is_generator(&self) -> bool {
        self.has_token(SyntaxKind::STAR)
    }

    /// `accessor` (the auto-accessor modifier).
    pub fn is_accessor(&self) -> bool {
        if self.has_token(SyntaxKind::ACCESSOR_KW) {
            return true;
        }
        // `accessor x = 1` splits exactly like `abstract name: string;`: the modifier group is
        // four **ordered** alternatives whose first is all-optional, so `accessor` is read as
        // the property name and committed, and the real field follows as a sibling. The word is
        // the grammar's own `accessor_kw` literal; an annotation or initialiser means this is
        // an ordinary field that happens to be named `accessor`.
        if self.node.raw().kind() != SyntaxKind::PUBLIC_FIELD_DEFINITION {
            return false;
        }
        let Some(property) = property_name_of(self.node.raw()) else {
            return false;
        };
        let Some(token) = structural_tokens(&unwrap_node(&property)).next() else {
            return false;
        };
        token.text() == "accessor"
            && child_of_kind(self.node.raw(), &ANNOTATION_KINDS).is_none()
            && child_of_kind(self.node.raw(), &[SyntaxKind::_INITIALIZER]).is_none()
    }

    /// `?` — an optional member. A `!` definite-assignment field is **not**
    /// optional, which is why this asks for `QUESTION` and not for "not a bang".
    pub fn is_optional(&self) -> bool {
        self.has_token(SyntaxKind::QUESTION)
    }

    /// `!` — the **definite assignment assertion** (`x!: T` in a class body).
    ///
    /// `public_field_definition` writes `[ ( question / bang ) ]` in front of the
    /// annotation (`typescript.abnf:875`), so like [`Member::is_optional`] this is a
    /// token kind and not a spelling. A `property_signature` — an interface field —
    /// has no `bang` slot at all (`:1131`), so an interface field answers `false`.
    pub fn is_definite(&self) -> bool {
        self.has_token(SyntaxKind::BANG)
    }

    /// `#hidden` — this member's name is an **ECMAScript private name**.
    ///
    /// `_property_name = ( property_identifier / private_property_identifier / string /
    /// number / computed_property_name )` (`typescript.abnf:858`), and only the second
    /// alternative is a token of kind [`SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER`]; the
    /// answer is that token kind, not a `#` prefix test on [`Member::name`] (which
    /// answers `"#hidden"`, `#` included — that is the spelling `aim`'s
    /// `StaticMember.property` carries).
    ///
    /// **Not** [`Member::accessibility`]: `private x: number` is the TypeScript
    /// accessibility *modifier* (`ACCESSIBILITY_MODIFIER > PRIVATE_KW`) while `#x` is a
    /// private *name*, which the back end re-emits as a `PrivateIdentifier`. The two are
    /// different facts and `fixtures/arkts-private-identifiers` writes the second:
    /// `class Secret { #hidden: number = 1; read(): number { return this.#hidden; } }`.
    pub fn is_private(&self) -> bool {
        member_name_is_private(self.node.raw())
    }

    /// `[expr]` — this member's name is **computed** rather than written.
    ///
    /// `_property_name = ( property_identifier / private_property_identifier / string / number /
    /// computed_property_name )` (`typescript.abnf:858`) and
    /// `computed_property_name = l_brack _ expression _ r_brack` (`:861`) is a **node**, so
    /// this is a node-kind question about the name node. [`Member::name`] cannot answer a
    /// computed name as a spelling — it reports the name node's first token, `"["` — which is
    /// why a caller that stores a key as a `String` has to ask this bit first, the same way
    /// [`ObjectKey::computed`](crate::syntax::ast::ObjectKey) answers it for an object literal
    /// key. Measured on `fixtures/arkts-sendable-computed`: `class SharedComputed { [key]:
    /// number = 0; }`.
    pub fn is_computed(&self) -> bool {
        member_name_is_computed(self.node.raw())
    }

    /// The accessibility modifier, when the member wrote one. It is a node
    /// (`ACCESSIBILITY_MODIFIER`), not a bare token, so the lookup descends one
    /// level.
    pub fn accessibility(&self) -> Option<Accessibility> {
        let modifier = child_of_kind(self.node.raw(), &[SyntaxKind::ACCESSIBILITY_MODIFIER])?;
        // Bound to a local first: the iterator borrows `modifier`, and a tail
        // expression's temporaries outlive the block's locals.
        let found = structural_tokens(&modifier).find_map(|token| match token.kind() {
            SyntaxKind::PUBLIC_KW => Some(Accessibility::Public),
            SyntaxKind::PRIVATE_KW => Some(Accessibility::Private),
            SyntaxKind::PROTECTED_KW => Some(Accessibility::Protected),
            _ => None,
        });
        found
    }

    /// `true` when this token kind appears among the member's own tokens.
    ///
    /// Only the member node's **direct** tokens count, and that is the point: a
    /// `static` inside a *child* (an initialiser expression, a nested function)
    /// is not this member's modifier, and a name guard (`static` as a property
    /// name is a `PROPERTY_IDENTIFIER` token, not `STATIC_KW`) is a different kind
    /// by construction.
    fn has_token(&self, kind: SyntaxKind) -> bool {
        structural_tokens(self.node.raw()).any(|token| token.kind() == kind)
    }
}

/// One formal parameter: `x`, `x?: T`, `...xs: T[]`, `x: T = 1`.
#[derive(Debug, Clone)]
pub struct Parameter {
    node: Node,
}

impl Parameter {
    fn new(node: SyntaxNode) -> Parameter {
        Parameter {
            node: Node::new(node),
        }
    }

    pub fn text(&self) -> String {
        self.node.text()
    }

    /// The parameter's name. `None` for a destructuring parameter
    /// (`function f({a}: T)`), whose names belong to the pattern.
    ///
    /// `_parameter_name = *( _ decorator ) _ [ accessibility_modifier ] _ … _
    /// ( pattern / this !_idc )` (`typescript.abnf:976`) and
    /// `pattern = ( _lhs_expression / rest_pattern )` (`:847`), so a parameter's
    /// pattern is reached through the transparent `PATTERN > _LHS_EXPRESSION >
    /// PRIMARY_EXPRESSION` chain and a destructuring one is written in its
    /// **expression** form — measured, `function f({x, y}: T)` is
    /// `_PARAMETER_NAME > PATTERN > _LHS_EXPRESSION > PRIMARY_EXPRESSION > OBJECT`, and
    /// `function g([a, b]: T)` is the same with `ARRAY`. Before this check the walk
    /// descended into that object and answered its first property (`"x"`), which is a
    /// name the parameter does not bind.
    ///
    /// A rest parameter (`...xs`) keeps its name here; [`Parameter::is_rest`] carries
    /// the `...`.
    pub fn name(&self) -> Option<String> {
        let holder = child_of_kind(self.node.raw(), &[SyntaxKind::_PARAMETER_NAME])?;
        if pattern_is_destructuring(&holder) {
            return None;
        }
        first_name_token(&holder)
    }

    /// The parameter's **binding**, whichever spelling it writes: a plain name, a
    /// destructuring pattern (`function f({ x, y })` / `([a, b]) => …`), or a rest
    /// parameter's target (`...xs` → `xs`, with the `...` on
    /// [`Parameter::is_rest`]).
    ///
    /// `_parameter_name = … ( pattern / this !_idc )` (`typescript.abnf:985`) and
    /// `pattern = ( _lhs_expression / rest_pattern )` (`:866`), so a destructuring
    /// parameter's object / array is written in its **expression** form; the facade's
    /// [`BindingPattern`] answers that family and the declaration family through the
    /// same type.
    pub fn binding(&self) -> Option<BindingPattern> {
        let holder = child_of_kind(self.node.raw(), &[SyntaxKind::_PARAMETER_NAME])?;
        let pattern = child_of_kind(&holder, &[SyntaxKind::PATTERN, SyntaxKind::REST_PATTERN])?;
        let binding = BindingPattern::new(&pattern)?.without_rest().clone();
        // `function f({ x }: T)` — `oxc`'s `BindingPattern.span` covers `{ x }: T`; the
        // annotation is a sibling of the pattern in this grammar, so it widens the span.
        Some(match self.type_annotation_span() {
            Some((_, end)) => binding.extend_to(end),
            None => binding,
        })
    }

    /// `x: T` → the `T` as a [`Ty`].
    pub fn type_annotation(&self) -> Option<Ty> {
        let annotation = child_of_kind(self.node.raw(), &[SyntaxKind::TYPE_ANNOTATION])?;
        let ty = child_of_kind(&annotation, &[SyntaxKind::TYPE])?;
        Ty::new(&ty)
    }

    /// The parameter's content range.
    ///
    /// `Parameter::text()` answers the node's own bytes; this answers the same
    /// extent trimmed the way every facade entity trims it (see
    /// `super::content_span`), so a caller keying a lookup by offset has one
    /// coordinate per parameter. Added for `ArrowParam::span`, which has to hand
    /// out a range for the bare `x =>` spelling too and must not answer with a
    /// different trim for the two spellings.
    pub fn span(&self) -> (usize, usize) {
        content_span(self.node.raw())
    }

    /// The parameter's annotation byte range, colon included.
    pub fn type_annotation_span(&self) -> Option<(usize, usize)> {
        type_annotation_span(self.node.raw())
    }

    /// `x?` — the grammar has a rule of its own for it (`optional_parameter`), so
    /// this is a node-kind question, not a token sniff.
    pub fn is_optional(&self) -> bool {
        matches!(
            self.node.raw().kind(),
            SyntaxKind::OPTIONAL_PARAMETER | SyntaxKind::OPTIONAL_PARAMETER_ALIAS
        )
    }

    /// `...xs`: the grammar has **no** rest alternative in `_formal_parameter`
    /// (`_formal_parameter = ( optional_parameter / required_parameter )`,
    /// `typescript.abnf:650`), so `...xs` is a `rest_pattern` inside the
    /// parameter's name holder (`pattern = ( _lhs_expression / rest_pattern )`,
    /// `:847`). The token, not the parameter kind, is what says "rest".
    pub fn is_rest(&self) -> bool {
        if self.node.raw().kind() == SyntaxKind::REST_PATTERN {
            return true;
        }
        self.node
            .raw()
            .descendants()
            .any(|node| node.kind() == SyntaxKind::REST_PATTERN)
    }

    /// The default value of `x: T = 1`, as an [`Expr`].
    pub fn default_value(&self) -> Option<Expr> {
        let initializer = child_of_kind(self.node.raw(), &[SyntaxKind::_INITIALIZER])?;
        let expression = child_of_kind(&initializer, &[SyntaxKind::EXPRESSION])?;
        Expr::new(&expression)
    }

    /// The accessibility modifier a **constructor parameter property** writes
    /// (`constructor(public x: T)`), when it writes one.
    ///
    /// `_parameter_name = *( _ decorator ) _ [ accessibility_modifier ] _ [ override_modifier
    /// !_idc ] _ [ readonly_kw !_idc ] _ ( pattern / this !_idc )` (`typescript.abnf:985`), so
    /// the modifier sits one level down, inside `_PARAMETER_NAME`, and is a node
    /// (`ACCESSIBILITY_MODIFIER`, the same node [`Member::accessibility`] reads). Measured on
    /// `class C { constructor(public readonly x: number) {} }`:
    /// `REQUIRED_PARAMETER > _PARAMETER_NAME > ACCESSIBILITY_MODIFIER > PUBLIC_KW`, with
    /// `_PARAMETER_NAME > READONLY_KW` beside it.
    pub fn accessibility(&self) -> Option<Accessibility> {
        let modifier = self.name_holder_child(SyntaxKind::ACCESSIBILITY_MODIFIER)?;
        // Bound to a local first, for the reason `Member::accessibility` records: the
        // iterator borrows `modifier`, and a tail expression's temporaries outlive the block's
        // locals.
        let found = structural_tokens(&modifier).find_map(|token| match token.kind() {
            SyntaxKind::PUBLIC_KW => Some(Accessibility::Public),
            SyntaxKind::PRIVATE_KW => Some(Accessibility::Private),
            SyntaxKind::PROTECTED_KW => Some(Accessibility::Protected),
            _ => None,
        });
        found
    }

    /// `readonly` on a constructor parameter property (`constructor(readonly x: T)`).
    ///
    /// The keyword is a **direct token** of `_PARAMETER_NAME`
    /// (`_parameter_name = … _ [ readonly_kw !_idc ] _ …`, `typescript.abnf:985`), so the
    /// answer is that token kind, not a spelling.
    pub fn is_readonly(&self) -> bool {
        self.name_holder_has_token(SyntaxKind::READONLY_KW)
    }

    /// `override` on a constructor parameter property (`constructor(override m: T)`).
    ///
    /// The grammar spells it through `override_modifier` (`typescript.abnf:985`), whose
    /// **token kind is [`SyntaxKind::OVERRIDE_MODIFIER`]** (`grammar.rs:382`), not
    /// `OVERRIDE_KW`. Measured on `constructor(override p: string)`:
    /// `_PARAMETER_NAME > OVERRIDE_MODIFIER@49..57 "override"`, a bare token, so the answer is
    /// that token kind.
    pub fn is_override(&self) -> bool {
        self.name_holder_has_token(SyntaxKind::OVERRIDE_MODIFIER)
    }

    /// The `_PARAMETER_NAME` holder every modifier accessor reads through.
    ///
    /// `_parameter_name` is a direct child of the parameter node (measured:
    /// `REQUIRED_PARAMETER > _PARAMETER_NAME`), and it is where the grammar puts all three
    /// parameter-property modifiers, which is why they are not direct tokens of the parameter
    /// itself.
    fn name_holder(&self) -> Option<SyntaxNode> {
        child_of_kind(self.node.raw(), &[SyntaxKind::_PARAMETER_NAME])
    }

    /// One structural node child of the `_PARAMETER_NAME` holder.
    fn name_holder_child(&self, kind: SyntaxKind) -> Option<SyntaxNode> {
        let holder = self.name_holder()?;
        child_of_kind(&holder, &[kind])
    }

    /// Is `kind` among the holder's own direct tokens?
    fn name_holder_has_token(&self, kind: SyntaxKind) -> bool {
        self.name_holder()
            .is_some_and(|holder| structural_tokens(&holder).any(|token| token.kind() == kind))
    }
}

/// Iterator over a signature's [`Parameter`]s, in source order.
#[derive(Debug, Clone)]
pub struct Parameters {
    inner: std::vec::IntoIter<Parameter>,
}

impl Parameters {
    pub(crate) fn empty() -> Parameters {
        Parameters {
            inner: Vec::new().into_iter(),
        }
    }
}

impl FromIterator<Parameter> for Parameters {
    fn from_iter<I: IntoIterator<Item = Parameter>>(iter: I) -> Parameters {
        Parameters {
            inner: iter.into_iter().collect::<Vec<_>>().into_iter(),
        }
    }
}

impl Iterator for Parameters {
    type Item = Parameter;

    fn next(&mut self) -> Option<Parameter> {
        self.inner.next()
    }
}

/// Is this node kind a formal parameter?
///
/// `REST_PATTERN` is in the list because `...xs` is spelled as a rest pattern
/// rather than as a parameter of its own; the two `*_ALIAS` kinds are the
/// wrapper-free spellings the grammar generates for the same rules.
pub(crate) fn is_parameter_kind(kind: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kind,
        REQUIRED_PARAMETER
            | OPTIONAL_PARAMETER
            | REQUIRED_PARAMETER_ALIAS
            | OPTIONAL_PARAMETER_ALIAS
            | REST_PATTERN
    )
}

/// The signature node behind a member or a callable declaration: the
/// `_CALL_SIGNATURE` a method / function holds, or the `CALL_SIGNATURE` an
/// interface method is split into.
pub(crate) fn signature_of(node: &SyntaxNode) -> Option<SyntaxNode> {
    if node.kind() == SyntaxKind::CALL_SIGNATURE {
        return Some(
            child_of_kind(node, &[SyntaxKind::_CALL_SIGNATURE]).unwrap_or_else(|| node.clone()),
        );
    }
    child_of_kind(node, &[SyntaxKind::_CALL_SIGNATURE])
}

/// The parameters of a signature node, in source order.
pub(crate) fn parameters_of(signature: &SyntaxNode) -> Parameters {
    let Some(formal) = child_of_kind(signature, &[SyntaxKind::FORMAL_PARAMETERS]) else {
        return Parameters::empty();
    };
    let mut out: Vec<Parameter> = Vec::new();
    for child in structural_children(&formal) {
        if let Some(node) = parameter_node(&child) {
            out.push(Parameter::new(node));
        }
    }
    out.into_iter().collect()
}

/// The parameter node inside one child of `FORMAL_PARAMETERS`.
///
/// **Not** [`unwrap_node`]: an untyped parameter is a chain of transparent
/// single-child wrappers all the way down — `_FORMAL_PARAMETER >
/// REQUIRED_PARAMETER > _PARAMETER_NAME > PATTERN > _LHS_EXPRESSION >
/// PRIMARY_EXPRESSION > _IDENTIFIER` — so unwrapping transitively walks *past*
/// the parameter and it drops out of the list. Measured before the fix:
/// `(a: number, b) => …` answered **one** parameter (the typed `a` survived only
/// because `REQUIRED_PARAMETER` has a second child, `TYPE_ANNOTATION`, which
/// stops the unwrap) and `f(a, b)` answered none. Walking until the first
/// parameter kind is reached answers `_FORMAL_PARAMETER`'s own child for every
/// spelling the grammar allows, typed or not.
fn parameter_node(child: &SyntaxNode) -> Option<SyntaxNode> {
    let mut current = child.clone();
    loop {
        if is_parameter_kind(current.kind()) {
            return Some(current);
        }
        current = transparent_child(&current)?;
    }
}

/// The written return type of a signature node.
pub(crate) fn return_type_of(signature: &SyntaxNode) -> Option<Ty> {
    let annotation = child_of_kind(signature, &ANNOTATION_KINDS)?;
    let written = child_of_kind(&annotation, &[SyntaxKind::TYPE, SyntaxKind::TYPE_PREDICATE])?;
    Ty::new(&written)
}

/// Does this parameter's name holder bind a **destructuring pattern**?
///
/// The pattern sits behind transparent wrappers, so it is found by unwrapping rather
/// than by a fixed depth: `PATTERN` → `_LHS_EXPRESSION` → `PRIMARY_EXPRESSION` → the
/// pattern's own node. The pattern nodes are
/// `object_pattern` / `array_pattern` (`_destructuring_pattern`, `typescript.abnf:694`,
/// the spelling a `variable_declarator` uses) and — in **parameter** position, where the
/// rule is `pattern = ( _lhs_expression / rest_pattern )` (`:847`) — the expression
/// spellings `OBJECT` / `ARRAY`. All four are refused; an identifier parameter unwraps
/// to `_IDENTIFIER` and a rest parameter to `REST_PATTERN`, and both keep their name.
fn pattern_is_destructuring(holder: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    let Some(pattern) = structural_children(holder)
        .find(|child| !matches!(child.kind(), DECORATOR | ACCESSIBILITY_MODIFIER))
    else {
        return false;
    };
    matches!(
        unwrap_node(&pattern).kind(),
        _DESTRUCTURING_PATTERN | OBJECT_PATTERN | ARRAY_PATTERN | OBJECT | ARRAY
    )
}

/// The first name token below `node`, skipping decorators and type annotations —
/// a decorator's own identifier must never be read as a parameter's name.
pub(crate) fn first_name_token(node: &SyntaxNode) -> Option<String> {
    for element in node.children_with_tokens() {
        match element {
            rowan::NodeOrToken::Token(token) => {
                if matches!(token.kind(), SyntaxKind::IDENTIFIER | SyntaxKind::UNDEFINED) {
                    return Some(token.text().to_owned());
                }
            }
            rowan::NodeOrToken::Node(inner) => {
                if matches!(
                    inner.kind(),
                    SyntaxKind::TYPE_ANNOTATION | SyntaxKind::DECORATOR
                ) {
                    continue;
                }
                if let Some(found) = first_name_token(&inner) {
                    return Some(found);
                }
            }
        }
    }
    None
}

// ---------------------------------------------- class head and generics (G3)
//
// `ETS2AIM-P3` §3 G3 measured the class head as half of the class gap: `Item`
// had no `super_class` / `implements` / `is_abstract` / `type_parameters`, so of
// the corpus's classes (measured on `fixtures/**`: 5653 class items) the ones
// with an `extends` (2669 in the `ets2aim` slice), the ones with an `implements`,
// the `abstract` ones and the generic ones could not be rebuilt even once the
// body was reachable. The four answers hang off `Item`; the types they hand out
// live here, beside `Member`, and **none of them is a `Node`**: `extends` is an
// `Expr` plus a classification, `implements` entries are `Ty`s, and a type
// parameter answers its name, its constraint and its default.

/// One `T extends U = V` in a `type_parameters` list —
/// `type_parameter = [ const_kw !_idc ] _ _type_identifier _ [ constraint ] _
/// [ default_type ]` (`typescript.abnf:1138`).
///
/// The consumer's target shape is `aim::TypeParameter` — `{ name, constraint:
/// Option<TypeAnnotation>, default: Option<TypeAnnotation>, span }`
/// (`src/aim/node.rs:387`) — and every one of those four is answerable here.
#[derive(Debug, Clone)]
pub struct TypeParameter {
    node: Node,
}

impl TypeParameter {
    pub(crate) fn new(node: SyntaxNode) -> TypeParameter {
        TypeParameter {
            node: Node::new(node),
        }
    }

    /// The declared name: `T` in `T extends U` (through `_TYPE_IDENTIFIER`, the
    /// same name lookup every declaration uses).
    pub fn name(&self) -> Option<String> {
        super::declared_name(self.node.raw())
    }

    /// `const T` — the `const` modifier the rule allows in front of the name.
    pub fn is_const(&self) -> bool {
        structural_tokens(self.node.raw()).any(|token| token.kind() == SyntaxKind::CONST_KW)
    }

    /// How the constraint is written: `T extends U` or `T: U`
    /// (`constraint = ( extends_kw !_idc / colon ) _ type`, `typescript.abnf:1142`).
    ///
    /// The two spellings are two **token kinds**, so this is not a text test.
    pub fn constraint_kind(&self) -> Option<ConstraintKind> {
        let constraint = child_of_kind(self.node.raw(), &[SyntaxKind::CONSTRAINT])?;
        let kind = structural_tokens(&constraint).find_map(|token| match token.kind() {
            SyntaxKind::EXTENDS_KW => Some(ConstraintKind::Extends),
            SyntaxKind::COLON => Some(ConstraintKind::Colon),
            _ => None,
        });
        kind
    }

    /// The constraint as a [`Ty`]: `U` in `T extends U`, `Map<K, V>` in
    /// `T extends Map<K, V>` — and a `Ty` answers `form` / `name` /
    /// `type_arguments` / `span` in turn.
    pub fn constraint(&self) -> Option<Ty> {
        let constraint = child_of_kind(self.node.raw(), &[SyntaxKind::CONSTRAINT])?;
        Ty::new(&child_of_kind(&constraint, &[SyntaxKind::TYPE])?)
    }

    /// The constraint **clause** range, keyword included — `extends U`, not `U`.
    /// [`TypeParameter::constraint`]'s own `span` is the type alone; both are
    /// answered because they are different facts, and neither is recovered from
    /// the other by arithmetic.
    pub fn constraint_span(&self) -> Option<(usize, usize)> {
        let constraint = child_of_kind(self.node.raw(), &[SyntaxKind::CONSTRAINT])?;
        Some(content_span(&constraint))
    }

    /// `= V` in `T extends U = V` (`default_type = eq _ type`, `:1140`).
    pub fn default_type(&self) -> Option<Ty> {
        let default = child_of_kind(self.node.raw(), &[SyntaxKind::DEFAULT_TYPE])?;
        Ty::new(&child_of_kind(&default, &[SyntaxKind::TYPE])?)
    }

    /// This parameter's content range: `T extends U = V` with no trailing trivia.
    pub fn span(&self) -> (usize, usize) {
        content_span(self.node.raw())
    }

    /// The bytes of [`TypeParameter::span`] — `&source[span]`.
    pub fn text(&self) -> String {
        content_text(self.node.raw())
    }

    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// Which spelling a [`TypeParameter`] constraint uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstraintKind {
    /// `T extends U`
    Extends,
    /// `T: U`
    Colon,
}

impl ConstraintKind {
    /// The keyword as written.
    pub fn keyword(self) -> &'static str {
        match self {
            ConstraintKind::Extends => "extends",
            ConstraintKind::Colon => ":",
        }
    }
}

/// Iterator over [`TypeParameter`]s.
#[derive(Debug, Clone)]
pub struct TypeParameters {
    inner: std::vec::IntoIter<TypeParameter>,
}

impl TypeParameters {
    pub(crate) fn empty() -> TypeParameters {
        TypeParameters {
            inner: Vec::new().into_iter(),
        }
    }
}

impl FromIterator<TypeParameter> for TypeParameters {
    fn from_iter<I: IntoIterator<Item = TypeParameter>>(iter: I) -> TypeParameters {
        TypeParameters {
            inner: iter.into_iter().collect::<Vec<_>>().into_iter(),
        }
    }
}

impl Iterator for TypeParameters {
    type Item = TypeParameter;

    fn next(&mut self) -> Option<TypeParameter> {
        self.inner.next()
    }
}

/// The `TYPE_PARAMETERS` list of `owner`, when it holds one **as a direct
/// child**; empty otherwise.
///
/// The direct-child rule is the grammar's own split: a class / interface /
/// type-alias / struct / component keeps the list on the declaration, a
/// function keeps it inside `_CALL_SIGNATURE` (`typescript.abnf:643`). The two
/// callers (`Item::type_parameters` and, in the next batch, a member's own list)
/// pick the owner to ask.
pub(crate) fn type_parameters_of(owner: &SyntaxNode) -> TypeParameters {
    let Some(list) = child_of_kind(owner, &[SyntaxKind::TYPE_PARAMETERS]) else {
        return TypeParameters::empty();
    };
    structural_children(&list)
        .filter(|child| child.kind() == SyntaxKind::TYPE_PARAMETER)
        .map(TypeParameter::new)
        .collect()
}

/// What a class heritage writes after `extends` — the answer `Item::super_class`
/// gives instead of a [`Node`].
///
/// **`extends` is not a type in this grammar.** `extends_clause = extends_kw !_idc
/// _ _extends_clause_single _ * ( comma … )` with `_extends_clause_single =
/// expression _ [ type_arguments ]` (`typescript.abnf:919-922`), while the
/// `implements` list is `type _ * ( comma _ type )` (`:924`). So this handle
/// carries an [`Expr`] — fully navigable through `tree` / `tails` / `head` /
/// `suffixes` — and classifies it as one [`SuperClassKind`]. A caller that wants
/// "what class do I extend" asks [`SuperClass::identifier`]; one that wants the
/// whole heritage asks [`SuperClass::expression`].
#[derive(Debug, Clone)]
pub struct SuperClass {
    node: Node,
}

/// How the thing after `extends` is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuperClassKind {
    /// `extends B` — a bare name.
    Identifier,
    /// `extends ns.B` — a name followed only by member accesses.
    Qualified,
    /// `extends mixin(B)` — the heritage expression is called.
    Call,
    /// `extends (B)` — the parens are structure, not a wrapper.
    Parenthesized,
    /// Any other expression the rule admits (`extends a || b`, …).
    Other,
}

impl SuperClass {
    pub(crate) fn new(node: SyntaxNode) -> SuperClass {
        SuperClass {
            node: Node::new(node),
        }
    }

    /// The heritage expression as a facade [`Expr`]: `B` for `extends B`,
    /// `ns.B` for `extends ns.B`, `mixin(B)` for `extends mixin(B)`.
    ///
    /// **`None` for a generic heritage** (`extends B<T>`). The grammar reads
    /// that spelling as a `GENERIC_TYPE` (the same node the `implements` list
    /// and `interface ... extends` already use for `B<T>`), so there is no
    /// `EXPRESSION` child to wrap; [`identifier`](SuperClass::identifier) and
    /// [`type_arguments`](SuperClass::type_arguments) answer it.
    pub fn expression(&self) -> Option<Expr> {
        let node = child_of_kind(self.node.raw(), &[SyntaxKind::EXPRESSION])?;
        Expr::new(&node)
    }

    /// The leftmost operand: what is *being* extended, before any call or
    /// member access: `B` for `extends B`, `ns` for `extends ns.B` (the member
    /// name is a tail), `mixin` for `extends mixin(B)`.
    ///
    /// `None` for a generic heritage, which has no `EXPRESSION` node; ask
    /// [`identifier`](SuperClass::identifier) for its name.
    pub fn head(&self) -> Option<Atom> {
        let head = self.expression()?.head()?;
        super::expr::atom_of_node(head.raw())
    }

    /// The extended name, when the heritage *is* a name: `B` for `extends B`,
    /// `mixin` for `extends mixin(B)`, **`B` for `extends B<T>`** and **`ns` for
    /// `extends ns.B<T>`** -- the leftmost name, which is the same answer the
    /// non-generic member spelling gives. `None` for `extends (B)`, whose head
    /// is a parenthesized expression rather than an identifier.
    pub fn identifier(&self) -> Option<String> {
        if let Some(generic) = child_of_kind(self.node.raw(), &[SyntaxKind::GENERIC_TYPE]) {
            return generic_head_name(&generic);
        }
        self.head()?.identifier()
    }

    /// The classification half of the answer -- one call, no kind string.
    ///
    /// Order matters and is the grammar's: a generic heritage is classified by
    /// its path (`extends B<T>` is an identifier, `extends ns.B<T>` is
    /// qualified), a call anywhere in the tail chain wins over a member access
    /// (`ns.mixin(B)` is a `Call`), and only a heritage with **no** tails can be
    /// a bare `Identifier`.
    pub fn kind(&self) -> SuperClassKind {
        if let Some(generic) = child_of_kind(self.node.raw(), &[SyntaxKind::GENERIC_TYPE]) {
            return if child_of_kind(&generic, &[SyntaxKind::NESTED_TYPE_IDENTIFIER]).is_some() {
                SuperClassKind::Qualified
            } else {
                SuperClassKind::Identifier
            };
        }
        let Some(expression) = self.expression() else {
            return SuperClassKind::Other;
        };
        let tails = expression.tails();
        if tails.iter().any(|tail| tail.kind() == ExprTailKind::Call) {
            return SuperClassKind::Call;
        }
        if tails.iter().any(|tail| tail.kind() == ExprTailKind::Member) {
            return SuperClassKind::Qualified;
        }
        if !tails.is_empty() {
            return SuperClassKind::Other;
        }
        match self.head() {
            Some(head) if head.is_parenthesized() => SuperClassKind::Parenthesized,
            Some(head) if head.kind() == Some(AtomKind::Identifier) => SuperClassKind::Identifier,
            _ => SuperClassKind::Other,
        }
    }

    /// The `type_arguments` the heritage writes -- `[T]` for `extends B<T>`
    /// (`[T, U]` for `extends B<T, U>`; empty for every non-generic spelling).
    ///
    /// **One answer, two grammar spellings.** `_extends_clause_single` is
    /// `( generic_type / expression _ [ type_arguments ] )`
    /// (`typescript.abnf:922`). The first alternative is the reachable one: a
    /// `GENERIC_TYPE` holding the arguments. The trailing `[ type_arguments ]`
    /// of the second alternative is the tree-sitter shape, kept because the
    /// rule is; it is unreachable for the same reason `expression` alone was
    /// the defect -- `_expr_tail` lists `binary_expression` before
    /// `instantiation_expression` (`:1246`), so `expression` reads `B<T` as the
    /// comparison chain `B < T` and the `<...>` never reaches that optional.
    pub fn type_arguments(&self) -> Vec<Ty> {
        let holder = child_of_kind(self.node.raw(), &[SyntaxKind::TYPE_ARGUMENTS]).or_else(|| {
            let generic = child_of_kind(self.node.raw(), &[SyntaxKind::GENERIC_TYPE])?;
            child_of_kind(&generic, &[SyntaxKind::TYPE_ARGUMENTS])
        });
        let Some(arguments) = holder else {
            return Vec::new();
        };
        children_of_kind(&arguments, &[SyntaxKind::TYPE])
            .iter()
            .filter_map(Ty::new)
            .collect()
    }

    /// The heritage's content range: `B` for `class A extends B`.
    pub fn span(&self) -> (usize, usize) {
        content_span(self.node.raw())
    }

    /// The bytes of [`SuperClass::span`] -- `&source[span]`.
    pub fn text(&self) -> String {
        content_text(self.node.raw())
    }

    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// The leftmost name of a `GENERIC_TYPE` heritage: `ns` for `extends ns.B<T>`,
/// `B` for `extends B<T>`.
///
/// A recursive token walk rather than a direct-child read, because the path
/// nest is `nested_type_identifier` (`a.b.Base<T>` keeps `a.b` one level down).
/// Any path depth answers the same way the non-generic `extends a.b` does: the
/// **first** name, which [`SuperClass::head`] would also have answered.
fn generic_head_name(generic: &SyntaxNode) -> Option<String> {
    fn first_name(node: &SyntaxNode) -> Option<String> {
        for element in node.children_with_tokens() {
            match element {
                rowan::NodeOrToken::Token(token) => {
                    if matches!(
                        token.kind(),
                        SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
                    ) {
                        return Some(token.text().to_owned());
                    }
                }
                rowan::NodeOrToken::Node(inner) => {
                    if inner.kind().is_trivia() {
                        continue;
                    }
                    if let Some(text) = first_name(&inner) {
                        return Some(text);
                    }
                }
            }
        }
        None
    }
    let holder = child_of_kind(
        generic,
        &[
            SyntaxKind::NESTED_TYPE_IDENTIFIER,
            SyntaxKind::_TYPE_IDENTIFIER,
        ],
    )?;
    first_name(&holder)
}

impl Member {
    /// The statements of this member's body **when the body is a block**; empty
    /// for every other member. Same answer type and same walking rule as
    /// `Item::block_items`, which is what `ETS2AIM-P3` §3 G2 asked for: the
    /// member body used to be reachable only as a `Node` on `Item`, so a class
    /// method could not be rebuilt even when its header could.
    ///
    /// A member with **no** body (`m(): void;`, `abstract m(): void`) and a
    /// member with an **empty** block (`m() {}`) both answer zero statements,
    /// which is why [`Member::has_block_body`] exists: this answer alone cannot
    /// tell them apart and a consumer emitting a method body must.
    ///
    /// A field's initializer is **not** a member body: `f = () => { go(); }`
    /// answers zero here, because the block belongs to the arrow. That arrow is
    /// reachable through the payloads that already existed — `initializer()` →
    /// `Expr::tree` → `ExprTree::atom` → `Atom::arrow_parts` → `ArrowParts::body`.
    pub fn block_items(&self) -> Items {
        block_items_of(self.node.raw())
    }

    /// `true` when this member's body **is a block** — `m() { … }`,
    /// `get v() { … }`, `static { … }`. The companion
    /// [`Member::block_items`] needs to make `m() {}` and `m();` distinguishable.
    pub fn has_block_body(&self) -> bool {
        super::stmt::block_of(self.node.raw()).is_some()
    }
}
