//! `semantic_types`: the symbol table, the declaration AST and the type **text** — the three
//! primitives the ArkTS rules that are not purely syntactic need, and nothing beyond them.
//!
//! Why this module exists. `work/spec/semantic_gap.md` §1 splits every `tsTypeChecker` call the
//! reference linter makes into three classes: ① 符号 (which declaration a name binds to, what its
//! flags are), ② 类型**文本** (the name and arity written in an annotation) and ③ 类型计算
//! (`isTypeAssignableTo`, `getContextualType`, `typeToTypeNode`). 20 of the 32 "needs a semantic
//! engine" rules only need ① and ②. `oxc_semantic` already answers ① — `Scoping` is a faithful
//! port of TypeScript's symbol table down to the `SymbolFlags` bits
//! (`oxc_syntax-0.75.1/src/symbol.rs:103-168`) — but it has no member index and no heritage index
//! at all: `ClassTable::parent_ids` is lexical nesting (`oxc_semantic/src/class/table.rs:44-50`),
//! **not** inheritance, and class/interface members get no symbols. Those are ②, and they are
//! read straight off the same declaration AST the rules already walk.
//!
//! What this module deliberately does not do: compute a type. [`LiteType`] is a *reading of the
//! source text* — the name in an annotation, the kind of an initializer literal — not a type
//! object. Anything that needs assignability, contextual typing, generic instantiation or
//! `typeToTypeNode` stays out of here and out of the linter (spec §1 class ③, §5 第 5 步).
//!
//! The one computation that is here is P3 of that spec (§4.2): an expression's **literal** kind
//! ([`SemanticTypes::lite_type_of`]) and the constant its initializer folds to
//! ([`SemanticTypes::const_value`]). Both stay readings of the tokens — `1` is a number, `-1` is a
//! number because `-` of a number is, `1 + 1` folds to `2` — and neither is assignability,
//! contextual typing, generic instantiation or `typeToTypeNode`.
//!
//! Positions. Every query is span-based, and the spans come from the `.ets` **view**
//! `ets_checker::parser_view` builds (same-length rewrites, so an offset means the same thing on
//! both sides). The one thing that rewrite destroys — the `struct` keyword — is recoverable from
//! the text it leaves behind; see [`SemanticTypes::struct_keyword_before`].

// A query layer, not a caller: each rule takes the subset it needs, so an unused query is the
// normal state here rather than a sign that something was left behind.
#![allow(dead_code)]

use std::collections::HashMap;

use oxc_ast::ast::{
    BinaryOperator, CallExpression, Class, ClassElement, Decorator, Expression, FormalParameters,
    Function, IdentifierReference, MethodDefinitionKind, Program, PropertyKey,
    TSInterfaceDeclaration, TSMethodSignature, TSMethodSignatureKind, TSSignature, TSType,
    TSTypeAnnotation, TSTypeName, UnaryOperator, VariableDeclarationKind, VariableDeclarator,
};
use oxc_ast::AstKind;
use oxc_semantic::{AstNodes, NodeId, Scoping, Semantic, SemanticBuilder, SymbolId};
use oxc_span::{GetSpan, Span};
use oxc_syntax::symbol::SymbolFlags;

/// One declaration of a symbol: where it is, and what kind of node declares it.
///
/// This is the local spelling of `Scoping::symbol_redeclarations`'s row — `{span, declaration,
/// flags}` — with the flags replaced by the declaration's [`AstKind`], because every rule here
/// asks "is one of the declarations a *different kind*" rather than "what bits does it carry".
#[derive(Clone, Copy)]
pub(crate) struct DeclarationRef<'a> {
    pub(crate) node: NodeId,
    pub(crate) span: Span,
    pub(crate) kind: AstKind<'a>,
}

/// What a class or interface member is, in the reference's four comparable categories
/// (`lintForInterfaceExtendsDifferentPorpertyTypes`, `typescript.js:163184`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemberKind {
    /// `m() {}` in a class (`MethodDefinition`).
    Method,
    /// `m(): void;` in an interface (`TSMethodSignature`).
    MethodSignature,
    /// A class field (`PropertyDefinition` / `AccessorProperty`).
    Field,
    /// `x: number;` in an interface (`TSPropertySignature`).
    PropertySignature,
    /// `[k: string]: T` on either side.
    Index,
    /// `new (): T` in an interface.
    Construct,
    /// `(): T` in an interface.
    Call,
    /// `constructor() {}`.
    Constructor,
}

impl MemberKind {
    /// Whether the member is callable, i.e. `a.b = …` on it is a method reassignment.
    pub(crate) fn is_method(self) -> bool {
        matches!(
            self,
            MemberKind::Method | MemberKind::MethodSignature | MemberKind::Call
        )
    }

    /// The kinds `lintForInterfaceExtendsDifferentPorpertyTypes` compares member types across
    /// (`typescript.js:163184`: MethodSignature, MethodDeclaration, PropertyDeclaration,
    /// PropertySignature).
    pub(crate) fn has_comparable_type(self) -> bool {
        matches!(
            self,
            MemberKind::Method
                | MemberKind::MethodSignature
                | MemberKind::Field
                | MemberKind::PropertySignature
        )
    }
}

/// One member of a class or interface declaration.
pub(crate) struct Member<'a> {
    pub(crate) name: &'a str,
    pub(crate) kind: MemberKind,
    /// The written type: the annotation for a field, the **return** type for a method (the
    /// reference compares `decl.type`, which for a method is its return type).
    pub(crate) type_text: Option<&'a str>,
}

/// Which clause a heritage entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeritageKind {
    Extends,
    Implements,
}

/// One `extends` / `implements` entry of a class or interface.
pub(crate) struct Heritage<'a> {
    pub(crate) kind: HeritageKind,
    pub(crate) name: &'a str,
    /// The whole `A<T>` expression — the anchor `implements` / `extends` faults report on
    /// (`typescript.js:164024`).
    pub(crate) span: Span,
}

/// What the source says about an expression's type: the name written there, and how it is spelled.
///
/// Not a type. Every variant but [`LiteType::Unknown`] is read off a token: an annotation's name,
/// a literal's kind, `new C()`. There is no assignability relation on this enum and none is meant
/// to be added — that is class ③ of the spec and out of scope.
pub(crate) enum LiteType<'a> {
    /// `number` / `string` / `boolean`, including the literal forms.
    Primitive(&'a str),
    /// `T[]`, `Array<T>`, `ReadonlyArray<T>` — the array spellings the reference whitelists by
    /// name and arity (`isGenericArrayType2`, `typescript.js:160337`).
    Array { name: &'a str },
    /// A tuple spelling (`[a: number]` / `[number, string]`) — `isTuple`.
    Tuple,
    /// Any other named type, with its type-argument count and the symbol it resolves to when the
    /// name is bound in this file (`None` for an SDK/global name).
    Named {
        name: String,
        args: usize,
        symbol: Option<SymbolId>,
    },
    /// A function type written in the annotation, or a function expression / arrow / `new C()`.
    Function,
    /// An object literal in the initializer position.
    ObjectLiteral,
    /// A union, which no single name describes.
    Union,
    /// Nothing the text says: a call result, a member access, an unannotated initializer, …
    Unknown,
}

impl<'a> LiteType<'a> {
    /// The name of a named/array/primitive type, when it has one.
    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            LiteType::Primitive(name) | LiteType::Array { name } => Some(name),
            LiteType::Named { name, .. } => Some(name),
            _ => None,
        }
    }

    /// Whether the spelling is an array or a tuple, i.e. indexed access is not a field access.
    pub(crate) fn is_array_like(&self) -> bool {
        matches!(self, LiteType::Array { .. } | LiteType::Tuple)
    }
}

/// A compile-time constant: the `number` or `string` an initializer folds to.
///
/// This is the second half of P3 (`work/spec/semantic_gap.md` §2). The reference asks for it in
/// two places — `getConstantValue` / `getEnumMemberValue` (`typescript.js:80830`) evaluate an enum
/// member, and `isIntegerConstantValue2` (`typescript.js:160546`) asks whether the value is a whole
/// number before `~` reports it. Folding here is deliberately shallow: literals, the three unary
/// operators, the arithmetic an enum initializer may use, and references to `const` locals or to a
/// sibling member. Everything else answers `None`, which every caller reads as "the source does not
/// say" and never as a value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ConstValue {
    Number(f64),
    /// A string constant: a `StringLiteral`, or a template with no substitution.
    String(String),
}

impl ConstValue {
    /// `typeof value === "number"`.
    pub(crate) fn is_number(&self) -> bool {
        matches!(self, ConstValue::Number(_))
    }
}

/// One `extends` / `implements` edge of a class or interface, with its target resolved as far as
/// this file goes.
///
/// P5 of `work/spec/semantic_gap.md` §2 is 「名字 → 声明 → `extends`/`implements` 边 → 闭包
/// (`isOrDerivedFrom`)」. `oxc` has no heritage index at all — its `ClassTable` only serves JS
/// private identifiers and static blocks, and `parent_ids` is lexical nesting
/// (`oxc_semantic/src/class/table.rs:44-50`), which is **not** inheritance — so the edge is read
/// off the same declaration AST [`SemanticTypes::heritage`] already walks.
pub(crate) struct BaseType<'a> {
    pub(crate) kind: HeritageKind,
    pub(crate) name: &'a str,
    /// The declaration the name binds to; `None` for an SDK/stdlib name. That is not a dead end:
    /// the reference compares exactly those by **text** (`isStdErrorType`,
    /// `typescript.js:161165`; `envAllowTypesAndArgs`, `validate_ui_syntax.js:8244`).
    pub(crate) symbol: Option<SymbolId>,
}

/// One node of the declaration graph: the class or interface a name resolves to, that
/// declaration's own member table, and its outgoing edges.
pub(crate) struct DeclarationGraph<'a> {
    pub(crate) symbol: SymbolId,
    pub(crate) name: String,
    pub(crate) node: NodeId,
    pub(crate) members: Vec<Member<'a>>,
    pub(crate) bases: Vec<BaseType<'a>>,
}

/// One member as the declaration-graph walk reads it: what kind it is, the decorators written on
/// it, and its declared type.
///
/// `findPropertyInDecl` (`validate_ui_syntax.js:34461`) reads exactly these three things — the
/// name, `getAllDecorators(…)` and `getTypeAtLocation(…)` — and nothing else of the member.
pub(crate) struct MemberReading<'a> {
    pub(crate) kind: MemberKind,
    pub(crate) decorators: Vec<&'a str>,
    pub(crate) lite: LiteType<'a>,
}

/// One formal parameter of a resolved signature: the type it was written with, and its shape.
pub(crate) struct SignatureParam<'a> {
    /// The declared type. `None` for an unannotated parameter: that makes the *argument* `any`,
    /// not the callee's return type, so it never decides `10605090`.
    pub(crate) annotation: Option<&'a TSType<'a>>,
    pub(crate) rest: bool,
    pub(crate) optional: bool,
}

/// The declaration a call resolves to — `getResolvedSignature(call).getDeclaration()`
/// (`typescript.js:160709`), read off the symbol table and the member table.
///
/// P4 of `work/spec/semantic_gap.md` §2 (「上下文类型 / 被调签名」) asks two things of a call, and
/// both are readings of a declaration rather than computations: **which** declaration the callee
/// names, and **what that declaration writes** (its parameter list, its return annotation). The
/// reference's own cheapest user, `isCallToFunctionWithOmittedReturnType2`, asks only the last one
/// — `!tsSignDecl.type`.
pub(crate) struct Signature<'a> {
    /// Where the callee is declared, and what kind of declaration it is.
    pub(crate) declaration: DeclarationRef<'a>,
    /// The **written** return type (`tsCallSignature.getDeclaration().type`). `None` is exactly
    /// the answer `isCallToFunctionWithOmittedReturnType2` turns into a `10605090`.
    pub(crate) return_type: Option<&'a TSType<'a>>,
    /// The written parameter list, in order ([`Signature::param_type`] reads it by argument
    /// position).
    pub(crate) params: Vec<SignatureParam<'a>>,
}

impl<'a> Signature<'a> {
    /// `!tsCallSignature.getDeclaration().type` — the whole of
    /// `isCallToFunctionWithOmittedReturnType2` (`typescript.js:160709`) once the call is resolved.
    pub(crate) fn omits_return_type(&self) -> bool {
        self.return_type.is_none()
    }

    /// The declared type at an argument's position, a rest parameter answering for the tail.
    pub(crate) fn param_type(&self, index: usize) -> Option<&'a TSType<'a>> {
        if let Some(parameter) = self.params.get(index) {
            return parameter.annotation;
        }
        match self.params.last() {
            Some(parameter) if parameter.rest => parameter.annotation,
            _ => None,
        }
    }
}

/// `SENDABLE_DECORATOR` / `SENDABLE_INTERFACE` (`typescript.js:160014-160015`): the decorator
/// `hasSendableDecorator` (`:161656`) compares by name, and the interface `isISendableInterface`
/// (`:161687`) resolves a sendable inheritance chain to.
const SENDABLE_DECORATOR_NAME: &str = "Sendable";
const SENDABLE_INTERFACE_NAME: &str = "ISendable";

/// How many `type A = B` hops [`SemanticTypes::is_sendable_type`] follows before calling the
/// chain a cycle. The reference would recurse until the stack runs out.
const SENDABLE_ALIAS_DEPTH: usize = 8;

/// The built-in symbols the runtime installs that no declaration in the file introduces.
///
/// The reference recognises one (`handleIdentifier`, `typescript.js:164189` → `:164193`): the
/// module object `globalThis`, whose symbol carries `Module|Transient` and whose text is
/// `globalThis`. `oxc`'s symbol table holds only names a declaration bound, so "the built-in" is
/// exactly *the name that resolved to nothing* — the reading
/// [`SemanticTypes::symbol_of`] already documents for SDK names, narrowed to the one spelling the
/// reference tests. The flags themselves need no approximation: the binder sets `Transient` only on
/// symbols it synthesizes, so a declared name cannot carry it, and an unbound name spelled
/// `globalThis` cannot be anything else in ArkTS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinSymbol {
    /// `flags & 1536 /* Module */ && flags & 33554432 /* Transient */ && text === "globalThis"`.
    GlobalThis,
}

impl BuiltinSymbol {
    /// The spelling the reference's third conjunct compares — the only name this reading knows.
    pub(crate) const GLOBAL_THIS: &'static str = "globalThis";
}

/// The two bits `isMethodAssignment2` reads off a **member** symbol (`typescript.js:160461`):
/// `flags & 8192 /* Method */` and `flags & 67108864 /* Assignment */`.
///
/// `oxc` gives class and interface members no symbols at all, so both bits are *reconstructed* from
/// the shape that makes the binder create one. In a `.ts`/`.ets` source the binder creates an
/// expando member for `f.x = …` **only when `f` is a function symbol**
/// (`binder.ts:bindSpecialPropertyAssignment`: `if (!isInJSFile(node) && !isFunctionSymbol(parentSymbol))
/// { return; }`), and the flags it then gives that member follow the value written
/// (`binder.ts:bindPotentiallyNewExpandoMemberToNamespace`: `includes = 8192 /* Method */` exactly
/// when `isFunctionLikeDeclaration(getAssignedExpandoInitializer(decl))`, else
/// `includes = 4 /* Property */`) — with `67108864 /* Assignment */` in both cases, because the
/// member exists only because of that assignment.
pub(crate) struct MemberFlags {
    /// `flags & Method`: the value written is function-like.
    pub(crate) method: bool,
    /// `flags & Assignment`: a symbol the assignment created.
    pub(crate) assignment: bool,
}

impl MemberFlags {
    /// `isMethodAssignment2` (`typescript.js:160461`).
    pub(crate) fn is_method_assignment(&self) -> bool {
        self.method && self.assignment
    }
}

