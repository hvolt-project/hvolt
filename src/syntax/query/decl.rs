//! M2 — **the declaration index and member signatures** (L2).
//!
//! Two questions the A2 rules ask that neither the scope tree (`symbol`) nor the
//! `LiteType` supply (`lite`) answers, because both of those are keyed the wrong
//! way round:
//!
//! * **"where is the declaration called `X`"** — `Symbols` resolves a *name
//!   occurrence* to a declaration and answers `declaration_at(span)`; it has no
//!   iterator and no lookup by spelling. Rules #24 / #25 (the parent component's
//!   members), #40 (`@Sendable type X` → `const y: X`), #42 (`@Sendable function f`
//!   → `f.x = 1`) and #34 (is this file's `struct` anonymous) all start from a
//!   name, not from a span.
//! * **"what does this declaration look like inside"** — a component's member
//!   table, a method's parameter list, a method's return type. The facade answers
//!   all three (`Item::members`, `Member::parameters`, `Member::return_type`),
//!   and before this batch two of the three were missing or empty: `members()`
//!   returned nothing for a `COMPONENT_DECLARATION` / `STRUCT_DECLARATION`, and
//!   `Member::type_annotation()` answered `None` for every method because a
//!   method's return type lives inside `_CALL_SIGNATURE`, not under the member.
//!
//! ## What it answers
//!
//! ```text
//! Declarations::of(&tree)         every declaration in the file, in source order
//!   .entries()                    the flat list (depth 0 = module scope)
//!   .named("Child")               the declaration with that spelling
//!   .all_named("X")               every one of them
//!   .of_kind(ItemKind::Component) the components
//!   .anonymous()                  the nameless ones (rule #34's `struct { … }`)
//!
//! Entry                           one declaration
//!   .kind() / .name() / .span() / .depth() / .item()
//!   .members()                    the member table (with their decorators)
//!   .member("build")              one member by name
//!   .decorators()                 its whole decorator block, `export` included
//!   .parameters() / .return_type()  when it is callable
//!   .anonymous()                  nameless struct / component
//!
//! Member (from the facade)        one member
//!   .name() / .span() / .is_method() / .type_annotation()
//!   .parameters()                 the formal parameter list
//!   .return_type()                `build(): number` → `number`
//!   .decorators()                 `@Prop` / `@Consume` / `@Concurrent` / …
//! ```
//!
//! ## The coverage reading (`PURGE-A2-RESULT.md` §2.2)
//!
//! | # | rule | question | answer from here |
//! |---:|---|---|---|
//! | 24 | `forbidden_initialization_text` | the child component's member names + decorators | `named("Child")` → `.members()` (`Member::name`, `Member::decorators`) |
//! | 25 | `required_not_initialized_text` | same | same |
//! | 26 | `kit_namespace_import_text` | `import * as NS from '@kit.*'` | `of_kind(ItemKind::Import)` |
//! | 31 | `ui_build_parameter_text` | `build(…)` with a non-empty parameter list | `named("S").member("build").parameters().count()` |
//! | 32 | `ui_build_with_return_text` | `build(…): <not void>` | `…return_type()` |
//! | 34 | `anonymous_struct_page_text` | a nameless `struct { … }` | `anonymous()` |
//! | 39 | `declare_global_text` | the names declared inside `declare global { … }` | `depth() > 0` + `.named()` |
//! | 40 | `sendable_function_assignment_text` | the `@Sendable type X` alias table | `of_kind(ItemKind::TypeAlias)` |
//! | 42 | `sendable_function_property_text` | the `@Sendable function f` name table | `of_kind(ItemKind::ArktsFunction)` |
//!
//! ## Why L2
//!
//! Every fact here is *read through the facade*: `Item` / `Member` navigation
//! (`TYPED-AST-DESIGN` §4.1). What this module adds is the index — one walk of
//! the file, by name and by kind — because "find the declaration called `X`" is a
//! query over the file, not an accessor on one node. Nothing is resident: the
//! index is built on demand from one `SyntaxTree`.
//!
//! ## The oracle
//!
//! Two mechanical checks, both in this module's tests:
//!
//! 1. **conservation, per body** (`every_body_child_in_the_fixture_corpus_is_accounted_for`):
//!    every structural child of every class / component / struct / interface /
//!    enum body in the 4,057-file fixture corpus must be a member the table
//!    reports, a decorator in front of one, or a `;`. A member kind the facade
//!    forgets — or the interface split (`PROPERTY_SIGNATURE` + `CALL_SIGNATURE`)
//!    mis-joined — fails here with the node's kind and byte range.
//! 2. **signature honesty**: every parameter the index reports must have its
//!    `text()` inside the member's own span — the signature is read from the
//!    member, never invented.

