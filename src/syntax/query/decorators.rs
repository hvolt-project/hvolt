//! M1 — **decorator association** (L2).
//!
//! Eleven of the nineteen `*_text` functions in the checker's A2 group ask one
//! question: *which declaration does this `@Decorator` hang on, and what else is
//! written in front of it?* The text rules answered it by scanning lines — a run
//! of `@`-lines accumulated into a "block" (#29, #36), the first non-`@` line
//! after a lone `@Entry` (#33), or "the `{` after the nearest `class `" (#27) —
//! because the tree contract they were written against had no decorator list at
//! all. The tree knows the answer exactly: `ast::Decorator` carries both
//! spellings the grammar uses for "a decorator in front of something"
//! (own child for a declaration or a field, preceding sibling for a method).
//!
//! ## What it answers
//!
//! ```text
//! Decorations::of(&tree)          every `@X` in the file, in source order
//!   .named("Concurrent")          the hits with that spelling
//!   .anchor()                     the decorated thing
//!       .kind()                   Declaration(ItemKind) / Member / Parameter
//!       .name()                   its name ("Foo", "m", "value")
//!       .span()                   its own byte range
//!       .owner_name() / .owner()  for a member: the declaration it sits in
//!   .argument_count()             `@Extend(Text)` → 1, `@Extend` → 0
//!   .arguments()                  the argument expressions (an `Expr` each)
//!   .span()                       where the `@` is, arguments included
//! ```
//!
//! ## What each A2 rule reads (`PURGE-A2-RESULT.md` §2.2)
//!
//! | # | rule | question | answer from here |
//! |---:|---|---|---|
//! | 24 | `forbidden_initialization_text` | the member decorators of a component | `on_members()` + `anchor().owner_name()` |
//! | 25 | `required_not_initialized_text` | same | same |
//! | 27 | `concurrent_on_method_text` | "`@Concurrent` on a **member**, not a free function" | `named("Concurrent")` → `anchor().kind() == Member` |
//! | 28 | `extend_argument_count_text` | "`@Extend(…)` has ≠ 1 argument" | `named("Extend")` → `argument_count()` |
//! | 29 | `global_function_decorator_text` | the decorator block of one function | `anchor().kind()` + `of_anchor(span)` |
//! | 30 | `reuse_attribute_text` | "is the struct `@ReusableV2`" | `named("ReusableV2")` → `anchor().name()` |
//! | 33 | `entry_on_non_struct_text` | "`@Entry` on something that is not a struct/component" | `named("Entry")` → `anchor().kind()` |
//! | 36 | `sendable_only_decorator_text` | the decorators of a `function` / `type` | `anchor().declaration_kind()` + `of_anchor(span)` |
//! | 40 | `sendable_function_assignment_text` | "which alias is `@Sendable`" | `named("Sendable")` → `anchor().name()` |
//! | 41 | `sendable_function_capture_text` | "which function is `@Sendable`" | same |
//! | 42 | `sendable_function_property_text` | same | same |
//!
//! ## Why L2 and not L1
//!
//! The *per-declaration* question — "this item's decorators", "this member's
//! decorators" — is facade work: `ast::Item::decorators`, `ast::Member::decorators`,
//! one accessor each, no index (`TYPED-AST-DESIGN` §4.1, the L1/L2 split). What
//! the rules need on top of that is the **reverse index**: "is there an `@Entry`
//! anywhere in this file, and what is it attached to?" Building that per call
//! site is precisely the scan the text rules performed. This module is one walk
//! of the file, answered by spelling.
//!
//! Nothing is resident: `Decorations` is built on demand from one `SyntaxTree`,
//! which is the other half of the layer split.

#![allow(dead_code)]

use crate::syntax::ast::{
    declared_name, is_member_kind, member_name, structural_children, unwrap_node, Decorator, Expr,
    Item, ItemKind, SyntaxTree,
};
use crate::syntax::generated::{SyntaxKind, SyntaxNode};

/// A byte range, `(start, end)` — the typed AST's span spelling. Spelled here
/// rather than imported from `symbol` so the two queries stay independent
/// modules; both are the same pair.
pub(crate) type SpanKey = (usize, usize);

/// What a decorator is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnchorKind {
    /// A statement-level declaration. The payload is the facade's own
    /// classification, so a declaration kind the facade learns is visible here
    /// the moment `ItemKind` learns it — no second table to keep in sync.
    Declaration(ItemKind),
    /// A class / component / struct / interface / enum member.
    Member,
    /// A parameter (`function f(@Dec x: number)`).
    Parameter,
}

