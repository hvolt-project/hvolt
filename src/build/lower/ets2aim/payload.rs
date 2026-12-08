//! The AIM payload of one emitter-shaped source construct: the one place a text payload the
//! component emitter carries turns into AIM nodes.
//!
//! `process_component_build` / `process_ui_syntax` / `process_component_class` keep the payloads
//! of the declarative statements they emit as **text** (`UiNode::create_args`,
//! `UiAttribute::args`, `UiBranch::condition`, `UiLoop::source`/`key`, a builder body's
//! statements). That was the right carrier while those modules produced staged text; a **direct
//! AIM construction** (裁定 A / R7C) needs the same payloads as nodes, and the only honest
//! source is the typed tree the emitter already holds -- re-parsing the text would be the
//! round-trip this migration exists to delete.
//!
//! This module is that conversion, and nothing else: each entry point takes a handle the façade
//! already answers (`Expr`, `BuilderAttribute`, `query::ui::Attribute`, `BlockStatement`) plus
//! the [`TypedInput`] adapter the caller builds **once** from its tree, and lowers through the
//! **shared** lowering the statement half uses (`frontend::lower_expression` /
//! `frontend::lower_statement`), so a payload cannot be built by different code from a
//! statement's expression.
//!
//! | what the emitter spells | the façade's answer | this module |
//! |---|---|---|
//! | `new X({ … }, 1)`'s argument list | `BuilderStatement::arguments`, `Expr::call_arguments` | [`written_arguments`] |
//! | `.width(1)` | `BuilderAttribute`, `query::ui::Attribute` | [`attribute`], [`attribute_of_view`] |
//! | `@Builder` / `@Extend` / `@AnimatableExtend` body | `BlockStatement` | [`body`] |
//! | `CustomDialogController({ … })`'s options object | `Expr` | [`expression`] |
//!
//! A payload outside the shared lowering's slice answers `None` / is skipped rather than being
//! carried as text: an item AIM cannot build is a gap to close in the lowering, not a reason to
//! keep a second spelling.

use crate::aim::node as aim;
use crate::syntax::ast::{BlockStatement, BuilderAttribute, Expr, Item, Items};
use crate::syntax::query::ui::Attribute as ViewAttribute;

use super::frontend::typed_input::TypedInput;
use super::frontend::AstInput as _;
use super::span_at;

/// One written expression as AIM's expression node.
pub(crate) fn expression(
    input: &TypedInput<'_>,
    source: &str,
    expression: &Expr,
) -> Option<aim::Expression> {
    let payload = input.expression(expression.clone())?;
    super::frontend::lower_expression(input, source, payload)
}

/// A written argument list as AIM expressions, in source order.
///
/// A spread is skipped: `aim::Expression` has no spread slot (the same limit
/// `aim::NewExpression` records), and a construction that needs one is a gap in the node set
/// rather than something to spell as text here.
pub(crate) fn written_arguments(
    input: &TypedInput<'_>,
    source: &str,
    written: &[Expr],
) -> Vec<aim::Expression> {
    written
        .iter()
        .filter_map(|argument| expression(input, source, argument))
        .collect()
}

/// One attribute link (`.width(1)`) as AIM's frame attribute: the name, the written count and
/// the lowered arguments.
pub(crate) fn attribute(
    input: &TypedInput<'_>,
    source: &str,
    attribute: &BuilderAttribute,
) -> aim::FrameAttribute {
    let (start, end) = attribute.span();
    aim::FrameAttribute {
        name: attribute.name().to_owned(),
        argument_count: attribute.argument_count(),
        arguments: written_arguments(input, source, &attribute.arguments()),
        span: aim::AimSpan::new(start as u32, end as u32),
    }
}

/// The same for the `syntax/query` view of a link (`query::ui::Attribute`): the name, the count
/// and the range are the query's answers, the expressions are the façade's.
pub(crate) fn attribute_of_view(
    input: &TypedInput<'_>,
    source: &str,
    attribute: &ViewAttribute,
) -> aim::FrameAttribute {
    let (start, end) = attribute.span();
    aim::FrameAttribute {
        name: attribute.name().to_owned(),
        argument_count: attribute.argument_count(),
        arguments: written_arguments(input, source, attribute.arguments()),
        span: aim::AimSpan::new(start as u32, end as u32),
    }
}

