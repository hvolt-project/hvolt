//! C0 — the stage-shared read-only typed walker and the oxc/typed diagnostic
//! comparison frame.
//!
//! This is the base every later stage batch (C1–C14) sits on:
//!
//! * [`walk`] visits **every non-trivia node of one parsed tree**, in source
//!   order, with an `enter` / `exit` callback pair and the enclosing-node stack
//!   ([`WalkStack`]). Statements, expressions, types and class members are the
//!   four things the stage migration reads; each visited node carries the typed
//!   facade view it can answer ([`WalkNode::item`], [`WalkNode::expr`],
//!   [`WalkNode::atom`], [`WalkNode::ty`], [`WalkNode::member`],
//!   [`WalkNode::pattern`]) and a structural class ([`WalkClass`]).
//! * [`compare_diagnostics`] compares two diagnostic sequences (the `oxc` arm and
//!   the typed arm) field by field — severity, code, byte offset, line, column,
//!   message — and **order-sensitively**, recording parse failure and recovery
//!   regions explicitly so that an unavailable arm can never be read as "no
//!   violation".
//!
//! ## Why the traversal lives here, and why it is still "typed"
//!
//! The facade (`crate::syntax::ast`) hands out typed entities — [`Item`],
//! [`Expr`], [`Atom`], [`Ty`], [`Member`] — but it has no "walk everything" entry
//! point, and `typed_base.rs:371-441` recurses over statements only (its own
//! function, not shared). A stage rule that needs a parent/context stack cannot
//! grow one per rule.
//!
//! The tree the facade is a view of is the rowan tree (`SyntaxTree`); its nodes
//! are the typed tree's nodes, and the facade types are *views* over them. So the
//! walker traverses that tree — the exact node set a "did the walker miss
//! anything" accounting is possible on — and opens the facade view only where the
//! node is a facade entity. No `oxc` type is copied or mirrored here: the event
//! carries no `oxc` node, no `SymbolId`, no `Visit`-shaped trait, and no L0
//! `SyntaxKind` leaves this module (everything a consumer sees is a `pub(crate)`
//! Rust enum or a facade type).
//!
//! L0 (`SyntaxKind`, `SyntaxNode`) is read here because this module is *inside*
//! `src/syntax`; that is the layer where kind comparisons are allowed
//! (`src/syntax/mod.rs` rule 1).
//!
//! ## Event and stack contract
//!
//! For one node `n`:
//!
//! 1. `visitor.enter(n, stack)` is called with `stack` = `n`'s **ancestors**
//!    only, so `stack.parent()` is `n`'s immediate non-trivia parent.
//! 2. `n` is pushed on the stack, children are visited in tree order (trivia
//!    nodes are skipped, tokens are leaves and are not events).
//! 3. `n` is popped, then `visitor.exit(n, stack)` is called with the same
//!    ancestor stack `enter` saw.
//!
//! So `enter` / `exit` are symmetric, every node is entered exactly once and
//! exited exactly once, and `stack.depth()` at `enter` is the node's depth. The
//! root (`PROGRAM`) is entered first with an empty stack.
//!
//! ## Classes and containers
//!
//! [`WalkClass`] is the structural question ("is this a statement / expression /
//! type / class member / …?"). [`ContainerKind`] is the context question ("does
//! this node open a function / class / loop / block / …?"). Containers are what a
//! rule asks the stack for: `stack.enclosing_function()`,
//! `stack.enclosing_class()`, `stack.enclosing_loop()`.
//!
//! Both are answered from the facade, never from a string:
//!
//! * declaration / statement: [`ItemKind::of_kind`] and
//!   [`Item::statement_shape`] (whose [`StatementKind`] is an exhaustive enum);
//! * class member: [`is_member_kind`] plus [`Member::class_element_kind`];
//! * expression: [`Expr::new`] for an `EXPRESSION` node, [`atom_of_node`] for a
//!   leaf operand;
//! * type: [`Ty::new`] (`TYPE`, `_TYPE_HEAD`, `TYPE_PREDICATE`);
//! * pattern / parameter: [`BindingPattern::new`] / [`is_parameter_kind`].
//!
//! ## The no-missing-node gate
//!
//! [`walk`] returns [`WalkStats`]: how many nodes were entered and exited, and
//! how many of each class were seen. The unit test
//! `walk_visits_every_non_trivia_node_exactly_once` counts the same tree
//! independently (a separate recursion, not the walker) and pins
//! `entered == non-trivia nodes`, `entered + trivia nodes == all nodes`,
//! `entered == exited`, and the class counts. A node kind the classification has
//! not seen yet still appears as [`WalkClass::Other`]; it can never be silently
//! skipped.
//!
#![allow(dead_code)]

