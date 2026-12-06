//! Expression navigation and **tree restoration** over the grammar's flattened
//! chain.
//!
//! The grammar writes an expression as
//!
//! ```text
//! expression = _expr_head *( _ _expr_tail )
//! ```
//!
//! so `a + b * c` is one `_EXPR_HEAD` (`a`) followed by two `_EXPR_TAIL`s (`+ b`,
//! `* c`): a *sibling sequence*, not a tree. [`Expr::tails`] (S3) exposes that
//! honestly; [`Expr::tree`] (S4) restores the tree it stands for.
//!
//! ## How the restoration works
//!
//! The chain is folded with the classic operator-precedence stack: operands go
//! on one stack, pending operators on the other, and an incoming operator pops
//! every pending operator that binds at least as tightly. The ranking is not
//! written here — it is [`crate::syntax::ast::prec`], transcribed from the
//! tree-sitter grammar's `precedences` ladders, so `+` at rank 7 and `*` at rank
//! 6 makes `a + b * c` fold `*` first, and `**` at rank 5 marked `Right` makes
//! `2 ** 3 ** 2` fold `2 ** (3 ** 2)`.
//!
//! Two shapes need more than a stack:
//!
//! * **Suffix tails** (`a.b`, `f(x)`, `t[0]`, `x!`, `i++`, `F<T>(…)`) attach to
//!   the operand just read, not to the folded left-hand side. The grammar emits
//!   them in the same chain — `a * b.c` is `[a][* b][.c]` — so they are applied
//!   to the top operand and never wait on the stack.
//! * **A prefix operator's operand is swallowed whole.** `unary_expression`,
//!   `await_expression`, `yield_expression` and `type_assertion` take an
//!   `expression`, and a PEG cannot stop that expression at the right place:
//!   `-a * b` parses as `-(a * b)`, `!a && b` as `!(a && b)`, `await a + b` as
//!   `await (a + b)`. The facade hoists the swallowed chain back out: leading
//!   suffixes stay on the operand (they bind tighter than the prefix), and
//!   everything from the first ranked operator on becomes the prefix's enclosing
//!   chain. The result is the ECMAScript tree — `*(-, a, b)` — even though the
//!   parse is not. `-f()` stays `-(f())`, because a call binds tighter than a
//!   unary operator.
//!
//! `as` / `satisfies` are neither ranked nor suffix-shaped: the grammar's tail
//! eats the expression to its left, so they apply to the *folded* left-hand
//! side (`a + b as T` → `as(+(a, b), T)`). See `prec`'s module docs for why the
//! grammar's precedence data cannot order them against `+`.
//!
//! Everything here is derived from the tree: no operator list is hand-kept, no
//! token text is compared, and a tail the table does not know is attached whole
//! as [`SuffixOp::Other`] instead of being dropped.

use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

use super::decl::{parameters_of, return_type_of, type_annotation_span, Parameter, Parameters};
use super::pattern::BindingPattern;
use super::prec::{self, AssignOp, Assoc, BinaryOp};
use super::shape::BlockStatement;
use super::stmt::Item;
use super::ty::Ty;
use super::{
    child_of_kind, children_of_kind, structural_children, structural_tokens, transparent_child,
    unwrap_node, Node,
};

/// What kind of tail a [`ExprTail`] is. The grammar's eleven `_expr_tail`
/// alternatives, one variant each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExprTailKind {
    Call,
    Member,
    Subscript,
    Binary,
    Update,
    NonNull,
    Assignment,
    Ternary,
    As,
    Satisfies,
    Instantiation,
}

/// One step of the chain after the head: `(x)` in `a(x)`.
#[derive(Debug, Clone)]
pub struct ExprTail {
    kind: ExprTailKind,
    node: Node,
}

impl ExprTail {
    pub fn kind(&self) -> ExprTailKind {
        self.kind
    }

    /// The concrete node (`CALL_EXPRESSION`, …), already stripped of
    /// `_EXPR_TAIL`.
    pub fn node(&self) -> &Node {
        &self.node
    }

    // ------------------------------------------- payloads (D10d)
    //
    // `ExprTailKind` said *which* suffix a step is; the four accessors below say
    // what it carries, so a lowering can read `f(1)`'s arguments, `a.b`'s property
    // and `t[i]`'s index without walking the node itself. Each one answers the
    // empty/`None` case for the other kinds instead of panicking, so a caller can
    // ask every tail the same question.

    /// The arguments of a [`ExprTailKind::Call`] step, in source order; empty for
    /// any other kind.
    ///
    /// A spread argument (`...xs`) is a `SPREAD_ELEMENT`, which is not an
    /// [`Expr`]; it is skipped here exactly as in
    /// [`Expr::call_arguments`](Expr::call_arguments) — the two share
    /// [`arguments_of`]. **This view is short by the spreads by design**; use
    /// [`arguments`](ExprTail::arguments) for the written list.
    pub fn call_arguments(&self) -> Vec<Expr> {
        if self.kind != ExprTailKind::Call {
            return Vec::new();
        }
        call_arguments_in(self.node.raw())
    }

    /// The `ARGUMENTS` node behind a call step, for callers that key by its span.
    /// `None` for a tagged template, which writes no argument list at all.
    pub fn call_arguments_node(&self) -> Option<SyntaxNode> {
        if self.kind != ExprTailKind::Call {
            return None;
        }
        child_of_kind(self.node.raw(), &[SyntaxKind::ARGUMENTS])
    }

    /// The written argument list of a [`ExprTailKind::Call`] step, **spreads
    /// kept apart** and every entry still classifiable:
    ///
    /// ```text
    /// f()            → []
    /// f(a, b)        → [Expression(a), Expression(b)]
    /// f(...args)     → [Spread(...args)]
    /// f(a, ...rest)  → [Expression(a), Spread(...rest)]
    /// ```
    ///
    /// A tagged template writes no argument list and answers `[]`; ask
    /// [`call_form`](ExprTail::call_form) to tell the two apart.
    /// [`arguments_of`] is the expression-only view of the same node, so
    /// `arguments().len()` always equals [`argument_count`](ExprTail::argument_count).
    pub fn arguments(&self) -> Vec<Argument> {
        if self.kind != ExprTailKind::Call {
            return Vec::new();
        }
        argument_list_in(self.node.raw())
    }

    /// Which of the two `call_expression` shapes this step is — the question the
    /// empty argument list could not answer:
    ///
    /// | written | `call_form()` | `ARGUMENTS` node |
    /// |---|---|---|
    /// | `f()` | `Arguments` | present, empty |
    /// | `` tag`x${y}` `` | `TaggedTemplate` | absent |
    ///
    /// `None` for every kind that is not a call.
    pub fn call_form(&self) -> Option<CallForm> {
        if self.kind != ExprTailKind::Call {
            return None;
        }
        call_form_in(self.node.raw())
    }

    /// The written type arguments of a [`ExprTailKind::Call`] step —
    /// `f<T>(x)` answers one [`Ty`] (`T`), `f(x)` answers none — or of an
    /// [`ExprTailKind::Instantiation`] step (`F<T>` as a tail of its own); empty
    /// for every other kind.
    ///
    /// The grammar puts `TYPE_ARGUMENTS` **inside** `CALL_EXPRESSION`
    /// (`call_expression = [ type_arguments _ ] _ arguments`, `typescript.abnf:658`),
    /// which is why the flat chain used to fold `f<T>(1)` into one `Call` step
    /// with no visible instantiation.
    pub fn type_arguments(&self) -> Vec<Ty> {
        match self.kind {
            ExprTailKind::Call | ExprTailKind::Instantiation => type_arguments_in(self.node.raw()),
            _ => Vec::new(),
        }
    }

    /// Whether the step writes a `<…>` instantiation at all — the flag a
    /// lowering needs to decide whether the emitted call carries a
    /// `type_arguments` field (`ETS2AIM-P3B` §6.2: the production side answered
    /// 1 where this side answered 0).
    pub fn has_type_arguments(&self) -> bool {
        match self.kind {
            ExprTailKind::Call | ExprTailKind::Instantiation => {
                child_of_kind(self.node.raw(), &[SyntaxKind::TYPE_ARGUMENTS]).is_some()
            }
            _ => false,
        }
    }

    /// The quasi of a tagged template (`` tag`x${y}` ``) — its static fragments
    /// and its holes; `None` for a call with an argument list, and for every
    /// other kind.
    pub fn tagged_template(&self) -> Option<TaggedTemplate> {
        if self.kind != ExprTailKind::Call {
            return None;
        }
        tagged_template_in(self.node.raw())
    }

    /// How many arguments a [`ExprTailKind::Call`] step writes, **spread elements
    /// included**: `f()` is 0, `f(1)` is 1, `f(...xs)` is 1. Any other kind
    /// answers 0.
    ///
    /// [`call_arguments`](ExprTail::call_arguments) skips `SPREAD_ELEMENT` because
    /// a spread is not an [`Expr`], so a caller that needs the written argument
    /// count -- the reference's `0 < e.arguments.length` guard is one -- asks here
    /// instead of recounting the node.
    pub fn argument_count(&self) -> usize {
        match self.call_arguments_node() {
            Some(arguments) => argument_count_of(&arguments),
            None => 0,
        }
    }

    /// `true` when **this step** is written with the optional-chain operator
    /// (`a?.b`, `t?.[k]`).
    ///
    /// The operator is a **token kind** ([`SyntaxKind::OPTIONAL_CHAIN`], `?.`) —
    /// the grammar's `optional_chain` rule (`typescript.abnf:296`) — so no
    /// spelling comparison is involved. The check is on the token, not on the
    /// node kind, so it answers `true` for any step shape the grammar ever puts
    /// the token on.
    ///
    /// A **call** step can carry it since `GRAMMAR-FIX` (2026-12-01):
    /// `call_expression = [ type_arguments _ ] _ [ optional_chain _ ] _
    /// arguments` (`typescript.abnf:658`) spells `f?.(x)` and `f<T>?.(x)`, so
    /// `f?.()` is one call step whose own `?.` answers `true` here. Before that
    /// the rule had no optional branch and `?.(` fell into the S6 recovery
    /// region (measured then: `f?.();` parsed to `f` + an `ERROR_STATEMENT`
    /// holding `"?.()"` + an empty statement).
    pub fn is_optional_chain(&self) -> bool {
        optional_chain_in(self.node.raw())
    }

    /// The property name of a [`ExprTailKind::Member`] step: `prop` in `a.prop`,
    /// `#p` in `a.#p`; `None` for another kind.
    pub fn member_name(&self) -> Option<String> {
        if self.kind != ExprTailKind::Member {
            return None;
        }
        member_name_in(self.node.raw())
    }

    /// Is this member step's name a **private name** (`#p` in `a.#p`)?
    ///
    /// `false` for another kind. The consumer that needs it is the one AIM forces:
    /// a `.name` step becomes a `StaticMember` whose `property` keeps the `#`, and only
    /// this bit says the step is a private field access rather than an ordinary member.
    pub fn is_private_name(&self) -> bool {
        if self.kind != ExprTailKind::Member {
            return false;
        }
        member_name_is_private_in(self.node.raw())
    }

    /// The index expression of a [`ExprTailKind::Subscript`] step: `0` in `t[0]`;
    /// `None` for another kind.
    pub fn subscript_index(&self) -> Option<Expr> {
        if self.kind != ExprTailKind::Subscript {
            return None;
        }
        subscript_index_in(self.node.raw())
    }
}

/// The arguments of one `CALL_EXPRESSION` node. Split out so
/// [`ExprTail::call_arguments`] and [`SuffixExpression::call_arguments`] answer
/// from one implementation.
fn call_arguments_in(node: &SyntaxNode) -> Vec<Expr> {
    match child_of_kind(node, &[SyntaxKind::ARGUMENTS]) {
        Some(arguments) => arguments_of(&arguments),
        None => Vec::new(),
    }
}

/// The written argument list of one call-shaped node — `CALL_EXPRESSION` with an
/// `ARGUMENTS`, `NEW_EXPRESSION`, or a bare `ARGUMENTS` — **spreads kept apart**.
///
/// One implementation for every spelling: [`ExprTail::arguments`],
/// [`SuffixExpression::arguments`], [`Expr::arguments`] and
/// [`NewParts::arguments`] all read the same node the same way, so `f(...xs)` and
/// `new C(...xs)` cannot drift.
fn argument_list_in(node: &SyntaxNode) -> Vec<Argument> {
    let Some(arguments) = child_of_kind(node, &[SyntaxKind::ARGUMENTS]) else {
        return Vec::new();
    };
    argument_list_of(&arguments)
}

/// The written type arguments of one node, in source order — `f<T>(x)`,
/// `new C<T>()` and an `INSTANTIATION_EXPRESSION` all hold a `TYPE_ARGUMENTS`
/// child.
fn type_arguments_in(node: &SyntaxNode) -> Vec<Ty> {
    let Some(arguments) = child_of_kind(node, &[SyntaxKind::TYPE_ARGUMENTS]) else {
        return Vec::new();
    };
    children_of_kind(&arguments, &[SyntaxKind::TYPE])
        .iter()
        .filter_map(Ty::new)
        .collect()
}

/// Which `call_expression` alternative a `CALL_EXPRESSION` node took:
/// `[ type_arguments ] arguments` (an `ARGUMENTS` child) or `template_string`
/// (a `TEMPLATE_STRING` child).
fn call_form_in(node: &SyntaxNode) -> Option<CallForm> {
    if child_of_kind(node, &[SyntaxKind::ARGUMENTS]).is_some() {
        return Some(CallForm::Arguments);
    }
    if child_of_kind(node, &[SyntaxKind::TEMPLATE_STRING]).is_some() {
        return Some(CallForm::TaggedTemplate);
    }
    None
}

/// The `TEMPLATE_STRING` of a `CALL_EXPRESSION`, when the step is a tagged
/// template.
fn tagged_template_in(node: &SyntaxNode) -> Option<TaggedTemplate> {
    if call_form_in(node) != Some(CallForm::TaggedTemplate) {
        return None;
    }
    let quasi = child_of_kind(node, &[SyntaxKind::TEMPLATE_STRING])?;
    Some(TaggedTemplate {
        node: Node::new(quasi),
    })
}

/// The static fragments of a `TEMPLATE_STRING`, one per hole plus one — the
/// aligned list, not the `LiteralValue::Template` chunk list.
///
/// A `TEMPLATE_STRING` node holds the two backticks as tokens, so reading
/// `children_with_tokens` skips them by construction; every hole boundary is a
/// `TEMPLATE_SUBSTITUTION` node, which is where the current fragment is pushed.
fn template_quasis_in(node: &SyntaxNode) -> Vec<String> {
    let mut quasis: Vec<String> = Vec::new();
    let mut current = String::new();
    for element in node.children_with_tokens() {
        match element {
            // The only token that is not content is the backtick.
            rowan::NodeOrToken::Token(token) => {
                if token.kind() != SyntaxKind::BACK_QUOTE {
                    current.push_str(token.text());
                }
            }
            rowan::NodeOrToken::Node(node) => {
                if node.kind() == SyntaxKind::TEMPLATE_SUBSTITUTION {
                    quasis.push(std::mem::take(&mut current));
                } else {
                    // A template's whitespace is **content**, not trivia: the grammar's
                    // `_` runs (after the opening backquote and around every hole) swallow
                    // it into a trivia node, while `oxc`'s `TemplateElement.value.raw`
                    // keeps it as typed. Measured before this arm existed:
                    // `` `${a} ${b}` `` answered `["", "", ""]` here against
                    // `["", " ", ""]` from `oxc` — the 28 `differ` the first run of this
                    // batch read.
                    current.push_str(&node.text().to_string());
                }
            }
        }
    }
    quasis.push(current);
    quasis
}

/// How many holes (`${…}`) a `TEMPLATE_STRING` writes — the written count, even
/// when a hole is not an [`Expr`] (see [`template_substitutions_in`]).
fn template_substitution_count_in(node: &SyntaxNode) -> usize {
    structural_children(node)
        .filter(|child| child.kind() == SyntaxKind::TEMPLATE_SUBSTITUTION)
        .count()
}

/// The hole expressions of a `TEMPLATE_STRING`, in source order.
///
/// A hole the grammar reads as a comma sequence (`${1, 2}` is a
/// `SEQUENCE_EXPRESSION`, not an `EXPRESSION`) has no [`Expr`], so it is not in
/// this list while [`template_substitution_count_in`] still counts it — the
/// caller compares the two and refuses the template rather than shorten the list.
fn template_substitutions_in(node: &SyntaxNode) -> Vec<Expr> {
    structural_children(node)
        .filter(|child| child.kind() == SyntaxKind::TEMPLATE_SUBSTITUTION)
        .filter_map(|substitution| {
            let expressions = child_of_kind(&substitution, &[SyntaxKind::_EXPRESSIONS])?;
            let expression = child_of_kind(&expressions, &[SyntaxKind::EXPRESSION])?;
            Expr::new(&expression)
        })
        .collect()
}

/// Whether a step that carries `?.` is anywhere in `tree`'s suffix chain: the
/// base itself, or the base of the base, …
///
/// Only suffixes can carry the token, so the walk stops at the first non-suffix
/// — in particular at a parenthesised operand, which ends the chain:
/// `(a?.b)()` is not an optional call.
fn base_is_optional(tree: &ExprTree) -> bool {
    let mut current = tree;
    while let ExprTree::Suffix(suffix) = current {
        if suffix.is_optional_chain() {
            return true;
        }
        current = &suffix.base;
    }
    false
}

/// Whether a node is written with the optional-chain operator `?.`.
///
/// A **token** check ([`SyntaxKind::OPTIONAL_CHAIN`], the grammar's
/// `optional_chain` rule at `typescript.abnf:296`) and nothing else: no node-kind
/// gate, so a step shape the grammar gains later (an optional call) answers for
/// itself without this function changing.
fn optional_chain_in(node: &SyntaxNode) -> bool {
    structural_tokens(node).any(|token| token.kind() == SyntaxKind::OPTIONAL_CHAIN)
}

/// The property name of a `MEMBER_EXPRESSION` node (`MEMBER_EXPRESSION` holds
/// only `.name` / `?.name`, never the object).
fn member_name_in(node: &SyntaxNode) -> Option<String> {
    structural_tokens(node)
        .find(|token| {
            matches!(
                token.kind(),
                SyntaxKind::IDENTIFIER | SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER
            )
        })
        .map(|token| token.text().to_owned())
}

