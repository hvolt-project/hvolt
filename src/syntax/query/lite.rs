//! S8 — the `LiteType` supply on the typed AST (L2).
//!
//! `semantic_types::LiteType` is a *reading of the source*: the name written in an
//! annotation, the kind of a literal, `new C()`. `TYPED-AST-DESIGN` §4.3 pins it as
//! "annotation → 8 variants", a pure function whose output must be **identical**
//! variant for variant when the input moves from the `oxc` AST to the typed AST.
//! This module is that input swap: the same eight variants, decided from the L1
//! facade and the [`Symbols`] table, with no `oxc` type anywhere.
//!
//! ## The variant set, copied decision for decision
//!
//! | variant | read from | here |
//! |---|---|---|
//! | `Primitive` | a literal's kind / a keyword | `NUMBER`, `STRING`, `TEMPLATE_STRING`, `TRUE`/`FALSE`, `NULL`, a predefined-type keyword, or a unary/binary operator's result kind |
//! | `Array { name }` | `T[]`, `Array<T>`, `ReadonlyArray<T>` | the `ARRAY_TYPE` tail, or a `GENERIC_TYPE` whose name is one of the two |
//! | `Tuple` | `[A, B]` | `TUPLE_TYPE` |
//! | `Named { name, args }` | `A`, `A<B>`, `A.B` | a type-reference name plus its `TYPE_ARGUMENTS` count |
//! | `Function` | a function type, `new () => T`, `() => 1`, `function () {}` | `FUNCTION_TYPE` / `CONSTRUCTOR_TYPE` / `ARROW_FUNCTION` / `FUNCTION_EXPRESSION` |
//! | `ObjectLiteral` | `{ a: 1 }` in an expression | `OBJECT` |
//! | `Union` | `A | B` | the `UNION_TYPE` tail |
//! | `Unknown` | everything the source does not say | every other shape |
//!
//! Three of the old decisions are *negative* and are copied as negatives, because a
//! variant-for-variant comparison cannot afford to "improve" them:
//!
//! * `&&`, `||`, `??` are `LogicalExpression` in `oxc`, **not** `BinaryExpression`,
//!   so the old base answers [`LiteType::Unknown`] for them. The S4 restoration
//!   keeps them as `BinaryOp::{LogicalAnd, LogicalOr, Nullish}` in one binary tree,
//!   so the answer here is `Unknown` too — otherwise the swap would change a lint
//!   conclusion while looking like an improvement;
//! * an inline object **type** (`x: { a: number }`) and a literal type are
//!   `Unknown` (the old base matches only the three primitive keywords);
//! * `as` / `satisfies` / `<T>x` answer the **target type's** variant, not the
//!   operand's.
//!
//! ## Spans, not nodes, are the interface
//!
//! A caller switching bases holds `oxc` nodes and `oxc` spans; the typed AST knows
//! neither. Every query here is therefore keyed by `(start, end)` — the same byte
//! range `oxc_span::Span` carries — which is also what makes the S8 parity gate a
//! per-span diff (`tests` below).
//!
//! ## The one field that cannot cross
//!
//! `LiteType::Named { symbol }` holds an `oxc_semantic::SymbolId`. A base that does
//! not build an `oxc` semantic model cannot mint one, so the answers here fill it
//! with `None` and answer the same question with a **declaration span**
//! ([`LiteTypes::binding_of`]): the two are interchangeable for every consumer in
//! `arkts_linter`, which only asks "is this name bound in this file" and, when it
//! is, reads that declaration. The parity gate compares the two spellings
//! (bound-ness and the declaration span behind it); see the report.

use std::collections::HashMap;

use crate::build::stage::semantic_types::LiteType;
use crate::syntax::ast::{
    BinaryExpression, BinaryOp, Expr, ExprTree, PrefixOp, SyntaxTree, Ty, TyForm, TyTailKind,
};
use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

use super::symbol::{span_of, Declaration, SpanKey, Symbols};

/// One answer: the variant, plus the declaration its `Named` name binds to.
///
/// The old base puts that declaration in `LiteType::Named::symbol` as an `oxc`
/// `SymbolId`; here it is the declaring node's span, which is the part of the
/// `SymbolId` any consumer actually reads.
pub(crate) struct Answer<'a> {
    pub(crate) lite: LiteType<'a>,
    pub(crate) binding: Option<SpanKey>,
}

