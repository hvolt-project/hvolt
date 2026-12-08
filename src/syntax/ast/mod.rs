//! L1 — the facade layer. Hand-written; the only namespace consumers use.
//!
//! L0 mirrors the *grammar*; this layer mirrors the *language*. Three jobs: S3
//! (unwrapping), S4 (tree restoration) and S5 (three-state `Semicolon`) are
//! done:
//!
//! * **Unwrapping.** `PROGRAM > STATEMENT > DECLARATION > LEXICAL_DECLARATION`
//!   is four nodes to `let`. The facade hands out an [`Item`] from
//!   [`SyntaxTree::items`] — one call — and a [`Declarator`] from
//!   [`Item::declarators`] — the second. `*_ALIAS` wrappers are split,
//!   `_`-prefixed pipeline nodes are looked through, and no trivia node
//!   (`TRIVIA` / `_SP`) ever appears in navigation.
//! * **Tree restoration** (S4, done). The grammar flattens chains, so `a + b *
//!   c` is a sibling sequence of `_EXPR_HEAD` / `_EXPR_TAIL`, with no `left`
//!   accessor anywhere. [`Expr::tree`] folds it back into
//!   [`ExprTree::Binary`] — `+(a, *(b, c))` — and [`Ty::tree`] does the same for
//!   `A | B & C`. The ranking is [`prec`], generated from the tree-sitter
//!   grammar's `precedences` ladders, so there is no second copy of "which
//!   operator binds tighter" in this layer. [`Expr::tails`] and [`Ty::tails`]
//!   stay as the honest chain view for callers that want the raw sequence.
//! * **Operand categories** (G1, done). Every operator accessor hands out an
//!   [`ExprTree`], and the tree's leaves are [`Atom`]s: [`Atom::kind`] is one
//!   [`AtomKind`] per expression form the grammar leaves in leaf position, with
//!   `identifier` / `literal` / `parenthesized` carrying the payload. The leaf
//!   used to be a bare [`Node`], which cannot say what it is — `ETS2AIM-P3` §2.1.
//! * **Three-state results** (S5, done). The grammar only knows "a `;` token is
//!   here or not"; whether the absence is legal is automatic semicolon
//!   insertion. [`Semicolon`] splits the absence into `Inserted` (the normal ASI
//!   result) and `Missing` (real TypeScript rejects it), decided by a token-kind
//!   comparison: S5 split `_ws` into `_WS_NL` / `_WS_SP`, so "was there a line
//!   break before the insertion point" is read off the `TRIVIA` node in front of
//!   the zero-width `_SEMICOLON` node.
//! * **Shapes** (D10d, done). [`ItemKind`] says *that* an item is a statement;
//!   [`shape`] says what it is made of. [`Item::statement_shape`] answers the
//!   payload of all 16 non-declaration statement rules (condition, three `for`
//!   clauses, `switch` cases, the three `try` blocks, …), [`Item::import_*`] /
//!   [`Item::export_*`] answer the module-declaration payloads, and
//!   [`decl::Member::class_element_kind`] answers field / method / constructor /
//!   getter / setter / index signature / static block. `ItemKind` itself is
//!   unchanged, so no S7 fact label moves. The two ArkTS statement rules carry
//!   payloads too: [`BuilderStatement`] (name, arguments, block, attribute chain)
//!   and [`ExtendAttributeStatement`] (an `@Extend` function's in-block chain),
//!   with [`BuilderAttribute`] as their one link type and
//!   [`SyntaxTree::statement_items`] as the whole-file statement walk.
//! * **Class head** (G3, done). [`Item::super_class`] / [`Item::implements`] /
//!   [`Item::is_abstract`] / [`Item::type_parameters`] answer what a class
//!   extends, implements, is abstract of and is generic over -- `extends` as an
//!   [`Expr`] plus a [`SuperClassKind`] (it is an *expression* in this grammar,
//!   not a type), each `implements` entry as a [`Ty`], and every
//!   `<T extends U = V>` as a [`TypeParameter`]. [`Member::block_items`] is the
//!   same statement list as [`Item::block_items`], for a member's block body,
//!   and [`Member::has_block_body`] is what tells `m() {}` from `m();`.
//! * **Interface heritage** (extends facade, done). [`Item::extends_type_clause`] answers an
//!   `interface`'s parent list as [`Ty`]s -- `Base`, `ns.Base`, `Base<T>` -- reading
//!   `EXTENDS_TYPE_CLAUSE` (`typescript.abnf:969-970`); [`Item::super_class`] structurally
//!   cannot see it (a class heritage is an `EXTENDS_CLAUSE` expression inside
//!   `CLASS_HERITAGE`, `:917-922`, which an interface never writes).
//!
//! ## What "transparent" means, mechanically
//!
//! A node is **transparent** iff it has **exactly one** structural node child
//! and **no** structural token ([`transparent_child`]). That is the entire rule
//! — there is no hand-maintained list of wrapper kinds to keep in sync with the
//! grammar, and no kind is special-cased.
//!
//! "Structural" means: node children other than trivia, and the direct token
//! children (a trivia node holds the whitespace/comments, so its `_WS_NL` /
//! `_WS_SP` tokens are never direct children of anything else). Since S6 there
//! are **two** trivia kinds, `TRIVIA` and `_SP`; both are filtered, by
//! [`SyntaxKind::is_trivia`] rather than by a hardcoded pair.
//!
//! The rule produces exactly the intended set:
//!
//! | transparent (looked through) | why it qualifies |
//! |---|---|
//! | `STATEMENT`, `DECLARATION` | one child node, no token — the choice wrappers |
//! | `_EXPR_HEAD`, `_EXPR_TAIL`, `_TYPE_HEAD`, `_TYPE_TAIL` | pipeline nodes |
//! | `_EXPRESSIONS`, `_MODULE`, `PRIMARY_TYPE`, `_TYPE_IDENTIFIER` | same shape |
//! | the ten `*_ALIAS` wrappers | same shape |
//!
//! and it refuses the ones that carry meaning:
//!
//! | kept (not transparent) | why it must stop |
//! |---|---|
//! | `TYPE_ANNOTATION` (`: T`), `_INITIALIZER` (`= e`), `_SEMICOLON` (`;`) | one node **and** punctuation |
//! | `LEXICAL_DECLARATION` (`let`/`const`), `EXPORT_STATEMENT` (`export`) | keyword decides the meaning |
//! | `PARENTHESIZED_TYPE`, `PARENTHESIZED_EXPRESSION` | the parens are structure |
//! | `GENERIC_TYPE` (`Name<Args>`) | two node children |
//! | `EXPRESSION` with tails | the tails are the chain |
//!
//! The rule is checked by `tests::transparency_rule_is_the_only_wrapper_rule`,
//! which re-derives the classification from the generated grammar rather than
//! trusting this table.
//!
//! ## The root is `PROGRAM`, not `SOURCE_FILE`
//!
//! `typescript.abnf` names its start rule `program`; there is no `SOURCE_FILE`
//! kind in the 416 variants. [`SyntaxTree`] is that root.

