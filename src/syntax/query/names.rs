//! R3b — the names a module reads, on the typed tree (L2).
//!
//! `build/imports.rs` and `build/ets_transform.rs` decide which `import` bindings
//! stay value imports by reading names off an `oxc` parse. This module answers the
//! same readings on the typed tree, so a reader can be replaced without an `oxc`
//! parse:
//!
//! | reading | entry point | oxc counterpart |
//! |---|---|---|
//! | value position, bare names | [`reference_spans`]`(_, `[`NamesMode::Value`]`)`, [`value_used_names`] | `process_import::value_used_names` |
//! | every reference, types included | [`reference_spans`]`(_, `[`NamesMode::All`]`)` | `ets_transform::used_names`'s `all` |
//! | resolved to the declaration that answers it | [`used_names`], [`import_bindings_as_values`] | `ets_transform::value_uses`, `imports::value_bindings` |
//!
//! plus the module-declaration shapes `ets_transform::early_kit_export_keys` reads
//! ([`import_shapes`], [`export_shapes`]).
//!
//! ## The three skip rules
//!
//! 1. **Type positions.** [`NamesMode::Value`] erases them: a `TYPE`, a
//!    `TYPE_ANNOTATION`, type arguments, an `implements` clause, a type alias and
//!    type parameters keep no binding alive — the same six overrides
//!    `process_import::value_used_names` installs on the `oxc` visitor.
//!    [`NamesMode::All`] keeps them, because the all set is what keeps a binding
//!    alive as a *type*.
//! 2. **Declared names are not references.** A declaration's own name, a
//!    declarator's first child and a parameter's first child are bindings (`oxc`
//!    spells them `BindingIdentifier`, never `IdentifierReference`), so their
//!    tokens are recorded in `skip`. A type parameter is the one name that has to
//!    be skipped *inside* a type position in [`NamesMode::All`]: its constraint
//!    and default are type references and are read.
//! 3. **Property names are not references.** An object key (`{x: y}`) and the name
//!    after a `.` / `?.` are `IdentifierName`s on the `oxc` side, never
//!    references. The object-key half is structural (`PROPERTY_IDENTIFIER` /
//!    `_PROPERTY_NAME`); the member-access half is positional — the token a `.`
//!    follows — exactly as `build.rs:1417`'s `value_used_names_typed` reads it.
//!
//! Interface heritage is the one type position the *value* reading keeps:
//! `interface I extends rpc.Parcelable` names `rpc` as a value on the `oxc` side
//! (`walk_ts_interface_heritage`), so the heritage clause keeps its first type
//! name and the interface body contributes nothing.
//!
//! ## What it deliberately does not do
//!
//! The boundaries are [`Symbols`]' own: no type-parameter scoping and no
//! re-declaration / overload merging. Destructuring bindings *are* read (the
//! table binds them). A reference the table answers with a declaration other than
//! an `Import` is not a read of an import binding — that is the shadow rule,
//! resolved by binding instead of by scope spelling.
//!
//! ## The parity gate
//!
//! `mod gate` compares every reading here with its `oxc` counterpart over the
//! `fixtures/**/*.ets` and `fixtures/**/*.ts` corpora, **restricted to import
//! binding names** — the one restriction `VUN-TYPED-DESIGN` §4.2 allows, because
//! the bare name set's symmetric difference (669 names) must not become anybody's
//! verdict. `NAMES_ORACLE_DUMP=<path>` writes the full report;
//! `NAMES_ORACLE_ONLY=<substring>` runs one file.
#![allow(dead_code)]

use std::collections::HashSet;

use rowan::NodeOrToken;

use crate::syntax::ast::{Item, ItemKind, SyntaxTree};
use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};
use crate::syntax::query::symbol::{DeclKind, SpanKey, Symbols};

/// Which reading of one module to produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamesMode {
    /// A reference where the program needs a value: every type position is
    /// erased.
    Value,
    /// Every reference, type positions included.
    All,
}

/// Every name a module references, in source order, as
/// `(byte span of the name token, spelling)`.
///
/// The span is the **token's** span, the coordinate [`Symbols::resolve`] is asked
/// by, so the answer can be resolved without a second copy of the position.
pub(crate) fn reference_spans(tree: &SyntaxTree, mode: NamesMode) -> Vec<(SpanKey, String)> {
    let mut finder = Finder::new(tree, mode);
    finder.visit(tree.root_node());
    finder.names
}

/// The bare value-position name set — `process_import::value_used_names`, which
/// is what `build.rs:1417`'s `value_used_names_typed` answers.
pub(crate) fn value_used_names(tree: &SyntaxTree) -> HashSet<String> {
    reference_spans(tree, NamesMode::Value)
        .into_iter()
        .map(|(_, name)| name)
        .collect()
}

/// The two readings of one module — `ets_transform::used_names`.
pub(crate) struct UsedNames {
    /// The names read where the program needs a value, resolved against this
    /// file's own declarations, plus the re-exported names.
    pub(crate) value: HashSet<String>,
    /// The names referenced anywhere, type positions included, plus the
    /// re-exported names.
    pub(crate) all: HashSet<String>,
}

/// The two readings of one module (`ets_transform::used_names`).
pub(crate) fn used_names(tree: &SyntaxTree) -> UsedNames {
    let mut all: HashSet<String> = reference_spans(tree, NamesMode::All)
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    let reexported = reexported_names(tree);
    all.extend(reexported.iter().cloned());
    let mut value = resolved_value_names(tree);
    value.extend(reexported);
    UsedNames { value, all }
}