impl<'a> Answer<'a> {
    fn plain(lite: LiteType<'a>) -> Answer<'a> {
        Answer {
            lite,
            binding: None,
        }
    }
}

/// The `LiteType` supply of one file, on the typed AST.
///
/// The answers are **computed once, for every span the old base can ask about**,
/// and the queries are lookups. Two reasons, and neither is an optimisation:
///
/// * the old base is asked by `oxc` *node*, and its node set is larger than "one
///   node per expression in the typed AST": `a.b` is one `MemberExpression` there
///   but a head plus a suffix tail here, and a hoisted operator operand
///   (`typeof x` inside `typeof x === 'function'`) is a subtree of the S4
///   restoration with no single typed-AST node of its own. The spans of those
///   answers only exist after [`Expr::tree`] has folded the chain, so they are
///   enumerated from the restored tree;
/// * the depth counter (`SYMBOL_DEPTH`) is per query in the old base — a query
///   always starts at 0 — so every answer can be computed as a top-level query,
///   which is exactly what the table holds.
pub(crate) struct LiteTypes<'a> {
    /// The text every name is sliced out of. `LiteType` borrows it exactly as the
    /// `oxc` base borrows the same text through its `Atom`s.
    source: &'a str,
    /// Expression spans → the node that carries them (the recursive reads need it).
    expressions: HashMap<SpanKey, SyntaxNode>,
    /// Type spans → the node that carries them.
    types: HashMap<SpanKey, SyntaxNode>,
    /// Expression span → its answer.
    expression_answers: HashMap<SpanKey, (LiteType<'a>, Option<SpanKey>)>,
    /// Type span → its answer.
    type_answers: HashMap<SpanKey, (LiteType<'a>, Option<SpanKey>)>,
    symbols: Symbols,
}

impl<'a> LiteTypes<'a> {
    /// Read one file: parse it, index its expression and type carriers, build the
    /// symbol table.
    ///
    /// The error is the parse error's text; a file the grammar cannot place has no
    /// typed AST to read, which is the one case where this base answers nothing at
    /// all (it never answers *wrongly*: a shape it cannot see is `Unknown`).
    pub(crate) fn new(source: &'a str) -> Result<LiteTypes<'a>, String> {
        let tree = SyntaxTree::parse(source).map_err(|error| error.to_string())?;
        let mut expressions = HashMap::new();
        let mut types = HashMap::new();
        index(tree.root_node(), &mut expressions, &mut types);
        let symbols = Symbols::of(&tree);
        let mut lite = LiteTypes {
            source,
            expressions,
            types,
            expression_answers: HashMap::new(),
            type_answers: HashMap::new(),
            symbols,
        };
        lite.fill();
        Ok(lite)
    }

    /// Compute the answer table: every expression carrier, every subtree of every
    /// restored expression chain, and every type node.
    fn fill(&mut self) {
        let mut expressions: Vec<(SpanKey, SyntaxNode)> = self
            .expressions
            .iter()
            .map(|(span, node)| (*span, node.clone()))
            .collect();
        expressions.sort_by_key(|(span, _)| *span);
        let mut types: Vec<(SpanKey, SyntaxNode)> = self
            .types
            .iter()
            .map(|(span, node)| (*span, node.clone()))
            .collect();
        types.sort_by_key(|(span, _)| *span);

        let mut expression_answers: Vec<(SpanKey, (LiteType<'a>, Option<SpanKey>))> = Vec::new();
        // Three passes, narrowest answer first: a head / atom, then the whole
        // `EXPRESSION` chain, then the restored tree. The later writer must win,
        // because the same span can be carried by both — `typeof x` is a head of
        // `typeof x === 'y'` *and* the prefix of its chain, and only the chain
        // answer is the one the oxc node at that span stands for.
        for (span, node) in &expressions {
            if node.kind() == SyntaxKind::EXPRESSION {
                continue;
            }
            let answer = self.expression(node, 0);
            expression_answers.push((*span, (answer.lite, answer.binding)));
        }
        for (span, node) in &expressions {
            if node.kind() != SyntaxKind::EXPRESSION {
                continue;
            }
            let answer = self.expression(node, 0);
            expression_answers.push((*span, (answer.lite, answer.binding)));
        }
        // Sized suffixes and hoisted operands: these spans only exist in the
        // restored tree, never in the flat chain.
        for (_, node) in &expressions {
            if node.kind() != SyntaxKind::EXPRESSION {
                continue;
            }
            if let Some(expression) = Expr::new(node) {
                let tree = expression.tree();
                self.collect_tree(&tree, &mut expression_answers);
            }
        }

        let mut type_answers = Vec::new();
        for (span, node) in &types {
            let answer = self.type_node(node, 0);
            type_answers.push((*span, (answer.lite, answer.binding)));
        }

        self.expression_answers = HashMap::with_capacity(expression_answers.len());
        for (span, answer) in expression_answers {
            self.expression_answers.insert(span, answer);
        }
        self.type_answers = HashMap::with_capacity(type_answers.len());
        for (span, answer) in type_answers {
            self.type_answers.entry(span).or_insert(answer);
        }
    }

    /// Record one restored subtree and everything below it.
    fn collect_tree(
        &self,
        tree: &ExprTree,
        out: &mut Vec<(SpanKey, (LiteType<'a>, Option<SpanKey>))>,
    ) {
        let (answer, children) = self.answer_and_children(tree, 0);
        out.push((bounds(tree), (answer.lite, answer.binding)));
        if let Some(children) = children {
            for child in children {
                self.collect_tree(child, out);
            }
        }
    }

    /// What the source says an expression's type is — the `lite_type_of` reading.
    pub(crate) fn lite_type_of(&self, span: SpanKey) -> Option<Answer<'a>> {
        let (lite, binding) = self.expression_answers.get(&span)?;
        Some(Answer {
            lite: lite.clone(),
            binding: *binding,
        })
    }

    /// What the source says a **type node** is — the `type_lite` reading.
    pub(crate) fn type_lite(&self, span: SpanKey) -> Option<Answer<'a>> {
        let (lite, binding) = self.type_answers.get(&span)?;
        Some(Answer {
            lite: lite.clone(),
            binding: *binding,
        })
    }

    /// What the source says a **declaration** was declared with — the
    /// `symbol_type` reading, asked by declaring-node span.
    pub(crate) fn symbol_type(&self, declaration: SpanKey) -> Option<Answer<'a>> {
        let declaration = self.symbols.declaration_at(declaration)?;
        Some(self.symbol_type_of(declaration, 0))
    }

    /// The declaration a name occurrence resolves to, as a span.
    pub(crate) fn binding_of(&self, occurrence: SpanKey) -> Option<SpanKey> {
        self.symbols.resolve(occurrence).map(|found| found.span)
    }

    /// How many declarations / occurrences the file has (a census number).
    pub(crate) fn census(&self) -> (usize, usize) {
        (self.symbols.len(), self.symbols.occurrences())
    }

    /// The source this base was built from. A query that enumerates spans has to
    /// read the bytes at a span (to compare a spelling, for instance) and must not
    /// hold a second copy of the file.
    pub(crate) fn source(&self) -> &'a str {
        self.source
    }

    /// Every **type node**'s span, in source order — the enumeration end of the
    /// `type_lite` table.
    ///
    /// A2 #37 / #38 ask "is there a bare `Sendable` in type position", which is
    /// "which of these spans answers `Named("Sendable", args=0)` with no binding",
    /// not "is this particular span that". The table could only be asked the
    /// second way until this accessor existed.
    pub(crate) fn type_spans(&self) -> Vec<SpanKey> {
        let mut spans: Vec<SpanKey> = self.types.keys().copied().collect();
        spans.sort();
        spans
    }

    /// The symbol table this base was built on, for the queries that enumerate
    /// occurrences rather than answer a type (`query::sites`).
    pub(crate) fn symbols(&self) -> &Symbols {
        &self.symbols
    }

    // ------------------------------------------------------------- expressions

    /// An `EXPRESSION` (a chain) or a head / atom node.
    fn expression(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        if node.kind() == SyntaxKind::EXPRESSION {
            return self.chain(node, depth);
        }
        self.atom(node, depth)
    }

    /// One `EXPRESSION`: head plus tails. The restored tree decides the shape —
    /// which is why this goes through [`Expr::tree`] instead of reading the last
    /// tail (`a + b * c` roots at `+`, not at `*`).
    fn chain(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        let expression = match Expr::new(node) {
            Some(expression) => expression,
            None => return Answer::plain(LiteType::Unknown),
        };
        match expression.tree() {
            ExprTree::Atom(atom) => self.atom(atom.raw(), depth),
            ExprTree::Binary(binary) => self.binary(&binary, depth),
            ExprTree::Cast(cast) => {
                let target = child_of_kind(cast.node().raw(), &[SyntaxKind::TYPE]);
                match target {
                    Some(target) => self.type_node(&target, depth),
                    None => Answer::plain(LiteType::Unknown),
                }
            }
            // A prefix keeps the operator's answer; `await` / `yield` are `Unknown`
            // in the old base (they are not `UnaryExpression` there).
            ExprTree::Prefix(prefix) => self.prefix(prefix.operator(), prefix.node().raw(), depth),
            // `AssignmentExpression`, `TernaryExpression`, `SequenceExpression`, a
            // call, a member, a subscript, `x!`, `x++` — every suffix shape is
            // `Unknown` in the old base, which never matches them.
            ExprTree::Suffix(_) | ExprTree::Assign(_) | ExprTree::Ternary(_) => {
                Answer::plain(LiteType::Unknown)
            }
        }
    }

    /// A head / atom node: the unary operators, `new`, and the primaries.
    fn atom(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        let node = unwrap(node);
        match node.kind() {
            SyntaxKind::UNARY_EXPRESSION => {
                let operator = structural_tokens(&node).next().map(|token| token.kind());
                Answer::plain(unary_lite(operator))
            }
            SyntaxKind::TYPE_ASSERTION => {
                let target = child_of_kind(&node, &[SyntaxKind::TYPE_ARGUMENTS])
                    .and_then(|arguments| child_of_kind(&arguments, &[SyntaxKind::TYPE]));
                match target {
                    Some(target) => self.type_node(&target, depth),
                    None => Answer::plain(LiteType::Unknown),
                }
            }
            SyntaxKind::NEW_EXPRESSION => self.new_expression(&node, depth),
            // Everything else is a primary. `unwrap` looks through the wrappers,
            // and `PRIMARY_EXPRESSION` is transparent when its one child is a node,
            // so a string / array / object / arrow / parenthesised head arrives
            // here already unwrapped to that child rather than as the wrapper.
            _ => self.primary(&node, depth),
        }
    }

    /// `new C()`, `new C<A>()` — `Named` when the callee is a bare name.
    fn new_expression(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        let callee = match child_of_kind(node, &[SyntaxKind::PRIMARY_EXPRESSION]) {
            Some(callee) => unwrap(&callee),
            None => return Answer::plain(LiteType::Unknown),
        };
        let name = match identifier_token(&callee) {
            Some(token) => token,
            None => return Answer::plain(LiteType::Unknown),
        };
        let args = child_of_kind(node, &[SyntaxKind::TYPE_ARGUMENTS])
            .map(|arguments| {
                structural_children(&arguments)
                    .filter(|child| child.kind() == SyntaxKind::TYPE)
                    .count()
            })
            .unwrap_or(0);
        self.named(&name, args, depth)
    }

    /// A primary literal / structural atom.
    ///
    /// Two shapes arrive here and both must answer: a `PRIMARY_EXPRESSION` whose
    /// one child is a **token** (`1`, `true`, `null`, `this`), and a primary node
    /// `unwrap` already descended into (`"s"`, `[1]`, `{a: 1}`, `() => 1`, `(x)`).
    fn primary(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        if node.kind() != SyntaxKind::PRIMARY_EXPRESSION {
            return self.primary_shape(node, depth);
        }
        let child = match node.children_with_tokens().find(|child| match child {
            rowan::NodeOrToken::Token(token) => !token.kind().is_trivia(),
            rowan::NodeOrToken::Node(node) => !node.kind().is_trivia(),
        }) {
            Some(child) => child,
            None => return Answer::plain(LiteType::Unknown),
        };
        match child {
            rowan::NodeOrToken::Token(token) => Answer::plain(match token.kind() {
                SyntaxKind::NUMBER => LiteType::Primitive("number"),
                SyntaxKind::TRUE | SyntaxKind::FALSE => LiteType::Primitive("boolean"),
                SyntaxKind::NULL => LiteType::Primitive("null"),
                _ => LiteType::Unknown,
            }),
            rowan::NodeOrToken::Node(inner) => self.primary_shape(&inner, depth),
        }
    }

    /// The node kinds a primary expression can be.
    fn primary_shape(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        match node.kind() {
            SyntaxKind::_IDENTIFIER => self.identifier(node, depth),
            SyntaxKind::STRING | SyntaxKind::TEMPLATE_STRING => {
                Answer::plain(LiteType::Primitive("string"))
            }
            SyntaxKind::ARRAY => Answer::plain(LiteType::Array { name: "Array" }),
            SyntaxKind::OBJECT => Answer::plain(LiteType::ObjectLiteral),
            SyntaxKind::ARROW_FUNCTION
            | SyntaxKind::FUNCTION_EXPRESSION
            | SyntaxKind::GENERATOR_FUNCTION => Answer::plain(LiteType::Function),
            SyntaxKind::PARENTHESIZED_EXPRESSION => {
                match child_of_kind(node, &[SyntaxKind::EXPRESSION]) {
                    Some(inner) => self.chain(&inner, depth),
                    // `(1, 2)` — a sequence, which the old base answers as
                    // `Unknown` (it is not an `Expression` variant it matches).
                    None => Answer::plain(LiteType::Unknown),
                }
            }
            _ => Answer::plain(LiteType::Unknown),
        }
    }

    /// A name: the declaration it resolves to, read as that declaration's type.
    fn identifier(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        let token = match identifier_token(node) {
            Some(token) => token,
            None => return Answer::plain(LiteType::Unknown),
        };
        let Some(declaration) = self.symbols.resolve(span_of_token(&token)) else {
            // An unbound name is an SDK / global name: `Unknown`, never a guess.
            return Answer::plain(LiteType::Unknown);
        };
        self.symbol_type_of(declaration, depth)
    }

    // ----------------------------------------------------------------- symbols

    /// The old `symbol_type_at`: annotation first, initialiser second, then the
    /// declaration's own kind, with the same four-hop bound.
    fn symbol_type_of(&self, declaration: &Declaration, depth: usize) -> Answer<'a> {
        if depth >= SYMBOL_DEPTH {
            return Answer::plain(LiteType::Unknown);
        }
        if let Some(annotation) = declaration.annotation {
            if let Some(node) = self.types.get(&annotation) {
                return self.type_node(node, depth);
            }
        }
        if let Some(initializer) = declaration.initializer {
            if let Some(node) = self.expressions.get(&initializer) {
                return self.expression(node, depth + 1);
            }
        }
        if declaration.function_like() {
            return Answer::plain(LiteType::Function);
        }
        if declaration.class_like() {
            return Answer {
                lite: LiteType::Named {
                    name: declaration.name.clone(),
                    args: 0,
                    symbol: None,
                },
                binding: Some(declaration.span),
            };
        }
        Answer::plain(LiteType::Unknown)
    }

    /// `BinaryExpression` → the operator's result kind.
    fn binary(&self, binary: &BinaryExpression, depth: usize) -> Answer<'a> {
        use BinaryOp::*;
        let lite = match binary.operator() {
            // Comparisons and the two relational operators answer a boolean.
            Lt | Le | Gt | Ge | Eq | StrictEq | Ne | StrictNe | In | InstanceOf => {
                LiteType::Primitive("boolean")
            }
            Add => {
                if self.is_string(binary.left(), depth) || self.is_string(binary.right(), depth) {
                    LiteType::Primitive("string")
                } else {
                    LiteType::Primitive("number")
                }
            }
            // `&&` / `||` / `??` are `LogicalExpression` on the oxc side and are
            // `Unknown` there. See the module docs.
            LogicalAnd | LogicalOr | Nullish => LiteType::Unknown,
            // Every remaining arithmetic / bitwise / shift operator is a number.
            Shr | UShr | Shl | BitAnd | BitXor | BitOr | Sub | Mul | Div | Rem | Exp => {
                LiteType::Primitive("number")
            }
        };
        Answer::plain(lite)
    }

    /// `typeof side === "string"` for the `+` rule. The operand is a **restored
    /// subtree**, not a typed-AST node: `a + b + c`'s right operand is a tail, and
    /// reading it as an atom would answer `Unknown` and lose the concatenation.
    fn is_string(&self, operand: &ExprTree, depth: usize) -> bool {
        matches!(
            self.answer_of(operand, depth + 1).lite,
            LiteType::Primitive("string")
        )
    }

    /// One restored subtree's answer. The one dispatch both the table fill and the
    /// recursive reads go through.
    fn answer_of(&self, tree: &ExprTree, depth: usize) -> Answer<'a> {
        self.answer_and_children(tree, depth).0
    }