/// A whole attribute chain, in source order: the shape `aim::Frame::attributes` and an
/// `@Extend` / `@AnimatableExtend` block both carry.
pub(crate) fn attribute_chain(
    input: &TypedInput<'_>,
    source: &str,
    attributes: Vec<BuilderAttribute>,
) -> Vec<aim::FrameAttribute> {
    attributes
        .into_iter()
        .map(|attribute| self::attribute(input, source, &attribute))
        .collect()
}

/// One decorated function declaration whose body is **declarative**: `@Builder function`,
/// `@Extend` / `@AnimatableExtend` / `@Styles` (a function or a struct member).
///
/// The emitter's own carriers for these are text (`ets::Builder::body`,
/// `ets::ExtendFn::body: Vec<(String, Vec<String>)>`, `params_text`); a direct AIM construction
/// needs the same payloads as nodes, which is what this struct is.
#[derive(Clone)]
pub(crate) struct DeclarativeDeclaration {
    /// Owning struct for a member; None for a top-level function.
    pub(crate) owner: Option<String>,
    /// The declaration's name (`ets::Builder::name` / `ets::ExtendFn::name`).
    pub(crate) name: String,
    /// Where the declaration starts in the **source**: its first decorator's offset, i.e. the
    /// coordinate `ets::ExtendFn::source_order` carries (measured in
    /// `process_ui_syntax.rs:246/295`: `tokens[index].start` of the `@` token).
    pub(crate) start: usize,
    /// `export` on the declaration. `@AnimatableExtend` keeps it in the generated helper
    /// (`export function ...`); `@Extend` is never exported, so it answers `false`.
    pub(crate) exported: bool,
    /// The declared parameter list exactly as written (`width: number`): the generated helper
    /// keeps the declared names and types, and the payload has no structured parameter reader.
    /// A `@Builder`'s parameters are part of its signature, not its body, so this is filled for
    /// every declaration, not only the chain-carrying ones.
    pub(crate) params_text: String,
    /// Every declarative decorator written on the declaration, by name
    /// (`Builder` / `Extend` / `AnimatableExtend` / `Styles`). One function may carry two
    /// (`@Extend @AnimatableExtend`), and the caller has to know which table to build from.
    pub(crate) decorators: Vec<String>,
    /// `@Extend` / `@AnimatableExtend` / `@Styles`: the attribute chain the body declares, in
    /// source order (`.width(w)` …). Empty for a `@Builder` function.
    pub(crate) chain: Vec<aim::FrameAttribute>,
    /// `@Builder` (and any other statement body): the body as AIM items. Empty for the three
    /// chain-carrying decorators, whose body **is** the chain.
    pub(crate) body: Vec<aim::FrameItem>,
}

/// Every declarative declaration in `source`, in source order: top-level functions, the same
/// behind an `export`, and the struct / class members that carry one of the four decorators.
///
/// One parse, one view index, one [`TypedInput`] -- a caller reads the whole file's payloads at
/// once and matches them by `start` (or `name`), so the per-declaration text the emitter keeps
/// never has to be read again.
pub(crate) fn declarative_declarations(source: &str) -> Vec<DeclarativeDeclaration> {
    use crate::syntax::query::decl::Declarations;
    use crate::syntax::query::ui::UiViews;

    let Ok(tree) = crate::syntax::ast::SyntaxTree::parse(source) else {
        return Vec::new();
    };
    if !tree.errors().is_empty() {
        return Vec::new();
    }
    let input = TypedInput::new(&tree);
    let views = UiViews::of(&tree);
    let mut out: Vec<DeclarativeDeclaration> = Vec::new();
    for item in tree.items() {
        declaration_of_item(&input, source, &views, &item, &mut out);
    }
    // A struct's / class's own `@Builder` / `@Extend` **members** are not statements: the
    // declaration index is what reaches them.
    for entry in Declarations::of(&tree).entries() {
        for member in entry.members() {
            let decorators: Vec<crate::syntax::ast::Decorator> = member.decorators().collect();
            let Some(kind) = declarative_kind(&decorators) else {
                continue;
            };
            let decorator_names = declarative_decorators(&decorators);
            let Some(name) = member.name() else {
                continue;
            };
            let Some(start) = decorator_start(&decorators) else {
                continue;
            };
            let Some(block) = member.block_body() else {
                continue;
            };
            let params_text = parameters_text(member.parameters());
            out.push(declarative_body(
                &input,
                source,
                &views,
                kind,
                &block,
                DeclarativeParts {
                    name,
                    owner: entry.name().map(str::to_string),
                    start,
                    exported: false,
                    params_text,
                    decorators: decorator_names,
                },
            ));
        }
    }
    out
}