/// The import bindings this file reads as values — `imports::value_bindings`.
///
/// One rule for every import spelling: a value-position reference the symbol
/// table resolves to an `Import` declaration puts that binding in the set. The
/// table registers the local name (`b` in `import { a as b }`) at the program
/// scope (`symbol.rs:414-424`), so the answer is per binding, and a reference a
/// nearer declaration answers is not counted — the shadow rule `imports.rs:654`
/// gets from `get_resolved_references(symbol).any(|r| r.flags().is_value())`.
pub(crate) fn import_bindings_as_values(tree: &SyntaxTree) -> HashSet<String> {
    let symbols = Symbols::of(tree);
    let type_only = type_only_import_bindings(tree);
    let mut out = HashSet::new();
    for (span, name) in reference_spans(tree, NamesMode::Value) {
        // A `type` keyword takes the value meaning out of the binding: `oxc` binds such a
        // specifier with `SymbolFlags::TypeImport` (`oxc_semantic/src/binder.rs:302-322`)
        // and records **no** value reference to it, even where the source wrongly uses it
        // as one (measured: `import type { MenuItem } …; MenuItem.create(…)` answers
        // `refs=[]`, while `import { MenuItem } …` answers `refs=[ReferenceFlags(Read)]`).
        if type_only.contains(&name) {
            continue;
        }
        if symbols
            .resolve(span)
            .is_some_and(|declaration| declaration.kind == DeclKind::Import)
        {
            out.insert(name);
        }
    }
    out
}

/// The import bindings a `type` keyword makes type-only: the statement's
/// (`import type { a }`) or the specifier's (`import { type a }`).
fn type_only_import_bindings(tree: &SyntaxTree) -> HashSet<String> {
    let mut out = HashSet::new();
    for item in tree.body() {
        if item.kind() != ItemKind::Import {
            continue;
        }
        if item.is_type_only_import() {
            for specifier in item.import_specifiers() {
                if let Some(local) = specifier.local() {
                    out.insert(local);
                }
            }
            if let Some(default) = item.import_default() {
                out.insert(default);
            }
            if let Some(namespace) = item.import_namespace() {
                out.insert(namespace);
            }
            if let Some(equals) = item.import_equals() {
                out.insert(equals);
            }
            continue;
        }
        for specifier in item.import_specifiers() {
            if specifier.is_type_only() {
                if let Some(local) = specifier.local() {
                    out.insert(local);
                }
            }
        }
    }
    out
}

/// The names a value-position reference reads, minus the ones a declaration in
/// this file answers: `ets_transform::value_uses`'s shadow rule, resolved by
/// binding through [`Symbols`] instead of by scope spelling.
///
/// A reference that resolves to nothing is kept: it is an SDK / global name, and
/// nothing in this file shadows it.
fn resolved_value_names(tree: &SyntaxTree) -> HashSet<String> {
    let symbols = Symbols::of(tree);
    let mut out = HashSet::new();
    for (span, name) in reference_spans(tree, NamesMode::Value) {
        match symbols.resolve(span) {
            Some(declaration) if declaration.kind != DeclKind::Import => {}
            _ => {
                out.insert(name);
            }
        }
    }
    out
}

/// `export { X }` without a source hands `X` to the module's consumers, so it is
/// read as a value even when no expression in this file names it
/// (`ets_transform.rs:471-482`).
fn reexported_names(tree: &SyntaxTree) -> Vec<String> {
    let mut out = Vec::new();
    for item in tree.body() {
        if item.kind() != ItemKind::Export
            || item.export_source().is_some()
            || item.is_type_only_export()
        {
            continue;
        }
        // `export { type X }` carries its type marker on the specifier, not on the
        // statement: the `oxc` side inserts every specifier of a value-kind export
        // clause, so this does too.
        for specifier in item.export_specifiers() {
            if let Some(local) = specifier.local() {
                out.push(local);
            }
        }
    }
    out
}

/// One `import` statement, in the shape `imports.rs` and `ets_transform.rs` read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportShape {
    /// The `'…'` module specifier, escapes cooked.
    pub(crate) request: Option<String>,
    /// `import type …`.
    pub(crate) type_only: bool,
    /// `{ a, b as c }` — `(imported, local)`, in source order.
    pub(crate) named: Vec<(String, String)>,
    /// `d` in `import d from 'x'`.
    pub(crate) default: Option<String>,
    /// `ns` in `import * as ns from 'x'`.
    pub(crate) namespace: Option<String>,
    /// `x` in `import x = require('x')`, a form `oxc` models as its own statement.
    pub(crate) equals: Option<String>,
    /// `import 'x'` — a request with no binding.
    pub(crate) side_effect: bool,
}

/// The four spellings of a top-level `export` statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportForm {
    /// `export { a, b as c } [from '…']`, `export type { … }`, `export class C {}`,
    /// `export const x = 1`.
    Named,
    /// `export * from '…'`, `export * as ns from '…'`.
    All,
    /// `export default …`.
    Default,
    /// `export as namespace X;` — TypeScript's UMD namespace declaration.
    Namespace,
    /// `export = expr` (TypeScript's CommonJS export assignment).
    Assignment,
}

/// One `export` statement, in the shape `ets_transform::early_kit_export_keys`
/// reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportShape {
    pub(crate) form: ExportForm,
    /// The `'…'` module specifier of `export … from 'x'`, escapes cooked.
    pub(crate) request: Option<String>,
    /// `export * …` — true for both star forms, with or without `as ns`.
    pub(crate) star: bool,
    /// `export type …` (statement level; `export { type a }` is not type-only).
    pub(crate) type_only: bool,
    /// `{ a, b as c }` — `(local, exported)`, in source order.
    pub(crate) named: Vec<(String, String)>,
    /// `ns` in `export * as ns from 'x'`.
    pub(crate) namespace: Option<String>,
    /// The statement carries a declaration (`export class C {}`,
    /// `export const x = 1`, `export struct S {}`) rather than a clause.
    pub(crate) has_declaration: bool,
}

