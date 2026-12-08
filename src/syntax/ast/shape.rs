//! Statement and module-declaration **shapes** — what an [`Item`] is made of.
//!
//! [`ItemKind`] answers *that* an item is a statement (`ItemKind::Statement`
//! covers all 16 non-declaration statement rules) and nothing about its payload,
//! so until this module existed a caller could not ask an `if` for its condition,
//! a `for` for its three clauses, a `switch` for its cases, a `try` for its three
//! blocks, or an `import` for its specifiers without scanning the node text.
//! `ETS2AIM-PHASE2` §2.3 measured that as the reason `ets2aim`'s second-phase P2
//! could not pass its 14 047-statement gate: `Item`'s public surface was
//! `text/span/start/kind/declaration/variable_kind/declarators/name/
//! type_alias_type/members/block_items`.
//!
//! ## What is here
//!
//! * [`StatementShape`] — one variant per statement rule of `typescript.abnf`'s
//!   `statement` production (`:225`), each carrying a payload type
//!   ([`IfStatement`], [`ForStatement`], [`ForInStatement`], [`WhileStatement`],
//!   [`DoWhileStatement`], [`SwitchStatement`], [`TryStatement`],
//!   [`ReturnStatement`], [`ThrowStatement`], [`JumpStatement`],
//!   [`BlockStatement`], [`ExpressionStatement`], [`LabeledStatement`],
//!   [`WithStatement`]), reachable with one call: [`Item::statement_shape`].
//! * [`BuilderStatement`] / [`ExtendAttributeStatement`] -- the two ArkTS
//!   statement rules' payloads: a declarative child's **name, arguments, block
//!   and attribute chain**, and an `@Extend` function's in-block attribute chain
//!   ([`BuilderAttribute`], one link type for both). [`SyntaxTree::statement_items`]
//!   is the whole-file statement walk they are read from.
//! * [`Item::import_source`] / [`Item::import_specifiers`] /
//!   [`Item::import_default`] / [`Item::import_namespace`] and
//!   [`Item::export_source`] / [`Item::export_specifiers`] /
//!   [`Item::export_namespace`] / [`Item::is_export_all`] /
//!   [`Item::is_default_export`] — the module-declaration payloads.
//!
//! ## Rules this module keeps
//!
//! 1. **No text scanning.** Every answer is read from a node kind, a token kind
//!    or a shape decided by the grammar. The only byte offsets returned are
//!    ranges of real nodes/tokens.
//! 2. **Token kinds, not spellings.** `for (x in y)` vs `for (x of y)` is
//!    [`SyntaxKind::IN_KW`] vs [`SyntaxKind::OF_KW`]; `get` vs `set` is
//!    [`SyntaxKind::GET_KW`] vs [`SyntaxKind::SET_KW`]; `import type` is
//!    [`SyntaxKind::TYPE_KW`]. No `==` against a string literal appears here.
//! 3. **`_`-prefixed pipeline nodes and the two wrappers are looked through,
//!    never exposed.** A payload is an [`Item`], an [`Expr`], a [`Ty`] or a
//!    string; a caller never receives a `_STATEMENT`, `DECLARATION`, `_EXPRESSIONS`
//!    or `_FOR_HEADER`.
//! 4. **Nothing that the grammar does not have is invented.** A shape the
//!    grammar cannot produce answers `None` rather than a guess; the two ArkTS
//!    statement rules (`builder`, `extend_attribute`) get their own variants so
//!    they are not silently folded into "other".
//!
//! `SYNTAX-SHAPE.md` records the node kinds each accessor reads and the gate that
//! pins it.

use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

use super::expr::{
    argument_count_of, arguments_of, literal_of, property_name_text, Expr, LiteralValue,
};
use super::stmt::{directives_of, items_of, Directives, Item, Items, VarKind};
use super::ty::Ty;
use super::{
    child_of_kind, content_span, content_text, structural_children, structural_tokens, unwrap_node,
    SyntaxTree,
};

// ------------------------------------------------------------- statement shape

/// Which statement rule an [`Item`] is.
///
/// One variant per rule of `statement` (`typescript.abnf:225`), minus the
/// declaration rules: those are [`ItemKind`](super::ItemKind)'s job and answer
/// `None` from [`Item::statement_shape`]. `For` / `ForIn` are separate because the
/// grammar writes them as two rules, and [`ForInStatement::kind`] splits `in`
/// from `of` — the S7 fact table had to read that token by hand before this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatementKind {
    If,
    /// C-style `for (init; test; update)`.
    For,
    /// `for (x in y)` / `for (x of y)` / `for await (…)`.
    ForIn,
    While,
    /// `do … while (…)`.
    DoWhile,
    Switch,
    Try,
    Return,
    Throw,
    Break,
    Continue,
    /// A bare `{ … }`.
    Block,
    /// `f();` — an expression statement.
    Expression,
    /// The empty statement `;`.
    Empty,
    /// `label: stmt`.
    Labeled,
    With,
    Debugger,
    /// ArkTS's `builder` statement (`builder_statement`).
    Builder,
    /// ArkTS's `extend_attribute_statement`.
    ExtendAttribute,
    /// An S6 recovery region: the grammar could not place this text.
    Error,
    /// A statement rule this table does not know. Kept as a variant rather than
    /// folded into `None`, so a grammar change shows up as a new `Other` in the
    /// corpus gate instead of as a silently missing statement.
    Other,
}

/// The payload behind [`ItemKind::Statement`](super::ItemKind::Statement).
///
/// The variants that carry no payload ([`StatementShape::Break`] and friends do
/// carry one, but `Empty` / `Debugger` really have nothing inside) are unit
/// variants on purpose: a consumer matching the enum gets the exhaustiveness
/// check, and there is no empty struct for it to pretend to read.
#[derive(Debug, Clone)]
pub enum StatementShape {
    If(IfStatement),
    For(ForStatement),
    ForIn(ForInStatement),
    While(WhileStatement),
    DoWhile(DoWhileStatement),
    Switch(SwitchStatement),
    Try(TryStatement),
    Return(ReturnStatement),
    Throw(ThrowStatement),
    Break(JumpStatement),
    Continue(JumpStatement),
    Block(BlockStatement),
    Expression(ExpressionStatement),
    Labeled(LabeledStatement),
    With(WithStatement),
    Empty,
    Debugger,
    Builder(BuilderStatement),
    ExtendAttribute(ExtendAttributeStatement),
    Error,
    Other,
}

impl StatementShape {
    /// The rule this shape is, for callers that want a name without matching
    /// every payload type.
    pub fn kind(&self) -> StatementKind {
        match self {
            StatementShape::If(_) => StatementKind::If,
            StatementShape::For(_) => StatementKind::For,
            StatementShape::ForIn(_) => StatementKind::ForIn,
            StatementShape::While(_) => StatementKind::While,
            StatementShape::DoWhile(_) => StatementKind::DoWhile,
            StatementShape::Switch(_) => StatementKind::Switch,
            StatementShape::Try(_) => StatementKind::Try,
            StatementShape::Return(_) => StatementKind::Return,
            StatementShape::Throw(_) => StatementKind::Throw,
            StatementShape::Break(_) => StatementKind::Break,
            StatementShape::Continue(_) => StatementKind::Continue,
            StatementShape::Block(_) => StatementKind::Block,
            StatementShape::Expression(_) => StatementKind::Expression,
            StatementShape::Labeled(_) => StatementKind::Labeled,
            StatementShape::With(_) => StatementKind::With,
            StatementShape::Empty => StatementKind::Empty,
            StatementShape::Debugger => StatementKind::Debugger,
            StatementShape::Builder(_) => StatementKind::Builder,
            StatementShape::ExtendAttribute(_) => StatementKind::ExtendAttribute,
            StatementShape::Error => StatementKind::Error,
            StatementShape::Other => StatementKind::Other,
        }
    }
}