    /// One restored subtree's answer and, if it is a literal leaf, its children.
    fn answer_and_children<'t>(
        &self,
        tree: &'t ExprTree,
        depth: usize,
    ) -> (Answer<'a>, Option<Vec<&'t ExprTree>>) {
        match tree {
            ExprTree::Atom(atom) => (self.atom(atom.raw(), depth), None),
            ExprTree::Prefix(prefix) => (
                self.prefix(prefix.operator(), prefix.node().raw(), depth),
                Some(vec![prefix.operand()]),
            ),
            ExprTree::Suffix(suffix) => {
                (Answer::plain(LiteType::Unknown), Some(vec![suffix.base()]))
            }
            ExprTree::Binary(binary) => (
                self.binary(binary, depth),
                Some(vec![binary.left(), binary.right()]),
            ),
            ExprTree::Assign(assignment) => (
                Answer::plain(LiteType::Unknown),
                Some(vec![assignment.left(), assignment.right()]),
            ),
            ExprTree::Ternary(ternary) => (
                Answer::plain(LiteType::Unknown),
                Some(vec![
                    ternary.condition(),
                    ternary.consequence(),
                    ternary.alternative(),
                ]),
            ),
            ExprTree::Cast(cast) => match child_of_kind(cast.node().raw(), &[SyntaxKind::TYPE]) {
                Some(target) => (self.type_node(&target, depth), Some(vec![cast.operand()])),
                None => (Answer::plain(LiteType::Unknown), Some(vec![cast.operand()])),
            },
        }
    }

    /// A unary operator's result kind; `await` / `yield` / `<T>x` are not unary.
    fn prefix(&self, operator: PrefixOp, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        Answer::plain(match operator {
            PrefixOp::Not | PrefixOp::Delete => LiteType::Primitive("boolean"),
            PrefixOp::BitNot | PrefixOp::Neg | PrefixOp::Pos => LiteType::Primitive("number"),
            PrefixOp::TypeOf => LiteType::Primitive("string"),
            PrefixOp::Void => LiteType::Primitive("undefined"),
            // `<T>x` answers the target type; `await` / `yield` answer nothing.
            PrefixOp::TypeAssertion => {
                let target = child_of_kind(node, &[SyntaxKind::TYPE_ARGUMENTS])
                    .and_then(|arguments| child_of_kind(&arguments, &[SyntaxKind::TYPE]));
                return match target {
                    Some(target) => self.type_node(&target, depth),
                    None => Answer::plain(LiteType::Unknown),
                };
            }
            PrefixOp::Await | PrefixOp::Yield | PrefixOp::YieldStar => LiteType::Unknown,
        })
    }

    // ------------------------------------------------------------------- types

    /// A `TYPE` / `_TYPE_HEAD` node, read the way the old base reads a `TSType`.
    fn type_node(&self, node: &SyntaxNode, depth: usize) -> Answer<'a> {
        let ty = match Ty::new(node) {
            Some(ty) => ty,
            None => return Answer::plain(LiteType::Unknown),
        };
        // The tail decides first: `A | B` is a union whatever its head is, and a
        // union / intersection / conditional is the outermost node on both sides.
        let tails = ty.tails();
        if tails.iter().any(|tail| tail.kind() == TyTailKind::Union) {
            return Answer::plain(LiteType::Union);
        }
        if tails.iter().any(|tail| tail.kind() == TyTailKind::Array) {
            return Answer::plain(LiteType::Array { name: "Array" });
        }
        if !tails.is_empty() {
            // `A & B` (`TSIntersectionType`), `A[B]` (`TSIndexedAccessType`),
            // `A extends B ? C : D` (`TSConditionalType`): `Unknown` on both sides.
            return Answer::plain(LiteType::Unknown);
        }
        match ty.form() {
            TyForm::Predefined => {
                let head = ty.head();
                Answer::plain(predefined_lite(head.as_ref().map(|head| head.raw())))
            }
            TyForm::Identifier | TyForm::Generic => {
                let args = ty.type_arguments().len();
                // `bigint` is a **keyword** in TypeScript (`TSBigIntKeyword` →
                // `LiteType::Unknown`) but this grammar has no `bigint_kw` in
                // `predefined_type`, so it arrives as a `TYPE_IDENTIFIER` holding
                // the same spelling. Without this the typed base would answer
                // `Named { "bigint" }` where the old base answers `Unknown` — a
                // divergence caused by the token set, not by the reading. The
                // proper fix is one alternative in `predefined_type`
                // (`grammar/typescript.abnf`), which is out of this batch's write
                // domain. See the S8 report §"算不出来".
                if ty
                    .head()
                    .and_then(|head| type_name_token(head.raw()))
                    .is_some_and(|token| token.text() == "bigint")
                {
                    return Answer::plain(LiteType::Unknown);
                }
                let head = ty.head();
                match head.as_ref().map(|head| head.raw()) {
                    Some(head) => match type_name_token(head) {
                        Some(token) => self.named(&token, args, depth),
                        None => Answer::plain(LiteType::Unknown),
                    },
                    None => Answer::plain(LiteType::Unknown),
                }
            }
            // `Ns.Type`: the old base takes the right-hand segment and gives it no
            // symbol (`entityNameToString3` reads the last segment; the symbol is a
            // member of `Ns`, which it does not model).
            TyForm::Nested => match ty.name() {
                Some(name) => Answer::plain(named_without_symbol(last_segment(&name), 0)),
                None => Answer::plain(LiteType::Unknown),
            },
            TyForm::Tuple => Answer::plain(LiteType::Tuple),
            TyForm::Function | TyForm::Constructor => Answer::plain(LiteType::Function),
            TyForm::Parenthesized => match ty.head() {
                Some(head) => match child_of_kind(head.raw(), &[SyntaxKind::TYPE]) {
                    Some(inner) => self.type_node(&inner, depth),
                    None => Answer::plain(LiteType::Unknown),
                },
                None => Answer::plain(LiteType::Unknown),
            },
            // `Literal`, `TypeQuery`, `Keyof`, `Object`, `TemplateLiteral`,
            // `Readonly`, `Infer`, `This` — every shape the old base's `type_lite`
            // has no arm for, so `Unknown` on both sides.
            _ => {
                // `as const`: oxc models the target as a **type reference whose
                // name is `const`** (`TSTypeReference` over an
                // `IdentifierReference("const")`), so the old base answers
                // `Named { name: "const" }`. This grammar has no `const_type`
                // rule, so the same source is a `PRIMARY_TYPE` holding a
                // `CONST_KW` token — the name is the keyword's text, and the
                // answer is the same one. See the S8 report §"算不出来".
                let head = ty.head();
                let keyword = head
                    .as_ref()
                    .and_then(|head| structural_tokens(head.raw()).next())
                    .filter(|token| token.kind() == SyntaxKind::CONST_KW);
                match keyword {
                    Some(token) => {
                        Answer::plain(named_without_symbol(slice(self.source, &token), 0))
                    }
                    None => Answer::plain(LiteType::Unknown),
                }
            }
        }
    }

    /// A type-reference name with its type-argument count.
    fn named(&self, name: &SyntaxToken, args: usize, _depth: usize) -> Answer<'a> {
        let text = name.text();
        if text == "Array" || text == "ReadonlyArray" {
            return Answer::plain(LiteType::Array {
                name: slice(self.source, name),
            });
        }
        Answer {
            lite: LiteType::Named {
                name: text.to_owned(),
                args,
                symbol: None,
            },
            binding: self
                .symbols
                .resolve(span_of_token(name))
                .map(|found| found.span),
        }
    }
}

