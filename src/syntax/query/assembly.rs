//! The assembly stage's questions, answered on the tree.
//!
//! Four build files read the prepared TypeScript a source becomes — its module
//! statements, its local export clauses, its top-level statements, and the calls a
//! build-time rewrite has to find — and until this batch they asked an `oxc`
//! visitor for the answer. This module is the tree's own answer: one [`SyntaxTree`],
//! read through the facade ([`Item`], [`Expr`], [`Atom`], [`Ty`]) or, where the
//! facade has no spelling yet, through node kinds inside `src/syntax` — the one
//! layer allowed to compare them (`syntax/mod.rs` rule 1).
//!
//! Every reader here is a **query**: it takes a tree, answers values, and holds
//! nothing. Nothing is decided by scanning tokens; the one token reading left in
//! the assembly stage (`ets_transform::mentioned_outside_imports`) is the fallback
//! for a text the grammar refuses, and it does not live here.

use std::collections::HashSet;

use crate::syntax::ast::{
    atom_of_node, content_span, cook_string_body, Argument, AtomKind, Expr, ExprTailKind, ExprTree,
    Item, ItemKind, LiteralValue, SyntaxTree, Ty, TyForm,
};
use crate::syntax::generated::{SyntaxKind, SyntaxNode};
use crate::syntax::query::decl::Declarations;

// ------------------------------------------------------------ module specifiers

/// One module specifier: the request, and the span of its quoted literal.
pub(crate) struct ModuleSpecifier {
    pub(crate) request: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// The statement opens with `import type` / `export type`.
    pub(crate) type_only: bool,
}

/// Every module specifier in the file, in source order.
///
/// An `import` names one request, an `export … from` another. The span is the
/// quoted literal's own range, because the caller replaces the request by span
/// (re-printing the statement would drop the comments inside the binding list).
pub(crate) fn module_specifiers(tree: &SyntaxTree) -> Vec<ModuleSpecifier> {
    let mut out = Vec::new();
    for item in tree.body() {
        let (request, type_only) = match item.kind() {
            ItemKind::Import => (item.import_source(), item.is_type_only_import()),
            ItemKind::Export => (item.export_source(), item.is_type_only_export()),
            _ => continue,
        };
        let Some(request) = request else {
            continue;
        };
        let Some((start, end)) = request_literal_span(&item, &request) else {
            continue;
        };
        out.push(ModuleSpecifier {
            request,
            start,
            end,
            type_only,
        });
    }
    out
}

/// Where the quoted literal spelling `request` sits inside one statement.
///
/// The cooked value is compared first (a `\u0041` in the source spells the same
/// request); a literal the comparison cannot match falls back to the statement's
/// first string, which is the request in every module-declaration shape.
fn request_literal_span(item: &Item, request: &str) -> Option<(usize, usize)> {
    let mut first = None;
    for node in item.raw_node().descendants() {
        if node.kind() != SyntaxKind::STRING {
            continue;
        }
        let span = content_span(&node);
        first.get_or_insert(span);
        if cooked_string(&node) == request {
            return Some(span);
        }
    }
    first
}

/// A `STRING` node's value with its quotes dropped and its escapes decoded.
fn cooked_string(node: &SyntaxNode) -> String {
    let text = node.text().to_string();
    let body = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(&text);
    cook_string_body(body)
}

// ------------------------------------------------------------ import statements

/// One import / re-export statement, in the shape `ets_transform::ImportStatement`
/// reads (`ets_transform.rs`), so the assembly decisions see the same fields the
/// `oxc` visitor used to hand them.
pub(crate) struct ImportClause {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) is_export: bool,
    pub(crate) type_only: bool,
    pub(crate) default_binding: Option<String>,
    pub(crate) request: String,
    pub(crate) request_start: usize,
    pub(crate) request_end: usize,
    /// `(imported name, local name)` for each named binding.
    pub(crate) bindings: Vec<(String, String)>,
    /// `import * as name`: the whole module.
    pub(crate) namespace: Option<String>,
    /// `export * from …`.
    pub(crate) star: bool,
    /// `export * as name from …`.
    pub(crate) namespace_export: Option<String>,
    /// Bindings the source spelled `type` (`{ type Foo, Bar }`).
    pub(crate) inline_types: HashSet<String>,
    /// The local names written with an explicit `as` (`Foo as Foo` included).
    pub(crate) explicit_alias: HashSet<String>,
}

