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
//! ## The diagnostic comparison frame
//!
//! C1–C14 each compare one `oxc`-based reading with one typed reading. The frame
//! here is the shape of that comparison for **diagnostics**: each arm is an
//! [`ArmOutcome`] that is either `Parsed { recovery_regions }` or `ParseFailed {
//! message }`, plus its diagnostics in emission order. [`compare_diagnostics`]
//! answers:
//!
//! * an unavailable arm (parse failure) is recorded in
//!   [`DiagnosticComparison::unavailable`], and the arm's
//!   [`ArmOutcome::diagnostics`] is `None` — never an empty slice;
//! * a non-zero recovery-region count is carried on the arm and printed by
//!   [`DiagnosticComparison::summary`];
//! * equal sequences agree; equal **multisets** in a different order are an
//!   order mismatch (`order_mismatch = true`) rather than a content difference;
//! * otherwise every differing field is reported at its index
//!   ([`DiagnosticDifference`]), including a diagnostic present on one arm only.
//!
//! [`DiagnosticComparison::agrees`] is true only when both arms parsed, both had
//! zero recovery regions, and the sequences are identical — the strict reading
//! the migration requires: a `None` answer is never "clean".
//!
//! Every item here is `pub(crate)` and, at C0, reached by the unit tests below;
//! later batches consume it, which is why dead code is allowed here.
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

    fn field(&self, field: DiagnosticField) -> String {
        match field {
            DiagnosticField::Severity => self.severity.as_str().to_string(),
            DiagnosticField::Code => self.code.clone(),
            DiagnosticField::Offset => self.offset.to_string(),
            DiagnosticField::Line => self.line.to_string(),
            DiagnosticField::Column => self.column.to_string(),
            DiagnosticField::Message => self.message.clone(),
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

/// What one arm (the `oxc` reading or the typed reading) answered.
///
/// The status is a state, not a flag: a failed parse has no diagnostics to read
/// — [`ArmOutcome::diagnostics`] answers `None` — so an empty list can only ever
/// mean "this arm ran and found nothing", never "this arm did not run".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ArmStatus {
    /// The source parsed. `recovery_regions` is the count of S6 `ERROR_STATEMENT`
    /// regions (0 = the grammar placed everything).
    Parsed { recovery_regions: usize },
    /// The arm could not produce a tree (a PEG / `oxc` parse failure).
    ParseFailed { message: String },
}

impl ArmStatus {
    pub(crate) fn is_parsed(&self) -> bool {
        matches!(self, ArmStatus::Parsed { .. })
    }

    pub(crate) fn recovery_regions(&self) -> Option<usize> {
        match self {
            ArmStatus::Parsed { recovery_regions } => Some(*recovery_regions),
            ArmStatus::ParseFailed { .. } => None,
        }
    }
}

/// One arm's answer: its parse status plus the diagnostics it emitted, in
/// emission order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArmOutcome {
    pub(crate) status: ArmStatus,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

impl ArmOutcome {
    /// A cleanly parsed arm.
    pub(crate) fn parsed(diagnostics: Vec<Diagnostic>) -> ArmOutcome {
        ArmOutcome {
            status: ArmStatus::Parsed {
                recovery_regions: 0,
            },
            diagnostics,
        }
    }

    /// A parsed arm whose tree needed `recovery_regions` S6 regions. The count is
    /// kept even when the diagnostics list is empty: an incomplete tree is not
    /// evidence of "no violation".
    pub(crate) fn parsed_with_recovery(
        recovery_regions: usize,
        diagnostics: Vec<Diagnostic>,
    ) -> ArmOutcome {
        ArmOutcome {
            status: ArmStatus::Parsed { recovery_regions },
            diagnostics,
        }
    }

    /// An arm that could not parse. `diagnostics` is empty **and unreadable**:
    /// [`ArmOutcome::diagnostics`] answers `None`.
    pub(crate) fn parse_failed(message: impl Into<String>) -> ArmOutcome {
        ArmOutcome {
            status: ArmStatus::ParseFailed {
                message: message.into(),
            },
            diagnostics: Vec::new(),
        }
    }

    /// The diagnostics this arm emitted, or `None` when the arm did not parse.
    ///
    /// `None` is the whole point: a caller cannot read an unavailable arm as
    /// "no violations", because there is no slice to read.
    pub(crate) fn diagnostics(&self) -> Option<&[Diagnostic]> {
        self.status.is_parsed().then_some(&self.diagnostics)
    }

    /// The recovery-region count when this arm parsed, `None` when it did not.
    pub(crate) fn recovery_regions(&self) -> Option<usize> {
        self.status.recovery_regions()
    }

    /// Parsed and needed no recovery.
    pub(crate) fn is_clean(&self) -> bool {
        self.status.recovery_regions() == Some(0)
    }
}

/// One field of a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DiagnosticField {
    Severity,
    Code,
    Offset,
    Line,
    Column,
    Message,
}