// S3 lands the facade before its consumer: S8 is where the checker moves onto
// it, and until then a non-test build reports every item as dead code. Same
// precedent as `kind`, and the allow is removed when S8 wires a caller.
#![allow(dead_code, unused_imports)]

use core::fmt;

use rowan::NodeOrToken;

use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

mod decl;
mod expr;
mod pattern;
mod prec;
mod shape;
mod stmt;
mod ty;

#[cfg(test)]
mod tests;

pub(crate) use self::decl::{
    decorators_of, first_name_token, is_member_kind, is_parameter_kind, member_container,
    member_name, parameters_of, return_type_of, signature_of,
};
pub use self::decl::{
    Accessibility, ClassElementKind, ConstraintKind, Declarator, Declarators, Decorator,
    Decorators, Member, Members, Parameter, Parameters, SuperClass, SuperClassKind, TypeParameter,
    TypeParameters,
};
pub use self::expr::cook_string_body;
pub(crate) use self::expr::{
    arguments_of, atom_of_node, literal_of, literal_of_token, object_keys_of,
};
pub use self::expr::{
    AccessorKind, Argument, ArrayElement, ArrowBody, ArrowParam, ArrowParts, AssignmentExpression,
    Atom, AtomKind, BinaryExpression, CallForm, CastExpression, CastOp, Expr, ExprTail,
    ExprTailKind, ExprTree, LiteralClass, LiteralValue, NewParts, ObjectEntry, ObjectEntryKind,
    ObjectKey, PrefixExpression, PrefixOp, Spread, SuffixExpression, SuffixOp, TaggedTemplate,
    TernaryExpression,
};
pub use self::pattern::{
    ArrayBindingPattern, AssignmentBindingPattern, BindingKind, BindingPattern,
    ObjectBindingPattern,
};
pub(crate) use self::prec::{AssignOp, BinaryOp, TypeOp};
pub use self::shape::{
    BlockStatement, BuilderAttribute, BuilderBlock, BuilderStatement, CatchClause,
    DoWhileStatement, ExportSpecifier, ExpressionStatement, ExtendAttributeStatement, ForInOf,
    ForInStatement, ForInTarget, ForInit, ForStatement, IfStatement, ImportAttribute,
    ImportAttributesKeyword, ImportSpecifier, JumpStatement, LabeledStatement, ReturnStatement,
    StatementKind, StatementShape, SwitchClause, SwitchStatement, ThrowStatement, TryStatement,
    WhileStatement, WithStatement,
};
pub use self::stmt::{
    Directive, Directives, Item, ItemKind, Items, NamespaceKind, Semicolon, VarKind,
};