/// Is this member step's name an ECMAScript **private name** (`#hidden`)?
///
/// The token kind is the fact — `member_expression` writes `.name` / `?.name` and the
/// name is either an `IDENTIFIER` or a `PRIVATE_PROPERTY_IDENTIFIER` token rule — so no
/// text prefix is inspected. One implementation for [`ExprTail::is_private_name`] and
/// [`SuffixExpression::is_private_name`], the same way [`member_name_in`] serves both.
fn member_name_is_private_in(node: &SyntaxNode) -> bool {
    structural_tokens(node).any(|token| token.kind() == SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER)
}

/// The index expression of a `SUBSCRIPT_EXPRESSION` node.
fn subscript_index_in(node: &SyntaxNode) -> Option<Expr> {
    let expressions = child_of_kind(node, &[SyntaxKind::_EXPRESSIONS])?;
    child_of_kind(&expressions, &[SyntaxKind::EXPRESSION]).and_then(|node| Expr::new(&node))
}

/// An `EXPRESSION` node: one head plus zero or more tails.
#[derive(Debug, Clone)]
pub struct Expr {
    node: SyntaxNode,
}

impl Expr {
    /// Wrap an `EXPRESSION` node. Callers get an `Expr` from
    /// [`crate::syntax::ast::Declarator::initializer`], never by casting.
    pub(crate) fn new(node: &SyntaxNode) -> Option<Expr> {
        if node.kind() != SyntaxKind::EXPRESSION {
            return None;
        }
        Some(Expr { node: node.clone() })
    }

    pub fn debug_name(&self) -> String {
        super::kind_name(self.node.kind())
    }

    pub fn text(&self) -> String {
        // The bytes of `span()`, not the node's raw text — see
        // `super::content_text`.
        super::content_text(&self.node)
    }

    /// The whole expression's content range — the `EXPRESSION` node, so for
    /// `f(1).g` it covers all six bytes. A single [`ExprTree`] node's own range is
    /// only its operator segment; [`ExprTree::span`] is the one that answers "the
    /// written extent of this subtree".
    pub fn span(&self) -> (usize, usize) {
        super::content_span(&self.node)
    }

    /// The byte offset of the expression's first token.
    pub fn start(&self) -> usize {
        u32::from(self.node.text_range().start()) as usize
    }

    /// The atom, with `_EXPR_HEAD` and every transparent wrapper below it
    /// looked through: for `a` this is the `_IDENTIFIER` node, for `1` the
    /// `PRIMARY_EXPRESSION` holding the number token.
    pub fn head(&self) -> Option<Node> {
        let head = child_of_kind(&self.node, &[SyntaxKind::_EXPR_HEAD])?;
        Some(Node::new(unwrap_node(&head)))
    }

    /// The tail list, each tail split to its concrete node.
    ///
    /// Almost every tail sits inside a `_EXPR_TAIL` wrapper. The exception is a
    /// postfix `++` / `--`: it is a `[no LineTerminator here]` position, so the
    /// grammar (S6) spells it as `( _sp update_expression )` outside the
    /// pipeline node and the `UPDATE_EXPRESSION` lands directly under
    /// `EXPRESSION`. Both spellings produce the same [`ExprTail`].
    pub fn tails(&self) -> Vec<ExprTail> {
        structural_children(&self.node)
            .filter(|child| {
                matches!(
                    child.kind(),
                    SyntaxKind::_EXPR_TAIL | SyntaxKind::UPDATE_EXPRESSION
                )
            })
            .filter_map(|tail| {
                let inner = unwrap_tail(&tail);
                let kind = match inner.kind() {
                    SyntaxKind::CALL_EXPRESSION => ExprTailKind::Call,
                    SyntaxKind::MEMBER_EXPRESSION => ExprTailKind::Member,
                    SyntaxKind::SUBSCRIPT_EXPRESSION => ExprTailKind::Subscript,
                    SyntaxKind::BINARY_EXPRESSION => ExprTailKind::Binary,
                    SyntaxKind::UPDATE_EXPRESSION => ExprTailKind::Update,
                    SyntaxKind::NON_NULL_EXPRESSION => ExprTailKind::NonNull,
                    SyntaxKind::ASSIGNMENT_EXPRESSION => ExprTailKind::Assignment,
                    SyntaxKind::TERNARY_EXPRESSION => ExprTailKind::Ternary,
                    SyntaxKind::AS_EXPRESSION => ExprTailKind::As,
                    SyntaxKind::SATISFIES_EXPRESSION => ExprTailKind::Satisfies,
                    SyntaxKind::INSTANTIATION_EXPRESSION => ExprTailKind::Instantiation,
                    _ => return None,
                };
                Some(ExprTail {
                    kind,
                    node: Node::new(inner),
                })
            })
            .collect()
    }

    /// The identifier this expression *is*, in one call: `Some("a")` for `a`,
    /// `None` for `1`, `a + b`, `f(x)`. Reaching the name previously took
    /// `EXPRESSION > _EXPR_HEAD > PRIMARY_EXPRESSION > _IDENTIFIER > IDENTIFIER`.
    pub fn identifier(&self) -> Option<String> {
        let head = self.head()?;
        identifier_of(head.raw())
    }

    /// The head's text, whatever it is: `"1"`, `"\"s\""`, `"this"`, `"a"`.
    pub fn atom_text(&self) -> Option<String> {
        self.head().map(|head| head.text().trim().to_owned())
    }

    /// **The restored tree.** The flat chain becomes nesting: `a + b * c` is
    /// `Add(a, Mul(b, c))`, `a - b - c` is `Sub(Sub(a, b), c)`, `a = b = c` is
    /// `Assign(a, Assign(b, c))`. One call; nothing about the chain survives in
    /// the result.
    pub fn tree(&self) -> ExprTree {
        ExprTree::of(&self.node)
    }

    /// The restored tree when the whole expression is one binary operation —
    /// the common case for a checker, spelled once. `None` when the root is an
    /// assignment, a ternary, a call, … (ask [`Expr::tree`] for those).
    pub fn binary(&self) -> Option<BinaryExpression> {
        match self.tree() {
            ExprTree::Binary(binary) => Some(binary),
            _ => None,
        }
    }