/// The symbol table plus the declaration-AST queries the ArkTS rules need.
pub(crate) struct SemanticTypes<'a> {
    semantic: Semantic<'a>,
    /// `(start, end)` → the node that has exactly that span.
    ///
    /// The two interfaces inside `oxc_semantic` do not meet: a visitor walks `&Ast` references
    /// while the symbol table addresses nodes by [`NodeId`], and a parent chain is only reachable
    /// from the id. No two nodes of interest share a span — an `IdentifierReference` *is* the
    /// expression node, and a declaration's name ends before its body begins — so the span is a
    /// faithful key.
    by_span: HashMap<(u32, u32), NodeId>,
    /// declaration node → symbol, so a `BindingIdentifier` (which carries no reference id) can
    /// still be resolved to the symbol its declaration created.
    by_declaration: HashMap<NodeId, SymbolId>,
    /// class name → the names its `extends` clause lists, for classes this file imports.
    ///
    /// One parse knows one file: an `import { X } from "./x"` binds a symbol whose only
    /// declaration is the import specifier, so `base_types` finds no edge and the heritage walk
    /// stops at the name. The reference has the whole program and walks through it, which is why
    /// hvigor accepts `throw new CustomError(...)` across files (measured on a two-file fixture)
    /// while a name-only comparison here reports it. The caller fills this from the imported
    /// file's source; see `ets_assemble::check_types`.
    imported_bases: HashMap<String, Vec<String>>,
}

impl<'a> SemanticTypes<'a> {
    /// Build the queries for one parsed program.
    pub(crate) fn new(program: &'a Program<'a>) -> Self {
        let semantic = SemanticBuilder::new().build(program).semantic;
        let mut by_span = HashMap::with_capacity(semantic.nodes().len());
        for node in semantic.nodes().iter() {
            let span = node.kind().span();
            by_span
                .entry((span.start, span.end))
                .or_insert_with(|| node.id());
        }
        // Declaration node → symbol. The binder records the *declaration* node (the `Class`, the
        // `TSInterfaceDeclaration`, the `VariableDeclarator`, …), which is what a caller has when
        // it holds the declaration itself. Its parent is deliberately not entered: a member's
        // declaration node has the class as its parent, so mapping parents would give the class
        // node a member's symbol and turn every `class A { #x }` into a duplicate name.
        let mut by_declaration = HashMap::new();
        for symbol in semantic.scoping().symbol_ids() {
            by_declaration
                .entry(semantic.scoping().symbol_declaration(symbol))
                .or_insert(symbol);
            for redeclaration in semantic.scoping().symbol_redeclarations(symbol) {
                by_declaration
                    .entry(redeclaration.declaration)
                    .or_insert(symbol);
            }
        }
        Self {
            semantic,
            by_span,
            by_declaration,
            imported_bases: HashMap::new(),
        }
    }