impl Item {
    /// The statement this item is, with its payload; `None` for a declaration.
    ///
    /// One call replaces what used to be a raw-`SyntaxKind` match outside the
    /// facade (`ETS2AIM-PHASE2` §2.3's route 2, the one that was rejected).
    ///
    /// The distinction is mechanical: a node kind that
    /// [`ItemKind::of_kind`](super::ItemKind) classifies as a declaration (or as
    /// `ItemKind::Statement`) is answered by this method, and every declaration
    /// kind answers `None`. `ItemKind::Statement` is the item family's catch-all,
    /// so a new statement rule lands in [`StatementShape::Other`] rather than
    /// disappearing.
    pub fn statement_shape(&self) -> Option<StatementShape> {
        use SyntaxKind::*;
        let node = self.raw_node();
        let shape = match node.kind() {
            IF_STATEMENT => StatementShape::If(IfStatement::new(node.clone())),
            FOR_STATEMENT => StatementShape::For(ForStatement::new(node.clone())),
            FOR_IN_STATEMENT => StatementShape::ForIn(ForInStatement::new(node.clone())),
            WHILE_STATEMENT => StatementShape::While(WhileStatement::new(node.clone())),
            DO_STATEMENT => StatementShape::DoWhile(DoWhileStatement::new(node.clone())),
            SWITCH_STATEMENT => StatementShape::Switch(SwitchStatement::new(node.clone())),
            TRY_STATEMENT => StatementShape::Try(TryStatement::new(node.clone())),
            RETURN_STATEMENT => StatementShape::Return(ReturnStatement::new(node.clone())),
            THROW_STATEMENT => StatementShape::Throw(ThrowStatement::new(node.clone())),
            BREAK_STATEMENT => StatementShape::Break(JumpStatement::new(node.clone())),
            CONTINUE_STATEMENT => StatementShape::Continue(JumpStatement::new(node.clone())),
            STATEMENT_BLOCK => StatementShape::Block(BlockStatement::new(node.clone())),
            EXPRESSION_STATEMENT => {
                StatementShape::Expression(ExpressionStatement::new(node.clone()))
            }
            LABELED_STATEMENT => StatementShape::Labeled(LabeledStatement::new(node.clone())),
            WITH_STATEMENT => StatementShape::With(WithStatement::new(node.clone())),
            DEBUGGER_STATEMENT => StatementShape::Debugger,
            BUILDER_STATEMENT => StatementShape::Builder(BuilderStatement::new(node.clone())),
            EXTEND_ATTRIBUTE_STATEMENT => {
                StatementShape::ExtendAttribute(ExtendAttributeStatement::new(node.clone()))
            }
            ERROR_STATEMENT => StatementShape::Error,
            // The empty statement is *not* a node: `empty_statement`
            // (`typescript.abnf:248`) accepts the `;` token with no rule node of
            // its own, so the item stays a `STATEMENT` whose only content is that
            // token. This is the one shape that is decided by a token kind on a
            // `STATEMENT` node.
            STATEMENT => {
                if structural_tokens(node).any(|token| token.kind() == EMPTY_STATEMENT) {
                    StatementShape::Empty
                } else {
                    StatementShape::Other
                }
            }
            _ => return None,
        };
        Some(shape)
    }
}

// ------------------------------------------------------------------------ if

/// `if (test) consequent [else alternate]`.
///
/// Layout (`if_statement`, `typescript.abnf:234`): `IF_KW`,
/// `PARENTHESIZED_EXPRESSION`, `STATEMENT`, `[ELSE_CLAUSE]`.
#[derive(Debug, Clone)]
pub struct IfStatement {
    node: SyntaxNode,
}

impl IfStatement {
    fn new(node: SyntaxNode) -> IfStatement {
        IfStatement { node }
    }

    /// The condition inside the parentheses.
    ///
    /// `None` when the parentheses hold a **comma sequence** (`if (a, b)`), which
    /// the grammar writes as a `SEQUENCE_EXPRESSION` node rather than an
    /// `EXPRESSION`; [`Expr`] is the type of "one expression", and inventing a
    /// pseudo-expression for that shape would be the guess this layer avoids.
    pub fn test(&self) -> Option<Expr> {
        parenthesized_expression(&self.node)
    }

    /// The `then` branch. A block answers `StatementShape::Block` when asked for
    /// its own shape.
    pub fn consequent(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }

    /// The `else` branch, `else if (…)` included: the `ELSE_CLAUSE`'s inner
    /// `STATEMENT`, unwrapped to whatever rule it holds.
    pub fn alternate(&self) -> Option<Item> {
        let clause = child_of_kind(&self.node, &[SyntaxKind::ELSE_CLAUSE])?;
        child_of_kind(&clause, &[SyntaxKind::STATEMENT]).map(statement_item)
    }
}

// ----------------------------------------------------------------------- for

/// The `init` clause of a C-style `for`.
#[derive(Debug, Clone)]
pub enum ForInit {
    /// `for (let i = 0; …)`: the grammar puts a whole declaration there.
    Declaration(Item),
    /// `for (i = 0; …)`: an expression clause.
    Expression(Expr),
}

/// `for (init; test; update) body`.
///
/// Layout (`for_statement`, `typescript.abnf:236`): `FOR_KW`, `L_PAREN`, `init`,
/// `test`, `[update]`, `R_PAREN`, `STATEMENT`. The three clauses are separated by
/// the `;` tokens, and **a declaration clause carries its own `;`** (it is inside
/// the declaration), so the split is done by consuming separators rather than by
/// counting children — see [`ForStatement::clauses`].
#[derive(Debug, Clone)]
pub struct ForStatement {
    node: SyntaxNode,
}

impl ForStatement {
    fn new(node: SyntaxNode) -> ForStatement {
        ForStatement { node }
    }

    /// The three clause payload nodes in order: `init`, `test`, `update`. A
    /// declaration clause is the declaration node, an expression clause is its
    /// `_EXPRESSIONS` node, and an omitted clause (or an `empty_statement` `;`)
    /// is `None`.
    fn clauses(&self) -> [Option<SyntaxNode>; 3] {
        let mut clauses: [Option<SyntaxNode>; 3] = [None, None, None];
        let mut index = 0usize;
        for element in self.node.children_with_tokens() {
            match element {
                rowan::NodeOrToken::Token(token) => {
                    if token.kind().is_trivia() {
                        continue;
                    }
                    match token.kind() {
                        // `empty_statement` in a clause slot: the `;` *is* the
                        // whole clause (`typescript.abnf:248`).
                        SyntaxKind::EMPTY_STATEMENT => index = (index + 1).min(2),
                        SyntaxKind::R_PAREN => break,
                        // The `;` that ends an expression clause is a bare
                        // `semicolon` token here, not a `_SEMICOLON` node.
                        SyntaxKind::SEMICOLON => index = (index + 1).min(2),
                        _ => {}
                    }
                }
                rowan::NodeOrToken::Node(child) => {
                    if child.kind().is_trivia() {
                        continue;
                    }
                    match child.kind() {
                        SyntaxKind::STATEMENT => break,
                        SyntaxKind::LEXICAL_DECLARATION | SyntaxKind::VARIABLE_DECLARATION => {
                            if index == 0 {
                                clauses[0] = Some(child);
                                // Its `;` is inside the declaration.
                                index = 1;
                            }
                        }
                        SyntaxKind::_EXPRESSIONS => {
                            clauses[index] = Some(child);
                        }
                        // `_expressions _ semicolon`, when the `;` came wrapped.
                        SyntaxKind::_SEMICOLON => index = (index + 1).min(2),
                        _ => {}
                    }
                }
            }
        }
        clauses
    }

    /// The `init` clause: a declaration or an expression.
    pub fn init(&self) -> Option<ForInit> {
        match self.clauses()[0].take()? {
            node if matches!(
                node.kind(),
                SyntaxKind::LEXICAL_DECLARATION | SyntaxKind::VARIABLE_DECLARATION
            ) =>
            {
                Some(ForInit::Declaration(Item::new(unwrap_node(&node))))
            }
            node => expression_in(&node).map(ForInit::Expression),
        }
    }

    /// The `test` clause — the condition.
    pub fn test(&self) -> Option<Expr> {
        expression_in(&self.clauses()[1].take()?)
    }

