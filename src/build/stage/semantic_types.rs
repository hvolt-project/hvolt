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
#[derive(Clone)]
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
    /// `ets_checker::early_diagnostics` makes for `10605173` / `10605174`.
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

// ─────────────────────────────────────────────────────────────────────────────
// S8 — the typed-AST base for `LiteType`
// ─────────────────────────────────────────────────────────────────────────────
//
// `TYPED-AST-DESIGN` §4.3 fixes `LiteType` as "annotation → 8 variants": a pure
// function whose output must be **identical, variant for variant**, when the input
// moves off `oxc`'s AST. So S8 does not change the enum, the decision table or any
// caller — it adds a second base beside the first one, and a gate that holds the
// two to the same answers (`src/syntax/query/lite.rs`, `mod tests`).
//
// The old base, unchanged and still the production path:
//
// * `SemanticTypes::lite_type_of(&oxc Expression)` — an expression's literal kind;
// * `SemanticTypes::type_lite(&oxc TSType)` — a type node's name / shape;
// * `SemanticTypes::symbol_type(SymbolId)` — a symbol's declared type.
//
// The new base, [`TypedLiteTypes`], answers the same three questions from
// `crate::syntax` and nothing else: the same text in, the same eight variants out,
// keyed by byte range instead of by AST node.
//
// **The one field that cannot cross.** `LiteType::Named { symbol }` holds an
// `oxc_semantic::SymbolId`. A base with no `oxc` semantic model cannot mint one, so
// the typed base fills it with `None` and answers the binding question with the
// declaring node's span ([`TypedLiteTypes::binding_of`]). That is not a loss for
// any consumer: `arkts_linter` reads `symbol` in exactly two ways — "is this name
// bound in this file" and, when it is, "hand me that declaration" — and both are
// answered by a span. The parity gate compares the two spellings (bound-ness plus
// the declaration span behind it), which is why it can be a per-span diff of
// `(variant, name, args, bound, declaration span)`.

#[cfg(feature = "syntax")]
pub(crate) struct TypedLiteTypes<'a> {
    inner: crate::syntax::query::lite::LiteTypes<'a>,
}

#[cfg(feature = "syntax")]
impl<'a> TypedLiteTypes<'a> {
    /// Read one file the way `SemanticTypes::new` reads one program: the input is
    /// the same text (`ets_checker::parser_view`'s output on the checker path), so
    /// an offset means the same thing on both sides.
    pub(crate) fn new(source: &'a str) -> Result<TypedLiteTypes<'a>, String> {
        Ok(TypedLiteTypes {
            inner: crate::syntax::query::lite::LiteTypes::new(source)?,
        })
    }

    /// `lite_type_of`: what the source says an expression's type is.
    pub(crate) fn lite_type_of(&self, span: Span) -> Option<LiteType<'a>> {
        self.inner
            .lite_type_of((span.start as usize, span.end as usize))
            .map(|answer| answer.lite)
    }

    /// `type_lite`: what the source says a type node is.
    pub(crate) fn type_lite(&self, span: Span) -> Option<LiteType<'a>> {
        self.inner
            .type_lite((span.start as usize, span.end as usize))
            .map(|answer| answer.lite)
    }

    /// `symbol_type`: what a declaration was declared with, asked by the span of
    /// the declaring node (the span `symbol_declaration` hands back on the `oxc`
    /// side).
    pub(crate) fn symbol_type(&self, declaration: Span) -> Option<LiteType<'a>> {
        self.inner
            .symbol_type((declaration.start as usize, declaration.end as usize))
            .map(|answer| answer.lite)
    }

    /// The declaration a name occurrence resolves to — the answer the `oxc` base
    /// spells as `LiteType::Named { symbol: Some(id) }`.
    pub(crate) fn binding_of(&self, span: Span) -> Option<Span> {
        self.inner
            .binding_of((span.start as usize, span.end as usize))
            .map(|(start, end)| Span::new(start as u32, end as u32))
    }

    /// The declaration the answer to `lite_type_of` / `type_lite` binds to, when it
    /// binds one.
    pub(crate) fn bound_declaration(&self, span: Span) -> Option<Span> {
        let key = (span.start as usize, span.end as usize);
        let answer = self
            .inner
            .type_lite(key)
            .or_else(|| self.inner.lite_type_of(key))?;
        answer
            .binding
            .map(|(start, end)| Span::new(start as u32, end as u32))
    }

    /// `(declarations, identifier occurrences)` — the census the report quotes.
    pub(crate) fn census(&self) -> (usize, usize) {
        self.inner.census()
    }
}

/// The comparable half of a [`LiteType`]: the eight variants, their payload, and
/// whether the name is bound in this file.
///
/// `LiteType` itself has no `PartialEq` (one of its fields is an `oxc` handle), and
/// the S8 gate needs to compare two answers produced by two different bases. This
/// projection is that comparison, in one place, so the gate cannot quietly compare
/// fewer things than the enum carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiteKey {
    pub(crate) variant: &'static str,
    /// The name a `Primitive` / `Array` / `Named` carries.
    pub(crate) name: Option<String>,
    /// The type-argument count of a `Named`.
    pub(crate) args: usize,
    /// Whether `Named` carries a symbol (`LiteType::Named { symbol: Some(_) }`).
    pub(crate) bound: bool,
}

/// [`LiteKey`] of one answer.
pub(crate) fn lite_key(lite: &LiteType<'_>) -> LiteKey {
    let mut key = LiteKey {
        variant: "Unknown",
        name: None,
        args: 0,
        bound: false,
    };
    match lite {
        LiteType::Primitive(name) => {
            key.variant = "Primitive";
            key.name = Some((*name).to_owned());
        }
        LiteType::Array { name } => {
            key.variant = "Array";
            key.name = Some((*name).to_owned());
        }
        LiteType::Tuple => key.variant = "Tuple",
        LiteType::Named { name, args, symbol } => {
            key.variant = "Named";
            key.name = Some(name.clone());
            key.args = *args;
            key.bound = symbol.is_some();
        }
        LiteType::Function => key.variant = "Function",
        LiteType::ObjectLiteral => key.variant = "ObjectLiteral",
        LiteType::Union => key.variant = "Union",
        LiteType::Unknown => key.variant = "Unknown",
    }
    key
}

impl<'a> SemanticTypes<'a> {
    /// The span of the node that declares a symbol — the `oxc` spelling of the
    /// answer [`TypedLiteTypes::binding_of`] gives as a span. The S8 parity gate
    /// compares these two, which is what makes `LiteType::Named`'s `symbol` field
    /// (an `oxc` `SymbolId`) comparable across bases without minting fake ids.
    pub(crate) fn symbol_declaration_span(&self, symbol: SymbolId) -> Option<Span> {
        let node = self.semantic.scoping().symbol_declaration(symbol);
        Some(self.semantic.nodes().get_node(node).kind().span())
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

// ─────────────────────────────────────────────────────────────────────────────
// C6 — the stage's own span identity, and the typed arm of symbols,
// redeclarations and flags
// ─────────────────────────────────────────────────────────────────────────────
//
// The queries above speak `oxc`'s language: `SymbolId`, `NodeId`, `Span`, and a
// `SymbolFlags` word. They stay exactly as they are — they are the default arm
// and the per-span comparison this batch is judged by. Beside them this section
// adds the **stage identity**: [`SpanKey`], a byte range into the source text,
// and [`TypedSymbols`], which answers the same three questions off the typed
// tree's `Symbols` and `Declarations`.
//
// The exchange rate is one offset: an identifier's token span, a declaration
// node's content span (the facade's trim — `ast::content_span`), a scope's node
// span. Nothing here mints a `SymbolId`, and a question the typed base cannot
// answer is `None`; the arm's gaps are named and counted by the gate, never
// filled in by guessing.

#[cfg(feature = "syntax")]
use crate::syntax::query::walk::{
    walk, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
};
#[cfg(feature = "syntax")]
use std::collections::HashSet;

/// A byte range `(start, end)` into the source text — the stage's own identity
/// for a name, a declaration, and everything a symbol says about it.
pub(crate) type SpanKey = (usize, usize);

/// The [`SpanKey`] of an `oxc` span — the same source offsets.
pub(crate) fn span_key(span: Span) -> SpanKey {
    (span.start as usize, span.end as usize)
}

/// What kind of declaration answers a name — the families two bases can compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SymbolKind {
    Class,
    Interface,
    Enum,
    EnumMember,
    Function,
    Variable,
    Parameter,
    Import,
    TypeAlias,
    TypeParameter,
    Namespace,
    CatchParameter,
    /// A declaration shape neither base classifies (recorded, never guessed).
    Other,
}

impl SymbolKind {
    /// `isTypeDeclSyntaxKind2`'s four families (`Class` / `Interface` / `Enum` /
    /// `TypeAlias`).
    pub(crate) fn is_type_declaration(self) -> bool {
        matches!(
            self,
            SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::TypeAlias
        )
    }
}

/// Which base answered one occurrence.
#[cfg(feature = "syntax")]
enum ChosenBinding<'b> {
    Table(SpanKey),
    Overlay(&'b OverlayBinding),
}

/// One declaration of a symbol, keyed by the stage identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymbolDeclaration {
    pub(crate) span: SpanKey,
    pub(crate) kind: SymbolKind,
}

/// The bits of one symbol's flags, at `oxc`'s own bit positions
/// (`oxc_syntax-0.75.1/src/symbol.rs:103-168`), so the two arms compare bit for
/// bit instead of through a second vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SymbolFlagSet(u32);

impl SymbolFlagSet {
    pub(crate) const FUNCTION_SCOPED_VARIABLE: SymbolFlagSet = SymbolFlagSet(1 << 0);
    pub(crate) const BLOCK_SCOPED_VARIABLE: SymbolFlagSet = SymbolFlagSet(1 << 1);
    pub(crate) const CONST_VARIABLE: SymbolFlagSet = SymbolFlagSet(1 << 2);
    pub(crate) const CLASS: SymbolFlagSet = SymbolFlagSet(1 << 3);
    pub(crate) const CATCH_VARIABLE: SymbolFlagSet = SymbolFlagSet(1 << 4);
    pub(crate) const FUNCTION: SymbolFlagSet = SymbolFlagSet(1 << 5);
    pub(crate) const IMPORT: SymbolFlagSet = SymbolFlagSet(1 << 6);
    pub(crate) const TYPE_IMPORT: SymbolFlagSet = SymbolFlagSet(1 << 7);
    pub(crate) const TYPE_ALIAS: SymbolFlagSet = SymbolFlagSet(1 << 8);
    pub(crate) const INTERFACE: SymbolFlagSet = SymbolFlagSet(1 << 9);
    pub(crate) const REGULAR_ENUM: SymbolFlagSet = SymbolFlagSet(1 << 10);
    pub(crate) const CONST_ENUM: SymbolFlagSet = SymbolFlagSet(1 << 11);
    pub(crate) const ENUM_MEMBER: SymbolFlagSet = SymbolFlagSet(1 << 12);
    pub(crate) const TYPE_PARAMETER: SymbolFlagSet = SymbolFlagSet(1 << 13);
    pub(crate) const NAMESPACE_MODULE: SymbolFlagSet = SymbolFlagSet(1 << 14);
    pub(crate) const VALUE_MODULE: SymbolFlagSet = SymbolFlagSet(1 << 15);
    pub(crate) const AMBIENT: SymbolFlagSet = SymbolFlagSet(1 << 16);

    const ENUM: SymbolFlagSet =
        SymbolFlagSet(SymbolFlagSet::CONST_ENUM.0 | SymbolFlagSet::REGULAR_ENUM.0);
    const VARIABLE: SymbolFlagSet = SymbolFlagSet(
        SymbolFlagSet::FUNCTION_SCOPED_VARIABLE.0 | SymbolFlagSet::BLOCK_SCOPED_VARIABLE.0,
    );
    /// `SymbolFlags::Value` (`oxc_syntax-0.75.1/src/symbol.rs:143`).
    const VALUE: SymbolFlagSet = SymbolFlagSet(
        SymbolFlagSet::VARIABLE.0
            | SymbolFlagSet::CLASS.0
            | SymbolFlagSet::FUNCTION.0
            | SymbolFlagSet::ENUM.0
            | SymbolFlagSet::ENUM_MEMBER.0
            | SymbolFlagSet::VALUE_MODULE.0,
    );
    /// `SymbolFlags::Type` (`:144`).
    const TYPE: SymbolFlagSet = SymbolFlagSet(
        SymbolFlagSet::CLASS.0
            | SymbolFlagSet::INTERFACE.0
            | SymbolFlagSet::ENUM.0
            | SymbolFlagSet::ENUM_MEMBER.0
            | SymbolFlagSet::TYPE_PARAMETER.0
            | SymbolFlagSet::TYPE_ALIAS.0,
    );
    /// `SymbolFlags::Namespace` (`:145`).
    const NAMESPACE: SymbolFlagSet = SymbolFlagSet(
        SymbolFlagSet::VALUE_MODULE.0 | SymbolFlagSet::NAMESPACE_MODULE.0 | SymbolFlagSet::ENUM.0,
    );

    pub(crate) fn union(self, other: SymbolFlagSet) -> SymbolFlagSet {
        SymbolFlagSet(self.0 | other.0)
    }

    pub(crate) fn contains(self, other: SymbolFlagSet) -> bool {
        self.0 & other.0 == other.0
    }

    pub(crate) fn intersects(self, other: SymbolFlagSet) -> bool {
        self.0 & other.0 != 0
    }

    pub(crate) fn bits(self) -> u32 {
        self.0
    }

    /// `SymbolFlags::can_be_referenced_by_type` (`:276-279`).
    pub(crate) fn can_be_referenced_by_type(self) -> bool {
        self.intersects(SymbolFlagSet::TYPE)
            || self.intersects(SymbolFlagSet::TYPE_IMPORT)
            || self.intersects(SymbolFlagSet::IMPORT)
            || self.intersects(SymbolFlagSet::NAMESPACE)
    }

    /// `SymbolFlags::can_be_referenced_by_value` — oxc spells it
    /// `is_value() = intersects(Value | Import)` (`:221-224`).
    pub(crate) fn can_be_referenced_by_value(self) -> bool {
        self.intersects(SymbolFlagSet::VALUE) || self.intersects(SymbolFlagSet::IMPORT)
    }

    /// `SymbolFlags::can_be_referenced_by_value_as_type` (`:286-289`).
    pub(crate) fn can_be_referenced_by_value_as_type(self) -> bool {
        self.intersects(SymbolFlagSet::VALUE)
            || self.intersects(SymbolFlagSet::IMPORT)
            || self.intersects(SymbolFlagSet::FUNCTION)
            || self.intersects(SymbolFlagSet::TYPE_IMPORT)
    }

    /// `flags & Class`.
    pub(crate) fn is_class(self) -> bool {
        self.contains(SymbolFlagSet::CLASS)
    }

    /// `flags & Interface`.
    pub(crate) fn is_interface(self) -> bool {
        self.contains(SymbolFlagSet::INTERFACE)
    }

    /// `isTypeSymbol2`: `Class | Interface`.
    pub(crate) fn is_class_or_interface(self) -> bool {
        self.is_class() || self.is_interface()
    }

    /// `flags & Enum` — `ConstEnum | RegularEnum`.
    pub(crate) fn is_enum(self) -> bool {
        self.intersects(SymbolFlagSet::ENUM)
    }

    /// `flags & Function`.
    pub(crate) fn is_function(self) -> bool {
        self.contains(SymbolFlagSet::FUNCTION)
    }

    /// `flags & ValueModule` — an instantiated namespace.
    pub(crate) fn is_value_module(self) -> bool {
        self.contains(SymbolFlagSet::VALUE_MODULE)
    }

    /// `flags & EnumMember`.
    pub(crate) fn is_enum_member(self) -> bool {
        self.contains(SymbolFlagSet::ENUM_MEMBER)
    }
}

/// A binding a construct makes that `Symbols` records no declaration for.
#[cfg(feature = "syntax")]
struct OverlayBinding {
    name: String,
    identity: SpanKey,
    scope: SpanKey,
    kind: SymbolKind,
    flags: SymbolFlagSet,
}

/// Info the declaration index carries that a `Symbols` record does not.
#[cfg(feature = "syntax")]
#[derive(Clone, Copy)]
struct EntryInfo {
    raw: SpanKey,
    kind: crate::syntax::ast::ItemKind,
    var_kind: Option<crate::syntax::ast::VarKind>,
    ambient: bool,
    const_enum: bool,
    instantiated: bool,
}

/// One symbol on the typed arm: what a caller on the SpanKey identity needs.
#[cfg(feature = "syntax")]
#[derive(Debug, Clone)]
pub(crate) struct TypedSymbolGroup {
    pub(crate) name: String,
    /// Declarations in source order; `declarations[0]` is the symbol's own
    /// declaration (`Scoping::symbol_declaration`'s answer).
    pub(crate) declarations: Vec<SymbolDeclaration>,
    pub(crate) flags: SymbolFlagSet,
}

/// The typed arm's answers about one file: symbols, their declaration lists and
/// their flags, keyed by [`SpanKey`] only.
///
/// The base is [`Symbols`](crate::syntax::query::symbol::Symbols) (the scope tree
/// and "which declaration answers this occurrence") plus
/// [`Declarations`](crate::syntax::query::decl::Declarations) (what a declaration
/// *is*), walked once with the C0 walker (`syntax/query/walk.rs`) for the three
/// things neither answers: a declaration node's scope, its content span (the
/// identity), and the binding shapes the scope tree records no declaration for
/// (a bare `x =>` parameter, a `catch (e)` binding, a `for (const k in …)`
/// binding, the names beside a parameter pattern's first one, a function
/// written without a body, a namespace).
#[cfg(feature = "syntax")]
pub(crate) struct TypedSymbols<'a> {
    source: &'a str,
    symbols: crate::syntax::query::symbol::Symbols,
    /// Every span a declaration is known by (raw node span and content span) →
    /// the identity (the content span).
    identity_of_span: HashMap<SpanKey, SpanKey>,
    /// Identity → the symbol it belongs to.
    group_of_identity: HashMap<SpanKey, usize>,
    /// One entry per symbol; `groups[0].declarations[0]` order is source order.
    pub(crate) groups: Vec<TypedSymbolGroup>,
    /// Bindings the scope tree does not register.
    overlay: Vec<OverlayBinding>,
    /// Reference spans the `names` query reads as a **type** position
    /// (`reference_spans(All) - reference_spans(Value)`).
    type_references: HashSet<SpanKey>,
    /// The binding shapes neither base answers, named and counted instead of
    /// silently dropped.
    unsupported: Vec<&'static str>,
}

#[cfg(feature = "syntax")]
impl<'a> TypedSymbols<'a> {
    /// Read one file. The `Err` is the typed parser's, verbatim — an unavailable
    /// tree is never an empty symbol table.
    pub(crate) fn new(source: &'a str) -> Result<TypedSymbols<'a>, String> {
        let tree =
            crate::syntax::ast::SyntaxTree::parse(source).map_err(|error| error.to_string())?;
        Self::from_tree(source, &tree)
    }

    /// The same table from an **already parsed** tree — the entry C7 uses, so one
    /// file is parsed once for both arms of every C7 query. The tree is only read.
    pub(crate) fn from_tree(
        source: &'a str,
        tree: &crate::syntax::ast::SyntaxTree,
    ) -> Result<TypedSymbols<'a>, String> {
        use crate::syntax::ast::ItemKind;
        use crate::syntax::query::decl::Declarations;
        use crate::syntax::query::symbol::Symbols;

        let symbols = Symbols::of(tree);
        let declarations = Declarations::of(tree);
        let mut entries: Vec<EntryInfo> = Vec::new();
        let mut import_type_only_specifiers: HashSet<SpanKey> = HashSet::new();
        let mut import_type_only_statements: HashSet<SpanKey> = HashSet::new();
        for entry in declarations.entries() {
            let item = entry.item();
            let ambient = item.kind() == ItemKind::AmbientDeclaration;
            let var_kind = item.variable_kind();
            let const_enum = item.is_const_enum();
            let instantiated = entry.kind() == ItemKind::Namespace && namespace_instantiated(item);
            if entry.kind() == ItemKind::Import {
                if item.is_type_only_import() {
                    import_type_only_statements.insert(entry.span());
                }
                for specifier in item.import_specifiers() {
                    if specifier.is_type_only() {
                        import_type_only_specifiers.insert(specifier.span());
                    }
                }
            }
            entries.push(EntryInfo {
                raw: entry.span(),
                kind: entry.kind(),
                var_kind,
                ambient,
                const_enum,
                instantiated,
            });
        }
        let type_references = type_reference_spans(tree);
        let tokens = symbols.occurrence_spans();
        let mut collector = SymbolCollector {
            source,
            symbols: &symbols,
            entries: &entries,
            tokens: &tokens,
            import_type_only_specifiers: &import_type_only_specifiers,
            import_type_only_statements: &import_type_only_statements,
            identity_of_span: HashMap::new(),
            records: Vec::new(),
            overlay: Vec::new(),
            unsupported: Vec::new(),
            var_stack: Vec::new(),
        };
        walk(tree, &mut collector);
        let SymbolCollector {
            identity_of_span,
            records,
            overlay,
            unsupported,
            ..
        } = collector;
        // One record per declaration node: the walk can see the same node twice
        // (a wrapper and its payload share a span); the more specific family wins.
        let mut by_identity: HashMap<(String, SpanKey), CollectedDeclaration> = HashMap::new();
        for record in records {
            match by_identity.entry((record.name.clone(), record.identity)) {
                std::collections::hash_map::Entry::Vacant(vacant) => {
                    vacant.insert(record);
                }
                std::collections::hash_map::Entry::Occupied(mut occupied) => {
                    if kind_priority(record.kind) > kind_priority(occupied.get().kind) {
                        occupied.insert(record);
                    }
                }
            }
        }
        let mut by_group: HashMap<(String, SpanKey), Vec<CollectedDeclaration>> = HashMap::new();
        for record in by_identity.into_values() {
            by_group
                .entry((record.name.clone(), record.scope))
                .or_default()
                .push(record);
        }
        let mut groups: HashMap<(String, SpanKey), TypedSymbolGroup> = HashMap::new();
        let mut identities: HashMap<SpanKey, (String, SpanKey)> = HashMap::new();
        for (key, mut records) in by_group {
            records.sort_by_key(|record| (record.identity.0, usize::MAX - record.identity.1));
            let mut flags = SymbolFlagSet::default();
            let mut declarations: Vec<SymbolDeclaration> = Vec::new();
            for record in &records {
                identities.insert(record.identity, key.clone());
                flags = flags.union(record.flags);
            }
            for record in records {
                let declaration = SymbolDeclaration {
                    span: record.identity,
                    kind: record.kind,
                };
                match declarations.last_mut() {
                    Some(last)
                        if last.span.0 == declaration.span.0
                            || (last.span.0 <= declaration.span.0
                                && declaration.span.1 <= last.span.1) =>
                    {
                        if declaration.span.1 > last.span.1 {
                            last.span.1 = declaration.span.1;
                        }
                        if kind_priority(declaration.kind) > kind_priority(last.kind) {
                            last.kind = declaration.kind;
                        }
                    }
                    _ => declarations.push(declaration),
                }
            }
            groups.insert(
                key.clone(),
                TypedSymbolGroup {
                    name: key.0,
                    declarations,
                    flags,
                },
            );
        }
        let _ = identities;
        // One node can carry two readings of the same declaration (the scope
        // tree's pattern node and the facade's parameter, say): same start means
        // one declaration, and the wider span is the one an `oxc` declaration
        // node has.
        for group in groups.values_mut() {
            group
                .declarations
                .sort_by_key(|declaration| (declaration.span.0, usize::MAX - declaration.span.1));
            let mut merged: Vec<SymbolDeclaration> = Vec::new();
            for declaration in group.declarations.drain(..) {
                match merged.last_mut() {
                    Some(last) if last.span.0 == declaration.span.0 => {
                        if declaration.span.1 > last.span.1 {
                            last.span.1 = declaration.span.1;
                        }
                        if kind_priority(declaration.kind) > kind_priority(last.kind) {
                            last.kind = declaration.kind;
                        }
                    }
                    _ => merged.push(declaration),
                }
            }
            group.declarations = merged;
        }
        let mut group_keys: Vec<((String, SpanKey), TypedSymbolGroup)> =
            groups.into_iter().collect();
        group_keys.sort_by_key(|(_, group)| {
            group
                .declarations
                .first()
                .map(|d| d.span)
                .unwrap_or((usize::MAX, 0))
        });
        let mut groups: Vec<TypedSymbolGroup> = Vec::with_capacity(group_keys.len());
        let mut group_of_identity: HashMap<SpanKey, usize> = HashMap::new();
        for (key, group) in group_keys {
            let id = groups.len();
            for declaration in &group.declarations {
                group_of_identity.insert(declaration.span, id);
            }
            for (identity, recorded) in &identities {
                if recorded == &key {
                    group_of_identity.insert(*identity, id);
                }
            }
            groups.push(group);
        }
        let mut identity_of_span = identity_of_span;
        // The overlay's parameters are declaration nodes too; their identity is
        // the span an `oxc` declaration node carries, so the comparison can find
        // it by span.
        for binding in &overlay {
            identity_of_span.insert(binding.identity, binding.identity);
            identity_of_span.insert(binding.scope, binding.scope);
        }
        Ok(TypedSymbols {
            source,
            symbols,
            identity_of_span,
            group_of_identity,
            groups,
            overlay,
            type_references,
            unsupported,
        })
    }