/// The four hops the old base allows a name chain (`let a = b; const b = c; …`).
const SYMBOL_DEPTH: usize = 4;

fn named_without_symbol(name: &str, args: usize) -> LiteType<'static> {
    // The `Lit` variants borrow `&'a str`; this one borrows nothing.
    LiteType::Named {
        name: name.to_owned(),
        args,
        symbol: None,
    }
}

/// The keyword a `PREDEFINED_TYPE` is, in the old base's three-name vocabulary.
fn predefined_lite(node: Option<&SyntaxNode>) -> LiteType<'static> {
    let Some(node) = node else {
        return LiteType::Unknown;
    };
    let Some(kind) = structural_tokens(node).next().map(|token| token.kind()) else {
        return LiteType::Unknown;
    };
    match kind {
        SyntaxKind::NUMBER_KW => LiteType::Primitive("number"),
        SyntaxKind::STRING_KW => LiteType::Primitive("string"),
        SyntaxKind::BOOLEAN_KW => LiteType::Primitive("boolean"),
        _ => LiteType::Unknown,
    }
}

/// A unary operator token's result kind.
fn unary_lite(kind: Option<SyntaxKind>) -> LiteType<'static> {
    match kind {
        Some(SyntaxKind::PLUS) | Some(SyntaxKind::MINUS) | Some(SyntaxKind::TILDE) => {
            LiteType::Primitive("number")
        }
        Some(SyntaxKind::BANG) | Some(SyntaxKind::DELETE_KW) => LiteType::Primitive("boolean"),
        Some(SyntaxKind::TYPEOF_KW) => LiteType::Primitive("string"),
        Some(SyntaxKind::VOID_KW) => LiteType::Primitive("undefined"),
        _ => LiteType::Unknown,
    }
}

