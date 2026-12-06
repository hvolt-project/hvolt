//! `semantic_types`: the symbol table, the declaration reading and the type **text** — the
//! primitives the ArkTS rules that are not purely syntactic need, and nothing beyond them.
//!
//! `work/spec/semantic_gap.md` §1 splits every `tsTypeChecker` call the reference linter makes
//! into three classes: ① 符号 (which declaration a name binds to, what its flags are), ②
//! 类型**文本** (the name and arity written in an annotation) and ③ 类型计算
//! (`isTypeAssignableTo`, `getContextualType`, `typeToTypeNode`). 20 of the 32 "needs a semantic
//! engine" rules only need ① and ②, and this module answers those two off hvolt's own typed
//! tree: the symbol table and declaration index ([`TypedSymbols`]) and the member / heritage /
//! constant / declaration-graph readings ([`TypedSemantics`]), both keyed by a byte range
//! ([`SpanKey`]) instead of by an AST node.
//!
//! What this module deliberately does not do: compute a type. [`LiteType`] is a *reading of the
//! source text* — the name in an annotation, the kind of an initializer literal — not a type
//! object. Anything that needs assignability, contextual typing, generic instantiation or
//! `typeToTypeNode` stays out of here and out of the linter (spec §1 class ③, §5 第 5 步).
//!
//! The one computation that is here is P3 of that spec (§4.2): an expression's **literal** kind
//! ([`TypedLiteTypes::lite_type_of`]) and the constant its initializer folds to
//! ([`TypedSemantics::const_value`]). Both stay readings of the tokens — `1` is a number, `-1` is
//! a number because `-` of a number is, `1 + 1` folds to `2` — and neither is assignability,
//! contextual typing, generic instantiation or `typeToTypeNode`.
//!
//! Positions. Every query is span-based, and a span is a byte range into the source text: the
//! checker path's same-length rewrites (`ets_checker::parser_view`) keep an offset meaning the
//! same thing on every side.

// A query layer, not a caller: each rule takes the subset it needs, so an unused query is the
// normal state here rather than a sign that something was left behind.
#![allow(dead_code)]

#[cfg(feature = "syntax")]
use std::collections::HashMap;

/// A byte range in the source text.
///
/// The local spelling of an AST node's range: two `u32` offsets, so a position can be carried
/// in a plain data type without borrowing the tree it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl Span {
    pub(crate) fn new(start: u32, end: u32) -> Span {
        Span { start, end }
    }
}

/// The identity a symbol table assigns to one symbol.
///
/// Only the number is kept: the typed arm addresses a symbol by its declaration span
/// ([`SpanKey`]) instead, so this stays an opaque handle inside the shared data types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SymbolId(u32);