    /// The text the spans index into.
    pub(crate) fn source(&self) -> &'a str {
        self.source
    }

    /// The binding shapes neither base answers, named; empty for the corpus.
    pub(crate) fn unsupported(&self) -> &[&'static str] {
        &self.unsupported
    }

    /// The scope tree's own answer for one occurrence (no overlay, no space
    /// filter) — the `Symbols::resolve` step, exposed for the gate's buckets.
    pub(crate) fn table_declaration(&self, occurrence: SpanKey) -> Option<SpanKey> {
        let declaration = self.symbols.resolve(occurrence)?;
        Some(
            self.identity_of_span
                .get(&declaration.span)
                .copied()
                .unwrap_or(declaration.span),
        )
    }

    /// The declaration one occurrence binds to, when a declaration answers it —
    /// the typed arm's `symbol_of`. `None` is the unbound answer; no id is made.
    pub(crate) fn resolve(&self, occurrence: SpanKey) -> Option<SpanKey> {
        let table = self.symbols.resolve(occurrence).map(|declaration| {
            (
                self.identity_of_span
                    .get(&declaration.span)
                    .copied()
                    .unwrap_or(declaration.span),
                declaration.span,
            )
        });
        let overlay = self
            .overlay
            .iter()
            .filter(|binding| {
                binding.scope.0 <= occurrence.0
                    && occurrence.1 <= binding.scope.1
                    && self.source.get(occurrence.0..occurrence.1) == Some(binding.name.as_str())
            })
            .min_by_key(|binding| binding.scope.1 - binding.scope.0);
        let chosen: ChosenBinding = match (table, overlay) {
            (Some((identity, raw)), Some(binding)) => {
                // The overlay construct shadows only when the table's declaration
                // sits outside it; otherwise the table answers the nearer one.
                if binding.scope.0 <= raw.0 && raw.1 <= binding.scope.1 {
                    ChosenBinding::Table(identity)
                } else {
                    ChosenBinding::Overlay(binding)
                }
            }
            (Some((identity, _)), None) => ChosenBinding::Table(identity),
            (None, Some(binding)) => ChosenBinding::Overlay(binding),
            (None, None) => return None,
        };
        let in_type_position = self.type_references.contains(&occurrence);
        match chosen {
            ChosenBinding::Table(identity) => {
                let group = self.group(identity)?;
                let allowed = if in_type_position {
                    group.flags.can_be_referenced_by_type()
                        || group.flags.can_be_referenced_by_value_as_type()
                } else {
                    group.flags.can_be_referenced_by_value()
                };
                if !allowed {
                    return None;
                }
                group
                    .declarations
                    .first()
                    .map(|declaration| declaration.span)
            }
            ChosenBinding::Overlay(binding) => {
                let allowed = if in_type_position {
                    binding.flags.can_be_referenced_by_type()
                        || binding.flags.can_be_referenced_by_value_as_type()
                } else {
                    binding.flags.can_be_referenced_by_value()
                };
                if allowed {
                    Some(binding.identity)
                } else {
                    None
                }
            }
        }
    }

    /// The symbol's declaration list, asked by any span the declaration is known
    /// by (its own or a caller's). Source order; `None` when no declaration has
    /// that span.
    pub(crate) fn declarations(&self, span: SpanKey) -> Option<&[SymbolDeclaration]> {
        let identity = *self.identity_of_span.get(&span)?;
        let group = self.group(identity)?;
        Some(&group.declarations)
    }

    /// The symbol's name.
    pub(crate) fn symbol_name(&self, span: SpanKey) -> Option<&str> {
        let identity = *self.identity_of_span.get(&span)?;
        Some(self.group(identity)?.name.as_str())
    }

    /// The symbol's flags.
    pub(crate) fn flags(&self, span: SpanKey) -> Option<SymbolFlagSet> {
        let identity = *self.identity_of_span.get(&span)?;
        Some(self.group(identity)?.flags)
    }

    /// The symbol a declaration span declares — `symbol_of_declaration`, with the
    /// symbol's own declaration as the answer.
    pub(crate) fn symbol_of_declaration(&self, span: SpanKey) -> Option<SpanKey> {
        let identity = *self.identity_of_span.get(&span)?;
        self.group(identity)?
            .declarations
            .first()
            .map(|declaration| declaration.span)
    }

    /// How many declarations answer one symbol (the gate's census).
    pub(crate) fn declaration_count(&self, span: SpanKey) -> usize {
        self.declarations(span).map(|list| list.len()).unwrap_or(0)
    }

    /// Whether a symbol carries a flag.
    pub(crate) fn has_flag(&self, span: SpanKey, flag: SymbolFlagSet) -> bool {
        self.flags(span).is_some_and(|flags| flags.contains(flag))
    }

    /// `flags & Class`.
    pub(crate) fn is_class(&self, span: SpanKey) -> bool {
        self.flags(span).is_some_and(SymbolFlagSet::is_class)
    }

    /// `flags & Interface`.
    pub(crate) fn is_interface(&self, span: SpanKey) -> bool {
        self.flags(span).is_some_and(SymbolFlagSet::is_interface)
    }

    /// `isTypeSymbol2`: `Class | Interface`.
    pub(crate) fn is_class_or_interface(&self, span: SpanKey) -> bool {
        self.flags(span)
            .is_some_and(SymbolFlagSet::is_class_or_interface)
    }

    /// `flags & Enum`.
    pub(crate) fn is_enum(&self, span: SpanKey) -> bool {
        self.flags(span).is_some_and(SymbolFlagSet::is_enum)
    }

    /// `flags & Function`.
    pub(crate) fn is_function(&self, span: SpanKey) -> bool {
        self.flags(span).is_some_and(SymbolFlagSet::is_function)
    }

    /// `flags & ValueModule`.
    pub(crate) fn is_value_module(&self, span: SpanKey) -> bool {
        self.flags(span).is_some_and(SymbolFlagSet::is_value_module)
    }

    /// `flags & EnumMember`.
    pub(crate) fn is_enum_member(&self, span: SpanKey) -> bool {
        self.flags(span).is_some_and(SymbolFlagSet::is_enum_member)
    }

    /// The built-in module object `globalThis`, read the way the `oxc` arm reads
    /// it: a name this file does not bind (`symbol_of` is `None`) and the one
    /// spelling the reference's third conjunct tests.
    pub(crate) fn builtin_symbol(&self, occurrence: SpanKey) -> Option<BuiltinSymbol> {
        if self.symbols.resolve(occurrence).is_some() {
            return None;
        }
        let text = self.source.get(occurrence.0..occurrence.1)?;
        if text == BuiltinSymbol::GLOBAL_THIS {
            Some(BuiltinSymbol::GlobalThis)
        } else {
            None
        }
    }

    fn group(&self, identity: SpanKey) -> Option<&TypedSymbolGroup> {
        let id = *self.group_of_identity.get(&identity)?;
        self.groups.get(id)
    }
}

/// Which family wins when one node span carries two readings (a wrapper and its
/// payload): the more specific declaration kind.
#[cfg(feature = "syntax")]
fn kind_priority(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Parameter => 4,
        SymbolKind::CatchParameter => 3,
        SymbolKind::TypeParameter => 3,
        SymbolKind::EnumMember => 2,
        SymbolKind::Variable => 1,
        SymbolKind::TypeAlias => 1,
        _ => 0,
    }
}

/// `reference_spans(All)` minus `reference_spans(Value)` — the type positions.
#[cfg(feature = "syntax")]
fn type_reference_spans(tree: &crate::syntax::ast::SyntaxTree) -> HashSet<SpanKey> {
    use crate::syntax::query::names::{reference_spans, NamesMode};
    let mut all: HashSet<SpanKey> = reference_spans(tree, NamesMode::All)
        .into_iter()
        .map(|(span, _)| span)
        .collect();
    for (span, _) in reference_spans(tree, NamesMode::Value) {
        all.remove(&span);
    }
    all
}

/// `true` when a namespace's body makes it an instantiated (value) module — the
/// answer `get_module_instance_state` gives `TSModuleDeclaration`
/// (`oxc_semantic-0.75.1/src/binder.rs:448-500`): interfaces, type aliases and
/// imports do not instantiate it, a `const enum` alone does not either, and
/// everything else does.
#[cfg(feature = "syntax")]
fn namespace_instantiated(item: &crate::syntax::ast::Item) -> bool {
    item.block_items()
        .any(|child| declaration_instantiates(&child))
}

#[cfg(feature = "syntax")]
fn declaration_instantiates(item: &crate::syntax::ast::Item) -> bool {
    use crate::syntax::ast::ItemKind;
    match item.kind() {
        ItemKind::Interface | ItemKind::TypeAlias | ItemKind::Import => false,
        ItemKind::Enum => !item.is_const_enum(),
        ItemKind::Namespace => namespace_instantiated(item),
        ItemKind::Export | ItemKind::AmbientDeclaration => item
            .declaration()
            .is_some_and(|inner| declaration_instantiates(&inner)),
        _ => true,
    }
}

/// One walk collecting the typed symbol table's SpanKey view.
#[cfg(feature = "syntax")]
struct SymbolCollector<'s, 'a> {
    source: &'a str,
    symbols: &'s crate::syntax::query::symbol::Symbols,
    entries: &'s [EntryInfo],
    tokens: &'s [SpanKey],
    import_type_only_specifiers: &'s HashSet<SpanKey>,
    import_type_only_statements: &'s HashSet<SpanKey>,
    identity_of_span: HashMap<SpanKey, SpanKey>,
    records: Vec<CollectedDeclaration>,
    overlay: Vec<OverlayBinding>,
    unsupported: Vec<&'static str>,
    /// Variable declarations being walked right now, innermost last: the
    /// keyword (`let` / `const` / `var`) a declarator's symbol inherits, and the
    /// `declare` wrapper's ambient bit.
    var_stack: Vec<(crate::syntax::ast::VarKind, bool)>,
}

/// One declaration the walk found, before the group pass.
#[cfg(feature = "syntax")]
struct CollectedDeclaration {
    name: String,
    identity: SpanKey,
    scope: SpanKey,
    kind: SymbolKind,
    flags: SymbolFlagSet,
}

#[cfg(feature = "syntax")]
impl SymbolCollector<'_, '_> {
    fn root(&self, stack: &WalkStack<'_>) -> SpanKey {
        stack
            .frames()
            .first()
            .map(|frame| frame.node().span())
            .unwrap_or((0, self.source.len()))
    }

    /// The scope a declaration is bound in. `hoisted` asks for the nearest
    /// function-like (or program) scope, which is where `var` goes.
    fn scope_key(&self, stack: &WalkStack<'_>, hoisted: bool) -> SpanKey {
        let root = self.root(stack);
        let mut scope = root;
        let mut function_scope = root;
        for frame in stack.frames().iter().rev() {
            let Some(kind) = frame.container() else {
                continue;
            };
            if !is_scope_container(kind) {
                continue;
            }
            if scope == root {
                scope = frame.node().span();
            }
            if function_scope == root
                && (matches!(kind, ContainerKind::Program)
                    || kind.is_function_like()
                    || kind == ContainerKind::Namespace)
            {
                function_scope = frame.node().span();
            }
        }
        if hoisted {
            function_scope
        } else {
            scope
        }
    }

    /// The narrowest entry that contains `raw`, when one does.
    fn entry_for(&self, raw: SpanKey) -> Option<&EntryInfo> {
        let mut best: Option<&EntryInfo> = None;
        for entry in self.entries {
            if entry.raw.0 <= raw.0 && raw.1 <= entry.raw.1 {
                let narrower = best
                    .is_none_or(|best| (entry.raw.1 - entry.raw.0) <= (best.raw.1 - best.raw.0));
                if narrower {
                    best = Some(entry);
                }
            }
        }
        best
    }

    /// A declaration's identity. `oxc`'s declaration node for a `declare`d
    /// declaration *is* the ambient declaration (its span includes `declare`), so
    /// the identity is the wrapper's content span when the declaration sits
    /// directly inside one.
    fn identity_for(
        &self,
        stack: &WalkStack<'_>,
        raw: SpanKey,
        content: SpanKey,
        kind: SymbolKind,
    ) -> SpanKey {
        let wrapped = matches!(
            kind,
            SymbolKind::Class
                | SymbolKind::Function
                | SymbolKind::Interface
                | SymbolKind::Enum
                | SymbolKind::TypeAlias
                | SymbolKind::Namespace
        );
        if !wrapped {
            return content;
        }
        for frame in stack.frames().iter().rev() {
            if frame
                .node()
                .item()
                .is_some_and(|item| item.kind() == crate::syntax::ast::ItemKind::AmbientDeclaration)
            {
                let ambient = frame.node().content_span();
                // `declare global { … }` wraps a whole block, not this
                // declaration: only the wrapper of *this* node widens it.
                if ambient.1 == raw.1 {
                    return ambient;
                }
                break;
            }
        }
        content
    }

    /// The `catch (e: T)` binding's span: the name token through the closing
    /// `)` — what `oxc`'s `CatchParameter` node covers, annotation included.
    fn catch_parameter_span(&self, range: SpanKey, name: &str) -> Option<SpanKey> {
        use crate::build::lex::{tokenize, Kind};
        let text = self.source.get(range.0..range.1)?;
        let mut start = None;
        for token in tokenize(text) {
            match token.kind {
                Kind::Ident if start.is_none() && token.text == name => {
                    start = Some(range.0 + token.start);
                }
                Kind::Punct if start.is_some() && token.text == ")" => {
                    return Some((start?, range.0 + token.start));
                }
                _ => {}
            }
        }
        None
    }

    /// The first name token inside `range` whose spelling is `name`.
    fn token_span(&self, range: SpanKey, name: &str) -> Option<SpanKey> {
        self.tokens.iter().copied().find(|span| {
            range.0 <= span.0 && span.1 <= range.1 && self.source.get(span.0..span.1) == Some(name)
        })
    }

    fn declare(
        &mut self,
        name: String,
        identity: SpanKey,
        scope: SpanKey,
        kind: SymbolKind,
        flags: SymbolFlagSet,
    ) {
        self.records.push(CollectedDeclaration {
            name,
            identity,
            scope,
            kind,
            flags,
        });
    }

    /// The flags one declaration carries, in `oxc`'s bit vocabulary.
    fn declaration_flags(
        &self,
        kind: SymbolKind,
        raw: SpanKey,
        item: Option<&crate::syntax::ast::Item>,
    ) -> SymbolFlagSet {
        use crate::syntax::ast::VarKind;
        let entry = self.entry_for(raw);
        let ambient = item
            .is_some_and(|item| item.kind() == crate::syntax::ast::ItemKind::AmbientDeclaration)
            || entry.is_some_and(|entry| entry.ambient)
            || self.var_stack.iter().any(|(_, ambient)| *ambient);
        let ambient_flag = if ambient {
            SymbolFlagSet::AMBIENT
        } else {
            SymbolFlagSet::default()
        };
        match kind {
            SymbolKind::Class => SymbolFlagSet::CLASS.union(ambient_flag),
            SymbolKind::Interface => SymbolFlagSet::INTERFACE.union(ambient_flag),
            SymbolKind::Enum => {
                let const_enum = item.is_some_and(|item| item.is_const_enum())
                    || entry.is_some_and(|entry| entry.const_enum);
                let bit = if const_enum {
                    SymbolFlagSet::CONST_ENUM
                } else {
                    SymbolFlagSet::REGULAR_ENUM
                };
                bit.union(ambient_flag)
            }
            SymbolKind::EnumMember => SymbolFlagSet::ENUM_MEMBER,
            SymbolKind::Function => SymbolFlagSet::FUNCTION.union(ambient_flag),
            SymbolKind::Parameter => SymbolFlagSet::FUNCTION_SCOPED_VARIABLE,
            SymbolKind::Variable => {
                let var_kind = self
                    .var_stack
                    .last()
                    .map(|(kind, _)| *kind)
                    .or_else(|| entry.and_then(|entry| entry.var_kind));
                let mut flags = match var_kind {
                    Some(VarKind::Var) => SymbolFlagSet::FUNCTION_SCOPED_VARIABLE,
                    Some(VarKind::Const) | Some(VarKind::Using) => {
                        SymbolFlagSet::BLOCK_SCOPED_VARIABLE.union(SymbolFlagSet::CONST_VARIABLE)
                    }
                    Some(VarKind::Let) => SymbolFlagSet::BLOCK_SCOPED_VARIABLE,
                    None => SymbolFlagSet::FUNCTION_SCOPED_VARIABLE,
                };
                if ambient {
                    flags = flags.union(SymbolFlagSet::AMBIENT);
                }
                flags
            }
            SymbolKind::Import => {
                let type_only = self.import_type_only_specifiers.contains(&raw)
                    || self
                        .entry_for(raw)
                        .is_some_and(|entry| self.import_type_only_statements.contains(&entry.raw));
                if type_only {
                    SymbolFlagSet::TYPE_IMPORT
                } else {
                    SymbolFlagSet::IMPORT
                }
            }
            SymbolKind::TypeAlias => SymbolFlagSet::TYPE_ALIAS.union(ambient_flag),
            SymbolKind::TypeParameter => SymbolFlagSet::TYPE_PARAMETER,
            SymbolKind::Namespace => {
                let bit = if entry.is_some_and(|entry| entry.instantiated) {
                    SymbolFlagSet::VALUE_MODULE
                } else {
                    SymbolFlagSet::NAMESPACE_MODULE
                };
                bit.union(ambient_flag)
            }
            SymbolKind::CatchParameter => {
                SymbolFlagSet::FUNCTION_SCOPED_VARIABLE.union(SymbolFlagSet::CATCH_VARIABLE)
            }
            SymbolKind::Other => SymbolFlagSet::default(),
        }
    }

    /// Bind one binding a construct makes (`Symbols` records no declaration for
    /// it), keyed by the span an `oxc` declaration node carries.
    fn overlay(
        &mut self,
        name: String,
        identity: SpanKey,
        scope: SpanKey,
        kind: SymbolKind,
        flags: SymbolFlagSet,
    ) {
        if name.is_empty() || identity.0 >= identity.1 || scope.0 >= scope.1 {
            return;
        }
        self.records.push(CollectedDeclaration {
            name: name.clone(),
            identity,
            scope,
            kind,
            flags,
        });
        self.overlay.push(OverlayBinding {
            name,
            identity,
            scope,
            kind,
            flags,
        });
    }
}

#[cfg(feature = "syntax")]
fn is_scope_container(kind: ContainerKind) -> bool {
    matches!(
        kind,
        ContainerKind::Program
            | ContainerKind::Namespace
            | ContainerKind::Class
            | ContainerKind::Interface
            | ContainerKind::Enum
            | ContainerKind::Component
            | ContainerKind::Struct
            | ContainerKind::Function
            | ContainerKind::Arrow
            | ContainerKind::Method
            | ContainerKind::Constructor
            | ContainerKind::Getter
            | ContainerKind::Setter
            | ContainerKind::StaticBlock
            | ContainerKind::Block
            | ContainerKind::For
            | ContainerKind::ForInOf
            | ContainerKind::Switch
            | ContainerKind::Catch
    )
}