    /// The text the spans index into.
    pub(crate) fn source(&self) -> &'a str {
        self.semantic.source_text()
    }

    /// The AST node table, for parent chains.
    pub(crate) fn nodes(&self) -> &AstNodes<'a> {
        self.semantic.nodes()
    }

    /// The symbol table.
    pub(crate) fn scoping(&self) -> &Scoping {
        self.semantic.scoping()
    }

    /// The node with exactly this span, when there is one.
    pub(crate) fn node_id(&self, span: Span) -> Option<NodeId> {
        self.by_span.get(&(span.start, span.end)).copied()
    }

    /// The kinds of the ancestors of the node with this span, nearest first.
    pub(crate) fn ancestor_kinds(&self, span: Span, limit: usize) -> Vec<AstKind<'a>> {
        let mut out = Vec::new();
        let Some(node) = self.node_id(span) else {
            return out;
        };
        let nodes = self.nodes();
        let mut current = nodes.parent_id(node);
        while let Some(id) = current {
            if out.len() >= limit {
                break;
            }
            out.push(nodes.kind(id));
            current = nodes.parent_id(id);
        }
        out
    }

    /// The symbol an identifier reference resolves to.
    ///
    /// `None` is the interesting answer as often as `Some`: an unresolved name is an SDK/global
    /// one, which is exactly the case the reference exempts (`isLibrarySymbol2`,
    /// `typescript.js:161198`) and the case `globalThis` is recognised by.
    pub(crate) fn symbol_of(&self, ident: &IdentifierReference<'a>) -> Option<SymbolId> {
        let reference = ident.reference_id.get()?;
        self.scoping().get_reference(reference).symbol_id()
    }

    /// The symbol a declaration node created, from the declaration's own span.
    pub(crate) fn symbol_of_declaration(&self, span: Span) -> Option<SymbolId> {
        self.node_id(span)
            .and_then(|node| self.by_declaration.get(&node).copied())
    }

    /// A symbol's name.
    pub(crate) fn symbol_name(&self, symbol: SymbolId) -> &str {
        self.scoping().symbol_name(symbol)
    }

    /// A symbol's flags (`oxc_syntax/src/symbol.rs:103-168`).
    pub(crate) fn flags(&self, symbol: SymbolId) -> SymbolFlags {
        self.scoping().symbol_flags(symbol)
    }

    /// Every declaration of a symbol, in source order.
    pub(crate) fn declarations(&self, symbol: SymbolId) -> Vec<DeclarationRef<'a>> {
        let nodes = self.nodes();
        let mut out: Vec<DeclarationRef<'a>> = self
            .scoping()
            .symbol_redeclarations(symbol)
            .iter()
            .map(|redeclaration| DeclarationRef {
                node: redeclaration.declaration,
                span: redeclaration.span,
                kind: nodes.kind(redeclaration.declaration),
            })
            .collect();
        let primary = self.scoping().symbol_declaration(symbol);
        if !out.iter().any(|entry| entry.node == primary) {
            let kind = self.nodes().kind(primary);
            out.push(DeclarationRef {
                node: primary,
                span: kind.span(),
                kind,
            });
        }
        out.sort_by_key(|entry| entry.span.start);
        out
    }

    /// The first declaration of a symbol.
    pub(crate) fn first_declaration(&self, symbol: SymbolId) -> Option<DeclarationRef<'a>> {
        self.declarations(symbol).into_iter().next()
    }

    /// How many of a symbol's declarations satisfy `wanted`.
    pub(crate) fn declaration_count(
        &self,
        symbol: SymbolId,
        wanted: fn(AstKind<'a>) -> bool,
    ) -> usize {
        self.declarations(symbol)
            .into_iter()
            .filter(|entry| wanted(entry.kind))
            .count()
    }

    /// Whether a symbol carries a flag.
    pub(crate) fn has_flag(&self, symbol: SymbolId, flag: SymbolFlags) -> bool {
        self.flags(symbol).contains(flag)
    }

    /// `flags & Class`.
    pub(crate) fn is_class(&self, symbol: SymbolId) -> bool {
        self.has_flag(symbol, SymbolFlags::Class)
    }

    /// `flags & Interface`.
    pub(crate) fn is_interface(&self, symbol: SymbolId) -> bool {
        self.has_flag(symbol, SymbolFlags::Interface)
    }

    /// `isTypeSymbol2` (`typescript.js:160363`): `Class | Interface`.
    pub(crate) fn is_class_or_interface(&self, symbol: SymbolId) -> bool {
        self.is_class(symbol) || self.is_interface(symbol)
    }

    /// `flags & Enum` — `ConstEnum | RegularEnum`.
    pub(crate) fn is_enum(&self, symbol: SymbolId) -> bool {
        self.has_flag(symbol, SymbolFlags::Enum)
    }

    /// `flags & Function`.
    pub(crate) fn is_function(&self, symbol: SymbolId) -> bool {
        self.has_flag(symbol, SymbolFlags::Function)
    }

    /// `flags & ValueModule` — an instantiated namespace.
    pub(crate) fn is_value_module(&self, symbol: SymbolId) -> bool {
        self.has_flag(symbol, SymbolFlags::ValueModule)
    }

    /// `flags & EnumMember`.
    pub(crate) fn is_enum_member(&self, symbol: SymbolId) -> bool {
        self.has_flag(symbol, SymbolFlags::EnumMember)
    }

    /// Whether one of the symbol's declarations is an `enum` (`isIdentifierHasEnumDecl`,
    /// `typescript.js:61387` — the judge `10905368` needs).
    pub(crate) fn has_enum_declaration(&self, symbol: SymbolId) -> bool {
        self.declaration_count(symbol, |kind| matches!(kind, AstKind::TSEnumDeclaration(_))) > 0
    }

    /// The members of a class or interface declaration node, in source order.
    pub(crate) fn members(&self, node: NodeId) -> Vec<Member<'a>> {
        let source = self.source();
        match self.nodes().kind(node) {
            AstKind::Class(class) => class_members(class, source),
            AstKind::TSInterfaceDeclaration(interface) => interface_members(interface, source),
            _ => Vec::new(),
        }
    }

    /// The member of a class or interface declaration that carries this name.
    pub(crate) fn member(&self, node: NodeId, name: &str) -> Option<Member<'a>> {
        self.members(node)
            .into_iter()
            .find(|member| member.name == name)
    }

    /// The `extends` / `implements` entries of a class or interface declaration.
    pub(crate) fn heritage(&self, node: NodeId) -> Vec<Heritage<'a>> {
        let mut out = Vec::new();
        match self.nodes().kind(node) {
            AstKind::Class(class) => {
                if let Some(super_class) = &class.super_class {
                    if let Some(name) = expression_name(super_class) {
                        out.push(Heritage {
                            kind: HeritageKind::Extends,
                            name,
                            span: super_class.span(),
                        });
                    }
                }
                for entry in &class.implements {
                    if let Some(name) = type_name_text(&entry.expression) {
                        out.push(Heritage {
                            kind: HeritageKind::Implements,
                            name,
                            span: entry.span,
                        });
                    }
                }
            }
            AstKind::TSInterfaceDeclaration(interface) => {
                for entry in &interface.extends {
                    if let Some(name) = expression_name(&entry.expression) {
                        out.push(Heritage {
                            kind: HeritageKind::Extends,
                            name,
                            span: entry.span,
                        });
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// The text a type node was written with — the reference's `type.getText()`
    /// (`countInterfaceExtendsDifferentPropertyTypes`, `typescript.js:163093`).
    pub(crate) fn type_text(&self, ty: &TSType<'a>) -> &'a str {
        let span = ty.span();
        self.source()
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default()
    }

    /// The name written in a type node, with its type-argument count and the symbol it binds to.
    pub(crate) fn type_name(&self, ty: &TSType<'a>) -> Option<(&'a str, usize, Option<SymbolId>)> {
        let TSType::TSTypeReference(reference) = ty else {
            return None;
        };
        let (name, symbol) = self.type_name_parts(&reference.type_name)?;
        let args = reference
            .type_arguments
            .as_ref()
            .map(|arguments| arguments.params.len())
            .unwrap_or(0);
        Some((name, args, symbol))
    }

    /// A node's kind.
    pub(crate) fn kind_of(&self, node: NodeId) -> AstKind<'a> {
        self.nodes().kind(node)
    }

    /// The type annotation a symbol was declared with, when it has one.
    ///
    /// Covers the bindings an annotation can hang off: a variable declarator, a parameter, a
    /// class field, an interface property. Anything else (a call result, a member read) has no
    /// annotation and therefore no text — which is the approximation this layer accepts.
    pub(crate) fn annotation_of(&self, symbol: SymbolId) -> Option<&'a TSType<'a>> {
        for declaration in self.declarations(symbol) {
            let annotation = match declaration.kind {
                AstKind::VariableDeclarator(declarator) => declarator
                    .id
                    .type_annotation
                    .as_ref()
                    .map(|annotation| &annotation.type_annotation),
                AstKind::FormalParameter(parameter) => parameter
                    .pattern
                    .type_annotation
                    .as_ref()
                    .map(|annotation| &annotation.type_annotation),
                AstKind::PropertyDefinition(property) => property
                    .type_annotation
                    .as_ref()
                    .map(|annotation| &annotation.type_annotation),
                AstKind::AccessorProperty(property) => property
                    .type_annotation
                    .as_ref()
                    .map(|annotation| &annotation.type_annotation),
                AstKind::TSPropertySignature(signature) => signature
                    .type_annotation
                    .as_ref()
                    .map(|annotation| &annotation.type_annotation),
                _ => None,
            };
            if annotation.is_some() {
                return annotation;
            }
        }
        None
    }

    /// A symbol's type as the source spells it: the annotation first, the initializer second.
    pub(crate) fn symbol_type(&self, symbol: SymbolId) -> LiteType<'a> {
        self.symbol_type_at(symbol, 0)
    }

    fn symbol_type_at(&self, symbol: SymbolId, depth: usize) -> LiteType<'a> {
        // Four hops covers `let a = b; const b = c; …` and bounds a self-referential chain
        // (`let a = a`).
        if depth >= 4 {
            return LiteType::Unknown;
        }
        if let Some(annotation) = self.annotation_of(symbol) {
            return self.type_lite(annotation);
        }
        for declaration in self.declarations(symbol) {
            match declaration.kind {
                AstKind::VariableDeclarator(VariableDeclarator {
                    init: Some(init), ..
                }) => {
                    return self.lite_type_at(init, depth + 1);
                }
                AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => {
                    return LiteType::Function
                }
                _ => {}
            }
        }
        if self.is_class_or_interface(symbol) || self.is_enum(symbol) {
            return LiteType::Named {
                name: self.symbol_name(symbol).to_string(),
                args: 0,
                symbol: Some(symbol),
            };
        }
        LiteType::Unknown
    }

    /// What the source says the expression's type is.
    pub(crate) fn lite_type_of(&self, expression: &Expression<'a>) -> LiteType<'a> {
        self.lite_type_at(expression, 0)
    }

    fn lite_type_at(&self, expression: &Expression<'a>, depth: usize) -> LiteType<'a> {
        match expression {
            Expression::NumericLiteral(_) => LiteType::Primitive("number"),
            Expression::BigIntLiteral(_) => LiteType::Primitive("bigint"),
            Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => {
                LiteType::Primitive("string")
            }
            Expression::BooleanLiteral(_) => LiteType::Primitive("boolean"),
            Expression::NullLiteral(_) => LiteType::Primitive("null"),
            Expression::ArrayExpression(_) => LiteType::Array { name: "Array" },
            Expression::ObjectExpression(_) => LiteType::ObjectLiteral,
            Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_) => {
                LiteType::Function
            }
            Expression::Identifier(ident) => match self.symbol_of(ident) {
                Some(symbol) => self.symbol_type_at(symbol, depth),
                None => LiteType::Unknown,
            },
            Expression::NewExpression(new) => match &new.callee {
                Expression::Identifier(ident) => LiteType::Named {
                    name: ident.name.as_str().to_string(),
                    args: new
                        .type_arguments
                        .as_ref()
                        .map(|arguments| arguments.params.len())
                        .unwrap_or(0),
                    symbol: self.symbol_of(ident),
                },
                _ => LiteType::Unknown,
            },
            // P3: a unary operator's result kind is fixed by the operator, not by its operand —
            // `-x` is a number in JavaScript whatever `x` is, `!x` a boolean, `typeof x` a string.
            // (Whether the operand was *allowed* is a different question; see `10605055`.)
            Expression::UnaryExpression(unary) => match unary.operator {
                UnaryOperator::UnaryPlus
                | UnaryOperator::UnaryNegation
                | UnaryOperator::BitwiseNot => LiteType::Primitive("number"),
                UnaryOperator::LogicalNot | UnaryOperator::Delete => LiteType::Primitive("boolean"),
                UnaryOperator::Typeof => LiteType::Primitive("string"),
                UnaryOperator::Void => LiteType::Primitive("undefined"),
            },
            // P3: a binary expression's kind follows its operator, except `+`, which concatenates
            // as soon as one side is a string.
            Expression::BinaryExpression(binary) => match binary.operator {
                BinaryOperator::Equality
                | BinaryOperator::Inequality
                | BinaryOperator::StrictEquality
                | BinaryOperator::StrictInequality
                | BinaryOperator::LessThan
                | BinaryOperator::LessEqualThan
                | BinaryOperator::GreaterThan
                | BinaryOperator::GreaterEqualThan
                | BinaryOperator::In
                | BinaryOperator::Instanceof => LiteType::Primitive("boolean"),
                BinaryOperator::Addition => {
                    let string_side = |operand: &Expression<'a>| {
                        matches!(
                            self.lite_type_at(operand, depth + 1),
                            LiteType::Primitive("string")
                        )
                    };
                    if string_side(&binary.left) || string_side(&binary.right) {
                        LiteType::Primitive("string")
                    } else {
                        LiteType::Primitive("number")
                    }
                }
                _ => LiteType::Primitive("number"),
            },
            Expression::ParenthesizedExpression(parenthesized) => {
                self.lite_type_at(&parenthesized.expression, depth)
            }
            Expression::TSAsExpression(assertion) => self.type_lite(&assertion.type_annotation),
            Expression::TSSatisfiesExpression(satisfies) => {
                self.type_lite(&satisfies.type_annotation)
            }
            Expression::TSTypeAssertion(assertion) => self.type_lite(&assertion.type_annotation),
            _ => LiteType::Unknown,
        }
    }

    /// What the source says a type node is.
    pub(crate) fn type_lite(&self, ty: &TSType<'a>) -> LiteType<'a> {
        match ty {
            TSType::TSTypeReference(reference) => {
                let Some((name, symbol)) = self.type_name_parts(&reference.type_name) else {
                    return LiteType::Unknown;
                };
                let args = reference
                    .type_arguments
                    .as_ref()
                    .map(|arguments| arguments.params.len())
                    .unwrap_or(0);
                if name == "Array" || name == "ReadonlyArray" {
                    return LiteType::Array { name };
                }
                LiteType::Named {
                    name: name.to_string(),
                    args,
                    symbol,
                }
            }
            TSType::TSArrayType(_) => LiteType::Array { name: "Array" },
            TSType::TSTupleType(_) => LiteType::Tuple,
            TSType::TSStringKeyword(_) => LiteType::Primitive("string"),
            TSType::TSNumberKeyword(_) => LiteType::Primitive("number"),
            TSType::TSBooleanKeyword(_) => LiteType::Primitive("boolean"),
            TSType::TSFunctionType(_) | TSType::TSConstructorType(_) => LiteType::Function,
            TSType::TSParenthesizedType(parenthesized) => {
                self.type_lite(&parenthesized.type_annotation)
            }
            TSType::TSUnionType(_) => LiteType::Union,
            _ => LiteType::Unknown,
        }
    }

    /// The last segment of a type name and the symbol it binds to.
    fn type_name_parts(&self, name: &TSTypeName<'a>) -> Option<(&'a str, Option<SymbolId>)> {
        match name {
            TSTypeName::IdentifierReference(ident) => {
                Some((ident.name.as_str(), self.symbol_of(ident)))
            }
            TSTypeName::QualifiedName(qualified) => {
                // `Ns.Type` — `entityNameToString3` (`typescript.js:160503`) concatenates without
                // the dot, so a whitelisted name never arrives qualified; the right-hand segment
                // is what those comparisons see. Its symbol is a member of `Ns` and has none of
                // its own here, which is the "SDK name" answer.
                Some((qualified.right.name.as_str(), None))
            }
        }
    }

    /// The constant an expression folds to, or `None` when the source does not say
    /// (`getConstantValue`, `typescript.js:80830`).
    pub(crate) fn const_value(&self, expression: &Expression<'a>) -> Option<ConstValue> {
        self.const_value_at(expression, 0)
    }

    fn const_value_at(&self, expression: &Expression<'a>, depth: usize) -> Option<ConstValue> {
        // An enum may name its own members and a `const` may name another one, so the recursion
        // needs a bound: `enum E { A = B, B = A }` has to answer `None`, not loop.
        if depth >= 8 {
            return None;
        }
        match expression {
            Expression::NumericLiteral(literal) => Some(ConstValue::Number(literal.value)),
            Expression::StringLiteral(literal) => {
                Some(ConstValue::String(literal.value.as_str().to_string()))
            }
            Expression::TemplateLiteral(template) if template.expressions.is_empty() => {
                let quasi = template.quasis.first()?;
                Some(ConstValue::String(quasi.value.cooked.as_ref()?.to_string()))
            }
            Expression::ParenthesizedExpression(parenthesized) => {
                self.const_value_at(&parenthesized.expression, depth + 1)
            }
            Expression::TSAsExpression(assertion) => {
                self.const_value_at(&assertion.expression, depth + 1)
            }
            Expression::UnaryExpression(unary) => {
                let number = match self.const_value_at(&unary.argument, depth + 1)? {
                    ConstValue::Number(number) => number,
                    ConstValue::String(_) => return None,
                };
                match unary.operator {
                    UnaryOperator::UnaryPlus => Some(ConstValue::Number(number)),
                    UnaryOperator::UnaryNegation => Some(ConstValue::Number(-number)),
                    // `~x` is `!(x | 0)`; the evaluator folds it to the int32 complement too.
                    UnaryOperator::BitwiseNot => {
                        Some(ConstValue::Number(f64::from(!(to_int32(number)))))
                    }
                    _ => None,
                }
            }
            Expression::BinaryExpression(binary) => {
                let left = self.const_value_at(&binary.left, depth + 1)?;
                let right = self.const_value_at(&binary.right, depth + 1)?;
                fold_binary(binary.operator, &left, &right)
            }
            Expression::Identifier(ident) => {
                let symbol = self.symbol_of(ident)?;
                self.const_value_of_symbol(symbol, depth + 1)
            }
            _ => None,
        }
    }

    /// The constant a symbol's own declaration gives it: an enum member's initializer, or a
    /// `const` local's — the two things the reference's evaluator resolves a name to.
    fn const_value_of_symbol(&self, symbol: SymbolId, depth: usize) -> Option<ConstValue> {
        for declaration in self.declarations(symbol) {
            match declaration.kind {
                AstKind::TSEnumMember(member) => {
                    return self.const_value_at(member.initializer.as_ref()?, depth);
                }
                AstKind::VariableDeclarator(declarator) => {
                    if !self.is_const_declarator(declaration.node) {
                        continue;
                    }
                    return self.const_value_at(declarator.init.as_ref()?, depth);
                }
                _ => {}
            }
        }
        None
    }

    /// Whether a variable declarator sits in a `const` declaration.
    fn is_const_declarator(&self, node: NodeId) -> bool {
        let Some(parent) = self.nodes().parent_id(node) else {
            return false;
        };
        matches!(
            self.kind_of(parent),
            AstKind::VariableDeclaration(declaration)
                if declaration.kind == VariableDeclarationKind::Const
        )
    }

    /// `isIntegerConstantValue2` (`typescript.js:160546`): a numeric constant with no fractional
    /// part — the extra question `~` asks before it reports (`~1.5` is a number and still
    /// refused).
    pub(crate) fn is_integer_constant(&self, expression: &Expression<'a>) -> bool {
        matches!(
            self.const_value(expression),
            Some(ConstValue::Number(number)) if number.is_finite() && number.fract() == 0.0
        )
    }

    /// `isCompileTimeExpression2` (`typescript.js:160488`): the **shapes** an enum initializer may
    /// be written with. Structural, not evaluated — the reference does not require the value to
    /// fold either (`A * B` over two constant members is a legal initializer).
    pub(crate) fn constant_expression(&self, expression: &Expression<'a>) -> bool {
        self.constant_expression_at(expression, 0)
    }

    fn constant_expression_at(&self, expression: &Expression<'a>, depth: usize) -> bool {
        if depth >= 8 {
            return false;
        }
        match expression {
            Expression::NumericLiteral(_) | Expression::StringLiteral(_) => true,
            Expression::ParenthesizedExpression(parenthesized) => {
                self.constant_expression_at(&parenthesized.expression, depth + 1)
            }
            // `x as number` — `isAsExpression(tsExpr) && type.kind === NumberKeyword`.
            Expression::TSAsExpression(assertion) => {
                matches!(&assertion.type_annotation, TSType::TSNumberKeyword(_))
                    && self.constant_expression_at(&assertion.expression, depth + 1)
            }
            Expression::UnaryExpression(unary) => {
                matches!(
                    unary.operator,
                    UnaryOperator::UnaryPlus
                        | UnaryOperator::UnaryNegation
                        | UnaryOperator::BitwiseNot
                ) && self.constant_expression_at(&unary.argument, depth + 1)
            }
            Expression::BinaryExpression(binary) => {
                foldable_operator(binary.operator)
                    && self.constant_expression_at(&binary.left, depth + 1)
                    && self.constant_expression_at(&binary.right, depth + 1)
            }
            Expression::ConditionalExpression(conditional) => {
                self.constant_expression_at(&conditional.consequent, depth + 1)
                    && self.constant_expression_at(&conditional.alternate, depth + 1)
            }
            Expression::Identifier(ident) => self.identifier_is_constant(ident),
            // `E.A`: a numeric constant, or a name whose one declaration is an `enum`.
            Expression::StaticMemberExpression(member) => {
                if self
                    .const_value(expression)
                    .is_some_and(|value| value.is_number())
                {
                    return true;
                }
                let Expression::Identifier(base) = &member.object else {
                    return false;
                };
                let Some(symbol) = self.symbol_of(base) else {
                    return false;
                };
                let declarations = self.declarations(symbol);
                declarations.len() == 1
                    && matches!(declarations[0].kind, AstKind::TSEnumDeclaration(_))
            }
            _ => false,
        }
    }

    /// `isIdentifierValidEnumMemberInit2` (`typescript.js:160528`): the name is a `const` local's
    /// or an enum member's.
    fn identifier_is_constant(&self, ident: &IdentifierReference<'a>) -> bool {
        let Some(symbol) = self.symbol_of(ident) else {
            return false;
        };
        self.declarations(symbol)
            .iter()
            .any(|declaration| match declaration.kind {
                AstKind::TSEnumMember(_) => true,
                AstKind::VariableDeclarator(_) => self.is_const_declarator(declaration.node),
                _ => false,
            })
    }

    /// The name a property key spells, for a static key only.
    pub(crate) fn property_key_name(&self, key: &PropertyKey<'a>) -> Option<&'a str> {
        static_key_name(key)
    }

    /// Whether the declaration whose name starts at `name_span` was spelled `struct` in the file
    /// the linter was handed.
    ///
    /// `ets_checker::parser_view` rewrites `struct` to `class ` six bytes for six
    /// (`ets_checker.rs:7225`), so by the time a rule sees the AST the keyword is gone — but the
    /// rewrite keeps the space the source had after `struct`, so a struct reads `class  Name` with
    /// two spaces where a class reads `class Name` with one. That is the only trace the
    /// offset-preserving view leaves, and it is what `isStruct3` (`typescript.js:160942`) needs.
    pub(crate) fn struct_keyword_before(&self, name_span: Span) -> bool {
        let end = name_span.start as usize;
        let Some(start) = end.checked_sub(7) else {
            return false;
        };
        self.source().get(start..end) == Some("class  ")
    }

    /// Whether a class declaration carries a decorator with this name — how an ArkUI `struct`
    /// reaches this layer as a class when the view's two-space trace is not available.
    pub(crate) fn has_decorator(&self, node: NodeId, name: &str) -> bool {
        let AstKind::Class(class) = self.nodes().kind(node) else {
            return false;
        };
        class.decorators.iter().any(|decorator| {
            matches!(
                &decorator.expression,
                Expression::Identifier(ident) if ident.name.as_str() == name
            )
        })
    }

    /// Whether the declaration at `span` is preceded by a decorator of this name.
    ///
    /// [`SemanticTypes::has_decorator`] can read `class.decorators` because class decorators are
    /// ordinary TypeScript. A **function** declaration cannot carry one here: the ArkTS-patched
    /// TypeScript allows `@Sendable function f(): number` and hangs the decorator on the
    /// `FunctionDeclaration`, but oxc has no field for it (`oxc_ast::ast::Function` carries no
    /// `decorators`, while `Class` does), and the shape is not even parsed — a decorator at the
    /// head of a *statement* is accepted only in front of `export` / `class`
    /// (`oxc_parser-0.75.1/src/js/statement.rs:734-748`); anything else answers
    /// `self.unexpected()`, which calls `set_fatal_error` and advances the lexer to the end of the
    /// file (`src/error_handler.rs:18-40`). The decorators are still *in the source*, so they are
    /// read back from the bytes in front of the declaration — the same trade
    /// `ets_checker::early_text_diagnostics` makes for `10605173` / `10605174`.
    ///
    /// The scan is line-granular: it walks up from `start` while each line is blank or a
    /// `@name…` line, and stops at the first line that is neither. That covers the block the
    /// reference reports (one decorator per line) and the single-line `@Sendable function f()`
    /// spelling. Two shapes it does *not* read, both of them answering `false` — a decorator
    /// written *after* a modifier (`export @Sendable function f()`) and a decorator whose argument
    /// spans lines — so a miss stays a miss and never becomes an invented report.
    pub(crate) fn has_decorator_before(&self, span: Span, name: &str) -> bool {
        let source = self.source();
        let end = (span.start as usize).min(source.len());
        // `span` starts at a token, so `source[..end]` is a char boundary. The last entry
        // `lines()` yields is the *partial* line the declaration begins on, which is where a
        // decorator written on the same line as the keyword lives.
        for line in source[..end].lines().rev() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                // A blank line between the decorators and the declaration is legal.
                continue;
            }
            let Some(rest) = trimmed.strip_prefix('@') else {
                break;
            };
            let decorator: &str = rest
                .split(|character: char| !(character.is_alphanumeric() || character == '_'))
                .next()
                .unwrap_or("");
            if decorator.is_empty() {
                break;
            }
            if decorator == name {
                return true;
            }
        }
        false
    }

    // ── P5: the inheritance chain and the declaration graph ─────────────────────────────────
    //
    // `work/spec/semantic_gap.md` §2's P5 is 「名字 → 声明 → `extends`/`implements` 边 → 闭包
    // (`isOrDerivedFrom`)」, and §4.2 puts it before P4 because it is the one primitive that
    // removes **false reports** rather than adding missed ones: `throw new MyError()`,
    // `@Env x: MySize` and `@SyncMonitor('a.b.c')` are three common legal spellings that need an
    // inheritance edge and nothing else.
    //
    // An edge whose name does not bind inside this file is an SDK/stdlib name, and the reference
    // treats it the same way: `isStdErrorType` compares the symbol's name to `"Error"` and
    // `envAllowTypesAndArgs` is a name → arguments map, so an unresolved edge is still compared,
    // by text, and never dropped.

    /// The `extends` / `implements` edges of every class/interface declaration of `symbol`.
    ///
    /// One symbol can carry several declarations — interface merging is exactly that
    /// (`10605103`) — so the edges are collected across all of them, in source order.
    pub(crate) fn base_types(&self, symbol: SymbolId) -> Vec<BaseType<'a>> {
        let mut out = Vec::new();
        for declaration in self.declarations(symbol) {
            if matches!(
                declaration.kind,
                AstKind::Class(_) | AstKind::TSInterfaceDeclaration(_)
            ) {
                out.extend(self.heritage_edges(declaration.node));
            }
        }
        out
    }

    /// [`SemanticTypes::heritage`] again, keeping the target's symbol when the name binds here.
    fn heritage_edges(&self, node: NodeId) -> Vec<BaseType<'a>> {
        let mut out = Vec::new();
        match self.nodes().kind(node) {
            AstKind::Class(class) => {
                if let Some(Expression::Identifier(ident)) = &class.super_class {
                    out.push(BaseType {
                        kind: HeritageKind::Extends,
                        name: ident.name.as_str(),
                        symbol: self.symbol_of(ident),
                    });
                }
                for entry in &class.implements {
                    if let TSTypeName::IdentifierReference(ident) = &entry.expression {
                        out.push(BaseType {
                            kind: HeritageKind::Implements,
                            name: ident.name.as_str(),
                            symbol: self.symbol_of(ident),
                        });
                    }
                }
            }
            AstKind::TSInterfaceDeclaration(interface) => {
                for entry in &interface.extends {
                    if let Expression::Identifier(ident) = &entry.expression {
                        out.push(BaseType {
                            kind: HeritageKind::Extends,
                            name: ident.name.as_str(),
                            symbol: self.symbol_of(ident),
                        });
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// The inheritance closure as names, `symbol`'s own name first.
    ///
    /// This is `isOrDerivedFrom` (`typescript.js:160388`) read as a list: the reference checks
    /// the type itself and then every `heritageClause` entry of every declaration of its symbol,
    /// recursively. Names rather than symbols because an unresolved edge has no symbol and
    /// because every whitelist in the reference is written in names.
    pub(crate) fn ancestor_names(&self, symbol: SymbolId) -> Vec<String> {
        let mut out = vec![self.symbol_name(symbol).to_string()];
        let mut visited: Vec<SymbolId> = vec![symbol];
        let mut queue: Vec<SymbolId> = vec![symbol];
        while let Some(current) = queue.pop() {
            for base in self.base_types(current) {
                out.push(base.name.to_string());
                if let Some(next) = base.symbol {
                    if !visited.contains(&next) {
                        visited.push(next);
                        queue.push(next);
                    }
                }
            }
        }
        out
    }

    /// `isOrDerivedFrom(type, checkType)` (`typescript.js:160388`) with the check spelled as a
    /// whitelist of type **names**.
    ///
    /// Every whitelist in the reference is a name test — `isStdErrorType` is
    /// `getFullyQualifiedName(symbol) === "Error"`, `isGenericArrayType2` is
    /// `getSymbol()?.getName() === "Array"`, `envAllowTypesAndArgs` is keyed by `typeToString` —
    /// so a name is the right shape for the check half. The walk half is the reference's: the
    /// type itself first, then the whole heritage closure, transitively.
    pub(crate) fn derives_from_any(&self, symbol: SymbolId, targets: &[&str]) -> bool {
        let mut visited: Vec<SymbolId> = Vec::new();
        let mut queue: Vec<SymbolId> = vec![symbol];
        // A class declared in an imported file has no declaration edge in this parse; only the
        // text of its `extends` clause crosses the boundary, carried in `imported_bases`.
        let mut names: Vec<String> = Vec::new();
        let mut walked_names: Vec<String> = Vec::new();
        loop {
            while let Some(current) = queue.pop() {
                if visited.contains(&current) {
                    continue;
                }
                visited.push(current);
                if targets.contains(&self.symbol_name(current)) {
                    return true;
                }
                let bases = self.base_types(current);
                if bases.is_empty() {
                    let name = self.symbol_name(current).to_string();
                    if !walked_names.contains(&name) {
                        names.extend(self.imported_bases_of(&name));
                    }
                }
                for base in bases {
                    if targets.contains(&base.name) {
                        return true;
                    }
                    if let Some(next) = base.symbol {
                        queue.push(next);
                    }
                }
            }
            let Some(name) = names.pop() else {
                break;
            };
            if walked_names.contains(&name) {
                continue;
            }
            if targets.contains(&name.as_str()) {
                return true;
            }
            walked_names.push(name.clone());
            names.extend(self.imported_bases_of(&name));
        }
        false
    }

    /// Records the `extends` clauses of classes declared in files this one imports, keyed by the
    /// class name the import binds. Only names are kept: the declaring file's own parse owns the
    /// symbols, and a name is what `derives_from_any` compares against anyway.
    pub(crate) fn set_imported_bases(&mut self, bases: HashMap<String, Vec<String>>) {
        self.imported_bases = bases;
    }

    /// The parents recorded for a name, empty when the name was not imported.
    fn imported_bases_of(&self, name: &str) -> Vec<String> {
        self.imported_bases.get(name).cloned().unwrap_or_default()
    }

    /// [`SemanticTypes::derives_from_any`] against one name.
    pub(crate) fn is_subtype(&self, symbol: SymbolId, target: &str) -> bool {
        self.derives_from_any(symbol, &[target])
    }

    /// The declaration-graph node of `symbol`: the class or interface declaration it resolves to,
    /// that declaration's member table, and its outgoing edges.
    pub(crate) fn declaration_graph(&self, symbol: SymbolId) -> Option<DeclarationGraph<'a>> {
        let node = self.class_or_interface_node(symbol)?;
        Some(DeclarationGraph {
            symbol,
            name: self.symbol_name(symbol).to_string(),
            node,
            members: self.members(node),
            bases: self.base_types(symbol),
        })
    }

    /// The class or interface declaration node a symbol names, its first one.
    pub(crate) fn class_or_interface_node(&self, symbol: SymbolId) -> Option<NodeId> {
        self.declarations(symbol)
            .into_iter()
            .find(|declaration| {
                matches!(
                    declaration.kind,
                    AstKind::Class(_) | AstKind::TSInterfaceDeclaration(_)
                )
            })
            .map(|declaration| declaration.node)
    }

    /// The type a `type Alias = …` declaration stands for — `checkEnvType`'s
    /// `isTypeAliasDeclaration` branch (`validate_ui_syntax.js:61601`) follows exactly one hop.
    pub(crate) fn alias_type(&self, symbol: SymbolId) -> Option<&'a TSType<'a>> {
        self.declarations(symbol)
            .into_iter()
            .find_map(|declaration| match declaration.kind {
                AstKind::TSTypeAliasDeclaration(alias) => Some(&alias.type_annotation),
                _ => None,
            })
    }

    // ── B2: `isSendableType` / `isSendableTypeNode` ──────────────────────────────────────────
    //
    // `work/spec/rescan_semantic.md` §4.3's B2 primitive. Three rows (`10605156`, `10605161`,
    // `10605179`) turn on one question the reference asks in one place, so it is asked in one
    // place here too: `isSendableTypeNode` (`typescript.js:161554`) and its value-level twin
    // `isSendableType` (`:161578`) / `isSendableClassOrInterface` (`:161609`).
    //
    // Nothing new is computed. Every half is a reading this module already had — [`alias_type`]
    // (the alias recursion), the heritage walk behind `derives_from_any` (`isOrDerivedFrom`,
    // `:160388`), [`has_decorator`] (`@Sendable` on a class) and `type_lite` (the primitive half).
    // B2 adds the composition, because three rows have to agree on it.
    //
    // Two branches of the reference are **not reachable** from a type node here, and they are not
    // approximated either: `isSendableTypeAlias` (`:161782`) and `isSendableFunction` (`:161771`)
    // both read a decorator off a **type alias** or a **function declaration**, and oxc accepts a
    // decorator at the head of a statement only in front of `export` / `class`
    // (`oxc_parser-0.75.1/src/js/statement.rs:734-748`); anything else answers
    // `set_fatal_error`, which advances the lexer to the end of the file
    // (`src/error_handler.rs:18-40`). A source that spells `@Sendable type F = …` therefore has no
    // AST past that point at all, so its alias is never a node to read here — `10605179` reads
    // both facts off the source **text** instead
    // (`arkts_linter::SemanticLite::sendable_function_as_expr`).
    //
    // `isShared` is not reproduced: both call sites in the reference
    // (`checkSendableTypeParameter`, `:164066`; `handleSendableGenericTypes`, `:164494`) pass
    // `false`, so the `isPurePrimitiveLiteralType` branch it turns on never decides anything.

    /// `isSendableTypeNode(typeNode, isShared = false)` (`typescript.js:161554`): is the type a
    /// type node writes a `Sendable` data type?
    ///
    /// One direction is deliberately loose. A type **reference** to a name this file does not
    /// declare is an SDK or global type, and whether *that* one is `@Sendable` or derives from
    /// `ISendable` is not in a single-file symbol table; that case answers `true`, i.e. "Sendable".
    /// Both judges consume `!is_sendable_type(…)`, so the loose direction turns a possible report
    /// into silence and never invents one.
    pub(crate) fn is_sendable_type(&self, ty: &TSType<'a>) -> bool {
        self.is_sendable_type_at(ty, 0)
    }

    fn is_sendable_type_at(&self, ty: &TSType<'a>, depth: usize) -> bool {
        match ty {
            // `unwrapParenthesizedTypeNode`.
            TSType::TSParenthesizedType(parenthesized) => {
                self.is_sendable_type_at(&parenthesized.type_annotation, depth)
            }
            // A union is sendable only when every member is (`typeNode.types.every(…)`).
            TSType::TSUnionType(union) => union
                .types
                .iter()
                .all(|member| self.is_sendable_type_at(member, depth)),
            // The six keywords `isSendableType` accepts by flag (`:161578`).
            TSType::TSNumberKeyword(_)
            | TSType::TSStringKeyword(_)
            | TSType::TSBooleanKeyword(_)
            | TSType::TSBigIntKeyword(_)
            | TSType::TSNullKeyword(_)
            | TSType::TSUndefinedKeyword(_) => true,
            // `isTypeReferenceNode(typeNode) ? trueSymbolAtLocation2(typeNode.typeName) : undefined`.
            TSType::TSTypeReference(reference) => {
                match self
                    .type_name_parts(&reference.type_name)
                    .and_then(|(_, symbol)| symbol)
                {
                    Some(symbol) => self.is_sendable_named(symbol, depth),
                    // An SDK/global name: undecidable here, and "Sendable" is the quiet answer.
                    None => true,
                }
            }
            // Every other shape resolves to a type that is neither a primitive nor a
            // `@Sendable` class/interface nor `ISendable`-derived, which is the answer
            // `isSendableType` gives it: `1` carries the *literal* number flag, not `Number`
            // (that is what `isSendableTypeNode`'s `isShared` branch exists for), and an array, a
            // tuple, an object literal, a function type, `any`, `unknown`, `void` and `never` all
            // fall through its three checks.
            _ => self.type_node_is_sendable_class_or_interface(ty),
        }
    }

    /// The `TSTypeReference` half of `isSendableTypeNode`: alias recursion, then `isConstEnum`,
    /// then `isSendableType`'s remaining flags.
    fn is_sendable_named(&self, symbol: SymbolId, depth: usize) -> bool {
        // `sym.getFlags() & TypeAlias` → judge what the alias stands for, one hop per recursion.
        if depth < SENDABLE_ALIAS_DEPTH && self.has_flag(symbol, SymbolFlags::TypeAlias) {
            if let Some(inner) = self.alias_type(symbol) {
                return self.is_sendable_type_at(inner, depth + 1);
            }
        }
        // `isConstEnum(sym)` is `sym.flags === 128`: the const-enum bit and nothing else.
        if self.flags(symbol) == SymbolFlags::ConstEnum {
            return true;
        }
        // `flags & TypeParameter` is one of the accepted bits in `isSendableType` (`:161578`).
        if self.has_flag(symbol, SymbolFlags::TypeParameter) {
            return true;
        }
        self.is_sendable_class_or_interface_at(symbol, depth)
    }

    /// `isSendableClassOrInterface(type)` (`typescript.js:161609`) for the type a symbol names.
    pub(crate) fn is_sendable_class_or_interface(&self, symbol: SymbolId) -> bool {
        self.is_sendable_class_or_interface_at(symbol, 0)
    }

    fn is_sendable_class_or_interface_at(&self, symbol: SymbolId, depth: usize) -> bool {
        // `reduceReference` (`:160583`): a `type A = B` alias is the reference to `B`.
        if depth < SENDABLE_ALIAS_DEPTH && self.has_flag(symbol, SymbolFlags::TypeAlias) {
            if let Some(inner) = self.alias_type(symbol) {
                if let Some((_, _, Some(next))) = self.type_name(inner) {
                    if next != symbol {
                        return self.is_sendable_class_or_interface_at(next, depth + 1);
                    }
                }
            }
        }
        // `if (targetType.isClass()) { … return hasSendableDecorator(decl); }` — a plain class
        // answers `false` right there and the `ISendable` walk below is **not** reached. That is
        // the half the reference keeps for `10605153` (a `@Sendable` class may not extend a plain
        // one), so a non-`@Sendable` class that implements `ISendable` is not sendable here either.
        if self.is_class(symbol) {
            if let Some(node) = self.class_or_interface_node(symbol) {
                if matches!(self.kind_of(node), AstKind::Class(_)) {
                    return self.has_decorator(node, SENDABLE_DECORATOR_NAME);
                }
            }
        }
        self.derives_from_isendable(symbol)
    }

    /// `isOrDerivedFrom(type, isISendableInterface)` (`:160388` + `:161687`): does the heritage
    /// closure of `symbol` reach the SDK's `ISendable`?
    ///
    /// `isArkTSISendableDeclaration` (`:161694`) is three conditions — the interface is named
    /// `ISendable`, it sits in `namespace lang`, and its file is `@arkts.lang.d.ets`. A name this
    /// file does **not** declare satisfies all three as far as a single-file parse can tell (no
    /// namespace, no file name, no second declaration to compare), so an unresolved `ISendable`
    /// edge is the SDK's. A name the file *does* declare is somebody's own interface of that
    /// spelling, which the reference would reject by namespace and file name, so it is not taken.
    fn derives_from_isendable(&self, symbol: SymbolId) -> bool {
        let mut visited: Vec<SymbolId> = Vec::new();
        let mut queue: Vec<SymbolId> = vec![symbol];
        while let Some(current) = queue.pop() {
            if visited.contains(&current) {
                continue;
            }
            visited.push(current);
            for base in self.base_types(current) {
                if base.name == SENDABLE_INTERFACE_NAME && base.symbol.is_none() {
                    return true;
                }
                if let Some(next) = base.symbol {
                    queue.push(next);
                }
            }
        }
        false
    }

    /// `isSendableClassOrInterface(getTypeAtLocationForLinter(typeNode))` — the **target** half of
    /// `10605161`.
    ///
    /// Unlike [`SemanticTypes::is_sendable_type`] there is no const-enum, alias-recursion or
    /// primitive arm: the reference asks for a class or an interface here, and every other shape
    /// answers `false`, which is the silent side for that judge.
    pub(crate) fn type_node_is_sendable_class_or_interface(&self, ty: &TSType<'a>) -> bool {
        let Some((name, _, symbol)) = self.type_name(parenthesized_type(ty)) else {
            return false;
        };
        match symbol {
            Some(symbol) => self.is_sendable_class_or_interface(symbol),
            // `ISendable` itself is the one SDK name that answers yes; any other name the file
            // does not declare is left to the silent side.
            None => name == SENDABLE_INTERFACE_NAME,
        }
    }

    /// `isSendableClassOrInterface(getTypeAtLocationForLinter(expression))` — the **source** half
    /// of `10605161` and the value half of `10605179`, for the expressions whose type the source
    /// writes down ([`SemanticTypes::lite_type_of`]).
    pub(crate) fn expression_is_sendable_class_or_interface(
        &self,
        expression: &Expression<'a>,
    ) -> bool {
        match self.lite_type_of(expression) {
            LiteType::Named { name, symbol, .. } => match symbol {
                Some(symbol) => self.is_sendable_class_or_interface(symbol),
                None => name == SENDABLE_INTERFACE_NAME,
            },
            _ => false,
        }
    }

    /// The declared type of the member `name`, searched through the inheritance closure —
    /// `findPropertyInClass` then `findPropertyInBaseTypes` (`validate_ui_syntax.js:37411`).
    ///
    /// `None` is "no declaration in the chain names that member"; `Some(LiteType::Unknown)` is
    /// "one does and the source does not say what type it is". The two answers differ — a missing
    /// member and a missing annotation — so they are not collapsed.
    pub(crate) fn member_lite(&self, symbol: SymbolId, name: &str) -> Option<LiteType<'a>> {
        let mut visited: Vec<SymbolId> = Vec::new();
        self.member_lite_from(symbol, name, &mut visited)
    }

    fn member_lite_from(
        &self,
        symbol: SymbolId,
        name: &str,
        visited: &mut Vec<SymbolId>,
    ) -> Option<LiteType<'a>> {
        if visited.contains(&symbol) {
            return None;
        }
        visited.push(symbol);
        if let Some(node) = self.class_or_interface_node(symbol) {
            if let Some(reading) = self.member_reading(node, name) {
                return Some(reading.lite);
            }
        }
        for base in self.base_types(symbol) {
            if let Some(next) = base.symbol {
                if let Some(found) = self.member_lite_from(next, name, visited) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// The member `name` of the declaration `node`, with its kind, the decorators written on it
    /// and its declared type — the three readings `findPropertyInDecl`
    /// (`validate_ui_syntax.js:34461`) makes in one step.
    pub(crate) fn member_reading(&self, node: NodeId, name: &str) -> Option<MemberReading<'a>> {
        match self.nodes().kind(node) {
            AstKind::Class(class) => {
                for element in &class.body.body {
                    match element {
                        ClassElement::PropertyDefinition(property) => {
                            if static_key_name(&property.key) != Some(name) {
                                continue;
                            }
                            return Some(MemberReading {
                                kind: MemberKind::Field,
                                decorators: decorator_names(&property.decorators),
                                lite: self.annotation_or_initializer_lite(
                                    property.type_annotation.as_deref(),
                                    property.value.as_ref(),
                                ),
                            });
                        }
                        ClassElement::AccessorProperty(property) => {
                            if static_key_name(&property.key) != Some(name) {
                                continue;
                            }
                            return Some(MemberReading {
                                kind: MemberKind::Field,
                                decorators: decorator_names(&property.decorators),
                                lite: self.annotation_lite(property.type_annotation.as_deref()),
                            });
                        }
                        ClassElement::MethodDefinition(method) => {
                            if static_key_name(&method.key) != Some(name) {
                                continue;
                            }
                            return Some(MemberReading {
                                kind: if method.kind == MethodDefinitionKind::Method {
                                    MemberKind::Method
                                } else {
                                    MemberKind::Field
                                },
                                decorators: decorator_names(&method.decorators),
                                lite: LiteType::Function,
                            });
                        }
                        _ => {}
                    }
                }
                None
            }
            AstKind::TSInterfaceDeclaration(interface) => {
                for signature in &interface.body.body {
                    if let TSSignature::TSPropertySignature(signature) = signature {
                        if static_key_name(&signature.key) != Some(name) {
                            continue;
                        }
                        return Some(MemberReading {
                            kind: MemberKind::PropertySignature,
                            // `TSPropertySignature` carries no decorator list in oxc's AST, so
                            // an interface member answers "none" — no `10905xxx` criterion reads
                            // a decorator off one anyway (`findPropertyInStruct` and
                            // `findPropertyInClass` both start from a *class* member).
                            decorators: Vec::new(),
                            lite: self.annotation_lite(signature.type_annotation.as_deref()),
                        });
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// A type annotation read as a [`LiteType`], or [`LiteType::Unknown`] when there is none.
    fn annotation_lite(&self, annotation: Option<&TSTypeAnnotation<'a>>) -> LiteType<'a> {
        match annotation {
            Some(annotation) => self.type_lite(&annotation.type_annotation),
            None => LiteType::Unknown,
        }
    }

    /// A member's declared type: the annotation when it has one, else the initializer — which is
    /// what `getTypeAtLocation(propertyDeclaration)` infers for `@Local x = new Model()`.
    fn annotation_or_initializer_lite(
        &self,
        annotation: Option<&TSTypeAnnotation<'a>>,
        initializer: Option<&Expression<'a>>,
    ) -> LiteType<'a> {
        match annotation {
            Some(annotation) => self.type_lite(&annotation.type_annotation),
            None => match initializer {
                Some(initializer) => self.lite_type_of(initializer),
                None => LiteType::Unknown,
            },
        }
    }

    // ── P4: the called signature and the contextual type ────────────────────────────────────

    /// The signature a call resolves to — `getResolvedSignature` (`typescript.js:160709`), as far
    /// as one file goes.
    ///
    /// A callee is resolved through the **symbol table** (an identifier: the declaration it binds
    /// to) or the **member table** (a member access: the method that class/interface declares,
    /// searched through the inheritance closure). `None` is "not declared in this file" — every
    /// stdlib and SDK callee, plus the callee shapes this layer does not resolve (a call result, an
    /// element access). The reference resolves those too; answering `None` is the deliberate
    /// under-report of spec §6.1, never a guess.
    pub(crate) fn resolved_signature(&self, call: &CallExpression<'a>) -> Option<Signature<'a>> {
        match unwrapped_callee(&call.callee) {
            Expression::Identifier(ident) => {
                let symbol = self.symbol_of(ident)?;
                self.signature_of_symbol(symbol)
            }
            Expression::StaticMemberExpression(member) => {
                let owner = match self.lite_type_of(&member.object) {
                    LiteType::Named {
                        symbol: Some(symbol),
                        ..
                    } => Some(symbol),
                    // `this.m()` names the enclosing class, which no `LiteType` spells.
                    _ if matches!(&member.object, Expression::ThisExpression(_)) => {
                        self.enclosing_class(member.span)
                    }
                    _ => None,
                }?;
                self.member_signature(owner, member.property.name.as_str())
            }
            _ => None,
        }
    }

    /// The declared type at an argument's position — the `param_type(call, index)` query, which is
    /// the same reading `getContextualType` makes for a literal passed to a parameter.
    pub(crate) fn param_type_of(
        &self,
        call: &CallExpression<'a>,
        index: usize,
    ) -> Option<&'a TSType<'a>> {
        self.resolved_signature(call)?.param_type(index)
    }

    /// The type an expression is expected to have — `getContextualType`, read off the **position**
    /// the expression sits in rather than computed.
    ///
    /// `None` is "this position declares no type", which is precisely the answer that keeps an
    /// object literal untyped (`10605038`'s question, out of scope here) and the answer that makes
    /// a numeric object key reportable for `10605001`(5).
    pub(crate) fn contextual_type(&self, expression: &Expression<'a>) -> Option<LiteType<'a>> {
        self.contextual_type_of_node(self.node_id(expression.span())?)
    }

    /// [`SemanticTypes::contextual_type`] from the AST node, for callers that hold an ancestor node
    /// (an object literal, say) rather than its `Expression`.
    pub(crate) fn contextual_type_of_node(&self, node: NodeId) -> Option<LiteType<'a>> {
        // Eight hops covers the `({ … } as T)` / nested-parenthesis wrappers; a longer chain is
        // not a context worth reading.
        let mut current = node;
        for _ in 0..8 {
            let parent = self.nodes().parent_id(current)?;
            match self.kind_of(parent) {
                // `const o: T = …`, `let o: T = …`, `for (const o: T of …)`.
                AstKind::VariableDeclarator(declarator) => {
                    let annotation = declarator.id.type_annotation.as_deref()?;
                    return Some(self.type_lite(&annotation.type_annotation));
                }
                // `x: T = …` in a class body.
                AstKind::PropertyDefinition(property) => {
                    let annotation = property.type_annotation.as_deref()?;
                    return Some(self.type_lite(&annotation.type_annotation));
                }
                AstKind::AccessorProperty(property) => {
                    let annotation = property.type_annotation.as_deref()?;
                    return Some(self.type_lite(&annotation.type_annotation));
                }
                // `f({ … })`: the argument's own position in the callee's parameter list decides.
                AstKind::Argument(_) => {
                    let call = self.nodes().parent_id(parent)?;
                    let AstKind::CallExpression(call) = self.kind_of(call) else {
                        return None;
                    };
                    let target = self.kind_of(parent).span();
                    let index = call
                        .arguments
                        .iter()
                        .position(|argument| argument.span() == target)?;
                    let annotation = self.param_type_of(call, index)?;
                    return Some(self.type_lite(annotation));
                }
                // `return { … }`: the enclosing function's return annotation.
                AstKind::ReturnStatement(_) => return self.enclosing_return_lite(parent),
                // `x = { … }`.
                AstKind::AssignmentExpression(assignment) => {
                    let oxc_ast::ast::AssignmentTarget::AssignmentTargetIdentifier(target) =
                        &assignment.left
                    else {
                        return None;
                    };
                    let symbol = self.symbol_of(target)?;
                    let annotation = self.annotation_of(symbol)?;
                    return Some(self.type_lite(annotation));
                }
                // `({ … } as T)` / `({ … })`: the context is the one outside the wrapper.
                AstKind::TSAsExpression(_)
                | AstKind::TSSatisfiesExpression(_)
                | AstKind::TSTypeAssertion(_)
                | AstKind::ParenthesizedExpression(_) => current = parent,
                _ => return None,
            }
        }
        None
    }

    /// The return annotation of the function a `return` belongs to.
    fn enclosing_return_lite(&self, start: NodeId) -> Option<LiteType<'a>> {
        let mut current = Some(start);
        while let Some(id) = current {
            match self.kind_of(id) {
                AstKind::Function(function) => {
                    let annotation = function.return_type.as_deref()?;
                    return Some(self.type_lite(&annotation.type_annotation));
                }
                AstKind::ArrowFunctionExpression(arrow) => {
                    let annotation = arrow.return_type.as_deref()?;
                    return Some(self.type_lite(&annotation.type_annotation));
                }
                _ => current = self.nodes().parent_id(id),
            }
        }
        None
    }

    /// The signature a name binds to, when its declaration spells one.
    fn signature_of_symbol(&self, symbol: SymbolId) -> Option<Signature<'a>> {
        let mut found: Option<Signature<'a>> = None;
        for declaration in self.declarations(symbol) {
            let Some(signature) = self.signature_of_declaration(declaration) else {
                continue;
            };
            if found.is_some() {
                // Overloads: `getResolvedSignature` picks one by the argument types, which is the
                // type layer's job. Answering `None` keeps this layer from picking the wrong one.
                return None;
            }
            found = Some(signature);
        }
        found
    }

    /// The signature a single declaration spells, when it spells one.
    fn signature_of_declaration(&self, declaration: DeclarationRef<'a>) -> Option<Signature<'a>> {
        match declaration.kind {
            AstKind::Function(function) => self.signature_of_function(function),
            AstKind::ArrowFunctionExpression(arrow) => {
                let node = self.node_id(arrow.span)?;
                Some(Signature {
                    declaration: DeclarationRef {
                        node,
                        span: arrow.span,
                        kind: AstKind::ArrowFunctionExpression(arrow),
                    },
                    return_type: annotation_type(arrow.return_type.as_deref()),
                    params: parameter_signatures(&arrow.params),
                })
            }
            // `const f = () => …` / `const f = function () { … }`: the initializer is the
            // declaration `getResolvedSignature` reports for a call through that name.
            AstKind::VariableDeclarator(declarator) => {
                let init = declarator.init.as_ref()?;
                let node = self.node_id(init.span())?;
                match (self.kind_of(node), init) {
                    (AstKind::ArrowFunctionExpression(arrow), _) => Some(Signature {
                        declaration: DeclarationRef {
                            node,
                            span: arrow.span,
                            kind: AstKind::ArrowFunctionExpression(arrow),
                        },
                        return_type: annotation_type(arrow.return_type.as_deref()),
                        params: parameter_signatures(&arrow.params),
                    }),
                    (AstKind::Function(function), _) => self.signature_of_function(function),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The signature a function node spells.
    fn signature_of_function(&self, function: &'a Function<'a>) -> Option<Signature<'a>> {
        let node = self.node_id(function.span)?;
        Some(Signature {
            declaration: DeclarationRef {
                node,
                span: function.span,
                kind: AstKind::Function(function),
            },
            return_type: annotation_type(function.return_type.as_deref()),
            params: parameter_signatures(&function.params),
        })
    }

    /// The signature of the member `name` on `symbol` or on one of its bases.
    fn member_signature(&self, symbol: SymbolId, name: &str) -> Option<Signature<'a>> {
        let mut visited: Vec<SymbolId> = Vec::new();
        self.member_signature_from(symbol, name, &mut visited)
    }

    fn member_signature_from(
        &self,
        symbol: SymbolId,
        name: &str,
        visited: &mut Vec<SymbolId>,
    ) -> Option<Signature<'a>> {
        if visited.contains(&symbol) {
            return None;
        }
        visited.push(symbol);
        if let Some(node) = self.class_or_interface_node(symbol) {
            if let Some(signature) = self.declared_member_signature(node, name) {
                return Some(signature);
            }
        }
        for base in self.base_types(symbol) {
            if let Some(next) = base.symbol {
                if let Some(found) = self.member_signature_from(next, name, visited) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// The signature a class method or an interface method signature declares.
    fn declared_member_signature(&self, node: NodeId, name: &str) -> Option<Signature<'a>> {
        match self.kind_of(node) {
            AstKind::Class(class) => {
                for element in &class.body.body {
                    let ClassElement::MethodDefinition(method) = element else {
                        continue;
                    };
                    if method.kind != MethodDefinitionKind::Method
                        || static_key_name(&method.key) != Some(name)
                    {
                        continue;
                    }
                    return self.signature_of_function(&method.value);
                }
                None
            }
            AstKind::TSInterfaceDeclaration(interface) => {
                for signature in &interface.body.body {
                    let TSSignature::TSMethodSignature(method) = signature else {
                        continue;
                    };
                    if method.kind != TSMethodSignatureKind::Method
                        || static_key_name(&method.key) != Some(name)
                    {
                        continue;
                    }
                    let node = self.node_id(method.span)?;
                    return Some(Signature {
                        declaration: DeclarationRef {
                            node,
                            span: method.span,
                            kind: AstKind::TSMethodSignature(method),
                        },
                        return_type: annotation_type(method.return_type.as_deref()),
                        params: parameter_signatures(&method.params),
                    });
                }
                None
            }
            _ => None,
        }
    }

    /// The class a `this` at `span` belongs to.
    fn enclosing_class(&self, span: Span) -> Option<SymbolId> {
        let mut current = self.nodes().parent_id(self.node_id(span)?);
        while let Some(id) = current {
            if let AstKind::Class(class) = self.kind_of(id) {
                return self.symbol_of_declaration(class.span);
            }
            current = self.nodes().parent_id(id);
        }
        None
    }

    // ── B1: the built-in symbol, member flags, and the fully-qualified name ───────────────────
    //
    // `work/spec/rescan_semantic.md` §B1 — the three readings `10605137`, `10605139` and
    // `10605140` ask for. None of them computes a type: two replay rules the *binder* follows
    // (which shape makes a symbol exist, and which flags it then carries), one reads the
    // declaration a member name resolves to.

    /// The built-in symbol an identifier names, when it names one ([`BuiltinSymbol`]).
    ///
    /// `handleIdentifier` (`typescript.js:164189`) tests `flags & Module && flags & Transient &&
    /// text === "globalThis"` (`:164193`). One-way on purpose: a name this file binds answers
    /// `None` whatever it is called, and every other spelling answers `None` too — so a judge that
    /// asks cannot mistake somebody's variable for the module object. 「宁可漏报不可误报」.
    pub(crate) fn builtin_symbol(&self, ident: &IdentifierReference<'a>) -> Option<BuiltinSymbol> {
        if self.symbol_of(ident).is_some() {
            return None;
        }
        match ident.name.as_str() {
            BuiltinSymbol::GLOBAL_THIS => Some(BuiltinSymbol::GlobalThis),
            _ => None,
        }
    }

    /// Whether the identifier is the **object of a member access** — the module object read as a
    /// value (`globalThis.anything`) rather than the bare name.
    ///
    /// `handleIdentifier` reports the identifier wherever it sees it, but the only positive the 552
    /// goldens carry is the member base (`fixtures/unsupported-syntax` 6:3,
    /// `globalThis.anything = 1`), while the bare spelling is accepted (`fixtures/globalthis-decl`
    /// 3:20, whose golden is empty). A judge that must not over-report asks this first.
    pub(crate) fn is_member_access_base(&self, ident: &IdentifierReference<'a>) -> bool {
        let Some(kind) = self.ancestor_kinds(ident.span, 1).first().copied() else {
            return false;
        };
        match kind {
            AstKind::StaticMemberExpression(member) => member.object.span() == ident.span,
            _ => false,
        }
    }

    /// `isAnyType` (`typescript.js:156377`): `(type.flags & TypeFlags.Any) !== 0`, as far as the
    /// **source text** states it — the callee's declared type is written `any`.
    ///
    /// The reference asks it of `getTypeAtLocation(callee)` (`isAllowedClassValueContext`,
    /// `:164208`). Two of TS's `any`s are not written anywhere: a name it could not resolve (an
    /// error type is `Any`) and an unannotated parameter. This layer reads text, so it answers
    /// `false` for both — the direction that leaves the judge silent instead of guessing
    /// (`work/spec/rescan_semantic.md` §B3's 「宁可漏报不可误报」).
    pub(crate) fn is_any_type(&self, expression: &Expression<'a>) -> bool {
        match expression {
            Expression::Identifier(ident) => self
                .symbol_of(ident)
                .and_then(|symbol| self.annotation_of(symbol))
                .is_some_and(|annotation| self.annotation_is_any(annotation)),
            Expression::ParenthesizedExpression(parenthesized) => {
                self.is_any_type(&parenthesized.expression)
            }
            Expression::TSAsExpression(assertion) => {
                self.annotation_is_any(&assertion.type_annotation)
            }
            Expression::TSTypeAssertion(assertion) => {
                self.annotation_is_any(&assertion.type_annotation)
            }
            // A literal, an object, a call result, a member read: no token says `any`.
            _ => false,
        }
    }

    /// `TSType::TSAnyKeyword`, through parentheses. `any` is a keyword, so there is no named
    /// spelling of it to compare — which is also why [`LiteType`] never answers `any`
    /// (`type_lite` reads names) and this is a separate query.
    fn annotation_is_any(&self, ty: &TSType<'a>) -> bool {
        match ty {
            TSType::TSAnyKeyword(_) => true,
            TSType::TSParenthesizedType(parenthesized) => {
                self.annotation_is_any(&parenthesized.type_annotation)
            }
            _ => false,
        }
    }

    /// `hasLibraryType` (`typescript.js:161198`) = `isLibraryType(getTypeAtLocation(node))`;
    /// `isLibraryType` (`:161180`) answers with the type's own symbol through `isLibrarySymbol`
    /// (`:161206`), which is `!isStatic && !isStdLib`: the declaration is **not** the project's
    /// own source file.
    ///
    /// This file is the whole of "the project's own source" here, which makes the question
    /// decidable without a program:
    ///
    /// * a name the binder did not bind has its declaration in an SDK `.d.ts` or in a standard
    ///   library. `isLibrarySymbol` is `true` for the former (only the stdlib basenames are
    ///   excluded), and every callee the corpus asks about is an SDK API — the exclusion is not
    ///   decidable from a name alone, so this is the one approximation here and it points at the
    ///   「漏报」 side: `globalThis.anything(SomeClass)` is treated as dynamic;
    /// * an **import binding** answers with its module specifier: a relative one names another
    ///   file of this project (`isStatic`), any other names a package;
    /// * a member access answers with its base — that is how the reference reaches the method's
    ///   own declaration in a d.ts (`AppStorageV2.connect`).
    ///
    /// Everything else answers `false`: `this.member` (the project's own class), a call result, a
    /// literal, an indexed read, `super`. 「宁可漏报不可误报」.
    pub(crate) fn has_library_type(&self, expression: &Expression<'a>) -> bool {
        match expression {
            Expression::Identifier(ident) => match self.symbol_of(ident) {
                None => true,
                Some(symbol) => self.imported_from_package(symbol),
            },
            Expression::StaticMemberExpression(member) => self.has_library_type(&member.object),
            Expression::ComputedMemberExpression(member) => self.has_library_type(&member.object),
            Expression::ParenthesizedExpression(parenthesized) => {
                self.has_library_type(&parenthesized.expression)
            }
            Expression::TSNonNullExpression(non_null) => {
                self.has_library_type(&non_null.expression)
            }
            _ => false,
        }
    }

    /// Whether the symbol is an import binding whose module specifier is **not** relative — the
    /// `import { AppStorageV2 } from "@kit.ArkUI"` spelling, i.e. a package declaration rather
    /// than another file of this project. A symbol declared in this file answers `false`
    /// (`isStatic`).
    fn imported_from_package(&self, symbol: SymbolId) -> bool {
        for declaration in self.declarations(symbol) {
            match declaration.kind {
                AstKind::ImportSpecifier(_)
                | AstKind::ImportDefaultSpecifier(_)
                | AstKind::ImportNamespaceSpecifier(_) => {}
                _ => return false,
            }
            let mut current = self.nodes().parent_id(declaration.node);
            let mut hops = 0;
            while let Some(node) = current {
                if let AstKind::ImportDeclaration(import) = self.nodes().kind(node) {
                    let specifier = import.source.value.as_str();
                    return !specifier.starts_with('.') && !specifier.starts_with('/');
                }
                hops += 1;
                if hops > 3 {
                    break;
                }
                current = self.nodes().parent_id(node);
            }
        }
        false
    }

    /// `isFunctionSymbol` (`binder.ts:17083`): the symbol's declaration is a **function
    /// declaration**, or a variable declaration whose initializer is function-like.
    ///
    /// That is the binder's own gate for creating an expando member on `f.x = …`
    /// (`bindSpecialPropertyAssignment`), and it is **narrower** than "the symbol's type is a
    /// function": for `const f: () => void = g` the initializer is a name rather than a function
    /// expression, so no member symbol exists and the reference's `tsLhsSymbol` is undefined.
    pub(crate) fn is_function_symbol(&self, symbol: SymbolId) -> bool {
        self.declarations(symbol)
            .into_iter()
            .any(|decl| match decl.kind {
                AstKind::Function(_) => true,
                AstKind::VariableDeclarator(declarator) => declarator
                    .init
                    .as_ref()
                    .is_some_and(|initializer| self.is_function_like(initializer)),
                _ => false,
            })
    }

    /// `isFunctionLikeDeclaration(getAssignedExpandoInitializer(node))` (`binder.ts`): a function
    /// expression, an arrow function, or an immediately invoked one — `(function () {})()` is an
    /// expando initializer too, which is what `getExpandoInitializer`'s call branch says. A class
    /// expression is an expando initializer but not a *function-like* one, so it yields
    /// `Property`, not `Method`.
    pub(crate) fn is_function_like(&self, expression: &Expression<'a>) -> bool {
        match expression {
            Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_) => true,
            Expression::CallExpression(call) => matches!(
                &call.callee,
                Expression::FunctionExpression(_) | Expression::ArrowFunctionExpression(_)
            ),
            _ => false,
        }
    }

    /// The flags the binder gives the member symbol of `a.b` in `a.b = rhs` — the two bits
    /// `isMethodAssignment2` reads (`typescript.js:160461`) — or `None` when the reference's own
    /// `trueSymbolAtLocation2(a.b)` reaches no symbol either.
    ///
    /// `None` covers every base that is not a function symbol, every imported (aliased) base and
    /// every computed name: the binder creates no expando member for those, so the reference sees
    /// `undefined`. `Some(MemberFlags { method: false, .. })` is the honest answer for a
    /// function-symbol base whose value is not function-like — that is `tagged.extra = 1`
    /// (`fixtures/arkts-no-is` 8:1, silent golden): `Property|Assignment`, so the rule's `Method`
    /// conjunct is false and the judge stays quiet.
    pub(crate) fn assigned_member_flags(
        &self,
        base: &Expression<'a>,
        rhs: &Expression<'a>,
    ) -> Option<MemberFlags> {
        let Expression::Identifier(ident) = base else {
            return None;
        };
        let symbol = self.symbol_of(ident)?;
        if !self.is_function_symbol(symbol) {
            return None;
        }
        // `if (rootExpr…flags & 2097152 /* Alias */) return;` — an imported name is somebody
        // else's declaration. `oxc` has no `Alias` bit; its two import flags are the same set.
        if self
            .flags(symbol)
            .intersects(SymbolFlags::Import | SymbolFlags::TypeImport)
        {
            return None;
        }
        Some(MemberFlags {
            method: self.is_function_like(rhs),
            assignment: true,
        })
    }

    /// `getFullyQualifiedName(calleeSym)` (`typescript.js:164929`) for the member `base.member`,
    /// spelled `Owner.member` — the string the reference compares against
    /// `listFunctionApplyCallApis` / `listFunctionBindApis` (`:164929` / `:164935`).
    ///
    /// What it answers is **whose declaration** the member is: `f.bind` on a function value is the
    /// global `Function` interface's `bind` (`Function.bind`, or `CallableFunction.bind` when the
    /// base names that interface), while a class that declares its own `bind` resolves to
    /// `C.bind`, which no list carries. Two readings decide that without a lib index:
    ///
    /// * the base's spelled type names a class or interface **this file declares** whose member
    ///   table — followed through the `extends`/`implements` edges this file can see — carries the
    ///   name: `Some("<owner>.<member>")`;
    /// * otherwise the base is a **function value** (a function declaration, an
    ///   arrow-initialized binding, a function-typed parameter or field, the lib's `Function` /
    ///   `CallableFunction` named directly): every function value's `apply`/`call`/`bind` comes
    ///   from the lib's `Function` interface, so `Some("Function.<member>")`.
    ///
    /// Everything else answers `None` — a call result, a literal, an indexed read, `this`, a base
    /// whose type the source does not spell — and the judge then stays silent.
    pub(crate) fn member_fully_qualified_name(
        &self,
        base: &Expression<'a>,
        member: &str,
    ) -> Option<String> {
        if let Expression::Identifier(ident) = base {
            if self.symbol_of(ident).is_none() {
                let spelled = ident.name.as_str();
                if spelled == "Function" || spelled == "CallableFunction" {
                    return Some(format!("{spelled}.{member}"));
                }
            }
        }
        let lite = self.lite_type_of(base);
        if let Some(owner) = self.declaring_type_name(&lite, member) {
            return Some(format!("{owner}.{member}"));
        }
        if self.is_function_value(&lite) {
            return Some(format!("Function.{member}"));
        }
        None
    }

    /// Whether the source spells the type of this reading as a function value: a function type in
    /// an annotation, a function declaration or an arrow initializer ([`LiteType::Function`]), or
    /// the lib's `Function` / `CallableFunction` interface named as an **unbound** type name.
    fn is_function_value(&self, lite: &LiteType<'a>) -> bool {
        match lite {
            LiteType::Function => true,
            // A name this file binds is not the lib's interface: it may be any class called
            // `Function`, and the members are then its own.
            LiteType::Named {
                name, symbol: None, ..
            } => matches!(name.as_str(), "Function" | "CallableFunction"),
            _ => false,
        }
    }

    /// The class or interface that declares `member` for the type this reading names, following
    /// the same `extends`/`implements` closure [`SemanticTypes::member_lite`] walks.
    fn declaring_type_name(&self, lite: &LiteType<'a>, member: &str) -> Option<String> {
        let LiteType::Named {
            symbol: Some(symbol),
            ..
        } = lite
        else {
            return None;
        };
        if !self.is_class_or_interface(*symbol) {
            return None;
        }
        let mut visited: Vec<SymbolId> = Vec::new();
        self.declaring_type_name_from(*symbol, member, &mut visited)
    }

    fn declaring_type_name_from(
        &self,
        symbol: SymbolId,
        member: &str,
        visited: &mut Vec<SymbolId>,
    ) -> Option<String> {
        if visited.contains(&symbol) {
            return None;
        }
        visited.push(symbol);
        if let Some(node) = self.class_or_interface_node(symbol) {
            if self.members(node).iter().any(|entry| entry.name == member) {
                return Some(self.symbol_name(symbol).to_string());
            }
        }
        for base in self.base_types(symbol) {
            let Some(next) = base.symbol else {
                continue;
            };
            if let Some(owner) = self.declaring_type_name_from(next, member, visited) {
                return Some(owner);
            }
        }
        None
    }
}

/// The `TSType` a written annotation declares.
/// `unwrapParenthesizedTypeNode` (`typescript.js:160213`): `(T)` is `T`.
fn parenthesized_type<'a, 'b>(ty: &'b TSType<'a>) -> &'b TSType<'a> {
    let mut current = ty;
    while let TSType::TSParenthesizedType(parenthesized) = current {
        current = &parenthesized.type_annotation;
    }
    current
}

fn annotation_type<'a>(annotation: Option<&'a TSTypeAnnotation<'a>>) -> Option<&'a TSType<'a>> {
    annotation.map(|annotation| &annotation.type_annotation)
}

/// The callee with parenthesized wrappers removed (`unwrapParenthesized`, used by
/// `isCallToFunctionWithOmittedReturnType2`'s caller at `typescript.js:163756`).
fn unwrapped_callee<'a, 'b>(callee: &'b Expression<'a>) -> &'b Expression<'a> {
    let mut current = callee;
    while let Expression::ParenthesizedExpression(parenthesized) = current {
        current = &parenthesized.expression;
    }
    current
}

/// The written parameter list of a declaration, in order.
///
/// A rest parameter lives in [`FormalParameters::rest`], not in `items`, and it answers for every
/// argument past the fixed ones — see [`Signature::param_type`].
fn parameter_signatures<'a>(params: &'a FormalParameters<'a>) -> Vec<SignatureParam<'a>> {
    let mut out: Vec<SignatureParam<'a>> = params
        .items
        .iter()
        .map(|parameter| SignatureParam {
            annotation: annotation_type(parameter.pattern.type_annotation.as_deref()),
            rest: false,
            optional: parameter.pattern.optional,
        })
        .collect();
    if let Some(rest) = &params.rest {
        out.push(SignatureParam {
            annotation: annotation_type(rest.argument.type_annotation.as_deref()),
            rest: true,
            optional: false,
        });
    }
    out
}

/// `ToInt32`, the conversion the bitwise operators and `~` fold through.
#[allow(clippy::cast_possible_truncation)]
fn to_int32(number: f64) -> i32 {
    number as i32
}

/// `isBinaryOpAllowedForEnumMemberInit2` (`typescript.js:160526`): the operators an enum
/// initializer may use.
fn foldable_operator(operator: BinaryOperator) -> bool {
    matches!(
        operator,
        BinaryOperator::Multiplication
            | BinaryOperator::Division
            | BinaryOperator::Remainder
            | BinaryOperator::Subtraction
            | BinaryOperator::Addition
            | BinaryOperator::ShiftLeft
            | BinaryOperator::ShiftRight
            | BinaryOperator::ShiftRightZeroFill
            | BinaryOperator::BitwiseAnd
            | BinaryOperator::BitwiseXOR
            | BinaryOperator::BitwiseOR
    )
}

/// Fold one binary operator over two constants, the way the reference's evaluator does.
///
/// `+` is the one operator whose result kind depends on its operands: a string on either side
/// concatenates instead of adding. Every other foldable operator is integer/float arithmetic.
fn fold_binary(
    operator: BinaryOperator,
    left: &ConstValue,
    right: &ConstValue,
) -> Option<ConstValue> {
    if !foldable_operator(operator) {
        return None;
    }
    if operator == BinaryOperator::Addition {
        match (left, right) {
            (ConstValue::String(left), ConstValue::String(right)) => {
                return Some(ConstValue::String(format!("{left}{right}")));
            }
            // `"a" + 1` concatenates in JavaScript, so the fold stays a string.
            (ConstValue::String(text), ConstValue::Number(number))
            | (ConstValue::Number(number), ConstValue::String(text)) => {
                return Some(ConstValue::String(format!("{text}{number}")));
            }
            _ => {}
        }
    }
    let (ConstValue::Number(left), ConstValue::Number(right)) = (left, right) else {
        return None;
    };
    let value = match operator {
        BinaryOperator::Addition => left + right,
        BinaryOperator::Subtraction => left - right,
        BinaryOperator::Multiplication => left * right,
        BinaryOperator::Division => left / right,
        BinaryOperator::Remainder => left % right,
        BinaryOperator::ShiftLeft => f64::from(to_int32(*left) << (to_int32(*right) & 31)),
        BinaryOperator::ShiftRight => f64::from(to_int32(*left) >> (to_int32(*right) & 31)),
        BinaryOperator::ShiftRightZeroFill => {
            f64::from((to_int32(*left) as u32) >> (to_int32(*right) & 31))
        }
        BinaryOperator::BitwiseAnd => f64::from(to_int32(*left) & to_int32(*right)),
        BinaryOperator::BitwiseXOR => f64::from(to_int32(*left) ^ to_int32(*right)),
        BinaryOperator::BitwiseOR => f64::from(to_int32(*left) | to_int32(*right)),
        _ => return None,
    };
    Some(ConstValue::Number(value))
}

/// A class's members, in source order.
fn class_members<'a>(class: &Class<'a>, source: &'a str) -> Vec<Member<'a>> {
    let mut out = Vec::new();
    for element in &class.body.body {
        match element {
            ClassElement::MethodDefinition(method) => {
                let kind = match method.kind {
                    MethodDefinitionKind::Constructor => MemberKind::Constructor,
                    MethodDefinitionKind::Method => MemberKind::Method,
                    MethodDefinitionKind::Get | MethodDefinitionKind::Set => MemberKind::Field,
                };
                if let Some(name) = static_key_name(&method.key) {
                    out.push(Member {
                        name,
                        kind,
                        type_text: None,
                    });
                }
            }
            ClassElement::PropertyDefinition(property) => {
                if let Some(name) = static_key_name(&property.key) {
                    out.push(Member {
                        name,
                        kind: MemberKind::Field,
                        type_text: annotation_text(source, property.type_annotation.as_deref()),
                    });
                }
            }
            ClassElement::AccessorProperty(property) => {
                if let Some(name) = static_key_name(&property.key) {
                    out.push(Member {
                        name,
                        kind: MemberKind::Field,
                        type_text: annotation_text(source, property.type_annotation.as_deref()),
                    });
                }
            }
            ClassElement::TSIndexSignature(_) => out.push(Member {
                name: "",
                kind: MemberKind::Index,
                type_text: None,
            }),
            ClassElement::StaticBlock(_) => {}
        }
    }
    out
}

/// An interface's members, in source order.
fn interface_members<'a>(
    interface: &TSInterfaceDeclaration<'a>,
    source: &'a str,
) -> Vec<Member<'a>> {
    let mut out = Vec::new();
    for signature in &interface.body.body {
        match signature {
            TSSignature::TSPropertySignature(signature) => {
                if let Some(name) = static_key_name(&signature.key) {
                    out.push(Member {
                        name,
                        kind: MemberKind::PropertySignature,
                        type_text: annotation_text(source, signature.type_annotation.as_deref()),
                    });
                }
            }
            TSSignature::TSMethodSignature(signature) => {
                push_method_signature(&mut out, signature, source);
            }
            TSSignature::TSIndexSignature(_) => out.push(Member {
                name: "",
                kind: MemberKind::Index,
                type_text: None,
            }),
            TSSignature::TSCallSignatureDeclaration(_) => out.push(Member {
                name: "",
                kind: MemberKind::Call,
                type_text: None,
            }),
            TSSignature::TSConstructSignatureDeclaration(_) => out.push(Member {
                name: "",
                kind: MemberKind::Construct,
                type_text: None,
            }),
        }
    }
    out
}

fn push_method_signature<'a>(
    out: &mut Vec<Member<'a>>,
    signature: &TSMethodSignature<'a>,
    source: &'a str,
) {
    let Some(name) = static_key_name(&signature.key) else {
        return;
    };
    out.push(Member {
        name,
        // `get`/`set` signatures are accessors, which the reference does not compare; keeping
        // them out of `MethodSignature` also keeps `arkts-no-extend-same-prop` off them.
        kind: match signature.kind {
            oxc_ast::ast::TSMethodSignatureKind::Method => MemberKind::MethodSignature,
            _ => MemberKind::Field,
        },
        type_text: annotation_text(source, signature.return_type.as_deref()),
    });
}

fn static_key_name<'a>(key: &PropertyKey<'a>) -> Option<&'a str> {
    match key {
        PropertyKey::StaticIdentifier(ident) => Some(ident.name.as_str()),
        _ => None,
    }
}

fn annotation_text<'a>(
    source: &'a str,
    annotation: Option<&TSTypeAnnotation<'a>>,
) -> Option<&'a str> {
    let annotation = annotation?;
    let span = annotation.type_annotation.span();
    source.get(span.start as usize..span.end as usize)
}

fn type_name_text<'a>(name: &TSTypeName<'a>) -> Option<&'a str> {
    match name {
        TSTypeName::IdentifierReference(ident) => Some(ident.name.as_str()),
        TSTypeName::QualifiedName(qualified) => Some(qualified.right.name.as_str()),
    }
}