use core::fmt;

use crate::syntax::ast::{
    atom_of_node, is_member_kind, is_parameter_kind, Atom, AtomKind, BindingPattern,
    ClassElementKind, Expr, Item, ItemKind, Member, ParseError, StatementKind, SyntaxTree, Ty,
};
use crate::syntax::generated::{SyntaxKind, SyntaxNode};

// ---------------------------------------------------------------- classes

/// What a visited node **is**, at the altitude a stage rule dispatches on.
///
/// The four classes the C0 criterion names are [`WalkClass::Statement`],
/// [`WalkClass::Expression`], [`WalkClass::Type`] and [`WalkClass::ClassMember`];
/// declarations are split out because a statement walk and a declaration walk
/// ask different questions. [`WalkClass::Other`] is an honest remainder: a
/// wrapper, a name holder, a modifier field — visited, just not a typed entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WalkClass {
    /// The `PROGRAM` root.
    Program,
    /// An `Item` whose [`ItemKind`] is a declaration (`class`, `function`,
    /// `interface`, `enum`, `namespace`, `type`, a declaration statement, …).
    Declaration,
    /// An `Item` whose [`ItemKind`] is [`ItemKind::Statement`] or
    /// [`ItemKind::Error`], and the non-declaration statement rules
    /// (`IF_STATEMENT`, `STATEMENT_BLOCK`, `SWITCH_CASE`, `CATCH_CLAUSE`, …).
    Statement,
    /// A node [`is_member_kind`] accepts: a class / interface / enum body member.
    ClassMember,
    /// An `EXPRESSION` node ([`Expr`]) or a leaf operand ([`Atom`]).
    Expression,
    /// A `TYPE`, `_TYPE_HEAD` or `TYPE_PREDICATE` node ([`Ty`]).
    Type,
    /// A destructuring binding pattern ([`BindingPattern`]).
    Pattern,
    /// A parameter rule ([`is_parameter_kind`]).
    Parameter,
    /// A structural node that is none of the above (wrappers, name holders,
    /// `TYPE_ARGUMENTS`, `CALL_SIGNATURE` of a joined interface member, …).
    Other,
}

/// What a visited node opens as a **context container**.
///
/// The stack answers "what am I inside"; these are the answers. A node is a
/// container iff [`WalkNode::container`] is `Some`; every node is still on the
/// stack (so `parent()` is exact), but only containers are reported by
/// [`WalkStack::nearest_container`] and friends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ContainerKind {
    Program,
    Namespace,
    /// `class` declaration or class expression.
    Class,
    Interface,
    Enum,
    /// `@Component struct`.
    Component,
    /// `struct` (undecorated, including the anonymous form).
    Struct,
    /// An object literal (`{ a: 1 }`).
    ObjectLiteral,
    /// A function declaration / function expression / generator / ArkTS
    /// decorated function.
    Function,
    Arrow,
    Method,
    Constructor,
    Getter,
    Setter,
    StaticBlock,
    Block,
    If,
    For,
    /// `for (x in y)` and `for (x of y)` share the grammar rule; the container
    /// does not split them (a rule that needs the keyword asks the shape).
    ForInOf,
    While,
    DoWhile,
    Switch,
    SwitchCase,
    Try,
    Catch,
    Labeled,
    With,
}

impl ContainerKind {
    /// Is this a class-like body (`class` / `interface` / `enum` / component /
    /// struct)?
    pub(crate) fn is_class_like(self) -> bool {
        matches!(
            self,
            ContainerKind::Class
                | ContainerKind::Interface
                | ContainerKind::Enum
                | ContainerKind::Component
                | ContainerKind::Struct
        )
    }