/// One difference between the arms at one index.
///
/// A field difference names both values; a presence difference names the one
/// value that exists and which arm lacks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiagnosticDifference {
    Field {
        index: usize,
        field: DiagnosticField,
        oxc: String,
        typed: String,
    },
    MissingOnTyped {
        index: usize,
        oxc: String,
    },
    MissingOnOxc {
        index: usize,
        typed: String,
    },
}

/// The result of comparing one `oxc` arm with one typed arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticComparison {
    pub(crate) oxc: ArmOutcome,
    pub(crate) typed: ArmOutcome,
    /// Diagnostics compared index by index before a length difference (the
    /// number of positions present on both arms).
    pub(crate) paired: usize,
    pub(crate) differences: Vec<DiagnosticDifference>,
    /// The two sequences have the same diagnostics in a different order.
    pub(crate) order_mismatch: bool,
    /// `Some` when the comparison could not be made (an arm failed to parse),
    /// carrying both arms' status line. Never silently dropped.
    pub(crate) unavailable: Option<String>,
}

impl DiagnosticComparison {
    /// The strict verdict: both arms parsed, both had zero recovery regions, and
    /// the diagnostic sequences are identical (fields and order).
    pub(crate) fn agrees(&self) -> bool {
        self.unavailable.is_none()
            && self.differences.is_empty()
            && !self.order_mismatch
            && self.oxc.is_clean()
            && self.typed.is_clean()
    }

    /// The one-line-per-arm status, for reports and failure messages.
    pub(crate) fn summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("oxc arm: {}\n", status_line(&self.oxc)));
        out.push_str(&format!("typed arm: {}\n", status_line(&self.typed)));
        if let Some(reason) = &self.unavailable {
            out.push_str(&format!("unavailable: {reason}\n"));
        }
        out.push_str(&format!(
            "paired: {}; differences: {}; order mismatch: {}\n",
            self.paired,
            self.differences.len(),
            self.order_mismatch
        ));
        for difference in self.differences.iter().take(20) {
            match difference {
                DiagnosticDifference::Field {
                    index,
                    field,
                    oxc,
                    typed,
                } => out.push_str(&format!(
                    "  #{index} {field:?}: oxc={oxc:?} typed={typed:?}\n"
                )),
                DiagnosticDifference::MissingOnTyped { index, oxc } => {
                    out.push_str(&format!("  #{index} missing on typed arm: oxc={oxc:?}\n"))
                }
                DiagnosticDifference::MissingOnOxc { index, typed } => {
                    out.push_str(&format!("  #{index} missing on oxc arm: typed={typed:?}\n"))
                }
            }
        }
        if self.differences.len() > 20 {
            out.push_str(&format!(
                "  … {} more differences\n",
                self.differences.len() - 20
            ));
        }
        out
    }
}

fn status_line(arm: &ArmOutcome) -> String {
    match &arm.status {
        ArmStatus::Parsed { recovery_regions } => {
            format!(
                "parsed, {} diagnostic(s), {recovery_regions} recovery region(s)",
                arm.diagnostics.len()
            )
        }
        ArmStatus::ParseFailed { message } => format!("parse failed: {message}"),
    }
}