fn expression_name<'a>(expression: &Expression<'a>) -> Option<&'a str> {
    match expression {
        Expression::Identifier(ident) => Some(ident.name.as_str()),
        _ => None,
    }
}

/// The name a decorator spells, bare or called: `@Trace` → `Trace`, `@Local('x')` → `Local`.
pub(crate) fn decorator_name<'a>(decorator: &Decorator<'a>) -> Option<&'a str> {
    match &decorator.expression {
        Expression::Identifier(ident) => Some(ident.name.as_str()),
        Expression::CallExpression(call) => match &call.callee {
            Expression::Identifier(ident) => Some(ident.name.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// The names of a list of decorators, in source order.
fn decorator_names<'a>(decorators: &[Decorator<'a>]) -> Vec<&'a str> {
    decorators.iter().filter_map(decorator_name).collect()
}

/// Predicates over declaration kinds, for [`SemanticTypes::declaration_count`].
pub(crate) mod kinds {
    use oxc_ast::AstKind;

    pub(crate) fn is_interface<'a>(kind: AstKind<'a>) -> bool {
        matches!(kind, AstKind::TSInterfaceDeclaration(_))
    }

    pub(crate) fn is_enum<'a>(kind: AstKind<'a>) -> bool {
        matches!(kind, AstKind::TSEnumDeclaration(_))
    }

    pub(crate) fn is_class<'a>(kind: AstKind<'a>) -> bool {
        matches!(kind, AstKind::Class(_))
    }

    /// Whether two declarations are the same kind — `declKind !== tsDeclKind` in
    /// `symbolHasDuplicateName2` (`typescript.js:160316`).
    pub(crate) fn same_family<'a>(left: AstKind<'a>, right: AstKind<'a>) -> bool {
        std::mem::discriminant(&left) == std::mem::discriminant(&right)
    }

    /// The four kinds `isTypeDeclSyntaxKind2` (`typescript.js:160310`) calls type declarations.
    pub(crate) fn is_type_declaration<'a>(kind: AstKind<'a>) -> bool {
        matches!(
            kind,
            AstKind::TSEnumDeclaration(_)
                | AstKind::Class(_)
                | AstKind::TSInterfaceDeclaration(_)
                | AstKind::TSTypeAliasDeclaration(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxc_allocator::Allocator;
    use oxc_ast::ast::{AssignmentTarget, BindingPatternKind, Statement};
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    /// Parse and return the queries; the caller keeps the allocator alive.
    fn build<'a>(allocator: &'a Allocator, source: &'a str) -> oxc_parser::ParserReturn<'a> {
        Parser::new(allocator, source, SourceType::ts()).parse()
    }

    #[test]
    fn a_class_name_resolves_to_its_declaration_and_flags() {
        let allocator = Allocator::default();
        let source = "class Shape { area(): number { return 1; } }\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let class = parsed
            .program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::ClassDeclaration(class) => Some(class),
                _ => None,
            })
            .expect("class declaration");
        let symbol = types
            .symbol_of_declaration(class.span)
            .expect("the class's symbol");
        assert_eq!(types.symbol_name(symbol), "Shape");
        assert!(types.is_class(symbol));
        assert!(!types.is_interface(symbol));
        assert_eq!(types.declaration_count(symbol, kinds::is_class), 1);
        let members = types.members(types.first_declaration(symbol).expect("decl").node);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name, "area");
        assert_eq!(members[0].kind, MemberKind::Method);
    }

    #[test]
    fn merged_interfaces_are_counted_per_declaration() {
        let allocator = Allocator::default();
        let source = "interface A { x: number; }\ninterface A { y: string; }\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let first = parsed
            .program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::TSInterfaceDeclaration(interface) => Some(interface.span),
                _ => None,
            })
            .expect("interface");
        let symbol = types
            .symbol_of_declaration(first)
            .expect("the interface's symbol");
        assert!(types.is_interface(symbol));
        assert_eq!(
            types.declaration_count(symbol, kinds::is_interface),
            2,
            "interface merging is two declarations of one symbol"
        );
    }

    #[test]
    fn heritage_is_read_off_the_declaration_ast() {
        let allocator = Allocator::default();
        let source =
            "class Base {}\ninterface Shape {}\nclass Derived extends Base implements Shape {}\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let derived = parsed
            .program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::ClassDeclaration(class)
                    if class.id.as_ref().map(|id| id.name.as_str()) == Some("Derived") =>
                {
                    Some(class.span)
                }
                _ => None,
            })
            .expect("Derived");
        let node = types.node_id(derived).expect("node id");
        let heritage = types.heritage(node);
        assert_eq!(heritage.len(), 2);
        assert_eq!(heritage[0].kind, HeritageKind::Extends);
        assert_eq!(heritage[0].name, "Base");
        assert_eq!(heritage[1].kind, HeritageKind::Implements);
        assert_eq!(heritage[1].name, "Shape");
    }

    #[test]
    fn an_annotated_local_reads_back_as_its_type_name_and_arity() {
        let allocator = Allocator::default();
        let source = "let items: Array<number> = [];\nlet table: Map<string, number>;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let mut seen: Vec<(String, usize)> = Vec::new();
        for statement in &parsed.program.body {
            let Statement::VariableDeclaration(declaration) = statement else {
                continue;
            };
            for declarator in &declaration.declarations {
                let BindingPatternKind::BindingIdentifier(_) = &declarator.id.kind else {
                    continue;
                };
                let Some(annotation) = &declarator.id.type_annotation else {
                    continue;
                };
                let lite = types.type_lite(&annotation.type_annotation);
                let args = match &lite {
                    LiteType::Named { args, .. } => *args,
                    LiteType::Array { .. } => 1,
                    _ => 0,
                };
                seen.push((lite.name().unwrap_or_default().to_string(), args));
            }
        }
        assert_eq!(
            seen,
            [("Array".to_string(), 1), ("Map".to_string(), 2)],
            "an annotation's name and arity are what the whitelists compare"
        );
    }

    #[test]
    fn a_literal_initializer_reads_back_as_a_primitive() {
        let allocator = Allocator::default();
        let source = "const n = 1;\nconst flag = true;\nconst text = \"s\";\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let mut names = Vec::new();
        for statement in &parsed.program.body {
            let Statement::VariableDeclaration(declaration) = statement else {
                continue;
            };
            for declarator in &declaration.declarations {
                let Some(init) = &declarator.init else {
                    continue;
                };
                names.push(match types.lite_type_of(init) {
                    LiteType::Primitive(name) => name,
                    _ => "?",
                });
            }
        }
        assert_eq!(names, ["number", "boolean", "string"]);
    }

    #[test]
    fn a_class_instance_keeps_its_declaration_symbol() {
        // `new Label()` reads back as the *named* type, symbol included, which is how
        // `arkts-no-props-by-index` tells a project class from a whitelisted library type.
        let allocator = Allocator::default();
        let source = "class Label {}\nconst box = new Label();\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let mut seen = false;
        for statement in &parsed.program.body {
            let Statement::VariableDeclaration(declaration) = statement else {
                continue;
            };
            for declarator in &declaration.declarations {
                let Some(init) = &declarator.init else {
                    continue;
                };
                if let LiteType::Named { name, symbol, .. } = types.lite_type_of(init) {
                    assert_eq!(name, "Label");
                    let symbol = symbol.expect("the class's symbol");
                    assert!(types.is_class(symbol));
                    seen = true;
                }
            }
        }
        assert!(seen, "the initializer names its class");
    }

    #[test]
    fn an_enum_identifier_carries_an_enum_declaration() {
        // The judge `10905368` needs: the identifier's symbol declares an `enum`
        // (`isIdentifierHasEnumDecl`, `typescript.js:61387`).
        let allocator = Allocator::default();
        let source = "enum Color { Red }\nconst picked = Color.Red;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let enum_symbol = parsed
            .program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::TSEnumDeclaration(declaration) => {
                    types.symbol_of_declaration(declaration.span)
                }
                _ => None,
            })
            .expect("the enum's symbol");
        assert!(types.has_enum_declaration(enum_symbol));
        assert_eq!(types.declaration_count(enum_symbol, kinds::is_enum), 1);
    }

    #[test]
    fn a_struct_declaration_is_visible_through_the_offset_preserving_view() {
        // `parser_view` turns `struct` into `class ` (six bytes for six), so the view reads
        // `class  Page` — two spaces — where a real class reads `class Page`.
        let allocator = Allocator::default();
        let view = "@Component\nclass  Page {\n  build() {}\n}\n";
        let parsed = build(&allocator, view);
        let types = SemanticTypes::new(&parsed.program);
        let class = parsed
            .program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::ClassDeclaration(class) => Some(class),
                _ => None,
            })
            .expect("class");
        let name_span = class.id.as_ref().expect("name").span;
        assert!(types.struct_keyword_before(name_span));
        let plain = "class Page {\n  build() {}\n}\n";
        let parsed = build(&allocator, plain);
        let types = SemanticTypes::new(&parsed.program);
        let class = parsed
            .program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::ClassDeclaration(class) => Some(class),
                _ => None,
            })
            .expect("class");
        let name_span = class.id.as_ref().expect("name").span;
        assert!(!types.struct_keyword_before(name_span));
    }

    #[test]
    fn an_unresolved_name_has_no_symbol() {
        // `None` is how an SDK/global name is recognised: `Object.freeze` must be seen as the
        // library's `Object`, and a local `const Object` must not be.
        let allocator = Allocator::default();
        let source = "const done = Object.freeze({});\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let mut unresolved = 0;
        for node in types.nodes().iter() {
            if let AstKind::IdentifierReference(ident) = node.kind() {
                if types.symbol_of(ident).is_none() {
                    unresolved += 1;
                }
            }
        }
        assert_eq!(unresolved, 1, "only `Object` is unresolved");
        let shadowed = "const Object = { freeze() {} };\nconst done = Object.freeze({});\n";
        let parsed = build(&allocator, shadowed);
        let types = SemanticTypes::new(&parsed.program);
        for node in types.nodes().iter() {
            if let AstKind::IdentifierReference(ident) = node.kind() {
                assert!(
                    types.symbol_of(ident).is_some(),
                    "a local `Object` resolves to its declaration"
                );
            }
        }
    }

    // ── P3: 字面量→类型 + 常量求值 ────────────────────────────────────────────────────────────
    //
    // 每条推断都测两侧：它答得出的那一侧，和它必须答 `None`/`Unknown` 的那一侧。原语一旦把
    // 「不知道」答成某个具体值，上层的两个判据就会开始误报，所以负例和正例一样重要。

    /// A [`LiteType`]'s name, for a one-line assertion.
    fn lite_label(lite: &LiteType<'_>) -> String {
        match lite {
            LiteType::Primitive(name) => (*name).to_string(),
            LiteType::Array { name } => format!("{name}[]"),
            LiteType::Tuple => "tuple".to_string(),
            LiteType::Named { name, .. } => name.clone(),
            LiteType::Function => "function".to_string(),
            LiteType::ObjectLiteral => "object".to_string(),
            LiteType::Union => "union".to_string(),
            LiteType::Unknown => "?".to_string(),
        }
    }

    /// Every variable declarator's initializer, in source order.
    fn initializers<'a>(program: &'a Program<'a>) -> Vec<&'a Expression<'a>> {
        let mut out = Vec::new();
        for statement in &program.body {
            let Statement::VariableDeclaration(declaration) = statement else {
                continue;
            };
            for declarator in &declaration.declarations {
                if let Some(init) = &declarator.init {
                    out.push(init);
                }
            }
        }
        out
    }

    /// The [`LiteType`] of every initializer, as names.
    fn initializer_types<'a>(types: &SemanticTypes<'a>, program: &'a Program<'a>) -> Vec<String> {
        initializers(program)
            .into_iter()
            .map(|init| lite_label(&types.lite_type_of(init)))
            .collect()
    }

    /// The constant every initializer folds to: `number n`, `string s` or `?`.
    fn initializer_constants<'a>(
        types: &SemanticTypes<'a>,
        program: &'a Program<'a>,
    ) -> Vec<String> {
        initializers(program)
            .into_iter()
            .map(|init| match types.const_value(init) {
                Some(ConstValue::Number(number)) => format!("number {number}"),
                Some(ConstValue::String(text)) => format!("string {text}"),
                None => "?".to_string(),
            })
            .collect()
    }

    /// The constant of every member initializer of the first `enum` in the source.
    fn enum_member_constants<'a>(
        types: &SemanticTypes<'a>,
        program: &'a Program<'a>,
    ) -> Vec<Option<ConstValue>> {
        program
            .body
            .iter()
            .find_map(|statement| match statement {
                Statement::TSEnumDeclaration(declaration) => Some(
                    declaration
                        .body
                        .members
                        .iter()
                        .map(|member| types.const_value(member.initializer.as_ref().expect("init")))
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .expect("an enum declaration")
    }

    #[test]
    fn p3_a_unary_operator_decides_the_result_kind_of_its_operand() {
        // 正侧：`+ - ~` 是 number、`!` 是 boolean、`typeof` 是 string、`void` 是 undefined ——
        // 全都由**运算符**决定，与操作数是什么无关（那是 `isValidTypeForUnaryArithmeticOperator`
        // 另外要问的事）。负侧见 [`LiteType::Unknown`]：`-unknown` 不猜。
        let allocator = Allocator::default();
        let source = "const a = -1;\nconst b = +\"s\";\nconst c = !0;\nconst d = typeof 1;\nconst e = void 0;\nconst f = ~2;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            initializer_types(&types, &parsed.program),
            [
                "number",
                "number",
                "boolean",
                "string",
                "undefined",
                "number"
            ],
            "the operator, not the operand, decides the kind"
        );
    }

    #[test]
    fn p3_a_binary_operator_decides_the_result_kind() {
        let allocator = Allocator::default();
        let source = "const a = 1 + 2;\nconst b = \"x\" + 1;\nconst c = 1 < 2;\nconst d = 2 * 3;\nconst e = 1 instanceof Object;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            initializer_types(&types, &parsed.program),
            ["number", "string", "boolean", "number", "boolean"],
            "`+` concatenates as soon as one side is a string; the rest are arithmetic or boolean"
        );
    }

    #[test]
    fn p3_a_symbol_inherits_the_literal_kind_of_its_initializer() {
        // `let n = 1; -n` 是最常见的合法写法：`n` 没有类型标注，`10605055` 只能靠这条推导
        // 才不误报。
        let allocator = Allocator::default();
        let source = "const n = -1;\nconst m = n;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            initializer_types(&types, &parsed.program),
            ["number", "number"],
            "`const n = -1` reads back as a number, and `const m = n` follows it"
        );
        // 负侧：一个没有标注、也没有字面量初值的名字仍然是 `Unknown`。
        let untyped = "let value;\nconst copy = value;\n";
        let parsed = build(&allocator, untyped);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            initializer_types(&types, &parsed.program),
            ["?"],
            "nothing says what `value` is"
        );
    }

    #[test]
    fn p3_constant_folding_reads_the_value_an_initializer_names() {
        let allocator = Allocator::default();
        let source = "const a = 7;\nconst b = \"x\";\nconst c = 1 + 2 * 3;\nconst d = `t`;\nconst e = -(4);\nconst f = \"a\" + 1;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            initializer_constants(&types, &parsed.program),
            [
                "number 7",
                "string x",
                "number 7",
                "string t",
                "number -4",
                "string a1"
            ],
            "literals fold, arithmetic folds, and `+` with a string concatenates"
        );
    }

    #[test]
    fn p3_constant_folding_answers_nothing_it_cannot_value() {
        let allocator = Allocator::default();
        let source = "let flag = true;\nconst b = compute();\nconst c = obj.x;\nconst d = 1 < 2;\nconst e = flag;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            initializer_constants(&types, &parsed.program),
            ["?", "?", "?", "?", "?"],
            "a boolean, a call, a member read, a comparison and a `let` carry no constant"
        );
    }

    #[test]
    fn p3_constant_folding_follows_const_locals_and_enum_members() {
        let allocator = Allocator::default();
        let source = "const base = 2;\nenum E {\n  A = base * 3,\n  B = A + 1,\n}\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            enum_member_constants(&types, &parsed.program),
            [Some(ConstValue::Number(6.0)), Some(ConstValue::Number(7.0))],
            "`A = base * 3` reads the const local; `B = A + 1` reads the sibling member"
        );
    }

    #[test]
    fn p3_a_self_referential_enum_answers_nothing_instead_of_looping() {
        // 递归有界：答不出来就是 `None`，不是栈溢出。
        let allocator = Allocator::default();
        let source = "enum E {\n  A = B,\n  B = A,\n}\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            enum_member_constants(&types, &parsed.program),
            [None, None],
            "the fold stops rather than chasing itself"
        );
    }

    #[test]
    fn p3_an_integer_constant_is_what_the_tilde_operator_asks_about() {
        let allocator = Allocator::default();
        let source = "const a = 1.5;\nconst b = 1;\nconst c = \"s\";\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let integers: Vec<bool> = initializers(&parsed.program)
            .into_iter()
            .map(|init| types.is_integer_constant(init))
            .collect();
        assert_eq!(
            integers,
            [false, true, false],
            "`~1.5` is refused by `isIntegerConstantValue2`, `~1` is not, and a string is no number"
        );
    }

    #[test]
    fn p3_a_constant_expression_is_a_structural_question() {
        let allocator = Allocator::default();
        let source = "const base = 2;\nconst a = 1;\nconst b = \"s\";\nconst c = -base;\nconst d = 1 + 2;\nconst e = 1 > 2 ? 1 : 2;\nconst f = compute();\nconst g = `t`;\nconst h = [1];\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let constant: Vec<bool> = initializers(&parsed.program)
            .into_iter()
            .map(|init| types.constant_expression(init))
            .collect();
        assert_eq!(
            constant,
            [true, true, true, true, true, true, false, false, false],
            "literals, unary/binary/conditional over constants and a `const` name are constant \
             expressions; a call, a template and an array literal are not"
        );
    }

    /// The symbol a name binds to at file scope, for the P5 tests.
    fn symbol_named(types: &SemanticTypes<'_>, name: &str) -> SymbolId {
        types
            .scoping()
            .symbol_ids()
            .find(|symbol| types.symbol_name(*symbol) == name)
            .unwrap_or_else(|| panic!("no symbol named {name}"))
    }

    #[test]
    fn p5_a_class_extends_chain_is_walked_to_its_end() {
        let allocator = Allocator::default();
        let source = "class Error {}\nclass BaseError extends Error {}\nclass MyError extends BaseError {}\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let base = symbol_named(&types, "BaseError");
        let mine = symbol_named(&types, "MyError");
        assert_eq!(
            types.ancestor_names(mine),
            ["MyError", "BaseError", "Error"],
            "the closure is transitive and starts at the type itself"
        );
        assert!(types.is_subtype(mine, "Error"), "two hops still derive");
        assert!(types.derives_from_any(mine, &["BaseError", "Unrelated"]));
        assert!(
            !types.is_subtype(base, "MyError"),
            "the edge points one way only"
        );
        let bases = types.base_types(mine);
        assert_eq!(bases.len(), 1);
        assert_eq!(bases[0].name, "BaseError");
        assert_eq!(bases[0].kind, HeritageKind::Extends);
        assert_eq!(bases[0].symbol, Some(base));
    }

    #[test]
    fn p5_a_name_that_does_not_bind_here_is_still_compared_by_text() {
        // `Error` is an SDK name: nothing in this file declares it, so the edge carries no symbol
        // — and the reference compares exactly that case by text (`isStdErrorType`).
        let allocator = Allocator::default();
        let source = "class MyError extends Error {}\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let mine = symbol_named(&types, "MyError");
        let bases = types.base_types(mine);
        assert_eq!(bases[0].name, "Error");
        assert_eq!(bases[0].symbol, None);
        assert!(types.is_subtype(mine, "Error"));
        assert!(!types.is_subtype(mine, "TypeError"));
    }

    #[test]
    fn p5_an_implements_clause_is_an_edge_too() {
        // `isOrDerivedFrom` walks every `heritageClause`, `implements` included.
        let allocator = Allocator::default();
        let source =
            "interface Sized { n: number; }\nclass Round implements Sized { n: number = 1; }\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let round = symbol_named(&types, "Round");
        assert!(types.is_subtype(round, "Sized"));
        assert_eq!(types.base_types(round)[0].kind, HeritageKind::Implements);
    }

    #[test]
    fn p5_an_interface_extends_its_parents() {
        let allocator = Allocator::default();
        let source = "interface Root { a: number; }\ninterface Parent extends Root { b: number; }\ninterface Child extends Parent { c: number; }\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let child = symbol_named(&types, "Child");
        assert_eq!(types.ancestor_names(child), ["Child", "Parent", "Root"]);
        assert!(types.is_subtype(child, "Root"));
    }

    #[test]
    fn p5_the_declaration_graph_holds_members_and_edges() {
        let allocator = Allocator::default();
        let source =
            "class Size { w: number = 0; }\nclass MySize extends Size { h: number = 0; }\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let mine = symbol_named(&types, "MySize");
        let graph = types
            .declaration_graph(mine)
            .expect("a class is a graph node");
        assert_eq!(graph.name, "MySize");
        assert_eq!(graph.symbol, mine);
        let names: Vec<&str> = graph.members.iter().map(|member| member.name).collect();
        assert_eq!(names, ["h"], "the node's own members, not its parents'");
        assert_eq!(graph.bases.len(), 1);
        assert_eq!(graph.bases[0].name, "Size");
        // A parent's member is reachable through the chain — `findPropertyInBaseTypes`.
        assert!(matches!(
            types.member_lite(mine, "w"),
            Some(LiteType::Primitive("number"))
        ));
        assert!(matches!(
            types.member_lite(mine, "h"),
            Some(LiteType::Primitive("number"))
        ));
        assert!(types.member_lite(mine, "missing").is_none());
    }

    #[test]
    fn p5_a_nested_member_type_is_reached_one_hop_at_a_time() {
        // The reading the `@SyncMonitor('a.b.c')` drill-down needs: the previous segment's
        // declared type, then that type's own member table.
        let allocator = Allocator::default();
        let source = "class Inner { size: number = 0; }\nclass Base { inner: Inner = new Inner(); }\nclass Outer extends Base {}\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let outer = symbol_named(&types, "Outer");
        let Some(LiteType::Named {
            symbol: Some(inner),
            ..
        }) = types.member_lite(outer, "inner")
        else {
            panic!("`inner`'s declared type is the class `Inner`");
        };
        assert!(matches!(
            types.member_lite(inner, "size"),
            Some(LiteType::Primitive("number"))
        ));
        assert!(types.member_lite(inner, "inner").is_none());
    }

    // ── B1: the built-in symbol, the member flags, the fully-qualified name ─────────────────

    /// Every `a.b = rhs` statement in the file, as `(b, base, rhs)`.
    fn member_assignments<'a>(
        program: &'a Program<'a>,
    ) -> Vec<(&'a str, &'a Expression<'a>, &'a Expression<'a>)> {
        let mut out = Vec::new();
        for statement in &program.body {
            let Statement::ExpressionStatement(statement) = statement else {
                continue;
            };
            let Expression::AssignmentExpression(assignment) = &statement.expression else {
                continue;
            };
            let AssignmentTarget::StaticMemberExpression(member) = &assignment.left else {
                continue;
            };
            out.push((
                member.property.name.as_str(),
                &member.object,
                &assignment.right,
            ));
        }
        out
    }

    /// The base of the first `a.b(…)` call in the file.
    fn call_base<'a>(program: &'a Program<'a>) -> &'a Expression<'a> {
        for statement in &program.body {
            let Statement::ExpressionStatement(statement) = statement else {
                continue;
            };
            let Expression::CallExpression(call) = &statement.expression else {
                continue;
            };
            let Expression::StaticMemberExpression(member) = &call.callee else {
                continue;
            };
            return &member.object;
        }
        panic!("no `a.b(…)` call")
    }

    /// The first reference to `name`, from the node table the rulings read.
    fn reference_named<'a>(types: &SemanticTypes<'a>, name: &str) -> &'a IdentifierReference<'a> {
        types
            .nodes()
            .iter()
            .find_map(|node| match node.kind() {
                AstKind::IdentifierReference(ident) if ident.name.as_str() == name => Some(ident),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no reference to {name}"))
    }

    #[test]
    fn b1_global_this_is_the_built_in_symbol_and_a_binding_is_not() {
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "function touch(): void {\n  globalThis.anything = 1;\n}\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        let reference = reference_named(&types, "globalThis");
        assert_eq!(
            types.builtin_symbol(reference),
            Some(BuiltinSymbol::GlobalThis),
            "an unbound `globalThis` is the symbol the runtime installs"
        );
        assert!(
            types.is_member_access_base(reference),
            "`globalThis.anything` reads the module object as a value"
        );
        assert_eq!(types.symbol_of(reference), None, "no declaration binds it");

        // A local binding of the same name is somebody's variable, not the built-in symbol.
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "const globalThis = 1;\nfunction touch(): void {\n  globalThis.anything = 1;\n}\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        let reference = reference_named(&types, "globalThis");
        assert!(types.symbol_of(reference).is_some());
        assert_eq!(types.builtin_symbol(reference), None);

        // The bare name is not a member access base.
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "function read(): number {\n  const anyValue = globalThis;\n  return 1;\n}\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        assert!(!types.is_member_access_base(reference_named(&types, "globalThis")));
    }

    #[test]
    fn b1_member_flags_follow_the_value_written() {
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "function tagged(): void {}\n\
             tagged.method = function (): void {};\n\
             tagged.number = 1;\n\
             const alias: () => void = tagged;\n\
             alias.method = function (): void {};\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        let assignments = member_assignments(&parsed.program);

        let method = assignments
            .iter()
            .find(|(name, ..)| *name == "method")
            .expect("the function-valued assignment");
        let flags = types
            .assigned_member_flags(method.1, method.2)
            .expect("a function symbol base gets a member symbol");
        assert!(flags.method, "a function-like value gives `Method`");
        assert!(
            flags.assignment,
            "the member exists only because of this assignment"
        );
        assert!(flags.is_method_assignment());

        let number = assignments
            .iter()
            .find(|(name, ..)| *name == "number")
            .expect("the number-valued assignment");
        let flags = types
            .assigned_member_flags(number.1, number.2)
            .expect("the binder creates the member for a function-symbol base");
        assert!(!flags.method, "a number gives `Property`, not `Method`");
        assert!(!flags.is_method_assignment());
    }

    #[test]
    fn b1_a_base_that_is_not_a_function_symbol_has_no_member() {
        // `isFunctionSymbol` is a *declaration* test, not a type test: the initializer here is a
        // name, so the binder creates no member and the reference's `tsLhsSymbol` is undefined.
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "function target(): void {}\n\
             const alias: () => void = target;\n\
             alias.x = function (): void {};\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        let assignments = member_assignments(&parsed.program);
        let (_, base, rhs) = assignments[0];
        assert!(types.assigned_member_flags(base, rhs).is_none());
        assert!(
            types.is_function_like(rhs),
            "the value is not the missing bit"
        );

        // A class instance is not an expando symbol either.
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "class Box {}\nconst box = new Box();\nbox.x = function (): void {};\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        let assignments = member_assignments(&parsed.program);
        let (_, base, rhs) = assignments[0];
        assert!(types.assigned_member_flags(base, rhs).is_none());
    }

    #[test]
    fn b1_the_fully_qualified_name_names_the_declaring_type() {
        // A function declaration: the member comes from the lib's `Function` interface.
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "function plain(): number {\n  return 1;\n}\nplain.bind(null);\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            types.member_fully_qualified_name(call_base(&parsed.program), "bind"),
            Some("Function.bind".to_string())
        );

        // The global object itself, unbound.
        let allocator = Allocator::default();
        let parsed = build(&allocator, "Function.bind(null);\n");
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            types.member_fully_qualified_name(call_base(&parsed.program), "bind"),
            Some("Function.bind".to_string())
        );

        // A class that declares its own `bind`: the owner is the class, not the interface.
        let allocator = Allocator::default();
        let parsed = build(
            &allocator,
            "class Host {\n  bind(): void {}\n}\nconst host = new Host();\nhost.bind();\n",
        );
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            types.member_fully_qualified_name(call_base(&parsed.program), "bind"),
            Some("Host.bind".to_string())
        );

        // A base whose type the source does not spell stays unknown.
        let allocator = Allocator::default();
        let parsed = build(&allocator, "const box = { bind: 1 };\nbox.bind();\n");
        let types = SemanticTypes::new(&parsed.program);
        assert_eq!(
            types.member_fully_qualified_name(call_base(&parsed.program), "bind"),
            None
        );
    }

    #[test]
    fn p5_an_alias_is_followed_exactly_one_hop() {
        let allocator = Allocator::default();
        let source = "class Size {}\ntype SizeAlias = Size;\n";
        let parsed = build(&allocator, source);
        let types = SemanticTypes::new(&parsed.program);
        let alias = symbol_named(&types, "SizeAlias");
        let target = types
            .alias_type(alias)
            .expect("the alias's right-hand side");
        assert!(matches!(
            types.type_lite(target),
            LiteType::Named { ref name, .. } if name == "Size"
        ));
        assert!(
            types.alias_type(symbol_named(&types, "Size")).is_none(),
            "a class is not an alias"
        );
    }
}