    /// How many `_EXPR_HEAD`s this expression's own chain rests on, counting the
    /// heads inside the arguments a prefix operator swallowed and the whole
    /// expressions an assignment / ternary tail carries.
    ///
    /// Test-only: the S4 conservation gate counts the operands one way
    /// ([`ExprTree::atom_count`], from the restored tree) and this way (from the
    /// L0 nodes), so a drift between them is a failed assertion rather than a
    /// silent loss.
    #[cfg(test)]
    pub(crate) fn chain_head_count(&self) -> usize {
        /// `n` in `_EXPR_HEAD`.
        fn of_expression(expression: &SyntaxNode) -> usize {
            let mut total = 0;
            for child in structural_children(expression) {
                match child.kind() {
                    SyntaxKind::_EXPR_HEAD => total += of_head(&child),
                    SyntaxKind::_EXPR_TAIL => {
                        let inner = unwrap_node(&child);
                        match inner.kind() {
                            SyntaxKind::BINARY_EXPRESSION => {
                                if let Some(head) = child_of_kind(&inner, &[SyntaxKind::_EXPR_HEAD])
                                {
                                    total += of_head(&head);
                                }
                            }
                            // `assignment_expression = op expression` — the
                            // right operand is a whole expression.
                            SyntaxKind::ASSIGNMENT_EXPRESSION => {
                                if let Some(right) =
                                    child_of_kind(&inner, &[SyntaxKind::EXPRESSION])
                                {
                                    total += of_expression(&right);
                                }
                            }
                            // `? consequence : alternative`
                            SyntaxKind::TERNARY_EXPRESSION => {
                                for inner in structural_children(&inner)
                                    .filter(|node| node.kind() == SyntaxKind::EXPRESSION)
                                {
                                    total += of_expression(&inner);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            total
        }

        /// One head, plus the heads of the chain a prefix operator swallowed.
        fn of_head(head: &SyntaxNode) -> usize {
            let node = unwrap_node(head);
            let argument = match node.kind() {
                SyntaxKind::UNARY_EXPRESSION
                | SyntaxKind::AWAIT_EXPRESSION
                | SyntaxKind::YIELD_EXPRESSION
                | SyntaxKind::TYPE_ASSERTION => child_of_kind(&node, &[SyntaxKind::EXPRESSION]),
                _ => None,
            };
            let mut total = 1;
            if let Some(argument) = argument {
                total += of_expression(&argument);
            }
            total
        }

        of_expression(&self.node)
    }
}

/// A restored expression tree.
///
/// Every variant points at the concrete node it came from ([`ExprTree::node`]),
/// so spans and `text()` work on a restored tree exactly as they do on a flat
/// one. `Debug` prints the source shape; `Display` prints the *restored* shape
/// (`+(a, *(b, c))`), which is what the S4 report quotes.
#[derive(Debug, Clone)]
pub enum ExprTree {
    /// A leaf: one operand, whatever it is (`a`, `1`, `(a + b)`, `new Foo(1)`).
    Atom(Node),
    /// A prefix operator and the operand it was applied to.
    Prefix(PrefixExpression),
    /// A suffix (`a.b`, `f(x)`, `t[0]`, `x!`, `i++`) and its base.
    Suffix(SuffixExpression),
    Binary(BinaryExpression),
    Assign(AssignmentExpression),
    /// `as T` / `satisfies T`.
    Cast(CastExpression),
    Ternary(TernaryExpression),
}

impl ExprTree {
    /// Restore an `EXPRESSION` node. `None`-shaped input is impossible (an
    /// `EXPRESSION` always has one head), but a malformed chain falls back to
    /// the node itself rather than panicking — a PEG tree is never `Err` until
    /// S6, so a panic here would be a process abort (`panic = "abort"`).
    fn of(expression: &SyntaxNode) -> ExprTree {
        let elements = chain_elements(expression);
        if elements.is_empty() {
            return ExprTree::Atom(Node::new(unwrap_node(expression)));
        }
        fold(elements, expression)
    }

    /// The concrete node this tree came from: the head for an atom, the
    /// operator node for a binary / assignment / ternary / prefix / suffix.
    pub fn node(&self) -> &Node {
        match self {
            ExprTree::Atom(node) => node,
            ExprTree::Prefix(expression) => &expression.node,
            ExprTree::Suffix(expression) => &expression.node,
            ExprTree::Binary(expression) => &expression.node,
            ExprTree::Assign(expression) => &expression.node,
            ExprTree::Cast(expression) => &expression.node,
            ExprTree::Ternary(expression) => &expression.node,
        }
    }

    /// The **written extent of the restored subtree**.
    ///
    /// Deliberately not `self.node().start()..self.node().end()`: a tail
    /// variant's concrete node is only its operator segment — measured on the
    /// dump, `f(1).g` gives `MEMBER_EXPRESSION@14..16` for the `.g` arm and
    /// `a + b * c` gives `BINARY_EXPRESSION@18..21` for the `* c` arm — so the
    /// extent is the union of the node's own range with the operand ranges below
    /// it. `Atom` is its node.
    pub fn span(&self) -> (usize, usize) {
        match self {
            ExprTree::Atom(node) => super::content_span(node.raw()),
            // The operator's first byte through the operand's last byte, **not** the union
            // with the node's content span: the grammar's `unary_expression` holds the whole
            // inner `EXPRESSION`, so for `!x ? c : d` the `UNARY_EXPRESSION` node covers
            // `!x ? c : d` while the written extent of the prefix is `!x`. This is the same
            // composition the expression layer's Prefix arm uses for `aim::Unary.span`.
            ExprTree::Prefix(expression) => (
                super::content_span(expression.node.raw()).0,
                expression.operand.span().1,
            ),
            ExprTree::Suffix(expression) => super::union_span(
                expression.base.span(),
                super::content_span(expression.node.raw()),
            ),
            // The two operands' own extents; the operator sits between them. The node's
            // content span is deliberately not unioned in: a `BINARY_EXPRESSION` absorbs a
            // ternary tail (`a && b ? c : d`'s `&&` node covers the whole expression), and a
            // parent that composed its span from this child would over-run by the tail — the
            // shape G24 exposed when it admitted the 54 `new a.b.C()` statements.
            ExprTree::Binary(expression) => (expression.left.span().0, expression.right.span().1),
            ExprTree::Assign(expression) => super::union_span(
                super::union_span(expression.left.span(), expression.right.span()),
                super::content_span(expression.node.raw()),
            ),
            ExprTree::Cast(expression) => super::union_span(
                super::content_span(expression.node.raw()),
                expression.operand.span(),
            ),
            ExprTree::Ternary(expression) => super::union_span(
                super::union_span(
                    super::union_span(expression.condition.span(), expression.consequence.span()),
                    expression.alternative.span(),
                ),
                super::content_span(expression.node.raw()),
            ),
        }
    }

    /// The binary form, when this node is one: `left`, `right`, `operator`.
    pub fn binary(&self) -> Option<&BinaryExpression> {
        match self {
            ExprTree::Binary(expression) => Some(expression),
            _ => None,
        }
    }

    /// The leftmost atom — `a` in `a + b * c`, `(a + b)` in `(a + b) * c`.
    pub fn leftmost_atom(&self) -> Option<&Node> {
        match self {
            ExprTree::Atom(node) => Some(node),
            ExprTree::Prefix(expression) => expression.operand.leftmost_atom(),
            ExprTree::Suffix(expression) => expression.base.leftmost_atom(),
            ExprTree::Binary(expression) => expression.left.leftmost_atom(),
            ExprTree::Assign(expression) => expression.left.leftmost_atom(),
            ExprTree::Cast(expression) => expression.operand.leftmost_atom(),
            ExprTree::Ternary(expression) => expression.condition.leftmost_atom(),
        }
    }

    /// Number of `Atom` leaves. The S4 conservation gate compares this with the
    /// number of `_EXPR_HEAD`s in the same subtree: restoring a chain must
    /// neither invent nor drop an operand.
    pub fn atom_count(&self) -> usize {
        match self {
            ExprTree::Atom(_) => 1,
            ExprTree::Prefix(expression) => expression.operand.atom_count(),
            ExprTree::Suffix(expression) => expression.base.atom_count(),
            ExprTree::Binary(expression) => {
                expression.left.atom_count() + expression.right.atom_count()
            }
            ExprTree::Assign(expression) => {
                expression.left.atom_count() + expression.right.atom_count()
            }
            ExprTree::Cast(expression) => expression.operand.atom_count(),
            ExprTree::Ternary(expression) => {
                expression.condition.atom_count()
                    + expression.consequence.atom_count()
                    + expression.alternative.atom_count()
            }
        }
    }

    /// Number of prefix operators. The conservation gate adds this to
    /// [`ExprTree::atom_count`]: a prefix stands for one `_EXPR_HEAD`, but it is
    /// not an atom.
    pub fn prefix_count(&self) -> usize {
        match self {
            ExprTree::Atom(_) => 0,
            ExprTree::Prefix(expression) => 1 + expression.operand.prefix_count(),
            ExprTree::Suffix(expression) => expression.base.prefix_count(),
            ExprTree::Binary(expression) => {
                expression.left.prefix_count() + expression.right.prefix_count()
            }
            ExprTree::Assign(expression) => {
                expression.left.prefix_count() + expression.right.prefix_count()
            }
            ExprTree::Cast(expression) => expression.operand.prefix_count(),
            ExprTree::Ternary(expression) => {
                expression.condition.prefix_count()
                    + expression.consequence.prefix_count()
                    + expression.alternative.prefix_count()
            }
        }
    }

    /// Every binary node in the tree, outermost first. For a checker that wants
    /// "all the operators in this expression" without walking by hand.
    pub fn binaries(&self) -> Vec<&BinaryExpression> {
        let mut found = Vec::new();
        self.collect_binaries(&mut found);
        found
    }

    fn collect_binaries<'tree>(&'tree self, found: &mut Vec<&'tree BinaryExpression>) {
        match self {
            ExprTree::Binary(expression) => {
                found.push(expression);
                expression.left.collect_binaries(found);
                expression.right.collect_binaries(found);
            }
            ExprTree::Assign(expression) => {
                expression.left.collect_binaries(found);
                expression.right.collect_binaries(found);
            }
            ExprTree::Cast(expression) => expression.operand.collect_binaries(found),
            ExprTree::Prefix(expression) => expression.operand.collect_binaries(found),
            ExprTree::Suffix(expression) => expression.base.collect_binaries(found),
            ExprTree::Ternary(expression) => {
                expression.condition.collect_binaries(found);
                expression.consequence.collect_binaries(found);
                expression.alternative.collect_binaries(found);
            }
            ExprTree::Atom(_) => {}
        }
    }

    /// Every [`SuffixExpression`] in the tree, **innermost first** — the order
    /// they are written in (`f(1).g` answers the `f(1)` step, then `.g`).
    ///
    /// The tree form of [`Expr::tails`](Expr::tails), and the way a caller reaches
    /// [`SuffixExpression::call_arguments`] / `member_name` / `subscript_index`
    /// without walking the flat chain.
    pub fn suffixes(&self) -> Vec<&SuffixExpression> {
        let mut found = Vec::new();
        self.collect_suffixes(&mut found);
        found
    }

    fn collect_suffixes<'tree>(&'tree self, found: &mut Vec<&'tree SuffixExpression>) {
        match self {
            ExprTree::Suffix(expression) => {
                expression.base.collect_suffixes(found);
                found.push(expression);
            }
            ExprTree::Binary(expression) => {
                expression.left.collect_suffixes(found);
                expression.right.collect_suffixes(found);
            }
            ExprTree::Assign(expression) => {
                expression.left.collect_suffixes(found);
                expression.right.collect_suffixes(found);
            }
            ExprTree::Cast(expression) => expression.operand.collect_suffixes(found),
            ExprTree::Prefix(expression) => expression.operand.collect_suffixes(found),
            ExprTree::Ternary(expression) => {
                expression.condition.collect_suffixes(found);
                expression.consequence.collect_suffixes(found);
                expression.alternative.collect_suffixes(found);
            }
            ExprTree::Atom(_) => {}
        }
    }

    /// The leaf this tree node is, when it is one ([`ExprTree::Atom`]); `None`
    /// for every operator node.
    ///
    /// Every operator accessor hands out operands as `&ExprTree`
    /// ([`BinaryExpression::left`] / [`SuffixExpression::base`] /
    /// [`TernaryExpression::condition`] …), so this is where the “is it a leaf,
    /// and what is it” question is asked. Before it existed the answer stopped at
    /// a [`Node`], and the only facade constructor (`Expr::new`) refuses every
    /// operand node — measured, not inferred: `ETS2AIM-P3` §2.1.
    pub fn atom(&self) -> Option<Atom> {
        match self {
            ExprTree::Atom(node) => Some(Atom { node: node.clone() }),
            _ => None,
        }
    }
}

/// One **leaf operand** of a restored [`ExprTree`]: what [`ExprTree::Atom`]
/// carries.
///
/// `ETS2AIM-P3` §2.1 / §3 G1 measured the gap this type closes. Before it an atom
/// was only a [`Node`], whose public surface is `debug_name` / `text` / `start` /
/// `end`; and the only facade path from a node to a category, `Expr::new`,
/// requires a node of kind `EXPRESSION` — while an operand node is `_IDENTIFIER` /
/// `PRIMARY_EXPRESSION` / `PARENTHESIZED_EXPRESSION` (measured: `Expr::new`
/// answered `None` for every operand of `a + b * c`, of `(a + b) * c` and of
/// `obj.m(1, 2)`). The two ways around that are both forbidden:
/// [`Node::debug_name`] compares a *diagnostic* string, and `node.raw().kind()`
/// is the L0 node, out of bounds for a consumer of this layer (discipline #1).
///
/// So the category is answered **here**, where a kind comparison is legal — this
/// module already matches kinds to restore the tree — and handed out as
/// [`AtomKind`]: a consumer asks `kind()` / `identifier()` / `literal()` /
/// `parenthesized()` and never sees a kind, a node or a byte to compare.
#[derive(Debug, Clone)]
pub struct Atom {
    node: Node,
}

impl Atom {
    /// What this operand **is** — the question the tree could not answer.
    ///
    /// `None` means the node is not one of the leaf forms `typescript.abnf`
    /// declares under `_expr_head` (`expression`'s pipeline node and
    /// `primary_expression`'s alternatives): an operand the grammar could not
    /// class, which a caller must treat as out of bounds rather than guess at.
    pub fn kind(&self) -> Option<AtomKind> {
        atom_kind(self.node.raw())
    }

    /// The name, when this operand is one: `a` in `a + b`, `obj` in `obj.m(1)`.
    pub fn identifier(&self) -> Option<String> {
        identifier_of(self.node.raw())
    }

    /// The value, when this operand **is** a literal.
    ///
    /// `None` for a parenthesized operand even when the parens hold a literal:
    /// `(1)` is a `PARENTHESIZED_EXPRESSION`, and calling it a number would drop
    /// the structure the grammar wrote. [`Atom::kind`] answers
    /// [`AtomKind::Parenthesized`], and [`Atom::parenthesized`] hands out the
    /// inner expression.
    pub fn literal(&self) -> Option<LiteralValue> {
        if self.is_parenthesized() {
            return None;
        }
        literal_of(self.node.raw())
    }

    /// The literal family — the same answer as [`Atom::literal`], for callers that
    /// only choose a node type per family.
    pub fn literal_class(&self) -> Option<LiteralClass> {
        self.literal().map(|value| value.class())
    }

    /// `(a + b)` — the parens are structure, not a wrapper to look through.
    pub fn is_parenthesized(&self) -> bool {
        self.node.raw().kind() == SyntaxKind::PARENTHESIZED_EXPRESSION
    }

    /// The expression the parens hold, for an [`AtomKind::Parenthesized`]
    /// operand: `(a + b)` answers the `a + b` expression, whose own tree has
    /// classifiable operands. `None` for every other atom, and for a
    /// parenthesized *sequence* (`(a, b)`), which is not an `EXPRESSION` —
    /// ask [`Atom::parenthesized_sequence`] for that spelling.
    pub fn parenthesized(&self) -> Option<Expr> {
        if !self.is_parenthesized() {
            return None;
        }
        child_of_kind(self.node.raw(), &[SyntaxKind::EXPRESSION])
            .and_then(|inner| Expr::new(&inner))
    }

    /// The **comma sequence** a parenthesized operand holds — `(a, b)` — when it
    /// writes one.
    ///
    /// `parenthesized_expression = l_paren _ ( expression / sequence_expression ) _
    /// r_paren` (`typescript.abnf:1004`), so the two spellings are different child
    /// nodes and one accessor cannot answer both. `None` for a parenthesized single
    /// expression (that is [`Atom::parenthesized`]) and for every other atom. AIM
    /// models the whole thing as `Parenthesized(Sequence{ … })`, which is what
    /// production builds from `oxc`'s `ParenthesizedExpression { expression:
    /// SequenceExpression }`.
    pub fn parenthesized_sequence(&self) -> Option<ParenthesizedSequence> {
        if !self.is_parenthesized() {
            return None;
        }
        let sequence = child_of_kind(self.node.raw(), &[SyntaxKind::SEQUENCE_EXPRESSION])?;
        Some(ParenthesizedSequence {
            node: Node::new(sequence),
        })
    }

    /// The payload of a **plain template literal** — `` `a${x}b` ``: the
    /// static fragments aligned with the holes, and the hole expressions.
    ///
    /// [`Atom::literal`] answers [`LiteralValue::Template`] for the same operand,
    /// and that value lists only the non-empty static chunks with no hole paired
    /// to them. A consumer building `aim::TemplateLiteral` needs the aligned
    /// pair, which is what this handle gives. `None` for every operand that is
    /// not a `TEMPLATE_STRING` (a tagged template's quasi is a suffix step, see
    /// [`ExprTail::tagged_template`], not a leaf).
    pub fn template_literal(&self) -> Option<TemplateLiteral> {
        let node = unwrap_node(self.node.raw());
        if node.kind() != SyntaxKind::TEMPLATE_STRING {
            return None;
        }
        Some(TemplateLiteral {
            node: Node::new(node),
        })
    }

    /// The payload of an [`AtomKind::ArrowFunction`], `None` for every other
    /// atom: its parameters, whether it is `async`, and its body.
    ///
    /// [`Atom::kind`] says *that* the operand is an arrow and stops there —
    /// `ETS2AIM-P3B` §4.1 measured that as 2998 statements a consumer had to
    /// drop, because an arrow with no readable parameters and no readable body
    /// cannot be rebuilt.
    pub fn arrow_parts(&self) -> Option<ArrowParts> {
        if self.node.raw().kind() != SyntaxKind::ARROW_FUNCTION {
            return None;
        }
        Some(ArrowParts {
            node: self.node.clone(),
        })
    }

    /// The entries of an [`AtomKind::Object`], in source order; empty for every
    /// other atom — the same convention [`Expr::object_keys`] follows, so an
    /// object literal with no entries (`{}`) and a non-object both answer empty
    /// while [`Atom::kind`] tells them apart.
    ///
    /// Blocked 1558 statements with no accessor at all.
    pub fn object_entries(&self) -> Vec<ObjectEntry> {
        let node = self.node.raw();
        if node.kind() != SyntaxKind::OBJECT {
            return Vec::new();
        }
        structural_children(node)
            .filter(|child| {
                matches!(
                    child.kind(),
                    SyntaxKind::PAIR
                        | SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER
                        | SyntaxKind::METHOD_DEFINITION
                        | SyntaxKind::SPREAD_ELEMENT
                )
            })
            .map(|child| ObjectEntry {
                node: Node::new(child),
            })
            .collect()
    }

    /// The payload of an [`AtomKind::New`], `None` for every other atom: the
    /// callee, the type arguments and the arguments.
    ///
    /// Blocked 81 statements. [`Expr::call_arguments`] already answered the
    /// arguments of a `new` head; what was missing was the callee.
    pub fn new_parts(&self) -> Option<NewParts> {
        if self.node.raw().kind() != SyntaxKind::NEW_EXPRESSION {
            return None;
        }
        Some(NewParts {
            node: self.node.clone(),
        })
    }

    /// The payload of an [`AtomKind::ImportExpression`] — `import('m')` — the written
    /// argument list of the grammar's `arguments` node
    /// (`import_expression = import_kw !_idc _ arguments`, `typescript.abnf:1362`), spreads
    /// kept apart. `None` for every other atom.
    ///
    /// ECMAScript's `ImportCall : import ( AssignmentExpression ,? )` writes one argument for
    /// the ordinary spelling and two for the options spelling; both are handed out and the
    /// caller decides.
    pub fn import_parts(&self) -> Option<ImportParts> {
        if self.node.raw().kind() != SyntaxKind::IMPORT_EXPRESSION {
            return None;
        }
        Some(ImportParts {
            node: self.node.clone(),
        })
    }

    /// The **raw spelling** of a [`AtomKind::MetaProperty`] — `new.target` / `import.meta`.
    ///
    /// The grammar writes it as one `META_PROPERTY` node whose tokens are the two names and
    /// the dot (`meta_property = ( new_kw !_idc _ dot _ target_kw !_idc / import_kw !_idc _ dot _
    /// meta_kw !_idc )`, `typescript.abnf:814`), and `aim::MetaProperty.raw` stores exactly
    /// those bytes — the same string production builds from `oxc`'s two names.
    pub fn meta_property_text(&self) -> Option<String> {
        if self.node.raw().kind() != SyntaxKind::META_PROPERTY {
            return None;
        }
        Some(self.text())
    }

    /// The payload of a [`AtomKind::FunctionExpression`] / [`AtomKind::GeneratorFunction`].
    ///
    /// `function_expression = [ async_kw !_idc ] _ function_kw !_idc _ [ identifier ] _
    /// _call_signature _ statement_block` (`typescript.abnf:1090`): the optional name, the
    /// parameter list and return annotation on the `_CALL_SIGNATURE`, the body block, and the
    /// two flags — the shape `aim::FunctionExpression` stores.
    pub fn function_parts(&self) -> Option<FunctionParts> {
        let node = self.node.raw();
        if !matches!(
            node.kind(),
            SyntaxKind::FUNCTION_EXPRESSION | SyntaxKind::GENERATOR_FUNCTION
        ) {
            return None;
        }
        Some(FunctionParts {
            node: self.node.clone(),
        })
    }

    /// The binding pattern this atom writes, when it is an `OBJECT` / `ARRAY` in a
    /// **target** position (`[a, b] = xs` / `({ a } = x)`).
    ///
    /// `_lhs_expression = primary_expression / non_null_expression` (`:701`) and a
    /// destructuring target is written in its expression form there, so the pattern is
    /// the same `OBJECT` / `ARRAY` node [`AtomKind::Object`] / [`AtomKind::Array`]
    /// classify. A default (`[a = 1]`) is an `ASSIGNMENT_EXPRESSION` element and a
    /// member target (`[a.b] = xs`) a member expression — both answered by
    /// [`BindingPattern`].
    pub fn binding_pattern(&self) -> Option<BindingPattern> {
        if !matches!(
            self.node.raw().kind(),
            SyntaxKind::OBJECT | SyntaxKind::ARRAY
        ) {
            return None;
        }
        BindingPattern::new(self.node.raw())
    }

    /// The `CLASS` node of a [`AtomKind::ClassExpression`] as an [`Item`], so the class
    /// declaration reader answers it too: a class expression and a class declaration share
    /// one grammar rule shape, and the only difference is the optional name.
    pub fn class_item(&self) -> Option<Item> {
        if self.node.raw().kind() != SyntaxKind::CLASS {
            return None;
        }
        Some(Item::new(self.node.raw().clone()))
    }

    /// The elements of an [`AtomKind::Array`], in source order and elisions
    /// included; empty for every other atom.
    ///
    /// Blocked 82 statements.
    pub fn array_elements(&self) -> Vec<ArrayElement> {
        let node = self.node.raw();
        if node.kind() != SyntaxKind::ARRAY {
            return Vec::new();
        }
        let mut elements: Vec<ArrayElement> = Vec::new();
        // A slot opens at `[` and at every comma, and closes at an operand: a
        // comma met while the slot is open is one elision, and `cursor` is where
        // that empty slot starts. That is how `[1, , 3]` gets a slot between the
        // two commas while `[1,]` (trailing comma) gets none.
        let mut cursor = structural_tokens(node)
            .find(|token| token.kind() == SyntaxKind::L_BRACK)
            .map(|token| u32::from(token.text_range().end()) as usize)
            .unwrap_or_else(|| u32::from(node.text_range().start()) as usize);
        let mut open = true;
        // `COMMA` is a **token**, so this walk cannot use `structural_children`
        // (nodes only) and reads the children-with-tokens instead — a detail the
        // elision count depends on entirely.
        for child in node.children_with_tokens() {
            let range = child.text_range();
            let start = u32::from(range.start()) as usize;
            let end = u32::from(range.end()) as usize;
            match child.kind() {
                SyntaxKind::EXPRESSION => {
                    if let Some(expression) = Expr::new(child.as_node().expect("a node")) {
                        elements.push(ArrayElement::Expression(expression));
                    }
                    open = false;
                    cursor = end;
                }
                SyntaxKind::SPREAD_ELEMENT => {
                    elements.push(ArrayElement::Spread(Spread {
                        node: Node::new(child.as_node().expect("a node").clone()),
                    }));
                    open = false;
                    cursor = end;
                }
                SyntaxKind::COMMA => {
                    if open {
                        elements.push(ArrayElement::Elision((cursor, start)));
                    }
                    open = true;
                    cursor = end;
                }
                _ => {}
            }
        }
        elements
    }

    /// This operand's content range: its first token to its last non-trivia
    /// token, the same trim every other facade entity uses.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`Atom::span`].
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// The comma sequence inside a parenthesized operand: `(1, 2)`.
///
/// `sequence_expression = expression _ *( _ comma _ expression )`
/// (`typescript.abnf:1145`), so the operands are the node's `EXPRESSION` children in
/// source order, and the node's own range excludes the parentheses — which is the two
/// fields `aim::SequenceExpression` stores (`expressions`, `span`). The parentheses
/// around it are the enclosing [`AtomKind::Parenthesized`] atom's range.
#[derive(Debug, Clone)]
pub struct ParenthesizedSequence {
    node: Node,
}

impl ParenthesizedSequence {
    /// The operands, in source order. `None` when one of them is not an
    /// `EXPRESSION` the facade can hand out, so a caller never builds a sequence
    /// shorter than the one written.
    pub fn expressions(&self) -> Option<Vec<Expr>> {
        let children = super::children_of_kind(self.node.raw(), &[SyntaxKind::EXPRESSION]);
        let mut expressions = Vec::with_capacity(children.len());
        for child in children {
            expressions.push(Expr::new(&child)?);
        }
        Some(expressions)
    }

    /// The sequence node's own content range — the first operand's first byte
    /// through the last operand's last byte, without the parentheses.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }
}

/// The payload of an [`AtomKind::ImportExpression`] — `import('m')`.
#[derive(Debug, Clone)]
pub struct ImportParts {
    node: Node,
}

impl ImportParts {
    /// The written arguments, spreads kept apart (the grammar's `arguments` node).
    pub fn arguments(&self) -> Vec<Argument> {
        child_of_kind(self.node.raw(), &[SyntaxKind::ARGUMENTS])
            .map(|arguments| arguments_vec(&arguments))
            .unwrap_or_default()
    }

    /// The `import(…)` node's content range.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }
}

/// The payload of a [`AtomKind::FunctionExpression`] / [`AtomKind::GeneratorFunction`].
#[derive(Debug, Clone)]
pub struct FunctionParts {
    node: Node,
}

impl FunctionParts {
    /// The written name — `function named() {}` — and `None` for the anonymous spelling
    /// (`function_expression`'s `[ identifier ]` is optional).
    pub fn name(&self) -> Option<String> {
        structural_tokens(self.node.raw())
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned())
    }

    /// The parameters, in source order; empty when the signature writes none.
    pub fn parameters(&self) -> Parameters {
        match child_of_kind(self.node.raw(), &[SyntaxKind::_CALL_SIGNATURE]) {
            Some(signature) => parameters_of(&signature),
            None => Parameters::empty(),
        }
    }

    /// The written return annotation, as a [`Ty`].
    pub fn return_type(&self) -> Option<Ty> {
        let signature = child_of_kind(self.node.raw(), &[SyntaxKind::_CALL_SIGNATURE])?;
        return_type_of(&signature)
    }

    /// The return annotation's byte range (`: T`), colon included.
    pub fn return_type_span(&self) -> Option<(usize, usize)> {
        let signature = child_of_kind(self.node.raw(), &[SyntaxKind::_CALL_SIGNATURE])?;
        type_annotation_span(&signature)
    }

    /// The body block, when the function writes one (the grammar requires it).
    pub fn body(&self) -> Option<BlockStatement> {
        child_of_kind(self.node.raw(), &[SyntaxKind::STATEMENT_BLOCK]).map(BlockStatement::new)
    }

    /// `async function () {}` / `async function* () {}`.
    pub fn is_async(&self) -> bool {
        structural_tokens(self.node.raw()).any(|token| token.kind() == SyntaxKind::ASYNC_KW)
    }

    /// `function* () {}` — a node kind of its own (`GENERATOR_FUNCTION`); an object method
    /// writes the `*` as a direct token of its `METHOD_DEFINITION`
    /// (`method_definition = … [ ( get_kw / set_kw / star ) ] …`), so both spellings answer.
    pub fn is_generator(&self) -> bool {
        self.node.raw().kind() == SyntaxKind::GENERATOR_FUNCTION
            || structural_tokens(self.node.raw()).any(|token| token.kind() == SyntaxKind::STAR)
    }

    /// The **`aim::FunctionExpression`** range of an object method: the `_CALL_SIGNATURE`'s
    /// first byte (the `(` / `<`) through the body's last byte.
    ///
    /// `oxc` starts a method's `Function` span **after the key**
    /// (`oxc_parser::parse_method` takes `start_span()` at the current token, which is the
    /// `(` / type-parameter list), while the `ObjectProperty` covers the key too — so an
    /// object method has two ranges, and this is the function's.
    pub fn method_span(&self) -> Option<(usize, usize)> {
        let signature = child_of_kind(self.node.raw(), &[SyntaxKind::_CALL_SIGNATURE])?;
        let body = child_of_kind(self.node.raw(), &[SyntaxKind::STATEMENT_BLOCK])?;
        Some((
            u32::from(signature.text_range().start()) as usize,
            u32::from(body.text_range().end()) as usize,
        ))
    }

    /// The function node's content range.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }
}

/// What a leaf operand **is** — one variant per expression form the grammar can
/// leave in leaf position.
///
/// The list is not a hand-kept taxonomy: it is `typescript.abnf`'s `_expr_head`
/// alternatives minus the four the restoration turns into [`ExprTree::Prefix`]
/// (`unary_expression`, `await_expression`, `yield_expression` with an operand,
/// `type_assertion`), plus the one prefix form that legitimately stops at a leaf
/// (`yield;`). `primary_expression`'s twenty alternatives are all here: the six
/// literal families collapse into [`AtomKind::Literal`] because [`LiteralClass`]
/// already splits them, and two enums answering the same question is how they
/// drift apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtomKind {
    /// `a`, `obj` — a `_IDENTIFIER` node.
    Identifier,
    /// `1`, `'a'`, `` `t` ``, `/re/`, `true`, `false`, `null` — [`Atom::literal`]
    /// carries the value and [`LiteralClass`] the family.
    Literal(LiteralValue),
    /// `this`
    This,
    /// `super`
    Super,
    /// `import.meta`, `new.target`
    MetaProperty,
    /// `import('m')` — a **dynamic import**, `IMPORT_EXPRESSION` (`import_expression`).
    ///
    /// ECMAScript's `ImportCall : import ( AssignmentExpression ,? )`. The grammar has a
    /// rule of its own for it since `SYNTAX-GAP`; before that `import` was read as an
    /// identifier and `(` became a `CALL_EXPRESSION` tail, so the operand was a
    /// `Call(Identifier "import")` — a different shape from `oxc`'s `ImportExpression`
    /// (measured: differ on the one corpus spelling and a one-sided boundary besides).
    ImportExpression,
    /// `[a, b]`
    Array,
    /// `{ a: 1 }`
    Object,
    /// `(a + b)` — [`Atom::parenthesized`] answers the inner expression.
    Parenthesized,
    /// `new C(1)` — the leaf holds the callee *and* the arguments.
    New,
    /// `() => 1`
    ArrowFunction,
    /// `function () {}`
    FunctionExpression,
    /// `function* () {}`
    GeneratorFunction,
    /// `class {}`
    ClassExpression,
    /// `$$x` — the ArkTS two-way-binding head (`dollar_binding_expression`).
    DollarBinding,
    /// `namespace X` in expression position (`_expr_head`'s `internal_module`).
    InternalModule,
    /// A `yield` with no operand — the one prefix rule that ends in a leaf
    /// (`yield_expression = yield_kw ( "*" expression / [ expression ] )`).
    Yield,
}

/// Classify one operand node. Only the leaf forms the grammar declares are
/// answered; anything else is `None` (see [`Atom::kind`]).
fn atom_kind(node: &SyntaxNode) -> Option<AtomKind> {
    use SyntaxKind::*;
    match node.kind() {
        _IDENTIFIER => Some(AtomKind::Identifier),
        // The three node-shaped literal families. The token-shaped ones
        // (`NUMBER` / `TRUE` / `FALSE` / `NULL`) are read through the
        // `PRIMARY_EXPRESSION` wrapper, which is the next arm.
        STRING | TEMPLATE_STRING | REGEX => literal_of(node).map(AtomKind::Literal),
        PRIMARY_EXPRESSION => {
            if let Some(value) = literal_of(node) {
                return Some(AtomKind::Literal(value));
            }
            match structural_tokens(node).next().map(|token| token.kind()) {
                Some(THIS) => Some(AtomKind::This),
                Some(SUPER) => Some(AtomKind::Super),
                _ => None,
            }
        }
        // The token forms, should a future grammar stop wrapping them in a
        // `PRIMARY_EXPRESSION` node.
        THIS => Some(AtomKind::This),
        SUPER => Some(AtomKind::Super),
        META_PROPERTY => Some(AtomKind::MetaProperty),
        IMPORT_EXPRESSION => Some(AtomKind::ImportExpression),
        ARRAY => Some(AtomKind::Array),
        OBJECT => Some(AtomKind::Object),
        PARENTHESIZED_EXPRESSION => Some(AtomKind::Parenthesized),
        NEW_EXPRESSION => Some(AtomKind::New),
        ARROW_FUNCTION => Some(AtomKind::ArrowFunction),
        FUNCTION_EXPRESSION => Some(AtomKind::FunctionExpression),
        GENERATOR_FUNCTION => Some(AtomKind::GeneratorFunction),
        CLASS => Some(AtomKind::ClassExpression),
        DOLLAR_BINDING_EXPRESSION => Some(AtomKind::DollarBinding),
        INTERNAL_MODULE => Some(AtomKind::InternalModule),
        // `restore_head` turns `yield` with an operand into a prefix; the bare
        // one has no operand to apply to, so it stays a leaf.
        YIELD_EXPRESSION => Some(AtomKind::Yield),
        _ => None,
    }
}

/// Wrap a classified leaf node as an [`Atom`].
///
/// [`ExprTree::atom`] is the normal door — it is where a consumer that already
/// has a tree asks "is this operand a leaf". This one exists for the corpus
/// gates, which have to ask **every** arrow / object / array / new in
/// `fixtures/`, and only a whole initializer ever becomes an `ExprTree`. The
/// classification is the same [`atom_kind`], so an `Atom` built here is the
/// answer `ExprTree::atom` would give for that node, not a second one.
pub(crate) fn atom_of_node(node: &SyntaxNode) -> Option<Atom> {
    atom_kind(node)?;
    Some(Atom {
        node: Node::new(node.clone()),
    })
}

// ------------------------------------------------------------ leaf payloads
//
// `AtomKind` answers **what** a leaf operand is; the types below answer **what
// it holds**. `ETS2AIM-P3B` §4.1 measured that gap as the entire ceiling of the
// `ets2aim` slice: `ArrowFunction` alone blocked 2998 statements, `Object` 1558,
// `Array` 82 and `New` 81, because a consumer could name the category and read
// not one parameter, entry, element or callee out of it.
//
// Every payload hands out a facade type again ([`Expr`], [`Parameter`], [`Ty`],
// [`BlockStatement`]), so it can be classified a second time without a second
// unwrapping rule — the same property [`Atom`] itself has over a raw operand.

/// The payload of an [`AtomKind::ArrowFunction`] — `x => x + 1`,
/// `(a: T, b) => { … }`, `async () => …`.
///
/// Three questions an [`Atom`] could not answer before: which parameters the
/// arrow takes, whether it is `async`, and what its body is.
/// [`ArrowParts::body`] keeps the two body spellings apart
/// ([`ArrowBody::Expression`] versus [`ArrowBody::Block`]) because they are two
/// different AIM nodes; folding both to text would lose the difference.
#[derive(Debug, Clone)]
pub struct ArrowParts {
    node: Node,
}

impl ArrowParts {
    /// The parameters, in source order. Empty is a real answer (`() => 1`).
    ///
    /// `arrow_function = [ async_kw ] _ ( identifier_alias / identifier /
    /// _call_signature ) _ fat_arrow _ ( expression / statement_block )`, so the
    /// parameters arrive in two shapes: a `_CALL_SIGNATURE` holding
    /// `FORMAL_PARAMETERS` (`() =>`, `(a: T, b) =>`), or — for the bare `x =>`
    /// spelling — no parameter node at all, just one identifier before the arrow.
    /// Both are folded into this one list, so a caller never has to know which
    /// spelling it got. Measured over `fixtures/`: 26534 arrows write a parameter
    /// list and 426 write the bare form.
    pub fn params(&self) -> Vec<ArrowParam> {
        let node = self.node.raw();
        if let Some(signature) = child_of_kind(node, &[SyntaxKind::_CALL_SIGNATURE]) {
            return parameters_of(&signature).map(ArrowParam::listed).collect();
        }
        bare_arrow_parameter(node).into_iter().collect()
    }

    /// Whether the arrow is written `async`.
    ///
    /// `async_kw` is a token of the arrow rule itself (there is no
    /// `ASYNC_ARROW_FUNCTION` kind), so this is the one place that reads it.
    pub fn is_async(&self) -> bool {
        structural_tokens(self.node.raw()).any(|token| token.kind() == SyntaxKind::ASYNC_KW)
    }

    /// The written return type — `(a): number => a` — as a [`Ty`].
    ///
    /// It lives on the `_CALL_SIGNATURE`, which only the parenthesized spellings
    /// have (`_call_signature = [ type_parameters ] _ formal_parameters _
    /// [ ( type_predicate_annotation / asserts_annotation / type_annotation ) ]`),
    /// so the bare `x =>` form answers `None`.
    pub fn return_type(&self) -> Option<Ty> {
        let signature = child_of_kind(self.node.raw(), &[SyntaxKind::_CALL_SIGNATURE])?;
        return_type_of(&signature)
    }

    /// The **return** annotation's byte range (`: number` in `(a): number => a`), colon
    /// included — the counterpart of [`ArrowParts::return_type`], and the same answer
    /// [`Member::return_type_span`] gives for a method: the annotation lives on the
    /// `_CALL_SIGNATURE` (`_call_signature = [ type_parameters ] _ formal_parameters _
    /// [ ( type_predicate_annotation / asserts_annotation / type_annotation ) ]`), so only
    /// the parenthesized spellings have one and the bare `x =>` form answers `None`.
    pub fn return_type_span(&self) -> Option<(usize, usize)> {
        let signature = child_of_kind(self.node.raw(), &[SyntaxKind::_CALL_SIGNATURE])?;
        type_annotation_span(&signature)
    }

    /// The body: an expression (`x => x + 1`) or a block (`x => { … }`).
    ///
    /// `None` only for a tree that is not an arrow at all — the rule requires one
    /// of the two, so a parsed arrow always answers.
    pub fn body(&self) -> Option<ArrowBody> {
        let node = self.node.raw();
        if let Some(block) = child_of_kind(node, &[SyntaxKind::STATEMENT_BLOCK]) {
            return Some(ArrowBody::Block(BlockStatement::new(block)));
        }
        child_of_kind(node, &[SyntaxKind::EXPRESSION])
            .and_then(|expression| Expr::new(&expression))
            .map(ArrowBody::Expression)
    }

    /// The arrow's content range.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`ArrowParts::span`].
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// What an arrow's body is — the two alternatives of the rule.
#[derive(Debug, Clone)]
pub enum ArrowBody {
    /// `x => x + 1`: the body is one expression.
    Expression(Expr),
    /// `x => { … }`: the body is a block, whose statements are
    /// [`BlockStatement::items`].
    Block(BlockStatement),
}

impl ArrowBody {
    /// Whether this is the expression spelling.
    pub fn is_expression(&self) -> bool {
        matches!(self, ArrowBody::Expression(_))
    }

    /// The body expression, for [`ArrowBody::Expression`].
    pub fn expression(&self) -> Option<&Expr> {
        match self {
            ArrowBody::Expression(expression) => Some(expression),
            ArrowBody::Block(_) => None,
        }
    }

    /// The body block, for [`ArrowBody::Block`].
    pub fn block(&self) -> Option<&BlockStatement> {
        match self {
            ArrowBody::Block(block) => Some(block),
            ArrowBody::Expression(_) => None,
        }
    }
}

/// One arrow parameter: `x`, `a: T`, `b?`, `...rest`.
///
/// The type exists because the two spellings of the parameter list are not the
/// same tree — a parenthesized list holds real [`Parameter`] nodes, while `x =>`
/// writes a bare identifier with no parameter node at all — and a caller that
/// had to branch on that would be reading the tree instead of asking it. So
/// ([`ArrowParam::name`]) answers for both spellings, and
/// [`ArrowParam::parameter`] hands out the node-backed parameter when there is
/// one, for the questions only it can answer (`is_optional`, `is_rest`,
/// `default_value`, typed annotations).
#[derive(Debug, Clone)]
pub struct ArrowParam {
    parameter: Option<Parameter>,
    bare_name: Option<String>,
    span: (usize, usize),
}

impl ArrowParam {
    /// A parameter from a written parameter list.
    fn listed(parameter: Parameter) -> ArrowParam {
        let span = parameter.span();
        ArrowParam {
            parameter: Some(parameter),
            bare_name: None,
            span,
        }
    }

    /// The bare `x =>` spelling: one identifier and no parameter node.
    fn bare(name: String, span: (usize, usize)) -> ArrowParam {
        ArrowParam {
            parameter: None,
            bare_name: Some(name),
            span,
        }
    }

    /// The parameter's name. `None` for a destructuring parameter
    /// (`({a}: T) => …`), whose names belong to the pattern —
    /// [`ArrowParam::binding`] answers those.
    pub fn name(&self) -> Option<String> {
        match &self.parameter {
            Some(parameter) => parameter.name(),
            None => self.bare_name.clone(),
        }
    }

    /// The parameter's binding, for both spellings: the bare `x =>` one is a plain
    /// identifier, and a parameter-list one delegates to [`Parameter::binding`].
    pub fn binding(&self) -> Option<BindingPattern> {
        match &self.parameter {
            Some(parameter) => parameter.binding(),
            None => self
                .bare_name
                .clone()
                .map(|name| BindingPattern::identifier(name, self.span)),
        }
    }

    /// The parameter node, when the arrow wrote a parameter list. `None` for the
    /// bare `x =>` spelling, which writes none.
    pub fn parameter(&self) -> Option<&Parameter> {
        self.parameter.as_ref()
    }

    /// `x: T` → the `T`, for a parameter that writes one.
    pub fn type_annotation(&self) -> Option<Ty> {
        self.parameter.as_ref()?.type_annotation()
    }

    /// `x?` — only the parameter-list spelling can write it.
    pub fn is_optional(&self) -> bool {
        self.parameter
            .as_ref()
            .map(|parameter| parameter.is_optional())
            .unwrap_or(false)
    }

    /// `...xs` — only the parameter-list spelling can write it.
    pub fn is_rest(&self) -> bool {
        self.parameter
            .as_ref()
            .map(|parameter| parameter.is_rest())
            .unwrap_or(false)
    }

    /// The parameter's own content range.
    pub fn span(&self) -> (usize, usize) {
        self.span
    }

    /// The bytes of [`ArrowParam::span`].
    pub fn text(&self) -> String {
        match &self.parameter {
            Some(parameter) => parameter.text(),
            None => self.bare_name.clone().unwrap_or_default(),
        }
    }
}

/// The parameter of the bare `x => …` spelling, or `None` when the arrow wrote a
/// parameter list (in which case there is a `_CALL_SIGNATURE` node instead).
///
/// Two spellings reach here: `identifier` is the plain `IDENTIFIER` token, and
/// `identifier_alias` is the node the grammar produces for a parameter literally
/// named `type` (`identifier_alias = type_kw !_idc`) — measured, `const f = type
/// => 1;` dumps `ARROW_FUNCTION > IDENTIFIER_ALIAS > TYPE_KW`.
fn bare_arrow_parameter(node: &SyntaxNode) -> Option<ArrowParam> {
    for child in node.children_with_tokens() {
        match child {
            rowan::NodeOrToken::Node(inner) if inner.kind().is_trivia() => {}
            rowan::NodeOrToken::Node(inner) if inner.kind() == SyntaxKind::IDENTIFIER_ALIAS => {
                let name = super::token_text(&inner, SyntaxKind::TYPE_KW)?;
                return Some(ArrowParam::bare(name, super::content_span(&inner)));
            }
            // Any other node is the parameter list this function is not for.
            rowan::NodeOrToken::Node(_) => return None,
            rowan::NodeOrToken::Token(token) => match token.kind() {
                SyntaxKind::ASYNC_KW => {}
                SyntaxKind::FAT_ARROW => return None,
                _ => {
                    let range = token.text_range();
                    let span = (
                        u32::from(range.start()) as usize,
                        u32::from(range.end()) as usize,
                    );
                    return Some(ArrowParam::bare(token.text().to_owned(), span));
                }
            },
        }
    }
    None
}

/// The payload of an [`AtomKind::Object`]: one entry per property.
#[derive(Debug, Clone)]
pub struct ObjectEntry {
    node: Node,
}

impl ObjectEntry {
    /// Which of the object rule's four entry shapes this is.
    pub fn kind(&self) -> ObjectEntryKind {
        match self.node.raw().kind() {
            SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER => ObjectEntryKind::Shorthand,
            SyntaxKind::METHOD_DEFINITION => ObjectEntryKind::Method,
            SyntaxKind::SPREAD_ELEMENT => ObjectEntryKind::Spread,
            _ => ObjectEntryKind::Pair,
        }
    }

    /// The key, for the three shapes that write one: a `key: value` pair, a
    /// shorthand (`{ a }`) and a method (`{ m() {} }`). A spread (`{ ...o }`)
    /// writes no key and answers `None` — the same rule
    /// [`Expr::object_keys`] follows.
    pub fn key(&self) -> Option<ObjectKey> {
        object_key_of(self.node.raw())
    }

    /// `{ [k]: 1 }` — the key is computed rather than written as a name.
    pub fn computed(&self) -> bool {
        self.key().map(|key| key.computed()).unwrap_or(false)
    }

    /// The key's **source spelling**, exactly as `aim::ObjectProperty.key` stores
    /// it: a string key keeps its quotes (`{ "id": 1 }` → `"id"`), a computed key
    /// is the key expression's text without the brackets (`{ [k]: 1 }` → `k`), and
    /// an identifier / number / private name is its own token text.
    ///
    /// [`ObjectKey::String`] answers the **cooked** value (`id`), which cannot be
    /// turned back into the quoted spelling, and [`Expr::object_keys`] follows that
    /// cooked value. This is the other half: the bytes production slices off the
    /// key's own range. `None` for a spread (`{ ...o }`), which writes no key.
    pub fn key_text(&self) -> Option<String> {
        object_key_spelling_of(self.node.raw()).map(|(text, _)| text)
    }

    /// The key's own byte range — the same range [`ObjectEntry::key_text`] reads.
    ///
    /// A string key's range covers its quotes, so `&source[range]` equals
    /// [`ObjectEntry::key_text`] by construction; a computed key's range is the
    /// expression inside the brackets, which is the text AIM stores.
    pub fn key_span(&self) -> Option<(usize, usize)> {
        object_key_spelling_of(self.node.raw()).map(|(_, span)| span)
    }

    /// The value expression.
    ///
    /// Four shapes, four answers: a pair answers the `value` of `key: value`; a
    /// spread answers the argument of `...o` (AIM stores it as the property's
    /// value too); a shorthand answers `None` because `{ a }` writes no value
    /// expression at all — [`ObjectEntry::key`] carries the name it stands for;
    /// and a method answers `None` because its body is a function body, which
    /// `ETS2AIM-P3B` §4.1 G17 measured as still out of this layer.
    pub fn value(&self) -> Option<Expr> {
        match self.node.raw().kind() {
            SyntaxKind::PAIR | SyntaxKind::SPREAD_ELEMENT => {
                child_of_kind(self.node.raw(), &[SyntaxKind::EXPRESSION])
                    .and_then(|expression| Expr::new(&expression))
            }
            _ => None,
        }
    }

    /// `{ get a() {} }` / `{ set a(v) {} }`: which accessor this method is.
    /// `None` for a plain method and for every non-method entry.
    ///
    /// `get` / `set` are tokens of the method rule, not kinds of their own, so
    /// this is the one place that reads them. Measured over `fixtures/`: the
    /// corpus writes 188 object methods, none of them an accessor.
    pub fn accessor(&self) -> Option<AccessorKind> {
        if self.kind() != ObjectEntryKind::Method {
            return None;
        }
        for token in structural_tokens(self.node.raw()) {
            match token.kind() {
                SyntaxKind::GET_KW => return Some(AccessorKind::Get),
                SyntaxKind::SET_KW => return Some(AccessorKind::Set),
                _ => {}
            }
        }
        None
    }

    /// `{ a }` — the entry names a variable instead of writing `a: a`.
    pub fn is_shorthand(&self) -> bool {
        self.kind() == ObjectEntryKind::Shorthand
    }

    /// The function payload of a [`ObjectEntryKind::Method`] entry — `{ m() { … } }` /
    /// `{ get a() { … } }` — as the same [`FunctionParts`] a `FUNCTION_EXPRESSION` atom
    /// answers: parameters, return annotation, body block, `async` / generator flags.
    ///
    /// `FunctionParts::name()` answers the method's key token as a name only when the key is a
    /// bare identifier, so callers building an anonymous `aim::FunctionExpression` must not ask
    /// it — an object method's function node has no name (`oxc`'s `Function.id` is `None`).
    pub fn function_parts(&self) -> Option<FunctionParts> {
        if self.kind() != ObjectEntryKind::Method {
            return None;
        }
        Some(FunctionParts {
            node: self.node.clone(),
        })
    }

    /// `{ m() {} }` — a method, whose body this layer does not carry.
    pub fn is_method(&self) -> bool {
        self.kind() == ObjectEntryKind::Method
    }

    /// `{ ...o }` — the entry has no key.
    pub fn is_spread(&self) -> bool {
        self.kind() == ObjectEntryKind::Spread
    }

    /// The entry's content range.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`ObjectEntry::span`].
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// Which of the object rule's entry alternatives an [`ObjectEntry`] is:
/// `object = l_curly _ [ [ ( pair / spread_element / method_definition /
/// shorthand_property_identifier ) ] … ]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectEntryKind {
    /// `a: 1`
    Pair,
    /// `a`
    Shorthand,
    /// `m() {}`, `get a() {}`, `set a(v) {}`
    Method,
    /// `...o`
    Spread,
}

/// `get` / `set` — the two accessor spellings the method rule allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessorKind {
    Get,
    Set,
}

/// An object entry's key, split the way the grammar splits `_property_name`:
/// `property_identifier / private_property_identifier / string / number /
/// computed_property_name`.
///
/// The split is the whole point — `{ a: 1 }`, `{ 'a': 1 }` and `{ [k]: 1 }` all
/// answer the name `a` through [`Expr::object_keys`], which cannot tell them
/// apart. [`ObjectKey::computed`] answers the one bit AIM's
/// `ObjectProperty.computed` stores, and the variant answers the rest.
#[derive(Debug, Clone)]
pub enum ObjectKey {
    /// `a` — a `property_identifier`.
    Identifier(String),
    /// `'a'` — a `string`, carried as its cooked value (the rule
    /// [`Expr::object_keys`] already uses).
    String(String),
    /// `1` — a `number`.
    Number(String),
    /// `#a` — a `private_property_identifier`.
    Private(String),
    /// `[k]` — the key expression, so its own atoms stay classifiable.
    Computed(Expr),
}

impl ObjectKey {
    /// `{ [k]: 1 }` — the key is an expression, not a name.
    pub fn computed(&self) -> bool {
        matches!(self, ObjectKey::Computed(_))
    }

    /// The key's text: the name for a bare or quoted key, the source text of the
    /// key expression for a computed one — the same answer
    /// [`Expr::object_keys`] gives, so the two cannot drift.
    pub fn text(&self) -> String {
        match self {
            ObjectKey::Identifier(name)
            | ObjectKey::String(name)
            | ObjectKey::Number(name)
            | ObjectKey::Private(name) => name.clone(),
            ObjectKey::Computed(expression) => expression.text(),
        }
    }
}

/// The `_property_name` of an object entry, as an [`ObjectKey`].
///
/// `private_property_identifier` and `number` are **tokens** (they are declared
/// as `guard_token` and as a token rule), so `_PROPERTY_NAME` does not unwrap
/// past them and the token is read off the wrapper directly. The three
/// node-shaped families unwrap normally.
fn object_key_of(entry: &SyntaxNode) -> Option<ObjectKey> {
    let holder = child_of_kind(entry, &[SyntaxKind::_PROPERTY_NAME]);
    if let Some(holder) = holder {
        let property = unwrap_node(&holder);
        return match property.kind() {
            SyntaxKind::COMPUTED_PROPERTY_NAME => {
                child_of_kind(&property, &[SyntaxKind::EXPRESSION])
                    .and_then(|expression| Expr::new(&expression))
                    .map(ObjectKey::Computed)
            }
            SyntaxKind::STRING => match string_literal(&property) {
                Some(LiteralValue::String(value)) => Some(ObjectKey::String(value)),
                _ => None,
            },
            SyntaxKind::PROPERTY_IDENTIFIER => {
                first_identifier_text(&property).map(ObjectKey::Identifier)
            }
            _ => super::token_text(&holder, SyntaxKind::PRIVATE_PROPERTY_IDENTIFIER)
                .map(ObjectKey::Private)
                .or_else(|| super::token_text(&holder, SyntaxKind::NUMBER).map(ObjectKey::Number)),
        };
    }
    // `{ a }` writes no `_PROPERTY_NAME`: the shorthand rule is its own
    // alternative and names the variable directly.
    if entry.kind() == SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER {
        return first_identifier_text(entry).map(ObjectKey::Identifier);
    }
    None
}

/// The key of an object entry as **AIM spells it** — its source text and its own
/// range, read off the same `_PROPERTY_NAME` node [`object_key_of`] classifies.
///
/// The two functions differ in the payload only: [`object_key_of`] answers the
/// **value** (a string key's escapes decoded, quotes dropped) because
/// [`Expr::object_keys`] needs it, while `aim::ObjectProperty.key` stores the
/// **spelling** production slices off the key's range. Measured on
/// `{ "id": 1, 'a': 2, b: 3 }`: this answers `"id"` / `'a'` / `b`, quotes kept.
fn object_key_spelling_of(entry: &SyntaxNode) -> Option<(String, (usize, usize))> {
    if entry.kind() == SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER {
        return Some((first_identifier_text(entry)?, super::content_span(entry)));
    }
    let holder = child_of_kind(entry, &[SyntaxKind::_PROPERTY_NAME])?;
    // `_property_name` unwraps to the string / property-identifier node, or stays
    // put when the name is a token (`NUMBER` / `PRIVATE_PROPERTY_IDENTIFIER`).
    let property = unwrap_node(&holder);
    if property.kind() == SyntaxKind::COMPUTED_PROPERTY_NAME {
        // `{ [k]: 1 }`: AIM stores the key **expression**, brackets excluded.
        let expression = child_of_kind(&property, &[SyntaxKind::EXPRESSION])?;
        return Some((
            super::content_text(&expression),
            super::content_span(&expression),
        ));
    }
    Some((
        super::content_text(&property),
        super::content_span(&property),
    ))
}

/// The payload of an [`AtomKind::New`]: `new C<T>(a, ...b)`.
///
/// The arguments were already reachable ([`Expr::call_arguments`] reads the
/// `ARGUMENTS` a `NEW_EXPRESSION` head carries); the **callee** and the type
/// arguments were not, which is what blocked 81 statements.
#[derive(Debug, Clone)]
pub struct NewParts {
    node: Node,
}

impl NewParts {
    /// The constructor being called: `Map` in `new Map<string, string>([])`.
    ///
    /// `new_expression = new_kw !_idc _ primary_expression _ [ type_arguments ] _
    /// [ arguments ]`, so the callee is a `primary_expression` node — exactly
    /// what [`Atom`] classifies, which is why it is handed out as one rather than
    /// as an [`Expr`] (a `primary_expression` is not an `EXPRESSION`, and
    /// [`Expr::new`] would answer `None`).
    pub fn callee(&self) -> Option<Atom> {
        let callee = child_of_kind(self.node.raw(), &[SyntaxKind::PRIMARY_EXPRESSION])?;
        Some(Atom {
            node: Node::new(unwrap_node(&callee)),
        })
    }

    /// The **complete callee chain** — `a.b.C` for `new a.b.C()`, `a[0].C` for
    /// `new a[0].C()` — as the [`ExprTree`] the expression layer would have built for the same
    /// chain written outside a `new`.
    ///
    /// G24 changed `new_expression` to `new_kw _ primary_expression *(
    /// ( member_expression / subscript_expression ) ) _ [ type_arguments ] _ [ arguments ]`:
    /// the callee is the primary followed by the rule's own suffix loop, and those two node
    /// kinds are exactly the suffix shapes the `expression` tail loop writes
    /// (`member_expression = ( dot / optional_chain ) _ ( identifier /
    /// private_property_identifier )`, `subscript_expression = [ optional_chain ] _ l_brack _
    /// _expressions _ r_brack`). Folding them onto the primary gives the member chain
    /// `MemberExpression` is in TypeScript, which is the callee `oxc` reports.
    ///
    /// `None` for an **optional** step: TypeScript rejects `new a?.b()`, and both bases refuse
    /// it (the suffix builder refuses the same `?.`), so it stays a symmetric skip.
    pub fn callee_chain(&self) -> Option<ExprTree> {
        let node = self.node.raw();
        let head = child_of_kind(node, &[SyntaxKind::PRIMARY_EXPRESSION])?;
        let mut chain = ExprTree::Atom(Node::new(unwrap_node(&head)));
        for child in structural_children(node) {
            let op = match child.kind() {
                SyntaxKind::MEMBER_EXPRESSION => SuffixOp::Member,
                SyntaxKind::SUBSCRIPT_EXPRESSION => SuffixOp::Subscript,
                _ => continue,
            };
            let step = SuffixExpression {
                node: Node::new(child),
                op,
                base: Box::new(chain),
            };
            if step.is_optional_chain() {
                return None;
            }
            chain = ExprTree::Suffix(step);
        }
        Some(chain)
    }

    /// The written type arguments, in source order: `Map<string, string>` answers
    /// two [`Ty`]s. AIM keeps these verbatim because `oxc_codegen` drops them.
    ///
    /// Same implementation as [`ExprTail::type_arguments`] /
    /// [`SuffixExpression::type_arguments`] — [`type_arguments_in`] — so a `new`
    /// and a call cannot read the same `TYPE_ARGUMENTS` node differently.
    pub fn type_arguments(&self) -> Vec<Ty> {
        type_arguments_in(self.node.raw())
    }

    /// The arguments, in source order, **spread included** — `new C(1, ...xs)`
    /// answers two [`Argument`]s, while [`Expr::call_arguments`] would answer one
    /// because a `SPREAD_ELEMENT` is not an expression.
    ///
    /// Same implementation as a call's [`ExprTail::arguments`] —
    /// [`argument_list_in`] — because both spell the list with one `ARGUMENTS`
    /// node.
    pub fn arguments(&self) -> Vec<Argument> {
        argument_list_in(self.node.raw())
    }

    /// Whether the `new` wrote an argument list at all.
    ///
    /// The distinction is real and invisible in the tokens up to the callee:
    /// `new Foo` and `new Foo()` differ only by the empty `ARGUMENTS` node, and
    /// answering "0 arguments" for both would hide it.
    pub fn has_arguments(&self) -> bool {
        child_of_kind(self.node.raw(), &[SyntaxKind::ARGUMENTS]).is_some()
    }

    /// The construction's content range.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`NewParts::span`].
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// One argument of a `new`: an expression, or a spread.
#[derive(Debug, Clone)]
pub enum Argument {
    Expression(Expr),
    Spread(Spread),
}

/// `...argument` — a `SPREAD_ELEMENT` node.
///
/// The grammar keeps a spread out of `expression` (it is an alternative of
/// `arguments` and of `array`), so it cannot be an [`Expr`]; AIM defines it once
/// for the same reason, and so does this.
#[derive(Debug, Clone)]
pub struct Spread {
    node: Node,
}

impl Spread {
    /// The expression being spread: `...xs` answers `xs`.
    pub fn argument(&self) -> Option<Expr> {
        child_of_kind(self.node.raw(), &[SyntaxKind::EXPRESSION])
            .and_then(|expression| Expr::new(&expression))
    }

    /// The spread's content range — dots included.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`Spread::span`].
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// One element of an [`AtomKind::Array`]: the three alternatives of
/// `array = l_brack _ [ [ ( expression / spread_element ) ] _ *( _ ( comma _
/// [ ( expression / spread_element ) ] ) ) ] _ r_brack`, plus the empty slot the
/// rule allows between two commas.
#[derive(Debug, Clone)]
pub enum ArrayElement {
    /// `1` in `[1, ...xs]`
    Expression(Expr),
    /// `...xs` in `[1, ...xs]`
    Spread(Spread),
    /// `[a, , b]` — the empty slot, as its byte range.
    ///
    /// The grammar spells an elision as nothing at all (`comma _ [ ( … ) ]`), so
    /// there is no node to point at; the range is the gap between the separator
    /// that opens the slot and the one that closes it. For `[a, , b]` that is the
    /// whitespace between the two commas; for `[, a]` it is zero width, because
    /// the slot starts and ends at the same byte. AIM stores the same thing
    /// (`ArrayElement::Elision(AimSpan)` — "the gap between two commas").
    Elision((usize, usize)),
}

/// `1 + 2 * 3` — the binary form the grammar could not express.
#[derive(Debug, Clone)]
pub struct BinaryExpression {
    node: Node,
    op: BinaryOp,
    left: Box<ExprTree>,
    right: Box<ExprTree>,
}

impl BinaryExpression {
    /// `Add`, `Mul`, `LogicalAnd`, … — the table's variant, not a string.
    pub(crate) fn operator(&self) -> BinaryOp {
        self.op
    }

    pub fn left(&self) -> &ExprTree {
        &self.left
    }

    pub fn right(&self) -> &ExprTree {
        &self.right
    }

    /// The `BINARY_EXPRESSION` tail node this operator came from: its span
    /// covers `op operand`, the operand being [`BinaryExpression::right`].
    pub fn node(&self) -> &Node {
        &self.node
    }

    /// `precedences[0]` position; lower binds tighter.
    pub fn rank(&self) -> u8 {
        self.op.rank()
    }
}

/// `a = b`, `x += 1` — the assignment form.
#[derive(Debug, Clone)]
pub struct AssignmentExpression {
    node: Node,
    op: AssignOp,
    left: Box<ExprTree>,
    right: Box<ExprTree>,
}

impl AssignmentExpression {
    pub(crate) fn operator(&self) -> AssignOp {
        self.op
    }

    pub fn left(&self) -> &ExprTree {
        &self.left
    }

    pub fn right(&self) -> &ExprTree {
        &self.right
    }

    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// `c ? a : b`.
#[derive(Debug, Clone)]
pub struct TernaryExpression {
    node: Node,
    condition: Box<ExprTree>,
    consequence: Box<ExprTree>,
    alternative: Box<ExprTree>,
}

impl TernaryExpression {
    pub fn condition(&self) -> &ExprTree {
        &self.condition
    }

    pub fn consequence(&self) -> &ExprTree {
        &self.consequence
    }

    pub fn alternative(&self) -> &ExprTree {
        &self.alternative
    }

    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// `as T` / `satisfies T`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CastOp {
    As,
    Satisfies,
}

impl CastOp {
    pub fn text(self) -> &'static str {
        match self {
            CastOp::As => "as",
            CastOp::Satisfies => "satisfies",
        }
    }
}

/// `x as T` — the operand is the folded left-hand side.
#[derive(Debug, Clone)]
pub struct CastExpression {
    node: Node,
    op: CastOp,
    operand: Box<ExprTree>,
}

impl CastExpression {
    pub fn operator(&self) -> CastOp {
        self.op
    }

    pub fn operand(&self) -> &ExprTree {
        &self.operand
    }

    /// The **type** the cast names — `Foo` in `x as Foo` / `x satisfies Foo`.
    ///
    /// `as_expression` / `satisfies_expression` hold the annotation as a `TYPE`
    /// child, and [`CastExpression::operator`] only said which of the two it is.
    /// `ETS2AIM-P3B` §4.1 G16 measured 4 statements blocked on this.
    pub fn cast_type(&self) -> Option<Ty> {
        let ty = child_of_kind(self.node.raw(), &[SyntaxKind::TYPE])?;
        Ty::new(&ty)
    }

    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// The prefix operator of a [`PrefixExpression`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrefixOp {
    Not,
    BitNot,
    Neg,
    Pos,
    TypeOf,
    Void,
    Delete,
    Await,
    Yield,
    /// `yield* expr`
    YieldStar,
    /// `<T>expr`
    TypeAssertion,
}

impl PrefixOp {
    fn of_kind(kind: SyntaxKind) -> Option<PrefixOp> {
        use SyntaxKind::*;
        match kind {
            BANG => Some(PrefixOp::Not),
            TILDE => Some(PrefixOp::BitNot),
            MINUS => Some(PrefixOp::Neg),
            PLUS => Some(PrefixOp::Pos),
            TYPEOF_KW => Some(PrefixOp::TypeOf),
            VOID_KW => Some(PrefixOp::Void),
            DELETE_KW => Some(PrefixOp::Delete),
            AWAIT_KW => Some(PrefixOp::Await),
            YIELD_KW => Some(PrefixOp::Yield),
            _ => None,
        }
    }

    /// The operator's own spelling: `!`, `~`, `typeof`, `yield*`.
    ///
    /// Public because a caller that has the operator as an enum value still needs
    /// the source text for it — reconstructing a node, or comparing against a
    /// spelling — and matching the enum at that call site means keeping a second
    /// copy of this table (`ETS2AIM-TYPED` §5.2 #6: `PrefixOp::symbol` was private,
    /// so the two operators a lowering step could not spell were the ones the
    /// facade already knew).
    pub fn symbol(self) -> &'static str {
        match self {
            PrefixOp::Not => "!",
            PrefixOp::BitNot => "~",
            PrefixOp::Neg => "-",
            PrefixOp::Pos => "+",
            PrefixOp::TypeOf => "typeof",
            PrefixOp::Void => "void",
            PrefixOp::Delete => "delete",
            PrefixOp::Await => "await",
            PrefixOp::Yield => "yield",
            PrefixOp::YieldStar => "yield*",
            PrefixOp::TypeAssertion => "<type>",
        }
    }
}

/// `-a`, `!a`, `typeof a`, `await f()`, `<T>a`.
#[derive(Debug, Clone)]
pub struct PrefixExpression {
    node: Node,
    op: PrefixOp,
    operand: Box<ExprTree>,
}

impl PrefixExpression {
    pub fn operator(&self) -> PrefixOp {
        self.op
    }

    pub fn operand(&self) -> &ExprTree {
        &self.operand
    }

    pub fn node(&self) -> &Node {
        &self.node
    }

    /// `<T>expr` — the **type** the assertion names, as its own range, for a
    /// [`PrefixOp::TypeAssertion`] node.
    ///
    /// `type_assertion = type_arguments _ expression` (`typescript.abnf:929`): the type is
    /// the single `TYPE` inside the `TYPE_ARGUMENTS` node, and its range is exactly what
    /// production stores in `aim::TsTypeAssertion.type_annotation` (`type_from_span`:
    /// `raw` = `source[range]`, `span` = range). `None` for every other operator.
    pub fn type_assertion_span(&self) -> Option<(usize, usize)> {
        if !matches!(self.op, PrefixOp::TypeAssertion) {
            return None;
        }
        let arguments = child_of_kind(self.node.raw(), &[SyntaxKind::TYPE_ARGUMENTS])?;
        let ty = child_of_kind(&arguments, &[SyntaxKind::TYPE])?;
        Some(super::content_span(&ty))
    }
}

/// Which of the grammar's two `call_expression` shapes a [`SuffixOp::Call`] step
/// is — the question `f()` and `` tag`x` `` used to answer identically ("no
/// arguments").
///
/// `call_expression = [ type_arguments _ ] _ arguments / template_string`
/// (`grammar/typescript.abnf:658`), so the two shapes are **different child
/// nodes**:
///
/// | written | node sequence | `CallForm` |
/// |---|---|---|
/// | `f()` | `CALL_EXPRESSION > ARGUMENTS` | [`CallForm::Arguments`] |
/// | ``tag`x${y}` `` | `CALL_EXPRESSION > TEMPLATE_STRING > TEMPLATE_SUBSTITUTION > …` | [`CallForm::TaggedTemplate`] |
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallForm {
    /// `f(…)` / `f<T>(…)`: the step carries an `ARGUMENTS` node — empty for `f()`.
    Arguments,
    /// ``tag`…` ``: the step carries a `TEMPLATE_STRING` node and no `ARGUMENTS`.
    TaggedTemplate,
}

/// The quasi of a tagged template: `` tag`x${y}` `` → the `TEMPLATE_STRING` node,
/// with its static fragments and its holes.
///
/// A tagged template is a [`SuffixOp::Call`] step (that is how the grammar spells
/// it) but it writes **no argument list**; the payload is the template itself and
/// the substitutions, which is why it gets its own handle instead of an
/// [`Argument`] list.
#[derive(Debug, Clone)]
pub struct TaggedTemplate {
    node: Node,
}

impl TaggedTemplate {
    /// The template's content range — the bytes from the opening backtick to the
    /// closing one.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`span`](TaggedTemplate::span), backticks included.
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The **static fragments**, in source order, one per hole plus one — so
    /// `quasis().len() == substitution_count() + 1` always holds, and the `n`th
    /// fragment is the text before the `n`th hole:
    ///
    /// ```text
    /// `plain`   → ["plain"]
    /// `x${y}`   → ["x", ""]      ← the empty tail is a fragment
    /// `${y}`    → ["", ""]
    /// `a${y}b`  → ["a", "b"]
    /// ```
    ///
    /// The text is the **raw** bytes (`\n` stays two characters), the same
    /// spelling [`LiteralValue::Template`] gives — but that one lists only the
    /// non-empty chunks (and pads an empty template to `[""]`), which cannot be
    /// aligned with the holes. This is the aligned list.
    pub fn quasis(&self) -> Vec<String> {
        template_quasis_in(self.node.raw())
    }

    /// How many holes (`${…}`) the template writes.
    ///
    /// Counted from the `TEMPLATE_SUBSTITUTION` nodes, so it is the written count
    /// even when a hole is not an [`Expr`] — see
    /// [`substitutions`](TaggedTemplate::substitutions).
    pub fn substitution_count(&self) -> usize {
        template_substitution_count_in(self.node.raw())
    }

    /// The hole expressions, in source order: `` `x${y}` `` answers `[y]`.
    ///
    /// A hole the grammar reads as a comma sequence (`${1, 2}` is a
    /// `SEQUENCE_EXPRESSION`, not an `EXPRESSION`) has no [`Expr`], so it is not
    /// in this list — [`substitution_count`](TaggedTemplate::substitution_count)
    /// still counts it. That is the same split
    /// [`ExpressionStatement::expression`](super::shape::ExpressionStatement::expression)
    /// makes for a statement-level sequence.
    pub fn substitutions(&self) -> Vec<Expr> {
        template_substitutions_in(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// A **plain** template literal — `` `a${x}b` `` — with its static fragments
/// aligned to its holes.
///
/// [`LiteralValue::Template`] answers the fragments only: the non-empty chunks
/// (`a` / `b` for `` `a${x}b` ``), with no hole paired to them. That cannot build
/// an `aim::TemplateLiteral`, whose contract is `quasis.len() == expressions.len() + 1`.
/// This handle answers the aligned list plus one [`Expr`] per hole — the
/// same three answers [`TaggedTemplate`] gives for the same `TEMPLATE_STRING`
/// node when it is tagged, through the same three functions
/// ([`template_quasis_in`] / [`template_substitution_count_in`] /
/// [`template_substitutions_in`]), so the two spellings cannot count holes
/// differently.
#[derive(Debug, Clone)]
pub struct TemplateLiteral {
    node: Node,
}

impl TemplateLiteral {
    /// The template's content range — the bytes from the opening backtick to the
    /// closing one.
    pub fn span(&self) -> (usize, usize) {
        super::content_span(self.node.raw())
    }

    /// The bytes of [`span`](TemplateLiteral::span), backticks included.
    pub fn text(&self) -> String {
        super::content_text(self.node.raw())
    }

    /// The **static fragments**, in source order, one per hole plus one; the
    /// **raw** bytes (`\n` stays two characters), which is the spelling
    /// `aim::frontend` stores for a template (`oxc`'s `TemplateElement.value.raw`).
    pub fn quasis(&self) -> Vec<String> {
        template_quasis_in(self.node.raw())
    }

    /// How many holes (`${…}`) the template writes.
    pub fn substitution_count(&self) -> usize {
        template_substitution_count_in(self.node.raw())
    }

    /// The hole expressions, in source order: `` `x${y}` `` answers `[y]`.
    pub fn substitutions(&self) -> Vec<Expr> {
        template_substitutions_in(self.node.raw())
    }

    /// The node behind the handle, for diagnostics.
    pub fn node(&self) -> &Node {
        &self.node
    }
}

/// The suffix operator of a [`SuffixExpression`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SuffixOp {
    /// `f(a, b)`, `f<T>(x)`, `f?.()` and `` tag`x${y}` `` — the grammar's whole
    /// `call_expression` rule (`typescript.abnf:658`), which is **two** shapes:
    /// `[ type_arguments _ ] _ arguments` and `template_string`. Ask
    /// [`ExprTail::call_form`] / [`SuffixExpression::call_form`] which one, then
    /// [`ExprTail::arguments`] (spreads kept apart),
    /// [`type_arguments`](ExprTail::type_arguments) and
    /// [`tagged_template`](ExprTail::tagged_template) for the payload.
    Call,
    Member,
    Subscript,
    /// `x!` — non-null assertion.
    NonNull,
    /// `F<T>(…)` — an explicit type-argument instantiation.
    Instantiation,
    /// `x++`
    Increment,
    /// `x--`
    Decrement,
    /// A tail this table does not know. The node is attached whole rather than
    /// dropped, so a grammar change shows up as an extra suffix in the
    /// conservation gate instead of a silently missing operand.
    Other,
}

impl SuffixOp {
    /// The suffix operator's spelling: `()`, `.`, `[]`, `!`, `++`.
    ///
    /// The same defect as [`PrefixOp::symbol`], same fix: the enum is public, so
    /// its spelling table has to be too.
    pub fn symbol(self) -> &'static str {
        match self {
            SuffixOp::Call => "()",
            SuffixOp::Member => ".",
            SuffixOp::Subscript => "[]",
            SuffixOp::NonNull => "!",
            SuffixOp::Instantiation => "<…>",
            SuffixOp::Increment => "++",
            SuffixOp::Decrement => "--",
            SuffixOp::Other => "?",
        }
    }
}

/// `a.b`, `f(x)`, `t[0]`, `x!`, `i++`.
#[derive(Debug, Clone)]
pub struct SuffixExpression {
    node: Node,
    op: SuffixOp,
    base: Box<ExprTree>,
}

impl SuffixExpression {
    pub fn operator(&self) -> SuffixOp {
        self.op
    }

    pub fn base(&self) -> &ExprTree {
        &self.base
    }

    /// The suffix node alone: `MEMBER_EXPRESSION` spans just `.b`, not `a.b`.
    pub fn node(&self) -> &Node {
        &self.node
    }

    /// The arguments of a [`SuffixOp::Call`] (`[]` for every other operator).
    ///
    /// **Expression-only view**: a spread argument is a `SPREAD_ELEMENT`, not an
    /// [`Expr`], so it is skipped — [`SuffixExpression::arguments`] is the
    /// complete list and the one a lowering should use.
    /// [`ExprTail::call_arguments`] is the same implementation on the flat chain.
    pub fn call_arguments(&self) -> Vec<Expr> {
        if self.op != SuffixOp::Call {
            return Vec::new();
        }
        call_arguments_in(self.node.raw())
    }

    /// The written argument list of a [`SuffixOp::Call`], **spreads included**
    /// and each entry still classifiable ([`Argument`]); empty for every other
    /// operator and for a tagged template (which writes no argument list — ask
    /// [`call_form`](SuffixExpression::call_form)).
    pub fn arguments(&self) -> Vec<Argument> {
        if self.op != SuffixOp::Call {
            return Vec::new();
        }
        argument_list_in(self.node.raw())
    }

    /// Which of the two `call_expression` shapes this step is; `None` for every
    /// operator that is not a call.
    pub fn call_form(&self) -> Option<CallForm> {
        match self.op {
            SuffixOp::Call => call_form_in(self.node.raw()),
            _ => None,
        }
    }

    /// The written type arguments of a [`SuffixOp::Call`] (`f<T>(x)`) or of a
    /// [`SuffixOp::Instantiation`] (`f<T>` as its own tail); empty otherwise.
    pub fn type_arguments(&self) -> Vec<Ty> {
        match self.op {
            SuffixOp::Call | SuffixOp::Instantiation => type_arguments_in(self.node.raw()),
            _ => Vec::new(),
        }
    }

    /// Whether the step **writes** a `<…>` instantiation at all. An empty
    /// [`type_arguments`](SuffixExpression::type_arguments) alone cannot tell
    /// `f<T>(x)` from `f(x)` if the list ever comes back empty, so a lowering
    /// asks this before deciding to emit a `type_arguments` field.
    pub fn has_type_arguments(&self) -> bool {
        match self.op {
            SuffixOp::Call | SuffixOp::Instantiation => {
                child_of_kind(self.node.raw(), &[SyntaxKind::TYPE_ARGUMENTS]).is_some()
            }
            _ => false,
        }
    }

    /// The quasi of a tagged template (`` tag`x${y}` ``); `None` for a call with
    /// an argument list and for every other operator.
    pub fn tagged_template(&self) -> Option<TaggedTemplate> {
        if self.op != SuffixOp::Call {
            return None;
        }
        tagged_template_in(self.node.raw())
    }

    /// `true` when **this step** is written with the optional-chain operator
    /// (`a?.b` / `t?.[k]`).
    ///
    /// A call step cannot carry the token itself: the grammar's
    /// `call_expression` has no optional branch, so `f?.()` does not parse
    /// (`typescript.abnf:658`; the `?.(` lands in an S6 recovery region). The
    /// optional *call* question is [`is_in_optional_chain`], which can see the
    /// base the flat chain cannot.
    ///
    /// [`is_in_optional_chain`]: SuffixExpression::is_in_optional_chain
    pub fn is_optional_chain(&self) -> bool {
        optional_chain_in(self.node.raw())
    }

    /// `true` when this step, **or any step it is built on**, is written with
    /// `?.`: `a?.b()` answers `true` on the call step because the call short
    /// circuits with the chain, while `(a?.b)()` answers `false` — the
    /// parentheses end the chain, so the callee itself is `undefined` when `a`
    /// is null.
    pub fn is_in_optional_chain(&self) -> bool {
        self.is_optional_chain() || base_is_optional(&self.base)
    }

    /// The optional marker of a call: `true` for `a?.b()`, `a?.[k]()`, `a?.b.c()`
    /// and for the `f?.()` form once the grammar can spell it; `false` for
    /// `a.b()` and every non-call operator.
    pub fn is_optional_call(&self) -> bool {
        self.op == SuffixOp::Call && self.is_in_optional_chain()
    }

    /// The property name of a [`SuffixOp::Member`] step.
    pub fn member_name(&self) -> Option<String> {
        match self.op {
            SuffixOp::Member => member_name_in(self.node.raw()),
            _ => None,
        }
    }

    /// The **bare** private name of a private member step — `hidden` for `a.#hidden`.
    ///
    /// `aim::PrivateFieldExpression.private_name` stores the identifier below the `#`, and
    /// the token that carries it is `PRIVATE_PROPERTY_IDENTIFIER` ([`SuffixExpression::member_name`]
    /// reads it as the spelling `#hidden`). The `#` is that token's own marker, so dropping it
    /// here is the token's lexical shape, not a guess about the source. `None` for another
    /// kind and for a non-private member.
    pub fn private_name(&self) -> Option<String> {
        if !self.is_private_name() {
            return None;
        }
        self.member_name()?.strip_prefix('#').map(str::to_owned)
    }

    /// Is this member step's name a **private name** (`#p` in `a.#p`)?
    ///
    /// The same answer [`ExprTail::is_private_name`] gives for the same node, so the
    /// chain reader and the tail reader cannot disagree.
    pub fn is_private_name(&self) -> bool {
        match self.op {
            SuffixOp::Member => member_name_is_private_in(self.node.raw()),
            _ => false,
        }
    }

    /// The index expression of a [`SuffixOp::Subscript`] step.
    pub fn subscript_index(&self) -> Option<Expr> {
        match self.op {
            SuffixOp::Subscript => subscript_index_in(self.node.raw()),
            _ => None,
        }
    }
}

// ------------------------------------------------------------- the chain, folded

/// One element of the flat chain, in source order.
enum Element {
    Operand(ExprTree),
    Suffix {
        node: SyntaxNode,
        op: SuffixOp,
    },
    Cast {
        node: SyntaxNode,
        op: CastOp,
    },
    Binary {
        node: SyntaxNode,
        op: BinaryOp,
    },
    Assign {
        node: SyntaxNode,
        op: AssignOp,
    },
    Ternary {
        node: SyntaxNode,
        consequence: ExprTree,
        alternative: ExprTree,
    },
}

/// Operators wait here while their right operand is being read.
enum Pending {
    Binary {
        node: SyntaxNode,
        op: BinaryOp,
    },
    Assign {
        node: SyntaxNode,
        op: AssignOp,
    },
    Ternary {
        node: SyntaxNode,
        consequence: ExprTree,
        alternative: ExprTree,
    },
}

impl Pending {
    /// Does this pending operator bind at least as tightly as `rank`? Ties
    /// follow the *pending* operator's associativity, which is how `a ** b ** c`
    /// stays right-associative while `a ?? b ? c` folds the `??` first.
    fn folds_tighter_than(&self, rank: u8) -> bool {
        let (own_rank, own_assoc) = match self {
            Pending::Binary { op, .. } => (op.rank(), op.assoc()),
            // The grammar nests a ternary's consequence/alternative, so the two
            // operands never share a chain; its rank still decides `a ?? b ? c`.
            Pending::Ternary { .. } => (prec::TERNARY_RANK, prec::TERNARY_ASSOC),
            Pending::Assign { .. } => (prec::ASSIGN_RANK, Assoc::Right),
        };
        own_rank < rank || (own_rank == rank && own_assoc == Assoc::Left)
    }
}

fn chain_elements(expression: &SyntaxNode) -> Vec<Element> {
    let mut elements = Vec::new();
    for child in structural_children(expression) {
        match child.kind() {
            SyntaxKind::_EXPR_HEAD => {
                let (operand, hoisted) = restore_head(&child);
                elements.push(Element::Operand(operand));
                elements.extend(hoisted);
            }
            SyntaxKind::_EXPR_TAIL => push_tail(&unwrap_tail(&child), &mut elements),
            // A postfix `++` / `--` is the one tail the grammar puts outside
            // `_EXPR_TAIL`: it must not cross a line terminator, so `expression`
            // spells it `( _sp update_expression )` (S6). Same element either way.
            SyntaxKind::UPDATE_EXPRESSION => push_tail(&child, &mut elements),
            // Anything else would be a grammar change; ignored rather than
            // guessed at.
            _ => {}
        }
    }
    elements
}

/// Restore a `_EXPR_HEAD`: an atom, or a prefix operator with the operand the
/// grammar let it swallow — plus the chain that was swallowed with it, which
/// belongs to the enclosing expression (see the module docs).
fn restore_head(head: &SyntaxNode) -> (ExprTree, Vec<Element>) {
    let node = unwrap_node(head);
    match node.kind() {
        SyntaxKind::UNARY_EXPRESSION => {
            let op = structural_tokens(&node)
                .next()
                .and_then(|token| PrefixOp::of_kind(token.kind()));
            match op {
                Some(op) => prefix(&node, op, child_of_kind(&node, &[SyntaxKind::EXPRESSION])),
                None => (ExprTree::Atom(Node::new(node)), Vec::new()),
            }
        }
        SyntaxKind::AWAIT_EXPRESSION => prefix(
            &node,
            PrefixOp::Await,
            child_of_kind(&node, &[SyntaxKind::EXPRESSION]),
        ),
        SyntaxKind::YIELD_EXPRESSION => {
            // `yield_expression = yield_kw ( "*" expression / [ expression ] )`:
            // a bare `yield;` has no operand, so it stays an atom.
            let star = structural_tokens(&node).any(|token| token.kind() == SyntaxKind::STAR);
            let op = if star {
                PrefixOp::YieldStar
            } else {
                PrefixOp::Yield
            };
            prefix(&node, op, child_of_kind(&node, &[SyntaxKind::EXPRESSION]))
        }
        SyntaxKind::TYPE_ASSERTION => prefix(
            &node,
            PrefixOp::TypeAssertion,
            child_of_kind(&node, &[SyntaxKind::EXPRESSION]),
        ),
        _ => (ExprTree::Atom(Node::new(node)), Vec::new()),
    }
}

/// Apply a prefix operator, splitting the operand chain it swallowed.
fn prefix(
    node: &SyntaxNode,
    op: PrefixOp,
    argument: Option<SyntaxNode>,
) -> (ExprTree, Vec<Element>) {
    let argument = match argument {
        Some(argument) => argument,
        None => return (ExprTree::Atom(Node::new(node.clone())), Vec::new()),
    };
    let elements = chain_elements(&argument);
    let mut elements = elements.into_iter();
    let mut operand = match elements.next() {
        Some(Element::Operand(operand)) => operand,
        _ => return (ExprTree::Atom(Node::new(node.clone())), Vec::new()),
    };
    let mut hoisted = Vec::new();
    let mut ranked_seen = false;
    for element in elements {
        match element {
            // A suffix binds tighter than the prefix, so it stays on the operand:
            // `-f()` is `-(f())`, `-a.b` is `-(a.b)`.
            Element::Suffix { node, op } if !ranked_seen => {
                operand = ExprTree::Suffix(SuffixExpression {
                    node: Node::new(node),
                    op,
                    base: Box::new(operand),
                });
            }
            // `as` applies to the folded left-hand side, which is still the
            // operand here.
            Element::Cast { node, op } if !ranked_seen => {
                operand = ExprTree::Cast(CastExpression {
                    node: Node::new(node),
                    op,
                    operand: Box::new(operand),
                });
            }
            // Everything from the first ranked operator on was swallowed, not
            // owned: it becomes the prefix's enclosing chain.
            element => {
                ranked_seen = true;
                hoisted.push(element);
            }
        }
    }
    let prefixed = ExprTree::Prefix(PrefixExpression {
        node: Node::new(node.clone()),
        op,
        operand: Box::new(operand),
    });
    (prefixed, hoisted)
}

/// Read one `_EXPR_TAIL` (already stripped of the pipeline node) into elements.
fn push_tail(node: &SyntaxNode, elements: &mut Vec<Element>) {
    use SyntaxKind::*;
    match node.kind() {
        CALL_EXPRESSION => elements.push(Element::Suffix {
            node: node.clone(),
            op: SuffixOp::Call,
        }),
        MEMBER_EXPRESSION => elements.push(Element::Suffix {
            node: node.clone(),
            op: SuffixOp::Member,
        }),
        SUBSCRIPT_EXPRESSION => elements.push(Element::Suffix {
            node: node.clone(),
            op: SuffixOp::Subscript,
        }),
        NON_NULL_EXPRESSION => elements.push(Element::Suffix {
            node: node.clone(),
            op: SuffixOp::NonNull,
        }),
        INSTANTIATION_EXPRESSION => elements.push(Element::Suffix {
            node: node.clone(),
            op: SuffixOp::Instantiation,
        }),
        UPDATE_EXPRESSION => {
            let op = match structural_tokens(node).next().map(|token| token.kind()) {
                Some(PLUS_PLUS) => SuffixOp::Increment,
                Some(MINUS_MINUS) => SuffixOp::Decrement,
                _ => SuffixOp::Other,
            };
            elements.push(Element::Suffix {
                node: node.clone(),
                op,
            });
        }
        BINARY_EXPRESSION => {
            let op = operator_kind(node).and_then(BinaryOp::from_kind);
            match op {
                Some(op) => {
                    elements.push(Element::Binary {
                        node: node.clone(),
                        op,
                    });
                    // `a + -b * c`: the right operand is a `_EXPR_HEAD`, and a
                    // prefix operator there hoists its swallowed chain here.
                    if let Some(head) = child_of_kind(node, &[_EXPR_HEAD]) {
                        let (operand, hoisted) = restore_head(&head);
                        elements.push(Element::Operand(operand));
                        elements.extend(hoisted);
                    }
                }
                None => elements.push(Element::Suffix {
                    node: node.clone(),
                    op: SuffixOp::Other,
                }),
            }
        }
        ASSIGNMENT_EXPRESSION => {
            let op = operator_kind(node).and_then(AssignOp::from_kind);
            match (op, child_of_kind(node, &[EXPRESSION])) {
                (Some(op), Some(right)) => {
                    elements.push(Element::Assign {
                        node: node.clone(),
                        op,
                    });
                    elements.push(Element::Operand(ExprTree::of(&right)));
                }
                _ => elements.push(Element::Suffix {
                    node: node.clone(),
                    op: SuffixOp::Other,
                }),
            }
        }
        TERNARY_EXPRESSION => {
            let mut expressions =
                structural_children(node).filter(|child| child.kind() == EXPRESSION);
            match (expressions.next(), expressions.next()) {
                (Some(consequence), Some(alternative)) => {
                    let consequence = ExprTree::of(&consequence);
                    let alternative = ExprTree::of(&alternative);
                    elements.push(Element::Ternary {
                        node: node.clone(),
                        consequence,
                        alternative,
                    });
                }
                _ => elements.push(Element::Suffix {
                    node: node.clone(),
                    op: SuffixOp::Other,
                }),
            }
        }
        AS_EXPRESSION => elements.push(Element::Cast {
            node: node.clone(),
            op: CastOp::As,
        }),
        SATISFIES_EXPRESSION => elements.push(Element::Cast {
            node: node.clone(),
            op: CastOp::Satisfies,
        }),
        _ => elements.push(Element::Suffix {
            node: node.clone(),
            op: SuffixOp::Other,
        }),
    }
}

/// The operator token of a `BINARY_EXPRESSION` / `ASSIGNMENT_EXPRESSION`: the
/// token inside `_EXPR_BINOP` / `_EXPR_ASSIGNOP`.
fn operator_kind(node: &SyntaxNode) -> Option<SyntaxKind> {
    for child in structural_children(node) {
        if matches!(
            child.kind(),
            SyntaxKind::_EXPR_BINOP | SyntaxKind::_EXPR_ASSIGNOP
        ) {
            return structural_tokens(&child).next().map(|token| token.kind());
        }
    }
    None
}

/// Shunting-yard over the chain.
fn fold(elements: Vec<Element>, fallback: &SyntaxNode) -> ExprTree {
    let mut operands: Vec<ExprTree> = Vec::new();
    let mut pending: Vec<Pending> = Vec::new();

    for element in elements {
        match element {
            Element::Operand(tree) => operands.push(tree),
            // A suffix attaches to the operand just read, never to the folded
            // left-hand side: in `a * b.c` the `.c` belongs to `b`.
            Element::Suffix { node, op } => {
                if let Some(base) = operands.pop() {
                    operands.push(ExprTree::Suffix(SuffixExpression {
                        node: Node::new(node),
                        op,
                        base: Box::new(base),
                    }));
                }
            }
            Element::Cast { node, op } => {
                reduce_all(&mut operands, &mut pending);
                if let Some(operand) = operands.pop() {
                    operands.push(ExprTree::Cast(CastExpression {
                        node: Node::new(node),
                        op,
                        operand: Box::new(operand),
                    }));
                }
            }
            Element::Binary { node, op } => {
                reduce_while(&mut operands, &mut pending, op.rank());
                pending.push(Pending::Binary { node, op });
            }
            Element::Assign { node, op } => {
                reduce_while(&mut operands, &mut pending, prec::ASSIGN_RANK);
                pending.push(Pending::Assign { node, op });
            }
            Element::Ternary {
                node,
                consequence,
                alternative,
            } => {
                reduce_while(&mut operands, &mut pending, prec::TERNARY_RANK);
                pending.push(Pending::Ternary {
                    node,
                    consequence,
                    alternative,
                });
            }
        }
    }
    reduce_all(&mut operands, &mut pending);
    operands
        .pop()
        .unwrap_or_else(|| ExprTree::Atom(Node::new(unwrap_node(fallback))))
}

/// Pop every pending operator that binds at least as tightly as `rank`.
fn reduce_while(operands: &mut Vec<ExprTree>, pending: &mut Vec<Pending>, rank: u8) {
    while let Some(top) = pending.last() {
        if !top.folds_tighter_than(rank) {
            break;
        }
        match pending.pop() {
            Some(operator) => reduce_one(operands, operator),
            None => break,
        }
    }
}

fn reduce_all(operands: &mut Vec<ExprTree>, pending: &mut Vec<Pending>) {
    while let Some(operator) = pending.pop() {
        reduce_one(operands, operator);
    }
}

fn reduce_one(operands: &mut Vec<ExprTree>, operator: Pending) {
    match operator {
        Pending::Binary { node, op } => {
            if let (Some(right), Some(left)) = (operands.pop(), operands.pop()) {
                operands.push(ExprTree::Binary(BinaryExpression {
                    node: Node::new(node),
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                }));
            }
        }
        Pending::Assign { node, op } => {
            if let (Some(right), Some(left)) = (operands.pop(), operands.pop()) {
                operands.push(ExprTree::Assign(AssignmentExpression {
                    node: Node::new(node),
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                }));
            }
        }
        Pending::Ternary {
            node,
            consequence,
            alternative,
        } => {
            if let Some(condition) = operands.pop() {
                operands.push(ExprTree::Ternary(TernaryExpression {
                    node: Node::new(node),
                    condition: Box::new(condition),
                    consequence: Box::new(consequence),
                    alternative: Box::new(alternative),
                }));
            }
        }
    }
}

/// The identifier behind an atom, looking through the wrappers a caller should
/// not have to know about. Kept here rather than in the parent module because
/// it is an expression-shaped question.
///
/// **Two token spellings, one name.** `_identifier = ( undefined !_idc /
/// identifier )` (`typescript.abnf:777`) makes `undefined` an identifier-shaped
/// operand whose token kind is `UNDEFINED`, not `IDENTIFIER`: the grammar gives
/// it a token rule of its own (`undefined = $( "undefined" )`, `:811`) so the
/// reserved word cannot be declared, and on the operand side it is still a name —
/// `oxc` reads it as `IdentifierReference { name: "undefined" }`.
/// [`super::Atom::kind`] already answers `AtomKind::Identifier` for that operand
/// (its node is `_IDENTIFIER`, so the classification never has to look at the
/// token), which is why this function is the whole of `SYNTAX-G34` §2 G31: the
/// name was the one answer that went missing (`ETS2AIM-SHAPES` §4.3 measured 1504
/// statements whose first argument is `undefined`).
fn identifier_of(node: &SyntaxNode) -> Option<String> {
    match node.kind() {
        SyntaxKind::_IDENTIFIER => identifier_token_text(node),
        SyntaxKind::PRIMARY_EXPRESSION => child_of_kind(node, &[SyntaxKind::_IDENTIFIER])
            .and_then(|inner| identifier_token_text(&inner)),
        _ => None,
    }
}

/// The name token of an `_IDENTIFIER` node: `IDENTIFIER`, or `UNDEFINED` for the
/// reserved-word spelling (`typescript.abnf:777` / `:811`).
fn identifier_token_text(node: &SyntaxNode) -> Option<String> {
    structural_tokens(node)
        .find(|token| matches!(token.kind(), SyntaxKind::IDENTIFIER | SyntaxKind::UNDEFINED))
        .map(|token| token.text().to_owned())
}

// ------------------------------------------------------------------- display

impl std::fmt::Display for ExprTree {
    /// The *restored* shape, for reports and diagnostics: `+(a, *(b, c))`.
    /// Atoms are their source text (trimmed); nothing here is fed back into the
    /// parser, and no production decision reads this string.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExprTree::Atom(node) => f.write_str(node.text().trim()),
            ExprTree::Prefix(expression) => {
                write!(f, "{}({})", expression.op.symbol(), expression.operand)
            }
            ExprTree::Suffix(expression) => {
                write!(f, "{}{}", expression.base, expression.node.text())
            }
            ExprTree::Binary(expression) => write!(
                f,
                "{}({}, {})",
                expression.op.text(),
                expression.left,
                expression.right
            ),
            ExprTree::Assign(expression) => write!(
                f,
                "{}({}, {})",
                expression.op.text(),
                expression.left,
                expression.right
            ),
            ExprTree::Cast(expression) => write!(
                f,
                "{}({}, {})",
                expression.op.text(),
                expression.operand,
                expression.node.text()
            ),
            ExprTree::Ternary(expression) => write!(
                f,
                "?({}, {}, {})",
                expression.condition, expression.consequence, expression.alternative
            ),
        }
    }
}

impl std::fmt::Display for BinaryExpression {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}({}, {})", self.op.text(), self.left, self.right)
    }
}

// ----------------------------------------------------------- literal values (M4)

/// A literal's value, read off the tree.
///
/// The checker's text rules read literal *text* and re-parsed it (`$r('a.b.c')`
///的 first argument split on `.`, an object key compared as a string). This type
/// is the tree's answer: the value, not the spelling — except where the spelling
/// **is** part of the value (`0xff` vs `255` keeps its radix, which is what fact
/// ④ of the S7 oracle compares).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiteralValue {
    /// `'a.b.c'`, `"x"` — the text between the quotes, escape sequences decoded.
    String(String),
    /// `1`, `0xff`, `0b1010`, `1_000` — the spelling and the radix it implies.
    Number { text: String, radix: u32 },
    /// `true` / `false`
    Boolean(bool),
    /// `null` (`undefined` is a name, not a literal — it parses as an identifier)
    Null,
    /// `/pattern/flags`
    Regex { pattern: String, flags: String },
    /// `` `a${x}b` `` — the static fragments, in order; the holes are dropped.
    Template(Vec<String>),
}