/// The thing a `DECORATOR` node decorates: what it is, what it is called, where
/// it is, and (for a member) which declaration it sits inside.
#[derive(Debug, Clone)]
pub(crate) struct Anchor {
    kind: AnchorKind,
    name: Option<String>,
    span: SpanKey,
    owner: Option<(SpanKey, Option<String>)>,
}

impl Anchor {
    pub(crate) fn kind(&self) -> AnchorKind {
        self.kind
    }

    /// The declaration kind, when the anchor is a declaration.
    ///
    /// This is the question #33 (`@Entry` on a `function` rather than a
    /// `struct`) and #36 (`@Sendable` on a `function` / `type`) actually ask;
    /// [`AnchorKind::Member`] and [`AnchorKind::Parameter`] answer it with
    /// `None` because a member is not a declaration of its own.
    pub(crate) fn declaration_kind(&self) -> Option<ItemKind> {
        match self.kind {
            AnchorKind::Declaration(kind) => Some(kind),
            _ => None,
        }
    }

    /// The anchor's name: the class / struct / function / alias name, the
    /// member's name, the parameter's name. `None` for an anonymous `struct`
    /// (`struct { … }`, rule #34) and for a destructuring parameter.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The anchor's own byte range.
    ///
    /// For a declaration and for a **field** member this range starts at the
    /// first decorator, because the decorators are children of the node. For a
    /// **method** it starts at the method name, because its decorators are
    /// siblings — that asymmetry is the grammar's, not this layer's, and
    /// [`Decoration::span`] is the range that always covers the `@`.
    pub(crate) fn span(&self) -> SpanKey {
        self.span
    }

    /// For a member: the declaration whose body holds it.
    pub(crate) fn owner(&self) -> Option<SpanKey> {
        self.owner.as_ref().map(|(span, _)| *span)
    }

    /// For a member: the name of the declaration whose body holds it
    /// (`@Prop value` in `struct Foo` → `Some("Foo")`).
    pub(crate) fn owner_name(&self) -> Option<&str> {
        self.owner.as_ref().and_then(|(_, name)| name.as_deref())
    }
}

/// One `@X` together with the thing it decorates.
#[derive(Debug, Clone)]
pub(crate) struct Decoration {
    decorator: Decorator,
    name: Option<String>,
    anchor: Anchor,
}

impl Decoration {
    /// The decorator's spelling: `Sendable`, `Entry`, `Concurrent`, `Extend`.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The whole `@X(…)` range — `@` included, arguments included. This is the
    /// anchor position the text rules compute with character arithmetic
    /// (`i[0].pos`, "`{` 之后 +1 列"): the tree already knows it.
    pub(crate) fn span(&self) -> SpanKey {
        self.decorator.span()
    }

    /// The offset of the `@`.
    pub(crate) fn start(&self) -> usize {
        self.decorator.start()
    }

    /// How many arguments are written: `@Extend(Text)` → 1, `@Extend` → 0.
    pub(crate) fn argument_count(&self) -> usize {
        self.decorator.argument_count()
    }

    /// The argument expressions; empty when there is no argument list.
    pub(crate) fn arguments(&self) -> Vec<Expr> {
        self.decorator.arguments()
    }

    pub(crate) fn anchor(&self) -> &Anchor {
        &self.anchor
    }

    pub(crate) fn decorator(&self) -> &Decorator {
        &self.decorator
    }
}

/// Every decorator in one file, in source order, each with its anchor.
#[derive(Debug, Clone)]
pub(crate) struct Decorations {
    hits: Vec<Decoration>,
    unattached: usize,
}

impl Decorations {
    /// One walk of the file. The `DECORATOR` nodes are taken in `descendants`
    /// order, which is source order, so no sort is needed.
    pub(crate) fn of(tree: &SyntaxTree) -> Decorations {
        let mut hits: Vec<Decoration> = Vec::new();
        let mut unattached = 0usize;
        for node in tree.root_node().descendants() {
            if node.kind() != SyntaxKind::DECORATOR {
                continue;
            }
            let decorator = Decorator::new(node.clone());
            let name = decorator.name();
            match anchor_of(&node) {
                Some(anchor) => hits.push(Decoration {
                    decorator,
                    name,
                    anchor,
                }),
                None => unattached += 1,
            }
        }
        Decorations { hits, unattached }
    }