pub use self::ty::{Ty, TyForm, TyTail, TyTailKind, TyTree};
pub use crate::syntax::error::ErrorNode;

/// A parsed file. The root node is `PROGRAM`; `text()` is byte-for-byte the
/// input (the lossless property the whole facade rests on).
#[derive(Debug, Clone)]
pub struct SyntaxTree {
    root: SyntaxNode,
}

impl SyntaxTree {
    /// Parse one file. Errors are *parse* errors, not tree errors: this parser
    /// is PEG, so a failed parse produces no partial tree until S6 adds error
    /// recovery (`TYPED-AST-DESIGN` §2.1, S6).
    ///
    /// Success also requires that the parse consumed every byte — a PEG rule
    /// can match a prefix and stop, which would silently truncate a file.
    pub fn parse(text: &str) -> Result<SyntaxTree, ParseError> {
        let mut state = rowan_peg_utils::ParseState::default();
        crate::syntax::generated::parser::program(text, &state)
            .map_err(|error| ParseError::new(format!("{error}")))?;
        let root = SyntaxNode::new_root(state.finish());
        let consumed = u32::from(root.text_range().end()) as usize;
        if consumed != text.len() {
            return Err(ParseError::new(format!(
                "consumed {consumed} of {} bytes",
                text.len()
            )));
        }
        Ok(SyntaxTree { root })
    }

    /// The input, re-serialised from the tree. Equal to the input string for
    /// every parse that succeeds — `tests::text_is_lossless` pins it.
    pub fn text(&self) -> String {
        self.root.text().to_string()
    }

    /// The recovered error regions, in source order (S6).
    ///
    /// Empty for a file whose parse needed no recovery — which is every file the
    /// grammar accepted before S6 as well: the recovery branch is ordered last,
    /// so it never fires where a real rule succeeded. `TYPED-AST-DESIGN` §2.4
    /// is what a caller does with a non-empty answer: a statement whose subtree
    /// holds an error region is skipped, never turned into half a node.
    pub fn errors(&self) -> Vec<ErrorNode> {
        crate::syntax::error::errors_in(&self.root)
    }

    /// The root kind's debug name (`PROGRAM`).
    pub fn root_kind(&self) -> String {
        kind_name(self.root.kind())
    }

    /// The root node itself, for the L2 query layer (S7's fact extraction walks
    /// the whole tree; a consumer outside this module still only sees `Node`).
    pub(crate) fn root_node(&self) -> &SyntaxNode {
        &self.root
    }

    /// One call: the top-level items, with `STATEMENT > DECLARATION` already
    /// collapsed. `tree.items().next()` is hop 1 of the two-hop path to a
    /// [`Declarator`].
    pub fn items(&self) -> Items {
        stmt::items_of(&self.root)
    }

    /// The **directive prologue** — the leading `"use …";` statements, which oxc
    /// keeps in `Program::directives` and out of `Program::body`.
    ///
    /// [`SyntaxTree::items`] still contains them (the S7 statement fact counts
    /// them), so this is the second of the two lists, not a filter applied to the
    /// first: `directives().count() + body().count() == items().count()`.
    pub fn directives(&self) -> Directives {
        stmt::directives_of(&self.root)
    }

