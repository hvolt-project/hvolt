//! C11 — the typed UI tree: one ArkUI construction and what it carries.
//!
//! The rules that used to read the rewritten `UiView` text now read this tree. A
//! `builder_statement` already answers the construction's name (`BuilderStatement::name`), its
//! own arguments (`arguments`), its attribute chain (`attributes`) and its block (`block`), so
//! no callback text is inserted and every offset below is a **source** offset.
//!
//! Two spellings, one node: `Column() { … }` is a `builder_statement`, while a construction
//! **without** a block (`Text('x')`, `Child({ model: this.plain })`) is an expression statement
//! whose chain starts with the component call. Both become one [`UiNode`], because a child
//! component is a child either way (the `oxc` arm's `child_count` counts the block-less ones as
//! the parent's direct children too).
//!
//! [`UiNode::direct`] records the half the `oxc` arm reports on but the flattened tree would lose:
//! a child written straight in the component's block is a direct child (`10905220` counts those),
//! while one inside an `if` / loop / `try` is reachable by the nesting and restricted-children
//! rules but is not a direct child of the component.

use crate::syntax::ast::{
    AtomKind, BlockStatement, BuilderStatement, Expr, ExprTree, Item, LiteralClass, StatementShape,
    SuffixOp,
};

/// One argument of a construction or of an attribute link, as the UI rules read it.
#[derive(Clone, Default)]
pub(crate) struct ArgFacts {
    /// First byte of the argument.
    pub(crate) start: usize,
    /// The literal class when the argument is a bare literal: `"string"` / `"number"` /
    /// `"boolean"`.
    pub(crate) literal: Option<&'static str>,
    /// The bare identifier the argument writes, `$name` included.
    pub(crate) identifier: Option<String>,
    /// The tie to the argument's own bytes: `[start, end)`.
    pub(crate) end: usize,
    /// The member chain the argument writes: `ToggleType.Switch` → `["ToggleType", "Switch"]`.
    pub(crate) chain: Option<Vec<String>>,
    /// `...xs` — the argument is a spread.
    pub(crate) spread: bool,
    /// `this.a.b` → `Some("a.b")`.
    pub(crate) this_path: Option<String>,
    /// `x!!` / `this.a!!` — the shape `checkIfNeedDollarEvent` keys on.
    pub(crate) double_non_null: bool,
    /// `this.X!!` → `Some("X")`.
    pub(crate) this_double_non_null: Option<String>,
    /// The entries when the argument is an object literal (`{ a: 1 }`).
    pub(crate) object: Option<Vec<EntryFacts>>,
}

/// One object-literal entry, as the UI rules read it.
#[derive(Clone, Default)]
pub(crate) struct EntryFacts {
    /// The key's spelling without quotes; `None` for a spread. A computed key keeps its text.
    pub(crate) key: Option<String>,
    /// `true` when the key was written as a string literal (`'a-b': 1`): the `$` event rule skips
    /// those (`PropertyKey::StringLiteral` in the `oxc` arm).
    pub(crate) quoted: bool,
    pub(crate) key_start: Option<usize>,
    pub(crate) key_end: Option<usize>,
    pub(crate) shorthand: bool,
    pub(crate) method: bool,
    pub(crate) spread: bool,
    pub(crate) value: Option<ArgFacts>,
}

/// One attribute link: `.reuseId('r')`.
pub(crate) struct UiAttr {
    pub(crate) name: String,
    /// The anchor a violation reports at: the attribute name's first byte.
    pub(crate) anchor: usize,
}

/// One declarative child: the construction's name and start, its own arguments, its attribute
/// links, and the children its block holds.
pub(crate) struct UiNode {
    pub(crate) name: String,
    pub(crate) start: usize,
    /// `true` when the construction is a direct statement of the enclosing block (not one inside
    /// an `if` / loop / `try`).
    pub(crate) direct: bool,
    pub(crate) args: Vec<ArgFacts>,
    pub(crate) attributes: Vec<UiAttr>,
    pub(crate) children: Vec<UiNode>,
}