    /// Is this a function-like body (function / arrow / method family / static
    /// block)?
    pub(crate) fn is_function_like(self) -> bool {
        matches!(
            self,
            ContainerKind::Function
                | ContainerKind::Arrow
                | ContainerKind::Method
                | ContainerKind::Constructor
                | ContainerKind::Getter
                | ContainerKind::Setter
                | ContainerKind::StaticBlock
        )
    }

    /// Is this a loop body?
    pub(crate) fn is_loop(self) -> bool {
        matches!(
            self,
            ContainerKind::For
                | ContainerKind::ForInOf
                | ContainerKind::While
                | ContainerKind::DoWhile
        )
    }
}

// ---------------------------------------------------------------- walker

/// One node handed to the visitor: its raw span (for ordering and diagnostics),
/// its [`WalkClass`], whether it opens a [`ContainerKind`], and the facade views
/// it can answer on demand.
///
/// The facade views are built on demand from the same node — there is one tree,
/// not two — and are `None` when the node is not that entity. A caller that only
/// needs "what is this" asks [`WalkNode::class`]; a caller that needs a typed
/// reading asks the matching accessor.
#[derive(Debug, Clone)]
pub(crate) struct WalkNode {
    raw: SyntaxNode,
    class: WalkClass,
    container: Option<ContainerKind>,
}

impl WalkNode {
    fn new(raw: SyntaxNode) -> WalkNode {
        let (class, container) = classify(&raw);
        WalkNode {
            raw,
            class,
            container,
        }
    }

    /// The structural class of this node.
    pub(crate) fn class(&self) -> WalkClass {
        self.class
    }

    /// The container this node opens, if it is one.
    pub(crate) fn container(&self) -> Option<ContainerKind> {
        self.container
    }

    /// Is this node a context container?
    pub(crate) fn is_container(&self) -> bool {
        self.container.is_some()
    }

    /// The node's raw byte range — the tree coordinate, trailing trivia
    /// included. Use [`WalkNode::content_span`] for the entity range the facade
    /// hands out.
    pub(crate) fn span(&self) -> (usize, usize) {
        let range = self.raw.text_range();
        (
            u32::from(range.start()) as usize,
            u32::from(range.end()) as usize,
        )
    }

    /// The entity byte range: the node start through the end of its last
    /// non-trivia token (`ast::content_span`'s rule). This is the coordinate the
    /// facade's own `span()` methods report.
    pub(crate) fn content_span(&self) -> (usize, usize) {
        crate::syntax::ast::content_span(&self.raw)
    }

    /// The node's own text (trivia included, exactly the tree's bytes).
    pub(crate) fn text(&self) -> String {
        self.raw.text().to_string()
    }

    /// The generated kind's debug name, **for diagnostics only** — never a
    /// structure decision (`TYPED-AST-DESIGN` §1.5).
    pub(crate) fn kind_name(&self) -> String {
        crate::syntax::ast::kind_name(self.raw.kind())
    }

    /// This node as an [`Item`], when it is a declaration or a statement.
    pub(crate) fn item(&self) -> Option<Item> {
        matches!(self.class, WalkClass::Declaration | WalkClass::Statement)
            .then(|| Item::new(self.raw.clone()))
    }

    /// This node as an [`Expr`], when it is an `EXPRESSION` node.
    pub(crate) fn expr(&self) -> Option<Expr> {
        Expr::new(&self.raw)
    }

    /// This node as an [`Atom`], when it is a leaf operand the facade classifies.
    pub(crate) fn atom(&self) -> Option<Atom> {
        atom_of_node(&self.raw)
    }

    /// This node as a [`Ty`], when it is a `TYPE` / `_TYPE_HEAD` /
    /// `TYPE_PREDICATE` node.
    pub(crate) fn ty(&self) -> Option<Ty> {
        Ty::new(&self.raw)
    }

    /// This node as a [`Member`], when [`is_member_kind`] accepts it.
    pub(crate) fn member(&self) -> Option<Member> {
        is_member_kind(self.raw.kind()).then(|| Member::new(self.raw.clone()))
    }

    /// This node as a [`BindingPattern`], when it is one of the binding-pattern
    /// node kinds.
    pub(crate) fn pattern(&self) -> Option<BindingPattern> {
        if self.class == WalkClass::Pattern {
            BindingPattern::new(&self.raw)
        } else {
            None
        }
    }