    /// The `update` clause.
    pub fn update(&self) -> Option<Expr> {
        expression_in(&self.clauses()[2].take()?)
    }

    /// The loop body.
    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }
}

/// Which keyword a `for … in / of` loop uses. Two variants, because `in` and `of`
/// are two different iterations (property keys vs values) — the distinction the
/// S7 fact table had to read off the raw token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForInOf {
    /// `for (x in y)`
    In,
    /// `for (x of y)` / `for await (x of y)`
    Of,
}

/// The left-hand side of a `for … in / of`.
///
/// The grammar has **two spellings** for it (`for_in_statement`,
/// `typescript.abnf:237`): a binding written inline (`let`/`const`/`var` keyword,
/// a name, an optional initialiser — tokens of `_FOR_HEADER`, *not* a
/// declaration node), or a target expression.
#[derive(Debug, Clone)]
pub enum ForInTarget {
    /// `for (const k of …)`: the keyword is a token of `_FOR_HEADER`.
    Binding {
        kind: VarKind,
        /// The bound name. `None` for a destructuring pattern
        /// (`for (const {a} of …)`), which is a pattern rather than a name.
        name: Option<String>,
        initializer: Option<Expr>,
        /// The binding identifier **token's** range (`k`) — the range `oxc` puts on the one
        /// `VariableDeclarator` of a for-in declaration, and the range
        /// [`aim::VariableDeclarator.span`](crate::aim::node::VariableDeclarator) stores.
        /// `None` for a destructuring binding, which has no name token.
        name_span: Option<(usize, usize)>,
        /// The **declaration clause's** range — the keyword through the name (`const k`) —
        /// which is what `oxc`'s `VariableDeclaration.span` covers in this position and what
        /// `aim::VariableDeclaration.span` stores. `None` for a destructuring binding.
        declaration_span: Option<(usize, usize)>,
    },
    /// `for (o.key of …)`: an expression target.
    Expression(Expr),
}

/// `for (left in|of right) body` / `for await (left of right) body`.
///
/// Layout: `FOR_KW`, `[AWAIT_KW]`, `_FOR_HEADER`, `STATEMENT`; the header holds
/// `L_PAREN`, the left side, the `IN_KW`/`OF_KW`, the right side, `R_PAREN`.
#[derive(Debug, Clone)]
pub struct ForInStatement {
    node: SyntaxNode,
}

impl ForInStatement {
    fn new(node: SyntaxNode) -> ForInStatement {
        ForInStatement { node }
    }

    fn header(&self) -> Option<SyntaxNode> {
        child_of_kind(&self.node, &[SyntaxKind::_FOR_HEADER])
    }

    /// `in` or `of`, from the keyword's **token kind**.
    pub fn kind(&self) -> Option<ForInOf> {
        let header = self.header()?;
        let found = structural_tokens(&header).find_map(|token| match token.kind() {
            SyntaxKind::IN_KW => Some(ForInOf::In),
            SyntaxKind::OF_KW => Some(ForInOf::Of),
            _ => None,
        });
        found
    }

    /// `true` for `for await (…)`.
    pub fn is_await(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::AWAIT_KW)
    }

    /// The left-hand side, in whichever of the two spellings the source used.
    pub fn target(&self) -> Option<ForInTarget> {
        let header = self.header()?;
        // The declaration spelling: the keyword is a token of the header, and the
        // name follows it.
        let declaration = structural_tokens(&header).find_map(|token| match token.kind() {
            SyntaxKind::LET_KW => Some(VarKind::Let),
            SyntaxKind::CONST_KW => Some(VarKind::Const),
            SyntaxKind::VAR_KW => Some(VarKind::Var),
            _ => None,
        });
        if let Some(kind) = declaration {
            // The keyword token and the name token are both **direct** tokens of the header
            // (`for_in_statement = … l_paren _ _for_header …`), so their ranges are each
            // token's own text range — the same two ranges `oxc` gives the
            // `VariableDeclaration` and its single `VariableDeclarator`.
            let keyword = structural_tokens(&header).find(|token| {
                matches!(
                    token.kind(),
                    SyntaxKind::LET_KW | SyntaxKind::CONST_KW | SyntaxKind::VAR_KW
                )
            });
            let identifier =
                structural_tokens(&header).find(|token| token.kind() == SyntaxKind::IDENTIFIER);
            let name = identifier.as_ref().map(|token| token.text().to_owned());
            let name_span = identifier.as_ref().map(|token| {
                (
                    u32::from(token.text_range().start()) as usize,
                    u32::from(token.text_range().end()) as usize,
                )
            });
            let declaration_span = match (&keyword, &identifier) {
                (Some(keyword), Some(identifier)) => Some((
                    u32::from(keyword.text_range().start()) as usize,
                    u32::from(identifier.text_range().end()) as usize,
                )),
                _ => None,
            };
            let initializer = child_of_kind(&header, &[SyntaxKind::_INITIALIZER])
                .and_then(|node| expression_in(&node));
            return Some(ForInTarget::Binding {
                kind,
                name,
                initializer,
                name_span,
                declaration_span,
            });
        }
        // The expression spelling: `(parenthesized_expression / _lhs_expression)`
        // sits in front of the `in` / `of` keyword.
        for child in structural_children(&header) {
            match child.kind() {
                SyntaxKind::PARENTHESIZED_EXPRESSION | SyntaxKind::_LHS_EXPRESSION => {
                    if let Some(expression) = expression_in(&child) {
                        return Some(ForInTarget::Expression(expression));
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// The right-hand side — the thing being iterated.
    pub fn iterable(&self) -> Option<Expr> {
        let header = self.header()?;
        expression_in(&child_of_kind(&header, &[SyntaxKind::_EXPRESSIONS])?)
    }

    /// The loop body.
    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }
}

// --------------------------------------------------------------- while / do

/// `while (test) body`.
#[derive(Debug, Clone)]
pub struct WhileStatement {
    node: SyntaxNode,
}

impl WhileStatement {
    fn new(node: SyntaxNode) -> WhileStatement {
        WhileStatement { node }
    }

    pub fn test(&self) -> Option<Expr> {
        parenthesized_expression(&self.node)
    }

    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }
}

/// `do body while (test)`.
///
/// The condition comes **after** the body in this rule
/// (`typescript.abnf:240`), so [`DoWhileStatement::body`] cannot be found by
/// taking "the second child" the way the other loops do — it is the `STATEMENT`
/// child, which is unambiguous because `parenthesized_expression` is the only
/// other node kind in the rule.
#[derive(Debug, Clone)]
pub struct DoWhileStatement {
    node: SyntaxNode,
}

impl DoWhileStatement {
    fn new(node: SyntaxNode) -> DoWhileStatement {
        DoWhileStatement { node }
    }

    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }

    pub fn test(&self) -> Option<Expr> {
        parenthesized_expression(&self.node)
    }
}

// -------------------------------------------------------------------- switch

/// One `case …:` or `default:` clause of a `switch`.
///
/// Layout: `SWITCH_CASE` = `CASE_KW`, `_EXPRESSIONS`, `COLON`, `STATEMENT*`;
/// `SWITCH_DEFAULT` = `DEFAULT_KW`, `COLON`, `STATEMENT*`.
#[derive(Debug, Clone)]
pub struct SwitchClause {
    node: SyntaxNode,
}

impl SwitchClause {
    /// `true` for `default:`.
    pub fn is_default(&self) -> bool {
        self.node.kind() == SyntaxKind::SWITCH_DEFAULT
    }

    /// The clause's test expression: `case 1:` → `1`. `None` for `default:`.
    pub fn test(&self) -> Option<Expr> {
        expression_in(&child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?)
    }

    /// The statements of the clause body, in source order (a `switch` case body
    /// is a statement list, not a block).
    pub fn statements(&self) -> Items {
        items_of(&self.node)
    }

    /// The clause's content range.
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }
}

/// `switch (discriminant) { clauses }`.
#[derive(Debug, Clone)]
pub struct SwitchStatement {
    node: SyntaxNode,
}