/// Which literal family a [`LiteralValue`] belongs to.
///
/// [`LiteralValue`]'s variant already answers this, so the enum is not a second
/// truth — it is the same answer as a *value*, for callers that have to pick a
/// node type per family: `ETS2AIM-TYPED` §5.2 #4's "这个字面量是哪种" was answered
/// by matching six variants at each such call site, and three call sites matching
/// the same enum is how they drift apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiteralClass {
    /// `'a'`, `"a"` — [`LiteralValue::String`]
    String,
    /// `1`, `0xff`, `1_000` — [`LiteralValue::Number`]
    Number,
    /// `true` / `false` — [`LiteralValue::Boolean`]
    Boolean,
    /// `null` — [`LiteralValue::Null`]
    Null,
    /// `/re/flags` — [`LiteralValue::Regex`]
    Regex,
    /// `` `a${x}b` `` — [`LiteralValue::Template`]
    Template,
}

impl LiteralValue {
    /// The family this value belongs to.
    pub fn class(&self) -> LiteralClass {
        match self {
            LiteralValue::String(_) => LiteralClass::String,
            LiteralValue::Number { .. } => LiteralClass::Number,
            LiteralValue::Boolean(_) => LiteralClass::Boolean,
            LiteralValue::Null => LiteralClass::Null,
            LiteralValue::Regex { .. } => LiteralClass::Regex,
            LiteralValue::Template(_) => LiteralClass::Template,
        }
    }

