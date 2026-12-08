//! M5 — the ArkUI attribute chain: which attribute a declarative child carries.
//!
//! Rule #30 (`reuse_attribute`) asks one question about the **attribute chain**: does the child
//! component's construction call carry `.reuseId(…)` / `.reuse(…)`, and with how many arguments?
//! The decorator half of that rule (`@ReusableV2` on the child's `struct`) is M1's
//! (`query::decorators`); this module is the other half.
//!
//! ## The two spellings the grammar has
//!
//! ArkUI's declarative block is its own grammar rule (`typescript.abnf:1310`):
//!
//! ```text
//! builder_statement = identifier _ arguments _
//!                     *( _ ( dot _ property_identifier _ arguments ) ) _
//!                     builder_block _
//!                     *( _ ( dot _ property_identifier _ arguments ) )
//! ```
//!
//! So the attribute chain sits in **two** places around the block, and the rule says both:
//! `Column().width(x) { … }` is the pre-block spelling, `Row() { … }.width('100%')` the
//! post-block one (the common one in this tree), `Column() { … }` the chain-free one.
//!
//! A child **without** a block (`ReusableChild().reuseId('a')`) is a different rule: the grammar
//! writes it as an `expression_statement` whose expression is a call chain. Missing that spelling
//! was not a detail — it is the spelling rule #30 actually judges in `fixtures/reuse-attribute-v2`,
//! and a query that only read `builder_statement`s answered "no chain" for every real input
//! (measured: 2714 builder statements / 0 attributes).
//!
//! ## Where the answers come from
//!
//! This module is a **consumer of the facade**, not a reader of L0:
//!
//! * a construction **with** a block is [`StatementShape::Builder`]; its payload
//!   ([`BuilderStatement`]) answers the name, the arguments, the block and the whole chain
//!   (`BuilderStatement::attributes`), the pre-block and post-block segments already merged into
//!   source order;
//! * a construction **without** a block is [`StatementShape::Expression`]; its chain is **not**
//!   re-derived here — the grammar nests it left-recursively and the facade already flattens it
//!   (`ast::prec`, `Expr::tails`). This module does the one thing the facade has no opinion
//!   about: pairing a `Member` step with the `Call` step after it into an [`Attribute`];
//! * the whole-file walk is [`SyntaxTree::statement_items`].
//!
//! No raw node kind is matched in this file — the file does not name the generated kind enum
//! at all, which is the mechanical form of "the rules above this layer stay off L0"
//! (`TYPED-AST-DESIGN` §1.3).
//!
//! ## The corpus gate
//!
//! `tests::every_builder_statement_in_the_corpus_is_a_view` walks the fixture corpus on both
//! readings at once — the facade's [`BuilderStatement`] payload and this module's views — and
//! holds them against each other, so a statement or a link either side reports and the other
//! misses turns the test red instead of disappearing. The DOT-level half of the conservation
//! argument lives next to the payload it checks
//! (`ast::tests::every_dot_in_a_builder_statement_belongs_to_an_attribute`).

use crate::syntax::ast::{
    BuilderStatement, Expr, ExprTailKind, ExpressionStatement, StatementShape, SyntaxTree,
};

pub(crate) type SpanKey = (usize, usize);

/// One link of an attribute chain: `.reuseId('a')`.
// No `PartialEq`/`Eq`: the payload this type now carries is a façade `Expr`, which implements
// neither (the same reason `BuilderAttribute` lost them). Consumers read fields, not whole views.
#[derive(Debug, Clone)]
pub(crate) struct Attribute {
    name: String,
    /// The `ARGUMENTS` node's direct `EXPRESSION` / `SPREAD_ELEMENT` children. `foo()` is 0.
    argument_count: usize,
    /// The link's argument expressions, in source order (spreads excluded, the facade's own
    /// `BuilderAttribute::arguments`). A caller that builds AIM from a link
    /// (`ets2aim::payload`) lowers these; the count above is what rule #30 asks about.
    arguments: Vec<Expr>,
    /// From the `.` to the end of its `arguments`.
    span: SpanKey,
}