impl SwitchStatement {
    fn new(node: SyntaxNode) -> SwitchStatement {
        SwitchStatement { node }
    }

    /// The value being switched on.
    pub fn discriminant(&self) -> Option<Expr> {
        parenthesized_expression(&self.node)
    }

    /// The clauses in source order, `default` included (`is_default`).
    pub fn clauses(&self) -> Vec<SwitchClause> {
        let Some(body) = child_of_kind(&self.node, &[SyntaxKind::SWITCH_BODY]) else {
            return Vec::new();
        };
        structural_children(&body)
            .filter(|child| {
                matches!(
                    child.kind(),
                    SyntaxKind::SWITCH_CASE | SyntaxKind::SWITCH_DEFAULT
                )
            })
            .map(|node| SwitchClause { node })
            .collect()
    }
}

// ----------------------------------------------------------------------- try

/// The `catch (…) { … }` half of a `try`.
#[derive(Debug, Clone)]
pub struct CatchClause {
    node: SyntaxNode,
}

impl CatchClause {
    /// The binding's name (`catch (e)` → `e`). `None` for a destructuring
    /// binding and for `catch { … }` with no binding at all — the two cases are
    /// distinguished by [`CatchClause::has_parameter`].
    pub fn parameter(&self) -> Option<String> {
        structural_tokens(&self.node)
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned())
    }

    /// The caught binding's **token range** — the `IDENTIFIER` span, not the
    /// clause's. `10605079` (`handleCatchClause`) anchors on the parameter name
    /// (`typescript.js:160093`'s `variableDeclaration.getStart()`, golden
    /// `12:12` of `fixtures/unsupported-syntax` while `catch` is at `12:5`), and
    /// before this accessor the clause only exposed the *name text*, so that
    /// anchor was unreachable (C12 GAPS entry for `10605079`).
    pub fn parameter_span(&self) -> Option<(usize, usize)> {
        structural_tokens(&self.node)
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| {
                let range = token.text_range();
                (
                    u32::from(range.start()) as usize,
                    u32::from(range.end()) as usize,
                )
            })
    }

    /// `true` when the clause writes `(…)` at all.
    pub fn has_parameter(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::L_PAREN)
    }

    /// The binding's `: T` type, when the `catch` wrote one (`catch (e: any)`).
    pub fn parameter_type(&self) -> Option<Ty> {
        let annotation = child_of_kind(&self.node, &[SyntaxKind::TYPE_ANNOTATION])?;
        child_of_kind(&annotation, &[SyntaxKind::TYPE]).and_then(|node| Ty::new(&node))
    }

    /// The `catch` block.
    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT_BLOCK]).map(statement_item)
    }

    /// The clause's content range — `catch (e) { … }`, head to closing brace.
    ///
    /// `aim::CatchClause.span` is a field, so without this the whole `try`/`catch` shape had
    /// to stay outside the slice on both bases (`ETS2AIM-P3B.md` §4).
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }
}

/// `try { … } [catch (…) { … }] [finally { … }]`.
#[derive(Debug, Clone)]
pub struct TryStatement {
    node: SyntaxNode,
}

impl TryStatement {
    fn new(node: SyntaxNode) -> TryStatement {
        TryStatement { node }
    }

    /// The `try` block.
    pub fn block(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT_BLOCK]).map(statement_item)
    }

    /// The `catch` clause, when there is one.
    pub fn handler(&self) -> Option<CatchClause> {
        child_of_kind(&self.node, &[SyntaxKind::CATCH_CLAUSE]).map(|node| CatchClause { node })
    }

    /// The `finally` block, when there is one.
    pub fn finalizer(&self) -> Option<Item> {
        let clause = child_of_kind(&self.node, &[SyntaxKind::FINALLY_CLAUSE])?;
        child_of_kind(&clause, &[SyntaxKind::STATEMENT_BLOCK]).map(statement_item)
    }
}

// ------------------------------------------------------ return / throw jumps

/// `return [argument];`.
#[derive(Debug, Clone)]
pub struct ReturnStatement {
    node: SyntaxNode,
}

impl ReturnStatement {
    fn new(node: SyntaxNode) -> ReturnStatement {
        ReturnStatement { node }
    }

    /// The returned expression. `None` for a bare `return;`.
    ///
    /// The grammar's `_sp` (no-line-terminator) position is what makes `return\nx`
    /// a bare `return` — an S5 fact, and reading it here would duplicate it; this
    /// accessor reports what the tree says.
    pub fn argument(&self) -> Option<Expr> {
        expression_in(&child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?)
    }
}

/// `throw argument;`.
#[derive(Debug, Clone)]
pub struct ThrowStatement {
    node: SyntaxNode,
}

impl ThrowStatement {
    fn new(node: SyntaxNode) -> ThrowStatement {
        ThrowStatement { node }
    }

    /// The thrown expression. The rule requires one (`typescript.abnf:247`), so
    /// `None` here means the tree needed error recovery.
    pub fn argument(&self) -> Option<Expr> {
        expression_in(&child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?)
    }
}

/// `break [label];` / `continue [label];` — one type, because the two rules have
/// the same shape and the same payload (`typescript.abnf:243` / `:244`).
#[derive(Debug, Clone)]
pub struct JumpStatement {
    node: SyntaxNode,
}

impl JumpStatement {
    fn new(node: SyntaxNode) -> JumpStatement {
        JumpStatement { node }
    }

    /// The label, when the jump names one (`break outer`). `None` for the plain
    /// form, and for a label that a line break separated from the keyword — S5's
    /// `_sp` decision, already made by the grammar.
    pub fn label(&self) -> Option<String> {
        // The label is a `STATEMENT_IDENTIFIER` **node** holding the identifier
        // token (`break_statement = break_kw !_idc _sp [ statement_identifier ]`,
        // `typescript.abnf:243`), one level below this node.
        let label = child_of_kind(&self.node, &[SyntaxKind::STATEMENT_IDENTIFIER])?;
        let found = structural_tokens(&label)
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned());
        found
    }

    /// The label's byte range, when there is one.
    pub fn label_span(&self) -> Option<(usize, usize)> {
        let label = child_of_kind(&self.node, &[SyntaxKind::STATEMENT_IDENTIFIER])?;
        Some(content_span(&label))
    }
}

// ------------------------------------------------- block / expression / label

/// A bare `{ … }` statement.
#[derive(Debug, Clone)]
pub struct BlockStatement {
    node: SyntaxNode,
}

impl BlockStatement {
    /// `pub(crate)` since the arrow-body payload (`ast::expr::ArrowBody`) hands
    /// out the same type: `x => { … }` holds a `STATEMENT_BLOCK` that is a block
    /// statement in every respect, and a second block type for it would be a
    /// second truth about the same rule.
    pub(crate) fn new(node: SyntaxNode) -> BlockStatement {
        BlockStatement { node }
    }

    /// The statements inside, in source order.
    ///
    /// The directive prologue is **in** this list (it is a statement list, and
    /// `SyntaxTree::items` counts directives too); [`BlockStatement::directives`]
    /// is the second list, not a filter over this one.
    pub fn items(&self) -> Items {
        items_of(&self.node)
    }