#[cfg(feature = "syntax")]
impl WalkVisitor for SymbolCollector<'_, '_> {
    fn enter(&mut self, node: &WalkNode, stack: &WalkStack<'_>) {
        use crate::syntax::ast::{ItemKind, StatementShape, VarKind};
        use crate::syntax::query::symbol::DeclKind;

        let raw = node.span();
        let content = node.content_span();
        if node.class() == WalkClass::Declaration {
            if let Some(item) = node.item() {
                if let Some(kind) = item.variable_kind() {
                    let ambient = item.kind() == ItemKind::AmbientDeclaration;
                    self.var_stack.push((kind, ambient));
                }
            }
        }
        if raw.0 < raw.1 {
            self.identity_of_span.insert(raw, content);
            self.identity_of_span.insert(content, content);
        }
        let hoisted = stack.frames().iter().rev().any(|frame| {
            frame
                .node()
                .item()
                .is_some_and(|item| item.kind() == ItemKind::VariableDeclaration)
        });

        // ① The declarations the scope tree records.
        if let Some(declaration) = self.symbols.declaration_at(raw) {
            let entry = self.entry_for(raw);
            let is_parameter = node.class() == WalkClass::Parameter;
            let kind = match declaration.kind {
                DeclKind::Variable if is_parameter => SymbolKind::Parameter,
                DeclKind::Variable => SymbolKind::Variable,
                DeclKind::Function => SymbolKind::Function,
                DeclKind::Class => SymbolKind::Class,
                DeclKind::Interface => SymbolKind::Interface,
                DeclKind::Enum => SymbolKind::Enum,
                DeclKind::TypeAlias if entry.is_some_and(|entry| entry.raw == raw) => {
                    SymbolKind::TypeAlias
                }
                DeclKind::TypeAlias => SymbolKind::TypeParameter,
                DeclKind::Import => SymbolKind::Import,
                DeclKind::Member => SymbolKind::EnumMember,
            };
            let flags = self.declaration_flags(kind, raw, node.item().as_ref());
            let scope = self.scope_key(stack, hoisted);
            let identity = self.identity_for(stack, raw, content, kind);
            self.declare(declaration.name.clone(), identity, scope, kind, flags);
        }

        // ② a A destructuring declarator binds every pattern name; the scope
        // tree binds the first one only, and `declaration_at` can answer one
        // per span, so the names are read off the declarators.
        if node.class() == WalkClass::Declaration {
            if let Some(item) = node.item() {
                if let Some(kind) = item.variable_kind() {
                    let hoisted = item.kind() == ItemKind::VariableDeclaration;
                    let scope = self.scope_key(stack, hoisted);
                    let ambient = item.kind() == ItemKind::AmbientDeclaration;
                    let flags =
                        self.declaration_flags(SymbolKind::Variable, raw, node.item().as_ref());
                    for declarator in item.declarators() {
                        let Some(binding) = declarator.binding() else {
                            continue;
                        };
                        let mut names: Vec<String> = Vec::new();
                        collect_binding_names(&binding, &mut names);
                        let identity = declarator.span();
                        for name in names {
                            self.overlay(
                                name,
                                identity,
                                scope,
                                SymbolKind::Variable,
                                if ambient {
                                    flags.union(SymbolFlagSet::AMBIENT)
                                } else {
                                    flags
                                },
                            );
                        }
                    }
                    let _ = kind;
                }
            }
        }
        if let Some(container) = node.container() {
            // ② The namespace name.
            if container == ContainerKind::Namespace {
                if let Some(item) = node.item() {
                    if item.kind() == ItemKind::Namespace {
                        if let Some(name) = item.name() {
                            if !item.namespace_name_is_string() {
                                let flags = self.declaration_flags(
                                    SymbolKind::Namespace,
                                    raw,
                                    node.item().as_ref(),
                                );
                                let scope = self.scope_key(stack, false);
                                let identity =
                                    self.identity_for(stack, raw, content, SymbolKind::Namespace);
                                self.declare(
                                    name.clone(),
                                    identity,
                                    scope,
                                    SymbolKind::Namespace,
                                    flags,
                                );
                                self.overlay(name, identity, scope, SymbolKind::Namespace, flags);
                            }
                        }
                    }
                }
            }
            // ② b An enum member's own symbol: `Symbols` records the `A = 1`
            // shape only, so a bare `A` is read off the member table.
            if container == ContainerKind::Enum {
                if let Some(item) = node.item() {
                    for member in item.members() {
                        if member.class_element_kind()
                            != crate::syntax::ast::ClassElementKind::EnumMember
                        {
                            continue;
                        }
                        if member.initializer().is_some() {
                            continue;
                        }
                        let (Some(name), Some((start, end))) = (member.name(), member.name_span())
                        else {
                            continue;
                        };
                        self.overlay(
                            name,
                            (start, end),
                            raw,
                            SymbolKind::EnumMember,
                            SymbolFlagSet::ENUM_MEMBER,
                        );
                    }
                }
            }
            // ③ Function-like shapes: a bodyless function's name, and the
            // parameters of a function that has a body (the scope tree binds a
            // parameter's first name; a pattern's other names and a bare `x =>`
            // are not exceptions the shape reader can tell apart from here).
            if container.is_function_like() {
                let function_scope = raw;
                let mut parameters: Vec<crate::syntax::ast::Parameter> = Vec::new();
                let mut bodyless_name: Option<String> = None;
                if let Some(member) = node.member() {
                    if member.has_block_body() {
                        parameters.extend(member.parameters());
                    }
                } else if let Some(item) = node.item() {
                    let callable =
                        matches!(item.kind(), ItemKind::Function | ItemKind::ArktsFunction);
                    if callable {
                        if item.has_block_body() {
                            parameters.extend(item.parameters());
                        } else {
                            bodyless_name = item.name();
                        }
                    }
                }
                if let Some(atom) = node.atom() {
                    if let Some(arrow) = atom.arrow_parts() {
                        for parameter in arrow.params() {
                            if let Some(binding) = parameter.binding() {
                                let mut names: Vec<String> = Vec::new();
                                collect_binding_names(&binding, &mut names);
                                for name in names {
                                    self.overlay(
                                        name,
                                        parameter.span(),
                                        function_scope,
                                        SymbolKind::Parameter,
                                        SymbolFlagSet::FUNCTION_SCOPED_VARIABLE,
                                    );
                                }
                            }
                        }
                    }
                    if let Some(function) = atom.function_parts() {
                        parameters.extend(function.parameters());
                        if let Some(name) = function.name() {
                            self.overlay(
                                name.clone(),
                                node.content_span(),
                                function_scope,
                                SymbolKind::Function,
                                SymbolFlagSet::FUNCTION,
                            );
                        }
                    }
                }
                for parameter in parameters {
                    let Some(binding) = parameter.binding() else {
                        continue;
                    };
                    let mut names: Vec<String> = Vec::new();
                    collect_binding_names(&binding, &mut names);
                    for name in names {
                        self.overlay(
                            name,
                            parameter.span(),
                            function_scope,
                            SymbolKind::Parameter,
                            SymbolFlagSet::FUNCTION_SCOPED_VARIABLE,
                        );
                    }
                }
                if let Some(name) = bodyless_name {
                    let mut flags = SymbolFlagSet::FUNCTION;
                    if stack.frames().iter().rev().any(|frame| {
                        frame
                            .node()
                            .item()
                            .is_some_and(|item| item.kind() == ItemKind::AmbientDeclaration)
                    }) {
                        flags = flags.union(SymbolFlagSet::AMBIENT);
                    }
                    let identity = self.identity_for(stack, raw, content, SymbolKind::Function);
                    self.overlay(
                        name,
                        identity,
                        self.scope_key(stack, false),
                        SymbolKind::Function,
                        flags,
                    );
                }
            }
        }

        // ④ Statement constructs: `catch (e)` and `for (const k in …)` bind a
        // name the scope tree does not record. The range is the construct's own;
        // the identity is the declaration node `oxc` has for it.
        if node.class() == WalkClass::Statement {
            let Some(item) = node.item() else {
                return;
            };
            match item.statement_shape() {
                Some(StatementShape::Try(statement)) => {
                    let Some(handler) = statement.handler() else {
                        return;
                    };
                    match handler.parameter() {
                        Some(name) => {
                            if let Some(identity) = self.catch_parameter_span(handler.span(), &name)
                            {
                                self.overlay(
                                    name,
                                    identity,
                                    handler.span(),
                                    SymbolKind::CatchParameter,
                                    SymbolFlagSet::FUNCTION_SCOPED_VARIABLE
                                        .union(SymbolFlagSet::CATCH_VARIABLE),
                                );
                            } else {
                                self.unsupported.push("catch binding without a name token");
                            }
                        }
                        None if handler.has_parameter() => {
                            self.unsupported.push("destructuring catch binding");
                        }
                        None => {}
                    }
                }
                Some(StatementShape::ForIn(statement)) => {
                    if let Some(crate::syntax::ast::ForInTarget::Binding {
                        kind,
                        name: Some(name),
                        name_span: Some(identity),
                        ..
                    }) = statement.target()
                    {
                        let flags = match kind {
                            VarKind::Var => SymbolFlagSet::FUNCTION_SCOPED_VARIABLE,
                            VarKind::Const | VarKind::Using => SymbolFlagSet::BLOCK_SCOPED_VARIABLE
                                .union(SymbolFlagSet::CONST_VARIABLE),
                            VarKind::Let => SymbolFlagSet::BLOCK_SCOPED_VARIABLE,
                        };
                        self.overlay(
                            name,
                            identity,
                            node.content_span(),
                            SymbolKind::Variable,
                            flags,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn exit(&mut self, node: &WalkNode, _stack: &WalkStack<'_>) {
        if node.class() == WalkClass::Declaration {
            if let Some(item) = node.item() {
                if item.variable_kind().is_some() {
                    self.var_stack.pop();
                }
            }
        }
    }
}

/// Collect every name one binding position introduces (`{a, b: [c]}`, `...rest`,
/// `x = 1`) — the same reader `semantic_check` uses for its construct bindings.
#[cfg(feature = "syntax")]
fn collect_binding_names(binding: &crate::syntax::ast::BindingPattern, out: &mut Vec<String>) {
    use crate::syntax::ast::BindingKind;
    match binding.kind() {
        BindingKind::Identifier { name, .. } => out.push(name.clone()),
        BindingKind::Object(object) => {
            for (_, value) in &object.properties {
                collect_binding_names(value, out);
            }
            if let Some(rest) = &object.rest {
                collect_binding_names(rest, out);
            }
        }
        BindingKind::Array(array) => {
            for element in array.elements.iter().flatten() {
                collect_binding_names(element, out);
            }
            if let Some(rest) = &array.rest {
                collect_binding_names(rest, out);
            }
        }
        BindingKind::Assignment(assignment) => collect_binding_names(&assignment.left, out),
        BindingKind::Rest { target, .. } => collect_binding_names(target, out),
        BindingKind::Expression(_) => {}
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// C6 gate — every `oxc` symbol and every reference, against the typed arm
// ─────────────────────────────────────────────────────────────────────────────
//
// One source text, two bases. The `oxc` arm is the old one, unchanged; the typed
// arm is [`TypedSymbols`]. The comparison is the batch's criterion, item by item:
//
// * **declaration kinds, order and spans** — for every `oxc` symbol its
//   declaration node spans and kinds (source order) against the typed symbol's
//   declaration list;
// * **bound / unbound** — every `IdentifierReference` `oxc` records, against
//   `TypedSymbols::resolve` on the same token span;
// * **declaration span** — for a bound reference, the symbol's own declaration
//   against the typed arm's primary declaration;
// * **flags** — the bits both bases model, bit for bit.
//
// A reference or declaration the typed base cannot answer is counted under a
// named bucket (`typed-absent`) and printed with its source text — never counted
// as agreement. The test asserts every difference bucket is zero.
#[cfg(all(test, feature = "syntax"))]
mod c6_gate {
    use super::*;
    use oxc_ast::AstKind;

    /// The bits this batch models; a symbol's flags are compared under this mask.
    const MODELED: u32 = SymbolFlagSet::FUNCTION_SCOPED_VARIABLE.0
        | SymbolFlagSet::BLOCK_SCOPED_VARIABLE.0
        | SymbolFlagSet::CONST_VARIABLE.0
        | SymbolFlagSet::CLASS.0
        | SymbolFlagSet::CATCH_VARIABLE.0
        | SymbolFlagSet::FUNCTION.0
        | SymbolFlagSet::IMPORT.0
        | SymbolFlagSet::TYPE_IMPORT.0
        | SymbolFlagSet::TYPE_ALIAS.0
        | SymbolFlagSet::INTERFACE.0
        | SymbolFlagSet::REGULAR_ENUM.0
        | SymbolFlagSet::CONST_ENUM.0
        | SymbolFlagSet::ENUM_MEMBER.0
        | SymbolFlagSet::TYPE_PARAMETER.0
        | SymbolFlagSet::NAMESPACE_MODULE.0
        | SymbolFlagSet::VALUE_MODULE.0
        | SymbolFlagSet::AMBIENT.0;

    fn corpus(extension: &str) -> Vec<std::path::PathBuf> {
        fn walk_dir(dir: &std::path::Path, extension: &str, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk_dir(&path, extension, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|found| found.to_str()) == Some(extension)
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            extension,
            &mut out,
        );
        out.sort();
        out
    }

    /// The `oxc` declaration node's family, in the stage's enum.
    fn oxc_kind(kind: AstKind<'_>) -> SymbolKind {
        match kind {
            AstKind::Class(_) => SymbolKind::Class,
            AstKind::TSInterfaceDeclaration(_) => SymbolKind::Interface,
            AstKind::TSEnumDeclaration(_) => SymbolKind::Enum,
            AstKind::TSEnumMember(_) => SymbolKind::EnumMember,
            AstKind::Function(_) => SymbolKind::Function,
            AstKind::VariableDeclarator(_) => SymbolKind::Variable,
            AstKind::FormalParameter(_) | AstKind::BindingRestElement(_) => SymbolKind::Parameter,
            AstKind::ImportSpecifier(_)
            | AstKind::ImportDefaultSpecifier(_)
            | AstKind::ImportNamespaceSpecifier(_) => SymbolKind::Import,
            AstKind::TSTypeAliasDeclaration(_) => SymbolKind::TypeAlias,
            AstKind::TSTypeParameter(_) => SymbolKind::TypeParameter,
            AstKind::TSModuleDeclaration(_) => SymbolKind::Namespace,
            AstKind::CatchParameter(_) => SymbolKind::CatchParameter,
            _ => SymbolKind::Other,
        }
    }

    /// One `oxc` symbol's SpanKey view: its declarations, in source order.
    fn oxc_declarations(types: &SemanticTypes<'_>, symbol: SymbolId) -> Vec<(SpanKey, SymbolKind)> {
        let mut nodes = vec![types.scoping().symbol_declaration(symbol)];
        for redeclaration in types.scoping().symbol_redeclarations(symbol) {
            nodes.push(redeclaration.declaration);
        }
        let mut spans: Vec<(SpanKey, SymbolKind)> = nodes
            .into_iter()
            .map(|node| {
                let kind = types.kind_of(node);
                (span_key(kind.span()), oxc_kind(kind))
            })
            .collect();
        spans.sort_by_key(|(span, _)| *span);
        spans.dedup();
        spans
    }

    fn family_label(kind: SymbolKind) -> &'static str {
        match kind {
            SymbolKind::Class => "Class",
            SymbolKind::Interface => "Interface",
            SymbolKind::Enum => "Enum",
            SymbolKind::EnumMember => "EnumMember",
            SymbolKind::Function => "Function",
            SymbolKind::Variable => "Variable",
            SymbolKind::Parameter => "Parameter",
            SymbolKind::Import => "Import",
            SymbolKind::TypeAlias => "TypeAlias",
            SymbolKind::TypeParameter => "TypeParameter",
            SymbolKind::Namespace => "Namespace",
            SymbolKind::CatchParameter => "CatchParameter",
            SymbolKind::Other => "Other",
        }
    }

    fn text_at(source: &str, span: SpanKey) -> &str {
        source.get(span.0..span.1).unwrap_or("")
    }

    #[test]
    fn c6_declarations_and_flags_agree_per_span() {
        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut symbols = 0usize;
        let mut declarations = 0usize;
        let mut absent = 0usize;
        let mut typed_unsupported = 0usize;
        let mut unsupported_samples: Vec<String> = Vec::new();
        let mut absent_shapes: std::collections::BTreeMap<String, usize> = Default::default();
        let mut absent_samples: Vec<String> = Vec::new();
        let mut extra = 0usize;
        let mut extra_samples: Vec<String> = Vec::new();
        let mut differing = 0usize;
        let mut differing_samples: Vec<String> = Vec::new();
        let mut flags_differ = 0usize;
        let mut flags_samples: Vec<String> = Vec::new();
        let mut unsupported: std::collections::BTreeMap<&'static str, usize> = Default::default();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSymbols::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !crate::syntax::ast::SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                for message in typed.unsupported() {
                    *unsupported.entry(message).or_default() += 1;
                }
                let types = SemanticTypes::new(&parsed.program);
                let mut typed_by_primary: HashMap<(String, SpanKey), usize> = HashMap::new();
                for (index, group) in typed.groups.iter().enumerate() {
                    if let Some(primary) = group.declarations.first() {
                        typed_by_primary.insert((group.name.clone(), primary.span), index);
                    }
                }
                let mut oxc_all_spans: HashSet<SpanKey> = HashSet::new();
                for symbol in types.scoping().symbol_ids() {
                    let declarations_of = oxc_declarations(&types, symbol);
                    for (span, _) in &declarations_of {
                        oxc_all_spans.insert(*span);
                    }
                    symbols += 1;
                    declarations += declarations_of.len();
                    let name = types.symbol_name(symbol).to_string();
                    let primary = declarations_of[0].0;
                    let matched = typed_by_primary
                        .get(&(name.clone(), primary))
                        .map(|index| &typed.groups[*index]);
                    let Some(group) = matched else {
                        // A mapped type's `[K in …]` parameter is a declaration
                        // `oxc` records and the typed L1 facade does not expose
                        // (its type reader answers the object, not the parameter):
                        // a named gap, counted rather than misread as agreement.
                        let node = types.scoping().symbol_declaration(symbol);
                        let mapped = matches!(types.kind_of(node), AstKind::TSTypeParameter(_))
                            && matches!(
                                types.nodes().parent_kind(node),
                                Some(AstKind::TSMappedType(_))
                            );
                        if mapped {
                            typed_unsupported += 1;
                            unsupported_samples.push(format!("{}: {}", path.display(), name));
                            continue;
                        }
                        absent += 1;
                        let label = family_label(declarations_of[0].1);
                        *absent_shapes.entry(label.to_string()).or_default() += 1;
                        if absent_samples.len() < 15 {
                            absent_samples.push(format!(
                                "{}: {} primary={:?} kind={} text={:?}",
                                path.display(),
                                name,
                                primary,
                                label,
                                text_at(&text, primary)
                            ));
                        }
                        continue;
                    };
                    // Declaration list: kinds, order, spans.
                    let mut typed_spans: Vec<(SpanKey, SymbolKind)> = group
                        .declarations
                        .iter()
                        .map(|declaration| (declaration.span, declaration.kind))
                        .collect();
                    typed_spans.sort_by_key(|(span, _)| *span);
                    if typed_spans != declarations_of {
                        differing += 1;
                        if differing_samples.len() < 15 {
                            differing_samples.push(format!(
                                "{}: {} oxc={:?} typed={:?}",
                                path.display(),
                                name,
                                declarations_of
                                    .iter()
                                    .map(|(span, kind)| (
                                        text_at(&text, *span).to_string(),
                                        family_label(*kind)
                                    ))
                                    .collect::<Vec<_>>(),
                                typed_spans
                                    .iter()
                                    .map(|(span, kind)| (
                                        text_at(&text, *span).to_string(),
                                        family_label(*kind)
                                    ))
                                    .collect::<Vec<_>>()
                            ));
                        }
                    }
                    // Flags: the bits both bases model.
                    let oxc_flags = types.scoping().symbol_flags(symbol).bits() & MODELED;
                    let typed_flags = group.flags.bits() & MODELED;
                    if oxc_flags != typed_flags {
                        flags_differ += 1;
                        if flags_samples.len() < 15 {
                            flags_samples.push(format!(
                                "{}: {} oxc={:#x} typed={:#x} kinds={:?}",
                                path.display(),
                                name,
                                oxc_flags,
                                typed_flags,
                                typed_spans
                                    .iter()
                                    .map(|(_, kind)| family_label(*kind))
                                    .collect::<Vec<_>>()
                            ));
                        }
                    }
                }
                // A typed symbol no `oxc` symbol declares is an over-report.
                for group in &typed.groups {
                    let Some(primary) = group.declarations.first() else {
                        continue;
                    };
                    if !oxc_all_spans.contains(&primary.span) {
                        // The typed identity may be the content span of a node
                        // `oxc` reports wider; report only when no `oxc`
                        // declaration span contains it.
                        let contained = oxc_all_spans
                            .iter()
                            .any(|span| span.0 <= primary.span.0 && primary.span.1 <= span.1);
                        if !contained {
                            extra += 1;
                            if extra_samples.len() < 15 {
                                extra_samples.push(format!(
                                    "{}: {} primary={:?} text={:?}",
                                    path.display(),
                                    group.name,
                                    primary.span,
                                    text_at(&text, primary.span)
                                ));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "C6-DECL total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C6-DECL symbols={symbols} declarations={declarations} typed-absent={absent} typed-unsupported={typed_unsupported} extra={extra} differing={differing} flags-differ={flags_differ}"
        );
        for sample in &unsupported_samples {
            println!("C6-DECL-UNSUPPORTED {sample}");
        }
        for (shape, count) in &absent_shapes {
            println!("C6-DECL absent {shape} = {count}");
        }
        for (message, count) in &unsupported {
            println!("C6-DECL unsupported {message} = {count}");
        }
        for sample in &absent_samples {
            println!("C6-DECL-ABSENT {sample}");
        }
        for sample in &extra_samples {
            println!("C6-DECL-EXTRA {sample}");
        }
        for sample in &differing_samples {
            println!("C6-DECL-DIFF {sample}");
        }
        for sample in &flags_samples {
            println!("C6-DECL-FLAGS {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(absent, 0, "the typed arm cannot answer {absent} symbol(s)");
        assert_eq!(extra, 0, "the typed arm invents {extra} symbol(s)");
        assert_eq!(
            differing, 0,
            "the arms differ on {differing} declaration list(s)"
        );
        assert_eq!(
            flags_differ, 0,
            "the arms differ on {flags_differ} flag word(s)"
        );
    }

    #[test]
    fn c6_references_agree_per_span() {
        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut references = 0usize;
        let mut bound_differ = 0usize;
        let mut bound_samples: Vec<String> = Vec::new();
        let mut bound_shapes: std::collections::BTreeMap<String, usize> = Default::default();
        let mut primary_differ = 0usize;
        let mut primary_samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSymbols::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                for node in types.nodes().iter() {
                    let AstKind::IdentifierReference(ident) = node.kind() else {
                        continue;
                    };
                    references += 1;
                    let occurrence = span_key(ident.span);
                    let oxc_symbol = types.symbol_of(ident);
                    let typed_primary = typed.resolve(occurrence);
                    match (oxc_symbol, typed_primary) {
                        (None, None) => {}
                        (Some(symbol), Some(primary)) => {
                            let oxc_primary = types
                                .symbol_declaration_span(symbol)
                                .map(span_key)
                                .unwrap_or(occurrence);
                            if primary != oxc_primary {
                                primary_differ += 1;
                                if primary_samples.len() < 15 {
                                    primary_samples.push(format!(
                                        "{}: {} ref={:?} oxc={:?} typed={:?}",
                                        path.display(),
                                        ident.name,
                                        occurrence,
                                        oxc_primary,
                                        primary
                                    ));
                                }
                            }
                        }
                        (oxc_bound, _typed_bound) => {
                            bound_differ += 1;
                            let shape = if oxc_bound.is_some() {
                                "oxc-only"
                            } else {
                                "typed-only"
                            };
                            let shape = format!(
                                "{shape} kind={}",
                                oxc_bound
                                    .map(|symbol| {
                                        let node = types.scoping().symbol_declaration(symbol);
                                        family_label(oxc_kind(types.kind_of(node)))
                                    })
                                    .unwrap_or("none")
                            );
                            *bound_shapes.entry(shape).or_default() += 1;
                            if bound_samples.len() < 20 {
                                bound_samples.push(format!(
                                    "{}: {} ref={:?} oxc={} typed={:?} text={:?}",
                                    path.display(),
                                    ident.name,
                                    occurrence,
                                    oxc_bound.is_some(),
                                    typed_primary,
                                    text_at(&text, occurrence)
                                ));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "C6-REF total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected}"
        );
        println!(
            "C6-REF references={references} bound-differ={bound_differ} primary-differ={primary_differ}"
        );
        for (shape, count) in &bound_shapes {
            println!("C6-REF shape {shape} = {count}");
        }
        for sample in &bound_samples {
            println!("C6-REF-BOUND {sample}");
        }
        for sample in &primary_samples {
            println!("C6-REF-PRIMARY {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            bound_differ, 0,
            "the arms disagree on {bound_differ} reference(s)"
        );
        assert_eq!(
            primary_differ, 0,
            "the arms name {primary_differ} different declaration span(s)"
        );
    }
}
// ─────────────────────────────────────────────────────────────────────────────
// C7 — the typed arm of members, heritage, constant folding and the
// declaration graph
// ─────────────────────────────────────────────────────────────────────────────
//
// C6 gave the stage an identity ([`SpanKey`]) and the typed arm of symbols. C7
// adds the four queries the rules above read off the declaration AST beside the
// symbol table, on the same identity:
//
// * **members** — a class / struct / component / interface member table with the
//   written type text ([`SemanticTypes::members`] → [`TypedSemantics::members`]);
// * **heritage** — the `extends` / `implements` entries
//   ([`SemanticTypes::heritage`] → [`TypedSemantics::heritage`]);
// * **constant folding** — the `number` / `string` an initializer folds to
//   (`getConstantValue`, `typescript.js:80830`), the whole-number question
//   (`isIntegerConstantValue2`, `:160546`) and the enum-initializer shape test
//   (`isCompileTimeExpression2`, `:160488`), from the expression's span;
// * **the declaration graph** — a class/interface's member table and outgoing
//   edges, the heritage closure, and `isOrDerivedFrom` (`:160388`), keyed by a
//   declaration span instead of a `SymbolId`.
//
// Every one of them is a reading of the typed tree through the L1 facade
// (`crate::syntax::ast`) plus the two L2 indexes C6 already rests on
// (`Symbols`, `Declarations`). Where the old arm hands out `oxc` handles
// (`NodeId`, `SymbolId`, `&TSType`), this arm hands out [`SpanKey`]s: a
// declaration is the span of its declaring node, a resolved name is the span of
// the declaration it bound to, an edge target is that same span, and `None` is
// the unanswered case (an SDK name, a shape neither base reads). Nothing here
// mints a `SymbolId`.
//
// The exchange rate is the same one C6 fixed: an identifier's token span, a
// declaration node's content span (`ast::content_span`), an expression's own
// byte range. The corpus answers of the two arms are compared per query by the
// gate at the end of this section.

#[cfg(feature = "syntax")]
use crate::syntax::ast::{
    CastOp, ClassElementKind, Expr, ExprTree, Item, ItemKind, LiteralValue, Node, PrefixOp,
    SuperClassKind, SyntaxTree, Ty, TyForm, VarKind,
};
#[cfg(feature = "syntax")]
use crate::syntax::generated::SyntaxKind;
#[cfg(feature = "syntax")]
use crate::syntax::query::decl::{Declarations, Entry};
#[cfg(feature = "syntax")]
use crate::syntax::query::symbol::{span_of, Symbols};

/// The typed arm's answers about one file: the member table, the heritage
/// entries, the constant folds and the declaration graph, all keyed by
/// [`SpanKey`].
///
/// The base is the same one [`TypedSymbols`] uses — the typed tree's scope table
/// ([`Symbols`]) and declaration index ([`Declarations`]) — plus two indexes this
/// batch needs: every expression carrier by span (the old arm is asked by an
/// `oxc` node, whose identity is its byte range) and every variable declarator's
/// keyword (`is_const_declarator` reads whether a name was declared `const`).
#[cfg(feature = "syntax")]
pub(crate) struct TypedSemantics<'a> {
    source: &'a str,
    symbols: Symbols,
    declarations: Declarations,
    /// Any span a declaration is known by (its node's raw range, its content
    /// range, and the written item's content range for `declare` / `export`
    /// wrappers) → the declaration index entry.
    entry_of_span: HashMap<SpanKey, usize>,
    /// An expression carrier's byte range → the node. Both the raw and the
    /// content range are recorded, because the two arms address a node by
    /// slightly different ranges (the grammar may absorb trailing trivia).
    expressions: HashMap<SpanKey, crate::syntax::generated::SyntaxNode>,
    /// A `VARIABLE_DECLARATOR`'s byte range → the keyword of its declaration.
    var_kind: HashMap<SpanKey, VarKind>,
    /// Every token's byte range → its kind, so a member key's spelling is read as
    /// a **token kind** (`IDENTIFIER` is the one spelling `PropertyKey::
    /// StaticIdentifier` admits), never as a text shape.
    token_kind: HashMap<SpanKey, crate::syntax::generated::SyntaxKind>,
    /// A **class expression**'s byte range → the item — `members` / `heritage`
    /// answer for a class expression in the old arm too (its `oxc` node is a
    /// `Class` like any declaration's).
    class_expressions: HashMap<SpanKey, Item>,
    /// The C6 symbol table (scope tree + flags), for the space-filtered
    /// resolution the heritage edges need: `class A extends Shape` with an
    /// interface `Shape` is unbound on the `oxc` side, and C6's `resolve` is what
    /// reproduces that here.
    typed: TypedSymbols<'a>,
    /// A decorator's name token — an `oxc` `Expression` node (a decorator is an
    /// expression there) with no typed expression node of its own: the grammar
    /// writes the name as a token of the `DECORATOR` rule, not as an `EXPRESSION`.
    decorator_names: HashSet<SpanKey>,
    /// Every restored-tree subtree's span → the fold answer, so a span the `oxc`
    /// base addresses as its own `Expression` node answers even when the typed
    /// tree has no single L0 node there (`a + 15 * 2` — the `*` tail node covers
    /// `* 2`, the restored subtree covers `15 * 2`).
    const_answers: HashMap<SpanKey, Option<ConstValue>>,
    integer_answers: HashMap<SpanKey, bool>,
    compile_answers: HashMap<SpanKey, bool>,
    /// The S8 `LiteType` reader, keyed by span — the one production-shaped
    /// reader the sendable / contextual answers use.
    lite: TypedLiteTypes<'a>,
    /// Type nodes by span, the `TYPE` carrier winning a span it shares with its
    /// own `_TYPE_HEAD`.
    type_nodes: HashMap<SpanKey, crate::syntax::generated::SyntaxNode>,
    /// Every node by its raw span (the outermost node wins a span the transparent
    /// wrappers share).
    node_at: HashMap<SpanKey, crate::syntax::generated::SyntaxNode>,
    /// Child node → parent node. An identity map, not a span map: a transparent
    /// wrapper shares its child's span, so a span key would answer a self-edge.
    parent_of: HashMap<crate::syntax::generated::SyntaxNode, crate::syntax::generated::SyntaxNode>,
    /// Declaration nodes by every span a declaration is known by (raw, content,
    /// and the `declare` wrapper's content range).
    declaration_nodes: HashMap<SpanKey, crate::syntax::generated::SyntaxNode>,
    /// Call sites by the call expression's own subtree span.
    calls: HashMap<SpanKey, SpannedCallee>,
    /// A call site → the class declaration span enclosing it (`this.m()` resolves
    /// against the enclosing class).
    call_owners: HashMap<SpanKey, Option<SpanKey>>,
    /// A call's argument list node span → the call expression's own tree span (the
    /// grammar's `CALL_EXPRESSION` node is the `(…)` tail alone).
    call_of_arguments: HashMap<SpanKey, SpanKey>,
    /// A class method signature's start offset → its node, so
    /// `declared_member_signature` can reach the `_CALL_SIGNATURE` the `oxc` arm
    /// reports as the declaration.
    member_node_start: HashMap<usize, crate::syntax::generated::SyntaxNode>,
    /// Every restored subtree's span → `getContextualType`'s answer for it, with
    /// the declaration the answer's name binds to (the old arm spells that binding
    /// as `LiteType::Named::symbol`).
    context_answers: HashMap<SpanKey, Option<(LiteType<'a>, Option<SpanKey>)>>,
    /// `extends` clauses of classes declared in imported files, the same map the
    /// old arm carries (see [`SemanticTypes::set_imported_bases`]).
    imported_bases: HashMap<String, Vec<String>>,
}

#[cfg(feature = "syntax")]
impl<'a> TypedSemantics<'a> {
    /// Read one file. `Err` is the typed parser's own message — a file the
    /// grammar cannot place has no typed answers, which is never the same thing
    /// as "no violations".
    pub(crate) fn new(source: &'a str) -> Result<TypedSemantics<'a>, String> {
        use crate::syntax::generated::{SyntaxKind, SyntaxNode};

        let tree = SyntaxTree::parse(source).map_err(|error| error.to_string())?;
        let typed = TypedSymbols::from_tree(source, &tree)?;
        let symbols = Symbols::of(&tree);
        let declarations = Declarations::of(&tree);
        let mut entry_of_span: HashMap<SpanKey, usize> = HashMap::new();
        for (index, entry) in declarations.entries().iter().enumerate() {
            for span in [
                entry.span(),
                entry.item().span(),
                entry.declaration().span(),
            ] {
                entry_of_span.entry(span).or_insert(index);
            }
        }
        let mut expressions: HashMap<SpanKey, SyntaxNode> = HashMap::new();
        let mut expression_priority: HashMap<SpanKey, u8> = HashMap::new();
        let mut var_kind: HashMap<SpanKey, VarKind> = HashMap::new();
        let mut token_kind: HashMap<SpanKey, SyntaxKind> = HashMap::new();
        let mut class_expressions: HashMap<SpanKey, Item> = HashMap::new();
        let mut decorator_names: HashSet<SpanKey> = HashSet::new();
        let lite = TypedLiteTypes::new(source)?;
        let mut type_nodes: HashMap<SpanKey, SyntaxNode> = HashMap::new();
        let mut type_priority: HashMap<SpanKey, u8> = HashMap::new();
        let mut node_at: HashMap<SpanKey, SyntaxNode> = HashMap::new();
        let mut parent_of: HashMap<SyntaxNode, SyntaxNode> = HashMap::new();
        let mut declaration_nodes: HashMap<SpanKey, SyntaxNode> = HashMap::new();
        let mut member_node_start: HashMap<usize, SyntaxNode> = HashMap::new();
        let mut decorator_calls: Vec<(SpanKey, SpanKey, SpanKey)> = Vec::new();
        let mut stack: Vec<SyntaxNode> = vec![tree.root_node().clone()];
        while let Some(node) = stack.pop() {
            for token in node
                .children_with_tokens()
                .filter_map(|element| element.into_token())
            {
                let range = token.text_range();
                token_kind
                    .entry((
                        u32::from(range.start()) as usize,
                        u32::from(range.end()) as usize,
                    ))
                    .or_insert_with(|| token.kind());
            }
            node_at
                .entry(span_of(&node))
                .or_insert_with(|| node.clone());
            // Type carriers: the `TYPE` node answers for its own `_TYPE_HEAD` too
            // (both carry the same span), so the outer node wins.
            let kind_priority = match node.kind() {
                SyntaxKind::TYPE | SyntaxKind::TYPE_PREDICATE => 2,
                SyntaxKind::_TYPE_HEAD => 1,
                _ => 0,
            };
            if kind_priority > 0 {
                for span in [span_of(&node), crate::syntax::ast::content_span(&node)] {
                    let existing = type_priority.get(&span).copied().unwrap_or(0);
                    if kind_priority > existing {
                        type_priority.insert(span, kind_priority);
                        type_nodes.insert(span, node.clone());
                    }
                }
            }
            // Declaration nodes by every span a declaration is known by. The
            // `declare` wrapper lends its content range to the declaration it
            // carries — the identity C6's `identity_for` gives it.
            if matches!(
                node.kind(),
                SyntaxKind::METHOD_DEFINITION
                    | SyntaxKind::METHOD_SIGNATURE
                    | SyntaxKind::ABSTRACT_METHOD_SIGNATURE
            ) {
                member_node_start
                    .entry(crate::syntax::ast::content_span(&node).0)
                    .or_insert_with(|| node.clone());
            }
            if is_declaration_node_kind(node.kind()) {
                for span in [span_of(&node), crate::syntax::ast::content_span(&node)] {
                    declaration_nodes
                        .entry(span)
                        .or_insert_with(|| node.clone());
                }
            }
            if node.kind() == SyntaxKind::AMBIENT_DECLARATION {
                if let Some(inner) = Item::new(node.clone()).declaration() {
                    declaration_nodes
                        .entry(crate::syntax::ast::content_span(&node))
                        .or_insert_with(|| inner.raw_node().clone());
                }
            }
            // The expression carriers, with the **outermost** carrier winning a
            // span it shares with its own head: the old arm is asked by an `oxc`
            // node, and for `-1` that node is the `UnaryExpression` whose span is
            // also the `EXPRESSION`'s — only the chain carries the operator.
            let priority = match node.kind() {
                SyntaxKind::EXPRESSION => 4,
                SyntaxKind::_EXPR_HEAD => 3,
                SyntaxKind::_IDENTIFIER
                | SyntaxKind::PRIMARY_EXPRESSION
                | SyntaxKind::STRING
                | SyntaxKind::TEMPLATE_STRING
                | SyntaxKind::REGEX
                | SyntaxKind::ARRAY
                | SyntaxKind::OBJECT
                | SyntaxKind::ARROW_FUNCTION
                | SyntaxKind::FUNCTION_EXPRESSION
                | SyntaxKind::GENERATOR_FUNCTION
                | SyntaxKind::CLASS
                | SyntaxKind::NEW_EXPRESSION
                | SyntaxKind::UNARY_EXPRESSION
                | SyntaxKind::TYPE_ASSERTION
                | SyntaxKind::AWAIT_EXPRESSION
                | SyntaxKind::YIELD_EXPRESSION
                | SyntaxKind::IMPORT_EXPRESSION
                | SyntaxKind::DOLLAR_BINDING_EXPRESSION
                | SyntaxKind::INTERNAL_MODULE
                | SyntaxKind::META_PROPERTY
                | SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER => 2,
                _ => 0,
            };
            if priority > 0 {
                for span in [span_of(&node), crate::syntax::ast::content_span(&node)] {
                    let existing = expression_priority.get(&span).copied().unwrap_or(0);
                    if priority > existing {
                        expression_priority.insert(span, priority);
                        expressions.insert(span, node.clone());
                    }
                }
            }
            // A decorator's name is an expression on the `oxc` side; this grammar
            // writes it as a token of the `DECORATOR` rule.
            if node.kind() == SyntaxKind::DECORATOR {
                if let Some(span) = node
                    .descendants_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| {
                        matches!(token.kind(), SyntaxKind::IDENTIFIER | SyntaxKind::UNDEFINED)
                    })
                    .map(|token| {
                        let range = token.text_range();
                        (
                            u32::from(range.start()) as usize,
                            u32::from(range.end()) as usize,
                        )
                    })
                {
                    decorator_names.insert(span);
                    // `@Name(args)` is a `CallExpression` on the `oxc` side; the
                    // grammar writes the argument list one level below the
                    // `DECORATOR` rule, so the call is recorded here by hand.
                    if let Some(arguments) =
                        crate::syntax::ast::child_of_kind(&node, &[SyntaxKind::ARGUMENTS])
                    {
                        let endpoint = crate::syntax::ast::content_span(&arguments);
                        decorator_calls.push(((span.0, endpoint.1), span, endpoint));
                    }
                }
            }
            // A class expression carries members and a heritage clause exactly as
            // a class declaration does; the old arm's `members(node)` answers for
            // it, so the typed arm indexes it too.
            if node.kind() == SyntaxKind::CLASS {
                let item = Item::new(node.clone());
                for span in [
                    span_of(&node),
                    crate::syntax::ast::content_span(&node),
                    item.span(),
                ] {
                    class_expressions
                        .entry(span)
                        .or_insert_with(|| item.clone());
                }
            }
            // The keyword a declarator was written with. `const` vs `let` is a
            // token of the declaration node (the facade reads it); the declarator
            // span is what `Symbols::resolve` hands back, so that is the key.
            if matches!(
                node.kind(),
                SyntaxKind::LEXICAL_DECLARATION
                    | SyntaxKind::VARIABLE_DECLARATION
                    | SyntaxKind::USING_DECLARATION
            ) {
                let item = Item::new(node.clone());
                if let Some(kind) = item.variable_kind() {
                    for declarator in crate::syntax::ast::structural_children(&node) {
                        if declarator.kind() != SyntaxKind::VARIABLE_DECLARATOR {
                            continue;
                        }
                        for span in [
                            span_of(&declarator),
                            crate::syntax::ast::content_span(&declarator),
                        ] {
                            var_kind.entry(span).or_insert(kind);
                        }
                    }
                }
            }
            for child in node.children() {
                if !child.kind().is_trivia() {
                    parent_of
                        .entry(child.clone())
                        .or_insert_with(|| node.clone());
                    stack.push(child);
                }
            }
        }
        let mut semantics = TypedSemantics {
            source,
            symbols,
            declarations,
            entry_of_span,
            expressions,
            var_kind,
            token_kind,
            class_expressions,
            decorator_names,
            typed,
            lite,
            type_nodes,
            node_at,
            parent_of,
            declaration_nodes,
            calls: HashMap::new(),
            call_owners: HashMap::new(),
            call_of_arguments: HashMap::new(),
            member_node_start,
            context_answers: HashMap::new(),
            const_answers: HashMap::new(),
            integer_answers: HashMap::new(),
            compile_answers: HashMap::new(),
            imported_bases: HashMap::new(),
        };
        for (call, occurrence, arguments) in decorator_calls {
            semantics
                .calls
                .entry(call)
                .or_insert(SpannedCallee::Name(occurrence));
            semantics.call_of_arguments.entry(arguments).or_insert(call);
        }
        semantics.fill_constant_answers(&tree);
        Ok(semantics)
    }

    /// Record the constant answer of every restored subtree. The old arm is asked
    /// once per `oxc` `Expression` node with a fresh depth counter, so every
    /// subtree is evaluated as a top-level query — the same reading.
    fn fill_constant_answers(&mut self, tree: &SyntaxTree) {
        use crate::syntax::generated::SyntaxKind;
        let mut roots: Vec<crate::syntax::generated::SyntaxNode> = Vec::new();
        let mut stack: Vec<crate::syntax::generated::SyntaxNode> = vec![tree.root_node().clone()];
        while let Some(node) = stack.pop() {
            if node.kind() == SyntaxKind::EXPRESSION {
                if let Some(expression) = Expr::new(&node) {
                    let tree = expression.tree();
                    // Pass 1: the fold answers, and the call sites the contextual
                    // pass reads (an argument's context is the callee's parameter
                    // type, so every call must be known before any context is
                    // computed).
                    self.record_constant_tree(&tree, 0);
                    let owner = self.class_span_above(&node);
                    self.record_call_owners(&tree, owner, 0);
                    roots.push(node.clone());
                }
            }
            for child in node.children() {
                if !child.kind().is_trivia() {
                    stack.push(child);
                }
            }
        }
        // Pass 2: each expression carrier's own context, then its operands'.
        for node in roots {
            let Some(expression) = Expr::new(&node) else {
                continue;
            };
            let answer = self.context_above(&node);
            let tree = expression.tree();
            self.record_context_tree(&tree, answer, 0, true);
        }
    }

    fn record_constant_tree(&mut self, tree: &ExprTree, depth: usize) {
        if depth >= 12 {
            return;
        }
        let span = tree.span();
        let value = self.const_value_of_tree(tree, 0);
        let integer = matches!(
            &value,
            Some(ConstValue::Number(number)) if number.is_finite() && number.fract() == 0.0
        );
        let compile_time = self.constant_expression_of_tree(tree, 0);
        self.const_answers.entry(span).or_insert(value);
        self.integer_answers.entry(span).or_insert(integer);
        self.compile_answers.entry(span).or_insert(compile_time);
        if let ExprTree::Suffix(suffix) = tree {
            if suffix.operator() == crate::syntax::ast::SuffixOp::Call {
                let callee = self.callee_of(suffix.base());
                self.calls.entry(span).or_insert(callee);
            }
        }
        for child in constant_tree_children(tree) {
            self.record_constant_tree(child, depth + 1);
        }
    }

    /// The text the spans index into.
    pub(crate) fn source(&self) -> &'a str {
        self.source
    }

    /// The declaration index entry a declaration span names (its own node's raw
    /// or content range, or the `declare` wrapper's range).
    pub(crate) fn entry(&self, declaration: SpanKey) -> Option<&Entry> {
        let index = *self.entry_of_span.get(&declaration)?;
        self.declarations.entries().get(index)
    }

    /// Every declaration of the file, in source order — the enumeration end of
    /// [`TypedSemantics::entry`].
    pub(crate) fn declarations_entries(&self) -> &[Entry] {
        self.declarations.entries()
    }

    // ── members ─────────────────────────────────────────────────────────────

    /// The member table of the class / struct / component / interface declared at
    /// `declaration` — [`SemanticTypes::members`] read off
    /// [`Declarations`]/[`Member`](crate::syntax::ast::Member) instead of the
    /// `oxc` body nodes.
    ///
    /// The kind mapping is the old arm's, one arm at a time, so the two bases
    /// answer the same eight [`MemberKind`]s:
    ///
    /// * class body: `MethodDefinition` → `Method`/`Constructor` (`get`/`set` are
    ///   `Field`, which is what the old arm's `Get|Set` arm answers), a field →
    ///   `Field` with its annotation text, `TSIndexSignature` → `Index` with an
    ///   empty name, a static block contributes nothing;
    /// * interface body: a property signature → `PropertySignature`, a method
    ///   signature → `MethodSignature` (the return type, which is the annotation
    ///   the reference compares), `get`/`set` → `Field`, an index signature →
    ///   `Index`, a call / construct signature → `Call` / `Construct`, both
    ///   nameless.
    ///
    /// A computed, string or numeric key answers `None` in the old arm
    /// (`PropertyKey::StaticIdentifier` is the only accepted spelling), so it is
    /// skipped here too — the key's token kind is read off the tree, not its
    /// text.
    pub(crate) fn members(&self, declaration: SpanKey) -> Vec<Member<'a>> {
        let Some((item, kind)) = self.declaration_item(declaration) else {
            return Vec::new();
        };
        let mut out: Vec<Member<'a>> = Vec::new();
        match kind {
            ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                for member in item.members() {
                    match member.class_element_kind() {
                        ClassElementKind::Method => {
                            self.push_member(&mut out, &member, MemberKind::Method, None);
                        }
                        ClassElementKind::Constructor => {
                            self.push_member(&mut out, &member, MemberKind::Constructor, None);
                        }
                        ClassElementKind::Getter | ClassElementKind::Setter => {
                            self.push_member(&mut out, &member, MemberKind::Field, None);
                        }
                        ClassElementKind::Field => {
                            let span = member.type_annotation().map(|ty| ty.span());
                            self.push_member(&mut out, &member, MemberKind::Field, span);
                        }
                        ClassElementKind::IndexSignature => out.push(Member {
                            name: "",
                            kind: MemberKind::Index,
                            type_text: None,
                        }),
                        // `static { … }` is not a member in the old arm either.
                        // Every other kind is a spelling the class body cannot
                        // carry, so it is not invented here.
                        _ => {}
                    }
                }
            }
            ItemKind::Interface => {
                for member in item.members() {
                    match member.class_element_kind() {
                        ClassElementKind::Field => {
                            let span = member.type_annotation().map(|ty| ty.span());
                            self.push_member(
                                &mut out,
                                &member,
                                MemberKind::PropertySignature,
                                span,
                            );
                        }
                        // `new (): T` is a construct signature on the `oxc` side,
                        // but this grammar writes it as a `PROPERTY_SIGNATURE`
                        // named `new` joined with a `CALL_SIGNATURE` (measured:
                        // `interface Factory { new (): object; }` dumps
                        // `PROPERTY_SIGNATURE > _PROPERTY_NAME > PROPERTY_IDENTIFIER
                        // > IDENTIFIER "new"` followed by a sibling
                        // `CALL_SIGNATURE`; the grammar's own `construct_signature`
                        // alternative is not reached). A plain identifier named
                        // `new` with a parameter list is the language's only legal
                        // spelling of that member — TypeScript has no method
                        // literally named `new` unquoted — so it is the construct
                        // signature here too. The answer is nameless, like every
                        // call / construct / index signature.
                        ClassElementKind::Method if member.name().as_deref() == Some("new") => {
                            out.push(Member {
                                name: "",
                                kind: MemberKind::Construct,
                                type_text: None,
                            });
                        }
                        ClassElementKind::Method => {
                            let span = member.return_type().map(|ty| ty.span());
                            self.push_member(&mut out, &member, MemberKind::MethodSignature, span);
                        }
                        ClassElementKind::Getter | ClassElementKind::Setter => {
                            let span = member.return_type().map(|ty| ty.span());
                            self.push_member(&mut out, &member, MemberKind::Field, span);
                        }
                        ClassElementKind::IndexSignature => out.push(Member {
                            name: "",
                            kind: MemberKind::Index,
                            type_text: None,
                        }),
                        ClassElementKind::CallSignature => out.push(Member {
                            name: "",
                            kind: MemberKind::Call,
                            type_text: None,
                        }),
                        ClassElementKind::ConstructSignature => out.push(Member {
                            name: "",
                            kind: MemberKind::Construct,
                            type_text: None,
                        }),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// The member of a class / interface declaration that carries this name.
    pub(crate) fn member(&self, declaration: SpanKey, name: &str) -> Option<Member<'a>> {
        self.members(declaration)
            .into_iter()
            .find(|member| member.name == name)
    }

    /// Push one named member when its key is the static identifier the old arm
    /// accepts; the name is the key's token, borrowed from the source.
    fn push_member(
        &self,
        out: &mut Vec<Member<'a>>,
        member: &crate::syntax::ast::Member,
        kind: MemberKind,
        type_span: Option<SpanKey>,
    ) {
        let Some(name_span) = member.name_span() else {
            return;
        };
        if !self.is_identifier_name(name_span) {
            return;
        }
        let Some(name) = self.source.get(name_span.0..name_span.1) else {
            return;
        };
        out.push(Member {
            name,
            kind,
            type_text: type_span.and_then(|(start, end)| self.source.get(start..end)),
        });
    }

    /// Whether the key token at `span` is a plain identifier — the one spelling
    /// `PropertyKey::StaticIdentifier` admits. The token is read with the crate's
    /// own lexer (`build::lex`), so a quoted key, a numeric key and a computed
    /// `[…]` key are all recognised by token kind, never by text shape.
    fn is_identifier_name(&self, span: SpanKey) -> bool {
        use crate::syntax::generated::SyntaxKind;
        matches!(
            self.token_kind.get(&span),
            Some(SyntaxKind::IDENTIFIER) | Some(SyntaxKind::UNDEFINED)
        )
    }

    /// The declaration a span names when it is a class / interface declaration or
    /// a class expression, with the kind family the member table branches on.
    pub(crate) fn declaration_item(&self, span: SpanKey) -> Option<(&Item, ItemKind)> {
        if let Some(entry) = self.entry(span) {
            return Some((entry.declaration(), entry.kind()));
        }
        self.class_expressions
            .get(&span)
            .map(|item| (item, ItemKind::Class))
    }

    // ── heritage ────────────────────────────────────────────────────────────

    /// The `extends` / `implements` entries of the class / struct / component /
    /// interface declared at `declaration` — [`SemanticTypes::heritage`] read off
    /// [`Item::super_class`] / [`Item::implements`].
    ///
    /// The old arm's per-shape behaviour is copied exactly, including its gaps:
    ///
    /// * a class's `extends` is reported only when it is a bare name
    ///   (`expression_name`), so `extends ns.B`, `extends mixin(B)` and
    ///   `extends (B)` are **not** entries there and are not invented here. A
    ///   generic heritage (`extends B<T>`) *is* a bare name on the old side (the
    ///   type arguments live on the `Class`, not on the expression), and its span
    ///   is the name alone; here the clause single has no `EXPRESSION` child, so
    ///   the name's own range is taken;
    /// * a class's `implements` entry reports the **right-hand segment** of a
    ///   qualified name (`type_name_text`) and the whole entry's span;
    /// * an interface's `extends` entry reports a bare name only (the grammar
    ///   spells the heritage as `_TYPE_IDENTIFIER` / `NESTED_TYPE_IDENTIFIER` /
    ///   `GENERIC_TYPE`, and the old arm reads an `Expression`, so a nested name
    ///   answers `None` there);
    /// * a class `extends` entry keeps the whole expression's span, while an
    ///   `implements` / interface `extends` entry keeps the whole entry's span.
    pub(crate) fn heritage(&self, declaration: SpanKey) -> Vec<Heritage<'a>> {
        let Some((item, kind)) = self.declaration_item(declaration) else {
            return Vec::new();
        };
        let mut out: Vec<Heritage<'a>> = Vec::new();
        match kind {
            ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                if let Some(super_class) = item.super_class() {
                    if super_class.kind() == SuperClassKind::Identifier {
                        if let Some(name) = self.class_heritage_name(&super_class) {
                            let span = match super_class.expression() {
                                Some(expression) => expression.span(),
                                None => name.1,
                            };
                            out.push(Heritage {
                                kind: HeritageKind::Extends,
                                name: name.0,
                                span: Span::new(span.0 as u32, span.1 as u32),
                            });
                        }
                    }
                }
                for ty in item.implements() {
                    if let Some(name) = self.implements_name(&ty) {
                        let span = ty.span();
                        out.push(Heritage {
                            kind: HeritageKind::Implements,
                            name: name.0,
                            span: Span::new(span.0 as u32, span.1 as u32),
                        });
                    }
                }
            }
            ItemKind::Interface => {
                for (entry_span, name_span) in interface_extends_entries(item) {
                    let Some(name) = self.source.get(name_span.0..name_span.1) else {
                        continue;
                    };
                    out.push(Heritage {
                        kind: HeritageKind::Extends,
                        name,
                        span: Span::new(entry_span.0 as u32, entry_span.1 as u32),
                    });
                }
            }
            _ => {}
        }
        out
    }

    /// The name a class `extends` reports, and the name token's own range.
    ///
    /// `extends B` writes the name as the heritage expression; `extends B<T>` writes
    /// it as the head of a `GENERIC_TYPE` (the type arguments belong to the class,
    /// not to the expression, on the `oxc` side too). Either way the name is the
    /// first identifier the clause single writes.
    fn class_heritage_name(
        &self,
        super_class: &crate::syntax::ast::SuperClass,
    ) -> Option<(&'a str, SpanKey)> {
        let node = super_class.node().raw();
        let span = first_identifier_span(node)?;
        let name = self.source.get(span.0..span.1)?;
        Some((name, span))
    }

    /// The name an `implements` entry reports, and the name token's own range.
    ///
    /// The reported name is the **right-hand segment** — `type_name_text`'s answer
    /// for a qualified name (`implements ns.A` reports `A`), while the entry's span
    /// stays the whole type. Only the head of the type is inspected: a type
    /// argument's own names are not this entry's name.
    fn implements_name(&self, ty: &Ty) -> Option<(&'a str, SpanKey)> {
        use crate::syntax::ast::{child_of_kind, unwrap_node};
        use crate::syntax::generated::SyntaxKind;
        let head = unwrap_node(ty.head()?.raw());
        let name_node = match head.kind() {
            SyntaxKind::_TYPE_IDENTIFIER | SyntaxKind::NESTED_TYPE_IDENTIFIER => head,
            SyntaxKind::GENERIC_TYPE => {
                let inner = child_of_kind(
                    &head,
                    &[
                        SyntaxKind::_TYPE_IDENTIFIER,
                        SyntaxKind::NESTED_TYPE_IDENTIFIER,
                    ],
                )?;
                unwrap_node(&inner)
            }
            _ => return None,
        };
        let span = match name_node.kind() {
            SyntaxKind::_TYPE_IDENTIFIER => first_type_identifier_span(&name_node)?,
            _ => last_type_identifier_span(&name_node)?,
        };
        let name = self.source.get(span.0..span.1)?;
        Some((name, span))
    }

    /// The name an `implements` **edge** reports: only a non-nested name is an
    /// edge (`base_types` keeps `TSTypeName::IdentifierReference` and nothing
    /// else, so `implements ns.A` has no edge there and gets none here).
    fn plain_implements_name(&self, ty: &Ty) -> Option<(&'a str, SpanKey)> {
        use crate::syntax::ast::{child_of_kind, unwrap_node};
        use crate::syntax::generated::SyntaxKind;
        let head = unwrap_node(ty.head()?.raw());
        let span = match head.kind() {
            SyntaxKind::_TYPE_IDENTIFIER => first_type_identifier_span(&head)?,
            SyntaxKind::GENERIC_TYPE => {
                let inner = child_of_kind(&head, &[SyntaxKind::_TYPE_IDENTIFIER])?;
                first_type_identifier_span(&inner)?
            }
            _ => return None,
        };
        let name = self.source.get(span.0..span.1)?;
        Some((name, span))
    }

    // ── constant folding ────────────────────────────────────────────────────

    /// The constant an expression folds to, asked by its byte range —
    /// [`SemanticTypes::const_value`] read off the typed expression tree.
    ///
    /// The shapes are the old arm's, one arm at a time: numeric / string
    /// literals, a template with no substitution, parentheses, `as`, the three
    /// numeric unary operators, the eleven foldable binary operators, and a name
    /// whose one declaration is an enum member or a `const` local. Everything else
    /// — including `satisfies`, `<T>x` and a member access — answers `None`, which
    /// every caller reads as "the source does not say". The recursion bound is the
    /// old arm's eight: `enum E { A = B, B = A }` answers `None` instead of
    /// looping.
    pub(crate) fn const_value(&self, expression: SpanKey) -> Option<ConstValue> {
        if self.decorator_names.contains(&expression) {
            return self.const_value_of_name(expression, 0);
        }
        if let Some(answer) = self.const_answers.get(&expression) {
            return answer.clone();
        }
        let node = self.expression_node(expression)?;
        self.const_value_of_node(node, 0)
    }

    /// Whether the typed arm has an answer at this span at all (a carrier node or
    /// a recorded restored subtree) — the gate's addressed/unaddressed split.
    pub(crate) fn constant_addressed(&self, expression: SpanKey) -> bool {
        self.decorator_names.contains(&expression)
            || self.const_answers.contains_key(&expression)
            || self.integer_answers.contains_key(&expression)
            || self.compile_answers.contains_key(&expression)
            || self.expression_node(expression).is_some()
    }

    /// `isIntegerConstantValue2` (`typescript.js:160546`): a numeric constant with
    /// no fractional part.
    pub(crate) fn is_integer_constant(&self, expression: SpanKey) -> bool {
        if self.decorator_names.contains(&expression) {
            return matches!(
                self.const_value(expression),
                Some(ConstValue::Number(number)) if number.is_finite() && number.fract() == 0.0
            );
        }
        if let Some(answer) = self.integer_answers.get(&expression) {
            return *answer;
        }
        matches!(
            self.const_value(expression),
            Some(ConstValue::Number(number)) if number.is_finite() && number.fract() == 0.0
        )
    }

    /// `isCompileTimeExpression2` (`typescript.js:160488`): the shapes an enum
    /// initializer may be written with. Structural, not evaluated — the old arm
    /// does not require the value to fold either.
    pub(crate) fn constant_expression(&self, expression: SpanKey) -> bool {
        if self.decorator_names.contains(&expression) {
            return self.name_is_constant(expression);
        }
        if let Some(answer) = self.compile_answers.get(&expression) {
            return *answer;
        }
        let Some(node) = self.expression_node(expression) else {
            return false;
        };
        self.constant_expression_of_node(node, 0)
    }

    /// Record the class declaration enclosing every call in one restored tree.
    fn record_call_owners(&mut self, tree: &ExprTree, owner: Option<SpanKey>, depth: usize) {
        if depth >= 12 {
            return;
        }
        if let ExprTree::Suffix(suffix) = tree {
            if suffix.operator() == crate::syntax::ast::SuffixOp::Call {
                self.call_owners.entry(tree.span()).or_insert(owner);
                if let Some(arguments) =
                    crate::syntax::ast::child_of_kind(suffix.node().raw(), &[SyntaxKind::ARGUMENTS])
                {
                    self.call_of_arguments
                        .entry(crate::syntax::ast::content_span(&arguments))
                        .or_insert(tree.span());
                }
            }
        }
        for child in constant_tree_children(tree) {
            self.record_call_owners(child, owner, depth + 1);
        }
    }

    /// The class declaration span enclosing a node, when the node sits in one.
    fn class_span_above(&self, node: &crate::syntax::generated::SyntaxNode) -> Option<SpanKey> {
        let mut current = node.clone();
        let mut steps = 0usize;
        loop {
            steps += 1;
            if steps > 256 {
                return None;
            }
            match current.kind() {
                SyntaxKind::CLASS
                | SyntaxKind::CLASS_DECLARATION
                | SyntaxKind::ABSTRACT_CLASS_DECLARATION
                | SyntaxKind::COMPONENT_DECLARATION
                | SyntaxKind::STRUCT_DECLARATION => {
                    let span = crate::syntax::ast::content_span(&current);
                    return Some(
                        self.entry(span)
                            .map(|entry| entry.declaration().span())
                            .unwrap_or(span),
                    );
                }
                _ => current = self.parent_of.get(&current)?.clone(),
            }
        }
    }

    /// Record the contextual answer of one restored subtree: a cast's operand and
    /// a parenthesized expression keep the context they are written in (the old
    /// arm looks through both wrappers), every other operand answers `None` — the
    /// operator node between it and the context is a semantic ancestor there.
    fn record_context_tree(
        &mut self,
        tree: &ExprTree,
        answer: Option<(LiteType<'a>, Option<SpanKey>)>,
        depth: usize,
        authoritative: bool,
    ) {
        if depth >= 12 {
            return;
        }
        // The carrier's own answer wins: the same span can be reached first as a
        // parent tree's operand (which has no context of its own) and later as its
        // own root, and only the latter is the `oxc` expression node's answer.
        if authoritative {
            self.context_answers.insert(tree.span(), answer.clone());
        } else {
            self.context_answers
                .entry(tree.span())
                .or_insert(answer.clone());
        }
        match tree {
            // `({ … } as T)` / `(x)`: the context is the one outside the wrapper.
            ExprTree::Cast(cast) => {
                self.record_context_tree(cast.operand(), answer, depth + 1, false)
            }
            // `<T>x` — `TSTypeAssertion` is a wrapper the old arm looks through.
            ExprTree::Prefix(prefix)
                if prefix.operator() == crate::syntax::ast::PrefixOp::TypeAssertion =>
            {
                self.record_context_tree(prefix.operand(), answer, depth + 1, false);
            }
            ExprTree::Atom(node) => {
                let atom = crate::syntax::ast::atom_of_node(node.raw());
                let parenthesized = atom.as_ref().is_some_and(|atom| atom.is_parenthesized());
                if parenthesized {
                    if let Some(inner) = atom.and_then(|atom| atom.parenthesized()) {
                        let tree = inner.tree();
                        self.record_context_tree(&tree, answer, depth + 1, false);
                    }
                }
            }
            // Every other operator / call / member step is a semantic ancestor of
            // its operands on the old side, and none of them is a contextual-type
            // position.
            _ => {
                for child in constant_tree_children(tree) {
                    self.record_context_tree(child, None, depth + 1, false);
                }
            }
        }
    }

    /// The node an expression span names.
    fn expression_node(&self, span: SpanKey) -> Option<&crate::syntax::generated::SyntaxNode> {
        self.expressions.get(&span)
    }

    fn const_value_of_node(
        &self,
        node: &crate::syntax::generated::SyntaxNode,
        depth: usize,
    ) -> Option<ConstValue> {
        if depth >= 8 {
            return None;
        }
        if node.kind() == crate::syntax::generated::SyntaxKind::EXPRESSION {
            let expression = Expr::new(node)?;
            return self.const_value_of_tree(&expression.tree(), depth);
        }
        self.const_value_of_atom(node, depth)
    }

    fn const_value_of_tree(&self, tree: &ExprTree, depth: usize) -> Option<ConstValue> {
        if depth >= 8 {
            return None;
        }
        match tree {
            ExprTree::Atom(node) => self.const_value_of_atom(node.raw(), depth),
            ExprTree::Prefix(prefix) => {
                let operand = self.const_value_of_tree(prefix.operand(), depth + 1)?;
                let number = match operand {
                    ConstValue::Number(number) => number,
                    ConstValue::String(_) => return None,
                };
                match prefix.operator() {
                    PrefixOp::Pos => Some(ConstValue::Number(number)),
                    PrefixOp::Neg => Some(ConstValue::Number(-number)),
                    // `~x` is `!(x | 0)`; the reference's evaluator folds it to the
                    // int32 complement too.
                    PrefixOp::BitNot => Some(ConstValue::Number(f64::from(!(to_int32(number))))),
                    _ => None,
                }
            }
            // `x as T` keeps the operand's value; `satisfies` and `<T>x` are not
            // shapes the old arm's evaluator folds.
            ExprTree::Cast(cast) if cast.operator() == CastOp::As => {
                self.const_value_of_tree(cast.operand(), depth + 1)
            }
            ExprTree::Binary(binary) => {
                let left = self.const_value_of_tree(binary.left(), depth + 1)?;
                let right = self.const_value_of_tree(binary.right(), depth + 1)?;
                fold_binary_typed(binary.operator(), &left, &right)
            }
            _ => None,
        }
    }

    fn const_value_of_atom(
        &self,
        node: &crate::syntax::generated::SyntaxNode,
        depth: usize,
    ) -> Option<ConstValue> {
        use crate::syntax::generated::SyntaxKind;
        let node = crate::syntax::ast::unwrap_node(node);
        // `{ x }` — an object shorthand's name **is** an `IdentifierReference`
        // on the `oxc` side (the property's key and value are one node there), so
        // it is a name occurrence here too, read off its one token.
        if node.kind() == SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER {
            return self.const_value_of_name(crate::syntax::ast::content_span(&node), depth);
        }
        let atom = crate::syntax::ast::atom_of_node(&node)?;
        match atom.kind()? {
            crate::syntax::ast::AtomKind::Literal(value) => match value {
                LiteralValue::Number { text, radix } => {
                    literal_number(&text, radix).map(ConstValue::Number)
                }
                LiteralValue::String(text) => Some(ConstValue::String(text)),
                LiteralValue::Template(_) => {
                    let template = atom.template_literal()?;
                    if template.substitution_count() != 0 {
                        return None;
                    }
                    let raw = template.quasis().into_iter().next().unwrap_or_default();
                    Some(ConstValue::String(crate::syntax::ast::cook_string_body(
                        &raw,
                    )))
                }
                _ => None,
            },
            crate::syntax::ast::AtomKind::Parenthesized => {
                let inner = atom.parenthesized()?;
                let _ = SyntaxKind::EXPRESSION;
                self.const_value_of_tree(&inner.tree(), depth + 1)
            }
            crate::syntax::ast::AtomKind::Identifier => {
                self.const_value_of_name(atom.span(), depth)
            }
            _ => None,
        }
    }

    /// The constant an initializer span folds to — the initializer the symbol
    /// table recorded for a declaration.
    fn const_value_at_span(&self, span: SpanKey, depth: usize) -> Option<ConstValue> {
        if let Some(answer) = self.const_answers.get(&span) {
            return answer.clone();
        }
        let node = self.expression_node(span)?;
        self.const_value_of_node(node, depth)
    }

    /// The constant a **name occurrence** stands for: an enum member's initializer,
    /// or a `const` local's — the two things the reference's evaluator resolves a
    /// name to.
    fn const_value_of_name(&self, span: SpanKey, depth: usize) -> Option<ConstValue> {
        let declaration = self.symbols.resolve(span)?;
        let initializer = declaration.initializer?;
        match declaration.kind {
            // A bare enum member has no initializer, so `enum E { A }` answers
            // `None` — the old arm's `?` on the initializer does the same.
            crate::syntax::query::symbol::DeclKind::Member => {
                self.const_value_at_span(initializer, depth + 1)
            }
            crate::syntax::query::symbol::DeclKind::Variable => {
                if !self.is_const_declarator(declaration.span) {
                    return None;
                }
                self.const_value_at_span(initializer, depth + 1)
            }
            _ => None,
        }
    }

    /// Whether a variable declarator sits in a `const` declaration — the old
    /// arm's `is_const_declarator`, read off the keyword the declaration node
    /// writes.
    fn is_const_declarator(&self, declarator: SpanKey) -> bool {
        self.var_kind
            .get(&declarator)
            .is_some_and(|kind| *kind == VarKind::Const)
    }

    fn constant_expression_of_node(
        &self,
        node: &crate::syntax::generated::SyntaxNode,
        depth: usize,
    ) -> bool {
        if depth >= 8 {
            return false;
        }
        if node.kind() == crate::syntax::generated::SyntaxKind::EXPRESSION {
            let Some(expression) = Expr::new(node) else {
                return false;
            };
            return self.constant_expression_of_tree(&expression.tree(), depth);
        }
        self.constant_expression_of_atom(node, depth)
    }

    fn constant_expression_of_tree(&self, tree: &ExprTree, depth: usize) -> bool {
        if depth >= 8 {
            return false;
        }
        match tree {
            ExprTree::Atom(node) => self.constant_expression_of_atom(node.raw(), depth),
            ExprTree::Prefix(prefix) => {
                matches!(
                    prefix.operator(),
                    PrefixOp::Pos | PrefixOp::Neg | PrefixOp::BitNot
                ) && self.constant_expression_of_tree(prefix.operand(), depth + 1)
            }
            // `x as number` only: the reference's `isAsExpression(tsExpr) &&
            // type.kind === NumberKeyword`.
            ExprTree::Cast(cast) if cast.operator() == CastOp::As => {
                cast.cast_type().is_some_and(|ty| {
                    ty.form() == TyForm::Predefined && ty.name().as_deref() == Some("number")
                }) && self.constant_expression_of_tree(cast.operand(), depth + 1)
            }
            ExprTree::Binary(binary) => {
                foldable_operator_typed(binary.operator())
                    && self.constant_expression_of_tree(binary.left(), depth + 1)
                    && self.constant_expression_of_tree(binary.right(), depth + 1)
            }
            ExprTree::Ternary(ternary) => {
                self.constant_expression_of_tree(ternary.consequence(), depth + 1)
                    && self.constant_expression_of_tree(ternary.alternative(), depth + 1)
            }
            // `E.A`: a numeric constant, or a name whose one declaration is an
            // `enum`.
            ExprTree::Suffix(suffix)
                if suffix.operator() == crate::syntax::ast::SuffixOp::Member =>
            {
                if self
                    .const_value_of_tree(tree, depth)
                    .is_some_and(|value| value.is_number())
                {
                    return true;
                }
                let ExprTree::Atom(base) = suffix.base() else {
                    return false;
                };
                let Some(span) = base_identifier_span(base) else {
                    return false;
                };
                let Some(declaration) = self.symbols.resolve(span) else {
                    return false;
                };
                let Some(name) = self.source.get(declaration.span.0..declaration.span.1) else {
                    return false;
                };
                let _ = name;
                self.declarations_of_name(&declaration.name)
                    .is_some_and(|kinds| kinds.len() == 1 && kinds[0] == ItemKind::Enum)
            }
            _ => false,
        }
    }

    fn constant_expression_of_atom(
        &self,
        node: &crate::syntax::generated::SyntaxNode,
        depth: usize,
    ) -> bool {
        let node = crate::syntax::ast::unwrap_node(node);
        if node.kind() == crate::syntax::generated::SyntaxKind::SHORTHAND_PROPERTY_IDENTIFIER {
            return self.name_is_constant(crate::syntax::ast::content_span(&node));
        }
        let Some(atom) = crate::syntax::ast::atom_of_node(&node) else {
            return false;
        };
        match atom.kind() {
            Some(crate::syntax::ast::AtomKind::Literal(LiteralValue::Number { .. }))
            | Some(crate::syntax::ast::AtomKind::Literal(LiteralValue::String(_))) => true,
            Some(crate::syntax::ast::AtomKind::Parenthesized) => atom
                .parenthesized()
                .is_some_and(|inner| self.constant_expression_of_tree(&inner.tree(), depth + 1)),
            // `isIdentifierValidEnumMemberInit2`: the name is a `const` local's or
            // an enum member's.
            Some(crate::syntax::ast::AtomKind::Identifier) => self.name_is_constant(atom.span()),
            _ => false,
        }
    }

    /// `isIdentifierValidEnumMemberInit2` (`typescript.js:160528`): the name is a
    /// `const` local's or an enum member's.
    fn name_is_constant(&self, span: SpanKey) -> bool {
        let Some(declaration) = self.symbols.resolve(span) else {
            return false;
        };
        match declaration.kind {
            crate::syntax::query::symbol::DeclKind::Member => true,
            crate::syntax::query::symbol::DeclKind::Variable => {
                self.is_const_declarator(declaration.span)
            }
            _ => false,
        }
    }

    /// Every declaration of `name` in this file, as the kind of the declaration
    /// node (the enum test above needs "exactly one, and it is an enum").
    fn declarations_of_name(&self, name: &str) -> Option<Vec<ItemKind>> {
        let mut kinds: Vec<ItemKind> = self
            .declarations
            .all_named(name)
            .map(|entry| entry.kind())
            .collect();
        if kinds.is_empty() {
            return None;
        }
        kinds.sort_by_key(|kind| format!("{kind:?}"));
        Some(kinds)
    }

    // ── the declaration graph ───────────────────────────────────────────────

    /// The declaration-graph node of the class / interface declared at `span` —
    /// [`SemanticTypes::declaration_graph`] with every `oxc` handle replaced by a
    /// [`SpanKey`].
    ///
    /// `symbol` is the declaration the graph starts from, `node` the class /
    /// interface declaration whose member table it carries, `members` that table
    /// and `bases` every outgoing edge across *all* the declarations the name
    /// has in this file (interface merging is exactly several).
    pub(crate) fn declaration_graph(&self, span: SpanKey) -> Option<SpanDeclarationGraph<'a>> {
        let entry = self.entry(span)?;
        if !matches!(
            entry.kind(),
            ItemKind::Class | ItemKind::Component | ItemKind::Struct | ItemKind::Interface
        ) {
            return None;
        }
        let name = entry.name()?.to_owned();
        Some(SpanDeclarationGraph {
            symbol: span,
            name: name.clone(),
            node: span,
            members: self.members(span),
            bases: self.base_types(span),
        })
    }

    /// The class or interface declaration a declaration span names, itself.
    pub(crate) fn class_or_interface_span(&self, span: SpanKey) -> Option<SpanKey> {
        let entry = self.entry(span)?;
        matches!(
            entry.kind(),
            ItemKind::Class | ItemKind::Component | ItemKind::Struct | ItemKind::Interface
        )
        .then_some(span)
    }

    /// The `extends` / `implements` edges of every class/interface declaration of
    /// the name `span` declares — [`SemanticTypes::base_types`] on the
    /// `SpanKey` identity.
    ///
    /// Unlike [`TypedSemantics::heritage`] the old `base_types` keeps only a bare
    /// identifier target (`TSTypeName::IdentifierReference` / an identifier
    /// expression), so a qualified target is dropped here as well; the edge's
    /// `symbol` is the declaration the name bound to, and `None` is an SDK name.
    pub(crate) fn base_types(&self, span: SpanKey) -> Vec<SpanBaseType<'a>> {
        let Some(entry) = self.entry(span) else {
            return Vec::new();
        };
        let Some(name) = entry.name() else {
            return Vec::new();
        };
        let mut out: Vec<SpanBaseType<'a>> = Vec::new();
        for entry in self.declarations.all_named(name) {
            let item = entry.declaration();
            match entry.kind() {
                ItemKind::Class | ItemKind::Component | ItemKind::Struct => {
                    if let Some(super_class) = item.super_class() {
                        if super_class.kind() == SuperClassKind::Identifier {
                            if let Some((base_name, token)) = self.class_heritage_name(&super_class)
                            {
                                out.push(SpanBaseType {
                                    kind: HeritageKind::Extends,
                                    name: base_name,
                                    symbol: self.resolved_declaration(token),
                                });
                            }
                        }
                    }
                    for ty in item.implements() {
                        if let Some((base_name, token)) = self.plain_implements_name(&ty) {
                            out.push(SpanBaseType {
                                kind: HeritageKind::Implements,
                                name: base_name,
                                symbol: self.resolved_declaration(token),
                            });
                        }
                    }
                }
                ItemKind::Interface => {
                    for (_entry_span, name_span) in interface_extends_entries(item) {
                        let Some(base_name) = self.source.get(name_span.0..name_span.1) else {
                            continue;
                        };
                        out.push(SpanBaseType {
                            kind: HeritageKind::Extends,
                            name: base_name,
                            symbol: self.resolved_declaration(name_span),
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// The declaration a name occurrence bound to, as the span an `oxc`
    /// `symbol_declaration_span` would give — the declaring node's content range.
    pub(crate) fn resolved_declaration(&self, occurrence: SpanKey) -> Option<SpanKey> {
        self.typed.resolve(occurrence)
    }

    /// The inheritance closure as names, the declaration's own name first —
    /// [`SemanticTypes::ancestor_names`] on the `SpanKey` identity.
    pub(crate) fn ancestor_names(&self, span: SpanKey) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let Some(entry) = self.entry(span) else {
            return out;
        };
        let Some(name) = entry.name() else {
            return out;
        };
        out.push(name.to_owned());
        let mut visited: Vec<SpanKey> = vec![span];
        let mut queue: Vec<SpanKey> = vec![span];
        while let Some(current) = queue.pop() {
            for base in self.base_types(current) {
                out.push(base.name.to_owned());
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

    /// `isOrDerivedFrom(type, checkType)` (`typescript.js:160388`) with the check
    /// spelled as a whitelist of type names — [`SemanticTypes::derives_from_any`]
    /// on the `SpanKey` identity. The visited list is what makes a heritage cycle
    /// terminate instead of looping; the imported-name queue is the same
    /// cross-file carrier the old arm has.
    pub(crate) fn derives_from_any(&self, span: SpanKey, targets: &[&str]) -> bool {
        let Some(entry) = self.entry(span) else {
            return false;
        };
        let Some(start_name) = entry.name() else {
            return false;
        };
        let mut visited: Vec<SpanKey> = Vec::new();
        let mut queue: Vec<SpanKey> = vec![span];
        let mut names: Vec<String> = Vec::new();
        let mut walked_names: Vec<String> = Vec::new();
        let _ = start_name;
        loop {
            while let Some(current) = queue.pop() {
                if visited.contains(&current) {
                    continue;
                }
                visited.push(current);
                let Some(entry) = self.entry(current) else {
                    continue;
                };
                if let Some(name) = entry.name() {
                    if targets.contains(&name) {
                        return true;
                    }
                    let bases = self.base_types(current);
                    if bases.is_empty() && !walked_names.iter().any(|seen| seen == name) {
                        names.extend(self.imported_bases_of(name));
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

    /// Records the `extends` clauses of classes declared in files this one
    /// imports, keyed by the class name the import binds — the same carrier the
    /// old arm documents on [`SemanticTypes::set_imported_bases`].
    pub(crate) fn set_imported_bases(&mut self, bases: HashMap<String, Vec<String>>) {
        self.imported_bases = bases;
    }

    fn imported_bases_of(&self, name: &str) -> Vec<String> {
        self.imported_bases.get(name).cloned().unwrap_or_default()
    }
}

/// One node of the declaration graph on the stage identity: the declaration the
/// walk starts from, that declaration's member table, and its outgoing edges.
#[cfg(feature = "syntax")]
pub(crate) struct SpanDeclarationGraph<'a> {
    /// The declaration span the graph was asked by (the old arm's `SymbolId`).
    pub(crate) symbol: SpanKey,
    pub(crate) name: String,
    /// The class / interface declaration whose member table this is (the old
    /// arm's `NodeId`).
    pub(crate) node: SpanKey,
    pub(crate) members: Vec<Member<'a>>,
    pub(crate) bases: Vec<SpanBaseType<'a>>,
}

/// One `extends` / `implements` edge on the stage identity — [`BaseType`] with
/// the target's `SymbolId` replaced by the span of the declaration it bound to.
#[cfg(feature = "syntax")]
pub(crate) struct SpanBaseType<'a> {
    pub(crate) kind: HeritageKind,
    pub(crate) name: &'a str,
    /// The declaration the name binds to; `None` for an SDK/stdlib name.
    pub(crate) symbol: Option<SpanKey>,
}

/// The `extends_type_clause` entries of an interface declaration, as
/// `(entry span, name-token span)` pairs.
///
/// The interface spelling is a rule of its own (`extends_type_clause`,
/// `typescript.abnf:973`): its entries are `_TYPE_IDENTIFIER` /
/// `NESTED_TYPE_IDENTIFIER` / `GENERIC_TYPE` nodes, **not** `TYPE` nodes, which is
/// why [`Item::implements`] (a class's `implements_clause`, whose entries are
/// `TYPE`s) cannot read it. One walk of the declaration's own children.
///
/// A nested name is skipped: the `oxc` entry's `expression` is a
/// `StaticMemberExpression` for it and the old arm's `expression_name` answers
/// `None`, so the shape is not an entry there and is not invented here.
#[cfg(feature = "syntax")]
fn interface_extends_entries(item: &Item) -> Vec<(SpanKey, SpanKey)> {
    use crate::syntax::ast::{child_of_kind, content_span, structural_children};
    use crate::syntax::generated::SyntaxKind;
    let mut out: Vec<(SpanKey, SpanKey)> = Vec::new();
    let Some(clause) = child_of_kind(item.raw_node(), &[SyntaxKind::EXTENDS_TYPE_CLAUSE]) else {
        return out;
    };
    for child in structural_children(&clause) {
        let entry_span = content_span(&child);
        match child.kind() {
            SyntaxKind::_TYPE_IDENTIFIER => {
                if let Some(name_span) = first_type_identifier_span(&child) {
                    out.push((entry_span, name_span));
                }
            }
            SyntaxKind::GENERIC_TYPE => {
                let Some(inner) = child_of_kind(&child, &[SyntaxKind::_TYPE_IDENTIFIER]) else {
                    continue;
                };
                if let Some(name_span) = first_type_identifier_span(&inner) {
                    out.push((entry_span, name_span));
                }
            }
            _ => {}
        }
    }
    out
}

/// The first `TYPE_IDENTIFIER` token inside `node`, as its byte range.
#[cfg(feature = "syntax")]
fn first_type_identifier_span(node: &crate::syntax::generated::SyntaxNode) -> Option<SpanKey> {
    use crate::syntax::generated::SyntaxKind;
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == SyntaxKind::TYPE_IDENTIFIER)
        .map(|token| {
            let range = token.text_range();
            (
                u32::from(range.start()) as usize,
                u32::from(range.end()) as usize,
            )
        })
}

/// The first identifier token inside `node` (an `IDENTIFIER` or a
/// `TYPE_IDENTIFIER`), as its byte range.
#[cfg(feature = "syntax")]
fn first_identifier_span(node: &crate::syntax::generated::SyntaxNode) -> Option<SpanKey> {
    use crate::syntax::generated::SyntaxKind;
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| {
            matches!(
                token.kind(),
                SyntaxKind::IDENTIFIER | SyntaxKind::TYPE_IDENTIFIER
            )
        })
        .map(|token| {
            let range = token.text_range();
            (
                u32::from(range.start()) as usize,
                u32::from(range.end()) as usize,
            )
        })
}

/// The **last** type identifier token inside `node` — the right-hand segment a
/// qualified heritage name reports.
#[cfg(feature = "syntax")]
fn last_type_identifier_span(node: &crate::syntax::generated::SyntaxNode) -> Option<SpanKey> {
    use crate::syntax::generated::SyntaxKind;
    let mut found: Option<SpanKey> = None;
    for token in node
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        if token.kind() == SyntaxKind::TYPE_IDENTIFIER {
            let range = token.text_range();
            found = Some((
                u32::from(range.start()) as usize,
                u32::from(range.end()) as usize,
            ));
        }
    }
    found
}

/// The name token span of an expression-tree leaf, when the leaf is a name.
#[cfg(feature = "syntax")]
fn base_identifier_span(atom: &Node) -> Option<SpanKey> {
    let atom = crate::syntax::ast::atom_of_node(atom.raw())?;
    (atom.kind() == Some(crate::syntax::ast::AtomKind::Identifier)).then(|| atom.span())
}

/// The node kinds that declare a name — the nodes [`TypedSemantics::
/// declaration_node_at`] has to find by the span C6 gave the declaration.
#[cfg(feature = "syntax")]
fn is_declaration_node_kind(kind: crate::syntax::generated::SyntaxKind) -> bool {
    use crate::syntax::generated::SyntaxKind;
    matches!(
        kind,
        SyntaxKind::FUNCTION_DECLARATION
            | SyntaxKind::GENERATOR_FUNCTION_DECLARATION
            | SyntaxKind::ARKTS_FUNCTION_DECLARATION
            | SyntaxKind::FUNCTION_SIGNATURE
            | SyntaxKind::ARROW_FUNCTION
            | SyntaxKind::VARIABLE_DECLARATOR
            | SyntaxKind::TYPE_ALIAS_DECLARATION
            | SyntaxKind::REQUIRED_PARAMETER
            | SyntaxKind::OPTIONAL_PARAMETER
            | SyntaxKind::REQUIRED_PARAMETER_ALIAS
            | SyntaxKind::OPTIONAL_PARAMETER_ALIAS
            | SyntaxKind::REST_PATTERN
            | SyntaxKind::CLASS_DECLARATION
            | SyntaxKind::ABSTRACT_CLASS_DECLARATION
            | SyntaxKind::COMPONENT_DECLARATION
            | SyntaxKind::STRUCT_DECLARATION
            | SyntaxKind::CLASS
            | SyntaxKind::INTERFACE_DECLARATION
            | SyntaxKind::ENUM_DECLARATION
            | SyntaxKind::METHOD_DEFINITION
            | SyntaxKind::METHOD_SIGNATURE
            | SyntaxKind::ABSTRACT_METHOD_SIGNATURE
            | SyntaxKind::TYPE_PARAMETER
            | SyntaxKind::ENUM_ASSIGNMENT
    )
}

/// The children of one restored-tree node, for the answer table's walk.
#[cfg(feature = "syntax")]
fn constant_tree_children(tree: &ExprTree) -> Vec<&ExprTree> {
    match tree {
        ExprTree::Atom(_) => Vec::new(),
        ExprTree::Prefix(prefix) => vec![prefix.operand()],
        ExprTree::Suffix(suffix) => vec![suffix.base()],
        ExprTree::Binary(binary) => vec![binary.left(), binary.right()],
        ExprTree::Assign(assignment) => vec![assignment.left(), assignment.right()],
        ExprTree::Cast(cast) => vec![cast.operand()],
        ExprTree::Ternary(ternary) => vec![
            ternary.condition(),
            ternary.consequence(),
            ternary.alternative(),
        ],
    }
}

/// The `f64` an `oxc` `NumericLiteral` would carry for this spelling, read with
/// the radix the literal writes (`0xff` → 255, `1_000` → 1000, `1e3` → 1000).
#[cfg(feature = "syntax")]
fn literal_number(text: &str, radix: u32) -> Option<f64> {
    let cleaned: String = text.chars().filter(|character| *character != '_').collect();
    if radix == 10 {
        return cleaned.parse::<f64>().ok();
    }
    let digits = if cleaned.len() > 2 && cleaned.starts_with('0') {
        &cleaned[2..]
    } else {
        cleaned.as_str()
    };
    u128::from_str_radix(digits, radix)
        .ok()
        .map(|value| value as f64)
}

/// `isBinaryOpAllowedForEnumMemberInit2` (`typescript.js:160526`) on the typed
/// operator table.
#[cfg(feature = "syntax")]
fn foldable_operator_typed(operator: crate::syntax::ast::BinaryOp) -> bool {
    use crate::syntax::ast::BinaryOp;
    matches!(
        operator,
        BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::Sub
            | BinaryOp::Add
            | BinaryOp::Shl
            | BinaryOp::Shr
            | BinaryOp::UShr
            | BinaryOp::BitAnd
            | BinaryOp::BitXor
            | BinaryOp::BitOr
    )
}

/// Fold one binary operator over two constants — the old arm's `fold_binary`,
/// over the typed operator table.
#[cfg(feature = "syntax")]
fn fold_binary_typed(
    operator: crate::syntax::ast::BinaryOp,
    left: &ConstValue,
    right: &ConstValue,
) -> Option<ConstValue> {
    use crate::syntax::ast::BinaryOp;
    if !foldable_operator_typed(operator) {
        return None;
    }
    if operator == BinaryOp::Add {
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
        BinaryOp::Add => left + right,
        BinaryOp::Sub => left - right,
        BinaryOp::Mul => left * right,
        BinaryOp::Div => left / right,
        BinaryOp::Rem => left % right,
        BinaryOp::Shl => f64::from(to_int32(*left) << (to_int32(*right) & 31)),
        BinaryOp::Shr => f64::from(to_int32(*left) >> (to_int32(*right) & 31)),
        BinaryOp::UShr => f64::from((to_int32(*left) as u32) >> (to_int32(*right) & 31)),
        BinaryOp::BitAnd => f64::from(to_int32(*left) & to_int32(*right)),
        BinaryOp::BitXor => f64::from(to_int32(*left) ^ to_int32(*right)),
        BinaryOp::BitOr => f64::from(to_int32(*left) | to_int32(*right)),
        _ => return None,
    };
    Some(ConstValue::Number(value))
} // ─────────────────────────────────────────────────────────────────────────────
  // C7 gate — members, heritage, constant folds and the declaration graph,
  // per query, on one source text
  // ─────────────────────────────────────────────────────────────────────────────
  //
  // One text, two bases, the same queries. Each sub-gate is the batch's criterion
  // item by item:
  //
  // * **members** — for every `oxc` class / interface declaration, the member table
  //   (name, kind, written type text) against the typed arm's table for the same
  //   declaration span;
  // * **heritage** — the `extends` / `implements` entries (kind, name, span)
  //   against the typed arm's entries;
  // * **constants** — for every `oxc` expression, `const_value`,
  //   `is_integer_constant` and `constant_expression` against the typed arm asked
  //   by the same span;
  // * **the declaration graph** — for every `oxc` symbol that names a class or
  //   interface, the graph's name, member table, outgoing edges (with the target's
  //   declaration span), the heritage closure and `derives_from_any`.
  //
  // A span the typed base cannot address is counted as `typed-absent` and printed;
  // it is never counted as agreement. A file either base cannot parse is counted
  // apart (`oxc-rejected` / `typed-rejected`), and a typed file with recovery
  // regions is counted as `typed-recovered` — `None` is never read as "no
  // violations". The tests assert every difference bucket is zero.
#[cfg(all(test, feature = "syntax"))]
mod c7_gate {
    use super::*;
    use oxc_ast::ast::Expression;
    use oxc_ast::AstKind;

    fn corpus(extension: &str) -> Vec<std::path::PathBuf> {
        fn walk_dir(dir: &std::path::Path, extension: &str, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk_dir(&path, extension, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|found| found.to_str()) == Some(extension)
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            extension,
            &mut out,
        );
        out.sort();
        out
    }

    fn text_at(source: &str, span: SpanKey) -> &str {
        source.get(span.0..span.1).unwrap_or("")
    }

    fn member_kind_label(kind: MemberKind) -> &'static str {
        match kind {
            MemberKind::Method => "Method",
            MemberKind::MethodSignature => "MethodSignature",
            MemberKind::Field => "Field",
            MemberKind::PropertySignature => "PropertySignature",
            MemberKind::Index => "Index",
            MemberKind::Construct => "Construct",
            MemberKind::Call => "Call",
            MemberKind::Constructor => "Constructor",
        }
    }

    fn member_key(member: &Member<'_>) -> (String, &'static str, Option<String>) {
        (
            member.name.to_owned(),
            member_kind_label(member.kind),
            member.type_text.map(|text| text.to_owned()),
        )
    }

    fn member_keys(members: &[Member<'_>]) -> Vec<(String, &'static str, Option<String>)> {
        members.iter().map(member_key).collect()
    }

    fn heritage_kind_label(kind: HeritageKind) -> &'static str {
        match kind {
            HeritageKind::Extends => "extends",
            HeritageKind::Implements => "implements",
        }
    }

    fn heritage_key(heritage: &Heritage<'_>) -> (&'static str, String, SpanKey) {
        (
            heritage_kind_label(heritage.kind),
            heritage.name.to_owned(),
            (heritage.span.start as usize, heritage.span.end as usize),
        )
    }

    fn heritage_keys(heritage: &[Heritage<'_>]) -> Vec<(&'static str, String, SpanKey)> {
        heritage.iter().map(heritage_key).collect()
    }

    /// Constant equality with `f64` compared bit for bit (a folded `NaN` must not
    /// be reported as a difference against the same folded `NaN`).
    fn const_eq(left: Option<ConstValue>, right: Option<ConstValue>) -> bool {
        match (left, right) {
            (None, None) => true,
            (Some(ConstValue::Number(left)), Some(ConstValue::Number(right))) => {
                left.to_bits() == right.to_bits() || (left.is_nan() && right.is_nan())
            }
            (Some(ConstValue::String(left)), Some(ConstValue::String(right))) => left == right,
            _ => false,
        }
    }

    fn expression_label(expression: &Expression<'_>) -> &'static str {
        match expression {
            Expression::NumericLiteral(_) => "NumericLiteral",
            Expression::StringLiteral(_) => "StringLiteral",
            Expression::TemplateLiteral(_) => "TemplateLiteral",
            Expression::ParenthesizedExpression(_) => "Parenthesized",
            Expression::TSAsExpression(_) => "TSAsExpression",
            Expression::TSSatisfiesExpression(_) => "TSSatisfiesExpression",
            Expression::TSTypeAssertion(_) => "TSTypeAssertion",
            Expression::UnaryExpression(_) => "UnaryExpression",
            Expression::UpdateExpression(_) => "UpdateExpression",
            Expression::BinaryExpression(_) => "BinaryExpression",
            Expression::LogicalExpression(_) => "LogicalExpression",
            Expression::ConditionalExpression(_) => "ConditionalExpression",
            Expression::Identifier(_) => "Identifier",
            Expression::StaticMemberExpression(_) => "StaticMemberExpression",
            Expression::ComputedMemberExpression(_) => "ComputedMemberExpression",
            Expression::PrivateFieldExpression(_) => "PrivateFieldExpression",
            Expression::CallExpression(_) => "CallExpression",
            Expression::NewExpression(_) => "NewExpression",
            Expression::ObjectExpression(_) => "ObjectExpression",
            Expression::ArrayExpression(_) => "ArrayExpression",
            Expression::ArrowFunctionExpression(_) => "ArrowFunctionExpression",
            Expression::FunctionExpression(_) => "FunctionExpression",
            Expression::SequenceExpression(_) => "SequenceExpression",
            Expression::AssignmentExpression(_) => "AssignmentExpression",
            _ => "Other",
        }
    }

    #[test]
    fn c7_members_and_heritage_agree_per_declaration() {
        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut declarations = 0usize;
        let mut members = 0usize;
        let mut heritage_entries = 0usize;
        let mut absent = 0usize;
        let mut absent_samples: Vec<String> = Vec::new();
        let mut member_differ = 0usize;
        let mut member_samples: Vec<String> = Vec::new();
        let mut heritage_differ = 0usize;
        let mut heritage_samples: Vec<String> = Vec::new();
        let mut extra = 0usize;
        let mut extra_samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                let mut oxc_spans: HashSet<SpanKey> = HashSet::new();
                for node in types.nodes().iter() {
                    let node_span = match node.kind() {
                        AstKind::Class(class) => span_key(class.span),
                        AstKind::TSInterfaceDeclaration(interface) => span_key(interface.span),
                        _ => continue,
                    };
                    declarations += 1;
                    oxc_spans.insert(node_span);
                    if typed.declaration_item(node_span).is_none() {
                        absent += 1;
                        if absent_samples.len() < 15 {
                            let shape = match node.kind() {
                                AstKind::Class(_) => "class",
                                AstKind::TSInterfaceDeclaration(_) => "interface",
                                _ => "other",
                            };
                            absent_samples.push(format!(
                                "{}: {shape} span={:?} text={:?}",
                                path.display(),
                                node_span,
                                text_at(&text, node_span)
                            ));
                        }
                        continue;
                    }
                    let oxc_members = types.members(node.id());
                    let typed_members = typed.members(node_span);
                    members += oxc_members.len();
                    if member_keys(&oxc_members) != member_keys(&typed_members) {
                        member_differ += 1;
                        if member_samples.len() < 20 {
                            member_samples.push(format!(
                                "{}: decl={:?} oxc={:?} typed={:?}",
                                path.display(),
                                text_at(&text, node_span),
                                member_keys(&oxc_members),
                                member_keys(&typed_members)
                            ));
                        }
                    }
                    let oxc_heritage = types.heritage(node.id());
                    let typed_heritage = typed.heritage(node_span);
                    heritage_entries += oxc_heritage.len();
                    heritage_entries += typed_heritage.len();
                    if heritage_keys(&oxc_heritage) != heritage_keys(&typed_heritage) {
                        heritage_differ += 1;
                        if heritage_samples.len() < 20 {
                            heritage_samples.push(format!(
                                "{}: decl={:?} oxc={:?} typed={:?}",
                                path.display(),
                                text_at(&text, node_span),
                                heritage_keys(&oxc_heritage),
                                heritage_keys(&typed_heritage)
                            ));
                        }
                    }
                }
                // A typed declaration no `oxc` node addresses is an over-report.
                for entry in typed.declarations_entries() {
                    if !matches!(
                        entry.kind(),
                        ItemKind::Class
                            | ItemKind::Component
                            | ItemKind::Struct
                            | ItemKind::Interface
                    ) {
                        continue;
                    }
                    let span = entry.declaration().span();
                    if oxc_spans.contains(&span) {
                        continue;
                    }
                    let contained = oxc_spans
                        .iter()
                        .any(|known| known.0 <= span.0 && span.1 <= known.1);
                    if !contained {
                        extra += 1;
                        if extra_samples.len() < 15 {
                            extra_samples.push(format!(
                                "{}: {:?} span={:?} text={:?}",
                                path.display(),
                                entry.kind(),
                                span,
                                text_at(&text, span)
                            ));
                        }
                    }
                }
            }
        }
        println!(
            "C7-MEM total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C7-MEM declarations={declarations} members={members} typed-absent={absent} member-differ={member_differ} heritage={heritage_entries} heritage-differ={heritage_differ} extra={extra}"
        );
        for sample in &absent_samples {
            println!("C7-MEM-ABSENT {sample}");
        }
        for sample in &member_samples {
            println!("C7-MEM-DIFF {sample}");
        }
        for sample in &heritage_samples {
            println!("C7-HER-DIFF {sample}");
        }
        for sample in &extra_samples {
            println!("C7-MEM-EXTRA {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            absent, 0,
            "the typed arm cannot address {absent} declaration(s)"
        );
        assert_eq!(extra, 0, "the typed arm invents {extra} declaration(s)");
        assert_eq!(
            member_differ, 0,
            "the arms differ on {member_differ} member table(s)"
        );
        assert_eq!(
            heritage_differ, 0,
            "the arms differ on {heritage_differ} heritage list(s)"
        );
    }

    #[test]
    fn c7_constants_agree_per_expression() {
        struct Collector<'a, 'b> {
            types: &'b SemanticTypes<'a>,
            answers: Vec<(SpanKey, Option<ConstValue>, bool, bool, &'static str)>,
        }

        impl<'a, 'b> oxc_ast_visit::Visit<'a> for Collector<'a, 'b> {
            fn visit_expression(&mut self, it: &Expression<'a>) {
                let span = span_key(it.span());
                let value = self.types.const_value(it);
                let integer = self.types.is_integer_constant(it);
                let compile_time = self.types.constant_expression(it);
                let label = expression_label(it);
                self.answers
                    .push((span, value, integer, compile_time, label));
                oxc_ast_visit::walk::walk_expression(self, it);
            }
        }

        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut expressions = 0usize;
        let mut absent = 0usize;
        let mut absent_answered = 0usize;
        let mut absent_shapes: std::collections::BTreeMap<&'static str, usize> = Default::default();
        let mut absent_samples: Vec<String> = Vec::new();
        let mut value_differ = 0usize;
        let mut value_samples: Vec<String> = Vec::new();
        let mut integer_differ = 0usize;
        let mut integer_samples: Vec<String> = Vec::new();
        let mut compile_differ = 0usize;
        let mut compile_samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                let mut collector = Collector {
                    types: &types,
                    answers: Vec::new(),
                };
                oxc_ast_visit::Visit::visit_program(&mut collector, &parsed.program);
                for (span, oxc_value, oxc_integer, oxc_compile_time, label) in collector.answers {
                    expressions += 1;
                    // Not every `oxc` expression node has a typed carrier at the
                    // same span: `a.b` is one `MemberExpression` there but a head
                    // plus a suffix tail here, so an inner segment's span exists
                    // only on the old side. Absence is counted, and it is a
                    // difference **only when the old arm answers something** — a
                    // span both arms leave unanswered is the same answer.
                    if !typed.constant_addressed(span) {
                        absent += 1;
                        *absent_shapes.entry(label).or_default() += 1;
                        if !const_eq(oxc_value.clone(), None) || oxc_integer || oxc_compile_time {
                            absent_answered += 1;
                            if absent_samples.len() < 20 {
                                absent_samples.push(format!(
                                    "{}: {label} span={:?} text={:?} oxc={:?}",
                                    path.display(),
                                    span,
                                    text_at(&text, span),
                                    oxc_value
                                ));
                            }
                        }
                        continue;
                    }
                    let typed_value = typed.const_value(span);
                    if !const_eq(oxc_value.clone(), typed_value.clone()) {
                        value_differ += 1;
                        if value_samples.len() < 20 {
                            value_samples.push(format!(
                                "{}: {label} span={:?} text={:?} oxc={:?} typed={:?}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_value,
                                typed_value
                            ));
                        }
                    }
                    let typed_integer = typed.is_integer_constant(span);
                    if oxc_integer != typed_integer {
                        integer_differ += 1;
                        if integer_samples.len() < 20 {
                            integer_samples.push(format!(
                                "{}: {label} span={:?} text={:?} oxc={} typed={}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_integer,
                                typed_integer
                            ));
                        }
                    }
                    let typed_compile_time = typed.constant_expression(span);
                    if oxc_compile_time != typed_compile_time {
                        compile_differ += 1;
                        if compile_samples.len() < 20 {
                            compile_samples.push(format!(
                                "{}: {label} span={:?} text={:?} oxc={} typed={}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_compile_time,
                                typed_compile_time
                            ));
                        }
                    }
                }
            }
        }
        println!(
            "C7-CONST total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C7-CONST expressions={expressions} typed-absent={absent} typed-absent-answered={absent_answered} value-differ={value_differ} integer-differ={integer_differ} compile-differ={compile_differ}"
        );
        for (shape, count) in &absent_shapes {
            println!("C7-CONST absent {shape} = {count}");
        }
        for sample in &absent_samples {
            println!("C7-CONST-ABSENT {sample}");
        }
        for sample in &value_samples {
            println!("C7-CONST-VALUE {sample}");
        }
        for sample in &integer_samples {
            println!("C7-CONST-INTEGER {sample}");
        }
        for sample in &compile_samples {
            println!("C7-CONST-COMPILE {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            absent_answered, 0,
            "the typed arm cannot address {absent_answered} expression(s) the old arm answers"
        );
        assert_eq!(
            value_differ, 0,
            "the arms fold {value_differ} expression(s) differently"
        );
        assert_eq!(
            integer_differ, 0,
            "the arms differ on {integer_differ} whole-number question(s)"
        );
        assert_eq!(
            compile_differ, 0,
            "the arms differ on {compile_differ} enum-initializer shape(s)"
        );
    }

    #[test]
    fn c7_declaration_graph_agrees_per_symbol() {
        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut graphs = 0usize;
        let mut absent = 0usize;
        let mut absent_samples: Vec<String> = Vec::new();
        let mut name_differ = 0usize;
        let mut name_samples: Vec<String> = Vec::new();
        let mut member_differ = 0usize;
        let mut member_samples: Vec<String> = Vec::new();
        let mut base_differ = 0usize;
        let mut base_samples: Vec<String> = Vec::new();
        let mut ancestor_differ = 0usize;
        let mut ancestor_samples: Vec<String> = Vec::new();
        let mut derives_differ = 0usize;
        let mut derives_samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                for symbol in types.scoping().symbol_ids() {
                    let Some(node) = types.class_or_interface_node(symbol) else {
                        continue;
                    };
                    let span = span_key(types.kind_of(node).span());
                    let Some(oxc_graph) = types.declaration_graph(symbol) else {
                        continue;
                    };
                    graphs += 1;
                    let Some(typed_graph) = typed.declaration_graph(span) else {
                        absent += 1;
                        if absent_samples.len() < 15 {
                            absent_samples.push(format!(
                                "{}: {} span={:?} text={:?}",
                                path.display(),
                                types.symbol_name(symbol),
                                span,
                                text_at(&text, span)
                            ));
                        }
                        continue;
                    };
                    if oxc_graph.name != typed_graph.name {
                        name_differ += 1;
                        if name_samples.len() < 15 {
                            name_samples.push(format!(
                                "{}: oxc={:?} typed={:?} span={:?}",
                                path.display(),
                                oxc_graph.name,
                                typed_graph.name,
                                span
                            ));
                        }
                    }
                    if member_keys(&oxc_graph.members) != member_keys(&typed_graph.members) {
                        member_differ += 1;
                        if member_samples.len() < 15 {
                            member_samples.push(format!(
                                "{}: {} oxc={:?} typed={:?}",
                                path.display(),
                                oxc_graph.name,
                                member_keys(&oxc_graph.members),
                                member_keys(&typed_graph.members)
                            ));
                        }
                    }
                    let oxc_bases: Vec<(&'static str, String, Option<SpanKey>)> = oxc_graph
                        .bases
                        .iter()
                        .map(|base| {
                            (
                                heritage_kind_label(base.kind),
                                base.name.to_owned(),
                                base.symbol
                                    .and_then(|target| types.symbol_declaration_span(target))
                                    .map(span_key),
                            )
                        })
                        .collect();
                    let typed_bases: Vec<(&'static str, String, Option<SpanKey>)> = typed_graph
                        .bases
                        .iter()
                        .map(|base| {
                            (
                                heritage_kind_label(base.kind),
                                base.name.to_owned(),
                                base.symbol,
                            )
                        })
                        .collect();
                    if oxc_bases != typed_bases {
                        base_differ += 1;
                        if base_samples.len() < 15 {
                            base_samples.push(format!(
                                "{}: {} oxc={:?} typed={:?}",
                                path.display(),
                                oxc_graph.name,
                                oxc_bases,
                                typed_bases
                            ));
                        }
                    }
                    let oxc_ancestors = types.ancestor_names(symbol);
                    let typed_ancestors = typed.ancestor_names(span);
                    if oxc_ancestors != typed_ancestors {
                        ancestor_differ += 1;
                        if ancestor_samples.len() < 15 {
                            ancestor_samples.push(format!(
                                "{}: {} oxc={:?} typed={:?}",
                                path.display(),
                                oxc_graph.name,
                                oxc_ancestors,
                                typed_ancestors
                            ));
                        }
                    }
                    // Every name the closure reaches, plus one no declaration
                    // spells: the positive and the negative answer of the same
                    // query, so a walk that answers `true` for a cycle cannot be
                    // the only thing compared.
                    let mut targets: Vec<&str> = oxc_ancestors.iter().map(String::as_str).collect();
                    targets.push("__c7_gate_absent_type__");
                    let oxc_derives = types.derives_from_any(symbol, &targets);
                    let typed_derives = typed.derives_from_any(span, &targets);
                    if oxc_derives != typed_derives {
                        derives_differ += 1;
                        if derives_samples.len() < 15 {
                            derives_samples.push(format!(
                                "{}: {} oxc={} typed={} targets={:?}",
                                path.display(),
                                oxc_graph.name,
                                oxc_derives,
                                typed_derives,
                                targets
                            ));
                        }
                    }
                }
            }
        }
        println!(
            "C7-GRAPH total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C7-GRAPH graphs={graphs} typed-absent={absent} name-differ={name_differ} member-differ={member_differ} base-differ={base_differ} ancestor-differ={ancestor_differ} derives-differ={derives_differ}"
        );
        for sample in &absent_samples {
            println!("C7-GRAPH-ABSENT {sample}");
        }
        for sample in &name_samples {
            println!("C7-GRAPH-NAME {sample}");
        }
        for sample in &member_samples {
            println!("C7-GRAPH-MEMBER {sample}");
        }
        for sample in &base_samples {
            println!("C7-GRAPH-BASE {sample}");
        }
        for sample in &ancestor_samples {
            println!("C7-GRAPH-ANCESTOR {sample}");
        }
        for sample in &derives_samples {
            println!("C7-GRAPH-DERIVES {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(absent, 0, "the typed arm cannot answer {absent} graph(s)");
        assert_eq!(
            name_differ, 0,
            "the arms name {name_differ} graph(s) differently"
        );
        assert_eq!(
            member_differ, 0,
            "the arms differ on {member_differ} graph member table(s)"
        );
        assert_eq!(
            base_differ, 0,
            "the arms differ on {base_differ} edge list(s)"
        );
        assert_eq!(
            ancestor_differ, 0,
            "the arms differ on {ancestor_differ} heritage closure(s)"
        );
        assert_eq!(
            derives_differ, 0,
            "the arms differ on {derives_differ} isOrDerivedFrom answer(s)"
        );
    }
} // ─────────────────────────────────────────────────────────────────────────────
  // C8 — the typed arm of sendable, resolved signature, contextual type and
  // member flags
  // ─────────────────────────────────────────────────────────────────────────────
  //
  // The four families the rules read besides the C7 declaration queries, on the
  // same [`SpanKey`] identity:
  //
  // * **sendable** — `isSendableType` / `isSendableTypeNode` (`typescript.js:161554`
  //   / `:161578`), `isSendableClassOrInterface` (`:161609`), the value-level
  //   `expression_is_sendable_class_or_interface` and `isOrDerivedFrom(…,
  //   isISendableInterface)` (`:160388` + `:161687`);
  // * **resolved signature** — `getResolvedSignature`'s declaration, its written
  //   return type and parameter list (`:160709`), plus the `param_type` question
  //   `getContextualType` asks about a literal argument;
  // * **contextual type** — `getContextualType`, read off the **position** the
  //   expression sits in (`:160709`'s contextual half);
  // * **member flags** — the two bits `isMethodAssignment2` reads off an expando
  //   member (`typescript.js:160461`), reconstructed the way `binder.ts` creates
  //   the member.
  //
  // Where the old arm's answer carries an `oxc` `&TSType` / `SymbolId` / `NodeId`,
  // this one carries the node's [`SpanKey`]; a `Signature` keeps the same
  // declaration / return type / parameter triple with spans, and a contextual
  // [`LiteType`] is the S8 reading keyed by span (no second `LiteType` rule lives
  // here: [`TypedLiteTypes`] is the one production-shaped reader). `None` stays
  // the unanswered answer — an SDK name, an unresolved callee, a position that
  // declares no type — and is never filled in by guessing.

/// One formal parameter of a resolved signature on the stage identity: the
/// written type's span, and its shape.
#[cfg(feature = "syntax")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpanSignatureParam {
    /// The declared type's node span. `None` for an unannotated parameter: that
    /// makes the *argument* `any`, not the callee's return type, so it never
    /// decides `10605090`.
    pub(crate) annotation: Option<SpanKey>,
    pub(crate) rest: bool,
    pub(crate) optional: bool,
}

/// What kind of declaration a resolved signature came from — the comparable half
/// of the old arm's `AstKind` in [`DeclarationRef`].
#[cfg(feature = "syntax")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignatureKind {
    Function,
    Arrow,
    Method,
    MethodSignature,
}

/// The declaration a call resolves to, on the stage identity —
/// `getResolvedSignature(call).getDeclaration()` with every `oxc` handle
/// replaced by a [`SpanKey`].
#[cfg(feature = "syntax")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpanSignature {
    /// The declaring node's span (the old arm's `DeclarationRef.span`).
    pub(crate) declaration: SpanKey,
    pub(crate) kind: SignatureKind,
    /// The **written** return type. `None` is exactly the answer
    /// `isCallToFunctionWithOmittedReturnType2` turns into a `10605090`.
    pub(crate) return_type: Option<SpanKey>,
    pub(crate) params: Vec<SpanSignatureParam>,
}

#[cfg(feature = "syntax")]
impl SpanSignature {
    /// `!tsCallSignature.getDeclaration().type` — the whole of
    /// `isCallToFunctionWithOmittedReturnType2` (`typescript.js:160709`) once the
    /// call is resolved.
    pub(crate) fn omits_return_type(&self) -> bool {
        self.return_type.is_none()
    }

    /// The declared type at an argument's position, a rest parameter answering for
    /// the tail.
    pub(crate) fn param_type(&self, index: usize) -> Option<SpanKey> {
        if let Some(parameter) = self.params.get(index) {
            return parameter.annotation;
        }
        match self.params.last() {
            Some(parameter) if parameter.rest => parameter.annotation,
            _ => None,
        }
    }
}

/// How a call's callee is spelled, read off the restored expression tree.
#[cfg(feature = "syntax")]
enum SpannedCallee {
    /// A bare name: the occurrence's token span.
    Name(SpanKey),
    /// `owner.member(…)` — the owner expression's own subtree span and the
    /// member's spelling.
    Member { owner: SpanKey, member: String },
    /// `this.member(…)`.
    ThisMember { member: String },
    /// Any other callee shape (a call result, an element access, a literal).
    Other,
}

#[cfg(feature = "syntax")]
impl<'a> TypedSemantics<'a> {
    // ── sendable ────────────────────────────────────────────────────────────

    /// `isSendableTypeNode(typeNode, isShared = false)` (`typescript.js:161554`):
    /// is the type node at `ty` a type a `Sendable` data declaration may write?
    ///
    /// The decision table is the old arm's, branch for branch. One direction is
    /// deliberately loose and copied as loose: a type reference to a name this
    /// file does not declare is an SDK / global type, and whether *that* one is
    /// `@Sendable` or derives from `ISendable` is not in a single-file symbol
    /// table — that case answers `true`, i.e. "Sendable", which silences a
    /// possible report instead of inventing one.
    pub(crate) fn is_sendable_type(&self, ty: SpanKey) -> bool {
        self.is_sendable_type_at(ty, 0)
    }

    fn is_sendable_type_at(&self, ty: SpanKey, depth: usize) -> bool {
        let Some(node_ty) = self.ty_at(ty) else {
            return false;
        };
        // A union is sendable only when every member is (`typeNode.types.every`).
        if node_ty
            .tails()
            .iter()
            .any(|tail| tail.kind() == crate::syntax::ast::TyTailKind::Union)
        {
            return node_ty
                .members()
                .iter()
                .all(|member| self.is_sendable_type_at(member.span(), depth));
        }
        // Every non-union tail is a different `TSType` node on the old side
        // (`TSArrayType`, `TSConditionalType`, `TSIndexedAccessType`, …), none of
        // which the keyword / reference arms match: they fall through to the
        // class-or-interface half, so an array spelling must not answer by its
        // element's keyword.
        if !node_ty.tails().is_empty() {
            return self.type_node_is_sendable_class_or_interface(ty);
        }
        // `x as const`: the grammar writes the type as a `TYPE` whose whole head is
        // the `const` keyword (`PRIMARY_TYPE > CONST_KW`), where `oxc` writes a type
        // reference to the unbound name `const` — the reference arm's quiet `true`.
        if self.is_const_assertion_type(&node_ty) {
            return true;
        }
        match node_ty.form() {
            // `unwrapParenthesizedTypeNode`.
            crate::syntax::ast::TyForm::Parenthesized => node_ty
                .inner_type()
                .is_some_and(|inner| self.is_sendable_type_at(inner.span(), depth)),
            // The six keywords `isSendableType` accepts by flag (`:161578`).
            crate::syntax::ast::TyForm::Predefined => matches!(
                node_ty.name().as_deref(),
                Some("number") | Some("string") | Some("boolean") | Some("bigint")
            ),
            // `null` / `undefined` are not `predefined_type` in this grammar —
            // they are the two literal types (`typescript.abnf:1128`) — so the
            // literal arm answers them; every other literal (`1`, `'a'`, `true`)
            // falls through like the old arm's `TSLiteralType`.
            crate::syntax::ast::TyForm::Literal => {
                matches!(node_ty.text().trim(), "null" | "undefined")
            }
            // `isTypeReferenceNode(typeNode) ? trueSymbolAtLocation2(typeNode.typeName) : undefined`.
            crate::syntax::ast::TyForm::Identifier
            | crate::syntax::ast::TyForm::Nested
            | crate::syntax::ast::TyForm::Generic => match self.type_name_symbol(&node_ty) {
                Some(symbol) => self.is_sendable_named(symbol, depth),
                // An SDK/global name: undecidable here, and "Sendable" is the
                // quiet answer.
                None => true,
            },
            // Every other shape resolves to a type that is neither a primitive nor
            // a `@Sendable` class/interface nor `ISendable`-derived.
            _ => self.type_node_is_sendable_class_or_interface(ty),
        }
    }

    /// Whether a type node is the `const` of `x as const` — a `TYPE` whose head is
    /// the `const` keyword. A grammar fact (token kind), not a spelling test.
    fn is_const_assertion_type(&self, ty: &Ty) -> bool {
        let Some(head) = ty.head() else {
            return false;
        };
        let nodes = crate::syntax::ast::unwrap_node(head.raw());
        let mut found = false;
        for token in crate::syntax::ast::structural_tokens(&nodes) {
            if token.kind() == SyntaxKind::CONST_KW {
                found = true;
            }
        }
        found
    }

    /// The `TSTypeReference` half of `isSendableTypeNode`: alias recursion, then
    /// `isConstEnum`, then `isSendableType`'s remaining flags.
    fn is_sendable_named(&self, declaration: SpanKey, depth: usize) -> bool {
        // `sym.getFlags() & TypeAlias` → judge what the alias stands for, one hop
        // per recursion.
        if depth < SENDABLE_ALIAS_DEPTH
            && self.name_has_flag(declaration, SymbolFlagSet::TYPE_ALIAS)
        {
            if let Some(inner) = self.alias_type(declaration) {
                return self.is_sendable_type_at(inner, depth + 1);
            }
        }
        // `isConstEnum(sym)` is `sym.flags === 128`: the const-enum bit and
        // nothing else.
        if self.flags_of(declaration) == Some(SymbolFlagSet::CONST_ENUM) {
            return true;
        }
        // `flags & TypeParameter` is one of the accepted bits (`:161578`).
        if self.name_has_flag(declaration, SymbolFlagSet::TYPE_PARAMETER) {
            return true;
        }
        self.is_sendable_class_or_interface_at(declaration, depth)
    }

    /// `isSendableClassOrInterface(type)` (`typescript.js:161609`) for the type a
    /// declaration span names.
    pub(crate) fn is_sendable_class_or_interface(&self, declaration: SpanKey) -> bool {
        self.is_sendable_class_or_interface_at(declaration, 0)
    }

    fn is_sendable_class_or_interface_at(&self, declaration: SpanKey, depth: usize) -> bool {
        // `reduceReference` (`:160583`): a `type A = B` alias is the reference to `B`.
        if depth < SENDABLE_ALIAS_DEPTH
            && self.name_has_flag(declaration, SymbolFlagSet::TYPE_ALIAS)
        {
            if let Some(inner) = self.alias_type(declaration) {
                if let Some(next) = self.ty_at(inner).and_then(|ty| self.type_name_symbol(&ty)) {
                    if next != declaration {
                        return self.is_sendable_class_or_interface_at(next, depth + 1);
                    }
                }
            }
        }
        // `if (targetType.isClass()) { … return hasSendableDecorator(decl); }` — a
        // plain class answers `false` right there and the `ISendable` walk below is
        // **not** reached.
        if self.name_has_flag(declaration, SymbolFlagSet::CLASS) {
            if let Some(node) = self.declaration_node_at(declaration) {
                let is_class = matches!(
                    node.kind(),
                    SyntaxKind::CLASS_DECLARATION
                        | SyntaxKind::ABSTRACT_CLASS_DECLARATION
                        | SyntaxKind::COMPONENT_DECLARATION
                        | SyntaxKind::STRUCT_DECLARATION
                        | SyntaxKind::CLASS
                );
                if is_class {
                    return self.declaration_has_decorator(node, SENDABLE_DECORATOR_NAME);
                }
            }
        }
        self.derives_from_isendable(declaration)
    }

    /// `isOrDerivedFrom(type, isISendableInterface)` (`:160388` + `:161687`): does
    /// the heritage closure of the declaration reach the SDK's `ISendable`?
    ///
    /// `isArkTSISendableDeclaration` (`:161694`) is three conditions — named
    /// `ISendable`, in `namespace lang`, and declared in `@arkts.lang.d.ets`. A
    /// name this file does **not** declare satisfies all three as far as a
    /// single-file parse can tell, so an unresolved `ISendable` edge is the SDK's;
    /// a name the file declares is somebody's own interface of that spelling and
    /// is not taken.
    fn derives_from_isendable(&self, declaration: SpanKey) -> bool {
        let mut visited: Vec<SpanKey> = Vec::new();
        let mut queue: Vec<SpanKey> = vec![declaration];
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

    /// `isSendableClassOrInterface(getTypeAtLocationForLinter(typeNode))` — the
    /// **target** half of `10605161`.
    pub(crate) fn type_node_is_sendable_class_or_interface(&self, ty: SpanKey) -> bool {
        let Some(node_ty) = self.ty_at(ty) else {
            return false;
        };
        let mut current = node_ty;
        while current.form() == crate::syntax::ast::TyForm::Parenthesized {
            let Some(inner) = current.inner_type() else {
                return false;
            };
            current = inner;
        }
        let Some((name, symbol)) = self.type_name_parts(&current) else {
            return false;
        };
        match symbol {
            Some(symbol) => self.is_sendable_class_or_interface(symbol),
            // `ISendable` itself is the one SDK name that answers yes; any other
            // name the file does not declare is left to the silent side.
            None => name == SENDABLE_INTERFACE_NAME,
        }
    }

    /// `isSendableClassOrInterface(getTypeAtLocationForLinter(expression))` — the
    /// **source** half of `10605161` and the value half of `10605179`, for the
    /// expressions whose type the source writes down.
    pub(crate) fn expression_is_sendable_class_or_interface(&self, expression: SpanKey) -> bool {
        let Some(lite) = self.expression_lite(expression) else {
            return false;
        };
        match lite {
            LiteType::Named { name, .. } => match self
                .lite
                .bound_declaration(oxc_span(expression))
                .map(span_key)
            {
                Some(symbol) => self.is_sendable_class_or_interface(symbol),
                None => name == SENDABLE_INTERFACE_NAME,
            },
            _ => false,
        }
    }

    // ── resolved signature ─────────────────────────────────────────────────

    /// The signature a call resolves to — `getResolvedSignature`
    /// (`typescript.js:160709`), as far as one file goes.
    ///
    /// A callee is resolved through the **symbol table** (an identifier: the
    /// declaration it binds to) or the **member table** (a member access: the
    /// method that class/interface declares, searched through the inheritance
    /// closure). `None` is "not declared in this file" — every stdlib / SDK
    /// callee and the callee shapes this layer does not resolve (a call result, an
    /// element access).
    pub(crate) fn resolved_signature(&self, call: SpanKey) -> Option<SpanSignature> {
        let site = self.calls.get(&call)?;
        match site {
            SpannedCallee::Name(occurrence) => {
                let declaration = self.typed.resolve(*occurrence)?;
                self.signature_of_symbol(declaration)
            }
            SpannedCallee::Member { owner, member } => {
                let lite = self.expression_lite(*owner)?;
                let target = match lite {
                    LiteType::Named { .. } => self
                        .lite
                        .bound_declaration(oxc_span(*owner))
                        .map(span_key)?,
                    _ => return None,
                };
                self.member_signature(target, member)
            }
            SpannedCallee::ThisMember { member } => {
                let owner = (*self.call_owners.get(&call)?)?;
                self.member_signature(owner, member)
            }
            SpannedCallee::Other => None,
        }
    }

    /// The declared type at an argument's position — the `param_type(call, index)`
    /// query, the same reading `getContextualType` makes for a literal argument.
    pub(crate) fn param_type_span(&self, call: SpanKey, index: usize) -> Option<SpanKey> {
        self.resolved_signature(call)?.param_type(index)
    }

    /// The signature a name binds to, when its declaration spells one.
    fn signature_of_symbol(&self, declaration: SpanKey) -> Option<SpanSignature> {
        let declarations = self.typed.declarations(declaration)?;
        let mut found: Option<SpanSignature> = None;
        for declaration in declarations {
            let Some(signature) = self.signature_of_declaration_span(declaration.span) else {
                continue;
            };
            if found.is_some() {
                // Overloads: `getResolvedSignature` picks one by the argument
                // types, which is the type layer's job. Answering `None` keeps this
                // layer from picking the wrong one.
                return None;
            }
            found = Some(signature);
        }
        found
    }

    /// The signature one declaration node spells, when it spells one.
    fn signature_of_declaration_span(&self, declaration: SpanKey) -> Option<SpanSignature> {
        let node = self.declaration_node_at(declaration)?.clone();
        match node.kind() {
            SyntaxKind::FUNCTION_DECLARATION
            | SyntaxKind::GENERATOR_FUNCTION_DECLARATION
            | SyntaxKind::ARKTS_FUNCTION_DECLARATION
            | SyntaxKind::FUNCTION_SIGNATURE => {
                let item = Item::new(node.clone());
                Some(SpanSignature {
                    declaration: crate::syntax::ast::content_span(&node),
                    kind: SignatureKind::Function,
                    return_type: item.return_type().map(|ty| ty.span()),
                    params: parameter_spans(item.parameters()),
                })
            }
            // `const f = () => …` / `const f = function () { … }`: the initializer
            // is the declaration `getResolvedSignature` reports for a call through
            // that name.
            SyntaxKind::VARIABLE_DECLARATOR => {
                let initializer = crate::syntax::ast::unwrap_node(&initializer_node(&node)?);
                match initializer.kind() {
                    SyntaxKind::ARROW_FUNCTION => {
                        let atom = crate::syntax::ast::atom_of_node(&initializer)?;
                        let parts = atom.arrow_parts()?;
                        Some(SpanSignature {
                            declaration: crate::syntax::ast::content_span(&initializer),
                            kind: SignatureKind::Arrow,
                            return_type: parts.return_type().map(|ty| ty.span()),
                            params: arrow_parameter_spans(&parts),
                        })
                    }
                    SyntaxKind::FUNCTION_EXPRESSION => {
                        let atom = crate::syntax::ast::atom_of_node(&initializer)?;
                        let parts = atom.function_parts()?;
                        Some(SpanSignature {
                            declaration: crate::syntax::ast::content_span(&initializer),
                            kind: SignatureKind::Function,
                            return_type: parts.return_type().map(|ty| ty.span()),
                            params: parameter_spans(parts.parameters()),
                        })
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The signature of the member `name` on a declaration, or on one of its
    /// bases.
    fn member_signature(&self, declaration: SpanKey, name: &str) -> Option<SpanSignature> {
        let mut visited: Vec<SpanKey> = Vec::new();
        self.member_signature_from(declaration, name, &mut visited)
    }

    fn member_signature_from(
        &self,
        declaration: SpanKey,
        name: &str,
        visited: &mut Vec<SpanKey>,
    ) -> Option<SpanSignature> {
        if visited.contains(&declaration) {
            return None;
        }
        visited.push(declaration);
        if let Some(signature) = self.declared_member_signature(declaration, name) {
            return Some(signature);
        }
        for base in self.base_types(declaration) {
            if let Some(next) = base.symbol {
                if let Some(found) = self.member_signature_from(next, name, visited) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// The signature a class method or an interface method signature declares.
    fn declared_member_signature(&self, declaration: SpanKey, name: &str) -> Option<SpanSignature> {
        let (item, kind) = self.declaration_item(declaration)?;
        for member in item.members() {
            let member_kind = member.class_element_kind();
            if member.name().as_deref() != Some(name) {
                continue;
            }
            match kind {
                // `MethodDefinitionKind::Method` only: a constructor / accessor is
                // not what the old arm's `declared_member_signature` matches.
                ItemKind::Class | ItemKind::Component | ItemKind::Struct
                    if member_kind == ClassElementKind::Method =>
                {
                    // `signature_of_function(method.value)`: the `oxc` declaration
                    // is the method's `Function` node — from the `(` / `<T>` of the
                    // call signature through the end of the body.
                    let call_start = self
                        .member_node_start
                        .get(&member.span().0)
                        .and_then(crate::syntax::ast::signature_of)
                        .map(|signature| crate::syntax::ast::content_span(&signature).0)
                        .unwrap_or(member.span().0);
                    return Some(SpanSignature {
                        declaration: (call_start, member.span().1),
                        kind: SignatureKind::Function,
                        return_type: member.return_type().map(|ty| ty.span()),
                        params: parameter_spans(member.parameters()),
                    });
                }
                ItemKind::Interface if member_kind == ClassElementKind::Method => {
                    return Some(SpanSignature {
                        declaration: member.span(),
                        kind: SignatureKind::MethodSignature,
                        return_type: member.return_type().map(|ty| ty.span()),
                        params: parameter_spans(member.parameters()),
                    });
                }
                _ => {}
            }
        }
        None
    }

    // ── contextual type ────────────────────────────────────────────────────

    /// The type an expression is expected to have — `getContextualType`, read off
    /// the **position** the expression sits in rather than computed.
    ///
    /// `None` is "this position declares no type", which is what keeps an object
    /// literal untyped. The answer is computed once per restored subtree
    /// ([`TypedSemantics::record_context_tree`]): only a cast's operand and a
    /// parenthesized expression inherit the context they are written in — every
    /// other operand has an operator node between it and the context on the `oxc`
    /// side, which is exactly the old arm's `_ => return None` arm.
    pub(crate) fn contextual_type(&self, expression: SpanKey) -> Option<LiteType<'a>> {
        match self.context_answers.get(&expression) {
            Some(Some((lite, _))) => Some(lite.clone()),
            _ => None,
        }
    }

    /// The declaration the contextual type's name binds to — the `oxc` arm's
    /// `LiteType::Named::symbol` read as a span.
    pub(crate) fn contextual_binding(&self, expression: SpanKey) -> Option<SpanKey> {
        match self.context_answers.get(&expression) {
            Some(Some((_, binding))) => *binding,
            _ => None,
        }
    }

    /// The contextual answer of the expression carrier `expression`, walking the
    /// semantic ancestors the old arm walks: a declaration's annotation, an
    /// argument's parameter type, a `return`'s function annotation, an assignment's
    /// symbol annotation.
    fn context_above(
        &self,
        expression: &crate::syntax::generated::SyntaxNode,
    ) -> Option<(LiteType<'a>, Option<SpanKey>)> {
        let query = crate::syntax::ast::content_span(expression);
        let mut current = expression.clone();
        let mut steps = 0usize;
        loop {
            let parent = self.parent_of.get(&current)?.clone();
            if parent.kind() == SyntaxKind::EXPRESSION {
                // The expression chain: only a cast tail is a wrapper the old arm
                // looks through; any other tail (`+`, `.`, `(`, …) is a semantic
                // node between the operand and its context.
                let operation = crate::syntax::ast::structural_children(&parent).any(|child| {
                    child.kind() == SyntaxKind::_EXPR_TAIL
                        && !matches!(
                            crate::syntax::ast::unwrap_node(&child).kind(),
                            SyntaxKind::AS_EXPRESSION | SyntaxKind::SATISFIES_EXPRESSION
                        )
                });
                if operation {
                    return None;
                }
                current = parent;
                continue;
            }
            if is_grammar_wrapper(parent.kind()) {
                current = parent;
                continue;
            }
            steps += 1;
            if steps > 8 {
                return None;
            }
            match parent.kind() {
                // `const o: T = …`, `let o: T = …`, `for (const o: T of …)`,
                // `x: T = …` in a class body.
                SyntaxKind::VARIABLE_DECLARATOR
                | SyntaxKind::PUBLIC_FIELD_DEFINITION
                | SyntaxKind::PROPERTY_SIGNATURE => {
                    let annotation = annotation_type_span(&parent)?;
                    return self.type_lite_answer(annotation);
                }
                // `f({ … })`: the argument's own position in the callee's
                // parameter list decides.
                SyntaxKind::CALL_EXPRESSION => {
                    let index = argument_index(&parent, query)?;
                    // The arguments node, not the call tail: `f<T>(…)` writes the
                    // type arguments beside the argument list, so the two spans
                    // differ there and only the argument list's span is the key.
                    let arguments =
                        crate::syntax::ast::child_of_kind(&parent, &[SyntaxKind::ARGUMENTS])?;
                    let call = *self
                        .call_of_arguments
                        .get(&crate::syntax::ast::content_span(&arguments))?;
                    let annotation = self.param_type_span(call, index)?;
                    return self.type_lite_answer(annotation);
                }
                // `return { … }`: the enclosing function's return annotation.
                SyntaxKind::RETURN_STATEMENT => return self.enclosing_return_answer(&parent),
                // `x = { … }`.
                SyntaxKind::ASSIGNMENT_EXPRESSION => {
                    let occurrence = assignment_target_span(&parent)?;
                    // `symbol_of(target)` then `annotation_of(symbol)`: the name
                    // resolves to its declaration, and that declaration's
                    // annotation is the context.
                    let declaration = self.symbols.resolve(occurrence)?;
                    let annotation = self.declaration_annotation(declaration.span)?;
                    return self.type_lite_answer(annotation);
                }
                // `@Name({ … })`: a decorator and its argument list are a call on
                // the `oxc` side, so the parameter type decides there too.
                SyntaxKind::DECORATOR => {
                    let index = argument_index(&parent, query)?;
                    let arguments =
                        crate::syntax::ast::child_of_kind(&parent, &[SyntaxKind::ARGUMENTS])?;
                    let call = *self
                        .call_of_arguments
                        .get(&crate::syntax::ast::content_span(&arguments))?;
                    let annotation = self.param_type_span(call, index)?;
                    return self.type_lite_answer(annotation);
                }
                // `({ … } as T)` / `({ … })`: the context is the one outside the
                // wrapper.
                SyntaxKind::AS_EXPRESSION
                | SyntaxKind::SATISFIES_EXPRESSION
                | SyntaxKind::TYPE_ASSERTION
                | SyntaxKind::PARENTHESIZED_EXPRESSION => current = parent,
                _ => return None,
            }
        }
    }

    /// The return annotation of the function a `return` belongs to.
    fn enclosing_return_answer(
        &self,
        start: &crate::syntax::generated::SyntaxNode,
    ) -> Option<(LiteType<'a>, Option<SpanKey>)> {
        let mut current = start.clone();
        let mut steps = 0usize;
        loop {
            steps += 1;
            if steps > 24 {
                return None;
            }
            current = self.parent_of.get(&current)?.clone();
            if is_grammar_wrapper(current.kind()) {
                continue;
            }
            if current.kind() == SyntaxKind::ARROW_FUNCTION {
                let atom = crate::syntax::ast::atom_of_node(&current)?;
                let parts = atom.arrow_parts()?;
                let annotation = parts.return_type()?;
                return self.type_lite_answer(annotation.span());
            }
            let Some(signature) = crate::syntax::ast::signature_of(&current) else {
                if current.kind() == SyntaxKind::PROGRAM {
                    return None;
                }
                continue;
            };
            let annotation = crate::syntax::ast::return_type_of(&signature)?;
            return self.type_lite_answer(annotation.span());
        }
    }

    // ── member flags ───────────────────────────────────────────────────────

    /// The flags the binder gives the member symbol of `a.b` in `a.b = rhs` — the
    /// two bits `isMethodAssignment2` reads (`typescript.js:160461`) — or `None`
    /// when the reference's own `trueSymbolAtLocation2(a.b)` reaches no symbol
    /// either.
    pub(crate) fn assigned_member_flags(&self, base: SpanKey, rhs: SpanKey) -> Option<MemberFlags> {
        let node = self.node_at.get(&base)?;
        if !is_identifier_node(node) {
            return None;
        }
        let declaration = self.typed.resolve(base)?;
        if !self.is_function_symbol(declaration) {
            return None;
        }
        // `if (rootExpr…flags & 2097152 /* Alias */) return;` — an imported name is
        // somebody else's declaration.
        let flags = self.flags_of(declaration)?;
        if flags.intersects(SymbolFlagSet::IMPORT) || flags.intersects(SymbolFlagSet::TYPE_IMPORT) {
            return None;
        }
        Some(MemberFlags {
            method: self.is_function_like(rhs),
            assignment: true,
        })
    }

    /// `isFunctionSymbol` (`binder.ts:17083`): the declaration is a **function
    /// declaration**, or a variable declaration whose initializer is
    /// function-like.
    pub(crate) fn is_function_symbol(&self, declaration: SpanKey) -> bool {
        let Some(declarations) = self.typed.declarations(declaration) else {
            return false;
        };
        declarations.iter().any(|entry| match entry.kind {
            SymbolKind::Function => true,
            SymbolKind::Variable => self
                .declaration_node_at(entry.span)
                .and_then(|node| {
                    (node.kind() == SyntaxKind::VARIABLE_DECLARATOR)
                        .then(|| initializer_node(node))
                        .flatten()
                })
                .is_some_and(|initializer| {
                    self.is_function_like(crate::syntax::ast::content_span(&initializer))
                }),
            _ => false,
        })
    }

    /// `isFunctionLikeDeclaration(getAssignedExpandoInitializer(node))`: a function
    /// expression, an arrow function, or an immediately invoked one.
    pub(crate) fn is_function_like(&self, expression: SpanKey) -> bool {
        let Some(node) = self
            .expression_node(expression)
            .or_else(|| self.node_at.get(&expression))
        else {
            return false;
        };
        if node.kind() != SyntaxKind::EXPRESSION {
            return matches!(
                node.kind(),
                SyntaxKind::FUNCTION_EXPRESSION | SyntaxKind::ARROW_FUNCTION
            );
        }
        let Some(expression) = Expr::new(node) else {
            return false;
        };
        let tree = expression.tree();
        let atom_is_function = |tree: &ExprTree| {
            matches!(
                tree,
                ExprTree::Atom(atom)
                    if matches!(
                        crate::syntax::ast::atom_of_node(atom.raw()).and_then(|atom| atom.kind()),
                        Some(crate::syntax::ast::AtomKind::FunctionExpression)
                            | Some(crate::syntax::ast::AtomKind::ArrowFunction)
                    )
            )
        };
        if atom_is_function(&tree) {
            return true;
        }
        matches!(
            &tree,
            ExprTree::Suffix(suffix)
                if suffix.operator() == crate::syntax::ast::SuffixOp::Call
                    && atom_is_function(suffix.base())
        )
    }

    /// How a call's callee is spelled, read off the restored expression tree.
    ///
    /// The old arm's `unwrapped_callee` looks through parentheses; the restored
    /// tree keeps a parenthesized operand as an atom, so the same three callee
    /// shapes are recognised here.
    fn callee_of(&self, tree: &ExprTree) -> SpannedCallee {
        match tree {
            ExprTree::Atom(node) => {
                let Some(atom) = crate::syntax::ast::atom_of_node(node.raw()) else {
                    return SpannedCallee::Other;
                };
                if atom.is_parenthesized() {
                    return match atom.parenthesized() {
                        Some(inner) => self.callee_of(&inner.tree()),
                        None => SpannedCallee::Other,
                    };
                }
                match atom.kind() {
                    Some(crate::syntax::ast::AtomKind::Identifier) => {
                        SpannedCallee::Name(atom.span())
                    }
                    _ => SpannedCallee::Other,
                }
            }
            // `f<T>(…)`: the instantiation step is not part of the callee's name.
            ExprTree::Suffix(suffix)
                if suffix.operator() == crate::syntax::ast::SuffixOp::Instantiation =>
            {
                self.callee_of(suffix.base())
            }
            ExprTree::Suffix(suffix)
                if suffix.operator() == crate::syntax::ast::SuffixOp::Member =>
            {
                let Some(member) = suffix.member_name() else {
                    return SpannedCallee::Other;
                };
                let owner = suffix.base();
                if let ExprTree::Atom(node) = owner {
                    if crate::syntax::ast::atom_of_node(node.raw()).and_then(|atom| atom.kind())
                        == Some(crate::syntax::ast::AtomKind::This)
                    {
                        return SpannedCallee::ThisMember { member };
                    }
                }
                SpannedCallee::Member {
                    owner: owner.span(),
                    member,
                }
            }
            _ => SpannedCallee::Other,
        }
    }

    // ── shared readers ─────────────────────────────────────────────────────

    /// Whether the typed arm indexes a type node at this span (the gate's
    /// addressed/unaddressed split).
    pub(crate) fn has_type_node(&self, span: SpanKey) -> bool {
        self.type_nodes.contains_key(&span)
    }

    /// Whether the typed arm has a contextual answer at this span (a carrier node
    /// or a recorded restored subtree).
    pub(crate) fn context_addressed(&self, span: SpanKey) -> bool {
        self.context_answers.contains_key(&span) || self.node_at.contains_key(&span)
    }

    /// Whether the typed arm indexes any node at this span.
    pub(crate) fn has_node(&self, span: SpanKey) -> bool {
        self.node_at.contains_key(&span)
    }

    /// The `Ty` at a node span, when the span is a type node.
    fn ty_at(&self, span: SpanKey) -> Option<Ty> {
        let node = self.type_nodes.get(&span)?;
        Ty::new(node)
    }

    /// The `LiteType` of a type node span — the S8 reading, which is the one
    /// production uses.
    fn type_lite_at(&self, span: SpanKey) -> Option<LiteType<'a>> {
        self.lite.type_lite(oxc_span(span))
    }

    /// A type node's [`LiteType`] and the declaration its name binds to. A shape
    /// the S8 reader does not classify answers `Unknown` — the old arm's
    /// `type_lite` arm does the same, and the contextual-type answer must keep
    /// that.
    fn type_lite_answer(&self, span: SpanKey) -> Option<(LiteType<'a>, Option<SpanKey>)> {
        let lite = self.type_lite_at(span).unwrap_or(LiteType::Unknown);
        let binding = self.lite.bound_declaration(oxc_span(span)).map(span_key);
        Some((lite, binding))
    }

    /// The `LiteType` of an expression span — the S8 reading.
    fn expression_lite(&self, span: SpanKey) -> Option<LiteType<'a>> {
        self.lite.lite_type_of(oxc_span(span))
    }

    /// The declaration node behind a declaration span (its own node or the
    /// `declare` wrapper's), when the index knows it.
    fn declaration_node_at(&self, span: SpanKey) -> Option<&crate::syntax::generated::SyntaxNode> {
        self.declaration_nodes.get(&span)
    }

    /// The written annotation of a declaration: the `TYPE` child of its
    /// `TYPE_ANNOTATION`, as its span.
    fn declaration_annotation(&self, declaration: SpanKey) -> Option<SpanKey> {
        let node = self.declaration_node_at(declaration)?;
        annotation_type_span(node)
    }

    /// `flags` of the symbol a declaration span answers.
    fn flags_of(&self, declaration: SpanKey) -> Option<SymbolFlagSet> {
        self.typed.flags(declaration)
    }

    fn name_has_flag(&self, declaration: SpanKey, flag: SymbolFlagSet) -> bool {
        self.flags_of(declaration)
            .is_some_and(|flags| flags.contains(flag))
    }

    /// The `type A = …` right-hand side of a declaration, as its `TYPE` span.
    fn alias_type(&self, declaration: SpanKey) -> Option<SpanKey> {
        let node = self.declaration_node_at(declaration)?;
        if node.kind() != SyntaxKind::TYPE_ALIAS_DECLARATION {
            return None;
        }
        let ty = crate::syntax::ast::child_of_kind(node, &[SyntaxKind::TYPE])?;
        Some(crate::syntax::ast::content_span(&ty))
    }

    /// A type node's written name and the declaration it binds to — the right
    /// segment for a qualified name (`type_name_parts`'s answer), `None` for a
    /// spelling the old arm does not resolve (`ns.A` names no declaration of its
    /// own there either).
    fn type_name_parts(&self, ty: &Ty) -> Option<(String, Option<SpanKey>)> {
        use crate::syntax::ast::TyForm;
        match ty.form() {
            TyForm::Identifier => {
                let head = crate::syntax::ast::unwrap_node(ty.head()?.raw());
                let span = first_type_identifier_span(&head)?;
                let name = self.source.get(span.0..span.1)?.to_owned();
                Some((name, self.resolved_declaration(span)))
            }
            TyForm::Generic => {
                let head = crate::syntax::ast::unwrap_node(ty.head()?.raw());
                let inner =
                    crate::syntax::ast::child_of_kind(&head, &[SyntaxKind::_TYPE_IDENTIFIER])?;
                let span = first_type_identifier_span(&inner)?;
                let name = self.source.get(span.0..span.1)?.to_owned();
                Some((name, self.resolved_declaration(span)))
            }
            TyForm::Nested => {
                let head = crate::syntax::ast::unwrap_node(ty.head()?.raw());
                let span = last_type_identifier_span(&head)?;
                let name = self.source.get(span.0..span.1)?.to_owned();
                Some((name, None))
            }
            _ => None,
        }
    }

    /// [`TypedSemantics::type_name_parts`]'s declaration half, for the sendable
    /// decision table (which asks "does the name bind here" first).
    fn type_name_symbol(&self, ty: &Ty) -> Option<SpanKey> {
        self.type_name_parts(ty).and_then(|(_, symbol)| symbol)
    }

    /// Whether a declaration node carries a decorator with this name — how an
    /// ArkUI `struct` / `@Sendable` class is recognised.
    fn declaration_has_decorator(
        &self,
        node: &crate::syntax::generated::SyntaxNode,
        name: &str,
    ) -> bool {
        let item = Item::new(node.clone());
        item.decorators()
            .any(|decorator| decorator.name().as_deref() == Some(name))
    }
}

/// The declared types of a formal parameter list, in order — the old arm's
/// `parameter_signatures`.
#[cfg(feature = "syntax")]
fn parameter_spans(parameters: crate::syntax::ast::Parameters) -> Vec<SpanSignatureParam> {
    parameters
        .map(|parameter| {
            // A defaulted parameter's annotation sits on the assignment target on
            // the `oxc` side (`AssignmentPattern`), which is not the pattern
            // `parameter_signatures` reads, so a default answers no annotation —
            // measured on `loadConfig(item: ConfigData, needUpdated: boolean = true)`.
            let defaulted = parameter.default_value().is_some();
            SpanSignatureParam {
                annotation: if defaulted {
                    None
                } else {
                    parameter.type_annotation().map(|ty| ty.span())
                },
                rest: parameter.is_rest(),
                optional: parameter.is_optional(),
            }
        })
        .collect()
}

/// The declared types of an arrow's parameter list, in order.
#[cfg(feature = "syntax")]
fn arrow_parameter_spans(parts: &crate::syntax::ast::ArrowParts) -> Vec<SpanSignatureParam> {
    parts
        .params()
        .iter()
        .map(|parameter| {
            let defaulted = parameter
                .parameter()
                .is_some_and(|held| held.default_value().is_some());
            SpanSignatureParam {
                annotation: if defaulted {
                    None
                } else {
                    parameter.type_annotation().map(|ty| ty.span())
                },
                rest: parameter.is_rest(),
                optional: parameter.is_optional(),
            }
        })
        .collect()
}

/// The `oxc` span of a [`SpanKey`] — the byte range the S8 readers take.
#[cfg(feature = "syntax")]
fn oxc_span(span: SpanKey) -> Span {
    Span::new(span.0 as u32, span.1 as u32)
}

/// Is this node kind a grammar wrapper rather than a semantic ancestor?
#[cfg(feature = "syntax")]
fn is_grammar_wrapper(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::EXPRESSION
            | SyntaxKind::_EXPR_HEAD
            | SyntaxKind::_EXPR_TAIL
            | SyntaxKind::_EXPRESSIONS
            | SyntaxKind::_INITIALIZER
            | SyntaxKind::ARGUMENTS
            | SyntaxKind::_LHS_EXPRESSION
            | SyntaxKind::PATTERN
            | SyntaxKind::_FORMAL_PARAMETER
            | SyntaxKind::STATEMENT
            | SyntaxKind::DECLARATION
            | SyntaxKind::_MODULE
    )
}

/// The `: T` annotation of a declaration node, as the `TYPE` node's span.
#[cfg(feature = "syntax")]
fn annotation_type_span(node: &crate::syntax::generated::SyntaxNode) -> Option<SpanKey> {
    let annotation = crate::syntax::ast::child_of_kind(node, &[SyntaxKind::TYPE_ANNOTATION])?;
    let ty = crate::syntax::ast::child_of_kind(&annotation, &[SyntaxKind::TYPE])?;
    Some(crate::syntax::ast::content_span(&ty))
}

/// The `EXPRESSION` a variable declarator initializes with.
#[cfg(feature = "syntax")]
fn initializer_node(
    declarator: &crate::syntax::generated::SyntaxNode,
) -> Option<crate::syntax::generated::SyntaxNode> {
    let initializer = crate::syntax::ast::child_of_kind(declarator, &[SyntaxKind::_INITIALIZER])?;
    crate::syntax::ast::child_of_kind(&initializer, &[SyntaxKind::EXPRESSION])
}

/// The position of the argument containing `span` in a call's argument list.
#[cfg(feature = "syntax")]
fn argument_index(call: &crate::syntax::generated::SyntaxNode, span: SpanKey) -> Option<usize> {
    let arguments = crate::syntax::ast::child_of_kind(call, &[SyntaxKind::ARGUMENTS])?;
    for (index, argument) in crate::syntax::ast::structural_children(&arguments).enumerate() {
        let range = argument.text_range();
        let argument_span = (
            u32::from(range.start()) as usize,
            u32::from(range.end()) as usize,
        );
        if argument_span.0 <= span.0 && span.1 <= argument_span.1 {
            return Some(index);
        }
    }
    None
}

/// The identifier an assignment target names, as its token span.
#[cfg(feature = "syntax")]
fn assignment_target_span(assignment: &crate::syntax::generated::SyntaxNode) -> Option<SpanKey> {
    // `ASSIGNMENT_EXPRESSION` is one `_EXPR_TAIL` of the enclosing `EXPRESSION`;
    // the left-hand side is that expression's head.
    let tail = assignment.parent()?;
    let expression = match tail.kind() {
        SyntaxKind::_EXPR_TAIL => tail.parent()?,
        _ => tail,
    };
    let head = crate::syntax::ast::child_of_kind(&expression, &[SyntaxKind::_EXPR_HEAD])?;
    let node = crate::syntax::ast::unwrap_node(&head);
    // The old arm accepts `AssignmentTarget::AssignmentTargetIdentifier` only:
    // `[a, b] = …` and `o.x = …` are other targets there and answer no context.
    // The head alone is not enough — a member chain's head is still the base name —
    // so the expression must have exactly one tail and that tail is the
    // assignment itself.
    if node.kind() != SyntaxKind::_IDENTIFIER {
        return None;
    }
    let mut tails = crate::syntax::ast::structural_children(&expression)
        .filter(|child| child.kind() == SyntaxKind::_EXPR_TAIL);
    let tail = tails.next()?;
    if tails.next().is_some()
        || crate::syntax::ast::unwrap_node(&tail).kind() != SyntaxKind::ASSIGNMENT_EXPRESSION
    {
        return None;
    }
    first_identifier_span(&node)
}

/// Whether the node at a base-expression span is a name.
#[cfg(feature = "syntax")]
fn is_identifier_node(node: &crate::syntax::generated::SyntaxNode) -> bool {
    let node = crate::syntax::ast::unwrap_node(node);
    node.kind() == SyntaxKind::_IDENTIFIER
} // ─────────────────────────────────────────────────────────────────────────────
  // C8 gate — sendable, resolved signature, contextual type and member flags,
  // per query, on one source text
  // ─────────────────────────────────────────────────────────────────────────────
  //
  // Each sub-gate is one family of the batch's criterion:
  //
  // * **sendable** — for every `oxc` `TSType` node: `isSendableType` and
  //   `isSendableClassOrInterface(getTypeAtLocation(typeNode))`; for every
  //   expression: `expression_is_sendable_class_or_interface`; for every class /
  //   interface declaration: `isSendableClassOrInterface(symbol)`;
  // * **resolved signature** — for every `oxc` `CallExpression`, the declaration
  //   the call resolves to, its written return type and its parameter list;
  // * **contextual type** — for every expression, `getContextualType`'s answer;
  // * **member flags** — for every `a.b = rhs` assignment, the two bits
  //   `isMethodAssignment2` reads.
  //
  // A span the typed base cannot address is counted (`typed-absent`), and is a
  // difference only when the old arm answers something. Parse failures on either
  // base and typed recovery regions are counted apart, never as agreement. The
  // tests assert every difference bucket is zero; the signature's declaration-kind
  // and declaration-span conventions are reported in their own buckets because the
  // old arm points at the `oxc` `Function` node a class method's body hangs from
  // while the typed facade's handle is the method's own node.
#[cfg(all(test, feature = "syntax"))]
mod c8_gate {
    use super::*;
    use oxc_ast::ast::{AssignmentTarget, CallExpression, Expression, TSType};
    use oxc_ast::AstKind;

    fn corpus(extension: &str) -> Vec<std::path::PathBuf> {
        fn walk_dir(dir: &std::path::Path, extension: &str, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if metadata.is_dir() {
                    walk_dir(&path, extension, out);
                } else if metadata.is_file()
                    && path.extension().and_then(|found| found.to_str()) == Some(extension)
                {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"),
            extension,
            &mut out,
        );
        out.sort();
        out
    }

    fn text_at(source: &str, span: SpanKey) -> &str {
        source.get(span.0..span.1).unwrap_or("")
    }

    fn typed_signature_kind(kind: SignatureKind) -> &'static str {
        match kind {
            SignatureKind::Function => "Function",
            SignatureKind::Arrow => "Arrow",
            SignatureKind::Method => "Method",
            SignatureKind::MethodSignature => "MethodSignature",
        }
    }

    fn oxc_signature_kind(kind: AstKind<'_>) -> &'static str {
        match kind {
            AstKind::Function(_) => "Function",
            AstKind::ArrowFunctionExpression(_) => "Arrow",
            AstKind::TSMethodSignature(_) => "MethodSignature",
            _ => "Other",
        }
    }

    type SignatureShape = (Option<SpanKey>, Vec<(Option<SpanKey>, bool, bool)>);

    fn oxc_signature_shape(signature: &Signature<'_>) -> SignatureShape {
        (
            signature.return_type.map(|ty| span_key(ty.span())),
            signature
                .params
                .iter()
                .map(|parameter| {
                    (
                        parameter.annotation.map(|ty| span_key(ty.span())),
                        parameter.rest,
                        parameter.optional,
                    )
                })
                .collect(),
        )
    }

    fn typed_signature_shape(signature: &SpanSignature) -> SignatureShape {
        (
            signature.return_type,
            signature
                .params
                .iter()
                .map(|parameter| (parameter.annotation, parameter.rest, parameter.optional))
                .collect(),
        )
    }

    #[test]
    fn c8_sendable_agrees_per_node() {
        struct SendableProbe<'a, 'b> {
            types: &'b SemanticTypes<'a>,
            types_answers: Vec<(SpanKey, bool, bool)>,
            expression_answers: Vec<(SpanKey, bool)>,
        }

        impl<'a, 'b> SendableProbe<'a, 'b> {
            fn record_type(&mut self, ty: &TSType<'a>) {
                let span = span_key(ty.span());
                let sendable = self.types.is_sendable_type(ty);
                let class_or_interface = self.types.type_node_is_sendable_class_or_interface(ty);
                self.types_answers
                    .push((span, sendable, class_or_interface));
            }
        }

        impl<'a> oxc_ast_visit::Visit<'a> for SendableProbe<'a, '_> {
            fn visit_ts_type(&mut self, it: &TSType<'a>) {
                self.record_type(it);
                oxc_ast_visit::walk::walk_ts_type(self, it);
            }

            fn visit_expression(&mut self, it: &Expression<'a>) {
                let span = span_key(it.span());
                let sendable = self.types.expression_is_sendable_class_or_interface(it);
                self.expression_answers.push((span, sendable));
                oxc_ast_visit::walk::walk_expression(self, it);
            }
        }

        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut type_nodes = 0usize;
        let mut type_absent = 0usize;
        let mut type_absent_answered = 0usize;
        let mut type_differ = 0usize;
        let mut type_samples: Vec<String> = Vec::new();
        let mut class_differ = 0usize;
        let mut class_samples: Vec<String> = Vec::new();
        let mut expression_nodes = 0usize;
        let mut expression_absent_answered = 0usize;
        let mut expression_differ = 0usize;
        let mut expression_samples: Vec<String> = Vec::new();
        let mut declaration_nodes = 0usize;
        let mut declaration_absent = 0usize;
        let mut declaration_differ = 0usize;
        let mut declaration_samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                let mut probe = SendableProbe {
                    types: &types,
                    types_answers: Vec::new(),
                    expression_answers: Vec::new(),
                };
                oxc_ast_visit::Visit::visit_program(&mut probe, &parsed.program);
                for (span, oxc_sendable, oxc_class_or_interface) in probe.types_answers {
                    type_nodes += 1;
                    if !typed.has_type_node(span) {
                        type_absent += 1;
                        if oxc_sendable || oxc_class_or_interface {
                            type_absent_answered += 1;
                        }
                        continue;
                    }
                    let typed_sendable = typed.is_sendable_type(span);
                    if oxc_sendable != typed_sendable {
                        type_differ += 1;
                        if type_samples.len() < 20 {
                            type_samples.push(format!(
                                "{}: span={:?} text={:?} oxc={} typed={}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_sendable,
                                typed_sendable
                            ));
                        }
                    }
                    let typed_class_or_interface =
                        typed.type_node_is_sendable_class_or_interface(span);
                    if oxc_class_or_interface != typed_class_or_interface {
                        class_differ += 1;
                        if class_samples.len() < 20 {
                            class_samples.push(format!(
                                "{}: span={:?} text={:?} oxc={} typed={}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_class_or_interface,
                                typed_class_or_interface
                            ));
                        }
                    }
                }
                for (span, oxc_sendable) in probe.expression_answers {
                    expression_nodes += 1;
                    if !typed.has_node(span) {
                        if oxc_sendable {
                            expression_absent_answered += 1;
                        }
                        continue;
                    }
                    let typed_sendable = typed.expression_is_sendable_class_or_interface(span);
                    if oxc_sendable != typed_sendable {
                        expression_differ += 1;
                        if expression_samples.len() < 20 {
                            expression_samples.push(format!(
                                "{}: span={:?} text={:?} oxc={} typed={}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_sendable,
                                typed_sendable
                            ));
                        }
                    }
                }
                for symbol in types.scoping().symbol_ids() {
                    let Some(node) = types.class_or_interface_node(symbol) else {
                        continue;
                    };
                    declaration_nodes += 1;
                    let span = span_key(types.kind_of(node).span());
                    if typed.declaration_node_at(span).is_none() {
                        declaration_absent += 1;
                        continue;
                    }
                    let oxc_answer = types.is_sendable_class_or_interface(symbol);
                    let typed_answer = typed.is_sendable_class_or_interface(span);
                    if oxc_answer != typed_answer {
                        declaration_differ += 1;
                        if declaration_samples.len() < 20 {
                            declaration_samples.push(format!(
                                "{}: {} span={:?} oxc={} typed={}",
                                path.display(),
                                types.symbol_name(symbol),
                                span,
                                oxc_answer,
                                typed_answer
                            ));
                        }
                    }
                }
            }
        }
        println!(
            "C8-SEND total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C8-SEND types={type_nodes} type-absent={type_absent} type-absent-answered={type_absent_answered} sendable-differ={type_differ} class-or-interface-differ={class_differ} expressions={expression_nodes} expression-absent-answered={expression_absent_answered} expression-differ={expression_differ} declarations={declaration_nodes} declaration-absent={declaration_absent} declaration-differ={declaration_differ}"
        );
        for sample in &type_samples {
            println!("C8-SEND-TYPE {sample}");
        }
        for sample in &class_samples {
            println!("C8-SEND-CLASS {sample}");
        }
        for sample in &expression_samples {
            println!("C8-SEND-EXPR {sample}");
        }
        for sample in &declaration_samples {
            println!("C8-SEND-DECL {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            type_absent_answered, 0,
            "the typed arm cannot address {type_absent_answered} type node(s) the old arm answers"
        );
        assert_eq!(
            type_differ, 0,
            "the arms differ on {type_differ} isSendableType answer(s)"
        );
        assert_eq!(
            class_differ, 0,
            "the arms differ on {class_differ} isSendableClassOrInterface(typeNode) answer(s)"
        );
        assert_eq!(
            expression_absent_answered, 0,
            "the typed arm cannot address {expression_absent_answered} expression(s) the old arm answers"
        );
        assert_eq!(
            expression_differ, 0,
            "the arms differ on {expression_differ} sendable expression answer(s)"
        );
        assert_eq!(
            declaration_differ, 0,
            "the arms differ on {declaration_differ} isSendableClassOrInterface(symbol) answer(s)"
        );
    }

    #[test]
    fn c8_signatures_agree_per_call() {
        type SignatureAnswers = Vec<(SpanKey, Option<(SpanKey, &'static str, SignatureShape)>)>;

        struct CallProbe<'a, 'b> {
            types: &'b SemanticTypes<'a>,
            answers: SignatureAnswers,
        }

        impl<'a> oxc_ast_visit::Visit<'a> for CallProbe<'a, '_> {
            fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
                let span = span_key(it.span);
                let answer = self.types.resolved_signature(it).map(|signature| {
                    (
                        span_key(signature.declaration.span),
                        oxc_signature_kind(signature.declaration.kind),
                        oxc_signature_shape(&signature),
                    )
                });
                self.answers.push((span, answer));
                oxc_ast_visit::walk::walk_call_expression(self, it);
            }
        }

        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut calls = 0usize;
        let mut present_differ = 0usize;
        let mut present_samples: Vec<String> = Vec::new();
        let mut shape_differ = 0usize;
        let mut shape_samples: Vec<String> = Vec::new();
        let mut kind_differ = 0usize;
        let mut kind_samples: Vec<String> = Vec::new();
        let mut declaration_differ = 0usize;
        let mut declaration_samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                let mut probe = CallProbe {
                    types: &types,
                    answers: Vec::new(),
                };
                oxc_ast_visit::Visit::visit_program(&mut probe, &parsed.program);
                for (span, oxc_answer) in probe.answers {
                    calls += 1;
                    let typed_answer = typed.resolved_signature(span).map(|signature| {
                        (
                            signature.declaration,
                            typed_signature_kind(signature.kind),
                            typed_signature_shape(&signature),
                        )
                    });
                    match (oxc_answer, typed_answer) {
                        (None, None) => {}
                        (Some(oxc), Some(typed)) => {
                            if oxc.2 != typed.2 {
                                shape_differ += 1;
                                if shape_samples.len() < 20 {
                                    shape_samples.push(format!(
                                        "{}: call={:?} oxc={:?} typed={:?}",
                                        path.display(),
                                        text_at(&text, span),
                                        oxc.2,
                                        typed.2
                                    ));
                                }
                            }
                            if oxc.1 != typed.1 {
                                kind_differ += 1;
                                if kind_samples.len() < 20 {
                                    kind_samples.push(format!(
                                        "{}: call={:?} oxc={} typed={} decl={:?} text={:?}",
                                        path.display(),
                                        text_at(&text, span),
                                        oxc.1,
                                        typed.1,
                                        typed.0,
                                        text_at(&text, typed.0)
                                    ));
                                }
                            }
                            if oxc.0 != typed.0 {
                                declaration_differ += 1;
                                if declaration_samples.len() < 20 {
                                    declaration_samples.push(format!(
                                        "{}: call={:?} kind={}/{}, oxc-decl={:?} text={:?}, typed-decl={:?} text={:?}",
                                        path.display(),
                                        text_at(&text, span),
                                        oxc.1,
                                        typed.1,
                                        oxc.0,
                                        text_at(&text, oxc.0),
                                        typed.0,
                                        text_at(&text, typed.0)
                                    ));
                                }
                            }
                        }
                        (oxc_answer, typed_answer) => {
                            present_differ += 1;
                            if present_samples.len() < 20 {
                                present_samples.push(format!(
                                    "{}: call={:?} oxc={:?} typed={:?}",
                                    path.display(),
                                    text_at(&text, span),
                                    oxc_answer.map(|answer| answer.1),
                                    typed_answer.map(|answer| answer.1)
                                ));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "C8-SIG total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C8-SIG calls={calls} presence-differ={present_differ} shape-differ={shape_differ} kind-differ={kind_differ} declaration-differ={declaration_differ}"
        );
        for sample in &present_samples {
            println!("C8-SIG-PRESENT {sample}");
        }
        for sample in &shape_samples {
            println!("C8-SIG-SHAPE {sample}");
        }
        for sample in &kind_samples {
            println!("C8-SIG-KIND {sample}");
        }
        for sample in &declaration_samples {
            println!("C8-SIG-DECL {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            present_differ, 0,
            "the arms differ on {present_differ} resolved-signature presence"
        );
        assert_eq!(
            shape_differ, 0,
            "the arms differ on {shape_differ} return type / parameter list"
        );
        assert_eq!(
            kind_differ, 0,
            "the arms differ on {kind_differ} declaration kind(s)"
        );
        assert_eq!(
            declaration_differ, 0,
            "the arms name {declaration_differ} different declaration span(s)"
        );
    }

    #[test]
    fn c8_contextual_agrees_per_expression() {
        /// The span of a node that is an `oxc` `Expression` variant — the node ids
        /// `contextual_type_of_node` is asked with in production. Enumerated by
        /// node rather than by a visitor because the old arm's `contextual_type`
        /// (the span-keyed entry) resolves a span to one node, and an `Argument`
        /// shares its expression's span; the production call is the id-based one.
        fn expression_span(kind: AstKind<'_>) -> Option<oxc_span::Span> {
            match kind {
                AstKind::BooleanLiteral(it) => Some(it.span),
                AstKind::NullLiteral(it) => Some(it.span),
                AstKind::NumericLiteral(it) => Some(it.span),
                AstKind::BigIntLiteral(it) => Some(it.span),
                AstKind::RegExpLiteral(it) => Some(it.span),
                AstKind::StringLiteral(it) => Some(it.span),
                AstKind::TemplateLiteral(it) => Some(it.span),
                AstKind::IdentifierReference(it) => Some(it.span),
                AstKind::MetaProperty(it) => Some(it.span),
                AstKind::Super(it) => Some(it.span),
                AstKind::ArrayExpression(it) => Some(it.span),
                AstKind::ArrowFunctionExpression(it) => Some(it.span),
                AstKind::AssignmentExpression(it) => Some(it.span),
                AstKind::AwaitExpression(it) => Some(it.span),
                AstKind::BinaryExpression(it) => Some(it.span),
                AstKind::CallExpression(it) => Some(it.span),
                AstKind::ChainExpression(it) => Some(it.span),
                AstKind::Class(it) => Some(it.span),
                AstKind::ComputedMemberExpression(it) => Some(it.span),
                AstKind::ConditionalExpression(it) => Some(it.span),
                AstKind::Function(it) => Some(it.span),
                AstKind::ImportExpression(it) => Some(it.span),
                AstKind::LogicalExpression(it) => Some(it.span),
                AstKind::NewExpression(it) => Some(it.span),
                AstKind::ObjectExpression(it) => Some(it.span),
                AstKind::ParenthesizedExpression(it) => Some(it.span),
                AstKind::PrivateFieldExpression(it) => Some(it.span),
                AstKind::PrivateInExpression(it) => Some(it.span),
                AstKind::SequenceExpression(it) => Some(it.span),
                AstKind::StaticMemberExpression(it) => Some(it.span),
                AstKind::TaggedTemplateExpression(it) => Some(it.span),
                AstKind::ThisExpression(it) => Some(it.span),
                AstKind::UnaryExpression(it) => Some(it.span),
                AstKind::UpdateExpression(it) => Some(it.span),
                AstKind::YieldExpression(it) => Some(it.span),
                AstKind::TSAsExpression(it) => Some(it.span),
                AstKind::TSSatisfiesExpression(it) => Some(it.span),
                AstKind::TSTypeAssertion(it) => Some(it.span),
                AstKind::TSNonNullExpression(it) => Some(it.span),
                AstKind::TSInstantiationExpression(it) => Some(it.span),
                _ => None,
            }
        }

        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut expressions = 0usize;
        let mut absent_answered = 0usize;
        let mut absent_samples: Vec<String> = Vec::new();
        let mut differ = 0usize;
        let mut samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                let mut seen: HashSet<SpanKey> = HashSet::new();
                for node in types.nodes().iter() {
                    let Some(oxc_span) = expression_span(node.kind()) else {
                        continue;
                    };
                    let span = span_key(oxc_span);
                    if !seen.insert(span) {
                        continue;
                    }
                    let oxc_answer = types
                        .contextual_type_of_node(node.id())
                        .map(|lite| lite_key(&lite));
                    expressions += 1;
                    if !typed.context_addressed(span) {
                        if oxc_answer.is_some() {
                            absent_answered += 1;
                            if absent_samples.len() < 20 {
                                absent_samples.push(format!(
                                    "{}: span={:?} text={:?} oxc={:?}",
                                    path.display(),
                                    span,
                                    text_at(&text, span),
                                    oxc_answer
                                ));
                            }
                        }
                        continue;
                    }
                    let typed_answer = typed.contextual_type(span).map(|lite| {
                        let mut key = lite_key(&lite);
                        // The old base puts the declaration in
                        // `LiteType::Named::symbol`; this base answers it with a
                        // span (`contextual_binding`), so the bound-ness half is
                        // read from there.
                        key.bound = typed.contextual_binding(span).is_some();
                        key
                    });
                    if oxc_answer != typed_answer {
                        differ += 1;
                        if samples.len() < 20 {
                            samples.push(format!(
                                "{}: span={:?} text={:?} oxc={:?} typed={:?}",
                                path.display(),
                                span,
                                text_at(&text, span),
                                oxc_answer,
                                typed_answer
                            ));
                        }
                    }
                }
            }
        }
        println!(
            "C8-CTX total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C8-CTX expressions={expressions} absent-answered={absent_answered} differ={differ}"
        );
        for sample in &absent_samples {
            println!("C8-CTX-ABSENT {sample}");
        }
        for sample in &samples {
            println!("C8-CTX-DIFF {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            absent_answered, 0,
            "the typed arm cannot address {absent_answered} expression(s) the old arm answers"
        );
        assert_eq!(differ, 0, "the arms differ on {differ} contextual type(s)");
    }

    #[test]
    fn c8_member_flags_agree_per_assignment() {
        type FlagAnswers = Vec<(SpanKey, SpanKey, Option<(bool, bool)>)>;

        struct FlagsProbe<'a, 'b> {
            types: &'b SemanticTypes<'a>,
            answers: FlagAnswers,
        }

        impl<'a> oxc_ast_visit::Visit<'a> for FlagsProbe<'a, '_> {
            fn visit_assignment_expression(&mut self, it: &oxc_ast::ast::AssignmentExpression<'a>) {
                if let AssignmentTarget::StaticMemberExpression(member) = &it.left {
                    let answer = self
                        .types
                        .assigned_member_flags(&member.object, &it.right)
                        .map(|flags| (flags.method, flags.assignment));
                    self.answers.push((
                        span_key(member.object.span()),
                        span_key(it.right.span()),
                        answer,
                    ));
                }
                oxc_ast_visit::walk::walk_assignment_expression(self, it);
            }
        }

        let mut total = 0usize;
        let mut both = 0usize;
        let mut oxc_rejected = 0usize;
        let mut typed_rejected = 0usize;
        let mut typed_recovered = 0usize;
        let mut assignments = 0usize;
        let mut absent_answered = 0usize;
        let mut absent_samples: Vec<String> = Vec::new();
        let mut differ = 0usize;
        let mut samples: Vec<String> = Vec::new();
        for extension in ["ts", "ets"] {
            for path in corpus(extension) {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                total += 1;
                let allocator = oxc_allocator::Allocator::default();
                let parsed =
                    oxc_parser::Parser::new(&allocator, &text, oxc_span::SourceType::ts()).parse();
                if !parsed.errors.is_empty() {
                    oxc_rejected += 1;
                    continue;
                }
                let typed = match TypedSemantics::new(&text) {
                    Ok(typed) => typed,
                    Err(_) => {
                        typed_rejected += 1;
                        continue;
                    }
                };
                if !SyntaxTree::parse(&text)
                    .map(|tree| tree.errors().is_empty())
                    .unwrap_or(false)
                {
                    typed_recovered += 1;
                }
                both += 1;
                let types = SemanticTypes::new(&parsed.program);
                let mut probe = FlagsProbe {
                    types: &types,
                    answers: Vec::new(),
                };
                oxc_ast_visit::Visit::visit_program(&mut probe, &parsed.program);
                for (base, rhs, oxc_answer) in probe.answers {
                    assignments += 1;
                    if !typed.has_node(base) {
                        if oxc_answer.is_some() {
                            absent_answered += 1;
                            if absent_samples.len() < 20 {
                                absent_samples.push(format!(
                                    "{}: base={:?} text={:?} oxc={:?}",
                                    path.display(),
                                    base,
                                    text_at(&text, base),
                                    oxc_answer
                                ));
                            }
                        }
                        continue;
                    }
                    let typed_answer = typed
                        .assigned_member_flags(base, rhs)
                        .map(|flags| (flags.method, flags.assignment));
                    if oxc_answer != typed_answer {
                        differ += 1;
                        if samples.len() < 20 {
                            samples.push(format!(
                                "{}: base={:?} text={:?} rhs={:?} oxc={:?} typed={:?}",
                                path.display(),
                                base,
                                text_at(&text, base),
                                text_at(&text, rhs),
                                oxc_answer,
                                typed_answer
                            ));
                        }
                    }
                }
            }
        }
        println!(
            "C8-FLAGS total={total} both={both} oxc-rejected={oxc_rejected} typed-rejected={typed_rejected} typed-recovered={typed_recovered}"
        );
        println!(
            "C8-FLAGS assignments={assignments} absent-answered={absent_answered} differ={differ}"
        );
        for sample in &absent_samples {
            println!("C8-FLAGS-ABSENT {sample}");
        }
        for sample in &samples {
            println!("C8-FLAGS-DIFF {sample}");
        }
        assert!(both > 0, "the gate compared no file");
        assert_eq!(
            absent_answered, 0,
            "the typed arm cannot address {absent_answered} assignment base(s) the old arm answers"
        );
        assert_eq!(differ, 0, "the arms differ on {differ} member flag word(s)");
    }
}