#![allow(dead_code)]

use crate::syntax::ast::{Decorators, Item, ItemKind, Member, Members, Parameters, SyntaxTree, Ty};

/// A byte range, `(start, end)` — the typed AST's span spelling.
pub(crate) type SpanKey = (usize, usize);

/// One declaration in the file.
///
/// `item` is what the file writes — for `@Sendable export function f()` that is
/// the `EXPORT_STATEMENT`, because the decorators live on the wrapper.
/// `declaration` is the declaration itself, looking through `export` / `declare`:
/// it is what the kind, the member table and the signature belong to. One entry
/// per declaration, not one per wrapper, so `named("f")` is unambiguous.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    item: Item,
    declaration: Item,
    name: Option<String>,
    span: SpanKey,
    depth: usize,
}

impl Entry {
    fn of(item: &Item, declaration: &Item, depth: usize) -> Entry {
        let node = declaration.raw_node();
        let range = node.text_range();
        Entry {
            item: item.clone(),
            declaration: declaration.clone(),
            // `Item::name` already looks through `export` / `declare`.
            name: item.name(),
            span: (
                u32::from(range.start()) as usize,
                u32::from(range.end()) as usize,
            ),
            depth,
        }
    }

    /// What kind of declaration this is (`Component`, `Struct`, `TypeAlias`, …),
    /// with the `export` / `declare` wrapper looked through.
    pub(crate) fn kind(&self) -> ItemKind {
        self.declaration.kind()
    }

    /// Its name; `None` for an anonymous `struct { … }`.
    pub(crate) fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The declaration's own byte range — its own decorators included (they are
    /// children of a declaration node), the `export` wrapper's not.
    pub(crate) fn span(&self) -> SpanKey {
        self.span
    }

    /// How deep it sits: `0` at module scope, `>0` inside a block, a namespace or
    /// a `declare global { … }` body (rule #39). An `export` / `declare` wrapper
    /// is **not** a level of its own.
    pub(crate) fn depth(&self) -> usize {
        self.depth
    }

    /// The item as written (the wrapper, when there is one) — for callers that
    /// need the same node the file has.
    pub(crate) fn item(&self) -> &Item {
        &self.item
    }

    /// The declaration itself, with `export` / `declare` looked through.
    pub(crate) fn declaration(&self) -> &Item {
        &self.declaration
    }

    pub(crate) fn text(&self) -> String {
        self.item.text()
    }

    /// The member table, with the members' decorators.
    pub(crate) fn members(&self) -> Members {
        self.declaration.members()
    }

    /// One member by name (`build`, `value`), with its signature when it is a
    /// method.
    pub(crate) fn member(&self, name: &str) -> Option<Member> {
        self.members()
            .find(|member| member.name().as_deref() == Some(name))
    }

    /// This declaration's whole decorator block: the wrapper's and its own
    /// (`Item::decorators` unions the `export` spelling).
    pub(crate) fn decorators(&self) -> Decorators {
        self.item.decorators()
    }

    /// The parameter list, when this declaration is callable.
    pub(crate) fn parameters(&self) -> Parameters {
        self.declaration.parameters()
    }

    /// The written return type, when this declaration is callable.
    pub(crate) fn return_type(&self) -> Option<Ty> {
        self.declaration.return_type()
    }

    /// `true` for a nameless `struct { … }` / `@Component struct { … }` — rule
    /// #34's shape, which is legal syntax rather than a parse error.
    pub(crate) fn anonymous(&self) -> bool {
        self.declaration.is_anonymous()
    }
}

/// Every declaration in one file, in source order.
#[derive(Debug, Clone)]
pub(crate) struct Declarations {
    entries: Vec<Entry>,
}

impl Declarations {
    /// One walk of the file: `PROGRAM` items, the declaration behind each
    /// `export` / `declare` wrapper, and every statement block below them.
    ///
    /// Class bodies are **not** descended into: their members are not
    /// declarations of their own, and the member table is `Entry::members`.
    pub(crate) fn of(tree: &SyntaxTree) -> Declarations {
        let mut entries: Vec<Entry> = Vec::new();
        for item in tree.items() {
            walk(&item, 0, &mut entries);
        }
        Declarations { entries }
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The first declaration with this spelling, in source order.
    pub(crate) fn named(&self, name: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.name.as_deref() == Some(name))
    }