/// The children of one component block, in source order.
pub(crate) fn nodes_of_block(source: &str, block: &BlockStatement) -> Vec<UiNode> {
    let mut out = Vec::new();
    for item in block.items() {
        nodes_of_item(source, &item, true, &mut out);
    }
    out
}

/// The children of one `builder_block`.
fn nodes_of_builder_block(source: &str, block: &crate::syntax::ast::BuilderBlock) -> Vec<UiNode> {
    let mut out = Vec::new();
    for item in block.statements() {
        nodes_of_item(source, &item, true, &mut out);
    }
    out
}

/// Every construction one statement holds, at any nesting depth: a child inside an `if` / loop /
/// `try` is still a child of the component whose block holds that statement.
pub(crate) fn nodes_of_item(source: &str, item: &Item, direct: bool, out: &mut Vec<UiNode>) {
    match item.statement_shape() {
        Some(StatementShape::Builder(builder)) => {
            if let Some(node) = node_of_builder(source, &builder, direct) {
                out.push(node);
            }
        }
        Some(StatementShape::Expression(statement)) => {
            if let Some(expression) = statement.first_expression() {
                if let Some(node) = node_of_expression(&expression, direct) {
                    out.push(node);
                }
            }
        }
        Some(StatementShape::If(statement)) => {
            for side in [statement.consequent(), statement.alternate()]
                .into_iter()
                .flatten()
            {
                nodes_of_item(source, &side, false, out);
            }
        }
        Some(StatementShape::For(statement)) => {
            if let Some(body) = statement.body() {
                nodes_of_item(source, &body, false, out);
            }
        }
        Some(StatementShape::ForIn(statement)) => {
            if let Some(body) = statement.body() {
                nodes_of_item(source, &body, false, out);
            }
        }
        Some(StatementShape::While(statement)) => {
            if let Some(body) = statement.body() {
                nodes_of_item(source, &body, false, out);
            }
        }
        Some(StatementShape::DoWhile(statement)) => {
            if let Some(body) = statement.body() {
                nodes_of_item(source, &body, false, out);
            }
        }
        Some(StatementShape::Switch(statement)) => {
            for clause in statement.clauses() {
                for inner in clause.statements() {
                    nodes_of_item(source, &inner, false, out);
                }
            }
        }
        Some(StatementShape::Try(statement)) => {
            for block in [statement.block(), statement.finalizer()]
                .into_iter()
                .flatten()
            {
                for inner in block.block_items() {
                    nodes_of_item(source, &inner, false, out);
                }
            }
            if let Some(handler) = statement.handler() {
                if let Some(body) = handler.body() {
                    for inner in body.block_items() {
                        nodes_of_item(source, &inner, false, out);
                    }
                }
            }
        }
        Some(StatementShape::Block(block)) => {
            for inner in block.items() {
                nodes_of_item(source, &inner, false, out);
            }
        }
        Some(StatementShape::Labeled(statement)) => {
            if let Some(body) = statement.body() {
                nodes_of_item(source, &body, false, out);
            }
        }
        Some(StatementShape::With(statement)) => {
            if let Some(body) = statement.body() {
                nodes_of_item(source, &body, false, out);
            }
        }
        _ => {}
    }
}

/// The children of one `builder_statement`.
fn node_of_builder(source: &str, builder: &BuilderStatement, direct: bool) -> Option<UiNode> {
    let name = builder.name()?;
    let (start, _) = builder.span();
    let args = builder.arguments().iter().map(arg_facts).collect();
    let attributes = builder
        .attributes()
        .into_iter()
        .map(|attribute| UiAttr {
            anchor: attribute_anchor(source, attribute.span(), attribute.name()),
            name: attribute.name().to_string(),
        })
        .collect();
    let children = builder
        .block()
        .map(|block| nodes_of_builder_block(source, &block))
        .unwrap_or_default();
    Some(UiNode {
        name,
        start,
        direct,
        args,
        attributes,
        children,
    })
}

