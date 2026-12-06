//! S8 — the typed AST's **symbol table** (L2).
//!
//! `semantic_types` has answered "which declaration does this name bind to" with
//! `oxc_semantic::Scoping` since P1. This module is the replacement base for that
//! one question, read off the typed AST: a scope tree over the L1 facade and, for
//! every identifier token, the declaration its spelling resolves to.
//!
//! ## What it answers, and why only this much
//!
//! The old table is consumed through two queries (`semantic_types.rs`):
//!
//! * `symbol_of(identifier)` — the symbol an occurrence resolves to, used to turn
//!   a `LiteType::Named` name into "declared in this file" or "SDK name";
//! * `symbol_type(symbol)` — the declared type of that symbol, i.e. its **written
//!   annotation** first and then, for an unannotated variable, its initialiser.
//!
//! So a [`Declaration`] here carries exactly what those two need: the spelling,
//! what kind of declaration it is, its own span, the span of the written
//! annotation and the span of the initialiser. There is no flags word, no
//! `SymbolId` and no redeclaration list — nothing reads them.
//!
//! ## Why a scope tree and not a flat name map
//!
//! Shadowing is not optional: `let x = 1; { let x = "s"; }` must answer `string`
//! for the inner `x`, and a flat map would answer `number` for both. The scopes
//! opened here are the ones the language has — program, statement block, function
//! / method / arrow, class body, interface body, enum body, `for` header, `catch`
//! clause — and `var` is put in the nearest function scope, which is the one
//! hoisting rule that changes an answer.
//!
//! Declarations are registered **before** the walk finishes and resolved
//! **after**, so order inside a scope never matters: a `let` written below its use
//! still binds it, exactly as the language says.
//!
//! ## What this table deliberately does not do
//!
//! * no destructuring bindings (`let {a} = o`, `let [a] = xs`): the declarator's
//!   name is not a single token. They resolve to nothing, which every caller reads
//!   as "the source does not say" and never as a wrong declaration;
//! * no type-parameter scoping (`function f<T>()` binds `T` in the signature);
//! * no re-declaration / overload merging.

use std::collections::HashMap;

use crate::syntax::ast::SyntaxTree;
use crate::syntax::generated::{SyntaxKind, SyntaxNode, SyntaxToken};

/// A byte range, `(start, end)` — the typed AST's own span spelling.
pub(crate) type SpanKey = (usize, usize);

/// What kind of declaration a name binds to.
///
/// The distinction that matters to `LiteType` is [`Declaration::function_like`]
/// and [`Declaration::class_like`]; the rest is kept because "what is this name"
/// is the question the next batch asks (the declaration index), and it costs
/// nothing to record it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclKind {
    /// `let` / `const` / `var` and a parameter.
    Variable,
    /// `function f() {}` (a declaration, not an initialiser).
    Function,
    /// `class` / `struct` / `@Component struct`.
    Class,
    Interface,
    Enum,
    /// `type A = …`
    TypeAlias,
    /// `import { x } from "…"` — the name this file binds.
    Import,
    /// A class / interface member (`x: number`, `m()`), and an enum member.
    Member,
}

/// One name bound in one scope.
pub(crate) struct Declaration {
    pub(crate) name: String,
    pub(crate) kind: DeclKind,
    /// The declaring node's span: the `VARIABLE_DECLARATOR`, the parameter node,
    /// the `CLASS_DECLARATION`, … This is what `symbol_declaration`'s span is on
    /// the oxc side, which is what makes the two bases comparable.
    pub(crate) span: SpanKey,
    /// The `TYPE` node of the written annotation, when there is one.
    pub(crate) annotation: Option<SpanKey>,
    /// The `EXPRESSION` node of the initialiser, when there is one.
    pub(crate) initializer: Option<SpanKey>,
}

impl Declaration {
    /// `AstKind::Function(_) | AstKind::ArrowFunctionExpression(_)` on the oxc
    /// side — the declaration that makes a name `LiteType::Function`.
    pub(crate) fn function_like(&self) -> bool {
        matches!(self.kind, DeclKind::Function)
    }

    /// `is_class_or_interface(symbol) || is_enum(symbol)` on the oxc side — the
    /// declarations that make a name `LiteType::Named`.
    pub(crate) fn class_like(&self) -> bool {
        matches!(
            self.kind,
            DeclKind::Class | DeclKind::Interface | DeclKind::Enum
        )
    }
}