    /// Every `COMMENT` token in the file, in source order.
    ///
    /// Comments are trivia — no entity holds them — so this is the one accessor
    /// that reads them, and it exists for exactly one consumer: `10605146`
    /// (`handleComments` → `checkErrorSuppressingAnnotation`,
    /// `typescript.js:159205`) decides on the comment **body**, and oxc's
    /// `Program::comments` is the table the `oxc` arm reads. The span is the
    /// token's own range (the `//` or `/*` byte through the end), which is also
    /// the anchor both arms print. [`CommentKind`] separates the two spellings
    /// the grammar folds into one token, because the body's end differs (`//`
    /// runs to the line end, `/* … */` stops two bytes before the token end).
    pub fn comments(&self) -> Vec<Comment> {
        let mut out = Vec::new();
        for token in self
            .root
            .descendants_with_tokens()
            .filter_map(rowan::NodeOrToken::into_token)
        {
            if token.kind() != SyntaxKind::COMMENT {
                continue;
            }
            let range = token.text_range();
            let start = u32::from(range.start()) as usize;
            let end = u32::from(range.end()) as usize;
            // `comment` is one token rule for both spellings (`typescript.abnf:771`):
            // the second byte is `/` for `//` and `*` for `/*`.
            let kind = match token.text().as_bytes().get(1) {
                Some(b'/') => CommentKind::Line,
                _ => CommentKind::Block,
            };
            out.push(Comment { start, end, kind });
        }
        out
    }

    /// The items oxc calls `Program::body`: [`SyntaxTree::items`] without the
    /// directive prologue.
    pub fn body(&self) -> Items {
        let directives = self.directives().count();
        self.items().skip(directives).collect()
    }

    /// One call straight to every top-level variable declarator: for
    /// `let a = 1, b = 2;` this is `[a, b]`. The shortcut for callers that only
    /// want declarations (a checker), skipping the [`Item`] step.
    pub fn declarators(&self) -> Declarators {
        self.items()
            .flat_map(|item| item.declarators())
            .collect::<Declarators>()
    }

    /// The full L0 tree with spans and token text, for diagnostics and for the
    /// report's before/after tables. Never used to decide structure.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        dump_node(&self.root, 0, &mut out);
        out
    }
}

/// A parse failure. The message carries the byte position the PEG engine
/// reported (`error at 3:1: expected one of …`); this layer does not re-parse
/// it into numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
}

impl ParseError {
    fn new(message: String) -> ParseError {
        ParseError { message }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

/// One comment, as [`SyntaxTree::comments`] hands it out: byte range, and the
/// spelling the body reader needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Comment {
    /// Start of the `//` or `/*` bytes.
    pub start: usize,
    /// End of the comment token (the last byte of a `//` line, or the `/` of
    /// `*/`).
    pub end: usize,
    pub kind: CommentKind,
}

/// The two spellings the grammar's single `COMMENT` token covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentKind {
    /// `// …`
    Line,
    /// `/* … */`
    Block,
}

/// A node handed to a caller: no L0 type, no L0 accessor, only what a facade
/// consumer needs — what it is (for diagnostics), where it is, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    raw: SyntaxNode,
}

impl Node {
    fn new(raw: SyntaxNode) -> Node {
        Node { raw }
    }

    /// The `SyntaxKind` debug name. A *diagnostic* string, for reports and
    /// messages — never something to compare against to decide structure
    /// (`TYPED-AST-DESIGN` §1.5: structure is decided by the enum inside this
    /// layer, not by text outside it).
    pub fn debug_name(&self) -> String {
        kind_name(self.raw.kind())
    }

    pub fn text(&self) -> String {
        self.raw.text().to_string()
    }

    pub fn start(&self) -> usize {
        u32::from(self.raw.text_range().start()) as usize
    }

    pub fn end(&self) -> usize {
        u32::from(self.raw.text_range().end()) as usize
    }

    pub(crate) fn raw(&self) -> &SyntaxNode {
        &self.raw
    }
}