    pub(crate) fn len(&self) -> usize {
        self.hits.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    /// How many `DECORATOR` nodes could **not** be attached to anything. Zero for
    /// every file in the fixture corpus — see
    /// `tests::every_decorator_in_the_fixture_corpus_has_an_anchor`, which is what
    /// makes "every spelling is handled" a measurement instead of a claim.
    pub(crate) fn unattached(&self) -> usize {
        self.unattached
    }

    pub(crate) fn hits(&self) -> &[Decoration] {
        &self.hits
    }

    /// The hits with one spelling, in source order.
    pub(crate) fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Decoration> {
        self.hits.iter().filter(move |hit| hit.name() == Some(name))
    }

    /// The hits on class / component / struct / interface / enum members.
    pub(crate) fn on_members(&self) -> impl Iterator<Item = &Decoration> {
        self.hits
            .iter()
            .filter(|hit| matches!(hit.anchor.kind, AnchorKind::Member))
    }

    /// The hits on statement-level declarations.
    pub(crate) fn on_declarations(&self) -> impl Iterator<Item = &Decoration> {
        self.hits
            .iter()
            .filter(|hit| matches!(hit.anchor.kind, AnchorKind::Declaration(_)))
    }

    /// The hits on parameters.
    pub(crate) fn on_parameters(&self) -> impl Iterator<Item = &Decoration> {
        self.hits
            .iter()
            .filter(|hit| matches!(hit.anchor.kind, AnchorKind::Parameter))
    }

    /// Every decorator written in front of the one thing at `anchor` — the
    /// "decorator block" of #29 / #36, without the block heuristic: the anchor
    /// is an exact node, so its decorators are an exact set.
    pub(crate) fn of_anchor(&self, anchor: SpanKey) -> impl Iterator<Item = &Decoration> {
        self.hits
            .iter()
            .filter(move |hit| hit.anchor.span == anchor)
    }
}

// --------------------------------------------------------------------- anchors

/// The node a `DECORATOR` decorates, if any.
///
/// Four shapes, in the order they are tested (each is a grammar fact, see
/// [`Decorator`]):
///
/// 1. the `DECORATOR` sits on an `EXPORT_STATEMENT` → the anchor is the
///    `DECLARATION` the export statement carries
///    (`export_statement = … / *( _ decorator ) _ export_kw …`, `:350`);
/// 2. its parent is a `CLASS_BODY` → it decorates the member that follows it
///    (`class_body = l_curly _ *( _ ( *( _ decorator ) _ method_definition … ) )`, `:831`);
/// 3. climbing, the first ancestor that is a parameter / a member / a
///    declaration is the anchor (a field's decorators and a parameter's
///    decorators are its own children, `:872` / `:976`);
/// 4. otherwise there is nothing to decorate — counted as `unattached`, never
///    guessed.
fn anchor_of(decorator: &SyntaxNode) -> Option<Anchor> {
    let parent = decorator.parent()?;
    if parent.kind() == SyntaxKind::EXPORT_STATEMENT {
        let inner =
            structural_children(&parent).find(|child| child.kind() == SyntaxKind::DECLARATION)?;
        return Some(declaration_anchor(&unwrap_node(&inner)));
    }
    let mut current = Some(parent);
    while let Some(node) = current {
        if node.kind() == SyntaxKind::CLASS_BODY {
            let member = following_member(decorator)?;
            return Some(member_anchor(&member));
        }
        if is_parameter_kind(node.kind()) {
            return Some(Anchor {
                kind: AnchorKind::Parameter,
                name: first_name_token(&node),
                span: span_of(&node),
                owner: None,
            });
        }
        if is_member_kind(node.kind()) {
            return Some(member_anchor(&node));
        }
        if let Some(kind) = ItemKind::of_kind(node.kind()) {
            if kind != ItemKind::Statement {
                return Some(declaration_anchor(&node));
            }
        }
        current = node.parent();
    }
    None
}

fn declaration_anchor(node: &SyntaxNode) -> Anchor {
    let item = Item::new(node.clone());
    Anchor {
        kind: AnchorKind::Declaration(item.kind()),
        // `Item::name` reads the name holders only, so a decorator's own
        // identifier is never mistaken for the declaration's name.
        name: item.name(),
        span: span_of(node),
        owner: None,
    }
}

fn member_anchor(member: &SyntaxNode) -> Anchor {
    Anchor {
        kind: AnchorKind::Member,
        name: member_name(member),
        span: span_of(member),
        owner: owner_of(member),
    }
}

/// The member a `DECORATOR` sibling in a `CLASS_BODY` decorates: the first
/// following structural node that is not another decorator.
///
/// `@A @B m() {}` writes two decorators; both anchor on `m()`, so the run is
/// skipped rather than counted as a target.
fn following_member(decorator: &SyntaxNode) -> Option<SyntaxNode> {
    let mut current = decorator.next_sibling_or_token();
    while let Some(element) = current {
        match element {
            rowan::NodeOrToken::Node(inner) => {
                current = inner.next_sibling_or_token();
                if inner.kind().is_trivia() || inner.kind() == SyntaxKind::DECORATOR {
                    continue;
                }
                return if is_member_kind(inner.kind()) {
                    Some(inner)
                } else {
                    None
                };
            }
            // A token ends the run (`{`, `;`, `}`): the decorator is dangling.
            rowan::NodeOrToken::Token(_) => return None,
        }
    }
    None
}

/// The declaration a member sits in — the first ancestor that is a declaration.
fn owner_of(member: &SyntaxNode) -> Option<(SpanKey, Option<String>)> {
    for ancestor in member.ancestors().skip(1) {
        let Some(kind) = ItemKind::of_kind(ancestor.kind()) else {
            continue;
        };
        if kind == ItemKind::Statement {
            continue;
        }
        return Some((span_of(&ancestor), declared_name(&ancestor)));
    }
    None
}

fn is_parameter_kind(kind: SyntaxKind) -> bool {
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

/// The first name token of a parameter, skipping its `DECORATOR` and its
/// `TYPE_ANNOTATION` — a decorator's own identifier must not be read as the
/// parameter's name.
fn first_name_token(node: &SyntaxNode) -> Option<String> {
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

fn span_of(node: &SyntaxNode) -> SpanKey {
    let range = node.text_range();
    (
        u32::from(range.start()) as usize,
        u32::from(range.end()) as usize,
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn decorations(source: &str) -> Decorations {
        Decorations::of(&SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{error}")))
    }

    // ------------------------------------------------------------- the spellings

    /// A declaration carries its decorators as **children**, in source order, and
    /// every one of them anchors on the same declaration.
    #[test]
    fn a_declaration_owns_the_decorators_written_in_front_of_it() {
        let found = decorations("@Sendable\n@Builder\nfunction foo(a: number): void {}");
        assert_eq!(found.unattached(), 0);
        assert_eq!(found.len(), 2);
        let names: Vec<&str> = found.hits().iter().filter_map(|hit| hit.name()).collect();
        assert_eq!(names, ["Sendable", "Builder"]);

        let anchor = found.hits()[0].anchor();
        assert_eq!(anchor.name(), Some("foo"));
        assert_eq!(
            anchor.kind(),
            AnchorKind::Declaration(ItemKind::ArktsFunction),
            "both decorators decorate an ARKTS_FUNCTION_DECLARATION"
        );
        // `of_anchor` is the "decorator block" of #29, without the block scan.
        assert_eq!(found.of_anchor(anchor.span()).count(), 2);
        // The decorator's own range starts at its `@` and covers its name only.
        let source = "@Sendable\n@Builder\nfunction foo(a: number): void {}";
        let (start, end) = found.hits()[0].span();
        assert_eq!(&source[start..end], "@Sendable");
    }

    /// A **method's** decorators are siblings of the member inside `CLASS_BODY`;
    /// a **field's** are children of the field. Both must come out as members of
    /// the same `struct`, which is the shape #24 / #25 / #27 / #30 depend on.
    #[test]
    fn method_and_field_decorators_both_report_as_members_of_the_same_struct() {
        let source =
            "@ComponentV2\nstruct Foo {\n  @Prop value: string;\n  @Concurrent\n  build() {}\n}";
        let found = decorations(source);
        assert_eq!(found.unattached(), 0);

        let prop = found.named("Prop").next().expect("@Prop");
        assert_eq!(prop.anchor().kind(), AnchorKind::Member);
        assert_eq!(prop.anchor().name(), Some("value"));
        assert_eq!(prop.anchor().owner_name(), Some("Foo"));

        let concurrent = found.named("Concurrent").next().expect("@Concurrent");
        assert_eq!(concurrent.anchor().kind(), AnchorKind::Member);
        assert_eq!(concurrent.anchor().name(), Some("build"));
        assert_eq!(concurrent.anchor().owner_name(), Some("Foo"));

        // The struct's own decorator is a declaration anchor, not a member one.
        let component = found.named("ComponentV2").next().expect("@ComponentV2");
        assert_eq!(
            component.anchor().kind(),
            AnchorKind::Declaration(ItemKind::Component),
            "COMPONENT_DECLARATION is a component, not an anonymous statement"
        );
        assert_eq!(component.anchor().name(), Some("Foo"));
    }

    /// `@Dec export function f()`: the decorator is written on the
    /// `EXPORT_STATEMENT`, one level above the declaration it decorates
    /// (`typescript.abnf:350`), and the anchor must still be the **function**.
    #[test]
    fn an_export_decorator_lands_on_the_exported_declaration() {
        let found = decorations("@Sendable\nexport function f() {}");
        assert_eq!(found.unattached(), 0);
        assert_eq!(found.len(), 1);
        let hit = &found.hits()[0];
        assert_eq!(hit.name(), Some("Sendable"));
        assert_eq!(
            hit.anchor().kind(),
            AnchorKind::Declaration(ItemKind::Function),
            "the anchor is the exported FUNCTION_DECLARATION, not the EXPORT_STATEMENT"
        );
        assert_eq!(hit.anchor().name(), Some("f"));
    }

    /// A parameter's decorator anchors on the parameter, not on the method that
    /// carries it (`_parameter_name = *( _ decorator ) …`, `:976`).
    #[test]
    fn a_parameter_decorator_anchors_on_the_parameter() {
        let found = decorations("class C {\n  m(@Dec x: number) {}\n}");
        assert_eq!(found.unattached(), 0);
        let hit = found.named("Dec").next().expect("@Dec");
        assert_eq!(hit.anchor().kind(), AnchorKind::Parameter);
        assert_eq!(hit.anchor().name(), Some("x"));
    }

    /// The grammar cannot produce an orphan `DECORATOR`. A `@` written where no
    /// declaration may follow (`class C { @Lonely }`) is not a decorator at all:
    /// S6's recovery takes those bytes as an **error region**, so there is nothing
    /// to attach and — this is the point — nothing to guess. `unattached` stays in
    /// the API for the day a grammar change makes one reachable; today it is 0 on
    /// the whole fixture corpus (see the corpus gate below).
    #[test]
    fn a_decorator_that_precedes_nothing_is_an_error_region_not_an_orphan() {
        let tree = SyntaxTree::parse("class C {\n  @Lonely\n}").expect("parses (S6 recovery)");
        let found = Decorations::of(&tree);
        assert_eq!(
            found.len(),
            0,
            "no DECORATOR node exists for a dangling `@`"
        );
        assert_eq!(found.unattached(), 0);
        assert!(
            !tree.errors().is_empty(),
            "the bytes are recovered as an error region instead"
        );
    }

    // ------------------------------------------------------------- the arguments

    /// #28 asks exactly this: how many arguments `@Extend(…)` was written with.
    #[test]
    fn decorator_arguments_are_counted_and_held() {
        let one = decorations("@Extend(Text)\nfunction ext() {}");
        let hit = one.named("Extend").next().expect("@Extend(Text)");
        assert_eq!(hit.argument_count(), 1);
        let arguments = hit.arguments();
        assert_eq!(arguments.len(), 1);
        assert_eq!(arguments[0].identifier().as_deref(), Some("Text"));

        let none = decorations("@Extend\nfunction ext() {}");
        assert_eq!(
            none.named("Extend")
                .next()
                .expect("@Extend")
                .argument_count(),
            0
        );

        let empty = decorations("@Extend()\nfunction ext() {}");
        assert_eq!(
            empty
                .named("Extend")
                .next()
                .expect("@Extend()")
                .argument_count(),
            0
        );

        // One string literal is **one** argument, even though it has a comma in
        // it — the text version's `split(',')` got this wrong.
        let watch = decorations("@Watch('a, b')\nfunction f() {}");
        assert_eq!(
            watch
                .named("Watch")
                .next()
                .expect("@Watch")
                .argument_count(),
            1
        );
    }

    /// `@Entry` / `@Component` argument-less decorators, and the span they report:
    /// the whole `@X` (arguments included), which is what an anchor position is.
    #[test]
    fn a_decorator_span_covers_its_own_text_and_arguments() {
        let source = "@Extend(Text)\nfunction ext() {}";
        let found = decorations(source);
        let hit = found.named("Extend").next().expect("@Extend");
        let (start, end) = hit.span();
        assert_eq!(&source[start..end], "@Extend(Text)");
        assert_eq!(hit.start(), 0);
        // A decorator node absorbs the whitespace after it; the span must not.
        let trailing = decorations("@Entry\n@Component\nstruct S {}");
        let entry = trailing.named("Entry").next().expect("@Entry");
        let (start, end) = entry.span();
        assert_eq!(&"@Entry\n@Component\nstruct S {}"[start..end], "@Entry");
    }

    // ------------------------------------------------------------- the corpus gate

    /// **The mechanical oracle for M1.** Every `DECORATOR` node the grammar
    /// produces in the whole fixture corpus must attach to exactly one anchor,
    /// and the two independent walks over the same file must agree on how many
    /// decorators there are:
    ///
    /// * `Decorations::of` walks **every** `DECORATOR` node;
    /// * the facade walks **declarations and members** (`Item::decorators`,
    ///   `Member::decorators`, recursing through `block_items`);
    /// * the two must differ by exactly the number of **parameter** decorators,
    ///   which the facade's declaration walk does not enter.
    ///
    /// A spelling this module does not understand shows up here as a named file
    /// with a non-zero `unattached` count, instead of as a silently wrong rule.
    #[test]
    fn every_decorator_in_the_fixture_corpus_has_an_anchor() {
        let mut files = 0usize;
        let mut skipped = 0usize;
        let mut decorators = 0usize;
        let mut problems: Vec<String> = Vec::new();
        for path in corpus() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                skipped += 1;
                continue;
            };
            let Ok(tree) = SyntaxTree::parse(&source) else {
                skipped += 1;
                continue;
            };
            files += 1;
            let found = Decorations::of(&tree);
            decorators += found.len();
            if found.unattached() != 0 {
                problems.push(format!(
                    "{}: {} decorator(s) with no anchor",
                    path.display(),
                    found.unattached()
                ));
                continue;
            }
            let via_facade: usize = tree.items().map(|item| facade_decorators(&item)).sum();
            let parameters = found.on_parameters().count();
            if via_facade + parameters != found.len() {
                problems.push(format!(
                    "{}: index {} decorator(s) but facade {} + parameters {}",
                    path.display(),
                    found.len(),
                    via_facade,
                    parameters
                ));
            }
        }
        assert!(
            files > 100,
            "the corpus walk found {files} parsable file(s) ({skipped} skipped) — run from the crate root"
        );
        assert!(
            decorators > 100,
            "only {decorators} decorators in {files} files — the walk is not seeing the corpus"
        );
        assert!(problems.is_empty(), "{}", problems.join("\n"));
        println!(
            "decorator gate: {decorators} decorator(s) over {files} parsable file(s), {skipped} skipped"
        );
    }

    /// One declaration's decorators, counted through the facade only: the item's
    /// own (`Item::decorators` unions the `export` wrapper), its members', and
    /// everything nested in its blocks.
    fn facade_decorators(item: &Item) -> usize {
        let mut total = item.decorators().count();
        let inner = item.declaration();
        let target = inner.as_ref().unwrap_or(item);
        for member in target.members() {
            total += member.decorators().count();
        }
        for child in target.block_items() {
            total += facade_decorators(&child);
        }
        total
    }

    // ---------------------------------------------------------------- plumbing

    /// Every `.ts` / `.ets` file under `fixtures/` — the same corpus the S7/S8
    /// gates use, walked from the crate root.
    fn corpus() -> Vec<PathBuf> {
        let mut out = Vec::new();
        let root = Path::new("fixtures");
        let mut stack = vec![root.to_path_buf()];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
                // self-referential `project/project` / `golden/golden` links, and following
                // one walks the same files again until the path limit (1541 entries for 1381).
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if file_type.is_dir() {
                    stack.push(path);
                    continue;
                }
                let is_source = matches!(
                    path.extension().and_then(|extension| extension.to_str()),
                    Some("ts") | Some("ets")
                );
                if is_source {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }
}