/// Every top-level `import` statement, in source order.
pub(crate) fn import_shapes(tree: &SyntaxTree) -> Vec<ImportShape> {
    let mut out = Vec::new();
    for item in tree.body() {
        if item.kind() != ItemKind::Import {
            continue;
        }
        let request = item.import_source();
        let type_only = item.is_type_only_import();
        if item.is_side_effect_import() {
            out.push(ImportShape {
                request,
                type_only,
                named: Vec::new(),
                default: None,
                namespace: None,
                equals: None,
                side_effect: true,
            });
            continue;
        }
        if let Some(equals) = item.import_equals() {
            out.push(ImportShape {
                request,
                type_only,
                named: Vec::new(),
                default: None,
                namespace: None,
                equals: Some(equals),
                side_effect: false,
            });
            continue;
        }
        let named = item
            .import_specifiers()
            .into_iter()
            .map(|specifier| {
                (
                    specifier.imported().unwrap_or_default(),
                    specifier.local().unwrap_or_default(),
                )
            })
            .collect();
        out.push(ImportShape {
            request,
            type_only,
            named,
            default: item.import_default(),
            namespace: item.import_namespace(),
            equals: None,
            side_effect: false,
        });
    }
    out
}

/// Every top-level `export` statement, in source order.
pub(crate) fn export_shapes(tree: &SyntaxTree) -> Vec<ExportShape> {
    let mut out = Vec::new();
    for item in tree.body() {
        let kind = item.kind();
        if kind != ItemKind::Export {
            if is_inline_export(&item, kind) {
                out.push(ExportShape {
                    form: ExportForm::Named,
                    request: None,
                    star: false,
                    type_only: false,
                    named: Vec::new(),
                    namespace: None,
                    has_declaration: true,
                });
            }
            continue;
        }
        let request = item.export_source();
        let namespace = item.export_namespace();
        let star = item.is_export_all() || namespace.is_some();
        let declaration = item.declaration();
        let as_namespace = crate::syntax::ast::structural_tokens(item.raw_node())
            .any(|token| token.kind() == SyntaxKind::NAMESPACE_KW);
        let form = if item.export_assignment().is_some() {
            ExportForm::Assignment
        } else if item.is_default_export() {
            ExportForm::Default
        } else if as_namespace {
            ExportForm::Namespace
        } else if star {
            ExportForm::All
        } else {
            ExportForm::Named
        };
        // `oxc` sets `export_kind = Type` when the statement writes `type`, **and** when the
        // declaration it carries is ambient (`export declare …`) or type-only
        // (`export interface …`, `export type A = …`): it asks
        // `declaration.declare() || declaration.is_type()`
        // (`oxc_parser/src/js/module.rs:530`).
        let type_only = item.is_type_only_export()
            || declaration.as_ref().is_some_and(|declaration| {
                matches!(
                    declaration.kind(),
                    ItemKind::Interface | ItemKind::TypeAlias | ItemKind::AmbientDeclaration
                )
            });
        let named = item
            .export_specifiers()
            .into_iter()
            .map(|specifier| {
                (
                    specifier.local().unwrap_or_default(),
                    specifier.exported().unwrap_or_default(),
                )
            })
            .collect();
        out.push(ExportShape {
            form,
            request,
            star,
            type_only,
            named,
            namespace,
            // `oxc`'s `ExportNamedDeclaration.declaration`: a clause names no declaration,
            // and `export default …` is a statement kind of its own.
            has_declaration: form == ExportForm::Named && declaration.is_some(),
        });
    }
    out
}

/// The declarations that write `export` **inside** their own node: only the ArkTS
/// `struct` rules do (`typescript.abnf:1313`/`:1318`), so the facade answers
/// [`ItemKind::Component`] / [`ItemKind::Struct`] and the statement is not an
/// `EXPORT_STATEMENT`. `oxc` sees the prepared text, where the keyword sits in
/// front of a `class`, as an `ExportNamedDeclaration` with a declaration.
fn is_inline_export(item: &Item, kind: ItemKind) -> bool {
    matches!(kind, ItemKind::Component | ItemKind::Struct)
        && crate::syntax::ast::structural_tokens(item.raw_node())
            .any(|token| token.kind() == SyntaxKind::EXPORT_KW)
}

/// The `KitExportKey` sequence `ets_transform::early_kit_export_keys` builds: the
/// `@kit.*` re-exports written above the first class, in source order
/// (`ets_transform.rs:1090-1176`). A file with no class has no deferral to
/// compensate for and answers an empty sequence.
pub(crate) fn early_kit_export_keys(tree: &SyntaxTree) -> Vec<KitExportKey> {
    let mut keys = Vec::new();
    let mut has_class = false;
    for item in tree.body() {
        if matches!(
            item.kind(),
            ItemKind::Class | ItemKind::Struct | ItemKind::Component
        ) {
            has_class = true;
            break;
        }
        if item.kind() != ItemKind::Export {
            continue;
        }
        // `export class X`, `export const x = 1`: the wrapper ends the range as
        // much as a bare class does. `export default class X {}` does not — on the
        // `oxc` side it is an `ExportDefaultDeclaration`, not a named export.
        if item.declaration().is_some() && !item.is_default_export() {
            has_class = true;
            break;
        }
        let Some(request) = item.export_source() else {
            continue;
        };
        if !request.starts_with("@kit.") {
            continue;
        }
        let namespace = item.export_namespace();
        if item.is_export_all() || namespace.is_some() {
            keys.push(KitExportKey {
                request,
                star: true,
                type_only: item.is_type_only_export(),
                bindings: Vec::new(),
                namespace,
            });
        } else {
            keys.push(KitExportKey {
                request,
                star: false,
                type_only: item.is_type_only_export(),
                bindings: item
                    .export_specifiers()
                    .into_iter()
                    .map(|specifier| {
                        (
                            specifier.local().unwrap_or_default(),
                            specifier.exported().unwrap_or_default(),
                        )
                    })
                    .collect(),
                namespace: None,
            });
        }
    }
    if !has_class {
        return Vec::new();
    }
    keys
}

/// The statement shape a deferred Kit re-export is recognised by
/// (`ets_transform.rs:1090`): the request, the clause, and the bindings in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KitExportKey {
    pub(crate) request: String,
    pub(crate) star: bool,
    pub(crate) type_only: bool,
    pub(crate) bindings: Vec<(String, String)>,
    pub(crate) namespace: Option<String>,
}

// ---------------------------------------------------------------------------
// The walk
// ---------------------------------------------------------------------------

fn is_name(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER | SyntaxKind::UNDEFINED
    )
}