// `name` and `has_argument` are read by rule #30; `argument_count` and `span` joined them when
// `ets2aim::build` started carrying a frame's attribute chain (`aim::FrameAttribute` keeps the
// count and the range, which are the two facts the facade answers). The accessors still marked
// `#[cfg(test)]` are the ones only this file's `mod tests` reads.
impl Attribute {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn argument_count(&self) -> usize {
        self.argument_count
    }

    /// Rule #30's own guard: `r && 0 < e.arguments.length` — the reference only judges an
    /// attribute that carries at least one argument.
    pub(crate) fn has_argument(&self) -> bool {
        self.argument_count > 0
    }

    pub(crate) fn span(&self) -> SpanKey {
        self.span
    }

    /// The link's argument expressions, in source order.
    pub(crate) fn arguments(&self) -> &[Expr] {
        &self.arguments
    }
}

/// One declarative construction: the child's name, its chain, and its block.
#[derive(Debug, Clone)]
pub(crate) struct View {
    name: String,
    /// The name token's range — the anchor the reference reports a violation at
    /// (`call.start`, the child's own `getStart()`).
    span: SpanKey,
    attributes: Vec<Attribute>,
}

impl View {
    /// The child component's name (`Column`, `ReusableChild`).
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn start(&self) -> usize {
        self.span.0
    }

    /// The chain, **in source order**: pre-block links first, then the post-block ones. Merging
    /// the two segments here is what makes "does this child carry `.reuseId`?" one question.
    pub(crate) fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    #[cfg(test)]
    pub(crate) fn attribute_names(&self) -> impl Iterator<Item = &str> {
        self.attributes.iter().map(Attribute::name)
    }

    /// The first link with that name, arguments and all.
    #[cfg(test)]
    pub(crate) fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes
            .iter()
            .find(|attribute| attribute.name == name)
    }

    #[cfg(test)]
    pub(crate) fn has_attribute(&self, name: &str) -> bool {
        self.attribute(name).is_some()
    }
}

/// Every declarative construction in one file, in source order.
#[derive(Debug, Clone, Default)]
pub(crate) struct UiViews {
    views: Vec<View>,
}

impl UiViews {
    /// One walk of the file, collecting the **two spellings** the grammar has for a declarative
    /// construction:
    ///
    /// * a [`StatementShape::Builder`] — the child carries a block (`Column() { … }`,
    ///   `Row() { … }.width('100%')`); the payload answers everything, nothing is matched here;
    /// * a [`StatementShape::Expression`] whose expression is a call chain — the child carries
    ///   **no** block (`ReusableChild().reuseId('a')`), which is the spelling rule #30 actually
    ///   judges in `fixtures/reuse-attribute-v2`.
    ///
    /// Missing the second spelling was not a detail: a block-less child is where `.reuseId(…)`
    /// lives in practice, so a query that only read `builder_statement`s answered "no chain"
    /// for every real input.
    pub(crate) fn of(tree: &SyntaxTree) -> UiViews {
        let mut views: Vec<View> = Vec::new();
        for item in tree.statement_items() {
            let view = match item.statement_shape() {
                Some(StatementShape::Builder(builder)) => view_of(&builder),
                Some(StatementShape::Expression(statement)) => chain_view(&statement),
                _ => None,
            };
            if let Some(view) = view {
                views.push(view);
            }
        }
        views.sort_by_key(View::start);
        UiViews { views }
    }

    pub(crate) fn all(&self) -> &[View] {
        &self.views
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.views.len()
    }

    /// The constructions named `<name>` — `Column`, or a project's own `ReusableChild`.
    #[cfg(test)]
    pub(crate) fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a View> {
        self.views.iter().filter(move |view| view.name == name)
    }