/// The **content** byte range of a node: its start, and the end of its last
/// non-trivia descendant.
///
/// `node.text_range()` is the honest tree coordinate, but a grammar rule can
/// absorb the trivia that follows it (`decorator = at _ (nested_identifier /
/// identifier) _ [arguments]`, and a statement's trailing `_` in the same
/// shape), so a node's own end can sit past the last byte that is part of it.
/// Trivia is whitespace and comments, and this layer's contract is that no trivia
/// ever reaches a caller — so entity spans are trimmed exactly the way
/// [`decl::Decorator::span`] trims, and the untrimmed coordinate stays reachable
/// through the L0 node itself.
///
/// Two exclusions do the trimming, and **both are load-bearing**:
///
/// * the walk starts at the node's **children**, not at the node: rowan's
///   `descendants_with_tokens` yields the node itself first, so a `max` over it
///   is always the node's own end and nothing is ever trimmed (measured: this
///   function returned the raw range for every input until D10d, which is what
///   `Item::span()`'s ASI defect in `ETS2AIM-PHASE2` §1.2/§6.1 was);
/// * **zero-width** elements are skipped. ASI leaves a zero-width `_SEMICOLON`
///   marker whose offset sits *after* the trivia the rule absorbed, and a
///   zero-width node contributes no bytes to the entity anyway.
///
/// With both, `let a = 1\n// c\n` answers `(0, 9)` — the `let a = 1` the source
/// wrote — instead of `(0, 15)`. [`content_text`] is the matching byte string, so
/// `&source[span]` and `text()` are the same bytes by construction.
pub(crate) fn content_span(node: &SyntaxNode) -> (usize, usize) {
    let start = u32::from(node.text_range().start()) as usize;
    let mut end = start;
    // The node is never re-entered: only its descendants are pushed, which is
    // what keeps its own (possibly trivia-swallowing) end out of the answer.
    let mut pending: Vec<SyntaxNode> = vec![node.clone()];
    while let Some(current) = pending.pop() {
        for element in current.children_with_tokens() {
            match element {
                // A node's own range is *not* its content: a child can hold
                // absorbed trivia past the last real token, so it only
                // contributes through the tokens below it.
                NodeOrToken::Node(child) => {
                    let range = child.text_range();
                    if child.kind().is_trivia() || range.end() == range.start() {
                        continue;
                    }
                    pending.push(child);
                }
                // A token is a leaf, so its end *is* content.
                NodeOrToken::Token(token) => {
                    let range = token.text_range();
                    if token.kind().is_trivia() || range.end() == range.start() {
                        continue;
                    }
                    end = end.max(u32::from(range.end()) as usize);
                }
            }
        }
    }
    (start, end)
}

/// The bytes of [`content_span`] — i.e. `&source[span]`.
///
/// Every facade entity whose `text()` is paired with a `span()` answers through
/// this function, so the two cannot drift: before D10d `Item::text()` returned
/// `node.text()` (the *untrimmed* node text, `ast/stmt.rs:121`) while `span()`
/// was documented as "the bytes of this same range" (`ast/stmt.rs:126-129`). The
/// corpus gate `every_entity_span_in_the_fixture_corpus_is_its_own_text` compared
/// the two and therefore could not see the mismatch: both sides were the
/// untrimmed length.
pub(crate) fn content_text(node: &SyntaxNode) -> String {
    let (start, end) = content_span(node);
    let mut text = node.text().to_string();
    // `end - start` is a token boundary inside the node's own text, so this is
    // always a char boundary; a `_SEMICOLON` marker and trailing trivia are the
    // only things it can drop.
    text.truncate(end.saturating_sub(start));
    text
}

/// The smallest range covering both `a` and `b`.
pub(crate) fn union_span(a: (usize, usize), b: (usize, usize)) -> (usize, usize) {
    (a.0.min(b.0), a.1.max(b.1))
}

// ---------------------------------------------------------------- unwrapping

/// Structural children: node children, trivia removed.
///
/// Trivia is a *node* kind (S2 §4 — `TRIVIA` sits inside the token discriminant
/// range, which is why the split is a table and not a cutpoint), so `children()`
/// includes it and navigation has to filter it by kind. Filtering by width would
/// be wrong: a one-byte `_WS_SP` wrapped in trivia is just as much trivia as the
/// zero-width instance the design mentions.
///
/// S6 added a second trivia kind, `_SP` — the no-line-terminator trivia used in
/// `return` / `break` / `continue` / `throw` and in front of a postfix `++` /
/// `--`. It has the same role and must be filtered the same way; a zero-width
/// `_SP` left in place would look like a structural child of `EXPRESSION`.
pub(crate) fn structural_children(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + '_ {
    node.children().filter(|child| !child.kind().is_trivia())
}