/// Every top-level import/re-export statement, in source order.
///
/// `import x = require('x')` is a value declaration, not a module clause: `oxc`
/// models it as a `TSImportEqualsDeclaration`, outside `Program::body`'s import
/// list, and this reader keeps the same boundary. A side-effect import
/// (`import './x'`) **is** a clause — it carries a request and no binding.
pub(crate) fn import_clauses(tree: &SyntaxTree) -> Vec<ImportClause> {
    let mut out = Vec::new();
    for item in tree.body() {
        match item.kind() {
            ItemKind::Import => {
                let Some(request) = item.import_source() else {
                    continue;
                };
                if item.import_equals().is_some() {
                    continue;
                }
                let (start, end) = item.span();
                let (request_start, request_end) =
                    request_literal_span(&item, &request).unwrap_or((start, start));
                let mut bindings = Vec::new();
                let mut inline_types = HashSet::new();
                let mut explicit_alias = HashSet::new();
                for specifier in item.import_specifiers() {
                    let imported = specifier.imported().unwrap_or_default();
                    let local = specifier.local().unwrap_or_default();
                    if specifier.is_type_only() {
                        inline_types.insert(imported.clone());
                    }
                    if specifier.is_renamed() {
                        explicit_alias.insert(local.clone());
                    }
                    bindings.push((imported, local));
                }
                out.push(ImportClause {
                    start,
                    end,
                    is_export: false,
                    type_only: item.is_type_only_import(),
                    default_binding: item.import_default(),
                    request,
                    request_start,
                    request_end,
                    bindings,
                    namespace: item.import_namespace(),
                    star: false,
                    namespace_export: None,
                    inline_types,
                    explicit_alias,
                });
            }
            ItemKind::Export => {
                let Some(request) = item.export_source() else {
                    continue;
                };
                let (start, end) = item.span();
                let (request_start, request_end) =
                    request_literal_span(&item, &request).unwrap_or((start, start));
                if item.is_export_all() || item.export_namespace().is_some() {
                    out.push(ImportClause {
                        start,
                        end,
                        is_export: true,
                        type_only: item.is_type_only_export(),
                        default_binding: None,
                        request,
                        request_start,
                        request_end,
                        bindings: Vec::new(),
                        namespace: None,
                        star: true,
                        namespace_export: item.export_namespace(),
                        inline_types: HashSet::new(),
                        explicit_alias: HashSet::new(),
                    });
                    continue;
                }
                let mut bindings = Vec::new();
                let mut inline_types = HashSet::new();
                let mut explicit_alias = HashSet::new();
                for specifier in item.export_specifiers() {
                    let local = specifier.local().unwrap_or_default();
                    let exported = specifier.exported().unwrap_or_default();
                    if specifier.is_type_only() {
                        inline_types.insert(local.clone());
                    }
                    if specifier.is_renamed() {
                        explicit_alias.insert(exported.clone());
                    }
                    bindings.push((local, exported));
                }
                out.push(ImportClause {
                    start,
                    end,
                    is_export: true,
                    type_only: item.is_type_only_export(),
                    default_binding: None,
                    request,
                    request_start,
                    request_end,
                    bindings,
                    namespace: None,
                    star: false,
                    namespace_export: None,
                    inline_types,
                    explicit_alias,
                });
            }
            _ => {}
        }
    }
    out
}

// ------------------------------------------------------------ local exports

/// One local `export { … }` clause that could be printed as `export type { … }`.
pub(crate) struct LocalExportClause {
    /// The `export` keyword's end — where ` type` is inserted.
    pub(crate) keyword_end: usize,
    /// `(local name, the specifier spells `type`)`, in source order.
    pub(crate) specifiers: Vec<(String, bool)>,
}

/// Every local `export { … }` clause worth a type-only decision.
///
/// The shapes that are already decided are not answers here: a `export type`
/// clause, an `export … from` clause and a clause carrying a declaration are
/// left as written, so only a local value clause with at least one specifier is
/// returned.
pub(crate) fn local_export_clauses(tree: &SyntaxTree) -> Vec<LocalExportClause> {
    let mut out = Vec::new();
    for item in tree.body() {
        if item.kind() != ItemKind::Export
            || item.is_type_only_export()
            || item.export_source().is_some()
            || item.declaration().is_some()
        {
            continue;
        }
        let specifiers = item.export_specifiers();
        if specifiers.is_empty() {
            continue;
        }
        let (start, _) = item.span();
        out.push(LocalExportClause {
            keyword_end: start + "export".len(),
            specifiers: specifiers
                .into_iter()
                .map(|specifier| {
                    (
                        specifier.local().unwrap_or_default(),
                        specifier.is_type_only(),
                    )
                })
                .collect(),
        });
    }
    out
}