    /// The constructions whose chain carries `<attribute>` at all.
    #[cfg(test)]
    pub(crate) fn with_attribute<'a>(
        &'a self,
        attribute: &'a str,
    ) -> impl Iterator<Item = &'a View> {
        self.views
            .iter()
            .filter(move |view| view.has_attribute(attribute))
    }

    /// Every link named `<attribute>`, with the view it belongs to: `(view, attribute)`.
    ///
    /// This is the shape rule #30 reads — the pair, not the link alone, because the anchor is
    /// the child and the guard ("at least one argument") is on the link.
    #[cfg(test)]
    pub(crate) fn attributes_named<'a>(
        &'a self,
        attribute: &'a str,
    ) -> impl Iterator<Item = (&'a View, &'a Attribute)> {
        self.views.iter().flat_map(move |view| {
            view.attributes
                .iter()
                .filter(move |link| link.name == attribute)
                .map(move |link| (view, link))
        })
    }

    /// `(voices, links)` — the two numbers the corpus gate pins.
    #[cfg(test)]
    pub(crate) fn census(&self) -> (usize, usize) {
        (
            self.views.len(),
            self.views.iter().map(|view| view.attributes.len()).sum(),
        )
    }
}

/// A construction **with** a block, read off the facade's payload.
///
/// Everything here is one accessor call: the node-level walk that used to happen in this module
/// (`view_of`) moved into `ast::shape`, so a builder statement's four payloads are answered once
/// and every consumer of them — this query, the rule above it — reads the same answer.
fn view_of(builder: &BuilderStatement) -> Option<View> {
    let name = builder.name()?;
    let attributes: Vec<Attribute> = builder
        .attributes()
        .into_iter()
        .map(|link| Attribute {
            name: link.name().to_owned(),
            argument_count: link.argument_count(),
            arguments: link.arguments(),
            span: link.span(),
        })
        .collect();
    Some(View {
        name,
        span: builder.span(),
        attributes,
    })
}