/// Direct token children. Trivia nodes absorb all whitespace/comments, so these
/// are real tokens of this node's rule.
pub(crate) fn structural_tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + '_ {
    node.children_with_tokens()
        .filter_map(|child| child.into_token())
}

/// The one node a transparent wrapper stands for, or `None` if `node` is not a
/// wrapper. **This is the whole wrapper rule** — see the module docs.
pub(crate) fn transparent_child(node: &SyntaxNode) -> Option<SyntaxNode> {
    let mut children = structural_children(node);
    let child = children.next()?;
    if children.next().is_some() {
        return None;
    }
    if structural_tokens(node).next().is_some() {
        return None;
    }
    Some(child)
}

/// Descend through every transparent wrapper and return the node that carries
/// the meaning.
pub(crate) fn unwrap_node(node: &SyntaxNode) -> SyntaxNode {
    let mut current = node.clone();
    while let Some(inner) = transparent_child(&current) {
        current = inner;
    }
    current
}

/// The first structural child of a wanted kind.
pub(crate) fn child_of_kind(node: &SyntaxNode, kinds: &[SyntaxKind]) -> Option<SyntaxNode> {
    structural_children(node).find(|child| kinds.contains(&child.kind()))
}

/// Every structural child of a wanted kind.
pub(crate) fn children_of_kind(node: &SyntaxNode, kinds: &[SyntaxKind]) -> Vec<SyntaxNode> {
    structural_children(node)
        .filter(|child| kinds.contains(&child.kind()))
        .collect()
}

/// The text of the single token of `kind` directly under `node`.
pub(crate) fn token_text(node: &SyntaxNode, kind: SyntaxKind) -> Option<String> {
    structural_tokens(node)
        .find(|token| token.kind() == kind)
        .map(|token| token.text().to_owned())
}

/// The declared name of a declaration: the first `IDENTIFIER` / `TYPE_IDENTIFIER`
/// token, looking through the name-holder wrappers only.
///
/// The allow-list matters: a naive depth-first search would return the *first*
/// identifier in the subtree, which for `@Component class Foo` is the
/// decorator's name. `DECORATOR` subtrees and everything that is not a name
/// holder are skipped.
pub(crate) fn declared_name(node: &SyntaxNode) -> Option<String> {
    for child in node.children_with_tokens() {
        match child {
            NodeOrToken::Token(token) => {
                if matches!(
                    token.kind(),
                    SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
                ) {
                    return Some(token.text().to_owned());
                }
            }
            NodeOrToken::Node(inner) => {
                let is_name_holder = matches!(
                    inner.kind(),
                    SyntaxKind::_TYPE_IDENTIFIER
                        | SyntaxKind::_IDENTIFIER
                        | SyntaxKind::_MODULE
                        | SyntaxKind::NESTED_TYPE_IDENTIFIER
                        | SyntaxKind::NESTED_IDENTIFIER
                );
                if !is_name_holder {
                    continue;
                }
                if let Some(name) = declared_name(&inner) {
                    return Some(name);
                }
            }
        }
    }
    None
}

/// The `SyntaxKind` debug name. One `format!` in one place.
pub(crate) fn kind_name(kind: SyntaxKind) -> String {
    format!("{kind:?}")
}

fn dump_node(node: &SyntaxNode, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    let range = node.text_range();
    out.push_str(&format!(
        "{pad}{}@{}..{}\n",
        kind_name(node.kind()),
        u32::from(range.start()) as usize,
        u32::from(range.end()) as usize
    ));
    for child in node.children_with_tokens() {
        match child {
            NodeOrToken::Token(token) => {
                out.push_str(&format!(
                    "{pad}  {}@{}..{} {:?}\n",
                    kind_name(token.kind()),
                    u32::from(token.text_range().start()) as usize,
                    u32::from(token.text_range().end()) as usize,
                    token.text()
                ));
            }
            NodeOrToken::Node(inner) => dump_node(&inner, depth + 1, out),
        }
    }
}