    /// Every declaration with this spelling (a namespace and a variable can share
    /// one in TypeScript).
    pub(crate) fn all_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.name.as_deref() == Some(name))
    }

    /// Every declaration of one kind.
    pub(crate) fn of_kind(&self, kind: ItemKind) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.kind() == kind)
    }

    /// The nameless declarations — rule #34's anonymous `struct` is the only
    /// shape that can be nameless.
    pub(crate) fn anonymous(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.anonymous())
    }

    /// The module-scope declarations (`depth() == 0`).
    pub(crate) fn module_scope(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.depth == 0)
    }
}

/// Push one declaration and everything below it.
///
/// An `export` / `declare` wrapper produces **no entry of its own**: the
/// declaration it carries is the entry, and the wrapper lends it its decorators
/// (`@Sendable export function f()`). The wrapper is not a nesting level either,
/// so the payload keeps the depth of its wrapper. A statement block *is* one.
fn walk(item: &Item, depth: usize, out: &mut Vec<Entry>) {
    let wrapped = item.declaration();
    let declaration = wrapped.as_ref().unwrap_or(item);
    out.push(Entry::of(item, declaration, depth));
    for child in declaration.block_items() {
        walk(&child, depth + 1, out);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    // Only the corpus gate needs these (the non-test build must not import them,
    // or `clippy --lib` reports them unused).
    use crate::syntax::ast::structural_children;
    use crate::syntax::generated::SyntaxKind;

    use super::*;

    fn declarations(source: &str) -> Declarations {
        Declarations::of(&SyntaxTree::parse(source).unwrap_or_else(|error| panic!("{error}")))
    }

    // ------------------------------------------------------- kinds and members

    /// Facade defect (b), measured: a component's member table used to be empty,
    /// and the component itself used to report `ItemKind::Statement`.
    #[test]
    fn a_component_reports_its_kind_its_name_and_its_members() {
        let source = "@Entry
@Component
struct Index {
  @State v: string = '';
  build(x: number): void {
  }
}";
        let index = declarations(source);
        let component = index.named("Index").expect("the component");
        assert_eq!(component.kind(), ItemKind::Component);
        assert_eq!(component.depth(), 0);

        let members: Vec<String> = component
            .members()
            .map(|member| member.name().unwrap_or_default())
            .collect();
        assert_eq!(members, ["v", "build"], "both members are in the table");

        // The two decorators are the component's own (children of the node).
        let decorators: Vec<String> = component
            .decorators()
            .map(|decorator| decorator.name().unwrap_or_default())
            .collect();
        assert_eq!(decorators, ["Entry", "Component"]);

        // A field's decorator travels with the member.
        let field = component.member("v").expect("field v");
        assert!(!field.is_method());
        let field_decorators: Vec<String> = field
            .decorators()
            .map(|decorator| decorator.name().unwrap_or_default())
            .collect();
        assert_eq!(field_decorators, ["State"]);
        assert_eq!(
            field.type_annotation().map(|ty| ty.text()),
            Some("string".to_string())
        );
    }

    /// Rules #31 / #32 in one reading: the parameter list and the return type of
    /// `build`. The return type is the one the old accessor could not see (it is
    /// inside `_CALL_SIGNATURE`, not under the member node).
    #[test]
    fn a_method_signature_carries_its_parameters_and_its_return_type() {
        let source = "struct S {
  build(x: number, label?: string, ...rest: string[]): void {
  }
  helper(): number {
    return 1;
  }
}";
        let index = declarations(source);
        let builder = index
            .named("S")
            .expect("the struct")
            .member("build")
            .expect("build");
        assert!(builder.is_method());

        let parameters: Vec<(String, bool, bool)> = builder
            .parameters()
            .map(|parameter| {
                (
                    parameter.name().unwrap_or_default(),
                    parameter.is_optional(),
                    parameter.is_rest(),
                )
            })
            .collect();
        assert_eq!(parameters.len(), 3, "{parameters:?}");
        assert_eq!(parameters[0], ("x".to_string(), false, false));
        assert_eq!(parameters[1], ("label".to_string(), true, false));
        assert_eq!(parameters[2], ("rest".to_string(), false, true));
        assert_eq!(
            builder
                .parameters()
                .next()
                .and_then(|parameter| parameter.type_annotation())
                .map(|ty| ty.text()),
            Some("number".to_string())
        );

        assert_eq!(
            builder.return_type().map(|ty| ty.text()),
            Some("void".to_string()),
            "#32's judgement — `build(): <not void>` — needs this"
        );

        let helper = index
            .named("S")
            .expect("the struct")
            .member("helper")
            .expect("helper");
        assert_eq!(
            helper.return_type().map(|ty| ty.text()),
            Some("number".to_string())
        );
        assert_eq!(helper.parameters().count(), 0);
    }

    /// An `interface` method is split across two grammar nodes
    /// (`PROPERTY_SIGNATURE` for the name, `CALL_SIGNATURE` for the parameter
    /// list); the member table joins them into one member.
    #[test]
    fn an_interface_method_written_as_two_nodes_is_one_member() {
        let source = "interface I {
  a: number;
  m(x: string): void;
}";
        let index = declarations(source);
        let interface = index.named("I").expect("the interface");
        assert_eq!(interface.kind(), ItemKind::Interface);
        let members: Vec<String> = interface
            .members()
            .map(|member| member.name().unwrap_or_default())
            .collect();
        assert_eq!(members, ["a", "m"], "`m` is one member, not two");

        let method = interface.member("m").expect("m");
        assert!(method.is_method());
        assert_eq!(method.parameters().count(), 1);
        assert_eq!(
            method
                .parameters()
                .next()
                .and_then(|parameter| parameter.name()),
            Some("x".to_string())
        );
        assert_eq!(
            method.return_type().map(|ty| ty.text()),
            Some("void".to_string())
        );
    }

    /// A bare enum member is a member too (`enum_body` writes it as a
    /// `_PROPERTY_NAME`, which is the one member kind that is not a definition).
    #[test]
    fn bare_enum_members_are_members() {
        let index = declarations(
            "enum E {
  A,
  B = 2,
}
",
        );
        let enumeration = index.named("E").expect("the enum");
        assert_eq!(enumeration.kind(), ItemKind::Enum);
        let members: Vec<String> = enumeration
            .members()
            .map(|member| member.name().unwrap_or_default())
            .collect();
        assert_eq!(members, ["A", "B"]);
    }

    // --------------------------------------------------- anonymous declarations

    /// Rule #34: a nameless `struct { … }` is legal syntax, not a parse error, and
    /// the index must be able to say so without a line scan.
    #[test]
    fn an_anonymous_struct_is_found_by_shape() {
        let index = declarations(
            "struct {
  build() {
  }
}
class C {
}
",
        );
        let anonymous: Vec<&Entry> = index.anonymous().collect();
        assert_eq!(anonymous.len(), 1, "exactly one nameless declaration");
        assert_eq!(anonymous[0].kind(), ItemKind::Struct);
        assert_eq!(anonymous[0].name(), None);
        assert_eq!(anonymous[0].members().count(), 1, "it still has members");
        let named = declarations(
            "struct Named {
}
",
        );
        assert_eq!(named.anonymous().count(), 0);
        assert_eq!(
            named.named("Named").map(|entry| entry.kind()),
            Some(ItemKind::Struct)
        );
    }

    // ------------------------------------------------------------ the index

    /// Rule #39: `declare global { interface X … }` — the declarations inside are
    /// in the index, at depth 1.
    #[test]
    fn declarations_inside_declare_global_are_indexed_below_module_scope() {
        let source = "declare global {
  interface X { a: number }
  type Y = string;
}
";
        let index = declarations(source);
        let x = index.named("X").expect("interface X");
        assert_eq!(x.kind(), ItemKind::Interface);
        assert_eq!(x.depth(), 1);
        assert_eq!(
            index.named("Y").map(|entry| entry.kind()),
            Some(ItemKind::TypeAlias)
        );
        assert_eq!(
            index
                .module_scope()
                .map(|entry| entry.kind())
                .collect::<Vec<ItemKind>>(),
            [ItemKind::AmbientDeclaration]
        );
    }

    /// `@Sendable export function f()`: one entry, the function's kind, the
    /// wrapper's decorator, still at module scope (#40 / #42's name tables).
    #[test]
    fn an_exported_declaration_is_one_entry_at_module_scope() {
        let index = declarations(
            "@Sendable
export function f() {}
",
        );
        assert_eq!(
            index.len(),
            1,
            "the `export` wrapper is not an entry of its own"
        );
        let f = index.named("f").expect("f");
        assert_eq!(f.kind(), ItemKind::Function);
        assert_eq!(f.depth(), 0);
        assert_eq!(
            f.decorators()
                .map(|decorator| decorator.name().unwrap_or_default())
                .collect::<Vec<String>>(),
            ["Sendable"],
            "the exported declaration's decorators come through the wrapper"
        );
    }

    /// `@Sendable type X` vs `@ReusableV2 struct R`: the kinds #40 and #30 branch
    /// on, and the ArkTS function spelling of #42.
    #[test]
    fn the_kinds_the_a2_rules_branch_on_are_distinct() {
        let index = declarations(
            "@Sendable type X = (a: number) => void;
@ReusableV2 struct R {
}
@Sendable function g() {}
@Entry
@Component
struct P {
}
",
        );
        assert_eq!(
            index.named("X").map(|entry| entry.kind()),
            Some(ItemKind::TypeAlias)
        );
        assert_eq!(
            index.named("R").map(|entry| entry.kind()),
            Some(ItemKind::Component),
            "`@ReusableV2 struct R` is a decorated struct — the component rule"
        );
        assert_eq!(
            index.named("g").map(|entry| entry.kind()),
            Some(ItemKind::ArktsFunction)
        );
        assert_eq!(
            index.named("P").map(|entry| entry.kind()),
            Some(ItemKind::Component)
        );
        assert_eq!(index.of_kind(ItemKind::Component).count(), 2);
    }

    // -------------------------------------------------------------- the oracle

    /// **The mechanical oracle for M2**, over the whole fixture corpus (`.ts` and
    /// `.ets`):
    ///
    /// 1. *conservation*: every structural child of every member body is a member
    ///    the table reports, a `DECORATOR` in front of one, or a `;`.
    /// 2. *signature honesty*: every parameter the index reports has its `text()`
    ///    inside the member's own span — the signature is read from the member,
    ///    never invented.
    #[test]
    fn every_body_child_in_the_fixture_corpus_is_accounted_for() {
        let mut files = 0usize;
        let mut bodies = 0usize;
        let mut members = 0usize;
        let mut problems: Vec<String> = Vec::new();
        for path in corpus() {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(tree) = SyntaxTree::parse(&source) else {
                continue;
            };
            files += 1;
            let index = Declarations::of(&tree);
            for entry in index.entries() {
                let Some(body) = entry.declaration().member_body() else {
                    continue;
                };
                bodies += 1;
                let exposed: Vec<SpanKey> = entry.members().map(|member| member.span()).collect();
                members += exposed.len();
                for child in structural_children(body.raw()) {
                    let range = child.text_range();
                    let span = (
                        u32::from(range.start()) as usize,
                        u32::from(range.end()) as usize,
                    );
                    let inside = exposed
                        .iter()
                        .any(|(start, end)| *start <= span.0 && span.1 <= *end);
                    let allowed = child.kind() == SyntaxKind::DECORATOR
                        || child.kind() == SyntaxKind::_SEMICOLON
                        || child.kind() == SyntaxKind::R_CURLY
                        || child.kind().is_trivia()
                        || child.kind() == SyntaxKind::ERROR_STATEMENT;
                    if !inside && !allowed {
                        problems.push(format!(
                            "{}: {:?}@{}..{} belongs to no member",
                            path.display(),
                            child.kind(),
                            span.0,
                            span.1
                        ));
                    }
                }
                for member in entry.members() {
                    if !member.is_method() {
                        continue;
                    }
                    let (start, end) = member.span();
                    for parameter in member.parameters() {
                        let text = parameter.text();
                        if !source
                            .get(start..end)
                            .is_some_and(|slice| slice.contains(&text))
                        {
                            problems.push(format!(
                                "{}: parameter {:?} of a method at {start}..{end} is not inside the member",
                                path.display(),
                                text
                            ));
                        }
                    }
                }
            }
        }
        assert!(
            files > 100,
            "the corpus walk found {files} parsable file(s) — run from the crate root"
        );
        assert!(
            bodies > 100 && members > 100,
            "only {bodies} member bod(ies) and {members} members — the walk is not seeing the corpus"
        );
        assert!(
            problems.is_empty(),
            "{}",
            problems.join(
                "
"
            )
        );
        println!(
            "member gate: {members} member(s) in {bodies} member bod(ies) over {files} file(s)"
        );
    }

    /// Every `.ts` / `.ets` file under `fixtures/`.
    fn corpus() -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![Path::new("fixtures").to_path_buf()];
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