/// A construction **without** a block: `ReusableChild().reuseId('a')`.
///
/// The expression is a call chain, and the chain is **not** re-derived here: the grammar nests
/// it left-recursively and the facade already flattens it (`ast::prec`, `Expr::tails`), so this
/// reads head + tails and does the one thing the facade has no opinion about — pairing a
/// `Member` step with the `Call` step after it into an *attribute*.
///
/// The head must be a plain name (`A()`), not `this` / a subscript: `this.foo()` and
/// `a[i]()` are method calls, never a child component.
fn chain_view(statement: &ExpressionStatement) -> Option<View> {
    let expression = statement.first_expression()?;
    // The head is an **identifier** (`Expr::identifier` answers `None` for `this`, `super` and
    // every literal), which is the same guard the emitter's own chain reader applies: `this.foo()`
    // is a method call, never a child component.
    let name = expression.identifier()?;
    let start = expression.start();
    let tails = expression.tails();
    // `Names.Card({ … })`: a child reached through a namespace import. The qualified name is the
    // component and the call is the construction (`fixtures/_namespace-import-child`), and the
    // chain is exactly `head . property ( … )` -- anything after that call is outside this rule,
    // the same boundary the emitter's reader has.
    if tails.len() == 2 && tails[0].kind() == ExprTailKind::Member {
        let property = tails[0].member_name()?;
        if tails[1].kind() != ExprTailKind::Call {
            return None;
        }
        return Some(View {
            name: format!("{name}.{property}"),
            span: (start, start + name.len()),
            attributes: Vec::new(),
        });
    }
    // The construction itself: `A(…)`.
    if tails.first()?.kind() != ExprTailKind::Call {
        return None;
    }
    let mut attributes: Vec<Attribute> = Vec::new();
    let mut index = 1usize;
    while index < tails.len() {
        let member = &tails[index];
        if member.kind() != ExprTailKind::Member {
            break;
        }
        let Some(property) = member.member_name() else {
            break;
        };
        let Some(call) = tails.get(index + 1) else {
            break;
        };
        if call.kind() != ExprTailKind::Call {
            // `.name` without a call is a property read, not an attribute.
            break;
        }
        // The reference's guard is `0 < e.arguments.length`, and a spread is an argument:
        // `Expr::call_arguments()` drops `SPREAD_ELEMENT` by design (it is not an `Expr`), so
        // the count comes from the tail's own counter — the same one the builder half uses.
        attributes.push(Attribute {
            name: property,
            argument_count: call.argument_count(),
            arguments: call.call_arguments(),
            span: (member.node().start(), call.node().end()),
        });
        index += 2;
    }
    let span = (start, start + name.len());
    Some(View {
        name,
        span,
        attributes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many direct statements the block of the construction written at `anchor` holds, read
    /// through the façade (the view no longer carries the count: nothing above the query layer
    /// asked for it).
    fn block_len(source: &str, anchor: &str) -> Option<usize> {
        let tree = SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
        let start = source.find(anchor)?;
        for item in tree.statement_items() {
            let Some(StatementShape::Builder(builder)) = item.statement_shape() else {
                continue;
            };
            if builder.span().0 != start {
                continue;
            }
            return builder.block().map(|block| block.len());
        }
        None
    }

    fn views(source: &str) -> UiViews {
        UiViews::of(
            &SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}")),
        )
    }

    /// The three spellings the grammar allows, in one file: the chain before the block, after
    /// the block, and no chain at all. The post-block one is the common spelling in this tree
    /// (129 of 169 sites).
    ///
    /// `Text('x')` is **not** a view: without a block it is an expression statement, which is
    /// what the grammar says and what the count here pins.
    #[test]
    fn the_chain_is_read_on_both_sides_of_the_block() {
        let source = "\
@Component
struct S {
  build() {
    Column().width(1).justifyContent(2) {
      Text('x')
      Row() {
        Text('y')
      }.width('100%').reuseId('r')
      flexGrow(3) {
        Text('z')
      }
    }
  }
}
";
        let all = views(source);
        // Two spellings, one list: the three block-bearing constructions are builder
        // statements, and the three `Text(…)` are block-less chain views. Source order is the
        // order they must come out in.
        let names: Vec<&str> = all.all().iter().map(View::name).collect();
        assert_eq!(
            names,
            vec!["Column", "Text", "Row", "Text", "flexGrow", "Text"],
            "a block-bearing child and a block-less one are both constructions"
        );

        let column = all.named("Column").next().expect("the outer Column");
        assert_eq!(
            column.attribute_names().collect::<Vec<_>>(),
            vec!["width", "justifyContent"],
            "the pre-block chain keeps its source order"
        );
        assert_eq!(
            block_len(source, "Column()"),
            Some(3),
            "three direct statements in the block, read through the facade"
        );
        assert_eq!(column.attribute("width").unwrap().argument_count(), 1);
        assert_eq!(column.start(), source.find("Column()").unwrap());

        let row = all.named("Row").next().expect("the inner Row");
        assert_eq!(
            row.attribute_names().collect::<Vec<_>>(),
            vec!["width", "reuseId"],
            "the post-block chain is the same question"
        );
        assert!(row.has_attribute("reuseId"));
        assert_eq!(
            row.attribute("reuseId").unwrap().span().0,
            source.find(".reuseId").unwrap()
        );
        assert_eq!(
            all.named("Text").count(),
            3,
            "`Text(…)` has no block, it is a chain"
        );
        assert_eq!(all.census(), (6, 4));
        assert_eq!(
            all.with_attribute("reuseId")
                .map(View::name)
                .collect::<Vec<_>>(),
            vec!["Row"],
            "exactly one construction carries the attribute rule #30 looks for"
        );
    }

    /// Rule #30's guard is the **argument count**, and `reuse` takes an object: `{}` is one
    /// argument, `()` is none, and a spread counts as one. `attributes_named` hands back the
    /// pair because the anchor is the child, not the link.
    #[test]
    fn an_attribute_reports_its_argument_count() {
        let source =
            "struct S { build() { Column() { A().reuseId().reuse({ reuseId: 'x' }).x(...ys) } } }";
        let all = views(source);
        let a = all.named("A").next().expect("the child");
        assert_eq!(a.attribute("reuseId").unwrap().argument_count(), 0);
        assert!(!a.attribute("reuseId").unwrap().has_argument());
        assert_eq!(a.attribute("reuse").unwrap().argument_count(), 1);
        assert!(a.attribute("reuse").unwrap().has_argument());
        assert_eq!(
            a.attribute("x").unwrap().argument_count(),
            1,
            "a spread is one argument"
        );
        let links: Vec<&str> = all
            .attributes_named("reuse")
            .map(|(view, link)| {
                assert_eq!(view.name(), "A");
                link.name()
            })
            .collect();
        assert_eq!(links, vec!["reuse"]);
        assert_eq!(all.census(), (2, 3));
    }

    /// The spelling that matters most: a child with **no block**, `ReusableChild().reuseId('a')`,
    /// which is an expression statement rather than a builder statement. Before the second
    /// spelling was collected this answered "no chain" — for the fixture the rule is judged on.
    #[test]
    fn a_child_with_no_block_still_has_its_chain() {
        let source = "\
@Component
struct S {
  build() {
    Column() {
      ReusableChild().reuseId('a')
      PlainChild().reuse({ reuseId: () => 'b' })
      this.handler(1)
      items[0].go()
    }
  }
}
";
        let all = views(source);
        let child = all
            .named("ReusableChild")
            .next()
            .expect("the block-less child");
        assert_eq!(block_len(source, "ReusableChild()"), None, "no block");
        assert_eq!(child.attribute_names().collect::<Vec<_>>(), vec!["reuseId"]);
        assert_eq!(child.attribute("reuseId").unwrap().argument_count(), 1);
        assert_eq!(child.start(), source.find("ReusableChild()").unwrap());
        let plain = all.named("PlainChild").next().expect("the second child");
        assert_eq!(plain.attribute("reuse").unwrap().argument_count(), 1);
        // `this.handler(1)` and `items[0].go()` are method calls, not child constructions.
        assert!(all.named("this").next().is_none());
        assert!(all.named("items").next().is_none());
        assert_eq!(all.len(), 3, "{:?}", all.all());
    }

    /// The corpus gate: on `fixtures/**`, every builder statement the facade reports must be a
    /// view with the same chain, and vice versa — a statement or a link that one side reports and
    /// the other misses is a mismatch here instead of a silently different answer in a rule.
    ///
    /// The reading it prints is the one the pre-facade gate printed
    /// (`3591 builder statement(s), 4054 attribute(s) ... 0 missed`), which is what pins
    /// "the implementation changed, the behaviour did not".
    #[test]
    fn every_builder_statement_in_the_corpus_is_a_view() {
        let mut files = 0usize;
        let mut statements = 0usize;
        let mut links = 0usize;
        let mut missed: Vec<String> = Vec::new();
        for path in corpus() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(tree) = SyntaxTree::parse(&source) else {
                continue;
            };
            files += 1;
            let all = UiViews::of(&tree);
            for item in tree.statement_items() {
                let Some(StatementShape::Builder(builder)) = item.statement_shape() else {
                    continue;
                };
                statements += 1;
                let chain = builder.attributes();
                links += chain.len();
                let Some(view) = all
                    .all()
                    .iter()
                    .find(|view| view.start() == builder.span().0)
                else {
                    missed.push(format!(
                        "{}: builder statement at {} is not a view",
                        path.display(),
                        builder.span().0
                    ));
                    continue;
                };
                if view.name() != builder.name().unwrap_or_default() {
                    missed.push(format!(
                        "{}: view `{}` does not name the builder statement",
                        path.display(),
                        view.name()
                    ));
                }
                if view.attributes().len() != chain.len() {
                    missed.push(format!(
                        "{}: `{}` has {} view link(s), {} facade link(s)",
                        path.display(),
                        view.name(),
                        view.attributes().len(),
                        chain.len()
                    ));
                }
            }
        }
        assert!(
            files > 0 && statements > 0 && links > 0,
            "the corpus walk found nothing: {files} files, {statements} statements, {links} links"
        );
        assert!(
            missed.is_empty(),
            "{} mismatched construction(s): {:?}",
            missed.len(),
            &missed[..missed.len().min(5)]
        );
        eprintln!(
            "view gate: {statements} builder statement(s), {links} attribute(s) over {files} file(s), 0 missed"
        );
    }

    /// Every `.ets` / `.ts` file under `fixtures/`, the same corpus the S7/S8 gates use.
    fn corpus() -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![std::path::PathBuf::from("fixtures")];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if matches!(
                    path.extension().and_then(|extension| extension.to_str()),
                    Some("ts") | Some("ets")
                ) {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }
}