    /// The L0 node behind this event, for the parts of the query layer inside
    /// `src/syntax`. Never leaves the syntax module.
    pub(crate) fn raw_node(&self) -> &SyntaxNode {
        &self.raw
    }
}

/// One ancestor on the walk stack: its node and the container it opened.
#[derive(Debug, Clone)]
pub(crate) struct WalkFrame {
    node: WalkNode,
    container: Option<ContainerKind>,
}

impl WalkFrame {
    /// The ancestor node.
    pub(crate) fn node(&self) -> &WalkNode {
        &self.node
    }

    /// The container this ancestor opened, if any.
    pub(crate) fn container(&self) -> Option<ContainerKind> {
        self.container
    }
}

/// The ancestors of the node being visited, nearest first for the `nearest*`
/// queries and root first through [`WalkStack::frames`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct WalkStack<'a> {
    frames: &'a [WalkFrame],
}

impl<'a> WalkStack<'a> {
    /// Number of ancestors. The root is entered with depth 0.
    pub(crate) fn depth(&self) -> usize {
        self.frames.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// The immediate non-trivia parent, `None` only for the `PROGRAM` root.
    pub(crate) fn parent(&self) -> Option<&WalkNode> {
        self.frames.last().map(WalkFrame::node)
    }

    /// The immediate parent frame, including its container answer.
    pub(crate) fn parent_frame(&self) -> Option<&WalkFrame> {
        self.frames.last()
    }

    /// Every ancestor, root first.
    pub(crate) fn frames(&self) -> &[WalkFrame] {
        self.frames
    }

    /// Every ancestor that opens a container, root first.
    pub(crate) fn containers(&self) -> impl Iterator<Item = &WalkFrame> + '_ {
        self.frames.iter().filter(|frame| frame.container.is_some())
    }

    /// The nearest ancestor that opens a container.
    pub(crate) fn nearest_container(&self) -> Option<&WalkFrame> {
        self.frames
            .iter()
            .rev()
            .find(|frame| frame.container.is_some())
    }

    /// The nearest ancestor whose container matches `want`.
    pub(crate) fn nearest(&self, want: impl Fn(ContainerKind) -> bool) -> Option<&WalkFrame> {
        self.frames
            .iter()
            .rev()
            .find(|frame| frame.container.is_some_and(&want))
    }

    /// The nearest enclosing class-like container.
    pub(crate) fn enclosing_class(&self) -> Option<&WalkFrame> {
        self.nearest(ContainerKind::is_class_like)
    }

    /// The nearest enclosing function-like container.
    pub(crate) fn enclosing_function(&self) -> Option<&WalkFrame> {
        self.nearest(ContainerKind::is_function_like)
    }

    /// The nearest enclosing loop.
    pub(crate) fn enclosing_loop(&self) -> Option<&WalkFrame> {
        self.nearest(ContainerKind::is_loop)
    }
}