fn is_name_holder(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::_TYPE_IDENTIFIER
            | SyntaxKind::_IDENTIFIER
            | SyntaxKind::_MODULE
            | SyntaxKind::NESTED_TYPE_IDENTIFIER
            | SyntaxKind::NESTED_IDENTIFIER
    )
}

fn span_of(token: &SyntaxToken) -> SpanKey {
    (
        u32::from(token.text_range().start()) as usize,
        u32::from(token.text_range().end()) as usize,
    )
}

/// The name a declaration node writes, by its token's byte start.
fn name_token_start(node: &SyntaxNode) -> Option<usize> {
    for child in node.children_with_tokens() {
        match child {
            NodeOrToken::Token(token) => {
                if is_name(token.kind()) {
                    return Some(span_of(&token).0);
                }
            }
            NodeOrToken::Node(inner) => {
                if is_name_holder(inner.kind()) {
                    if let Some(start) = name_token_start(&inner) {
                        return Some(start);
                    }
                }
            }
        }
    }
    None
}

/// The kinds that write a declaration's own name — a binding, not a reference.
fn is_declaration(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::FUNCTION_DECLARATION
            | SyntaxKind::GENERATOR_FUNCTION_DECLARATION
            | SyntaxKind::ARKTS_FUNCTION_DECLARATION
            | SyntaxKind::CLASS_DECLARATION
            | SyntaxKind::ABSTRACT_CLASS_DECLARATION
            | SyntaxKind::STRUCT_DECLARATION
            | SyntaxKind::COMPONENT_DECLARATION
            | SyntaxKind::CLASS
            | SyntaxKind::ENUM_DECLARATION
            | SyntaxKind::INTERFACE_DECLARATION
            | SyntaxKind::TYPE_ALIAS_DECLARATION
            | SyntaxKind::METHOD_DEFINITION
            | SyntaxKind::METHOD_SIGNATURE
            | SyntaxKind::ABSTRACT_METHOD_SIGNATURE
            | SyntaxKind::PROPERTY_SIGNATURE
            | SyntaxKind::FIELD_DEFINITION
            | SyntaxKind::PUBLIC_FIELD_DEFINITION
            | SyntaxKind::INTERNAL_MODULE
            | SyntaxKind::MODULE
    )
}

struct Finder {
    mode: NamesMode,
    names: Vec<(SpanKey, String)>,
    /// Token starts that write a binding, not a reference.
    skip: HashSet<usize>,
    /// Token starts whose previous code token is a `.` / `?.`: a property name.
    property: HashSet<usize>,
}

impl Finder {
    fn new(tree: &SyntaxTree, mode: NamesMode) -> Finder {
        // The property-name test is positional: the token the grammar writes after
        // a `.` is a name in the member expression, not a reference. This is the
        // same reading `build.rs:1653` uses.
        let full = tree.root_node().text().to_string();
        let tokens = crate::build::lex::tokenize(&full);
        let mut property = HashSet::new();
        for pair in tokens.windows(2) {
            if pair[0].kind == crate::build::lex::Kind::Punct
                && (pair[0].text == "." || pair[0].text == "?.")
            {
                property.insert(pair[1].start);
            }
        }
        Finder {
            mode,
            names: Vec::new(),
            skip: HashSet::new(),
            property,
        }
    }

    fn token(&mut self, token: &SyntaxToken) {
        if !is_name(token.kind()) {
            return;
        }
        let span = span_of(token);
        if self.skip.contains(&span.0) || self.property.contains(&span.0) {
            return;
        }
        self.names.push((span, token.text().to_owned()));
    }

    /// The first name inside a heritage clause's type, skipping type arguments.
    fn first_type_name(&mut self, node: &SyntaxNode) {
        for child in node.children_with_tokens() {
            match child {
                NodeOrToken::Token(token) => {
                    if is_name(token.kind()) {
                        self.token(&token);
                        return;
                    }
                }
                NodeOrToken::Node(inner) => {
                    if inner.kind() == SyntaxKind::TYPE_ARGUMENTS {
                        continue;
                    }
                    let before = self.names.len();
                    self.first_type_name(&inner);
                    if self.names.len() != before {
                        return;
                    }
                }
            }
        }
    }

    /// Record every name token in a subtree as a **binding**, not a reference.
    fn skip_subtree(&mut self, node: &SyntaxNode) {
        for child in node.children_with_tokens() {
            match child {
                NodeOrToken::Token(token) => {
                    if is_name(token.kind()) {
                        self.skip.insert(span_of(&token).0);
                    }
                }
                NodeOrToken::Node(inner) => self.skip_subtree(&inner),
            }
        }
    }

    fn heritage(&mut self, node: &SyntaxNode) {
        for child in node.children() {
            if child.kind() == SyntaxKind::TYPE {
                self.first_type_name(&child);
            }
        }
    }