/// Which declarations a scope holds, for the two rules that look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    /// `PROGRAM`.
    Program,
    /// A lexical block (`STATEMENT_BLOCK`, a `for` header, a `catch` clause).
    Block,
    /// A function / method / arrow body owner: where `var` hoists to.
    Function,
    /// A class / interface / enum body: its members.
    Class,
}

/// The symbol table of one file.
pub(crate) struct Symbols {
    decls: Vec<Declaration>,
    /// Scope id → the scopes it sits in (`None` for `PROGRAM`).
    parents: Vec<Option<usize>>,
    kinds: Vec<ScopeKind>,
    /// Scope id → name → declaration.
    names: Vec<HashMap<String, usize>>,
    /// An identifier token's span → `(scope, spelling)`. Every occurrence, not
    /// only the interesting ones: the query side asks by span, and a span is all
    /// it has.
    occurrences: HashMap<SpanKey, (usize, String)>,
    /// A declaring node's span → its declaration, so `symbol_type` can be asked
    /// by declaration rather than by occurrence.
    by_declaration: HashMap<SpanKey, usize>,
}

impl Symbols {
    /// The symbol table of one parsed file.
    pub(crate) fn of(tree: &SyntaxTree) -> Symbols {
        let mut builder = Builder {
            symbols: Symbols {
                decls: Vec::new(),
                parents: Vec::new(),
                kinds: Vec::new(),
                names: Vec::new(),
                occurrences: HashMap::new(),
                by_declaration: HashMap::new(),
            },
            stack: Vec::new(),
        };
        let program = builder.open(ScopeKind::Program);
        builder.visit(tree.root_node());
        builder.close(program);
        let mut symbols = builder.symbols;
        symbols.by_declaration = symbols
            .decls
            .iter()
            .enumerate()
            .map(|(index, declaration)| (declaration.span, index))
            .collect();
        symbols
    }

    /// The declaration an identifier occurrence resolves to.
    pub(crate) fn resolve(&self, occurrence: SpanKey) -> Option<&Declaration> {
        let (start, name) = self.occurrences.get(&occurrence)?;
        let mut scope = *start;
        loop {
            if let Some(&index) = self.names[scope].get(name.as_str()) {
                return self.decls.get(index);
            }
            scope = self.parents[scope]?;
        }
    }

    /// The declaration whose own node has this span.
    pub(crate) fn declaration_at(&self, span: SpanKey) -> Option<&Declaration> {
        self.decls.get(*self.by_declaration.get(&span)?)
    }

    /// How many declarations the file has (a census number for the report).
    pub(crate) fn len(&self) -> usize {
        self.decls.len()
    }

    /// How many identifier occurrences were recorded.
    pub(crate) fn occurrences(&self) -> usize {
        self.occurrences.len()
    }

    /// Every recorded name occurrence, in source order, with the declaration it
    /// resolves to.
    ///
    /// The table has always been a *lookup* (`resolve(occurrence)`); enumeration is
    /// what a rule needs when it asks "where else is this name used" (A2 #41's
    /// "this function's body captures a file-level binding", #39's "is a
    /// `declare global` name used as a type elsewhere"). `None` is an occurrence
    /// that resolves to nothing — an SDK name, a label, a name this table
    /// deliberately does not bind (a class member used bare).
    pub(crate) fn occurrence_spans(&self) -> Vec<SpanKey> {
        let mut spans: Vec<SpanKey> = self.occurrences.keys().copied().collect();
        spans.sort();
        spans
    }

    /// Every name occurrence **inside** `range` (byte range, both ends
    /// inclusive-exclusive), in source order.
    pub(crate) fn occurrences_in(&self, range: SpanKey) -> Vec<(SpanKey, Option<&Declaration>)> {
        let mut found: Vec<(SpanKey, Option<&Declaration>)> = self
            .occurrences
            .iter()
            .filter(|(span, _)| range.0 <= span.0 && span.1 <= range.1)
            .map(|(span, _)| (*span, self.resolve(*span)))
            .collect();
        found.sort_by_key(|(span, _)| *span);
        found
    }
}

/// The walk that fills a [`Symbols`].
struct Builder {
    symbols: Symbols,
    stack: Vec<usize>,
}

impl Builder {
    fn open(&mut self, kind: ScopeKind) -> usize {
        let id = self.symbols.names.len();
        self.symbols.parents.push(self.stack.last().copied());
        self.symbols.kinds.push(kind);
        self.symbols.names.push(HashMap::new());
        self.stack.push(id);
        id
    }