    /// The block's **content** byte range: the `{` through the `}`.
    ///
    /// Same `content_span` contract as [`Item::span`]: the bytes of this range are
    /// [`BlockStatement::text`], and any trivia a rule absorbed past the last real
    /// token is trimmed. `aim::Block.span` is a field of the node, and a
    /// block-bodied arrow was the one block a caller could **hold** (`ArrowParts`
    /// → `ArrowBody::Block`) while having no way to ask for its range —
    /// `ETS2AIM-P3C` §5 G27 measured 21 158 block-bodied arrows against that hole
    /// (20 323 in today's `fixtures/**`, §7).
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }

    /// The byte offset of the block's first token, the `{` — the same relation to
    /// [`BlockStatement::span`] that [`Item::start`] has to [`Item::span`].
    pub fn start(&self) -> usize {
        u32::from(self.node.text_range().start()) as usize
    }

    /// The bytes of [`BlockStatement::span`] (`{ … }`, braces included).
    pub fn text(&self) -> String {
        content_text(&self.node)
    }

    /// The block's **directive prologue** — the leading run of `"use strict";`
    /// statements, split out of [`BlockStatement::items`] the way `oxc` splits
    /// `FunctionBody::directives` from `FunctionBody::statements` and the way
    /// [`SyntaxTree::directives`] splits a file's prologue from
    /// [`SyntaxTree::body`].
    ///
    /// `aim::Block.directives` is a `Vec<String>` filled from
    /// `FunctionBody::directives` on the production path
    /// (`aim/frontend/statement.rs:190-200`), and a block-bodied arrow's body is a
    /// `STATEMENT_BLOCK`, not an `oxc` `FunctionBody` — so until this accessor
    /// existed a consumer had the block but not its prologue, and both bases
    /// refused such an arrow (`typed_input.rs:398`, `oxc_input.rs:719`).
    ///
    /// The answers are `Directive`s — the same type [`SyntaxTree::directives`]
    /// hands out, so "which string, which bytes, which range" is answered one way
    /// at both levels: `text()` is the statement, `span()` its range, `value()` the
    /// cooked string and `raw()` the spelling — `aim::Block.directives` holds the
    /// spelling.
    ///
    /// The run stops at the first statement that is not exactly one string
    /// literal ([`directives_of`]'s rule, which is ECMAScript's).
    pub fn directives(&self) -> Directives {
        directives_of(&self.node)
    }
}

/// `expr;`.
#[derive(Debug, Clone)]
pub struct ExpressionStatement {
    node: SyntaxNode,
}

impl ExpressionStatement {
    fn new(node: SyntaxNode) -> ExpressionStatement {
        ExpressionStatement { node }
    }

    /// The expression. `None` for a comma sequence (`a(), b()`) at statement
    /// level, for the same reason as [`IfStatement::test`].
    pub fn expression(&self) -> Option<Expr> {
        expression_in(&child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?)
    }

    /// The statement's **leftmost operand** -- the expression a chain reader has to
    /// look at.
    ///
    /// [`expression`](ExpressionStatement::expression) answers "this statement
    /// writes exactly one expression" and refuses `f(), g()`, whose operands the
    /// grammar puts in a `SEQUENCE_EXPRESSION` node. A construction without a block
    /// (`ReusableChild().reuseId('a')`) is an expression statement, and asking it
    /// for its chain must not depend on the statement being a single expression, so
    /// this answers the first operand in both spellings: the expression itself, or
    /// the sequence's first child operand.
    pub fn first_expression(&self) -> Option<Expr> {
        let expressions = child_of_kind(&self.node, &[SyntaxKind::_EXPRESSIONS])?;
        if let Some(expression) = child_of_kind(&expressions, &[SyntaxKind::EXPRESSION]) {
            return Expr::new(&expression);
        }
        let sequence = child_of_kind(&expressions, &[SyntaxKind::SEQUENCE_EXPRESSION])?;
        child_of_kind(&sequence, &[SyntaxKind::EXPRESSION]).and_then(|node| Expr::new(&node))
    }
}

// -------------------------------------------------- builder / extend-attribute

/// One link of an ArkUI **attribute chain**: `.reuseId('a')`.
///
/// One link type for both ArkTS statement rules that carry a chain -- a
/// [`BuilderStatement`]'s `Column().width(1) { … }.reuseId('r')` and an
/// [`ExtendAttributeStatement`]'s `@Extend` block (`.fontSize(20)`) -- because the
/// grammar spells both as `dot _ property_identifier _ arguments`
/// (`typescript.abnf:1314` / `:1324`).
#[derive(Debug, Clone)]
pub struct BuilderAttribute {
    name: String,
    /// The `ARGUMENTS` node's direct `EXPRESSION` / `SPREAD_ELEMENT` children.
    /// `foo()` is 0.
    argument_count: usize,
    /// The link's argument expressions, in source order. A spread is not an [`Expr`], the
    /// same limit [`BuilderStatement::arguments`] states; [`argument_count`] is what counts it.
    arguments: Vec<Expr>,
    /// From the `.` to the end of its `arguments`.
    span: (usize, usize),
}

impl BuilderAttribute {
    /// The attribute's name (`reuseId`).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How many arguments the link writes. `reuse({ … })` is 1, `reuseId()` is 0,
    /// and a spread (`x(...xs)`) is 1: a spread element is one argument to the
    /// callee even though it is not an [`Expr`] ([`Expr::call_arguments`] skips it
    /// by design, which is why this counts off the node).
    pub fn argument_count(&self) -> usize {
        self.argument_count
    }

    /// `true` when the link writes at least one argument -- rule #30's own guard
    /// (`0 < e.arguments.length`).
    pub fn has_argument(&self) -> bool {
        self.argument_count > 0
    }

    /// The link's argument expressions, in source order (spreads excluded -- see
    /// [`Self::argument_count`]).
    pub fn arguments(&self) -> Vec<Expr> {
        self.arguments.clone()
    }

    /// The link's byte range: the `.` through the end of its `arguments`.
    pub fn span(&self) -> (usize, usize) {
        self.span
    }
}

/// `builder_statement` -- ArkUI's declarative child construction
/// (`typescript.abnf:1314`).
///
/// ```text
/// builder_statement = identifier _ arguments _
///                     *( _ ( dot _ property_identifier _ arguments ) ) _
///                     builder_block _
///                     *( _ ( dot _ property_identifier _ arguments ) )
/// ```
///
/// Four payloads, one accessor each: the
/// [`name`](BuilderStatement::name), the [`arguments`](BuilderStatement::arguments)
/// and their [`count`](BuilderStatement::argument_count), the
/// [`block`](BuilderStatement::block) it opens, and the
/// [`attributes`](BuilderStatement::attributes) written before and after that
/// block. The chain sits in **two places** around the block and
/// [`attributes`](BuilderStatement::attributes) merges both segments back into
/// source order, so "does this child carry `.reuseId(…)`?" is one question.
///
/// A construction **without** a block (`ReusableChild().reuseId('a')`) is a
/// different rule: the grammar writes it as an `expression_statement` whose
/// expression is a call chain, so [`Item::statement_shape`] answers
/// [`StatementShape::Expression`] and there is no builder block to ask for --
/// [`ExpressionStatement::first_expression`] is the accessor for that spelling.
#[derive(Debug, Clone)]
pub struct BuilderStatement {
    node: SyntaxNode,
}

impl BuilderStatement {
    fn new(node: SyntaxNode) -> BuilderStatement {
        BuilderStatement { node }
    }

    /// The component's name -- the `identifier` token in front of the
    /// construction's own `arguments` (`Column`, `ReusableChild`).
    ///
    /// `None` only for a node the grammar cannot produce: the rule's first element
    /// *is* that identifier.
    pub fn name(&self) -> Option<String> {
        Self::name_token(&self.node).map(|token| token.text().to_owned())
    }

    /// The name token's byte range -- the anchor the reference reports a violation
    /// at (`call.start`, the child's own `getStart()`).
    ///
    /// A node without the identifier (unreachable through the grammar) answers its
    /// own content range rather than a made-up zero-width one.
    pub fn span(&self) -> (usize, usize) {
        match Self::name_token(&self.node) {
            Some(token) => (
                usize::from(token.text_range().start()),
                usize::from(token.text_range().end()),
            ),
            None => content_span(&self.node),
        }
    }

    /// The construction's **own** arguments (`Column('x', 1)`), in source order.
    ///
    /// A spread element (`Column(...xs)`) is skipped: it is not an [`Expr`], the
    /// same decision [`Expr::call_arguments`] makes.
    /// [`argument_count`](BuilderStatement::argument_count) is the accessor that
    /// counts it.
    pub fn arguments(&self) -> Vec<Expr> {
        match child_of_kind(&self.node, &[SyntaxKind::ARGUMENTS]) {
            Some(arguments) => arguments_of(&arguments),
            None => Vec::new(),
        }
    }