/// The enter/exit callbacks. Both default to a no-op so a visitor can implement
/// only the half it needs.
pub(crate) trait WalkVisitor {
    /// Called before a node's children, with the node's ancestors.
    fn enter(&mut self, _node: &WalkNode, _stack: &WalkStack<'_>) {}

    /// Called after a node's children, with the same ancestors `enter` saw.
    fn exit(&mut self, _node: &WalkNode, _stack: &WalkStack<'_>) {}
}

/// What one walk measured.
///
/// `entered` is the number of non-trivia nodes in the tree (the root included);
/// `exited` must equal it. The per-class counts are the [`WalkClass`] tally, and
/// `other` is the remainder — a node kind the classification does not know yet
/// still lands there instead of vanishing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WalkStats {
    pub(crate) entered: usize,
    pub(crate) exited: usize,
    pub(crate) program: usize,
    pub(crate) declarations: usize,
    pub(crate) statements: usize,
    pub(crate) class_members: usize,
    pub(crate) expressions: usize,
    pub(crate) types: usize,
    pub(crate) patterns: usize,
    pub(crate) parameters: usize,
    pub(crate) other: usize,
    /// Deepest ancestor-stack depth reached, i.e. the tree's node depth.
    pub(crate) max_depth: usize,
}

impl WalkStats {
    fn record(&mut self, class: WalkClass, depth: usize) {
        self.entered += 1;
        self.max_depth = self.max_depth.max(depth);
        match class {
            WalkClass::Program => self.program += 1,
            WalkClass::Declaration => self.declarations += 1,
            WalkClass::Statement => self.statements += 1,
            WalkClass::ClassMember => self.class_members += 1,
            WalkClass::Expression => self.expressions += 1,
            WalkClass::Type => self.types += 1,
            WalkClass::Pattern => self.patterns += 1,
            WalkClass::Parameter => self.parameters += 1,
            WalkClass::Other => self.other += 1,
        }
    }
}

/// Walk one parsed tree, calling `visitor` on every non-trivia node in source
/// order, and return the accounting.
///
/// Trivia nodes (`TRIVIA`, `_SP`) are not visited: they hold no structure, and
/// counting them separately is what lets the gate pin "visited + trivia = all".
/// Tokens are not events either — a rule that reads a name asks the query layer
/// (`names.rs`), whose token walk is the one that owns that job.
pub(crate) fn walk(tree: &SyntaxTree, visitor: &mut impl WalkVisitor) -> WalkStats {
    let mut stats = WalkStats::default();
    let mut stack: Vec<WalkFrame> = Vec::new();
    walk_node(tree.root_node().clone(), visitor, &mut stack, &mut stats);
    stats
}

/// Parse `source` and walk it. The parse error is returned as-is: an unavailable
/// tree is never an empty walk (same rule as the diagnostic arms).
pub(crate) fn walk_source(
    source: &str,
    visitor: &mut impl WalkVisitor,
) -> Result<WalkStats, ParseError> {
    let tree = SyntaxTree::parse(source)?;
    Ok(walk(&tree, visitor))
}

fn walk_node(
    raw: SyntaxNode,
    visitor: &mut dyn WalkVisitor,
    stack: &mut Vec<WalkFrame>,
    stats: &mut WalkStats,
) {
    let node = WalkNode::new(raw);
    let depth = stack.len();
    stats.record(node.class, depth);
    {
        let context = WalkStack {
            frames: stack.as_slice(),
        };
        visitor.enter(&node, &context);
    }
    // Children are collected before the node is pushed: the iterator borrows the
    // node, and the frame takes ownership of it below. Trivia is filtered here,
    // once, for every consumer.
    let children: Vec<SyntaxNode> = node
        .raw_node()
        .children()
        .filter(|child| !child.kind().is_trivia())
        .collect();
    let container = node.container;
    stack.push(WalkFrame { node, container });
    for child in children {
        walk_node(child, visitor, stack, stats);
    }
    let frame = stack.pop().expect("the frame pushed above is on the stack");
    stats.exited += 1;
    {
        let context = WalkStack {
            frames: stack.as_slice(),
        };
        visitor.exit(&frame.node, &context);
    }
}

/// One node's structural class and container answer.
///
/// The order of the probes is the order of specificity: the root first, then the
/// declaration / statement families (`ItemKind`, then `StatementShape` for the
/// rules `ItemKind` does not name), then class members, then expressions (an
/// `EXPRESSION` node before its leaf operands), types, patterns and parameters;
/// anything left is [`WalkClass::Other`]. A `CLASS` node is a declaration before
/// it is an atom — the facade's own precedence (`ItemKind::Class`) — and the
/// class-expression container answers the same either way.
fn classify(node: &SyntaxNode) -> (WalkClass, Option<ContainerKind>) {
    let kind = node.kind();
    if kind == SyntaxKind::PROGRAM {
        return (WalkClass::Program, Some(ContainerKind::Program));
    }
    if let Some(item_kind) = ItemKind::of_kind(kind) {
        let class = if matches!(item_kind, ItemKind::Statement | ItemKind::Error) {
            WalkClass::Statement
        } else {
            WalkClass::Declaration
        };
        let container = declaration_container(item_kind)
            .or_else(|| statement_container(&Item::new(node.clone())));
        return (class, container);
    }
    // The non-declaration statement rules (`IF_STATEMENT`, `STATEMENT_BLOCK`, …)
    // are not named by `ItemKind::of_kind`; `Item::statement_shape` is the facade
    // answer for exactly those, and its `StatementKind` is exhaustive.
    if let Some(shape) = Item::new(node.clone()).statement_shape() {
        return (WalkClass::Statement, statement_container_kind(shape.kind()));
    }
    if is_member_kind(kind) {
        return (
            WalkClass::ClassMember,
            member_container(&Member::new(node.clone())),
        );
    }
    if Expr::new(node).is_some() {
        return (WalkClass::Expression, None);
    }
    if let Some(atom) = atom_of_node(node) {
        return (WalkClass::Expression, atom_container(atom.kind()));
    }
    if Ty::new(node).is_some() {
        return (WalkClass::Type, None);
    }
    // `BindingPattern::new` answers a plain identifier for *any* node that holds
    // a first name token (it is a reader, not a classifier: `catch (e)` would
    // answer a pattern). The pattern class is therefore the six pattern node
    // kinds, exactly the family `pattern.rs` reads.
    if matches!(
        kind,
        SyntaxKind::PATTERN
            | SyntaxKind::_DESTRUCTURING_PATTERN
            | SyntaxKind::OBJECT_PATTERN
            | SyntaxKind::ARRAY_PATTERN
            | SyntaxKind::ASSIGNMENT_PATTERN
            | SyntaxKind::OBJECT_ASSIGNMENT_PATTERN
    ) {
        return (WalkClass::Pattern, None);
    }
    if is_parameter_kind(kind) {
        return (WalkClass::Parameter, None);
    }
    match kind {
        // A body that is a direct child of a function-like node is not wrapped in
        // a statement rule of its own; it still opens the block context.
        SyntaxKind::STATEMENT_BLOCK => (WalkClass::Statement, Some(ContainerKind::Block)),
        SyntaxKind::SWITCH_CASE | SyntaxKind::SWITCH_DEFAULT => {
            (WalkClass::Statement, Some(ContainerKind::SwitchCase))
        }
        SyntaxKind::CATCH_CLAUSE => (WalkClass::Statement, Some(ContainerKind::Catch)),
        _ => (WalkClass::Other, None),
    }
}

fn declaration_container(item_kind: ItemKind) -> Option<ContainerKind> {
    match item_kind {
        ItemKind::Namespace => Some(ContainerKind::Namespace),
        ItemKind::Class => Some(ContainerKind::Class),
        ItemKind::Interface => Some(ContainerKind::Interface),
        ItemKind::Enum => Some(ContainerKind::Enum),
        ItemKind::Component => Some(ContainerKind::Component),
        ItemKind::Struct => Some(ContainerKind::Struct),
        ItemKind::Function | ItemKind::ArktsFunction => Some(ContainerKind::Function),
        _ => None,
    }
}

fn statement_container(item: &Item) -> Option<ContainerKind> {
    let shape = item.statement_shape()?;
    statement_container_kind(shape.kind())
}

fn statement_container_kind(kind: StatementKind) -> Option<ContainerKind> {
    match kind {
        StatementKind::Block => Some(ContainerKind::Block),
        StatementKind::If => Some(ContainerKind::If),
        StatementKind::For => Some(ContainerKind::For),
        StatementKind::ForIn => Some(ContainerKind::ForInOf),
        StatementKind::While => Some(ContainerKind::While),
        StatementKind::DoWhile => Some(ContainerKind::DoWhile),
        StatementKind::Switch => Some(ContainerKind::Switch),
        StatementKind::Try => Some(ContainerKind::Try),
        StatementKind::Labeled => Some(ContainerKind::Labeled),
        StatementKind::With => Some(ContainerKind::With),
        _ => None,
    }
}

fn member_container(member: &Member) -> Option<ContainerKind> {
    match member.class_element_kind() {
        ClassElementKind::Method => Some(ContainerKind::Method),
        ClassElementKind::Constructor => Some(ContainerKind::Constructor),
        ClassElementKind::Getter => Some(ContainerKind::Getter),
        ClassElementKind::Setter => Some(ContainerKind::Setter),
        ClassElementKind::StaticBlock => Some(ContainerKind::StaticBlock),
        // A field / index signature / call signature / enum member opens no
        // context of its own; its type and initializer are still visited.
        _ => None,
    }
}

fn atom_container(kind: Option<AtomKind>) -> Option<ContainerKind> {
    match kind? {
        AtomKind::ArrowFunction => Some(ContainerKind::Arrow),
        AtomKind::FunctionExpression | AtomKind::GeneratorFunction => Some(ContainerKind::Function),
        AtomKind::ClassExpression => Some(ContainerKind::Class),
        AtomKind::Object => Some(ContainerKind::ObjectLiteral),
        _ => None,
    }
}

// ------------------------------------------------------------ diagnostics

/// The severity of one diagnostic, in the order the reference prints it.
///
/// `oxc`/stage print the severity as a string (`"ERROR"`, `"WARN"`, …), so
/// [`DiagnosticSeverity::parse`] is the one place that spelling is read; the
/// comparison itself compares the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DiagnosticSeverity {
    Hint,
    Info,
    Warning,
    Error,
}