    fn close(&mut self, id: usize) {
        debug_assert_eq!(self.stack.last().copied(), Some(id));
        self.stack.pop();
    }

    fn scope(&self) -> usize {
        *self.stack.last().expect("a scope is always open")
    }

    /// The scope a `var` declaration belongs to: the nearest function scope,
    /// which is the one place hoisting changes a resolution.
    fn var_scope(&self) -> usize {
        self.stack
            .iter()
            .rev()
            .copied()
            .find(|id| {
                matches!(
                    self.symbols.kinds[*id],
                    ScopeKind::Function | ScopeKind::Program
                )
            })
            .unwrap_or_else(|| self.scope())
    }

    fn bind(&mut self, scope: usize, declaration: Declaration) {
        let index = self.symbols.decls.len();
        self.symbols.names[scope].insert(declaration.name.clone(), index);
        self.symbols.decls.push(declaration);
    }

    fn visit(&mut self, node: &SyntaxNode) {
        for token in node.children_with_tokens() {
            if let rowan::NodeOrToken::Token(token) = token {
                self.occurrence(&token);
            }
        }
        self.declare(node);
        let opened = scope_of(node.kind()).map(|kind| self.open(kind));
        for child in node.children().filter(|child| !child.kind().is_trivia()) {
            self.visit(&child);
        }
        if let Some(id) = opened {
            self.close(id);
        }
    }

    fn occurrence(&mut self, token: &SyntaxToken) {
        if !is_name_token(token.kind()) {
            return;
        }
        let span = span_of_token(token);
        let scope = self.scope();
        self.symbols
            .occurrences
            .entry(span)
            .or_insert_with(|| (scope, token.text().to_owned()));
    }