/// The four decorators the component emitter treats as declarative bodies.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclarativeKind {
    Builder,
    /// `@Extend`, `@AnimatableExtend`, `@Styles`: the body is an attribute chain.
    Chain,
}

fn declarative_kind(decorators: &[crate::syntax::ast::Decorator]) -> Option<DeclarativeKind> {
    let mut kind = None;
    for decorator in decorators {
        match decorator.name().as_deref() {
            // `builderLikeCollection` collects `@Builder` and `@LocalBuilder` alike: both name
            // a builder-like declaration whose body the component emitter expands
            // (`process_ui_syntax.rs::emit_builder`; measured: `fixtures/ui-local-builder`).
            Some("Builder" | "LocalBuilder") => return Some(DeclarativeKind::Builder),
            Some("Extend" | "AnimatableExtend" | "Styles") => kind = Some(DeclarativeKind::Chain),
            _ => {}
        }
    }
    kind
}

/// Every declarative decorator the declaration writes, by the name the tables are keyed on.
fn declarative_decorators(decorators: &[crate::syntax::ast::Decorator]) -> Vec<String> {
    decorators
        .iter()
        .filter_map(|decorator| decorator.name())
        .filter(|name| {
            matches!(
                name.as_str(),
                "Builder" | "LocalBuilder" | "Extend" | "AnimatableExtend" | "Styles"
            )
        })
        .collect()
}

fn decorator_start(decorators: &[crate::syntax::ast::Decorator]) -> Option<usize> {
    decorators.first().map(|decorator| decorator.start())
}

/// One function item: itself, or the declaration behind an `export`.
fn declaration_of_item(
    input: &TypedInput<'_>,
    source: &str,
    views: &crate::syntax::query::ui::UiViews,
    item: &Item,
    out: &mut Vec<DeclarativeDeclaration>,
) {
    use crate::syntax::ast::ItemKind;

    let mut decorators: Vec<crate::syntax::ast::Decorator> = item.decorators().collect();
    let mut inner = item.clone();
    // `@Builder export function …`: the run sits on the export wrapper, the body inside it.
    let mut exported = false;
    if item.kind() == ItemKind::Export {
        let Some(declaration) = item.declaration() else {
            return;
        };
        decorators.extend(declaration.decorators());
        inner = declaration;
        exported = true;
    }
    if !matches!(inner.kind(), ItemKind::Function | ItemKind::ArktsFunction) {
        return;
    }
    let Some(kind) = declarative_kind(&decorators) else {
        return;
    };
    let decorator_names = declarative_decorators(&decorators);
    let Some(name) = inner.name() else {
        return;
    };
    let Some(start) = decorator_start(&decorators) else {
        return;
    };
    let Some(block) = inner.block_body() else {
        return;
    };
    let params_text = parameters_text(inner.parameters());
    out.push(declarative_body(
        input,
        source,
        views,
        kind,
        &block,
        DeclarativeParts {
            name,
            owner: None,
            start,
            exported,
            params_text,
            decorators: decorator_names,
        },
    ));
}

/// The declaration-site facts a body answers, bundled so the reader stays one call per
/// declaration (`clippy::too_many_arguments` and §5.6 both want it that way).
struct DeclarativeParts {
    name: String,
    owner: Option<String>,
    start: usize,
    exported: bool,
    params_text: String,
    decorators: Vec<String>,
}