    fn visit(&mut self, node: &SyntaxNode) {
        let kind = node.kind();
        // An import statement names its own bindings; naming a binding is not
        // reading it (`oxc`: `visit_import_declaration` does not walk).
        if matches!(
            kind,
            SyntaxKind::IMPORT_STATEMENT | SyntaxKind::IMPORT_ALIAS
        ) {
            return;
        }
        match self.mode {
            NamesMode::Value => match kind {
                // A type is erased at run time; nothing inside it keeps a binding
                // alive.
                SyntaxKind::TYPE
                | SyntaxKind::TYPE_ANNOTATION
                | SyntaxKind::TYPE_ARGUMENTS
                | SyntaxKind::TYPE_PARAMETERS
                | SyntaxKind::TYPE_PARAMETER
                | SyntaxKind::IMPLEMENTS_CLAUSE
                | SyntaxKind::TYPE_ALIAS_DECLARATION => return,
                // The heritage clause names values; the body only names types.
                SyntaxKind::INTERFACE_DECLARATION => {
                    for child in node.children() {
                        if child.kind() == SyntaxKind::EXTENDS_TYPE_CLAUSE {
                            self.heritage(&child);
                        }
                    }
                    return;
                }
                _ => {}
            },
            NamesMode::All => {
                // The declared name of a type parameter is a binding; its
                // constraint and default are type references and are read. No
                // other type position opens one, so nothing else is skipped here.
                if kind == SyntaxKind::TYPE_PARAMETER {
                    if let Some(start) = name_token_start(node) {
                        self.skip.insert(start);
                    }
                }
            }
        }
        match kind {
            // A member / object literal key is not a reference (`{x: y}` names no
            // `x`); only a computed key's expression is one.
            SyntaxKind::PROPERTY_IDENTIFIER => return,
            SyntaxKind::_PROPERTY_NAME => {
                for child in node.children() {
                    if child.kind() == SyntaxKind::COMPUTED_PROPERTY_NAME {
                        self.visit(&child);
                    }
                }
                return;
            }
            // An export clause names no value; `export default expr` is an
            // expression and `export class C {}` a declaration.
            SyntaxKind::EXPORT_STATEMENT => {
                for child in node.children() {
                    if child.kind() == SyntaxKind::DECLARATION
                        || child.kind() == SyntaxKind::EXPRESSION
                        || child.kind() == SyntaxKind::_EXPRESSIONS
                        || is_declaration(child.kind())
                    {
                        self.visit(&child);
                    }
                }
                return;
            }
            _ => {}
        }
        if is_declaration(kind) {
            if let Some(start) = name_token_start(node) {
                self.skip.insert(start);
            }
        }
        // A declarator / parameter writes its binding **first**: a bare identifier
        // token, or a pattern node whose names are bindings. The type and the
        // default value follow and are walked.
        if matches!(
            kind,
            SyntaxKind::VARIABLE_DECLARATOR
                | SyntaxKind::REQUIRED_PARAMETER
                | SyntaxKind::OPTIONAL_PARAMETER
                | SyntaxKind::REQUIRED_PARAMETER_ALIAS
                | SyntaxKind::OPTIONAL_PARAMETER_ALIAS
                | SyntaxKind::REST_PATTERN
        ) {
            let mut first = true;
            for child in node.children_with_tokens() {
                if let NodeOrToken::Node(inner) = &child {
                    if inner.kind().is_trivia() {
                        continue;
                    }
                }
                if first {
                    first = false;
                    match child {
                        NodeOrToken::Token(token) => {
                            if is_name(token.kind()) {
                                self.skip.insert(span_of(&token).0);
                            }
                        }
                        NodeOrToken::Node(inner) => self.skip_subtree(&inner),
                    }
                    continue;
                }
                match child {
                    NodeOrToken::Token(token) => self.token(&token),
                    NodeOrToken::Node(inner) => self.visit(&inner),
                }
            }
            return;
        }
        for child in node.children_with_tokens() {
            match child {
                NodeOrToken::Token(token) => self.token(&token),
                NodeOrToken::Node(inner) => self.visit(&inner),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The parity gate (R3b-0)
// ---------------------------------------------------------------------------

/// Compare every reading above with its `oxc` counterpart on the two corpora,
/// restricted to import binding names.
///
/// The `oxc` arm reads the **prepared** source, the same preparation
/// `ets_transform::prepared_source` (`:2012`) and `imports::value_bindings`
/// (`:622-668`) apply, because a `.ets` file does not parse as TypeScript until
/// `struct` becomes `class` and the child blocks are rewritten.
#[cfg(test)]
mod gate {
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    use oxc_allocator::Allocator;
    use oxc_ast::ast::{ImportDeclarationSpecifier, Program, Statement};
    use oxc_parser::Parser;
    use oxc_semantic::SemanticBuilder;
    use oxc_span::SourceType;

    use super::{
        early_kit_export_keys, export_shapes, import_bindings_as_values, import_shapes, used_names,
        value_used_names, ExportForm, ExportShape, ImportShape, KitExportKey, SyntaxTree,
    };

    // ---------------------------------------------------------------- corpus

    /// Every `.<extension>` file under `fixtures/`, walked exactly as
    /// `ets_component.rs:3844` walks it: `symlink_metadata`, so a fixture's
    /// self-referential `project` link does not recurse.
    fn corpus(extension: &str) -> Vec<PathBuf> {
        fn walk(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk(&path, extension, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|found| found.to_str()) == Some(extension)
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            extension,
            &mut out,
        );
        out.sort();
        out
    }

    // ------------------------------------------------------ oxc reference arms

    /// `imports.rs:622-668` (`value_bindings`) on an already-parsed program: for
    /// every specifier, whether the semantic model resolves a value reference to
    /// its symbol.
    fn oxc_value_bindings(program: &Program<'_>) -> HashSet<String> {
        let semantic = SemanticBuilder::new().build(program).semantic;
        let mut out = HashSet::new();
        for statement in &program.body {
            let Statement::ImportDeclaration(declaration) = statement else {
                continue;
            };
            for specifier in declaration.specifiers.iter().flatten() {
                let local = match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(specifier) => &specifier.local,
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                        &specifier.local
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                        &specifier.local
                    }
                };
                let Some(symbol) = local.symbol_id.get() else {
                    continue;
                };
                let used_as_value = semantic
                    .scoping()
                    .get_resolved_references(symbol)
                    .any(|reference| reference.flags().is_value());
                if used_as_value {
                    out.insert(local.name.to_string());
                }
            }
        }
        out
    }

    /// The `oxc` shape of one `import` statement, field for field with
    /// [`ImportShape`].
    fn oxc_import_shapes(program: &Program<'_>) -> Vec<ImportShape> {
        let mut out = Vec::new();
        for statement in &program.body {
            let Statement::ImportDeclaration(declaration) = statement else {
                continue;
            };
            let mut named = Vec::new();
            let mut default = None;
            let mut namespace = None;
            for specifier in declaration.specifiers.iter().flatten() {
                match specifier {
                    ImportDeclarationSpecifier::ImportSpecifier(specifier) => named.push((
                        specifier.imported.name().to_string(),
                        specifier.local.name.to_string(),
                    )),
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(specifier) => {
                        default = Some(specifier.local.name.to_string())
                    }
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(specifier) => {
                        namespace = Some(specifier.local.name.to_string())
                    }
                }
            }
            out.push(ImportShape {
                request: Some(declaration.source.value.to_string()),
                type_only: declaration.import_kind.is_type(),
                named,
                default,
                namespace,
                equals: None,
                side_effect: declaration
                    .specifiers
                    .as_ref()
                    .is_none_or(|specifiers| specifiers.is_empty()),
            });
        }
        out
    }

    /// The `oxc` shape of one `export` statement, field for field with
    /// [`ExportShape`].
    fn oxc_export_shapes(program: &Program<'_>) -> Vec<ExportShape> {
        let mut out = Vec::new();
        for statement in &program.body {
            match statement {
                Statement::ExportNamedDeclaration(export) => out.push(ExportShape {
                    form: ExportForm::Named,
                    request: export
                        .source
                        .as_ref()
                        .map(|source| source.value.to_string()),
                    star: false,
                    type_only: export.export_kind.is_type(),
                    named: export
                        .specifiers
                        .iter()
                        .map(|specifier| {
                            (
                                specifier.local.name().to_string(),
                                specifier.exported.name().to_string(),
                            )
                        })
                        .collect(),
                    namespace: None,
                    has_declaration: export.declaration.is_some(),
                }),
                Statement::ExportAllDeclaration(export) => out.push(ExportShape {
                    form: ExportForm::All,
                    request: Some(export.source.value.to_string()),
                    star: true,
                    type_only: export.export_kind.is_type(),
                    named: Vec::new(),
                    namespace: export.exported.as_ref().map(|name| name.name().to_string()),
                    has_declaration: false,
                }),
                Statement::ExportDefaultDeclaration(_) => out.push(ExportShape {
                    form: ExportForm::Default,
                    request: None,
                    star: false,
                    type_only: false,
                    named: Vec::new(),
                    namespace: None,
                    has_declaration: false,
                }),
                Statement::TSNamespaceExportDeclaration(_) => out.push(ExportShape {
                    form: ExportForm::Namespace,
                    request: None,
                    star: false,
                    type_only: false,
                    named: Vec::new(),
                    namespace: None,
                    has_declaration: false,
                }),
                Statement::TSExportAssignment(_) => out.push(ExportShape {
                    form: ExportForm::Assignment,
                    request: None,
                    star: false,
                    type_only: false,
                    named: Vec::new(),
                    namespace: None,
                    has_declaration: false,
                }),
                _ => {}
            }
        }
        out
    }

    /// `ets_transform.rs:1109-1176` (`early_kit_export_keys`), statement for
    /// statement.
    fn oxc_kit_keys(program: &Program<'_>) -> Vec<KitExportKey> {
        let mut keys = Vec::new();
        let mut has_class = false;
        for statement in &program.body {
            if matches!(statement, Statement::ClassDeclaration(_)) {
                has_class = true;
                break;
            }
            match statement {
                // `export class X` is a class statement with a wrapper; it ends the
                // "before the first class" range as much as a bare `class` does.
                Statement::ExportNamedDeclaration(export) if export.declaration.is_some() => {
                    has_class = true;
                    break;
                }
                Statement::ExportNamedDeclaration(export) => {
                    let Some(source) = &export.source else {
                        continue;
                    };
                    if !source.value.starts_with("@kit.") {
                        continue;
                    }
                    keys.push(KitExportKey {
                        request: source.value.to_string(),
                        star: false,
                        type_only: export.export_kind.is_type(),
                        bindings: export
                            .specifiers
                            .iter()
                            .map(|specifier| {
                                (
                                    specifier.local.name().to_string(),
                                    specifier.exported.name().to_string(),
                                )
                            })
                            .collect(),
                        namespace: None,
                    });
                }
                Statement::ExportAllDeclaration(export) => {
                    if !export.source.value.starts_with("@kit.") {
                        continue;
                    }
                    keys.push(KitExportKey {
                        request: export.source.value.to_string(),
                        star: true,
                        type_only: export.export_kind.is_type(),
                        bindings: Vec::new(),
                        namespace: export.exported.as_ref().map(|name| name.name().to_string()),
                    });
                }
                _ => {}
            }
        }
        if !has_class {
            return Vec::new();
        }
        keys
    }

    // ------------------------------------------------------------- comparison

    /// `a ∩ restriction == b ∩ restriction`.
    fn same_on(a: &HashSet<String>, b: &HashSet<String>, restriction: &HashSet<String>) -> bool {
        let left: HashSet<&String> = a
            .iter()
            .filter(|name| restriction.contains(*name))
            .collect();
        let right: HashSet<&String> = b
            .iter()
            .filter(|name| restriction.contains(*name))
            .collect();
        left == right
    }

    fn restricted_detail(
        typed: &HashSet<String>,
        oxc: &HashSet<String>,
        restriction: &HashSet<String>,
    ) -> String {
        let mut typed_only: Vec<String> = typed
            .iter()
            .filter(|name| restriction.contains(*name) && !oxc.contains(*name))
            .cloned()
            .collect();
        let mut oxc_only: Vec<String> = oxc
            .iter()
            .filter(|name| restriction.contains(*name) && !typed.contains(*name))
            .cloned()
            .collect();
        typed_only.sort();
        oxc_only.sort();
        format!("typed-only={typed_only:?} oxc-only={oxc_only:?}")
    }

    fn import_binding_names(shapes: &[ImportShape]) -> HashSet<String> {
        let mut out = HashSet::new();
        for shape in shapes {
            for (_, local) in &shape.named {
                out.insert(local.clone());
            }
            if let Some(default) = &shape.default {
                out.insert(default.clone());
            }
            if let Some(namespace) = &shape.namespace {
                out.insert(namespace.clone());
            }
        }
        out
    }

    /// The one masked text both readers of `imports.rs` see, then the two rewrites:
    /// `prepared` is `ets_transform::prepared_source` and `prepared_imports` is the
    /// `imports.rs` chain (which also folds in `ets_assemble::struct_names`).
    fn prepare(text: &str) -> (String, String) {
        let (masked, mut builders, _extends, _styles, locals) =
            crate::build::ets_compile::mask_builder_decorators_with_locals(text);
        let body = crate::build::ets_compile::preprocess(&masked);
        let prepared =
            crate::build::ets_compile::rewrite_builders_with_locals(&body, &builders, &locals);
        builders.extend(crate::build::ets_assemble::struct_names(text));
        let prepared_imports =
            crate::build::ets_compile::rewrite_builders_with_locals(&body, &builders, &locals);
        (prepared, prepared_imports)
    }

    struct Counts {
        files: usize,
        unreadable: usize,
        typed_refusals: usize,
        typed_recovered: usize,
        oxc_refusals: usize,
        imports_refusals: usize,
        compared: usize,
        diffs: usize,
        arm_diffs: [usize; 5],
    }

    const ARMS: [&str; 5] = [
        "V value-used on import bindings",
        "UB per-binding import values",
        "U used_names value",
        "U used_names all",
        "S statement structure + kit keys",
    ];

    fn run_corpus(extension: &str, report: &mut String) -> Counts {
        let only = std::env::var("NAMES_ORACLE_ONLY").ok();
        let mut counts = Counts {
            files: 0,
            unreadable: 0,
            typed_refusals: 0,
            typed_recovered: 0,
            oxc_refusals: 0,
            imports_refusals: 0,
            compared: 0,
            diffs: 0,
            arm_diffs: [0; 5],
        };
        for path in corpus(extension) {
            if let Some(only) = &only {
                if !path.to_string_lossy().contains(only.as_str()) {
                    continue;
                }
            }
            counts.files += 1;
            let Ok(text) = fs::read_to_string(&path) else {
                counts.unreadable += 1;
                continue;
            };
            let Ok(tree) = SyntaxTree::parse(&text) else {
                counts.typed_refusals += 1;
                continue;
            };
            if !tree.errors().is_empty() {
                counts.typed_recovered += 1;
                continue;
            }
            let (prepared, prepared_imports) = prepare(&text);
            let allocator = Allocator::default();
            let ret = Parser::new(&allocator, &prepared, SourceType::ts()).parse();
            if ret.panicked || !ret.errors.is_empty() {
                counts.oxc_refusals += 1;
                continue;
            }
            counts.compared += 1;
            let program = &ret.program;

            let shapes = import_shapes(&tree);
            let bindings = import_binding_names(&shapes);
            let mut pushed = Vec::new();
            let mut arm_v = false;
            let mut arm_ub = false;

            // Arm V — `process_import::value_used_names`, on import bindings.
            let typed_value = value_used_names(&tree);
            let oxc_value = crate::build::stage::process_import::value_used_names(program);
            if !same_on(&typed_value, &oxc_value, &bindings) {
                arm_v = true;
                pushed.push(format!(
                    "V value-used: {}",
                    restricted_detail(&typed_value, &oxc_value, &bindings)
                ));
            }

            // Arm U — `ets_transform::used_names`, both readings, on import
            // bindings.
            let typed_used = used_names(&tree);
            let oxc_used = crate::build::ets_transform::used_names(program);
            if !same_on(&typed_used.value, &oxc_used.value, &bindings) {
                pushed.push(format!(
                    "U value: {}",
                    restricted_detail(&typed_used.value, &oxc_used.value, &bindings)
                ));
                counts.arm_diffs[2] += 1;
            }
            if !same_on(&typed_used.all, &oxc_used.all, &bindings) {
                pushed.push(format!(
                    "U all: {}",
                    restricted_detail(&typed_used.all, &oxc_used.all, &bindings)
                ));
                counts.arm_diffs[3] += 1;
            }

            // Arm UB — `imports::value_bindings`.
            let allocator = Allocator::default();
            let imports_ret = Parser::new(&allocator, &prepared_imports, SourceType::ts()).parse();
            if imports_ret.panicked || !imports_ret.errors.is_empty() {
                counts.imports_refusals += 1;
            } else {
                let typed_bindings = import_bindings_as_values(&tree);
                let oxc_bindings = oxc_value_bindings(&imports_ret.program);
                if typed_bindings != oxc_bindings {
                    arm_ub = true;
                    let mut typed_only: Vec<String> =
                        typed_bindings.difference(&oxc_bindings).cloned().collect();
                    let mut oxc_only: Vec<String> =
                        oxc_bindings.difference(&typed_bindings).cloned().collect();
                    typed_only.sort();
                    oxc_only.sort();
                    pushed.push(format!(
                        "UB per-binding: typed-only={typed_only:?} oxc-only={oxc_only:?}"
                    ));
                }
            }

            // Arm S — the statement shapes, then the `KitExportKey` projection the
            // consumer builds.
            let typed_imports: Vec<ImportShape> = shapes
                .iter()
                .filter(|shape| shape.equals.is_none())
                .cloned()
                .collect();
            let oxc_imports = oxc_import_shapes(program);
            let typed_exports = export_shapes(&tree);
            let oxc_exports = oxc_export_shapes(program);
            let typed_keys = early_kit_export_keys(&tree);
            let oxc_keys = oxc_kit_keys(program);
            if typed_imports != oxc_imports {
                pushed.push(format!(
                    "S imports: typed={:?} oxc={:?}",
                    typed_imports, oxc_imports
                ));
            }
            if typed_exports != oxc_exports {
                pushed.push(format!(
                    "S exports: typed={:?} oxc={:?}",
                    typed_exports, oxc_exports
                ));
            }
            if typed_keys != oxc_keys {
                pushed.push(format!("S kit-keys: typed={typed_keys:?} oxc={oxc_keys:?}"));
            }
            if typed_imports != oxc_imports
                || typed_exports != oxc_exports
                || typed_keys != oxc_keys
            {
                counts.arm_diffs[4] += 1;
            }

            if arm_v {
                counts.arm_diffs[0] += 1;
            }
            if arm_ub {
                counts.arm_diffs[1] += 1;
            }
            if !pushed.is_empty() {
                counts.diffs += 1;
                report.push_str(&format!("{}: {}\n", path.display(), pushed.join(" | ")));
            }
        }
        report.push_str(&format!(
            "\n[{extension}] files={} compared={} typed-refusals={} typed-recovered={} \
             unreadable={} oxc-refusals={} imports-refusals={} differing-files={}\n",
            counts.files,
            counts.compared,
            counts.typed_refusals,
            counts.typed_recovered,
            counts.unreadable,
            counts.oxc_refusals,
            counts.imports_refusals,
            counts.diffs
        ));
        for (index, arm) in ARMS.iter().enumerate() {
            report.push_str(&format!(
                "  {arm}: differing-files={}\n",
                counts.arm_diffs[index]
            ));
        }
        counts
    }

    #[test]
    fn the_typed_readings_agree_with_the_oxc_readings() {
        let mut report = String::new();
        let ets = run_corpus("ets", &mut report);
        let ts = run_corpus("ts", &mut report);
        print!("{report}");
        if let Ok(path) = std::env::var("NAMES_ORACLE_DUMP") {
            std::fs::write(&path, &report).expect("write the report");
        }
        assert_eq!(
            ets.typed_refusals + ets.typed_recovered,
            0,
            "the typed tree stopped reading an .ets file:\n{report}"
        );
        assert_eq!(
            ets.diffs + ts.diffs,
            0,
            "the typed readings differ from the oxc readings:\n{report}"
        );
    }
}

/// The rules the corpus cannot exercise on its own: a shadow the symbol table has
/// to resolve, a `type` keyword on an import, and the statement forms the gate
/// found a difference in while it was being written.
#[cfg(test)]
mod rules {
    use super::*;

    fn parse(source: &str) -> SyntaxTree {
        let tree = SyntaxTree::parse(source).expect("parse");
        assert!(tree.errors().is_empty(), "errors: {:?}", tree.errors());
        tree
    }

    /// `GlobalContext.ets`: `initWindow(window: window.Window)` reads the
    /// parameter, not the `window` the file imports from `@kit.ArkUI`.
    #[test]
    fn a_parameter_shadows_the_import_of_the_same_spelling() {
        let tree = parse(
            "import { window } from \"@kit.ArkUI\";\n\
             function read(window: number) { return window; }\n",
        );
        assert!(!import_bindings_as_values(&tree).contains("window"));
        // The spelling is still read in a value position; only the binding differs.
        assert!(value_used_names(&tree).contains("window"));
    }

    /// `Symbols` binds destructuring targets (`symbol.rs`'s `pattern_bindings`), so
    /// `const { window } = source` answers the reference and the import is not read.
    #[test]
    fn a_destructured_binding_shadows_the_import() {
        let tree = parse(
            "import { window } from \"@kit.ArkUI\";\n\
             function read(source: any) { const { window } = source; return window; }\n",
        );
        assert!(!import_bindings_as_values(&tree).contains("window"));
    }

    /// A `type` keyword takes the value meaning out of the binding: `oxc` records no
    /// value reference for it (`refs=[]`), even where the source uses it as one.
    #[test]
    fn a_type_only_import_is_never_a_value_binding() {
        let tree = parse(
            "import type { MenuItem } from \"./settings\";\n\
             MenuItem.create({});\n",
        );
        assert!(value_used_names(&tree).contains("MenuItem"));
        assert!(!import_bindings_as_values(&tree).contains("MenuItem"));
    }

    /// `export { X }` hands `X` to the module's consumers: a value read and a
    /// mention, even though no expression in this file names it.
    #[test]
    fn a_reexport_is_read_as_a_value_and_as_a_mention() {
        let tree = parse("const holder = 1;\nexport { holder };\n");
        let names = used_names(&tree);
        assert!(names.value.contains("holder"));
        assert!(names.all.contains("holder"));
    }

    /// The all set keeps a type position, the value set erases it.
    #[test]
    fn a_type_annotation_is_mentioned_but_not_read() {
        let tree = parse("import { Shape } from \"./shape\";\nlet box: Shape;\n");
        let names = used_names(&tree);
        assert!(names.all.contains("Shape"));
        assert!(!names.value.contains("Shape"));
    }

    /// `oxc` sets `export_kind = Type` for `export interface …`
    /// (`declaration.is_type()`, `oxc_parser/src/js/module.rs:530`).
    #[test]
    fn an_exported_interface_is_type_only() {
        let tree = parse("export interface Shape { width: number }\n");
        let shapes = export_shapes(&tree);
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].form, ExportForm::Named);
        assert!(shapes[0].type_only);
        assert!(shapes[0].has_declaration);
    }