// ----------------------------------------------------------------- the index

/// Index every node that can carry an expression or a type answer.
///
/// `oxc`'s visitor hands out an expression for the head atom of a chain too
/// (`a` in `a + b`), and the typed AST spells that as an `_EXPR_HEAD` with no
/// enclosing `EXPRESSION` of its own — so both are indexed, and a
/// `PRIMARY_EXPRESSION` as well (`new C()`'s callee is one on both sides).
fn index(
    root: &SyntaxNode,
    expressions: &mut HashMap<SpanKey, SyntaxNode>,
    types: &mut HashMap<SpanKey, SyntaxNode>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        let entry = match node.kind() {
            SyntaxKind::EXPRESSION | SyntaxKind::_EXPR_HEAD | SyntaxKind::PRIMARY_EXPRESSION => {
                Some(&mut *expressions)
            }
            SyntaxKind::TYPE | SyntaxKind::_TYPE_HEAD => Some(&mut *types),
            // A literal is an expression on both sides even when the grammar
            // nests it in something that is not an expression: an object
            // literal's key is a `_PROPERTY_NAME` here (`{ a: 1 }` — the `a`),
            // and oxc's visitor reaches the same range as an `Expression`.
            SyntaxKind::STRING
            | SyntaxKind::TEMPLATE_STRING
            | SyntaxKind::ARRAY
            | SyntaxKind::OBJECT
            | SyntaxKind::ARROW_FUNCTION
            | SyntaxKind::FUNCTION_EXPRESSION
            | SyntaxKind::GENERATOR_FUNCTION => Some(&mut *expressions),
            _ => None,
        };
        if let Some(map) = entry {
            // Depth-first, children pushed in reverse so the outermost node with a
            // span is the one that lands there (`EXPRESSION` before its `_EXPR_HEAD`).
            map.entry(span_of(&node)).or_insert_with(|| node.clone());
        }
        let children: Vec<SyntaxNode> = node.children().collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
}