fn declarative_body(
    input: &TypedInput<'_>,
    source: &str,
    views: &crate::syntax::query::ui::UiViews,
    kind: DeclarativeKind,
    block: &crate::syntax::ast::BlockStatement,
    parts: DeclarativeParts,
) -> DeclarativeDeclaration {
    match kind {
        DeclarativeKind::Builder => DeclarativeDeclaration {
            name: parts.name,
            owner: parts.owner,
            start: parts.start,
            exported: parts.exported,
            params_text: parts.params_text,
            decorators: parts.decorators,
            chain: Vec::new(),
            body: super::build::body_items(input, source, views, block),
        },
        DeclarativeKind::Chain => DeclarativeDeclaration {
            name: parts.name,
            owner: parts.owner,
            start: parts.start,
            exported: parts.exported,
            params_text: parts.params_text,
            decorators: parts.decorators,
            chain: extend_chain(input, source, block),
            body: Vec::new(),
        },
    }
}

/// The declared parameter list as written, joined the way the emitter's `params_text` spells it
/// (the source slice between the parentheses, one `, ` between entries).
fn parameters_text(parameters: crate::syntax::ast::Parameters) -> String {
    parameters
        .map(|parameter| parameter.text().trim().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `@Extend(Text) function f() { .width(1).height(2) }`: the chain spans the body's
/// `ExtendAttributeStatement`s, which is why it is collected rather than read from one node.
fn extend_chain(
    input: &TypedInput<'_>,
    source: &str,
    block: &crate::syntax::ast::BlockStatement,
) -> Vec<aim::FrameAttribute> {
    use crate::syntax::ast::StatementShape;

    let mut chain: Vec<aim::FrameAttribute> = Vec::new();
    for item in block.items() {
        let Some(StatementShape::ExtendAttribute(statement)) = item.statement_shape() else {
            continue;
        };
        chain.extend(attribute_chain(input, source, statement.attributes()));
    }
    chain
}

/// A block's statements as AIM's block: one statement per item, through the shared lowering.
///
/// `None` when any statement is outside the slice -- a body is one unit, and half of it is not a
/// body. The directive prologue is empty: a builder / extension function's directives are
/// `aim::DirectiveFlags` on the declaration, not block directives.
pub(crate) fn body(
    input: &TypedInput<'_>,
    source: &str,
    block: &BlockStatement,
) -> Option<aim::Block> {
    let (start, end) = block.span();
    let statements = statements(input, source, block.items())?;
    Some(aim::Block {
        directives: Vec::new(),
        statements,
        span: span_at(start, end.saturating_sub(start)),
    })
}

/// A statement list as AIM statements, in source order: the tail of a body a caller already
/// holds as [`Items`].
pub(crate) fn statements(
    input: &TypedInput<'_>,
    source: &str,
    items: Items,
) -> Option<Vec<aim::Statement>> {
    let mut statements = Vec::new();
    for item in items {
        statements.push(super::frontend::lower_statement(input, source, item)?);
    }
    Some(statements)
}

/// One item as the statement it stands for, through the shared lowering.
pub(crate) fn statement(
    input: &TypedInput<'_>,
    source: &str,
    item: Item,
) -> Option<aim::Statement> {
    super::frontend::lower_statement(input, source, item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::ast::{StatementShape, SyntaxTree};

    fn tree_of(source: &str) -> SyntaxTree {
        SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"))
    }

    /// `.width(16)` / `.reuse({ … })`: the name, the written count and the AIM arguments.
    #[test]
    fn an_attribute_carries_its_arguments_as_aim_nodes() {
        let source = "Column().width(16).reuse({ id: 'a' }) { }";
        let tree = tree_of(source);
        let input = TypedInput::new(&tree);
        let item = tree.items().next().expect("one item");
        let Some(StatementShape::Builder(builder)) = item.statement_shape() else {
            panic!("expected a builder statement");
        };
        let attributes = attribute_chain(&input, source, builder.attributes());
        assert_eq!(attributes.len(), 2);
        assert_eq!(attributes[0].name, "width");
        assert_eq!(attributes[0].argument_count, 1);
        assert!(matches!(
            attributes[0].arguments.as_slice(),
            [aim::Expression::Numeric(_)]
        ));
        assert_eq!(attributes[1].name, "reuse");
        assert!(matches!(
            attributes[1].arguments.as_slice(),
            [aim::Expression::Object(_)]
        ));
        // The range is the link's own, `.` through the closing `)`.
        assert_eq!(
            &source[attributes[0].span.start as usize..attributes[0].span.end as usize],
            ".width(16)"
        );
    }

    /// A body becomes an AIM block: `@Builder` / `@Extend` / `@AnimatableExtend` all hand one
    /// over, and the statements are the shared lowering's.
    #[test]
    fn a_body_becomes_an_aim_block() {
        let source = "\
@Builder
function card(value: string) {
  Text(value)
}
";
        let tree = tree_of(source);
        let input = TypedInput::new(&tree);
        let item = tree.items().next().expect("one item");
        let block = item.block_body().expect("a body");
        let body = body(&input, source, &block).expect("the body lowers");
        assert_eq!(body.statements.len(), 1);
        assert!(matches!(body.statements[0], aim::Statement::Expression(_)));
        assert!(body.directives.is_empty());
    }

    /// The four declarative declarations of a file, by the coordinate the emitter already keeps:
    /// `@Extend` / `@AnimatableExtend` answer their attribute **chain** as AIM, `@Builder` its
    /// body as AIM items, and `name`/`start` line up with `ets::ExtendFn::name`/`source_order`.
    #[test]
    fn declarative_declarations_carry_the_chain_and_the_body() {
        let source = "\
@Extend(Text)
function wide(size: number) {
  .width(size)
  .height(size)
}

@AnimatableExtend(Text)
function animOpacity(value: number) {
  .opacity(value)
}

@Builder
function card(value: string) {
  Column() {
    Text(value)
  }
}
";
        let declarations = declarative_declarations(source);
        let names: Vec<&str> = declarations.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["wide", "animOpacity", "card"]);
        // The coordinate the component reader reports is the **first decorator's** offset.
        assert_eq!(
            declarations[0].start,
            source.find("@Extend").expect("@Extend")
        );
        assert_eq!(
            declarations[1].start,
            source.find("@AnimatableExtend").expect("@AnimatableExtend")
        );
        // `@Extend`: the chain is the payload, the body is not a statement list.
        assert_eq!(declarations[0].chain.len(), 2);
        assert_eq!(declarations[0].chain[0].name, "width");
        assert_eq!(declarations[0].chain[1].name, "height");
        assert!(matches!(
            declarations[0].chain[0].arguments.as_slice(),
            [aim::Expression::Identifier(_)]
        ));
        assert!(declarations[0].body.is_empty());
        assert_eq!(declarations[1].chain.len(), 1);
        // `@Builder`: the body is the payload.
        assert!(declarations[2].chain.is_empty());
        assert_eq!(declarations[2].body.len(), 1);
        let aim::FrameItem::Frame(column) = &declarations[2].body[0] else {
            panic!("expected the builder body's frame");
        };
        assert_eq!(column.view_class, "Column");
        assert_eq!(column.children.len(), 1);
    }

    /// The dialog payload is one expression: `CustomDialogController({ … })` lowers as the call
    /// whose first argument is the options object -- the shape
    /// `process_component_build`'s dialog arm constructs.
    #[test]
    fn an_expression_becomes_an_aim_expression() {
        let source = "CustomDialogController({ builder: MyDialog, autoCancel: true });";
        let tree = tree_of(source);
        let input = TypedInput::new(&tree);
        let item = tree.items().next().expect("one item");
        let Some(StatementShape::Expression(statement)) = item.statement_shape() else {
            panic!("expected an expression statement");
        };
        let written = statement.expression().expect("an expression");
        let aim::Expression::Call(call) = expression(&input, source, &written).expect("lowers")
        else {
            panic!("expected a call");
        };
        assert!(matches!(
            call.arguments.as_slice(),
            [aim::Argument::Expression(aim::Expression::Object(_))]
        ));
    }
}