impl DiagnosticSeverity {
    /// The spelling the stage / reference console uses.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            DiagnosticSeverity::Hint => "HINT",
            DiagnosticSeverity::Info => "INFO",
            DiagnosticSeverity::Warning => "WARN",
            DiagnosticSeverity::Error => "ERROR",
        }
    }

    /// Read a console spelling. `WARNING` and `WARN` are the same severity; a
    /// word the stage has never printed answers `None` rather than a guess.
    pub(crate) fn parse(text: &str) -> Option<DiagnosticSeverity> {
        if text.eq_ignore_ascii_case("error") {
            Some(DiagnosticSeverity::Error)
        } else if text.eq_ignore_ascii_case("warn") || text.eq_ignore_ascii_case("warning") {
            Some(DiagnosticSeverity::Warning)
        } else if text.eq_ignore_ascii_case("info") {
            Some(DiagnosticSeverity::Info)
        } else if text.eq_ignore_ascii_case("hint") {
            Some(DiagnosticSeverity::Hint)
        } else {
            None
        }
    }
}

/// One diagnostic, at the five coordinates the double-arm comparison pins plus
/// the message.
///
/// `line` / `column` are **one-based**, `column` counted in characters, byte
/// `offset` clamped to a character boundary — the one convention
/// `build::compile::ets_source_map::line_column` uses for the stage. The unit
/// test `line_column_matches_the_stage_convention` pins this module's copy to
/// that reference.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Diagnostic {
    pub(crate) severity: DiagnosticSeverity,
    pub(crate) code: String,
    pub(crate) offset: usize,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) message: String,
}