// -------------------------------------------------------------------- helpers

fn structural_children(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + '_ {
    node.children().filter(|child| !child.kind().is_trivia())
}

fn structural_tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + '_ {
    node.children_with_tokens()
        .filter_map(|child| child.into_token())
        .filter(|token| !token.kind().is_trivia())
}

fn child_of_kind(node: &SyntaxNode, kinds: &[SyntaxKind]) -> Option<SyntaxNode> {
    structural_children(node).find(|child| kinds.contains(&child.kind()))
}

/// Look through every transparent wrapper (§ "what transparent means" in
/// `ast/mod.rs`): `_EXPR_HEAD`, `PRIMARY_EXPRESSION`, the ten `*_ALIAS` wrappers.
fn unwrap(node: &SyntaxNode) -> SyntaxNode {
    let mut current = node.clone();
    while let Some(inner) = crate::syntax::ast::transparent_child(&current) {
        current = inner;
    }
    current
}

/// The `IDENTIFIER` / `UNDEFINED` token behind a name node.
fn identifier_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    structural_tokens(node)
        .find(|token| matches!(token.kind(), SyntaxKind::IDENTIFIER | SyntaxKind::UNDEFINED))
}

/// The `TYPE_IDENTIFIER` token a type-reference head is spelled with.
fn type_name_token(head: &SyntaxNode) -> Option<SyntaxToken> {
    match head.kind() {
        SyntaxKind::_TYPE_IDENTIFIER => {
            structural_tokens(head).find(|token| token.kind() == SyntaxKind::TYPE_IDENTIFIER)
        }
        SyntaxKind::GENERIC_TYPE => {
            let inner = structural_children(head).find(|child| {
                matches!(
                    child.kind(),
                    SyntaxKind::_TYPE_IDENTIFIER | SyntaxKind::NESTED_TYPE_IDENTIFIER
                )
            })?;
            match inner.kind() {
                SyntaxKind::NESTED_TYPE_IDENTIFIER => last_type_identifier(&inner),
                _ => structural_tokens(&inner)
                    .find(|token| token.kind() == SyntaxKind::TYPE_IDENTIFIER),
            }
        }
        SyntaxKind::NESTED_TYPE_IDENTIFIER => last_type_identifier(head),
        _ => None,
    }
}