    /// How many arguments the construction writes. `Column()` is 0, `Column('x')`
    /// is 1, `Column(...xs)` is 1.
    pub fn argument_count(&self) -> usize {
        match child_of_kind(&self.node, &[SyntaxKind::ARGUMENTS]) {
            Some(arguments) => argument_count_of(&arguments),
            None => 0,
        }
    }

    /// The `{ … }` the construction opens.
    ///
    /// `None` only for a node the grammar cannot produce: `builder_statement`
    /// requires its `builder_block`, so a child written **without** a block is not
    /// this rule at all -- it is the expression spelling (see the type docs).
    pub fn block(&self) -> Option<BuilderBlock> {
        child_of_kind(&self.node, &[SyntaxKind::BUILDER_BLOCK]).map(|node| BuilderBlock { node })
    }

    /// The attribute chain, **in source order**: the links before the block first,
    /// then the ones after it (`Column().width(1) { … }.reuseId('r')`).
    pub fn attributes(&self) -> Vec<BuilderAttribute> {
        attribute_chain_of(&self.node)
    }

    /// The first link with that name, arguments and all.
    pub fn attribute(&self, name: &str) -> Option<BuilderAttribute> {
        self.attributes()
            .into_iter()
            .find(|attribute| attribute.name == name)
    }

    /// `true` when the chain carries that attribute at all.
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attribute(name).is_some()
    }

    /// The `identifier` **token** of the rule's first element (`property_identifier`
    /// is a different kind and sits later in the chain, so the first one found is
    /// the component's name).
    fn name_token(node: &SyntaxNode) -> Option<SyntaxToken> {
        structural_tokens(node).find(|token| token.kind() == SyntaxKind::IDENTIFIER)
    }
}

/// `builder_block` -- the `{ … }` a [`BuilderStatement`] opens
/// (`typescript.abnf:1318`).
#[derive(Debug, Clone)]
pub struct BuilderBlock {
    node: SyntaxNode,
}

impl BuilderBlock {
    /// The block's direct statements, in source order. A nested child component is
    /// one of these, not part of the parent's own chain.
    pub fn statements(&self) -> Items {
        items_of(&self.node)
    }

    /// How many direct statements the block holds.
    pub fn len(&self) -> usize {
        self.statements().count()
    }

    /// `true` for an empty block (`Column() {}`).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The block's byte range, the braces included.
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }
}

/// `extend_attribute_statement` -- the attribute chain an **`@Extend`** function
/// writes in its block (`typescript.abnf:1324`).
///
/// ```text
/// extend_attribute_statement = +( _ ( dot _ property_identifier _ arguments ) ) _ _semicolon
/// ```
///
/// The statement's whole content is a chain (`.fontSize(20)`), so its links are the
/// same [`BuilderAttribute`]s a [`BuilderStatement`] reports -- one reader answers
/// both rules, which is what makes an `@Extend` block's attribute assignment
/// reachable from the facade instead of only from its L0 node.
#[derive(Debug, Clone)]
pub struct ExtendAttributeStatement {
    node: SyntaxNode,
}

impl ExtendAttributeStatement {
    fn new(node: SyntaxNode) -> ExtendAttributeStatement {
        ExtendAttributeStatement { node }
    }

    /// The chain, in source order.
    pub fn attributes(&self) -> Vec<BuilderAttribute> {
        attribute_chain_of(&self.node)
    }

    /// The first link with that name, arguments and all.
    pub fn attribute(&self, name: &str) -> Option<BuilderAttribute> {
        self.attributes()
            .into_iter()
            .find(|attribute| attribute.name == name)
    }

    /// `true` when the chain carries that attribute at all.
    pub fn has_attribute(&self, name: &str) -> bool {
        self.attribute(name).is_some()
    }

    /// The statement's byte range, the trailing `;` included.
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }
}

impl SyntaxTree {
    /// Every statement in the file, **nested ones included**, in source order.
    ///
    /// [`SyntaxTree::items`] is the top-level list; this is the whole tree's. Every
    /// statement rule is wrapped in exactly one `STATEMENT` node by the grammar's
    /// `statement` production (`typescript.abnf:405`), so the walk is one kind
    /// filter with no per-rule arm -- a new statement rule shows up here instead of
    /// disappearing.
    ///
    /// The payload is read off the [`StatementShape`] the caller gets from
    /// [`Item::statement_shape`]; this method only says where the statements are.
    pub fn statement_items(&self) -> Vec<Item> {
        self.root_node()
            .descendants()
            .filter(|node| node.kind() == SyntaxKind::STATEMENT)
            .map(|node| Item::new(unwrap_node(&node)))
            .collect()
    }
}

/// Read the `( dot _ property_identifier _ arguments )` links from a node's
/// **direct** children, in source order.
///
/// **Two kinds of child in one stream**: `dot` is a token ([`SyntaxKind::DOT`]),
/// while `property_identifier` is a **node** wrapping an `identifier` token
/// (`decl_ast_node!(PropertyIdentifier, PROPERTY_IDENTIFIER)`). A walk that only
/// looks at tokens drops every link -- measured on the corpus as
/// `2714 builder statement(s) / 0 attribute(s)` before this was handled.
///
/// One reader serves both rules: `builder_statement` and
/// `extend_attribute_statement` spell a link the same way, so neither carries its
/// own copy.
fn attribute_chain_of(node: &SyntaxNode) -> Vec<BuilderAttribute> {
    let mut attributes: Vec<BuilderAttribute> = Vec::new();
    // The link whose `.` has been seen but whose `arguments` has not: a link is
    // only complete when both are in hand.
    let mut open: Option<(String, usize)> = None;
    for child in node.children_with_tokens() {
        match child.kind() {
            SyntaxKind::DOT => {
                open = Some((String::new(), usize::from(child.text_range().start())));
            }
            SyntaxKind::PROPERTY_IDENTIFIER => {
                if let (Some((name, _)), Some(node)) = (open.as_mut(), child.as_node()) {
                    *name = node.text().to_string();
                }
            }
            SyntaxKind::ARGUMENTS => {
                let Some((name, dot)) = open.take() else {
                    // The construction's own `arguments` comes before any `.`.
                    continue;
                };
                let Some(arguments) = child.as_node() else {
                    continue;
                };
                attributes.push(BuilderAttribute {
                    name,
                    argument_count: argument_count_of(arguments),
                    arguments: arguments_of(arguments),
                    span: (dot, usize::from(arguments.text_range().end())),
                });
            }
            _ => {}
        }
    }
    attributes
}

/// `label: body`.
#[derive(Debug, Clone)]
pub struct LabeledStatement {
    node: SyntaxNode,
}

impl LabeledStatement {
    fn new(node: SyntaxNode) -> LabeledStatement {
        LabeledStatement { node }
    }

    /// The label's name.
    pub fn label(&self) -> Option<String> {
        let label = child_of_kind(&self.node, &[SyntaxKind::STATEMENT_IDENTIFIER])?;
        let found = structural_tokens(&label)
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned());
        found
    }

    /// The labelled statement.
    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }
}

/// `with (object) body`.
#[derive(Debug, Clone)]
pub struct WithStatement {
    node: SyntaxNode,
}

impl WithStatement {
    fn new(node: SyntaxNode) -> WithStatement {
        WithStatement { node }
    }

    /// The object expression in the parentheses.
    pub fn object(&self) -> Option<Expr> {
        parenthesized_expression(&self.node)
    }

    pub fn body(&self) -> Option<Item> {
        child_of_kind(&self.node, &[SyntaxKind::STATEMENT]).map(statement_item)
    }
}

// -------------------------------------------------------------- import / export

/// One `{ … }` member of an `import` clause: `a`, `b as c`, `type d`, `typeof e`.
///
/// Layout (`import_specifier`, `typescript.abnf:223`): `[TYPE_KW|TYPEOF_KW]`,
/// then either `_MODULE_EXPORT_NAME AS_KW _IMPORT_IDENTIFIER` or
/// `_IMPORT_IDENTIFIER`. The two names are **different questions** — `b as c`
/// imports the module's `b` as this file's `c` — and before this type the facade
/// answered neither.
#[derive(Debug, Clone)]
pub struct ImportSpecifier {
    node: SyntaxNode,
}