/// A construction **without** a block: the expression statement's chain starts with the
/// component call, the construction's own arguments are that call's, and the attribute links
/// are the `.name(…)` steps that follow it (`Text('x').missingAttr(true)`).
fn node_of_expression(expression: &Expr, direct: bool) -> Option<UiNode> {
    let tree = expression.tree();
    let suffixes = tree.suffixes();
    let first = *suffixes.first()?;
    if first.operator() != SuffixOp::Call {
        return None;
    }
    let base = first.base();
    let atom = base.atom()?;
    let name = atom.identifier()?;
    let start = base.span().0;
    let args = first.arguments().iter().map(argument_facts).collect();
    // The suffix list is innermost first, so the steps after the construction's own call are
    // its attribute links. A member step only counts when the chain calls it — `Text('x').length`
    // is a property read, not an attribute — and a private name is never one. The anchor is the
    // attribute name (the `oxc` arm's `attribute_violations` reports there too).
    let mut attributes = Vec::new();
    for (index, step) in suffixes.iter().enumerate().skip(1) {
        if step.operator() != SuffixOp::Member || step.is_private_name() {
            continue;
        }
        let called = suffixes
            .get(index + 1)
            .is_some_and(|next| next.operator() == SuffixOp::Call);
        if !called {
            continue;
        }
        let Some(member) = step.member_name() else {
            continue;
        };
        let text = step.node().text();
        let relative = text.rfind(member.as_str()).unwrap_or(0);
        attributes.push(UiAttr {
            anchor: step.node().start() + relative,
            name: member,
        });
    }
    Some(UiNode {
        name,
        start,
        direct,
        args,
        attributes,
        children: Vec::new(),
    })
}

/// Where the start of `name` sits inside `span` (a `BuilderAttribute` range starts at the `.`),
/// falling back to the byte after the dot.
fn attribute_anchor(source: &str, span: (usize, usize), name: &str) -> usize {
    source
        .get(span.0..span.1)
        .and_then(|text| text.find(name))
        .map(|found| span.0 + found)
        .unwrap_or(span.0.saturating_add(1))
}

pub(crate) fn arg_facts(expression: &Expr) -> ArgFacts {
    arg_facts_of(&expression.tree())
}

pub(crate) fn argument_facts(argument: &crate::syntax::ast::Argument) -> ArgFacts {
    match argument {
        crate::syntax::ast::Argument::Expression(expression) => arg_facts(expression),
        crate::syntax::ast::Argument::Spread(spread) => ArgFacts {
            start: spread.span().0,
            end: spread.span().1,
            spread: true,
            ..ArgFacts::default()
        },
    }
}

fn arg_facts_of(tree: &ExprTree) -> ArgFacts {
    ArgFacts {
        start: tree.span().0,
        end: tree.span().1,
        literal: literal_class(tree),
        identifier: single_identifier(tree),
        chain: member_chain(tree),
        spread: false,
        this_path: this_path(tree),
        double_non_null: double_non_null(tree),
        this_double_non_null: this_double_non_null(tree),
        object: object_entries(tree),
    }
}

/// The literal spelling a type error prints, for a bare literal argument only.
fn literal_class(tree: &ExprTree) -> Option<&'static str> {
    if !tree.suffixes().is_empty() {
        return None;
    }
    let atom = tree.atom()?;
    match atom.literal_class()? {
        LiteralClass::String | LiteralClass::Template => Some("string"),
        LiteralClass::Number => Some("number"),
        LiteralClass::Boolean => Some("boolean"),
        _ => None,
    }
}

fn single_identifier(tree: &ExprTree) -> Option<String> {
    if !tree.suffixes().is_empty() {
        return None;
    }
    tree.atom()?.identifier()
}