    /// `export struct` writes the keyword **inside** the component rule
    /// (`typescript.abnf:1313`), so the item is a `Component` and not an
    /// `EXPORT_STATEMENT`.
    #[test]
    fn an_exported_struct_is_a_named_export_with_a_declaration() {
        let tree = parse("@Component\nexport struct Card {\n  build() {}\n}\n");
        let shapes = export_shapes(&tree);
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].form, ExportForm::Named);
        assert!(shapes[0].has_declaration);
        assert!(!shapes[0].type_only);
    }

    /// `export as namespace X` is a declaration, not a clause: `oxc` models it as
    /// `TSNamespaceExportDeclaration`.
    #[test]
    fn export_as_namespace_is_its_own_form() {
        let tree = parse("export as namespace Legacy;\n");
        let shapes = export_shapes(&tree);
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].form, ExportForm::Namespace);
    }

    /// The consumer projection: one `@kit.*` re-export above the first class.
    #[test]
    fn a_kit_reexport_above_the_first_class_is_a_key() {
        let tree = parse("export { curves } from \"@kit.ArkUI\";\nexport class C {}\n");
        let keys = early_kit_export_keys(&tree);
        assert_eq!(
            keys,
            vec![KitExportKey {
                request: "@kit.ArkUI".to_string(),
                star: false,
                type_only: false,
                bindings: vec![("curves".to_string(), "curves".to_string())],
                namespace: None,
            }]
        );
    }
}