    /// The value as text, for the shapes that are text: a string literal, or a
    /// template with no substitution.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            LiteralValue::String(text) => Some(text),
            LiteralValue::Template(parts) if parts.len() == 1 => Some(parts[0].as_str()),
            _ => None,
        }
    }

    /// The **cooked** value: the decoded bytes of a string literal, or of a
    /// template with no substitution. This is what
    /// `aim::Expression::StringLiteral { value }` stores, and the name the
    /// lowering side asks for it by ([`LiteralValue::as_str`] is the mechanical
    /// spelling of the same answer, so there is one implementation).
    ///
    /// `None` for every other family: a number's value is not a string, and its
    /// spelling is already in [`LiteralValue::Number`].
    pub fn cooked(&self) -> Option<&str> {
        self.as_str()
    }

    /// `10`, `16`, `8` or `2` for a numeric literal; `None` for anything else.
    pub fn radix(&self) -> Option<u32> {
        match self {
            LiteralValue::Number { radix, .. } => Some(*radix),
            _ => None,
        }
    }
}

impl Expr {
    /// The value of this expression when it **is** a literal; `None` for
    /// everything else (a name, a call, a binary operation, a `-1` — which is a
    /// prefix expression, not a literal).
    pub fn literal(&self) -> Option<LiteralValue> {
        let head = self.head()?;
        literal_of(head.raw())
    }