/// `this.a.b` → `"a.b"`: the member steps back to the `this` atom, in written order.
fn this_path(tree: &ExprTree) -> Option<String> {
    let mut names: Vec<String> = Vec::new();
    let mut current = tree;
    loop {
        match current {
            ExprTree::Suffix(suffix) if suffix.operator() == SuffixOp::Member => {
                names.push(suffix.member_name()?);
                current = suffix.base();
            }
            _ if current
                .atom()
                .is_some_and(|atom| atom.kind() == Some(AtomKind::This)) =>
            {
                break
            }
            _ => return None,
        }
    }
    if names.is_empty() {
        return None;
    }
    names.reverse();
    Some(names.join("."))
}

fn strip_non_null(tree: &ExprTree) -> Option<&ExprTree> {
    match tree {
        ExprTree::Suffix(suffix) if suffix.operator() == SuffixOp::NonNull => Some(suffix.base()),
        _ => None,
    }
}

/// `identifier` or `a.b` followed by exactly two `!` suffixes.
fn double_non_null(tree: &ExprTree) -> bool {
    let Some(inner) = strip_non_null(tree) else {
        return false;
    };
    let Some(inner) = strip_non_null(inner) else {
        return false;
    };
    match inner {
        ExprTree::Suffix(suffix) => suffix.operator() == SuffixOp::Member,
        _ => inner.atom().is_some_and(|atom| atom.identifier().is_some()),
    }
}

/// `this.X!!` → `Some("X")`.
fn this_double_non_null(tree: &ExprTree) -> Option<String> {
    let inner = strip_non_null(tree)?;
    let inner = strip_non_null(inner)?;
    let ExprTree::Suffix(suffix) = inner else {
        return None;
    };
    if suffix.operator() != SuffixOp::Member {
        return None;
    }
    match suffix.base().atom() {
        Some(atom) if atom.kind() == Some(AtomKind::This) => suffix.member_name(),
        _ => None,
    }
}

/// The written member chain of a plain `a.b.c` argument: base identifier first.
fn member_chain(tree: &ExprTree) -> Option<Vec<String>> {
    let mut names: Vec<String> = Vec::new();
    let mut current = tree;
    loop {
        match current {
            ExprTree::Suffix(suffix) if suffix.operator() == SuffixOp::Member => {
                names.push(suffix.member_name()?);
                current = suffix.base();
            }
            _ => {
                names.push(current.atom()?.identifier()?);
                break;
            }
        }
    }
    names.reverse();
    Some(names)
}

/// The entries when the tree is an object literal (`{ a: 1 }`).
pub(crate) fn object_entries_of(tree: &ExprTree) -> Option<Vec<EntryFacts>> {
    object_entries(tree)
}

fn object_entries(tree: &ExprTree) -> Option<Vec<EntryFacts>> {
    if !tree.suffixes().is_empty() {
        return None;
    }
    let atom = tree.atom()?;
    if atom.kind() != Some(AtomKind::Object) {
        return None;
    }
    Some(
        atom.object_entries()
            .iter()
            .map(|entry| EntryFacts {
                key: entry.key_text().as_deref().and_then(cooked_key),
                quoted: entry.key_text().as_deref().is_some_and(is_quoted_key),
                key_start: entry.key_span().map(|span| span.0),
                key_end: entry.key_span().map(|span| span.1),
                shorthand: entry.is_shorthand(),
                method: entry.is_method(),
                spread: entry.is_spread(),
                value: entry.value().as_ref().map(arg_facts),
            })
            .collect(),
    )
}

fn is_quoted_key(text: &str) -> bool {
    text.starts_with('"') || text.starts_with('\'')
}

/// The key's spelled name: a quoted key loses its quotes, a computed key keeps its expression
/// text (the `oxc` arm's `static_name` answers `None` for those, and no rule here keys on them).
fn cooked_key(text: &str) -> Option<String> {
    if let Some(rest) = text.strip_prefix('\'') {
        return rest.strip_suffix('\'').map(|inner| inner.to_string());
    }
    if let Some(rest) = text.strip_prefix('"') {
        return rest.strip_suffix('"').map(|inner| inner.to_string());
    }
    if text.is_empty() {
        return None;
    }
    Some(text.to_string())
}