impl SymbolId {
    pub(crate) fn index(self) -> u32 {
        self.0
    }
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

/// `SENDABLE_DECORATOR` / `SENDABLE_INTERFACE` (`typescript.js:160014-160015`): the decorator
/// `hasSendableDecorator` (`:161656`) compares by name, and the interface `isISendableInterface`
/// (`:161687`) resolves a sendable inheritance chain to.
const SENDABLE_DECORATOR_NAME: &str = "Sendable";
const SENDABLE_INTERFACE_NAME: &str = "ISendable";

/// How many `type A = B` hops [`TypedSemantics::is_sendable_type`] follows before calling the
/// chain a cycle. The reference would recurse until the stack runs out.
const SENDABLE_ALIAS_DEPTH: usize = 8;

/// The built-in symbols the runtime installs that no declaration in the file introduces.
///
/// The reference recognises one (`handleIdentifier`, `typescript.js:164189` → `:164193`): the
/// module object `globalThis`, whose symbol carries `Module|Transient` and whose text is
/// `globalThis`. A symbol table holds only names a declaration bound, so "the built-in" is
/// exactly *the name that resolved to nothing* — the reading
/// the symbol table answers for SDK names, narrowed to the one spelling the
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
/// The earlier base gives class and interface members no symbols at all, so both bits are *reconstructed* from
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

/// `ToInt32`, the conversion the bitwise operators and `~` fold through.
#[allow(clippy::cast_possible_truncation)]
fn to_int32(number: f64) -> i32 {
    number as i32
}
// ─────────────────────────────────────────────────────────────────────────────
// S8 — the typed-AST base for `LiteType`
// ─────────────────────────────────────────────────────────────────────────────
//
// `TYPED-AST-DESIGN` §4.3 fixes `LiteType` as "annotation → 8 variants": a pure
// function whose output must be **identical, variant for variant**, whichever base
// reads it. S8 does not change the enum or the decision table; it reads them off the
// typed tree instead of the earlier AST, keyed by byte range instead of by node.
//
// [`TypedLiteTypes`] answers three questions from `crate::syntax` and nothing else:
// the same text in, the same eight variants out.
//
// **The one field that cannot cross.** `LiteType::Named { symbol }` holds a symbol
// handle of the earlier base. A base with no such semantic model cannot mint one, so
// this base fills it with `None` and answers the binding question with the declaring
// node's span ([`TypedLiteTypes::binding_of`]). That is not a loss for any consumer:
// `arkts_linter` reads `symbol` in exactly two ways — "is this name bound in this
// file" and, when it is, "hand me that declaration" — and both are answered by a
// span.

#[cfg(feature = "syntax")]
pub(crate) struct TypedLiteTypes<'a> {
    inner: crate::syntax::query::lite::LiteTypes<'a>,
}

#[cfg(feature = "syntax")]
impl<'a> TypedLiteTypes<'a> {
    /// Read one file the way the typed reader does: the input is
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
    /// the declaring node (the span the symbol table hands back for a symbol).
    pub(crate) fn symbol_type(&self, declaration: Span) -> Option<LiteType<'a>> {
        self.inner
            .symbol_type((declaration.start as usize, declaration.end as usize))
            .map(|answer| answer.lite)
    }

    /// The declaration a name occurrence resolves to — the answer the earlier base
    /// spelled as `LiteType::Named { symbol: Some(id) }`.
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
/// `LiteType` itself has no `PartialEq` (one of its fields is a symbol handle), and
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

// ─────────────────────────────────────────────────────────────────────────────
// C6 — the stage's own span identity, and the typed arm of symbols,
// redeclarations and flags
// ─────────────────────────────────────────────────────────────────────────────
//
// This section adds the **stage identity**: [`SpanKey`], a byte range into the source
// text, and [`TypedSymbols`], which answers the symbol-table questions off the typed
// tree's `Symbols` and `Declarations`.
//
// The exchange rate is one offset: an identifier's token span, a declaration node's
// content span (the facade's trim — `ast::content_span`), a scope's node span.
// Nothing here mints a `SymbolId`, and a question the typed base cannot answer is
// `None`; the arm's gaps are named, never filled in by guessing.

#[cfg(feature = "syntax")]
use crate::syntax::query::walk::{
    walk, ContainerKind, WalkClass, WalkNode, WalkStack, WalkVisitor,
};
#[cfg(feature = "syntax")]
use std::collections::HashSet;

/// A byte range `(start, end)` into the source text — the stage's own identity
/// for a name, a declaration, and everything a symbol says about it.
pub(crate) type SpanKey = (usize, usize);

/// The [`SpanKey`] of a [`Span`] — the same source offsets.
pub(crate) fn span_key(span: Span) -> SpanKey {
    (span.start as usize, span.end as usize)
}
/// The [`SpanKey`] of a [`Span`] — the same source offsets.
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