/// Compare the `oxc` arm with the typed arm, field by field and in order.
///
/// The comparison is only made when both arms parsed; otherwise the result is
/// `unavailable` and `agrees()` is false — no `None` arm is ever read as "clean".
/// A non-zero recovery count does not prevent the sequence comparison (it is
/// recorded and printed), but it does keep `agrees()` false.
pub(crate) fn compare_diagnostics(oxc: ArmOutcome, typed: ArmOutcome) -> DiagnosticComparison {
    let mut comparison = DiagnosticComparison {
        oxc,
        typed,
        paired: 0,
        differences: Vec::new(),
        order_mismatch: false,
        unavailable: None,
    };
    if !comparison.oxc.status.is_parsed() || !comparison.typed.status.is_parsed() {
        comparison.unavailable = Some(format!(
            "{}; {}",
            status_line(&comparison.oxc),
            status_line(&comparison.typed)
        ));
        return comparison;
    }
    let oxc = comparison.oxc.diagnostics().unwrap_or(&[]);
    let typed = comparison.typed.diagnostics().unwrap_or(&[]);
    comparison.paired = oxc.len().min(typed.len());
    if oxc == typed {
        return comparison;
    }
    // Same diagnostics, different sequence: report it as an order mismatch, not
    // as a pile of field differences at shifted indices.
    let mut oxc_sorted: Vec<&Diagnostic> = oxc.iter().collect();
    let mut typed_sorted: Vec<&Diagnostic> = typed.iter().collect();
    oxc_sorted.sort();
    typed_sorted.sort();
    if oxc_sorted == typed_sorted {
        comparison.order_mismatch = true;
        return comparison;
    }
    for (index, (oxc, typed)) in oxc.iter().zip(typed).enumerate() {
        for field in [
            DiagnosticField::Severity,
            DiagnosticField::Code,
            DiagnosticField::Offset,
            DiagnosticField::Line,
            DiagnosticField::Column,
            DiagnosticField::Message,
        ] {
            let oxc_value = oxc.field(field);
            let typed_value = typed.field(field);
            if oxc_value != typed_value {
                comparison.differences.push(DiagnosticDifference::Field {
                    index,
                    field,
                    oxc: oxc_value,
                    typed: typed_value,
                });
            }
        }
    }
    for (index, diagnostic) in oxc.iter().enumerate().skip(comparison.paired) {
        comparison
            .differences
            .push(DiagnosticDifference::MissingOnTyped {
                index,
                oxc: diagnostic.to_string(),
            });
    }
    for (index, diagnostic) in typed.iter().enumerate().skip(comparison.paired) {
        comparison
            .differences
            .push(DiagnosticDifference::MissingOnOxc {
                index,
                typed: diagnostic.to_string(),
            });
    }
    comparison
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    /// A source that exercises every class the criterion names, nested: a generic
    /// class with fields, a constructor, a method, a getter and a setter; inside
    /// the method nested `if` / `for` / `switch` / `try`, an arrow function and an
    /// object literal; generic type annotations and a destructuring binding.
    const RICH_SOURCE: &str = r#"
interface Shape {
  area(): number;
  readonly name: string;
}

class Box<T> implements Shape {
  private value: T;
  static count: number = 0;
  static {
    this.count = 1;
  }
  name: string = "box";

  constructor(value: T) {
    this.value = value;
  }

  get area(): number {
    return 1;
  }

  set area(next: number) {
    this.count = next;
  }

  method(n: number): number {
    if (n > 0) {
      for (let i = 0; i < n; i++) {
        this.value = n;
      }
    } else {
      switch (n) {
        case 0:
          break;
        default:
          n = 1;
      }
    }
    try {
      const f = (x: number): number => x + 1;
      const o = { a: 1, b: f(n) };
      const { a } = o;
      return a;
    } catch (error) {
      return 0;
    }
  }

  static make(): Box<number> {
    return new Box<number>(0);
  }
}
"#;

    fn parse(source: &str) -> SyntaxTree {
        SyntaxTree::parse(source).expect("test source must parse")
    }

    /// The independent count the gate compares against: a plain recursion over
    /// the same tree, not a reuse of the walker's loop.
    fn count_tree(node: &SyntaxNode, trivia: &mut usize, all: &mut usize) {
        *all += 1;
        if node.kind().is_trivia() {
            *trivia += 1;
        }
        for child in node.children() {
            count_tree(&child, trivia, all);
        }
    }

    #[derive(Default)]
    struct EventLog {
        enters: Vec<(usize, usize)>,
        exits: Vec<(usize, usize)>,
        max_depth: usize,
        class_counts: Vec<(WalkClass, usize)>,
    }

    impl EventLog {
        fn count(&self, class: WalkClass) -> usize {
            self.class_counts
                .iter()
                .filter(|(seen, _)| *seen == class)
                .map(|(_, count)| count)
                .sum()
        }
    }

    impl WalkVisitor for EventLog {
        fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
            self.enters.push(node.span());
            self.max_depth = self.max_depth.max(stack.depth());
            self.class_counts.push((node.class(), 1));
            if let Some(parent) = stack.parent() {
                let (parent_start, parent_end) = parent.span();
                let (start, end) = node.span();
                assert!(
                    parent_start <= start && end <= parent_end,
                    "child {start}..{end} must sit inside parent {parent_start}..{parent_end}"
                );
            } else {
                assert_eq!(node.class(), WalkClass::Program);
            }
        }

        fn exit(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
            self.exits.push(node.span());
        }
    }

    #[test]
    fn walk_visits_every_non_trivia_node_exactly_once() {
        let tree = parse(RICH_SOURCE);
        let mut log = EventLog::default();
        let stats = walk(&tree, &mut log);

        let mut trivia = 0;
        let mut all = 0;
        count_tree(tree.root_node(), &mut trivia, &mut all);

        assert_eq!(
            stats.entered,
            all - trivia,
            "every non-trivia node must be entered"
        );
        assert_eq!(
            stats.entered + trivia,
            all,
            "trivia is counted, not visited"
        );
        assert_eq!(stats.entered, stats.exited, "enter / exit must balance");
        assert_eq!(stats.exited, log.exits.len());
        assert_eq!(stats.entered, log.enters.len());
        // Pre-order enters and post-order exits are different sequences; the
        // multiset is the invariant here, and `enter_and_exit_are_symmetric`
        // below pins the per-node pairing.
        let mut enters = log.enters.clone();
        let mut exits = log.exits.clone();
        enters.sort_unstable();
        exits.sort_unstable();
        assert_eq!(enters, exits, "every entered node must exit exactly once");
        assert_eq!(
            stats.other,
            stats.entered
                - stats.program
                - stats.declarations
                - stats.statements
                - stats.class_members
                - stats.expressions
                - stats.types
                - stats.patterns
                - stats.parameters,
            "the per-class tally must partition the visited nodes"
        );
        assert_eq!(stats.program, 1);
        assert_eq!(stats.max_depth, log.max_depth);
    }

    #[test]
    fn walk_classifies_nested_statements_expressions_types_and_members() {
        let tree = parse(RICH_SOURCE);
        let mut log = EventLog::default();
        let stats = walk(&tree, &mut log);

        // The four classes the C0 criterion names, each non-empty on one source
        // that nests them inside one another.
        assert!(stats.statements > 0, "nested statements must be visited");
        assert!(
            log.count(WalkClass::Expression) > 0,
            "expressions must be visited"
        );
        assert!(log.count(WalkClass::Type) > 0, "types must be visited");
        assert!(
            log.count(WalkClass::ClassMember) > 0,
            "class members must be visited"
        );
        assert!(
            log.count(WalkClass::Declaration) > 0,
            "declarations must be visited"
        );
        assert!(stats.patterns > 0, "destructuring patterns must be visited");

        // Nesting is real: a statement at depth 4+ appears (class body → method →
        // if → for → statement), and the walker's depth is the ancestor count.
        struct Deepest(usize);
        impl WalkVisitor for Deepest {
            fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
                if node.class() == WalkClass::Statement {
                    self.0 = self.0.max(stack.depth());
                }
            }
        }
        let mut deepest = Deepest(0);
        walk(&tree, &mut deepest);
        assert!(
            deepest.0 >= 4,
            "a nested statement must sit under at least four containers, got {}",
            deepest.0
        );
    }

    #[test]
    fn containers_are_nested_in_source_order() {
        let tree = parse(RICH_SOURCE);

        #[derive(Default)]
        struct Containers(Vec<ContainerKind>);
        impl WalkVisitor for Containers {
            fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
                if let Some(kind) = node.container() {
                    self.0.push(kind);
                }
                // A class member inside a class body must see the class container.
                if node.class() == WalkClass::ClassMember
                    && matches!(
                        node.member().map(|member| member.class_element_kind()),
                        Some(
                            ClassElementKind::Method
                                | ClassElementKind::Constructor
                                | ClassElementKind::Getter
                                | ClassElementKind::Setter
                                | ClassElementKind::Field
                        )
                    )
                {
                    assert!(
                        stack.enclosing_class().is_some(),
                        "member {} must sit inside a class",
                        node.kind_name()
                    );
                }
                // An expression inside `for (let i = 0; i < n; i++)` must see the
                // loop and the method.
                if node.class() == WalkClass::Expression && node.text().contains("i < n") {
                    assert!(
                        stack.enclosing_loop().is_some(),
                        "expression must see the loop"
                    );
                    assert!(
                        stack.enclosing_function().is_some(),
                        "expression must see the method"
                    );
                }
            }
        }

        let mut containers = Containers::default();
        walk(&tree, &mut containers);
        for wanted in [
            ContainerKind::Program,
            ContainerKind::Interface,
            ContainerKind::Class,
            ContainerKind::Method,
            ContainerKind::Constructor,
            ContainerKind::Getter,
            ContainerKind::Setter,
            ContainerKind::StaticBlock,
            ContainerKind::Block,
            ContainerKind::If,
            ContainerKind::For,
            ContainerKind::Switch,
            ContainerKind::SwitchCase,
            ContainerKind::Try,
            ContainerKind::Catch,
            ContainerKind::Arrow,
            ContainerKind::ObjectLiteral,
        ] {
            assert!(
                containers.0.contains(&wanted),
                "missing container {wanted:?}; seen {:?}",
                containers.0
            );
        }
    }

    #[test]
    fn enter_and_exit_are_symmetric_at_every_depth() {
        let tree = parse(RICH_SOURCE);

        struct Balance {
            stack: Vec<(usize, usize)>,
        }
        impl WalkVisitor for Balance {
            fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
                assert_eq!(stack.depth(), self.stack.len());
                self.stack.push(node.span());
            }

            fn exit(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
                assert_eq!(
                    self.stack.pop(),
                    Some(node.span()),
                    "exit must close the node most recently entered"
                );
                assert_eq!(stack.depth(), self.stack.len());
            }
        }

        let mut balance = Balance { stack: Vec::new() };
        walk(&tree, &mut balance);
        assert!(balance.stack.is_empty(), "the stack must unwind to empty");
    }

    #[test]
    fn typed_views_are_available_at_the_entities_they_name() {
        let tree = parse(RICH_SOURCE);

        #[derive(Default)]
        struct Views {
            class_item: bool,
            member_method: bool,
            field_type: bool,
            expression: bool,
            generic_arg_type: bool,
        }
        impl WalkVisitor for Views {
            fn enter(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
                match node.class() {
                    WalkClass::Declaration => {
                        if let Some(item) = node.item() {
                            if item.name().as_deref() == Some("Box") {
                                self.class_item = true;
                            }
                        }
                    }
                    WalkClass::ClassMember => {
                        if let Some(member) = node.member() {
                            if member.name().as_deref() == Some("method")
                                && member.class_element_kind() == ClassElementKind::Method
                            {
                                self.member_method = true;
                            }
                            if member.name().as_deref() == Some("value") {
                                let annotated =
                                    member.type_annotation().map(|ty| ty.form()).is_some();
                                self.field_type |= annotated;
                            }
                        }
                    }
                    WalkClass::Expression => {
                        if node.expr().is_some() {
                            self.expression = true;
                        }
                    }
                    WalkClass::Type => {
                        if let Some(ty) = node.ty() {
                            if matches!(ty.form(), crate::syntax::ast::TyForm::Generic) {
                                let has_argument = !ty.type_arguments().is_empty();
                                self.generic_arg_type |= has_argument;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut views = Views::default();
        walk(&tree, &mut views);
        assert!(views.class_item, "the class declaration is a typed Item");
        assert!(views.member_method, "the method is a typed Member");
        assert!(views.field_type, "the field's type is a typed Ty");
        assert!(views.expression, "an EXPRESSION node is a typed Expr");
        assert!(
            views.generic_arg_type,
            "the generic annotation's argument is a typed Ty"
        );
    }

    #[test]
    fn recovery_regions_are_walked_as_items_not_dropped() {
        // After S6 a source the grammar cannot place still yields a tree with
        // `ERROR_STATEMENT` regions (a real PEG failure yielding `Err` is the
        // consumed-bytes check; the recovery rule is ordered last, so it takes
        // almost everything). The walker must visit the recovered region like any
        // other node: an error region is an `Item` of kind `Error`, never silence.
        let tree = SyntaxTree::parse("class {").expect("S6 recovery must yield a tree");
        assert_eq!(tree.errors().len(), 1, "one recovery region is recorded");

        struct RecoverySeen {
            errors: usize,
        }
        impl WalkVisitor for RecoverySeen {
            fn enter(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
                if node.item().is_some_and(|item| item.is_error()) {
                    self.errors += 1;
                }
            }
        }

        let mut seen = RecoverySeen { errors: 0 };
        let stats = walk(&tree, &mut seen);
        assert!(
            seen.errors > 0,
            "the recovered region must be visible as an error Item"
        );
        let mut trivia = 0;
        let mut all = 0;
        count_tree(tree.root_node(), &mut trivia, &mut all);
        assert_eq!(
            stats.entered,
            all - trivia,
            "a recovered tree is walked node for node"
        );

        // `walk_source` parses and walks in one step; a recovered tree is still
        // an `Ok`, and the caller reads the region count off the tree.
        walk_source("class {", &mut EventLog::default()).expect("recovery yields Ok");
    }

    // ------------------------------------------------------------ diagnostics

    fn diag(
        source: &str,
        severity: DiagnosticSeverity,
        code: &str,
        offset: usize,
        message: &str,
    ) -> Diagnostic {
        Diagnostic::at_offset(source, severity, code, offset, message)
    }

    const DIAG_SOURCE: &str = "let a = 1;\nlet b = 2;\n";

    #[test]
    fn identical_arms_agree() {
        let one = vec![diag(
            DIAG_SOURCE,
            DiagnosticSeverity::Error,
            "10605008",
            DIAG_SOURCE.find("a").unwrap(),
            "message",
        )];
        let comparison =
            compare_diagnostics(ArmOutcome::parsed(one.clone()), ArmOutcome::parsed(one));
        assert!(comparison.agrees());
        assert!(comparison.summary().contains("order mismatch: false"));
        assert_eq!(comparison.paired, 1);
    }

    #[test]
    fn every_field_difference_is_reported() {
        let offset = DIAG_SOURCE.find("b").unwrap();
        let base = diag(
            DIAG_SOURCE,
            DiagnosticSeverity::Error,
            "10605008",
            offset,
            "message",
        );
        // Severity, code, offset (and thereby line/column), message: one case each.
        let variants = [
            (
                DiagnosticField::Severity,
                Diagnostic::at_position(
                    DiagnosticSeverity::Warning,
                    "10605008",
                    base.offset,
                    base.line,
                    base.column,
                    "message",
                ),
            ),
            (
                DiagnosticField::Code,
                Diagnostic::at_position(
                    DiagnosticSeverity::Error,
                    "99999999",
                    base.offset,
                    base.line,
                    base.column,
                    "message",
                ),
            ),
            (
                DiagnosticField::Offset,
                Diagnostic::at_position(
                    DiagnosticSeverity::Error,
                    "10605008",
                    base.offset + 1,
                    base.line,
                    base.column,
                    "message",
                ),
            ),
            (
                DiagnosticField::Line,
                Diagnostic::at_position(
                    DiagnosticSeverity::Error,
                    "10605008",
                    base.offset,
                    base.line + 1,
                    base.column,
                    "message",
                ),
            ),
            (
                DiagnosticField::Column,
                Diagnostic::at_position(
                    DiagnosticSeverity::Error,
                    "10605008",
                    base.offset,
                    base.line,
                    base.column + 1,
                    "message",
                ),
            ),
            (
                DiagnosticField::Message,
                Diagnostic::at_position(
                    DiagnosticSeverity::Error,
                    "10605008",
                    base.offset,
                    base.line,
                    base.column,
                    "another message",
                ),
            ),
        ];
        for (field, changed) in variants {
            let comparison = compare_diagnostics(
                ArmOutcome::parsed(vec![base.clone()]),
                ArmOutcome::parsed(vec![changed]),
            );
            assert!(!comparison.agrees(), "{field:?} difference must fail");
            assert!(
                comparison.differences.iter().any(|difference| matches!(
                    difference,
                    DiagnosticDifference::Field { field: seen, .. } if *seen == field
                )),
                "{field:?} difference must be reported, got {:?}",
                comparison.differences
            );
        }
    }

    #[test]
    fn order_is_part_of_the_comparison() {
        let first = diag(
            DIAG_SOURCE,
            DiagnosticSeverity::Error,
            "1",
            DIAG_SOURCE.find("a").unwrap(),
            "first",
        );
        let second = diag(
            DIAG_SOURCE,
            DiagnosticSeverity::Error,
            "2",
            DIAG_SOURCE.find("b").unwrap(),
            "second",
        );
        let comparison = compare_diagnostics(
            ArmOutcome::parsed(vec![first.clone(), second.clone()]),
            ArmOutcome::parsed(vec![second, first]),
        );
        assert!(!comparison.agrees(), "a different order must not agree");
        assert!(
            comparison.order_mismatch,
            "the difference must be the order"
        );
        assert!(
            comparison.differences.is_empty(),
            "an order-only difference is not a field difference"
        );
    }

    #[test]
    fn one_sided_diagnostics_are_reported() {
        let one = diag(
            DIAG_SOURCE,
            DiagnosticSeverity::Error,
            "1",
            DIAG_SOURCE.find("a").unwrap(),
            "only on one arm",
        );
        let typed_missing = compare_diagnostics(
            ArmOutcome::parsed(vec![one.clone()]),
            ArmOutcome::parsed(vec![]),
        );
        assert!(!typed_missing.agrees());
        assert!(matches!(
            typed_missing.differences.as_slice(),
            [DiagnosticDifference::MissingOnTyped { .. }]
        ));

        let oxc_missing =
            compare_diagnostics(ArmOutcome::parsed(vec![]), ArmOutcome::parsed(vec![one]));
        assert!(!oxc_missing.agrees());
        assert!(matches!(
            oxc_missing.differences.as_slice(),
            [DiagnosticDifference::MissingOnOxc { .. }]
        ));
    }

    #[test]
    fn parse_failure_is_recorded_and_is_never_an_empty_arm() {
        let typed = ArmOutcome::parse_failed("expected expression");
        assert!(typed.diagnostics().is_none(), "no slice to read");
        let comparison = compare_diagnostics(ArmOutcome::parsed(vec![]), typed);
        assert!(!comparison.agrees());
        let reason = comparison
            .unavailable
            .as_deref()
            .expect("a failed arm is unavailable");
        assert!(
            reason.contains("parse failed: expected expression"),
            "{reason}"
        );
        assert!(comparison.summary().contains("parse failed"));

        let both = compare_diagnostics(
            ArmOutcome::parse_failed("oxc side"),
            ArmOutcome::parse_failed("typed side"),
        );
        let reason = both.unavailable.as_deref().expect("both arms failed");
        assert!(reason.contains("oxc side") && reason.contains("typed side"));
    }

    #[test]
    fn recovery_regions_are_counted_and_block_agreement() {
        let empty: Vec<Diagnostic> = Vec::new();
        let comparison = compare_diagnostics(
            ArmOutcome::parsed(empty.clone()),
            ArmOutcome::parsed_with_recovery(3, empty),
        );
        assert_eq!(comparison.typed.recovery_regions(), Some(3));
        assert!(!comparison.agrees(), "recovery regions are not agreement");
        assert!(
            comparison.summary().contains("3 recovery region(s)"),
            "{}",
            comparison.summary()
        );
    }

    #[test]
    fn line_column_matches_the_stage_convention() {
        // The syntax layer keeps its own copy of the arithmetic (no build
        // dependency); this test pins it to `ets_source_map::line_column`, the
        // one measurement the stage uses. Multibyte text and an out-of-range
        // offset are the two edge cases both copies must answer the same way.
        let source = "let 名字 = 1;\nlet b = 2;\n";
        let mut offset = 0;
        while offset <= source.len() + 3 {
            let expected = crate::build::compile::ets_source_map::line_column(source, offset);
            assert_eq!(
                line_column(source, offset),
                (expected.line, expected.column),
                "offset {offset}"
            );
            offset += 1;
        }
    }
}