    /// The family of the literal this expression is, or `None` when it is not a
    /// literal. [`Expr::literal`] answers the same question with the value; this
    /// answers it with the category, which is what a lowering step needs when it
    /// only has to choose a node type.
    pub fn literal_class(&self) -> Option<LiteralClass> {
        self.literal().map(|value| value.class())
    }

    /// The arguments of the call this expression **performs**, in source order;
    /// empty when it performs none.
    ///
    /// Two shapes: a call tail (`$r('a.b.c')` is `_EXPR_TAIL > CALL_EXPRESSION >
    /// ARGUMENTS`) and a `new` whose head carries the arguments
    /// (`new C({ a: 1 })` is `_EXPR_HEAD > NEW_EXPRESSION > ARGUMENTS`). The last
    /// call tail wins, because that is the outermost call the expression ends in.
    pub fn call_arguments(&self) -> Vec<Expr> {
        let Some(arguments) = self.call_arguments_node() else {
            return Vec::new();
        };
        arguments_of(&arguments)
    }

    /// The `ARGUMENTS` node of the call this expression performs, for callers that
    /// want to key a lookup by its span (the L2 `values` index does).
    pub fn call_arguments_node(&self) -> Option<SyntaxNode> {
        let mut found: Option<SyntaxNode> = None;
        for tail in self.tails() {
            if tail.kind() == ExprTailKind::Call {
                found = child_of_kind(tail.node().raw(), &[SyntaxKind::ARGUMENTS]);
            }
        }
        if found.is_some() {
            return found;
        }
        let head = self.head()?;
        child_of_kind(head.raw(), &[SyntaxKind::ARGUMENTS])
    }