/// The bits of one symbol's flags, at the reference's own bit positions
/// (`typescript.js`'s `SymbolFlags`), so the flags compare bit for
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
    /// `SymbolFlags::Value` (`typescript.js`'s `SymbolFlags`).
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

    /// `SymbolFlags::can_be_referenced_by_value` — the reference spells it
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
        // one declaration, and the wider span is the one a declaration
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
        // the span a declaration node carries, so the comparison can find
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

    /// The built-in module object `globalThis`, read the way the symbol table reads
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
/// (`binder.ts`'s `bindSourceFile`): interfaces, type aliases and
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

    /// A declaration's identity. The declaration node for a `declare`d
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
    /// `)` — what a `CatchParameter` node covers, annotation included.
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

    /// The flags one declaration carries, in the reference's bit vocabulary.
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
    /// it), keyed by the span a declaration node carries.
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
        // the identity is the declaration's own node.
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
// C7 — the typed arm of members, heritage, constant folding and the
// declaration graph
// ─────────────────────────────────────────────────────────────────────────────
//
// C6 gave the stage an identity ([`SpanKey`]) and the typed arm of symbols. C7 adds
// the four queries the rules read off the declaration AST beside the symbol table, on
// the same identity:
//
// * **members** — a class / struct / component / interface member table with the
//   written type text ([`TypedSemantics::members`]);
// * **heritage** — the `extends` / `implements` entries
//   ([`TypedSemantics::heritage`]);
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
// (`Symbols`, `Declarations`). This arm hands out [`SpanKey`]s: a declaration is the
// span of its declaring node, a resolved name is the span of the declaration it bound
// to, an edge target is that same span, and `None` is the unanswered case (an SDK
// name, a shape the base does not read). Nothing here mints a `SymbolId`.
//
// The exchange rate is the same one C6 fixed: an identifier's token span, a
// declaration node's content span (`ast::content_span`), an expression's own byte
// range.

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
/// batch needs: every expression carrier by span (a node's identity is its byte
/// range) and every variable declarator's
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
    /// answer for a class expression too (it is a `Class` like any declaration's).
    class_expressions: HashMap<SpanKey, Item>,
    /// The C6 symbol table (scope tree + flags), for the space-filtered
    /// resolution the heritage edges need: `class A extends Shape` with an
    /// interface `Shape` is unbound in the symbol table, and C6's `resolve` is what
    /// reproduces that here.
    typed: TypedSymbols<'a>,
    /// A decorator's name token — an expression node with no typed expression
    /// node of its own: the grammar
    /// writes the name as a token of the `DECORATOR` rule, not as an `EXPRESSION`.
    decorator_names: HashSet<SpanKey>,
    /// Every restored-tree subtree's span → the fold answer, so a span an
    /// expression node addresses answers even when the typed tree has no single L0
    /// node there (`a + 15 * 2` — the `*` tail node covers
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
    /// `declared_member_signature` can reach the `_CALL_SIGNATURE` the reference
    /// reports as the declaration.
    member_node_start: HashMap<usize, crate::syntax::generated::SyntaxNode>,
    /// Every restored subtree's span → `getContextualType`'s answer for it, with
    /// the declaration the answer's name binds to (the old arm spells that binding
    /// as `LiteType::Named::symbol`).
    context_answers: HashMap<SpanKey, Option<(LiteType<'a>, Option<SpanKey>)>>,
    /// `extends` clauses of classes declared in imported files, the same map the
    /// old arm carries (see [`TypedSemantics::set_imported_bases`]).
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
            // span it shares with its own head: the earlier reader asks by span,
            // and for `-1` that node is the `UnaryExpression` whose span is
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
            // A decorator's name is an expression node in the reference; this grammar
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
                    // `@Name(args)` is a `CallExpression` in the reference; the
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
    /// once per expression node with a fresh depth counter, so every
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
    /// `declaration` — the member table read off
    /// [`Declarations`]/[`Member`](crate::syntax::ast::Member) instead of the
    /// earlier AST's body nodes.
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
                        // `new (): T` is a construct signature in the reference,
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
    /// interface declared at `declaration` — [`TypedSemantics::heritage`] read off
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
    /// not to the expression, in the reference too). Either way the name is the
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
    /// [`TypedSemantics::const_value`] read off the typed expression tree.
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
        // own root, and only the latter is the expression node's answer.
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
        // in the reference (the property's key and value are one node there), so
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
    /// the declaration graph with every handle replaced by a [`SpanKey`].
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
    /// the name `span` declares — [`TypedSemantics::base_types`] on the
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

    /// The declaration a name occurrence bound to, as a declaring-node span — the
    /// declaration node's content range.
    pub(crate) fn resolved_declaration(&self, occurrence: SpanKey) -> Option<SpanKey> {
        self.typed.resolve(occurrence)
    }

    /// The inheritance closure as names, the declaration's own name first —
    /// [`TypedSemantics::ancestor_names`] on the `SpanKey` identity.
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
    /// spelled as a whitelist of type names — [`TypedSemantics::derives_from_any`]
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
    /// old arm documents on [`TypedSemantics::set_imported_bases`].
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

/// One `extends` / `implements` edge on the stage identity — `BaseType` with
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
/// A nested name is skipped: the reference entry is a `StaticMemberExpression`
/// for it and the earlier reader answered `None`, so the shape is not an entry
/// here and is not invented.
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

/// The `f64` a `NumericLiteral` carries for this spelling, read with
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
}
// ─────────────────────────────────────────────────────────────────────────────
// C8 — the typed arm of sendable, resolved signature, contextual type and
// member flags
// ─────────────────────────────────────────────────────────────────────────────
//
// The four families the rules read besides the C7 declaration queries, on the same
// [`SpanKey`] identity:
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
//   member (`typescript.js:160461`), reconstructed the way `binder.ts` creates the
//   member.
//
// An answer here carries the node's [`SpanKey`]; a [`SpanSignature`] keeps the
// declaration / return type / parameter triple with spans, and a contextual
// [`LiteType`] is the S8 reading keyed by span (no second `LiteType` rule lives here:
// [`TypedLiteTypes`] is the one production-shaped reader). `None` stays the
// unanswered answer — an SDK name, an unresolved callee, a position that declares no
// type — and is never filled in by guessing.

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
/// of the old arm's `AstKind` in a declaration reference.
#[cfg(feature = "syntax")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignatureKind {
    Function,
    Arrow,
    Method,
    MethodSignature,
}