impl ImportSpecifier {
    /// The name **as the module writes it**: `b` in `b as c`, `a` in `a`.
    pub fn imported(&self) -> Option<String> {
        child_of_kind(&self.node, &[SyntaxKind::_MODULE_EXPORT_NAME])
            .and_then(|node| module_export_name(&node))
            .or_else(|| self.local())
    }

    /// The name **this file binds**: `c` in `b as c`, `a` in `a`.
    pub fn local(&self) -> Option<String> {
        let local = child_of_kind(&self.node, &[SyntaxKind::_IMPORT_IDENTIFIER])?;
        let local = unwrap_node(&local);
        let found = structural_tokens(&local)
            .next()
            .map(|token| token.text().to_owned());
        found
    }

    /// `true` when the source wrote `as`.
    pub fn is_renamed(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::AS_KW)
    }

    /// `import { type a }` — this specifier is a type-only import.
    pub fn is_type_only(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::TYPE_KW)
    }

    /// `import { typeof a }` — a type-only import of a value's type.
    pub fn is_typeof(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::TYPEOF_KW)
    }

    /// The specifier's content range.
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }
}

/// One `{ … }` member of an `export` clause: `h`, `i as j`, `type k`.
///
/// Layout (`export_specifier`, `typescript.abnf:214`): `[TYPE_KW|TYPEOF_KW]`,
/// `_MODULE_EXPORT_NAME`, `[AS_KW _MODULE_EXPORT_NAME]`.
#[derive(Debug, Clone)]
pub struct ExportSpecifier {
    node: SyntaxNode,
}

impl ExportSpecifier {
    /// The name this file exports **from**: `i` in `i as j`, `h` in `h`.
    pub fn local(&self) -> Option<String> {
        let mut names = self.names();
        if names.is_empty() {
            return None;
        }
        Some(names.remove(0))
    }

    /// The name the module **publishes**: `j` in `i as j`, `h` in `h`.
    pub fn exported(&self) -> Option<String> {
        let names = self.names();
        names.last().cloned()
    }

    /// `true` when the source wrote `as`.
    pub fn is_renamed(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::AS_KW)
    }

    /// `export { type a }` — this specifier is a type-only export.
    pub fn is_type_only(&self) -> bool {
        structural_tokens(&self.node).any(|token| token.kind() == SyntaxKind::TYPE_KW)
    }

    /// The specifier's content range.
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }

    fn names(&self) -> Vec<String> {
        structural_children(&self.node)
            .filter(|child| child.kind() == SyntaxKind::_MODULE_EXPORT_NAME)
            .filter_map(|node| module_export_name(&node))
            .collect()
    }
}

/// The keyword that introduces an `import`'s attribute clause.
///
/// Two spellings, two token kinds: `with` is the current syntax
/// (`SyntaxKind::WITH_KW`) and `assert` is the older one the corpus still
/// writes (`SyntaxKind::ASSERT_KW`, `fixtures/arkts-import-assertions/`). The
/// facade answers the *kind*, so no caller compares a spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportAttributesKeyword {
    /// `import … with { type: 'json' }`
    With,
    /// `import … assert { type: 'json' }`
    Assert,
}

impl ImportAttributesKeyword {
    /// The spelling, for diagnostics only.
    pub fn symbol(self) -> &'static str {
        match self {
            ImportAttributesKeyword::With => "with",
            ImportAttributesKeyword::Assert => "assert",
        }
    }
}

/// One `key: value` entry of an `import`'s attribute clause.
///
/// Layout (`import_attribute`, `typescript.abnf:224`): the clause is a keyword
/// and an `object`; each entry of that object is a `PAIR`
/// (`_property_name : expression`). `ETS2AIM-P3` §3 G5 measured that the facade
/// could not see the clause at all — not the keyword, not the entries, not even
/// that one was there — which is why the 1136 `import` statements were out of
/// reach.
#[derive(Debug, Clone)]
pub struct ImportAttribute {
    node: SyntaxNode,
}

impl ImportAttribute {
    /// The attribute's name: `type` in `type: 'json'`. A computed key
    /// (`{ [k]: 1 }`) answers its source bytes, exactly as
    /// [`Expr::object_keys`] does for object literals — the tree cannot know the
    /// key's value.
    pub fn key(&self) -> Option<String> {
        let property = child_of_kind(&self.node, &[SyntaxKind::_PROPERTY_NAME])?;
        property_name_text(&property)
    }

    /// The attribute's value expression: `'json'` in `type: 'json'`.
    pub fn value(&self) -> Option<Expr> {
        child_of_kind(&self.node, &[SyntaxKind::EXPRESSION]).and_then(|value| Expr::new(&value))
    }

    /// The entry's content range — the `type: 'json'` bytes.
    pub fn span(&self) -> (usize, usize) {
        content_span(&self.node)
    }
}