    /// Which `call_expression` shape the call this expression performs is —
    /// `Some(Arguments)` for `f()` / `f<T>(x)` / `new C(1)`, `Some(TaggedTemplate)`
    /// for ``tag`x` ``, `None` when the expression performs no call at all.
    ///
    /// [`call_arguments`](Expr::call_arguments) alone cannot answer this: an empty
    /// list is what both `f()` and ``tag`x` `` give, and the two lower to
    /// different AIM nodes.
    pub fn call_form(&self) -> Option<CallForm> {
        let mut form: Option<CallForm> = None;
        for tail in self.tails() {
            if tail.kind() == ExprTailKind::Call {
                form = tail.call_form();
            }
        }
        if form.is_some() {
            return form;
        }
        let head = self.head()?;
        child_of_kind(head.raw(), &[SyntaxKind::ARGUMENTS]).map(|_| CallForm::Arguments)
    }

    /// The **keys** of an object literal (`{ a: 1, b }` → `["a", "b"]`), in
    /// source order; empty when the expression is not an object literal.
    ///
    /// A spread (`{ ...o }`) contributes no key, and a computed key (`{ [k]: 1 }`)
    /// contributes the *source text* of its expression — the tree cannot know the
    /// key's value, and answering `None` would hide that a key is there.
    pub fn object_keys(&self) -> Vec<String> {
        let Some(object) = self.object_node() else {
            return Vec::new();
        };
        object_keys_of(&object)
    }