/// The declaration a call resolves to, on the stage identity —
/// `getResolvedSignature(call).getDeclaration()` with every handle replaced by a
/// [`SpanKey`].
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
        // the `const` keyword (`PRIMARY_TYPE > CONST_KW`), where the reference writes a type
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
                .bound_declaration(span_of_key(expression))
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
                        .bound_declaration(span_of_key(*owner))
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
                    // `signature_of_function(method.value)`: the reference declaration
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
    /// other operand has an operator node between it and the context, which is
    /// exactly the earlier reader's `_ => return None` arm.
    pub(crate) fn contextual_type(&self, expression: SpanKey) -> Option<LiteType<'a>> {
        match self.context_answers.get(&expression) {
            Some(Some((lite, _))) => Some(lite.clone()),
            _ => None,
        }
    }

    /// The declaration the contextual type's name binds to — the earlier arm's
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
                // the reference, so the parameter type decides there too.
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
        self.lite.type_lite(span_of_key(span))
    }

    /// A type node's [`LiteType`] and the declaration its name binds to. A shape
    /// the S8 reader does not classify answers `Unknown` — the old arm's
    /// `type_lite` arm does the same, and the contextual-type answer must keep
    /// that.
    fn type_lite_answer(&self, span: SpanKey) -> Option<(LiteType<'a>, Option<SpanKey>)> {
        let lite = self.type_lite_at(span).unwrap_or(LiteType::Unknown);
        let binding = self.lite.bound_declaration(span_of_key(span)).map(span_key);
        Some((lite, binding))
    }

    /// The `LiteType` of an expression span — the S8 reading.
    fn expression_lite(&self, span: SpanKey) -> Option<LiteType<'a>> {
        self.lite.lite_type_of(span_of_key(span))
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
            // the reference (`AssignmentPattern`), which is not the pattern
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

/// The [`Span`] of a [`SpanKey`] — the byte range the S8 readers take.
#[cfg(feature = "syntax")]
fn span_of_key(span: SpanKey) -> Span {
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
}