    /// Register the declarations this node introduces into the *current* scope.
    ///
    /// A node that opens its own scope registers its own name here **before** the
    /// scope is pushed, which is what puts a function / class name in the
    /// enclosing scope while its parameters land inside.
    fn declare(&mut self, node: &SyntaxNode) {
        let kind = node.kind();
        match kind {
            SyntaxKind::LEXICAL_DECLARATION | SyntaxKind::VARIABLE_DECLARATION => {
                let hoisted = kind == SyntaxKind::VARIABLE_DECLARATION;
                let target = if hoisted {
                    self.var_scope()
                } else {
                    self.scope()
                };
                for child in structural_children(node) {
                    if child.kind() != SyntaxKind::VARIABLE_DECLARATOR {
                        continue;
                    }
                    self.variable(&child, target);
                }
            }
            SyntaxKind::FUNCTION_DECLARATION
            | SyntaxKind::GENERATOR_FUNCTION_DECLARATION
            | SyntaxKind::ARKTS_FUNCTION_DECLARATION => {
                if let Some(declaration) = self.declaration_of(node, DeclKind::Function, None, None)
                {
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            SyntaxKind::CLASS_DECLARATION
            | SyntaxKind::ABSTRACT_CLASS_DECLARATION
            | SyntaxKind::STRUCT_DECLARATION
            | SyntaxKind::COMPONENT_DECLARATION => {
                if let Some(declaration) = self.declaration_of(node, DeclKind::Class, None, None) {
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            SyntaxKind::INTERFACE_DECLARATION => {
                if let Some(declaration) =
                    self.declaration_of(node, DeclKind::Interface, None, None)
                {
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            SyntaxKind::ENUM_DECLARATION => {
                if let Some(declaration) = self.declaration_of(node, DeclKind::Enum, None, None) {
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            // `type A = B`: no annotation to read — a type alias' right-hand side
            // is not a `TYPE_ANNOTATION` — which is exactly the oxc reading too
            // (`TSTypeAliasDeclaration` is not one of `annotation_of`'s arms).
            SyntaxKind::TYPE_ALIAS_DECLARATION => {
                if let Some(declaration) =
                    self.declaration_of(node, DeclKind::TypeAlias, None, None)
                {
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            // Parameters: the name sits one `PATTERN` below the holder, which is
            // why `declared_name` (name holders only) cannot answer here.
            SyntaxKind::REQUIRED_PARAMETER
            | SyntaxKind::OPTIONAL_PARAMETER
            | SyntaxKind::REQUIRED_PARAMETER_ALIAS
            | SyntaxKind::OPTIONAL_PARAMETER_ALIAS
            | SyntaxKind::REST_PATTERN => {
                let annotation = annotation_of(node);
                if let Some((_, name)) = first_identifier(node) {
                    // No initialiser: `x = 1` in a parameter list is an
                    // `AssignmentPattern` on the oxc side, not a
                    // `VariableDeclarator`, so `symbol_type` reads the annotation
                    // and stops there.
                    let declaration = Declaration {
                        name,
                        kind: DeclKind::Variable,
                        span: span_of(node),
                        annotation,
                        initializer: None,
                    };
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            // A class / interface member is **not** a lexically visible name in
            // TypeScript: `class A { port: number; f() { return port; } }` does not
            // compile, and `member_lite` reads members through the class, not
            // through a scope. So nothing is bound here.
            //
            // An enum member is different: a sibling member *is* a bare name inside
            // the enum body (`enum E { A = 1, B = A }`), which is why it is bound.
            SyntaxKind::ENUM_ASSIGNMENT => {
                let annotation = annotation_of(node);
                let initializer = initializer_of(node);
                if let Some(declaration) =
                    self.member_of(node, DeclKind::Member, annotation, initializer)
                {
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            // `function f<T>()`, `class C<T>`: `T` is a bare name in the body.
            SyntaxKind::TYPE_PARAMETER => {
                if let Some((_, name)) = first_identifier(node) {
                    let declaration = Declaration {
                        name,
                        kind: DeclKind::TypeAlias,
                        span: span_of(node),
                        annotation: None,
                        initializer: None,
                    };
                    let scope = self.scope();
                    self.bind(scope, declaration);
                }
            }
            SyntaxKind::IMPORT_STATEMENT => {
                for (span, name) in import_bindings(node) {
                    let scope = self.scope();
                    self.bind(
                        scope,
                        Declaration {
                            name,
                            kind: DeclKind::Import,
                            span,
                            annotation: None,
                            initializer: None,
                        },
                    );
                }
            }
            _ => {}
        }
    }

    /// One `x = 1` (or `x: T`, or `x`) child of a variable declaration.
    ///
    /// A destructuring target (`let {a, b} = o`, `let [x] = xs`) binds **every**
    /// name the pattern introduces, and all of them carry the *declarator's* span
    /// and annotation — which is what the oxc binder records too (the
    /// `VariableDeclarator` is the declaration node, and its pattern's
    /// `type_annotation` is the declared type), so both bases read the same thing.
    fn variable(&mut self, declarator: &SyntaxNode, scope: usize) {
        let annotation = annotation_of(declarator);
        let initializer = initializer_of(declarator);
        let mut names = Vec::new();
        // A named declarator's name is a **direct** `IDENTIFIER` token of the
        // `VARIABLE_DECLARATOR`; `first_identifier` would happily descend into the
        // initialiser and bind that name instead, which for
        // `const { first } = input` bound `input`.
        let direct =
            structural_tokens(declarator).find(|token| token.kind() == SyntaxKind::IDENTIFIER);
        match direct {
            Some(token) => names.push(token.text().to_owned()),
            // A destructuring target: the names are the pattern's.
            None => {
                if let Some(pattern) = find_pattern(declarator) {
                    pattern_bindings(&pattern, &mut names);
                }
            }
        }
        for name in names {
            self.bind(
                scope,
                Declaration {
                    name,
                    kind: DeclKind::Variable,
                    span: span_of(declarator),
                    annotation,
                    initializer,
                },
            );
        }
    }

    /// A declaration whose name is the node's own name holder (`declared_name`).
    fn declaration_of(
        &self,
        node: &SyntaxNode,
        kind: DeclKind,
        annotation: Option<SpanKey>,
        initializer: Option<SpanKey>,
    ) -> Option<Declaration> {
        let name = crate::syntax::ast::declared_name(node)?;
        Some(Declaration {
            name,
            kind,
            span: span_of(node),
            annotation,
            initializer,
        })
    }

    /// A member: its name comes from `_PROPERTY_NAME`, not from the node itself.
    fn member_of(
        &self,
        node: &SyntaxNode,
        kind: DeclKind,
        annotation: Option<SpanKey>,
        initializer: Option<SpanKey>,
    ) -> Option<Declaration> {
        let name = member_name(node)?;
        Some(Declaration {
            name,
            kind,
            span: span_of(node),
            annotation,
            initializer,
        })
    }
}

/// Is this token a name a scope can bind? `undefined` is spelled as its own token
/// rule (`_identifier = undefined / identifier`) and is a name wherever an
/// identifier is wanted, which is why it is here.
fn is_name_token(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER | SyntaxKind::UNDEFINED
    )
}

/// The scope a node opens, if it opens one.
fn scope_of(kind: SyntaxKind) -> Option<ScopeKind> {
    use SyntaxKind::*;
    Some(match kind {
        STATEMENT_BLOCK | SWITCH_BODY | FOR_STATEMENT | FOR_IN_STATEMENT | CATCH_CLAUSE => {
            ScopeKind::Block
        }
        ARROW_FUNCTION
        | FUNCTION_DECLARATION
        | FUNCTION_EXPRESSION
        | GENERATOR_FUNCTION
        | GENERATOR_FUNCTION_DECLARATION
        | FUNCTION_SIGNATURE
        | METHOD_DEFINITION
        | METHOD_SIGNATURE
        | ABSTRACT_METHOD_SIGNATURE
        | ARKTS_FUNCTION_DECLARATION
        | CLASS_STATIC_BLOCK => ScopeKind::Function,
        CLASS_BODY | INTERFACE_BODY | ENUM_BODY | OBJECT_TYPE => ScopeKind::Class,
        _ => return None,
    })
}

fn structural_children(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + '_ {
    node.children().filter(|child| !child.kind().is_trivia())
}

fn structural_tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + '_ {
    node.children_with_tokens()
        .filter_map(|child| child.into_token())
        .filter(|token| !token.kind().is_trivia())
}

pub(crate) fn span_of(node: &SyntaxNode) -> SpanKey {
    let range = node.text_range();
    (
        u32::from(range.start()) as usize,
        u32::from(range.end()) as usize,
    )
}

fn span_of_token(token: &SyntaxToken) -> SpanKey {
    let range = token.text_range();
    (
        u32::from(range.start()) as usize,
        u32::from(range.end()) as usize,
    )
}

/// The first identifier token of a node, skipping the subtrees that are not the
/// name: `TYPE_ANNOTATION`, `DECORATOR`, and the `_PROPERTY_NAME` of a member.
fn first_identifier(node: &SyntaxNode) -> Option<(SpanKey, String)> {
    for child in node.children_with_tokens() {
        match child {
            rowan::NodeOrToken::Token(token) => {
                if matches!(
                    token.kind(),
                    SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER | SyntaxKind::UNDEFINED
                ) {
                    return Some((span_of_token(&token), token.text().to_owned()));
                }
            }
            rowan::NodeOrToken::Node(inner) => {
                if matches!(
                    inner.kind(),
                    SyntaxKind::TYPE_ANNOTATION
                        | SyntaxKind::TYPE
                        | SyntaxKind::DECORATOR
                        | SyntaxKind::ARRAY_PATTERN
                        | SyntaxKind::OBJECT_PATTERN
                ) {
                    continue;
                }
                if let Some(found) = first_identifier(&inner) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// The written annotation of a node: `: T` → the `TYPE` node's span.
fn annotation_of(node: &SyntaxNode) -> Option<SpanKey> {
    let annotation =
        structural_children(node).find(|child| child.kind() == SyntaxKind::TYPE_ANNOTATION)?;
    let ty = structural_children(&annotation).find(|child| child.kind() == SyntaxKind::TYPE)?;
    Some(span_of(&ty))
}

/// The initialiser of a node: `= e` → the `EXPRESSION` node's span.
fn initializer_of(node: &SyntaxNode) -> Option<SpanKey> {
    let initializer =
        structural_children(node).find(|child| child.kind() == SyntaxKind::_INITIALIZER)?;
    let expression =
        structural_children(&initializer).find(|child| child.kind() == SyntaxKind::EXPRESSION)?;
    Some(span_of(&expression))
}

/// A class / interface / enum member's name (`_PROPERTY_NAME` holds it).
fn member_name(node: &SyntaxNode) -> Option<String> {
    let property =
        structural_children(node).find(|child| child.kind() == SyntaxKind::_PROPERTY_NAME)?;
    first_identifier(&property).map(|found| found.1)
}

/// The names an `import` statement binds in this file, with the span of the
/// specifier that declares them.
///
/// One rule for all three spellings: a specifier's **local** name is the last
/// identifier it writes (`X`, `X as Y` → `Y`, `* as N` → `N`). A default import
/// is spelled as a bare `_IMPORT_IDENTIFIER` directly under `IMPORT_CLAUSE`, which
/// is what the parent test picks out — a specifier's own `_IMPORT_IDENTIFIER`
/// would otherwise be counted twice.
fn import_bindings(node: &SyntaxNode) -> Vec<(SpanKey, String)> {
    let mut out = Vec::new();
    let mut stack = vec![node.clone()];
    while let Some(current) = stack.pop() {
        match current.kind() {
            SyntaxKind::IMPORT_SPECIFIER | SyntaxKind::NAMESPACE_IMPORT => {
                if let Some(found) = last_identifier(&current) {
                    out.push((span_of(&current), found));
                }
                // A namespace import's `* as N` holds no specifier below it.
                continue;
            }
            SyntaxKind::_IMPORT_IDENTIFIER => {
                let default = current
                    .parent()
                    .is_some_and(|parent| parent.kind() == SyntaxKind::IMPORT_CLAUSE);
                if default {
                    if let Some(found) = last_identifier(&current) {
                        out.push((span_of(&current), found));
                    }
                }
                continue;
            }
            _ => {}
        }
        let children: Vec<SyntaxNode> = structural_children(&current).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    out
}

/// The `ARRAY_PATTERN` / `OBJECT_PATTERN` a declarator's target is, looking
/// through the wrapper nodes the grammar puts in front of it
/// (`_destructuring_pattern`, `PATTERN`, `_LHS_EXPRESSION`, …).
fn find_pattern(node: &SyntaxNode) -> Option<SyntaxNode> {
    for child in structural_children(node) {
        match child.kind() {
            SyntaxKind::ARRAY_PATTERN | SyntaxKind::OBJECT_PATTERN => return Some(child),
            SyntaxKind::TYPE_ANNOTATION | SyntaxKind::_INITIALIZER => continue,
            _ => {
                if let Some(found) = find_pattern(&child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// The names a destructuring pattern binds.
///
/// Three spellings, each with its own rule, because a pattern writes a name in
/// more than one place:
///
/// * `ARRAY_PATTERN` / `PATTERN` / `REST_PATTERN`: every name below is a binding,
///   except inside a default value (`= e`, an `_INITIALIZER`);
/// * `PATTERN`: the `_LHS_EXPRESSION` name;
/// * `OBJECT_PATTERN`: a `PAIR_PATTERN` binds its **right** half
///   (`{a: b}` binds `b`), a shorthand binds its own name, an
///   `OBJECT_ASSIGNMENT_PATTERN` binds its left half, a `REST_PATTERN` its name.
fn pattern_bindings(node: &SyntaxNode, out: &mut Vec<String>) {
    match node.kind() {
        SyntaxKind::OBJECT_PATTERN => {
            for child in structural_children(node) {
                match child.kind() {
                    SyntaxKind::PAIR_PATTERN => {
                        // `_property_name : pattern` — the key is not a binding.
                        let halves: Vec<SyntaxNode> = structural_children(&child).collect();
                        if let Some(binding) = halves.last() {
                            pattern_bindings(binding, out);
                        }
                    }
                    SyntaxKind::OBJECT_ASSIGNMENT_PATTERN => {
                        // `name = e` — the left half is the binding.
                        if let Some(first) = structural_children(&child).next() {
                            pattern_bindings(&first, out);
                        }
                    }
                    SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER_PATTERN
                    | SyntaxKind::REST_PATTERN => {
                        if let Some((_, name)) = first_identifier(&child) {
                            out.push(name);
                        }
                    }
                    _ => pattern_bindings(&child, out),
                }
            }
        }
        SyntaxKind::ARRAY_PATTERN => {
            // Every element binds; a default value (`[a = 1]`) belongs to the
            // element, and an empty slot (`[, a]`) writes no name at all.
            for child in structural_children(node) {
                pattern_bindings(&child, out);
            }
        }
        SyntaxKind::ASSIGNMENT_PATTERN | SyntaxKind::_INITIALIZER => {
            // `[a = 1]` / `{a} = o`: only the left side binds.
            if let Some(first) = structural_children(node).next() {
                pattern_bindings(&first, out);
            }
        }
        _ => {
            if let Some((_, name)) = first_identifier(node) {
                out.push(name);
            } else {
                for child in structural_children(node) {
                    pattern_bindings(&child, out);
                }
            }
        }
    }
}

fn last_identifier(node: &SyntaxNode) -> Option<String> {
    let mut found = None;
    for event in node.descendants_with_tokens() {
        if let rowan::NodeOrToken::Token(token) = event {
            if matches!(
                token.kind(),
                SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER | SyntaxKind::UNDEFINED
            ) {
                found = Some(token.text().to_owned());
            }
        }
    }
    found
}