impl Diagnostic {
    /// Build a diagnostic from a byte offset, computing the one-based line and
    /// character column in `source`.
    pub(crate) fn at_offset(
        source: &str,
        severity: DiagnosticSeverity,
        code: impl Into<String>,
        offset: usize,
        message: impl Into<String>,
    ) -> Diagnostic {
        let (line, column) = line_column(source, offset);
        Diagnostic {
            severity,
            code: code.into(),
            offset,
            line,
            column,
            message: message.into(),
        }
    }

    /// Build a diagnostic whose line/column are already known (the stage's
    /// `Diagnostic` carries line/column and no byte offset, so the arm adapter
    /// supplies `offset = 0` when it has none).
    pub(crate) fn at_position(
        severity: DiagnosticSeverity,
        code: impl Into<String>,
        offset: usize,
        line: usize,
        column: usize,
        message: impl Into<String>,
    ) -> Diagnostic {
        Diagnostic {
            severity,
            code: code.into(),
            offset,
            line,
            column,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {}:{} {}",
            self.severity.as_str(),
            self.code,
            self.line,
            self.column,
            self.message
        )
    }
}

/// The one-based line and character column of a byte offset.
///
/// This is the syntax layer's own copy of
/// `build::compile::ets_source_map::line_column`'s arithmetic: `src/syntax` must
/// not depend on `src/build`, and the two answers are pinned together by a unit
/// test. An offset past the end clamps, and an offset inside a multi-byte
/// character retreats to the previous character boundary — the same two edge
/// cases the reference handles.
fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map(|line| line.chars().count())
        .unwrap_or(0)
        + 1;
    (line, column)
}