// ------------------------------------------------------------ declarations

/// Every `interface` / `type` alias name the file declares **at module scope**.
///
/// `export interface X` is the same declaration behind a wrapper, and the
/// declaration index looks through it. This is the set a local `export { … }`
/// clause can name, so a type declared inside a namespace is not in it.
pub(crate) fn module_type_names(tree: &SyntaxTree) -> Vec<String> {
    let declarations = Declarations::of(tree);
    declarations
        .module_scope()
        .filter(|entry| matches!(entry.kind(), ItemKind::Interface | ItemKind::TypeAlias))
        .filter_map(|entry| entry.name().map(str::to_string))
        .collect()
}

/// Every `interface` / `type` alias name the file declares, however nested.
///
/// A `.d.ts` declares its types inside `declare namespace` / `declare module`
/// blocks, and the caller that classifies an import as type-only has to see
/// them, so this reading walks the whole declaration index.
pub(crate) fn declared_type_names(tree: &SyntaxTree) -> Vec<String> {
    let declarations = Declarations::of(tree);
    let mut names = Vec::new();
    for entry in declarations.entries() {
        // `export declare interface X {}`: the interface sits inside an ambient
        // declaration (`AMBIENT_DECLARATION`), one level below the declaration
        // `Entry::declaration` reports. The inner item is the one that names the type.
        let declaration = entry.declaration();
        let ambient = if declaration.kind() == ItemKind::AmbientDeclaration {
            declaration.declaration()
        } else {
            None
        };
        let (kind, name) = match &ambient {
            Some(inner) => (inner.kind(), inner.name()),
            None => (declaration.kind(), entry.name().map(str::to_string)),
        };
        if matches!(kind, ItemKind::Interface | ItemKind::TypeAlias) {
            if let Some(name) = name {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// Whether the file declares an enum called `name` with a **literal** member
/// initializer.
///
/// An enum is a value — its members are evaluated when the module loads — so a
/// module that imports it needs the binding at run time. The members are the
/// evidence: an initializer whose value is a literal is a constant the runtime
/// carries (the same rule as `ets_assemble::declares_runtime_enum`'s `oxc`
/// visitor, which asked `Expression::is_literal`).
pub(crate) fn declares_runtime_enum(tree: &SyntaxTree, name: &str) -> bool {
    let declarations = Declarations::of(tree);
    let Some(entry) = declarations
        .all_named(name)
        .find(|entry| entry.kind() == ItemKind::Enum)
    else {
        return false;
    };
    entry
        .item()
        .raw_node()
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::ENUM_ASSIGNMENT)
        .any(|assignment| {
            assignment
                .descendants()
                .find(|node| node.kind() == SyntaxKind::EXPRESSION)
                .and_then(|expression| Expr::new(&expression))
                .and_then(|expression| expression.tree().atom())
                .and_then(|atom| atom.literal())
                .is_some()
        })
}

/// Where the first top-level class starts, the anchor a source-order re-export is
/// put back at.
///
/// A bare `class X` and an `export class X` are the two spellings `oxc`'s reading
/// accepted (`Statement::ClassDeclaration` and `ExportNamedDeclaration` wrapping
/// one); `export default class X` is a statement kind of its own there and is not
/// an anchor, so it is not one here.
pub(crate) fn first_class_start(tree: &SyntaxTree) -> Option<usize> {
    for item in tree.body() {
        if item.kind() == ItemKind::Class {
            return Some(item.span().0);
        }
        if item.kind() != ItemKind::Export || item.is_default_export() {
            continue;
        }
        let Some(declaration) = item.declaration() else {
            continue;
        };
        if declaration.kind() == ItemKind::Class {
            // The **declaration's** start, not the `export` keyword's: the anchor is the
            // class itself, and `export` in front of it is a wrapper the reading looks
            // through (the same answer the removed visitor gave from `Class::span`).
            return Some(declaration.span().0);
        }
    }
    None
}

// ------------------------------------------------------------ statements

/// The top-level statements' source ranges, `Program::body`'s reading
/// (declarations, imports and exports; the directive prologue is excluded).
pub(crate) fn statement_spans(tree: &SyntaxTree) -> Vec<(usize, usize)> {
    tree.body().map(|item| item.span()).collect()
}

/// Whether the module declares anything a running program can observe.
///
/// A body made only of `interface` / `type` aliases, `import type` lines,
/// `export type` clauses, empty exports and empty statements is erased by the
/// reference compiler, so it leaves no record in the abc. Anything else keeps the
/// module.
#[cfg(test)]
pub(crate) fn has_runtime_code(tree: &SyntaxTree) -> bool {
    for item in tree.body() {
        let erased = match item.kind() {
            ItemKind::Interface | ItemKind::TypeAlias => true,
            // A plain `import './side-effect'` runs code elsewhere, so it keeps the module.
            ItemKind::Import => item.is_type_only_import(),
            ItemKind::Export => {
                item.is_type_only_export()
                    || (item.declaration().is_none()
                        && item.export_source().is_none()
                        && item.export_specifiers().is_empty())
            }
            // A directive prologue (`"use strict"`) is not a runtime declaration —
            // and `body()` already drops the leading run; a string expression
            // anywhere else was erased by the reference reader as well.
            ItemKind::Statement => is_string_statement(&item) || is_empty_statement(&item),
            _ => false,
        };
        if !erased {
            return false;
        }
    }
    true
}

/// An expression statement whose whole expression is one string literal.
#[cfg(test)]
fn is_string_statement(item: &Item) -> bool {
    let Some(expression) = item
        .raw_node()
        .children()
        .find(|child| child.kind() == SyntaxKind::EXPRESSION)
    else {
        return false;
    };
    let Some(expression) = Expr::new(&expression) else {
        return false;
    };
    expression
        .tree()
        .atom()
        .and_then(|atom| atom.literal())
        .is_some_and(|value| matches!(value, LiteralValue::String(_)))
}

/// A statement that writes nothing but its terminator (`;`).
#[cfg(test)]
fn is_empty_statement(item: &Item) -> bool {
    item.text()
        .chars()
        .all(|character| character == ';' || character.is_whitespace())
}

// ------------------------------------------------------------ calls

/// One call expression whose callee is a bare identifier.
pub(crate) struct CallSite {
    pub(crate) callee: String,
    /// The call's own range: callee start through the closing parenthesis
    /// (`oxc`'s `CallExpression.span`).
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Each argument's range, in source order, spread arguments included.
    pub(crate) arguments: Vec<(usize, usize)>,
    /// The first argument's value when it is one string literal, escapes cooked.
    pub(crate) first_string: Option<String>,
}

/// Every `name(…)` call in the file, in tree order.
///
/// A member callee (`this.$r(…)`) and a tagged template are not call sites here,
/// for the same reason the `oxc` visitor skipped them: the callee is not an
/// `Identifier`, and a tagged template is not a `CallExpression`.
pub(crate) fn call_sites(tree: &SyntaxTree) -> Vec<CallSite> {
    let mut out = Vec::new();
    for node in tree.root_node().descendants() {
        if node.kind() != SyntaxKind::EXPRESSION {
            continue;
        }
        let Some(expression) = Expr::new(&node) else {
            continue;
        };
        let tails = expression.tails();
        // The **leftmost** call of the chain is the call node the visitor reported: for
        // `$r('x').y` it is `$r('x')`, whose callee is the `$r` identifier, and the member
        // step that follows belongs to a different node.
        if tails.first().map(|tail| tail.kind()) != Some(ExprTailKind::Call) {
            continue;
        }
        let Some(head) = expression.head() else {
            continue;
        };
        let Some(callee) = atom_of_node(head.raw()).and_then(|atom| atom.identifier()) else {
            continue;
        };
        let Some(arguments_node) = tails[0].call_arguments_node() else {
            continue;
        };
        let (start, _) = expression.span();
        let (_, end) = content_span(&arguments_node);
        let mut arguments = Vec::new();
        let mut first_string = None;
        for child in arguments_node.children() {
            let range = content_span(&child);
            if arguments.is_empty() && child.kind() == SyntaxKind::EXPRESSION {
                first_string = Expr::new(&child)
                    .and_then(|argument| argument.tree().atom().and_then(|atom| atom.literal()));
            }
            if matches!(
                child.kind(),
                SyntaxKind::EXPRESSION | SyntaxKind::SPREAD_ELEMENT
            ) {
                arguments.push(range);
            }
        }
        let first_string = first_string.and_then(|value| match value {
            LiteralValue::String(value) => Some(value),
            _ => None,
        });
        out.push(CallSite {
            callee,
            start,
            end,
            arguments,
            first_string,
        });
    }
    out
}

/// One `key: X(…)` entry of an object literal whose value is a bare-identifier call.
pub(crate) struct PropertyCall {
    pub(crate) callee: String,
    /// The call's own range: callee start through the closing parenthesis.
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// The written arguments' range (first argument start through last argument
    /// end), `None` for a call with no arguments.
    pub(crate) arguments: Option<(usize, usize)>,
}

/// Every object-literal entry named `key` whose value is `X(…)` with `X` a bare
/// identifier, in tree order.
///
/// The decision reads the node, not a `key` token a string or a comment could
/// imitate: the entry has to be a `PAIR` of an `OBJECT` atom.
pub(crate) fn property_call_sites(tree: &SyntaxTree, key: &str) -> Vec<PropertyCall> {
    let mut out = Vec::new();
    for node in tree.root_node().descendants() {
        if node.kind() != SyntaxKind::OBJECT {
            continue;
        }
        let Some(object) = atom_of_node(&node) else {
            continue;
        };
        for entry in object.object_entries() {
            if entry.computed() || entry.key_text().as_deref() != Some(key) {
                continue;
            }
            let Some(value) = entry.value() else {
                continue;
            };
            let Some((callee, start, end, arguments)) = call_shape(&value) else {
                continue;
            };
            out.push(PropertyCall {
                callee,
                start,
                end,
                arguments,
            });
        }
    }
    out
}

/// `callee(start, end)` and its written argument range, for an expression that is exactly one
/// call of a bare identifier.
type CallShape = (String, usize, usize, Option<(usize, usize)>);

fn call_shape(expression: &Expr) -> Option<CallShape> {
    let tails = expression.tails();
    if tails.len() != 1 || tails[0].kind() != ExprTailKind::Call {
        return None;
    }
    let head = expression.head()?;
    let callee = atom_of_node(head.raw())?.identifier()?;
    let arguments_node = tails[0].call_arguments_node()?;
    let (start, _) = expression.span();
    let (_, end) = content_span(&arguments_node);
    let mut written: Vec<(usize, usize)> = Vec::new();
    for child in arguments_node.children() {
        if matches!(
            child.kind(),
            SyntaxKind::EXPRESSION | SyntaxKind::SPREAD_ELEMENT
        ) {
            written.push(content_span(&child));
        }
    }
    let arguments = match (written.first(), written.last()) {
        (Some(first), Some(last)) => Some((first.0, last.1)),
        _ => None,
    };
    Some((callee, start, end, arguments))
}

/// One `new X(…)` construction whose callee is a bare identifier.
pub(crate) struct ConstructorSite {
    pub(crate) callee: String,
    /// The `new` keyword's offset — where the call site is recognised.
    pub(crate) start: usize,
    /// Exactly one argument, and it is an object literal.
    pub(crate) single_object: bool,
}

/// Every `new X(…)` construction with a bare-identifier callee, in tree order.
///
/// `new a.C(…)` is not one: `oxc` read the callee as an `Expression::Identifier`,
/// so a member chain did not match, and the same test is kept here by requiring
/// the callee to fold to a single atom.
pub(crate) fn constructor_sites(tree: &SyntaxTree) -> Vec<ConstructorSite> {
    let mut out = Vec::new();
    for node in tree.root_node().descendants() {
        if node.kind() != SyntaxKind::NEW_EXPRESSION {
            continue;
        }
        let Some(atom) = atom_of_node(&node) else {
            continue;
        };
        let Some(parts) = atom.new_parts() else {
            continue;
        };
        let Some(callee) = parts.callee().and_then(|callee| callee.identifier()) else {
            continue;
        };
        if parts
            .callee_chain()
            .is_none_or(|chain| !matches!(chain, ExprTree::Atom(_)))
        {
            continue;
        }
        let arguments = parts.arguments();
        let single_object = arguments.len() == 1
            && matches!(
                &arguments[0],
                Argument::Expression(expression)
                    if expression
                        .tree()
                        .atom()
                        .is_some_and(|atom| atom.kind() == Some(AtomKind::Object))
            );
        out.push(ConstructorSite {
            callee,
            start: content_span(&node).0,
            single_object,
        });
    }
    out
}

/// Every type reference spelling `name`, as `[start, end)` ranges.
///
/// A reference is a `TYPE_IDENTIFIER` or a `GENERIC_TYPE` — the two forms `oxc`
/// answered as a `TSTypeReference` — so `typeof name` (a `TYPE_QUERY`) and a
/// dotted `A.name` are not included. The range covers the type arguments when
/// there are any, which is what the caller's replacement replaces.
pub(crate) fn type_reference_spans(tree: &SyntaxTree, name: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for node in tree.root_node().descendants() {
        if node.kind() != SyntaxKind::TYPE {
            continue;
        }
        let Some(ty) = Ty::new(&node) else {
            continue;
        };
        if !matches!(ty.form(), TyForm::Identifier | TyForm::Generic) {
            continue;
        }
        if ty.name().as_deref() != Some(name) {
            continue;
        }
        out.push(ty.span());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree the grammar reads whole — a test input with a recovery region would
    /// make the reading under test answer about the recovery, not about the source.
    fn tree(source: &str) -> SyntaxTree {
        let tree = SyntaxTree::parse(source).expect("the probe parses");
        assert!(tree.errors().is_empty(), "recovery regions in the probe");
        tree
    }

    #[test]
    fn specifiers_report_the_quoted_literals() {
        let source = "import a from 'mod-a';\nimport type { B } from \"mod-b\";\nexport * from 'mod-c';\nexport type { D } from 'mod-d';\nconst x = 1;\n";
        let found = module_specifiers(&tree(source));
        let seen: Vec<(&str, &str, bool)> = found
            .iter()
            .map(|specifier| {
                (
                    specifier.request.as_str(),
                    &source[specifier.start..specifier.end],
                    specifier.type_only,
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("mod-a", "'mod-a'", false),
                ("mod-b", "\"mod-b\"", true),
                ("mod-c", "'mod-c'", false),
                ("mod-d", "'mod-d'", true),
            ]
        );
    }

    #[test]
    fn import_clauses_carry_bindings_spans_and_type_marks() {
        let source =
            "import d, { a as b, type C } from 'm';\nexport * as ns from 'e';\nimport 'side';\n";
        let clauses = import_clauses(&tree(source));
        assert_eq!(clauses.len(), 3);
        let first = &clauses[0];
        assert_eq!(first.request, "m");
        assert_eq!(first.default_binding.as_deref(), Some("d"));
        assert_eq!(
            first.bindings,
            vec![
                ("a".to_string(), "b".to_string()),
                ("C".to_string(), "C".to_string())
            ]
        );
        assert!(first.inline_types.contains("C"));
        assert!(first.explicit_alias.contains("b"));
        assert_eq!(&source[first.request_start..first.request_end], "'m'");
        assert!(source[first.start..first.end].starts_with("import d,"));
        assert!(source[first.start..first.end].ends_with(';'));
        let second = &clauses[1];
        assert!(second.is_export && second.star);
        assert_eq!(second.namespace_export.as_deref(), Some("ns"));
        assert_eq!(second.request, "e");
        let third = &clauses[2];
        assert_eq!(third.request, "side");
        assert!(third.bindings.is_empty());
        assert!(third.default_binding.is_none());
        assert!(third.namespace.is_none());
    }

    #[test]
    fn local_export_clauses_skip_the_already_decided_shapes() {
        let source =
            "export { a, type b as c };\nexport type { d };\nexport { e } from 'm';\nexport class F {}\n";
        let clauses = local_export_clauses(&tree(source));
        assert_eq!(clauses.len(), 1);
        assert_eq!(clauses[0].keyword_end, "export".len());
        assert_eq!(
            clauses[0].specifiers,
            vec![("a".to_string(), false), ("b".to_string(), true)]
        );
    }

    #[test]
    fn module_scope_type_names_and_enum_runtime_members() {
        let source = "interface I {}\nexport type T = number;\nclass C { x!: I }\nconst enum E { A = 1, B = 's' }\nenum F { P, Q }\nenum G { Z = other }\n";
        let parsed = tree(source);
        assert_eq!(
            module_type_names(&parsed),
            vec!["I".to_string(), "T".to_string()]
        );
        assert!(declares_runtime_enum(&parsed, "E"));
        assert!(!declares_runtime_enum(&parsed, "F"));
        assert!(!declares_runtime_enum(&parsed, "G"));
        assert!(!declares_runtime_enum(&parsed, "Missing"));
    }

    #[test]
    fn statement_spans_leave_the_directive_prologue_out() {
        let source = "\"use strict\";\nimport a from 'm';\nconst b = 1;\n";
        let spans = statement_spans(&tree(source));
        let texts: Vec<&str> = spans
            .iter()
            .map(|(start, end)| &source[*start..*end])
            .collect();
        assert_eq!(texts, vec!["import a from 'm';", "const b = 1;"]);
    }

    #[test]
    fn runtime_code_is_decided_by_the_statement_families() {
        let erased_only = "interface I {}\ntype T = number;\nimport type { X } from 'm';\nexport type { T };\nexport {};\n";
        assert!(has_runtime_code(&tree(erased_only)));
        assert!(!has_runtime_code(&tree("interface I {}\nconst x = 1;\n")));
        // A side-effect import runs code elsewhere, so it keeps the module.
        assert!(!has_runtime_code(&tree("import './side';\n")));
        assert!(!has_runtime_code(&tree("function f() {}\n")));
        assert!(has_runtime_code(&tree("\"use strict\";\n")));
        assert!(has_runtime_code(&tree(";\n")));
    }

    #[test]
    fn first_class_start_is_the_written_class_anchor() {
        let source = "const a = 1;\nexport class B {}\n";
        assert_eq!(
            first_class_start(&tree(source)),
            Some("const a = 1;\nexport ".len())
        );
        assert_eq!(first_class_start(&tree("const a = 1;\n")), None);
        // `export default class` is a statement shape of its own, not this anchor.
        assert_eq!(
            first_class_start(&tree("export default class C {}\n")),
            None
        );
    }

    #[test]
    fn call_sites_are_bare_identifier_calls() {
        let source = "const a = $r('app.string.x', item.name);\nconst b = $rawfile('f.png');\nconst c = this.$r('x');\nconst d = $r('x').toString();\n";
        let sites = call_sites(&tree(source));
        let names: Vec<&str> = sites.iter().map(|site| site.callee.as_str()).collect();
        assert_eq!(names, vec!["$r", "$rawfile", "$r"]);
        assert_eq!(sites[0].first_string.as_deref(), Some("app.string.x"));
        assert_eq!(sites[0].arguments.len(), 2);
        assert!(source[sites[0].start..sites[0].end].starts_with("$r("));
        assert!(source[sites[0].start..sites[0].end].ends_with(')'));
        assert_eq!(sites[1].first_string.as_deref(), Some("f.png"));
        assert_eq!(&source[sites[2].start..sites[2].end], "$r('x')");
    }

    #[test]
    fn property_call_sites_read_the_object_pair() {
        let source = "const d = { builder: Text('a'), other: Foo() };\n";
        let sites = property_call_sites(&tree(source), "builder");
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].callee, "Text");
        assert_eq!(&source[sites[0].start..sites[0].end], "Text('a')");
        assert_eq!(
            sites[0].arguments.map(|(start, end)| &source[start..end]),
            Some("'a'")
        );
    }

    #[test]
    fn constructor_sites_keep_the_single_object_argument() {
        let source = "const a = new CustomDialogController({ x: 1 });\nconst b = new CustomDialogController(a, b);\nconst c = new NS.Controller({});\n";
        let sites = constructor_sites(&tree(source));
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].callee, "CustomDialogController");
        assert!(sites[0].single_object);
        assert_eq!(
            sites[0].start,
            source.find("new").expect("the source writes one")
        );
        assert!(!sites[1].single_object);
    }

    #[test]
    fn type_references_cover_the_arguments_and_skip_the_other_forms() {
        let source = "let a: ESObject;\nlet b: ESObject<number>;\nlet c: A.ESObject;\nlet d: typeof ESObject;\n";
        let spans = type_reference_spans(&tree(source), "ESObject");
        let texts: Vec<&str> = spans
            .iter()
            .map(|(start, end)| &source[*start..*end])
            .collect();
        assert_eq!(texts, vec!["ESObject", "ESObject<number>"]);
    }
}