fn last_type_identifier(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(|event| event.into_token())
        .filter(|token| token.kind() == SyntaxKind::TYPE_IDENTIFIER)
        .last()
}

/// The text a token is spelled with, sliced out of the source so the borrow is the
/// source's — the same lifetime the `oxc` base's `Atom`s carry.
fn slice<'a>(source: &'a str, token: &SyntaxToken) -> &'a str {
    let range = token.text_range();
    let start = u32::from(range.start()) as usize;
    let end = u32::from(range.end()) as usize;
    source.get(start..end).unwrap_or("")
}

fn span_of_token(token: &SyntaxToken) -> SpanKey {
    let range = token.text_range();
    (
        u32::from(range.start()) as usize,
        u32::from(range.end()) as usize,
    )
}

/// The source range a restored subtree stands for.
///
/// A restored node is not a typed-AST node of that range — that is the whole
/// point: `a.b` is `[a][.b]` in the grammar and one `MemberExpression` on the oxc
/// side, so its range is the base's start to the tail's end.
fn bounds(tree: &ExprTree) -> SpanKey {
    match tree {
        ExprTree::Atom(atom) => (atom.start(), atom.end()),
        ExprTree::Prefix(prefix) => (prefix.node().start(), bounds(prefix.operand()).1),
        ExprTree::Suffix(suffix) => (bounds(suffix.base()).0, suffix.node().end()),
        ExprTree::Binary(binary) => (bounds(binary.left()).0, bounds(binary.right()).1),
        ExprTree::Assign(assignment) => (bounds(assignment.left()).0, bounds(assignment.right()).1),
        ExprTree::Ternary(ternary) => (
            bounds(ternary.condition()).0,
            bounds(ternary.alternative()).1,
        ),
        ExprTree::Cast(cast) => (bounds(cast.operand()).0, cast.node().end()),
    }
}

fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

// ---------------------------------------------------------------------------
// The S8 gate
// ---------------------------------------------------------------------------
//
// `TYPED-AST-DESIGN` §4.3: `LiteType` is "annotation → 8 variants", so a base swap
// is judged by comparing the variants the two bases produce **for the same spans**.
// The compared surface is the whole query surface the linter uses —
// `lite_type_of` for every `Expression`, `type_lite` for every `TSType`, and
// `symbol_type` for every name an occurrence resolves to. The symbol table is the
// third of those, and criterion 2 exists because it can be wrong while the first
// two are right.
//
// Corpus: the same `fixtures/**/*.ts` walk as `aim::gate::corpus` and the S7
// oracle (`SYNTAX-S7.md` §1.1) — 1381 entries, `.ts` only, because `oxc` cannot
// parse ArkTS and this is the one batch both parsers agree structurally on.