    /// The `key: value` entries of an object literal, in source order; a shorthand
    /// (`{ a }`) and a spread (`{ ...o }`) yield no entry, because neither writes a
    /// value expression.
    pub fn object_properties(&self) -> Vec<(String, Expr)> {
        let Some(object) = self.object_node() else {
            return Vec::new();
        };
        let mut properties: Vec<(String, Expr)> = Vec::new();
        for child in structural_children(&object) {
            if child.kind() != SyntaxKind::PAIR {
                continue;
            }
            let Some(property) = child_of_kind(&child, &[SyntaxKind::_PROPERTY_NAME]) else {
                continue;
            };
            let Some(name) = property_name_text(&property) else {
                continue;
            };
            if let Some(value) = child_of_kind(&child, &[SyntaxKind::EXPRESSION])
                .and_then(|expression| Expr::new(&expression))
            {
                properties.push((name, value));
            }
        }
        properties
    }

    fn object_node(&self) -> Option<SyntaxNode> {
        let head = self.head()?;
        if head.raw().kind() != SyntaxKind::OBJECT {
            return None;
        }
        Some(head.raw().clone())
    }
}

/// The keys of an `OBJECT` node, in source order: a `key: value` pair, a shorthand
/// (`{ a }`) and an assignment pattern all write a key; a spread (`{ ...o }`) does
/// not.
pub(crate) fn object_keys_of(object: &SyntaxNode) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for child in structural_children(object) {
        match child.kind() {
            SyntaxKind::PAIR => {
                if let Some(property) = child_of_kind(&child, &[SyntaxKind::_PROPERTY_NAME]) {
                    if let Some(name) = property_name_text(&property) {
                        keys.push(name);
                    }
                }
            }
            SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER | SyntaxKind::OBJECT_ASSIGNMENT_PATTERN => {
                if let Some(name) = first_identifier_text(&child) {
                    keys.push(name);
                }
            }
            _ => {}
        }
    }
    keys
}

/// The arguments of one `ARGUMENTS` node, in source order. A spread argument
/// (`...xs`) is a `SPREAD_ELEMENT`, which is not an expression and is skipped.
///
/// **Expression-only view** — it is exactly [`argument_list_of`] with the spreads
/// filtered out, so the two cannot disagree about an expression's range or order.
/// A lowering wants [`argument_list_of`] (through
/// [`ExprTail::arguments`] / [`SuffixExpression::arguments`]): a list that is
/// short by its spreads reads the same as a shorter call.
/// One `ARGUMENTS` node's written arguments, **spreads kept apart** — the list
/// [`Atom::import_parts`] hands out.
fn arguments_vec(arguments: &SyntaxNode) -> Vec<Argument> {
    structural_children(arguments)
        .filter_map(|child| match child.kind() {
            SyntaxKind::EXPRESSION => Expr::new(&child).map(Argument::Expression),
            SyntaxKind::SPREAD_ELEMENT => Some(Argument::Spread(Spread {
                node: Node::new(child),
            })),
            _ => None,
        })
        .collect()
}

pub(crate) fn arguments_of(arguments: &SyntaxNode) -> Vec<Expr> {
    argument_list_of(arguments)
        .into_iter()
        .filter_map(|argument| match argument {
            Argument::Expression(expression) => Some(expression),
            Argument::Spread(_) => None,
        })
        .collect()
}

/// The written arguments of one `ARGUMENTS` node, in source order, **spread
/// elements kept apart**: `f(a, ...rest)` answers two [`Argument`]s, the second
/// one a [`Spread`].
///
/// The one implementation behind [`arguments_of`] (which filters the spreads
/// out), [`argument_list_in`] (call steps) and [`NewParts::arguments`] (a `new`),
/// so every spelling of "the argument list" reads the node identically.
pub(crate) fn argument_list_of(arguments: &SyntaxNode) -> Vec<Argument> {
    let mut out: Vec<Argument> = Vec::new();
    for child in structural_children(arguments) {
        match child.kind() {
            SyntaxKind::EXPRESSION => {
                if let Some(expression) = Expr::new(&child) {
                    out.push(Argument::Expression(expression));
                }
            }
            SyntaxKind::SPREAD_ELEMENT => out.push(Argument::Spread(Spread {
                node: Node::new(child),
            })),
            _ => {}
        }
    }
    out
}

/// How many arguments an `ARGUMENTS` node writes -- `SPREAD_ELEMENT` **included**,
/// because `f(...xs)` passes one argument even though a spread is not an [`Expr`]
/// ([`arguments_of`] skips it by design).
///
/// One counter for every call spelling: an [`ExprTailKind::Call`] step
/// ([`ExprTail::argument_count`]) and a builder construction's own `arguments`
/// (`ast::shape::BuilderStatement::argument_count`) both read it, so the two halves
/// of the same question cannot drift.
pub(crate) fn argument_count_of(arguments: &SyntaxNode) -> usize {
    structural_children(arguments)
        .filter(|child| {
            matches!(
                child.kind(),
                SyntaxKind::EXPRESSION | SyntaxKind::SPREAD_ELEMENT
            )
        })
        .count()
}

/// The value of a node that is a literal, or `None`.
///
/// Three of the five literal families are **nodes** (`STRING`,
/// `TEMPLATE_STRING`, `REGEX`); the rest are single tokens (`NUMBER`, `TRUE`,
/// `FALSE`, `NULL`) inside whatever wrapper the grammar put around them, so a node
/// that is not one of the three is searched for its first real child.
pub(crate) fn literal_of(node: &SyntaxNode) -> Option<LiteralValue> {
    match node.kind() {
        SyntaxKind::STRING => return string_literal(node),
        SyntaxKind::TEMPLATE_STRING => return template_literal(node),
        SyntaxKind::REGEX => return regex_literal(node),
        _ => {}
    }
    // The first real child is the literal: a token for `1` / `true` / `null`, or the
    // node the grammar wrapped around it.
    match node.children_with_tokens().next() {
        Some(rowan::NodeOrToken::Token(token)) => literal_of_token(&token),
        Some(rowan::NodeOrToken::Node(inner)) => literal_of(&inner),
        None => None,
    }
}

/// The value of a literal the grammar spells as a single **token**: `1`, `0xff`,
/// `true`, `false`, `null`.
///
/// `NUMBER` / `TRUE` / `FALSE` / `NULL` are token rules here (`undefined` is not in
/// the list: it is a *name*), so the node-shaped [`literal_of`] cannot see them; the
/// L2 value index walks tokens and calls this directly.
pub(crate) fn literal_of_token(token: &SyntaxToken) -> Option<LiteralValue> {
    match token.kind() {
        SyntaxKind::NUMBER => Some(LiteralValue::Number {
            text: token.text().to_owned(),
            radix: radix_of(token.text()),
        }),
        SyntaxKind::TRUE => Some(LiteralValue::Boolean(true)),
        SyntaxKind::FALSE => Some(LiteralValue::Boolean(false)),
        SyntaxKind::NULL => Some(LiteralValue::Null),
        _ => None,
    }
}

/// `'a.b.c'` → `String("a.b.c")`.
///
/// The grammar splits a string into quote tokens, `UNESCAPED_*_STRING_FRAGMENT`
/// tokens and `ESCAPE_SEQUENCE` tokens (`typescript.abnf:742`). The **body** —
/// everything between the quotes — is what [`cook_string_body`] folds, so the
/// spelling→value rule has exactly one implementation and this function only has
/// to say where the body starts and ends — which is [`string_body`].
fn string_literal(node: &SyntaxNode) -> Option<LiteralValue> {
    Some(LiteralValue::String(cook_string_body(&string_body(node)?)))
}

/// The **body** of a `STRING` node: the bytes between the quotes, escapes left
/// alone (`"use\x20strict"` answers `use\x20strict`).
///
/// One walk, two callers, so "where does the body start and end" is said once:
/// [`string_literal`] folds the answer ([`cook_string_body`]), and
/// `stmt::Directive::raw` hands it out unchanged — the spelling, which is what
/// `oxc`'s `Directive::directive` and therefore `aim::Block.directives` hold.
///
/// A node whose kind is not `STRING` answers `None`: a directive written as a
/// template literal has no quote tokens to strip.
pub(crate) fn string_body(node: &SyntaxNode) -> Option<String> {
    if node.kind() != SyntaxKind::STRING {
        return None;
    }
    let mut body = String::new();
    for element in node.children_with_tokens() {
        match element {
            rowan::NodeOrToken::Token(token) => match token.kind() {
                SyntaxKind::SINGLE_QUOTE | SyntaxKind::DOUBLE_QUOTE => {}
                kind if kind.is_trivia() => {}
                _ => body.push_str(token.text()),
            },
            rowan::NodeOrToken::Node(_) => {}
        }
    }
    Some(body)
}

/// The cooked value of a string literal's **body**: the bytes between the quotes,
/// escape sequences decoded.
///
/// This is the one implementation of "what does this spelling mean". It lives in
/// L1 because that is a *language* fact, not a query: the folded value of a
/// spelling does not depend on the tree it came from, yet two callers need it for
/// two different inputs — [`Expr::literal`] for a `STRING` node, and the L2 fact
/// extractor for a raw body it read off a token. `query::facts` used to carry a
/// second copy; it now calls this one (measured identical on 95,757 string
/// literals over the fixture corpus, so the S7 oracle's literal fact is
/// unchanged).
///
/// Covers the ECMAScript single-character escapes, `\xNN`, `\uNNNN`, `\u{…}`,
/// legacy octal escapes and the line continuation. An escape this does not know
/// keeps its own character rather than vanishing, so an unknown case shows up as
/// a difference instead of becoming a different string.
pub fn cook_string_body(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let Some(kind) = chars.next() else {
            out.push('\\');
            break;
        };
        match kind {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            // Legacy octal escape: one to three octal digits, so a lone `\0` is
            // NUL. Measured: the corpus has no octal escape at all, which is why
            // collapsing this branch into the L2 copy changes nothing there.
            '0'..='7' => {
                let mut digits = String::with_capacity(3);
                digits.push(kind);
                while digits.len() < 3 {
                    match chars.peek() {
                        Some(next) if next.is_digit(8) => {
                            digits.push(*next);
                            chars.next();
                        }
                        _ => break,
                    }
                }
                let code = u32::from_str_radix(&digits, 8).ok();
                let fallback = format!("\\{digits}");
                push_code_point(code, &mut out, &fallback);
            }
            'x' => {
                let hex: String = chars.by_ref().take(2).collect();
                let code = u32::from_str_radix(&hex, 16).ok();
                let fallback = format!("\\x{hex}");
                push_code_point(code, &mut out, &fallback);
            }
            'u' => {
                let code = if chars.peek() == Some(&'{') {
                    chars.next();
                    let mut hex = String::new();
                    for next in chars.by_ref() {
                        if next == '}' {
                            break;
                        }
                        hex.push(next);
                    }
                    u32::from_str_radix(&hex, 16).ok()
                } else {
                    let hex: String = chars.by_ref().take(4).collect();
                    u32::from_str_radix(&hex, 16).ok()
                };
                push_code_point(code, &mut out, "\\u");
            }
            // A line continuation writes nothing.
            '\n' => {}
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
            }
            '\u{2028}' | '\u{2029}' => {}
            other => out.push(other),
        }
    }
    out
}

fn push_code_point(code: Option<u32>, out: &mut String, fallback: &str) {
    match code.and_then(char::from_u32) {
        Some(character) => out.push(character),
        None => out.push_str(fallback),
    }
}

/// `` `a${x}b` `` → `Template(["a", "b"])`.
fn template_literal(node: &SyntaxNode) -> Option<LiteralValue> {
    let mut fragments: Vec<String> = Vec::new();
    for element in node.descendants_with_tokens() {
        if let rowan::NodeOrToken::Token(token) = element {
            if token.kind() == SyntaxKind::_TEMPLATE_CHARS1 {
                fragments.push(token.text().to_owned());
            }
        }
    }
    if fragments.is_empty() {
        fragments.push(String::new());
    }
    Some(LiteralValue::Template(fragments))
}

/// `/pattern/flags` → `Regex { pattern, flags }`.
fn regex_literal(node: &SyntaxNode) -> Option<LiteralValue> {
    let mut pattern = String::new();
    let mut flags = String::new();
    for element in node.children_with_tokens() {
        if let rowan::NodeOrToken::Token(token) = element {
            match token.kind() {
                SyntaxKind::REGEX_PATTERN => pattern.push_str(token.text()),
                SyntaxKind::REGEX_FLAGS => flags.push_str(token.text()),
                _ => {}
            }
        }
    }
    Some(LiteralValue::Regex { pattern, flags })
}

/// The radix a numeric literal's prefix implies: `0x` → 16, `0o` → 8, `0b` → 2,
/// everything else → 10. The prefix is compared as a *prefix of the token text*,
/// which is a lexical fact, not a structure decision.
fn radix_of(text: &str) -> u32 {
    let mut chars = text.chars();
    if chars.next() != Some('0') {
        return 10;
    }
    match chars.next() {
        Some('x') | Some('X') => 16,
        Some('o') | Some('O') => 8,
        Some('b') | Some('B') => 2,
        _ => 10,
    }
}

/// The text of a `_PROPERTY_NAME`: the identifier token, the string's value, or a
/// computed name's source text.
pub(crate) fn property_name_text(property: &SyntaxNode) -> Option<String> {
    let property = unwrap_node(property);
    if property.kind() == SyntaxKind::COMPUTED_PROPERTY_NAME {
        let expression = child_of_kind(&property, &[SyntaxKind::EXPRESSION])?;
        return Some(expression.text().to_string());
    }
    if property.kind() == SyntaxKind::STRING {
        return string_literal(&property).and_then(|value| match value {
            LiteralValue::String(text) => Some(text),
            _ => None,
        });
    }
    first_identifier_text(&property)
}

fn first_identifier_text(node: &SyntaxNode) -> Option<String> {
    for element in node.descendants_with_tokens() {
        if let rowan::NodeOrToken::Token(token) = element {
            if matches!(
                token.kind(),
                SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
            ) {
                return Some(token.text().to_owned());
            }
        }
    }
    None
}
/// Strip the `_EXPR_TAIL` wrapper from a tail and **stop there**, returning the
/// semantic node it carries.
///
/// A *transitive* unwrap is wrong for exactly one kind, and it silently ate every
/// call tail: `CALL_EXPRESSION` looks transparent by shape — the callee is the
/// chain's head and `[type_arguments]` is optional, so all a plain call holds is
/// its `ARGUMENTS` node, with no direct token — hence `unwrap_node` fell through it
/// into `ARGUMENTS`, and no arm of the tail table matches `ARGUMENTS`:
///
/// * `Expr::tails` dropped the tail entirely (`let v = f(1);` answered **0** tails);
/// * `ExprTree` kept the text but with the wrong node and operator —
///   `SuffixOp::Other` over an `ARGUMENTS` node instead of `SuffixOp::Call` over
///   the `CALL_EXPRESSION` — which rendered to the same string, so it looked right.
///
/// The wrapper is the only layer with structural meaning here, so it is the only
/// layer stripped.
fn unwrap_tail(tail: &SyntaxNode) -> SyntaxNode {
    if tail.kind() == SyntaxKind::_EXPR_TAIL {
        transparent_child(tail).unwrap_or_else(|| tail.clone())
    } else {
        tail.clone()
    }
}