impl Item {
    /// The `'…'` module specifier of an `import`, with escapes cooked
    /// (`import 'a\u0041'` → `aA`).
    ///
    /// Three spellings, all answered: `import … from 'x'`, `import 'x'` (a
    /// side-effect import, which has no clause) and `import x = require('x')`.
    pub fn import_source(&self) -> Option<String> {
        if self.kind() != super::ItemKind::Import {
            return None;
        }
        let string = child_of_kind(self.raw_node(), &[SyntaxKind::_FROM_CLAUSE])
            .and_then(|clause| child_of_kind(&clause, &[SyntaxKind::STRING]))
            .or_else(|| {
                child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_REQUIRE_CLAUSE])
                    .and_then(|clause| child_of_kind(&clause, &[SyntaxKind::STRING]))
            })
            .or_else(|| child_of_kind(self.raw_node(), &[SyntaxKind::STRING]))?;
        string_value(&string)
    }

    /// The named imports `import { a, b as c } from 'x'`, in source order; empty
    /// for every other import form.
    pub fn import_specifiers(&self) -> Vec<ImportSpecifier> {
        // `IMPORT_STATEMENT > IMPORT_CLAUSE > NAMED_IMPORTS > IMPORT_SPECIFIER`
        // (`typescript.abnf:219`/`:222`): the `{ … }` list is one level down.
        let Some(clause) = child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_CLAUSE]) else {
            return Vec::new();
        };
        let Some(named) = child_of_kind(&clause, &[SyntaxKind::NAMED_IMPORTS]) else {
            return Vec::new();
        };
        structural_children(&named)
            .filter(|child| child.kind() == SyntaxKind::IMPORT_SPECIFIER)
            .map(|node| ImportSpecifier { node })
            .collect()
    }

    /// The default import's local name: `d` in `import d from 'x'` and in
    /// `import d, { e } from 'x'`.
    pub fn import_default(&self) -> Option<String> {
        let clause = child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_CLAUSE])?;
        let identifier = child_of_kind(&clause, &[SyntaxKind::_IMPORT_IDENTIFIER])?;
        let name = unwrap_node(&identifier);
        let found = structural_tokens(&name)
            .next()
            .map(|token| token.text().to_owned());
        found
    }

    /// The namespace import's local name: `ns` in `import * as ns from 'x'`.
    pub fn import_namespace(&self) -> Option<String> {
        let clause = child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_CLAUSE])?;
        let namespace = child_of_kind(&clause, &[SyntaxKind::NAMESPACE_IMPORT])?;
        let found = structural_tokens(&namespace)
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned());
        found
    }

    /// The name bound by a TypeScript `import x = require('x')`.
    pub fn import_equals(&self) -> Option<String> {
        let clause = child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_REQUIRE_CLAUSE])?;
        let found = structural_tokens(&clause)
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned());
        found
    }

    /// The keyword of an `import`'s attribute clause: `Some(With)` for
    /// `import … with { … }`, `Some(Assert)` for `import … assert { … }`, and
    /// `None` when the statement writes no clause.
    ///
    /// This is the accessor `ETS2AIM-P3` §3 G5 recorded as missing: before it,
    /// "does this import carry attributes" was not answerable from the facade at
    /// all — the clause sat in the tree as an `IMPORT_ATTRIBUTE` node with no
    /// reader.
    pub fn import_attributes_keyword(&self) -> Option<ImportAttributesKeyword> {
        let attribute = child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_ATTRIBUTE])?;
        // The `?` ends the iterator borrow of `attribute` inside this
        // statement, so the answer can be returned without a second binding.
        let keyword = structural_tokens(&attribute)
            .map(|token| token.kind())
            .find(|kind| matches!(kind, SyntaxKind::WITH_KW | SyntaxKind::ASSERT_KW))?;
        Some(match keyword {
            SyntaxKind::ASSERT_KW => ImportAttributesKeyword::Assert,
            _ => ImportAttributesKeyword::With,
        })
    }

    /// The `key: value` entries of an `import`'s attribute clause, in source
    /// order; empty for an import that writes no clause.
    pub fn import_attributes(&self) -> Vec<ImportAttribute> {
        let Some(attribute) = child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_ATTRIBUTE])
        else {
            return Vec::new();
        };
        let Some(object) = child_of_kind(&attribute, &[SyntaxKind::OBJECT]) else {
            return Vec::new();
        };
        structural_children(&object)
            .filter(|child| child.kind() == SyntaxKind::PAIR)
            .map(|node| ImportAttribute { node })
            .collect()
    }

    /// `import type …` / `import typeof …`.
    pub fn is_type_only_import(&self) -> bool {
        self.raw_node().kind() == SyntaxKind::IMPORT_STATEMENT
            && structural_tokens(self.raw_node())
                .any(|token| matches!(token.kind(), SyntaxKind::TYPE_KW | SyntaxKind::TYPEOF_KW))
    }

    /// `import 'x';` — an import with a module specifier and no bindings.
    pub fn is_side_effect_import(&self) -> bool {
        self.kind() == super::ItemKind::Import
            && child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_CLAUSE]).is_none()
            && child_of_kind(self.raw_node(), &[SyntaxKind::IMPORT_REQUIRE_CLAUSE]).is_none()
    }

    /// The `'…'` module specifier of an `export … from 'x'`, with escapes cooked.
    pub fn export_source(&self) -> Option<String> {
        if self.raw_node().kind() != SyntaxKind::EXPORT_STATEMENT {
            return None;
        }
        let clause = child_of_kind(self.raw_node(), &[SyntaxKind::_FROM_CLAUSE])?;
        let string = child_of_kind(&clause, &[SyntaxKind::STRING])?;
        string_value(&string)
    }

    /// The named exports `export { a, b as c } [from 'x']`, in source order.
    pub fn export_specifiers(&self) -> Vec<ExportSpecifier> {
        let Some(clause) = child_of_kind(self.raw_node(), &[SyntaxKind::EXPORT_CLAUSE]) else {
            return Vec::new();
        };
        structural_children(&clause)
            .filter(|child| child.kind() == SyntaxKind::EXPORT_SPECIFIER)
            .map(|node| ExportSpecifier { node })
            .collect()
    }

    /// The re-exported name of `export * as ns from 'x'`.
    pub fn export_namespace(&self) -> Option<String> {
        let namespace = child_of_kind(self.raw_node(), &[SyntaxKind::NAMESPACE_EXPORT])?;
        let name = child_of_kind(&namespace, &[SyntaxKind::_MODULE_EXPORT_NAME])?;
        module_export_name(&name)
    }

    /// `export * from 'x'` — a star re-export **without** an `as` name.
    /// `export * as ns from 'x'` answers `false` (it has an exported name, ask
    /// [`Item::export_namespace`]).
    pub fn is_export_all(&self) -> bool {
        self.raw_node().kind() == SyntaxKind::EXPORT_STATEMENT
            && structural_tokens(self.raw_node()).any(|token| token.kind() == SyntaxKind::STAR)
            && child_of_kind(self.raw_node(), &[SyntaxKind::NAMESPACE_EXPORT]).is_none()
    }

    /// `export default …`, in either spelling (declaration or expression).
    pub fn is_default_export(&self) -> bool {
        self.raw_node().kind() == SyntaxKind::EXPORT_STATEMENT
            && structural_tokens(self.raw_node())
                .any(|token| token.kind() == SyntaxKind::DEFAULT_KW)
    }

    /// `export type { … }`.
    pub fn is_type_only_export(&self) -> bool {
        self.raw_node().kind() == SyntaxKind::EXPORT_STATEMENT
            && structural_tokens(self.raw_node()).any(|token| token.kind() == SyntaxKind::TYPE_KW)
    }

    /// `export = expr` (TypeScript's CommonJS export assignment).
    pub fn export_assignment(&self) -> Option<Expr> {
        if self.raw_node().kind() != SyntaxKind::EXPORT_STATEMENT {
            return None;
        }
        let has_equals =
            structural_tokens(self.raw_node()).any(|token| token.kind() == SyntaxKind::EQ);
        if !has_equals {
            return None;
        }
        // `export = foo`: the `EXPRESSION` is a direct child of the export, so it
        // is wrapped here rather than searched for inside another node.
        child_of_kind(self.raw_node(), &[SyntaxKind::EXPRESSION]).and_then(|node| Expr::new(&node))
    }

    /// The expression of `export default <expression>`: `export default 42` and
    /// `export default class {}` (which the grammar writes as a class
    /// *expression*) both answer here. `None` for `export default function f() {}`,
    /// whose payload is a declaration — ask [`Item::declaration`].
    pub fn default_export_expression(&self) -> Option<Expr> {
        if !self.is_default_export() {
            return None;
        }
        child_of_kind(self.raw_node(), &[SyntaxKind::EXPRESSION]).and_then(|node| Expr::new(&node))
    }

    /// The `export as namespace NS` name (a UMD global declaration).
    pub fn export_as_namespace(&self) -> Option<String> {
        if self.raw_node().kind() != SyntaxKind::EXPORT_STATEMENT {
            return None;
        }
        let has_namespace_kw = structural_tokens(self.raw_node())
            .any(|token| token.kind() == SyntaxKind::NAMESPACE_KW);
        if !has_namespace_kw {
            return None;
        }
        structural_tokens(self.raw_node())
            .find(|token| token.kind() == SyntaxKind::IDENTIFIER)
            .map(|token| token.text().to_owned())
    }
}

// ---------------------------------------------------------------------- shares

/// The `EXPRESSION` inside a payload node (`_EXPRESSIONS`, `_INITIALIZER`,
/// `PARENTHESIZED_EXPRESSION`, …).
fn expression_in(node: &SyntaxNode) -> Option<Expr> {
    child_of_kind(node, &[SyntaxKind::EXPRESSION]).and_then(|inner| Expr::new(&inner))
}

/// The expression of a `( … )` position (`if`, `while`, `switch`, `with`).
fn parenthesized_expression(node: &SyntaxNode) -> Option<Expr> {
    let parenthesized = child_of_kind(node, &[SyntaxKind::PARENTHESIZED_EXPRESSION])?;
    expression_in(&parenthesized)
}

/// The [`Item`] behind a `STATEMENT` wrapper.
fn statement_item(statement: SyntaxNode) -> Item {
    Item::new(unwrap_node(&statement))
}

/// The name of a `_MODULE_EXPORT_NAME`: an identifier, or a string in the
/// `export { "a-b" as c }` form.
fn module_export_name(node: &SyntaxNode) -> Option<String> {
    let name = unwrap_node(node);
    if name.kind() == SyntaxKind::STRING {
        return string_value(&name);
    }
    let found = structural_tokens(&name)
        .next()
        .map(|token| token.text().to_owned());
    found
}

/// The **cooked** value of a `STRING` node. One cooker for both layers — this is
/// the same function `LiteralValue::String` holds
/// (`SYNTAX-FACADE-GAPS` §1.3).
fn string_value(node: &SyntaxNode) -> Option<String> {
    match literal_of(node)? {
        LiteralValue::String(value) => Some(value),
        _ => None,
    }
}
