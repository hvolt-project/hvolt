//! The input abstraction behind `ets2aim`: **one lowering, two syntax bases**.
//!
//! `work/migrate-align/ETS2AIM-TYPED.md` is the design document; this module is its first
//! implemented slice.
//!
//! ## The problem this solves
//!
//! `crate::build::lower::ets2aim::frontend::legacy::lower_program` takes the `oxc` `Program` and interleaves two
//! jobs that have different lifetimes:
//!
//! 1. **recognising** what a syntax node is (`match` on `oxc`'s 39-variant `Expression`), and
//! 2. **building** the AIM node (which AIM kind, which field, which span, which source slice).
//!
//! Job 2 is the same whichever parser produced the tree; job 1 is different by construction.
//! Feeding the same AIM out of a second base therefore means writing job 2 once and job 1
//! twice — the alternative (two independent lowerings) duplicates job 2 as well, and job 2 is
//! where every field, span and verbatim-text decision lives.
//!
//! ## Where the boundary sits, and why there
//!
//! The trait below answers exactly two questions per node: **which semantic category is this**
//! and **where does it start and end**. Payload extraction is *not* in the trait — the shared
//! lowering slices the payload out of the source with the span it was given. That is the
//! important half of the split:
//!
//! * a literal's `raw`, an identifier's `name` and a type annotation's `raw` are all
//!   `source[span]` here, so the two bases cannot disagree about them;
//! * what *can* disagree is category recognition, and that is exactly what the gate in
//!   `tests` measures, statement by statement.
//!
//! A second consequence is that the neutral vocabulary stays small: `VarKindIn` (3), the
//! expression layer `ExprIn` (one node per AIM expression shape the slice builds), the
//! statement layer `StatementIn` (3) and the module layer `ModuleIn`, plus one range-only
//! answer for the statements AIM has no node for (`AstInput::pending_declaration`). Growing
//! the slice is additive — one variant plus one arm per base — and the `match` in
//! [`lower_expression`] / [`lower_nested_statement`] is exhaustive, so a new variant cannot be
//! forgotten on the building side.
//!
//! ## Why a trait instead of a normalised node projection
//!
//! The three candidate shapes are compared in `ETS2AIM-TYPED.md` §3. A projection into a
//! third node set (`InputNode` arena) also gives "one lowering", but it allocates a parallel
//! tree and the projection has to encode every field anyway — at which point for the
//! expressions AIM already mirrors `oxc` 1:1 it is a copy of AIM with the AIM-specific fields
//! removed. A trait keeps the handles borrowed (`&'p ox::Statement<'a>` / `&'a Item`), so the
//! slice costs no allocation beyond the vectors it fills, and the shared code still owns
//! every field decision.
//!
//! ## Feature gating (the `syntax` / default-build contradiction)
//!
//! `src/syntax` only compiles under `--features syntax`; `ets2aim` compiles in the default
//! build. So this module is written so that **the abstraction, the shared lowering and the
//! `oxc` adapter are feature-free**, and only `typed_input` — the one file that says
//! `crate::syntax` — is behind `#[cfg(feature = "syntax")]`. With the feature off nothing in
//! this tree references `src/syntax`, `rowan` stays out of the dependency graph, and the
//! default build is unchanged (measured: `cargo tree | rg -c rowan` = 0, see the report §6).
#![allow(dead_code)]

use crate::aim::node as aim;
use crate::aim::span::AimSpan;

/// The `oxc`-based AIM front end, moved here from `aim::frontend` (S9-3): the AIM layer holds
/// no parser once the printer stops needing source type text, so the module lives beside the
/// shared lowering that judges it (`PIPELINE.md` section 3.10).
pub(crate) mod legacy;
/// Test-only in the `syntax` build: there the typed base is the production reader and
/// `oxc_input` is the adapter the double-input gate compares against, so nothing in the
/// non-test build names it. Gating it keeps `--features syntax` compiling no `oxc` adapter
/// (the same shape `build.rs` uses for its walker), while the default build -- which still
/// reads with `oxc` -- compiles it exactly as before.
#[cfg(any(not(feature = "syntax"), test))]
pub(crate) mod oxc_input;
#[cfg(feature = "syntax")]
pub(crate) mod typed_input;

// Test-only again: D11-6a's assembler-boundary comparison (first lowering's nodes against the
// staged text's re-lowering) is gone — D11-6b carries the transforms' spans into the nodes and
// hands them to the writer unconditionally, so nothing outside the gates renders a whole file
// any more. The rendering is still the instrument the gates use (D11-DESIGN §3.5).
#[cfg(test)]
pub(crate) mod fingerprint;
#[cfg(all(test, feature = "syntax"))]
mod tests;

// ---------------------------------------------------------------------------
// The neutral vocabulary
// ---------------------------------------------------------------------------

/// The declaration keyword, in the one vocabulary both bases can answer.
///
/// `using` / `await using` are deliberately absent: `oxc` carries them as a
/// `VariableDeclarationKind`, the typed AST has no facade answer for them yet, so admitting
/// them here would make one base answer and the other refuse.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VarKindIn {
    Var,
    Let,
    Const,
}

/// One `var` / `let` / `const` declaration: what the shared lowering needs to build an
/// [`aim::VariableDeclaration`].
///
/// `declare` is absent because it is outside the slice: both bases refuse a `declare`
/// declaration (see `oxc_input` / `typed_input`), so a file containing one is *skipped by
/// both*, not lowered differently by the two.
pub(crate) struct VarDeclIn<D> {
    pub(crate) kind: VarKindIn,
    pub(crate) declarations: Vec<D>,
    pub(crate) span: AimSpan,
}

/// One `import` binding, in the neutral vocabulary — AIM's [`aim::ImportSpecifier`] kinds.
///
/// The three kinds are the façade's own answers (`Item::import_default`, `Item::import_namespace`
/// and `Item::import_specifiers`), not a re-reading of the clause.
pub(crate) enum ImportSpecifierIn {
    /// `import { a, b as c } from 'm'` — the module's name and this file's name.
    ///
    /// `type_only` is the specifier's own spelling (`{ type a }`), a different fact from the
    /// statement's `import type` (`D11-DESIGN.md` §3.3 P6).
    Named {
        imported: String,
        local: String,
        type_only: bool,
    },
    /// `import d from 'm'`
    Default { local: String },
    /// `import * as ns from 'm'`
    Namespace { local: String },
}

/// A module declaration the slice builds as its own AIM node: the **`export` family** and
/// **`import`**.
///
/// `import` was outside the slice until the façade grew
/// `Item::import_attributes_keyword` / `Item::import_attributes` (`SYNTAX-EXPR-OPERANDS` §2):
/// before those, the `assert` / `with` clause was invisible — the statement's range covered
/// `assert { … }` and no accessor said anything about it — so answering would have built a
/// node production builds differently (`ETS2AIM-P3.md` gap G5). The clause is now answered by
/// **token kind** (`WITH_KW` / `ASSERT_KW`), and its entries by `key()` / `value()` / `span()`.
pub(crate) enum ModuleIn<E> {
    /// `import [type] <clause> from 'm' [assert|with { k: v }]`
    Import {
        span: AimSpan,
        specifiers: Vec<ImportSpecifierIn>,
        source: String,
        is_type_only: bool,
        /// `(key, cooked value, entry range)` — the cooked value is what AIM stores (the
        /// quotes are re-emitted by the back end), and it is the one payload that is not
        /// `source[span]`.
        attributes: Vec<(String, String, AimSpan)>,
        /// `"with"` / `"assert"`; `None` when the import writes no clause.
        keyword: Option<String>,
    },
    /// `export { a, b as c } [from 'm']` — the pairs are `(local, exported)`.
    ExportNamed {
        span: AimSpan,
        specifiers: Vec<(String, String)>,
        source: Option<String>,
        /// `export type { A }`. Neither base answers the clause's kind yet, so both hand
        /// `false`; the field is additive and the corpus spells `export type` zero times.
        type_only: bool,
    },
    /// `export * [as ns] from 'm'`
    ExportAll {
        span: AimSpan,
        source: String,
        exported: Option<String>,
    },
    /// `export default <expression>` — the declaration forms are outside the slice, so this
    /// variant only ever carries an expression.
    ExportDefaultExpression { span: AimSpan, expression: E },
    /// `export = <expression>`
    ExportAssignment { span: AimSpan, expression: E },
    /// `export as namespace NS`
    ExportAsNamespace { span: AimSpan, name: String },
}

/// One `export` wrapper that carries a **declaration**, in the neutral vocabulary.
///
/// AIM has a wrapper slot for exactly these shapes — `aim::ExportNamedDeclaration.declaration`
/// (`Option<Box<Declaration>>`) and `aim::ExportDefaultDeclaration.declaration`
/// (`ExportDefaultDeclarationKind::Class` / `Function`). The slice used to peel the wrapper and
/// build the bare declaration, which is why the gate's production bridge had to exclude every
/// `export <declaration>` / `export default <declaration>` / `import` statement instead of
/// comparing it; P5 removed that exclusion and these statements are compared field by field.
///
/// The payload is the **inner** declaration — the same [`VarDeclIn`] / [`DeclarationIn`] a bare
/// statement hands over — so the wrapper and the declaration are built by one code path and
/// the two bases cannot disagree about which wrapper a spelling is.
pub(crate) enum ExportIn<E, D, I> {
    /// `export const x = 1` / `export enum E {}` / `export namespace N {}`: the wrapper's own
    /// range covers `export` and the declaration, and AIM stores no specifiers and no source.
    Named {
        span: AimSpan,
        declaration: ExportedDeclIn<E, D, I>,
    },
    /// `export default class C {}` / `export default function f() {}`: only the two declaration
    /// forms. `export default <expression>` is [`ModuleIn::ExportDefaultExpression`].
    Default {
        span: AimSpan,
        declaration: ExportedDeclIn<E, D, I>,
    },
}

/// The declaration an [`ExportIn`] wrapper carries: the variable arm AIM stores as
/// `Declaration::Variable`, or one of the other declaration arms (`enum` / `function` /
/// `class` / `namespace`).
// One file's IR, alive for the length of a lowering: the largest variant is 320 bytes to the
// other's 40. Boxing it would touch every construction and pattern site in both bases for no
// measured gain (the enum is walked, not stored).
#[allow(clippy::large_enum_variant)]
pub(crate) enum ExportedDeclIn<E, D, I> {
    Variable(VarDeclIn<D>),
    Declaration(DeclarationIn<E, I>),
}

/// A type annotation, as the two spans that make one up.
///
/// AIM's [`aim::TypeAnnotation`] stores `{ raw, span }`, and the two spans are *not* the
/// same: `span` covers `: T` (`oxc`'s `TSTypeAnnotation`), `raw` is the `T` alone. Handing
/// both to the shared lowering is what keeps `raw` from being re-derived per base.
#[derive(Clone)]
pub(crate) struct TypeAnnIn {
    /// `: T` — the annotation node's own range.
    pub(crate) span: AimSpan,
    /// `T` — the type node's range; `raw` is sliced from it.
    pub(crate) type_span: AimSpan,
    /// The same type position as structured facts (S9-0). The base computes it: only it holds
    /// the syntax node (`oxc`'s `TSType` / the facade's `Ty`), so the shared lowering is never
    /// the place a fact is derived from a spelling.
    pub(crate) facts: aim::TypeFacts,
}

/// One written **binding pattern**, in the vocabulary both bases answer —
/// `aim::BindingPattern`'s five shapes with the expression payload left to the caller.
///
/// Two positions carry it, and the payload type is why it is generic:
///
/// * a **declarator** / **parameter** — `E` is the syntax base's own expression handle
///   (`DeclIn<E>`'s, exactly like the declarator's initialiser), so the shared lowering maps
///   a default's expression through [`AstInput::expression`] the same way it maps `= init`;
/// * the **left side of a destructuring assignment** — the target lives inside the
///   expression layer, so `E` is already an [`ExprIn`].
///
/// The only expression a pattern carries is a default's right-hand side (`a = 1`); every
/// other field is a name, a range or a nested pattern. `rest` is a name, not a pattern,
/// because `aim::ObjectBinding.rest` / `aim::ArrayBinding.rest` are `Option<String>` — a rest
/// element that binds anything but an identifier has no AIM shape, so both bases refuse it.
pub(crate) enum BindingPatternIn<E> {
    Identifier {
        name: String,
    },
    Object {
        /// `(key, binding)` in source order; the key is AIM's reduction of the written key
        /// (the name, or a string / numeric / computed key's source spelling).
        properties: Vec<(String, BindingPatternIn<E>)>,
        rest: Option<String>,
        span: AimSpan,
    },
    Array {
        /// One slot per written position; a hole (`[a, , b]`) is `None`.
        elements: Vec<Option<BindingPatternIn<E>>>,
        rest: Option<String>,
        span: AimSpan,
    },
    /// `a = expr` — `aim::BindingAssignment`: the binding, the default's expression and the
    /// whole `a = expr` range.
    Assignment {
        left: Box<BindingPatternIn<E>>,
        right: Box<E>,
        span: AimSpan,
    },
    /// `[a.b] = xs` — a member target, which `aim::BindingPattern` keeps as the expression it
    /// is (`Member(Expression)`).
    Member {
        expression: Box<E>,
    },
}

/// The left side of `target = right` — `aim::AssignmentTarget`'s two arms.
///
/// An identifier / member target is an ordinary expression node; a destructuring target is
/// a [`BindingPatternIn`] whose payloads are already [`ExprIn`], because this node is built
/// inside the expression layer.
pub(crate) enum AssignmentTargetIn<I> {
    Expression(Box<ExprIn<I>>),
    Pattern(BindingPatternIn<ExprIn<I>>),
}

/// One `x: T = init` declarator.
pub(crate) struct DeclIn<E> {
    /// The declared pattern: a plain name, or a destructuring one (`let { a } = x`).
    pub(crate) binding: BindingPatternIn<E>,
    pub(crate) type_annotation: Option<TypeAnnIn>,
    pub(crate) init: Option<E>,
    /// `let x!: T` — the **definite assignment assertion**. `Declarator::is_definite()`
    /// answers it as a token kind (`BANG`), which is the same question `oxc`'s
    /// `VariableDeclarator.definite` answers, so both bases hand the bit over instead of one
    /// of them refusing the declarator.
    pub(crate) definite: bool,
    pub(crate) span: AimSpan,
}

/// One expression node of the restored tree, in the vocabulary both bases answer.
///
/// The tree shape is the façade's (`ExprTree`), and every leaf question is
/// [`Atom::kind`](crate::syntax::ast::Atom::kind) — never a spelling. What is carried here is
/// exactly **one layer** of an expression: an operator and its operands as handles, so the
/// shared lowering above walks the tree and builds the AIM node once.
///
/// Two payloads are carried as values rather than as ranges, and both are forced:
///
/// * a **string literal's cooked value** (escapes decoded, quotes dropped) — that is what
///   [`aim::StringLiteral::value`] stores, and it is not `source[span]`;
/// * an **identifier's name** and a **member's property name** are carried so the two bases
///   cannot disagree about which byte range is the name (the facade answers them as `String`).
///
/// Everything else an AIM literal stores *is* a function of its range (a number's `raw` is its
/// spelling, `true`/`false` is one bit of that spelling), so those variants carry only a span.
pub(crate) enum ExprIn<I> {
    Boolean {
        span: AimSpan,
    },
    Null {
        span: AimSpan,
    },
    Numeric {
        span: AimSpan,
    },
    /// The cooked value (`'a\u0041'` → `aA`); AIM stores the cooked value.
    StringValue {
        value: String,
        span: AimSpan,
    },
    /// `/re/flags` — `raw` is the source spelling, which the span slices.
    Regex {
        span: AimSpan,
    },
    Identifier {
        name: String,
        span: AimSpan,
    },
    This {
        span: AimSpan,
    },
    /// `super` — the parent-class reference in a member body (`super.read()`,
    /// `super(...)` in a constructor).
    ///
    /// A **pure consumer-side** node: the typed façade classifies the atom as
    /// [`AtomKind::Super`](crate::syntax::ast::AtomKind::Super), `oxc` parses it as
    /// `Expression::Super`, and `aim::Super` stores only its span, so both bases answer every
    /// field. It used to fall into the `AtomKind` catch-all; that refusal is what kept the
    /// 2630 G38 constructors (whose bodies call `super(...)`) outside the slice.
    Super {
        span: AimSpan,
    },
    /// `$$x` — the ArkTS two-way-binding head (`dollar_binding_expression = dollar_dollar _
    /// primary_expression`, `grammar/typescript.abnf:1357`).
    ///
    /// The AIM node is an **identifier whose name is the atom's spelling** (`$$this`), because
    /// that is the token every other reader builds for the same bytes: the 7.0 lexer treats `$`
    /// as an identifier character (`es2panda/lexer/lexer.cpp:1522` — `LEX_CHAR_DOLLAR_SIGN` is
    /// one arm of the group that calls `kwu.ScanIdContinue()`), so `$$this` is **one**
    /// `IDENTIFIER` token, and `aim::Expression` is `oxc`'s `Expression` one-for-one
    /// (`aim/node.rs:759`), which has no two-way-binding variant. The binding's meaning
    /// therefore travels as the `$$` **prefix of the name**, the same place
    /// `process_component_build::expand_dollar_bindings` (`process_component_build.rs:2361`)
    /// reads it from. This variant exists so the shared vocabulary can say "this leaf is the
    /// `$$` head" instead of refusing the statement that holds it.
    DollarBinding {
        span: AimSpan,
    },
    Unary {
        operator: &'static str,
        argument: Box<ExprIn<I>>,
        span: AimSpan,
    },
    Await {
        argument: Box<ExprIn<I>>,
        span: AimSpan,
    },
    Yield {
        argument: Option<Box<ExprIn<I>>>,
        delegate: bool,
        span: AimSpan,
    },
    /// The arithmetic / relational / bitwise operators — the ones AIM models as `Binary`.
    Binary {
        operator: &'static str,
        left: Box<ExprIn<I>>,
        right: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `&&` / `||` / `??` — AIM models these separately (`Logical`).
    Logical {
        operator: &'static str,
        left: Box<ExprIn<I>>,
        right: Box<ExprIn<I>>,
        span: AimSpan,
    },
    StaticMember {
        object: Box<ExprIn<I>>,
        property: String,
        optional: bool,
        span: AimSpan,
    },
    ComputedMember {
        object: Box<ExprIn<I>>,
        index: Box<ExprIn<I>>,
        optional: bool,
        span: AimSpan,
    },
    Parenthesized {
        expression: Box<ExprIn<I>>,
        span: AimSpan,
    },
    Conditional {
        test: Box<ExprIn<I>>,
        consequent: Box<ExprIn<I>>,
        alternate: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `target = right` — AIM's `AssignmentTarget`, both arms: an **expression** target
    /// (identifier / member) or a **pattern** target (`[a, b] = xs` / `({ a } = x)`), which
    /// AIM stores as a `BindingPattern`.
    Assignment {
        target: AssignmentTargetIn<I>,
        operator: &'static str,
        right: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `x++` / `--x`
    Update {
        operator: &'static str,
        target: Box<ExprIn<I>>,
        prefix: bool,
        span: AimSpan,
    },
    /// `x!` — the non-null assertion.
    TsNonNull {
        expression: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `x => x + 1` / `(a: T, b) => a` / `x => { … }` — an arrow, either body spelling.
    ///
    /// The body is [`ArrowBodyIn`]: an expression-bodied arrow carries one already-lowered
    /// operand, a block-bodied arrow carries the same [`BlockIn`] a function body does.
    /// The block spelling stopped being a refusal in the G22/G27 batch — the grammar's
    /// `arrow_function` now tries `statement_block` before `expression` (TypeScript's
    /// `ConciseBody` makes `=> {` a function body, so `{}` is an empty block and not an
    /// empty object literal), and `BlockStatement::span()` / `directives()` answer the two
    /// fields production's `lower_function_body` reads off `oxc`'s `FunctionBody`.
    ///
    /// A written return type (`(a): number => a`) is inside the slice: AIM's
    /// `TypeAnnotation.span` is the `: T` range and `ArrowParts::return_type_span()` answers
    /// exactly that, while `return_type()` answers the `T` whose bytes become `raw`.
    /// `new C<T>(a, b)` — a construction.
    ///
    /// Two shapes are outside the slice on both bases: a **spread argument**
    /// (`aim::NewExpression.arguments` holds plain `Expression`s, so production panics on
    /// `new C(...xs)` rather than dropping it) and a **callee that is not an identifier, `this`
    /// or a parenthesised operand** (`Atom::new_parts().callee()` hands out the
    /// `primary_expression` as an `Atom`, and a member chain answers no `AtomKind` there).
    New {
        callee: Box<ExprIn<I>>,
        /// The written type arguments, as their own ranges — `aim::TypeAnnotation{raw: source[range], span: range}`
        /// is exactly what production stores (`type_from_span`).
        type_arguments: Vec<AimSpan>,
        arguments: Vec<ExprIn<I>>,
        span: AimSpan,
    },
    /// `f(a, ...rest)` — a call, its argument list **with spreads kept apart**.
    ///
    /// The written list is [`Argument`](crate::syntax::ast::Argument) on the typed base and
    /// `oxc::Argument` on the `oxc` base; both keep `...xs` out of the expression slot, which is
    /// why this variant has its own [`ArgumentIn`] list instead of `Vec<ExprIn>`
    /// (`ETS2AIM-P3B.md` §4.2 G19: `arguments_of` answers the expression-only view and silently
    /// shortens the arity).
    ///
    /// `type_arguments` carries the **written** type arguments as their own ranges — what
    /// production stores (`type_from_span`, `raw` = `source[range]`, `span` = the same range).
    /// `optional` is the call's own `?.` (`f?.()`), which the typed grammar cannot spell today
    /// (`SYNTAX-CALL.md` §4.3); an optional **chain** (`a?.b()`) is refused on both bases
    /// before this node is built, because `oxc` wraps it in a `ChainExpression`.
    Call {
        callee: Box<ExprIn<I>>,
        arguments: Vec<ArgumentIn<I>>,
        type_arguments: Vec<AimSpan>,
        optional: bool,
        span: AimSpan,
    },
    /// `` tag`x${y}` `` — a tagged template, which the grammar spells as a
    /// [`SuffixOp::Call`](crate::syntax::ast::SuffixOp::Call) step with a
    /// `TEMPLATE_STRING` instead of an `ARGUMENTS` node
    /// (`call_expression = [ type_arguments _ ] _ arguments / template_string`,
    /// `typescript.abnf:658`; `SYNTAX-CALL.md` §3).
    ///
    /// The payload is the quasi: its **static fragments aligned with the holes** (`quasis.len()
    /// == substitutions.len() + 1`, which is what `aim::TemplateLiteral.quasis` holds) and the
    /// hole expressions. `quasi_span` is the template's own range (backticks included) and
    /// `span` the whole call — `tag`…`` — because `aim::TaggedTemplateExpression` stores both.
    ///
    /// A hole the grammar reads as a comma sequence (`${1, 2}` is a `SEQUENCE_EXPRESSION`, not
    /// an `EXPRESSION`) is counted by the facade but has no expression, so the two lists would
    /// not line up; the typed base refuses that template rather than shorten the list.
    TaggedTemplate {
        tag: Box<ExprIn<I>>,
        quasis: Vec<String>,
        substitutions: Vec<ExprIn<I>>,
        quasi_span: AimSpan,
        span: AimSpan,
    },
    /// `` `a${x}b` `` — a **plain** template literal, not a tagged one.
    ///
    /// `LiteralValue::Template` answers the static fragments only, with no hole
    /// paired to them, so it cannot build [`aim::TemplateLiteral`]
    /// (`quasis.len() == expressions.len() + 1`). The aligned pair comes from
    /// `Atom::template_literal()` — the same reader the tagged spelling's quasi
    /// uses — so a hole is counted identically in both spellings.
    Template {
        quasis: Vec<String>,
        substitutions: Vec<ExprIn<I>>,
        span: AimSpan,
    },
    /// `[1, ...xs]` — an array literal.
    Array {
        elements: Vec<ArrayElementIn<I>>,
        span: AimSpan,
    },
    /// `x as T` / `x satisfies T` — a cast. The type is carried as its own range, which is what
    /// AIM's `TypeAnnotation` stores (`raw` = `source[range]`, `span` = the same range).
    Cast {
        expression: Box<ExprIn<I>>,
        type_span: AimSpan,
        operator: CastIn,
        span: AimSpan,
    },
    /// `{ a: 1, ...rest }` — an object literal.
    ///
    /// Two entry shapes are outside the slice on both bases, each because the facade
    /// answers a *different* thing than AIM stores rather than nothing at all:
    ///
    /// * a **method** / `get` / `set` entry — its value is a function body, which
    ///   `ObjectEntry::value()` answers as `None` (the signature-and-body family, P3B §4.1 G17);
    /// * a **shorthand** — `{ a }` writes no value expression, so `ObjectEntry::value()`
    ///   answers `None` while AIM stores the `a: a` pair (`key` plus an identifier `value`
    ///   whose range the facade does not answer separately).
    Object {
        entries: Vec<ObjectEntryIn<I>>,
        span: AimSpan,
    },
    Arrow {
        params: Vec<ParamIn<I>>,
        /// `(a): T => …` — the written return annotation, `aim::TypeAnnotation`'s two fields
        /// (`span` = the `: T` range, `type_span` = the `T`). `None` for the bare
        /// `x => …` spelling, which writes none.
        return_type: Option<TypeAnnIn>,
        /// The body — either alternative of `arrow_function`, in the vocabulary AIM's
        /// `ArrowBody` stores.
        body: ArrowBodyIn<I>,
        is_async: bool,
        span: AimSpan,
    },
    /// `a?.b` / `a?.[k]` / `a?.b()` — an optional chain, `aim::ChainExpression`'s one field
    /// plus the chain's own range.
    ///
    /// `expression` is the chain's **outermost** element, nested the way `oxc` nests it: a
    /// `ChainElement` holds the next element down as its `object` / `callee`, and the element
    /// whose step wrote `?.` carries the flag. The typed base's suffix chain is flat — one
    /// `SuffixExpression` per step, each answering `is_optional_chain()` — so its adapter folds
    /// the steps back into that nesting and wraps the outermost one here; the `oxc` adapter
    /// walks `ChainExpression.expression` down the same nesting. Both are the shape
    /// `aim::frontend`'s `lower_chain_element` already builds, which is what keeps this node
    /// comparable with the production bridge.
    Chain {
        expression: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `(1, 2)` — a parenthesized comma sequence, built as `Parenthesized(Sequence{ … })`
    /// (the shape production builds from `oxc`'s `ParenthesizedExpression { expression:
    /// SequenceExpression }`). The facade answers the operands and the sequence's own
    /// range through `Atom::parenthesized_sequence()`; the parens are the enclosing
    /// `Parenthesized` span.
    Sequence {
        expressions: Vec<ExprIn<I>>,
        span: AimSpan,
    },
    /// `<T>expr` — AIM's `TsTypeAssertion`: the operand plus the asserted **type** as its
    /// own range (`type_assertion = type_arguments _ expression`, so the range is the
    /// `TYPE` inside `TYPE_ARGUMENTS`; `raw` = `source[range]`, exactly what production's
    /// `type_from_span` stores).
    TypeAssertion {
        expression: Box<ExprIn<I>>,
        type_span: AimSpan,
        span: AimSpan,
    },
    /// `a.#hidden` — AIM's `PrivateFieldExpression`: the object, the **bare** private name
    /// (the `#` is the token's marker, not part of the name) and the step's `?.`.
    PrivateField {
        object: Box<ExprIn<I>>,
        private_name: String,
        optional: bool,
        span: AimSpan,
    },
    /// `import('m')` / `import('m', { with: … })` — AIM's `ImportExpression`: the source
    /// expression and the optional second argument, both ordinary expression nodes.
    Import {
        source: Box<ExprIn<I>>,
        options: Option<Box<ExprIn<I>>>,
        span: AimSpan,
    },
    /// `new.target` / `import.meta` — AIM's `MetaProperty`, whose only payload is the raw
    /// spelling and the range.
    MetaProperty {
        raw: String,
        span: AimSpan,
    },
    /// `function () {}` / `function* () {}` / `async function () {}` — AIM's
    /// `FunctionExpression`: the optional name, parameters, return annotation, body block and
    /// the two flags.
    Function {
        name: Option<String>,
        params: Vec<ParamIn<I>>,
        return_type: Option<TypeAnnIn>,
        body: BlockIn<I>,
        is_async: bool,
        is_generator: bool,
        span: AimSpan,
    },
    /// `class { … }` / `class C extends B { … }` in expression position — AIM's
    /// `ClassExpression`, whose only payload is a whole `ClassDeclaration` (the same one a
    /// class declaration statement builds) and the expression's own range.
    ///
    /// The payload is [`ClassIn`], not `DeclarationIn`: a class declaration's `extends` and
    /// member initialisers are answered by the syntax base's own expression handle, while
    /// this variant is reached from **inside** the expression layer, where every handle is
    /// already an [`ExprIn`]. `ClassIn` is the one class payload whose expression slots are
    /// [`ExprIn`], so the two paths build the AIM node with the same code
    /// ([`lower_class`]) instead of two.
    Class {
        class: Box<ClassIn<I>>,
        span: AimSpan,
    },
}

/// An arrow's body — `aim::ArrowBody`'s two arms.
///
/// `Expression` is one already-lowered operand. `Block` is the same [`BlockIn`] a function
/// body is, and for the same reason: TypeScript's `ConciseBody` is a `FunctionBody` when it
/// starts with `{`, so its statement list is a function body's list — the directive
/// prologue stored separately (as the **spelling**, `Directive::raw()`, which is what
/// `oxc`'s `Directive.directive` holds and what production stores) and the statements with
/// the prologue dropped. That is exactly the answer `BlockStatement::items()` /
/// `directives()` / `span()` give, and it is why this variant carries `BlockIn<I>` rather
/// than a bare `Vec<I>`.
pub(crate) enum ArrowBodyIn<I> {
    /// `x => x + 1`
    Expression(Box<ExprIn<I>>),
    /// `x => { … }`
    Block(BlockIn<I>),
}

/// One written argument of a call, in the neutral vocabulary — AIM's
/// [`aim::Argument`] two shapes.
///
/// `Spread` keeps the dots' own range (both bases answer it, and AIM's
/// [`aim::SpreadElement::span`] covers them); `Expression` is an ordinary argument.
pub(crate) enum ArgumentIn<I> {
    Expression(Box<ExprIn<I>>),
    Spread {
        argument: Box<ExprIn<I>>,
        span: AimSpan,
    },
}

/// One element of an array literal, in the neutral vocabulary.
pub(crate) enum ArrayElementIn<I> {
    Expression(Box<ExprIn<I>>),
    /// `...xs` — AIM stores it as a `SpreadElement { argument, span }`, and the span covers the
    /// dots (that is the range both bases answer).
    Spread {
        argument: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `[a, , b]` — the empty slot. Kept for completeness of the element list, but **no base
    /// produces it**: AIM would carry the comma's span and the typed base answers the gap
    /// between the commas (`ETS2AIM-P3C.md` §4 G21), so an array with a hole is outside the
    /// slice on both bases.
    Elision(AimSpan),
}

/// Which cast operator a [`ExprIn::Cast`] is — AIM has a node per operator.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CastIn {
    /// `x as T`
    As,
    /// `x satisfies T`
    Satisfies,
}

/// One entry of an object literal, in the neutral vocabulary — the two shapes AIM's
/// `ObjectProperty` can be built from.
pub(crate) enum ObjectEntryIn<I> {
    /// `key: value`. `key` is the **source spelling** for the same reason production slices it:
    /// `{ 'a': 1 }` and `{ a: 1 }` are different keys as far as the round trip is concerned.
    Pair {
        key: String,
        computed: bool,
        value: Box<ExprIn<I>>,
        /// `{ m: function () {} }` — production marks an `Init` property whose value is a
        /// function expression as a method (`aim::frontend::expression`: `method = kind == Init
        /// && matches!(value, FunctionExpression)`), so the same bit is carried here.
        method: bool,
        span: AimSpan,
    },
    /// `...argument`
    Spread {
        value: Box<ExprIn<I>>,
        span: AimSpan,
    },
    /// `{ a }` — the key and its **own token's** range: AIM stores `a: a`, and the value
    /// identifier's span is the key token's (which is what `oxc` gives both).
    Shorthand {
        key: String,
        key_span: AimSpan,
        span: AimSpan,
    },
    /// `{ m() { … } }` / `{ get a() { … } }` — a method entry: the `aim::ObjectProperty` stores
    /// a `FunctionExpression` value, and `function_span` is that node's range (the `oxc`
    /// `Function`'s, which starts **after** the key; `span` is the property's, which includes
    /// it).
    Method {
        key: String,
        computed: bool,
        kind: PropertyKindIn,
        params: Vec<ParamIn<I>>,
        return_type: Option<TypeAnnIn>,
        body: BlockIn<I>,
        is_async: bool,
        is_generator: bool,
        function_span: AimSpan,
        span: AimSpan,
    },
}

/// Which `aim::PropertyKind` an object entry or method is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropertyKindIn {
    Init,
    Get,
    Set,
}

/// One written parameter of an arrow, in the neutral vocabulary.
///
/// Five of AIM's nine `Parameter` fields are answerable this way. The other four are
/// constants for an arrow: `accessibility` / `readonly` / `is_override` are constructor
/// parameter-property modifiers the grammar allows only on a constructor.
///
/// `binding` is the parameter's [`aim::BindingPattern`] payload — a plain name, a
/// destructuring pattern (`function f({ x })` / `([a]) => …`), with the payload already
/// lowered to [`ExprIn`] because a pattern's default (`{ a = 1 }`) is an expression node
/// like the parameter's own `default`.
pub(crate) struct ParamIn<I> {
    pub(crate) binding: BindingPatternIn<ExprIn<I>>,
    pub(crate) type_annotation: Option<TypeAnnIn>,
    pub(crate) default: Option<Box<ExprIn<I>>>,
    /// `...xs`
    pub(crate) rest: bool,
    /// `x?: T`
    pub(crate) optional: bool,
    /// `constructor(public x: T)` — the accessibility modifier a **parameter property**
    /// writes. AIM stores it on `Parameter`, which is why a constructor parameter that
    /// writes one is buildable instead of a refusal (the G38 guard).
    pub(crate) accessibility: Option<AccessIn>,
    /// `constructor(readonly x: T)`
    pub(crate) readonly: bool,
    /// `constructor(override x: T)`
    pub(crate) is_override: bool,
    pub(crate) span: AimSpan,
}

/// One `AccessIn` as AIM's `Accessibility` — one mapping for the three positions that
/// carry it (a class member, a method, and a constructor parameter property).
fn accessibility_of(access: AccessIn) -> aim::Accessibility {
    match access {
        AccessIn::Public => aim::Accessibility::Public,
        AccessIn::Protected => aim::Accessibility::Protected,
        AccessIn::Private => aim::Accessibility::Private,
    }
}

/// Which method a class member is — AIM has a node kind per spelling.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MethodKindIn {
    /// `constructor(…)` — a **non-static** member named `constructor`, which is what the
    /// typed façade's `ClassElementKind::Constructor` answers and what `oxc`'s
    /// `MethodDefinitionKind::Constructor` answers; both are grammar facts, not spellings.
    Constructor,
    Method,
    /// `get x() { … }`
    Get,
    /// `set x(v) { … }`
    Set,
}

/// A written accessibility modifier: `public` / `protected` / `private`.
///
/// AIM's `Accessibility` is a three-variant enum and the façade answers the same three from
/// the `ACCESSIBILITY_MODIFIER` node (`Member::accessibility`), so the mapping is a rename.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccessIn {
    Public,
    Protected,
    Private,
}

/// One written decorator, in the neutral vocabulary — `aim::Decorator`'s four
/// fields.
///
/// The answers are the façade's own (`Decorator::name` / `is_call` /
/// `arguments` / `span`) and the `oxc` base's (`decorator.expression`, its callee
/// and its arguments), so the shared lowering builds the node once. `is_call` is
/// the bit that kept every decorated class and member outside the slice before
/// this batch: `@Foo` and `@Foo()` differ only by the parentheses, and AIM stores
/// the difference.
///
/// A **spread** argument is dropped rather than refused: it is not an
/// `aim::Expression` on either base, and production's `lower_decorator` skips it
/// the same way (`Decorator.arguments` is a `Vec<Expression>`).
pub(crate) struct DecoratorIn<I> {
    /// The spelling without `@` and without the argument list: `Entry`, `Prop`,
    /// `ns.Dec`.
    pub(crate) name: String,
    /// The written arguments, in source order, already lowered.
    pub(crate) arguments: Vec<ExprIn<I>>,
    /// `@Foo()` vs `@Foo`.
    pub(crate) is_call: bool,
    pub(crate) span: AimSpan,
}

/// One class member, in the neutral vocabulary: the two shapes the slice can build.
///
/// Two of AIM's four `ClassElement` variants are **outside the slice on both bases**:
///
/// * a **static block** (`static { … }`) — its `StaticBlock.body` is a statement list and its
///   `StaticBlock.span` is the block's own range, which is the same range a function body
///   needs and the same hole: no façade accessor hands a declaration's block out as a
///   `BlockStatement` (6 in the corpus);
/// * an **auto-accessor** (`accessor x = 1`) — `oxc` gives it a node of its own
///   (`AccessorProperty`), while the typed grammar spells it as a field carrying the
///   `ACCESSOR_KW` token (`Member::is_accessor`), so the two bases answer different AIM
///   shapes for the same source (0 in the corpus).
///
/// A method's **body** used to be a third hole, and it was the one that cost the most: 31 401
/// of the corpus's class members are methods with a body. G34 closed it — `Member::block_body()`
/// hands the body out as a `BlockStatement` — so a body-bearing method is now built from the
/// same three fields `aim::Block` stores (`span`, `directives`, `statements`), through
/// [`BlockIn`].
pub(crate) enum ClassElementIn<E, I> {
    /// A method / constructor / getter / setter — with a body when the member writes one.
    Method {
        kind: MethodKindIn,
        /// The member key as AIM stores it: the source spelling (`m`, `'m'`, `#m`, `[k]`).
        key: String,
        /// `identity<T>(input: T)` -- the written `<...>` list, one entry per parameter (its
        /// own range). AIM keeps the bytes between the angle brackets
        /// ([`aim::MethodDefinition::type_parameters`]), so the same `list_text` slice a
        /// function's list uses applies here.
        type_parameters: Vec<AimSpan>,
        /// `[key]: number` — a fact of its own in AIM, and one the typed façade has no
        /// accessor for (see `Member::name`); the two bases therefore agree only on the keys
        /// a class body actually writes (measured: 0 computed keys in the corpus).
        computed: bool,
        params: Vec<ParamIn<I>>,
        return_type: Option<TypeAnnIn>,
        /// The member's body — the [`BlockIn`] `Member::block_body()` (G34) answers.
        body: Option<BlockIn<I>>,
        is_static: bool,
        is_abstract: bool,
        is_async: bool,
        is_generator: bool,
        accessibility: Option<AccessIn>,
        /// `@Prop value = 0` / `@Builder card() {}` — one entry per written
        /// decorator, in source order.
        decorators: Vec<DecoratorIn<I>>,
        span: AimSpan,
    },
    /// `x: T = 1;` / `readonly x!: T` — a field.
    Property {
        key: String,
        computed: bool,
        type_annotation: Option<TypeAnnIn>,
        init: Option<E>,
        is_static: bool,
        readonly: bool,
        accessibility: Option<AccessIn>,
        /// `x?: T`
        optional: bool,
        /// `abstract x: T`
        is_abstract: bool,
        /// `x!: T` — the definite-assignment assertion, answered by `Member::is_definite()`
        /// (the `BANG` token kind) on the typed base and by `PropertyDefinition.definite` on
        /// the `oxc` base.
        definite: bool,
        /// `@Prop value = 0` — one entry per written decorator, in source order.
        decorators: Vec<DecoratorIn<I>>,
        span: AimSpan,
    },
    /// `static { … }` — AIM's `StaticBlock`: a bare statement list and the block's own
    /// range. The directives are not stored (`aim::StaticBlock` has no field for them, and
    /// `oxc`'s `StaticBlock` is a plain statement list).
    StaticBlock { items: Vec<I>, span: AimSpan },
}

/// One member of an `enum`: its name, its initializer as written, and its own range.
///
/// AIM's [`aim::EnumMember`] has a fourth field, `value` — the constant TypeScript gives the
/// member (`Off = 0`, `On = 1`). Today's production lowering leaves it `None` as well
/// (`aim::frontend::declaration::lower_enum`: "the value `fill_enum_initializers` writes into
/// the text today, this step leaves empty"), so the shared lowering writes `None` and the two
/// paths agree by construction. Evaluating it is `ets2aim`'s own future step, not a payload
/// either syntax base answers.
pub(crate) struct EnumMemberIn<E> {
    /// The member's name. AIM stores it without quotes, which is why the bases may only
    /// answer names they both spell the same way (see `DeclarationIn::Enum`).
    pub(crate) name: String,
    /// `B = 2` — the initializer as written, lowered through the same expression layer as
    /// every other initializer.
    pub(crate) init: Option<E>,
    pub(crate) span: AimSpan,
}

/// A declaration the slice builds as a real AIM node of its own.
///
/// `var` / `let` / `const` are **not** here: they are answered by
/// [`AstInput::variable_declaration`], which has its own declarator handle, and they were the
/// first family the slice admitted. This enum is the second one — `class` / `function` /
/// `enum` / `namespace`, one variant per AIM node — and it grows the same way the expression
/// layer did: one variant plus one arm per base, with [`lower_declaration`] exhaustive.
/// One written type parameter of a generic declaration: `<T extends U = V>`.
///
/// AIM's [`aim::TypeParameter`] stores the name, the constraint and the default as
/// `TypeAnnotation`s built from **the type's own range** (`raw` = those bytes, `span` = the same
/// range — production's `type_from_span`), plus the slot's own range. The facade answers all
/// three (`TypeParameter::name` / `constraint` / `default_type` / `span`), so nothing has to be
/// re-derived. `is_const` (`<const T>`) has no AIM field, and neither does the facade's
/// "which keyword introduced the constraint" (`ConstraintKind`): AIM keeps only the type.
pub(crate) struct TypeParamIn {
    pub(crate) name: String,
    /// The constraint **type**'s range (`U` in `T extends U`), not the slot's.
    pub(crate) constraint: Option<AimSpan>,
    /// The default **type**'s range (`V` in `T = V`).
    pub(crate) default: Option<AimSpan>,
    pub(crate) span: AimSpan,
}

/// A block a **declaration** or a **class member** writes — `aim::Block`'s three fields, read
/// from the one accessor that answers all three.
///
/// The third block in this module, after `StatementIn::Block` (a bare block statement) and an
/// arrow's body: `aim::Block.span` and `aim::Block.directives` are fields of the node, and the
/// only door to them for a declaration's block is `Item::block_body()` / `Member::block_body()`
/// (G34), which hand out the same `BlockStatement` a bare block statement answers.
///
/// `items` is the **statement list the AIM node stores**, which is not the same list on both
/// kinds of block:
///
/// * a **function / method body** stores `FunctionBody.statements`, which production reads
///   without the prologue (`FunctionBody.directives` is the other field), so the base drops
///   `directives.len()` from the front of `BlockStatement::items()` — that list *includes* the
///   prologue. The two lists are the same run of children, so the count is the split.
/// * a **namespace / module body** stores `TSModuleBlock.body`, and production's
///   `lower_module_body` drops `TSModuleBlock.directives` on the floor — so that body drops its
///   prologue too. Measured: 0 namespace bodies in the corpus write one.
pub(crate) struct BlockIn<I> {
    items: Vec<I>,
    directives: Vec<String>,
    span: AimSpan,
}

impl<I> BlockIn<I> {
    /// The block's statements (prologue already removed), its directive prologue as the
    /// **spelling** (`Directive::raw()` — the same text `oxc`'s `Directive.directive` holds),
    /// and the block's own range (braces included).
    pub(crate) fn new(items: Vec<I>, directives: Vec<String>, span: AimSpan) -> BlockIn<I> {
        BlockIn {
            items,
            directives,
            span,
        }
    }
}

/// A declaration the slice builds as a real AIM node of its own.
///
/// `var` / `let` / `const` are **not** here: they are answered by
/// [`AstInput::variable_declaration`], which has its own declarator handle, and they were the
/// first family the slice admitted. This enum is the second one — `function` / `enum` /
/// `class` / `namespace`, one variant per AIM node — and it grows the same way the expression
/// layer did: one variant plus one arm per base, with [`lower_declaration`] exhaustive.
///
/// Two type parameters because two of the families carry **statements**: a body's statement
/// list is `Vec<I>` (the base's own item handle), exactly as `StatementIn::Block` carries its
/// items. Keeping the handles in the vocabulary (rather than lowering them inside a base) is
/// what keeps job 2 — building the AIM node — in one place.
/// One `class` **body and head**, in the vocabulary both class positions answer.
///
/// `aim::ClassExpression.class` is an `aim::ClassDeclaration` — AIM has one class node, and
/// production's `lower_class` builds it for a declaration and an expression alike. This type
/// is the neutral payload that node is built from, with every expression slot already an
/// [`ExprIn`]:
///
/// * the **declaration** path fills it in the base's own adapter (mapping `extends` and each
///   member initialiser through `AstInput::expression`), and
/// * the **expression** path fills it while lowering an [`ExprIn::Class`] arm, where the
///   handles are already neutral.
///
/// Either way [`lower_class`] is the only place `aim::ClassDeclaration` is built, so a class
/// declaration and a class expression cannot drift apart.
pub(crate) struct ClassIn<I> {
    pub(crate) name: String,
    /// `class Box<T>` -- the written `<...>` list, one entry per parameter (its own range).
    /// AIM keeps the list as the source bytes between the angle brackets
    /// ([`aim::ClassDeclaration::type_parameters`]), so the shared lowering slices
    /// first..last exactly the way it does a function's list.
    pub(crate) type_parameters: Vec<AimSpan>,
    /// `@Observed class C {}` — one entry per written decorator, in source order.
    pub(crate) decorators: Vec<DecoratorIn<I>>,
    /// `extends <expression>` — `None` for a class that extends nothing.
    pub(crate) extends: Option<ExprIn<I>>,
    /// `implements I, ns.J<T>` — each entry as its own type range (`{ raw, span }`).
    pub(crate) implements: Vec<AimSpan>,
    pub(crate) members: Vec<ClassElementIn<ExprIn<I>, I>>,
    pub(crate) is_abstract: bool,
    /// `declare class` — the `declare` wrapper, not a spelling.
    pub(crate) is_declare: bool,
    pub(crate) span: AimSpan,
}

pub(crate) enum DeclarationIn<E, I> {
    /// `enum E { A, B = 2 }` / `const enum E { A }`.
    ///
    /// **The member names are the one payload the two bases answer in different spellings.**
    /// AIM stores the name itself (`a`), not the spelling (`'a'`); the typed façade answers a
    /// member's name as its name **token's text** (`Member::name`), which for a string-named
    /// member is `'a'` with the quotes. So a string-named member is refused on the `oxc` base
    /// (`TSEnumMemberName::String` / `ComputedString` / `ComputedTemplateString`), and the
    /// corpus has **0** of them (645/645 members are identifier-named, measured). The typed
    /// base cannot tell the two apart — it has no accessor for the name's *kind* — so if the
    /// corpus ever gains one, the gate turns red as a `typed only` boundary rather than
    /// silently comparing two different names.
    Enum {
        name: String,
        members: Vec<EnumMemberIn<E>>,
        /// `const enum`
        is_const: bool,
        span: AimSpan,
    },
    /// `function f<T>(a: T): T;` — a callable declaration, **with or without a body**.
    ///
    /// A function **with** a body was outside the slice on both bases until G34: the
    /// `aim::FunctionDeclaration.body` is an `aim::Block`, whose two fields are the block's own
    /// range and its directive prologue, and the façade answered the statements
    /// (`Item::block_items`) and the presence (`Item::has_block_body`) without ever handing out
    /// the block. `Item::block_body()` closes that, so the body is now read from it
    /// ([`BlockIn`]); 1203 of the corpus's 1215 function statements write one. A body whose
    /// **statements** are outside the slice still takes the whole function out of it — the
    /// declaration is admitted only when every statement in its body is.
    Function {
        name: String,
        /// `declare function f(): void;`
        is_declare: bool,
        type_parameters: Vec<TypeParamIn>,
        params: Vec<ParamIn<I>>,
        return_type: Option<TypeAnnIn>,
        /// The body, or `None` for a signature (`declare function f(): void;`).
        body: Option<BlockIn<I>>,
        is_async: bool,
        is_generator: bool,
        /// `@Sendable function f` / `@Concurrent function f` — the decorators the ArkTS
        /// grammar allows on a function declaration (`arkts_function_declaration`,
        /// `typescript.abnf:1304`). The `oxc` base answers an empty list: `oxc`'s `Function`
        /// has no decorators field, which is why the same source can only reach the typed base
        /// with one written.
        ///
        /// AIM's `FunctionDeclaration.decorators` stays empty even when this list is not: the
        /// fact these decorators state is `DirectiveFlags`, and the back end prints the
        /// directive, not the decorator.
        decorators: Vec<DecoratorIn<I>>,
        span: AimSpan,
    },
    /// `class A extends B implements I { … }` / `abstract class A { … }`.
    ///
    /// The payload is the head (name, `extends` **expression** — `extends mixin(B)` is legal,
    /// so it is lowered through the expression layer, not as a type — the `implements` types as
    /// their own ranges, `abstract` and the `declare` wrapper) plus the members this slice can
    /// build ([`ClassElementIn`]).
    ///
    /// **A class with a body-bearing member** used to be outside the slice on both bases for
    /// the same reason a function body was (no accessor handed a member's body out as a
    /// `BlockStatement`). G34 closed that; what is still outside is narrower and measured:
    /// a decorated class or member (the façade cannot answer `@Foo` vs `@Foo()`), a static
    /// block, an auto-accessor, and any member whose body has a statement the slice does not
    /// build.
    /// The class payload — see [`ClassIn`] for why it is not inlined here.
    Class(ClassIn<I>),
    /// `namespace N { … }` / `module M { … }` / `module "m" { … }` / `declare global { … }`.
    ///
    /// The four spellings differ in exactly two bits AIM stores, both answered by G35:
    /// `Item::namespace_kind()` (which keyword — `aim::NamespaceKind`) and
    /// `Item::namespace_name_is_string()` (whether the name was written as a string). The name
    /// is `Item::namespace_path()`: the bare body of a string name (`m`, no quotes — the same
    /// `module_name` reduction production applies), or the keyword's own spelling `global`.
    ///
    /// **A dotted path is outside the slice on both bases, and it is a shape difference rather
    /// than a missing accessor**: `oxc` represents `namespace A.B { … }` as nested
    /// `TSModuleDeclaration`s and production lowers the outer one with the inner declaration as
    /// its single statement, while the typed grammar keeps one declaration whose name is a
    /// `NESTED_IDENTIFIER` and one block. The two cannot be made to agree without inventing a
    /// nesting the façade does not have, so both bases refuse it. Measured: 0 of the corpus's
    /// 115 namespace declarations write a dotted name.
    Namespace {
        /// `namespace N` → `N`; `module "m"` → `m`; `declare global` → `global`.
        name: String,
        kind: NamespaceKindIn,
        /// `declare namespace D { … }` / `declare module "m" { … }` / `declare global { … }` —
        /// `oxc`'s `TSModuleDeclaration.declare`, which on the typed base is the
        /// `AMBIENT_DECLARATION` wrapper.
        is_declare: bool,
        /// `module "m" { … }` — the name was written as a string.
        name_is_string: bool,
        /// The body's statements. A namespace body has no statement list of its own in AIM —
        /// `aim::NamespaceDeclaration.body` is `Vec<aim::Statement>` — so this is the block's
        /// statement list rather than a [`BlockIn`] (there is no `aim::Block` to fill).
        items: Vec<I>,
        span: AimSpan,
    },
    /// `using a = open(), b = open();` — TS 5.2 explicit resource management
    /// (`UsingDeclaration : using [no LineTerminator here] BindingList ;`).
    ///
    /// AIM stores the binding list, the `await` bit and the declaration's range
    /// (`aim::UsingDeclaration`). `oxc` has no declaration variant for it: the keyword is
    /// `VariableDeclarationKind::Using` / `AwaitUsing` on an ordinary `VariableDeclaration`
    /// (`oxc_ast-0.75.1/src/ast/js.rs:1191`), so the `oxc` adapter splits the `using` spelling
    /// off in `declaration_in` exactly as production's `aim::frontend::declaration` does
    /// (`src/aim/frontend/declaration.rs:38`).
    ///
    /// **Both bases answer this payload.** The grammar parses `using x = y();` as one
    /// `USING_DECLARATION` (`grammar/typescript.abnf:1385`) and the façade classifies that
    /// kind (`ItemKind::UsingDeclaration`, `src/syntax/ast/stmt.rs`), so the typed base builds
    /// this payload in `typed_input::declaration_of` out of `Item::declarators()` — the same
    /// binding-list accessor a `let` uses. A wrapper (`export using` / `declare using`) stays
    /// outside the slice on both bases, which the batch report records
    /// (`work/migrate-align/USING-TYPED.md`).
    Using {
        /// The binding list, in source order, each already lowered to a [`DeclIn`].
        declarations: Vec<DeclIn<E>>,
        /// `await using` — always `false` for the `using` spelling this batch admits: the
        /// grammar rule above covers `using` only (no `await using`), so admitting `await
        /// using` here would make one base answer and the other refuse.
        is_await: bool,
        span: AimSpan,
    },
}

/// `namespace` / `module` / `declare global` — the keyword the declaration was written with,
/// mirroring `aim::NamespaceKind` (`oxc`'s `TSModuleDeclarationKind`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamespaceKindIn {
    Namespace,
    Module,
    Global,
}

/// One statement AIM has a real node for, in the neutral vocabulary.
///
/// Fifteen shapes, one per `aim::Statement` variant the slice builds: the first three (`if`, a
/// bare block, an expression statement) were the whole slice until ETS2AIM-NESTED; the rest are
/// the **nested statement family** that batch connected — `return` / `throw` / `break` /
/// `continue` / `for` / `while` / `do-while` / `switch` / `try` / `labeled` / `empty` /
/// `debugger`.
///
/// The family matters out of proportion to its own count (`ETS2AIM-SKIP-CENSUS` §5.3: `return`
/// 3305 occurrences, `for` 6, `switch` 2, `try` 57, `throw` 4 — all **nested**, `0` at top
/// level): a declaration is admitted only when every statement in its body is, so one `return`
/// in a method body used to take the whole class out of the slice
/// (`ETS2AIM-CLASS.md` §5.3: class 2370 / function 760).
///
/// Two families are still outside the slice **on both bases**, and the reasons are façade
/// answers rather than budget:
///
/// * `for … in` / `for … of`. The **binding** spelling (`for (const k in xs)`) writes the
///   keyword and the name as `_FOR_HEADER` tokens and the initialiser as an `_INITIALIZER`
///   node, while `aim::ForTarget` stores a whole `VariableDeclaration` there — so the
///   declaration's and the declarator's two ranges have no accessor. The **expression**
///   spelling (`for (o.key of xs)`) is answered by `ForInTarget::Expression` only when the
///   header wrapped the target in parentheses (`expression_in` needs an `EXPRESSION` child,
///   which `_LHS_EXPRESSION` does not hold), so a bare identifier or member target — the
///   ordinary spelling — is answered by neither accessor either.
/// * a `catch (e) { … }` clause, which has no range accessor (`CatchClause` answers
///   `parameter` / `has_parameter` / `parameter_type` / `body`, never `span`) while
///   `aim::CatchClause.span` is a field.
///
/// Both are recorded in `ETS2AIM-NESTED.md` §5 with the one-line accessor each needs; guessing
/// those ranges from the surrounding text is the shape-from-text judgement `AGENTS.md` §3 #5
/// forbids. The corpus writes **0** `for … of` and **1** `for … in` (a binding), so refusing
/// the family symmetrically loses no measured statement.
/// The left side of a `for … in` — AIM's [`aim::ForTarget`], restricted to the spelling both
/// bases answer.
///
/// The **declaration** spelling (`for (const k in xs)`) writes the keyword and the name as
/// tokens of `_FOR_HEADER` rather than as a declaration node, so the fields below are the
/// pieces of the `VariableDeclaration` + single `VariableDeclarator` AIM stores: the two
/// ranges come from the two tokens, and `oxc` answers the same two from its own declaration
/// node. The **expression** spelling is not carried: the typed facade answers it only when the
/// header parenthesised the target, and `oxc` would answer it for the ordinary spelling too —
/// so admitting it here would introduce a one-sided boundary.
pub(crate) enum ForTargetIn<E> {
    Variable {
        kind: VarKindIn,
        /// The binding identifier's range (`k`).
        name: AimSpan,
        /// `for (const k: T in xs)` — the annotation, when the grammar allows one. The corpus
        /// writes none, and both bases answer it the same way when it does.
        type_annotation: Option<TypeAnnIn>,
        /// `for (const k = v in xs)` — the initialiser, when written.
        init: Option<E>,
        /// The declaration clause's range (`const k`) — `aim::VariableDeclaration.span`.
        declaration: AimSpan,
        /// The declarator's range (`k`) — `aim::VariableDeclarator.span`.
        span: AimSpan,
    },
    /// `for (o.key in xs)` — an expression target. No base produces this today (see the type
    /// doc); the arm exists so the shared lowering is exhaustive.
    Assignment(E),
}

// Same shape as [`ExportedDeclIn`]: the largest variant is 560 bytes, and the enum exists only
// while one file is lowered — boxing would ripple through both bases' construction sites.
#[allow(clippy::large_enum_variant)]
pub(crate) enum StatementIn<I, D> {
    If {
        test: ExprIn<I>,
        consequent: I,
        alternate: Option<I>,
        span: AimSpan,
    },
    Block {
        items: Vec<I>,
        span: AimSpan,
    },
    Expression {
        expression: ExprIn<I>,
        span: AimSpan,
    },
    /// `return [argument];` — `aim::ReturnStatement`.
    Return {
        argument: Option<ExprIn<I>>,
        span: AimSpan,
    },
    /// `throw argument;` — `aim::ThrowStatement`. The rule requires an argument, so `ExprIn`
    /// rather than `Option`.
    Throw {
        argument: ExprIn<I>,
        span: AimSpan,
    },
    /// `break [label];` — `aim::BreakStatement`.
    Break {
        label: Option<String>,
        span: AimSpan,
    },
    /// `continue [label];` — `aim::ContinueStatement`.
    Continue {
        label: Option<String>,
        span: AimSpan,
    },
    /// `for (init; test; update) body` — `aim::ForStatement`.
    For {
        init: Option<ForInitIn<I, D>>,
        test: Option<ExprIn<I>>,
        update: Option<ExprIn<I>>,
        body: I,
        span: AimSpan,
    },
    /// `while (test) body` — `aim::WhileStatement`.
    While {
        test: ExprIn<I>,
        body: I,
        span: AimSpan,
    },
    /// `do body while (test);` — `aim::DoWhileStatement`.
    DoWhile {
        body: I,
        test: ExprIn<I>,
        span: AimSpan,
    },
    /// `switch (discriminant) { cases }` — `aim::SwitchStatement`.
    Switch {
        discriminant: ExprIn<I>,
        cases: Vec<SwitchCaseIn<I>>,
        span: AimSpan,
    },
    /// `try { … } catch (e) { … } finally { … }` — `aim::TryStatement`. All three parts are
    /// built: the `catch` half's `span` comes from `CatchClause::span()` (the accessor
    /// `ETS2AIM-FINAL` added), its binding from `CatchClause::parameter()` /
    /// `has_parameter()`, and its body from `CatchClause::body()`.
    Try {
        block: BlockListIn<I>,
        handler: Option<CatchClauseIn<I>>,
        finalizer: Option<BlockListIn<I>>,
        span: AimSpan,
    },
    /// `label: body` — `aim::LabeledStatement`.
    Labeled {
        label: String,
        body: I,
        span: AimSpan,
    },
    /// `;` — `aim::EmptyStatement`.
    Empty {
        span: AimSpan,
    },
    /// `debugger;` — `aim::DebuggerStatement`.
    Debugger {
        span: AimSpan,
    },
    /// `for (const k in xs) body` — AIM's `ForInStatement`. `left` is the declaration clause
    /// (the only spelling both bases answer); `right` the iterated expression; `body` the
    /// nested statement.
    ForIn {
        left: ForTargetIn<ExprIn<I>>,
        right: Box<ExprIn<I>>,
        body: I,
        span: AimSpan,
    },
    /// `with (object) body` — AIM's `WithStatement`. Both payloads are facade answers
    /// (`WithStatement::object` / `body`).
    With {
        object: Box<ExprIn<I>>,
        body: I,
        span: AimSpan,
    },
}

/// The clause a C-style `for` opens with — `aim::ForInit`'s two arms.
///
/// A **declaration** clause (`for (let i = 0; …)`) is answered with the very payload a
/// statement-level `var`/`let`/`const` answers ([`VarDeclIn`]), so the shared lowering builds
/// the AIM node through one helper for both positions; an **expression** clause
/// (`for (i = 0; …)`) is one already-lowered operand.
pub(crate) enum ForInitIn<I, D> {
    Declaration(VarDeclIn<D>),
    Expression(ExprIn<I>),
}

/// A statement list AIM stores as an `aim::Block` with **no directive prologue**: the `try`
/// block and the `finally` block.
///
/// It is not [`BlockIn`]: a function / method / namespace body is a `STATEMENT_BLOCK` too, but
/// those carry a prologue that `aim::Block.directives` stores, and production's `lower_block`
/// (the one `try` / `finally` go through) writes an empty vector — so the prologue slot is a
/// The `catch (e) { … }` half of a `try`, in the neutral vocabulary — `aim::CatchClause`'s
/// three fields.
pub(crate) struct CatchClauseIn<I> {
    /// `catch (e)` — the caught binding's name. `None` for `catch { … }`, which binds nothing
    /// (AIM's `binding` is an `Option` and production maps the absent `oxc` parameter to it).
    /// A **destructuring** binding (`catch ({ a })`) is a `BindingPattern` no base answers, so
    /// it is refused rather than flattened into one of its names.
    pub(crate) binding: Option<String>,
    /// `catch (e: Error)` -- the binding's annotation, when the clause writes one. It is a
    /// type position like a parameter's: the base answers its facts and AIM keeps them
    /// ([`aim::CatchClause::type_facts`]).
    pub(crate) type_annotation: Option<TypeAnnIn>,
    pub(crate) body: BlockListIn<I>,
    pub(crate) span: AimSpan,
}

/// constant here rather than a payload that could disagree with production.
pub(crate) struct BlockListIn<I> {
    pub(crate) items: Vec<I>,
    pub(crate) span: AimSpan,
}

/// One `case test:` / `default:` clause — `aim::SwitchCase`.
///
/// `test` is `None` for `default:`, and the façade says which spelling it is
/// (`SwitchClause::is_default`), so a `case (a, b):` whose condition answers no single
/// expression is refused by the base rather than being mistaken for `default`.
pub(crate) struct SwitchCaseIn<I> {
    pub(crate) test: Option<ExprIn<I>>,
    pub(crate) statements: Vec<I>,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// The trait
// ---------------------------------------------------------------------------

/// What a syntax base has to answer for the shared lowering below.
///
/// Three handle types, all borrowed or cheap to clone; no method returns an `oxc` or a
/// `rowan` type, so nothing downstream of this trait knows which base it is running on.
pub(crate) trait AstInput {
    /// One top-level statement.
    type Item: Clone;
    /// One variable declarator.
    type Declarator: Clone;
    /// One expression.
    type Expr: Clone;

    /// The file's top-level **statement** list, in source order, without its directive
    /// prologue (that is [`AstInput::directives`]; `oxc` splits `Program.body` from
    /// `Program.directives` the same way).
    fn items(&self) -> Vec<Self::Item>;

    /// `Some(range)` when AIM has no node for this statement and carries its source verbatim
    /// (`interface` / `type`, and the `export`-wrapped forms of both — `aim::PendingDeclaration`),
    /// `None` for every statement the other methods below answer for.
    ///
    /// The two bases therefore only have to agree on **which range** the text is; the text
    /// itself is `source[range]` here, so it cannot differ.
    fn pending_declaration(&self, item: Self::Item) -> Option<AimSpan>;

    /// `Some` when this item is a module declaration the slice builds as its own AIM node —
    /// the `export` family ([`ModuleIn`]) and `import`. `None` for everything else, including
    /// every declaration the other methods answer for: `export const x = 1` is answered by
    /// [`AstInput::exported_declaration`], so it must be `None` here.
    fn module_declaration(&self, item: Self::Item) -> Option<ModuleIn<Self::Expr>>;

    /// `Some` when this item is an `export` wrapper that carries a **declaration** — the shape
    /// AIM stores as `ExportNamed { declaration: Some(..) }` or `ExportDefault { Class |
    /// Function }`. The payload is the inner declaration, so the wrapper is built once in
    /// [`lower_statement`] and the declaration is lowered through the same
    /// [`AstInput::variable_declaration`] / [`AstInput::declaration`] answer a bare declaration
    /// gives.
    ///
    /// `None` for every other item, and in particular for `export default <expression>` (a
    /// [`ModuleIn`] answer) and for `export interface` / `export type` (a
    /// [`AstInput::pending_declaration`] answer that keeps the whole statement).
    fn exported_declaration(
        &self,
        item: Self::Item,
    ) -> Option<ExportIn<Self::Expr, Self::Declarator, Self::Item>>;

    /// The file's directive prologue (`"use shared";` …), **cooked the way `aim::AimFile`
    /// stores it**: `oxc`'s `Directive.directive` is the text between the quotes, so the typed
    /// base answers the facade's `Directive::raw()` spelling and not the decoded `value()`.
    ///
    /// This is a separate method from [`AstInput::items`] because a directive is not a
    /// statement AIM lowers — it is a file-level field (`aim::AimFile.directives`).
    fn directives(&self) -> Vec<String>;

    /// Every comment in the file, in source order, with the attachment the printer re-prints it
    /// by (`aim::AimComment`). Kept on the trait because P6 routes `aim_stage::roundtrip`
    /// through this file: a file whose comments were lost must not be printed from AIM.
    fn comments(&self) -> Vec<aim::AimComment>;

    /// The file's `@Component` / `@ComponentV2` structs. A **TypeScript** program has none — a
    /// struct is an ETS front-end fact (`ets2aim::lower_file` fills it) — so both bases answer
    /// the empty vector, which is the same value `aim::frontend::lower_program` writes for a
    /// `.ts` program.
    fn components(&self) -> Vec<aim::Component> {
        Vec::new()
    }

    /// `Some` when this item is a `var` / `let` / `const` declaration inside the slice;
    /// `None` when it is anything else (including `declare` and `using`) — `None` means
    /// *outside the slice*, and the gate treats it as a boundary, not as an answer.
    ///
    /// The item is the declaration itself. An `export` wrapper is
    /// [`AstInput::exported_declaration`]'s item, and the declaration inside it arrives here
    /// through that method, so one payload answers both spellings.
    fn variable_declaration(&self, item: Self::Item) -> Option<VarDeclIn<Self::Declarator>>;

    /// The declarator's name span, annotation, initialiser and own range.
    fn declarator(&self, declarator: Self::Declarator) -> Option<DeclIn<Self::Expr>>;

    /// `Some` when this item is one of the statement shapes the slice builds as a real AIM
    /// node ([`StatementIn`]: `if`, a bare block, an expression statement); `None` for every
    /// other statement. `None` means *outside the slice*, not *unknown*.
    fn statement(&self, item: Self::Item) -> Option<StatementIn<Self::Item, Self::Declarator>>;

    /// `Some` when this item is a declaration the slice builds as its own AIM node
    /// ([`DeclarationIn`]: `enum`, `function`, `class`, `namespace`). `None` for everything
    /// else, including the variable declarations [`AstInput::variable_declaration`] answers and
    /// the declarations the other methods answer — so the two never both answer the same item.
    /// Like [`AstInput::variable_declaration`], the item is the declaration itself; an `export`
    /// wrapper reaches this payload through [`AstInput::exported_declaration`].
    fn declaration(&self, item: Self::Item) -> Option<DeclarationIn<Self::Expr, Self::Item>>;

    /// One expression node ([`ExprIn`]), or `None` for an expression whose payload the façade
    /// does not answer — those statements stay outside the slice on **both** bases, so the
    /// gate reports them as skipped rather than as a difference.
    fn expression(&self, expression: Self::Expr) -> Option<ExprIn<Self::Item>>;
}

// ---------------------------------------------------------------------------
// The shared lowering — the only place an AIM node is built
// ---------------------------------------------------------------------------

/// `source[span]`, or `""` for a range that is not a character boundary or not in the file.
///
/// A wrong span would slice the wrong text, so this never panics: the gate compares the
/// sliced text, and a span that is out of range shows up as a difference rather than as an
/// abort (`panic = "abort"` in the release profile — a panic here would take the process).
fn text(source: &str, span: AimSpan) -> &str {
    source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("")
}

/// The source bytes between the first and the last of a written list of ranges.
///
/// S9-3 deleted the type fields, so a type-argument list, a type-parameter list and an
/// `implements` clause are kept as their source bytes: the printer rebuilds the syntax from
/// them, and the range between the first and last entry carries the separators and spaces the
/// source wrote.
fn list_text(source: &str, spans: &[AimSpan]) -> Option<String> {
    let first = spans.first()?;
    let last = spans.last()?;
    Some(text(source, AimSpan::new(first.start, last.end)).to_string())
}

/// One type position's facts, computed once by the base that read the type (S9-0); the
/// source spelling itself is not kept any more (S9-3).
fn lower_type_annotation_slot(_source: &str, annotation: Option<TypeAnnIn>) -> aim::TypeFacts {
    match annotation {
        Some(annotation) => annotation.facts,
        None => aim::TypeFacts::none(),
    }
}

/// Every comment in `source`, attached exactly where `oxc`'s lexer attaches it, so a file can
/// be printed from AIM without losing one.
///
/// This is the typed base's answer to [`AstInput::comments`]. The facade hands out no comment
/// list yet, and a comment is pure trivia — it has no syntax shape to answer — so the one input
/// both bases share, the source, is where it is read. The algorithm is `oxc`'s
/// (`oxc_parser-0.75.1/src/lexer/trivia_builder.rs`, `TriviaBuilder`), reproduced step for
/// step:
///
/// * a comment attaches as `Leading` to the **start of the next token**, unless it is a line
///   comment on the same line as the code before it (and that code is not `=` or `(`), in which
///   case it is `Trailing` and is not printed;
/// * `newlines.before` is "a newline separated it from the previous token"; `newlines.after`
///   is "a newline followed it" — always true for a line comment, and true for a block comment
///   followed by a newline;
/// * the first comment of a file starts with `saw_newline = true` (`TriviaBuilder::default`),
///   so a file-leading comment is leading.
///
/// The gate compares this list with `oxc`'s `Program.comments` over the whole corpus, which is
/// what says the reproduction is exact rather than merely plausible.
pub(crate) fn comments_in(source: &str) -> Vec<aim::AimComment> {
    use crate::build::lex::{tokenize, Kind};

    #[derive(Clone, Copy, PartialEq)]
    enum Preceding {
        Undetermined,
        Equals,
        LeftParen,
        Other,
    }

    let mut comments: Vec<aim::AimComment> = Vec::new();
    let mut processed = 0usize;
    let mut saw_newline = true;
    let mut preceding = Preceding::Undetermined;
    let mut previous_end = 0usize;
    for token in tokenize(source) {
        // `handle_newline`: the trivia between the previous token and this one.
        if source[previous_end..token.start].contains('\n') {
            if processed < comments.len() {
                if let Some(last) = comments.last_mut() {
                    last.newlines.after = true;
                }
                if !saw_newline {
                    processed = comments.len();
                }
            }
            saw_newline = true;
        }
        previous_end = token.end;
        if token.kind == Kind::Comment {
            let block = token.text.starts_with("/*");
            let mut comment = aim::AimComment {
                span: AimSpan::new(token.start as u32, token.end as u32),
                block,
                attached_to: 0,
                position: aim::CommentPosition::Trailing,
                newlines: aim::CommentNewlines {
                    before: saw_newline,
                    after: false,
                },
            };
            if !block {
                // `add_comment`: a line comment is always followed by a newline, and it is
                // trailing only when nothing separated it from the previous token.
                comment.newlines.after = true;
                if !saw_newline && !matches!(preceding, Preceding::Equals | Preceding::LeftParen) {
                    processed = comments.len() + 1;
                }
                saw_newline = true;
            }
            comments.push(comment);
        } else {
            // `handle_token`: every comment still unprocessed attaches to this token's start.
            if processed < comments.len() {
                for comment in &mut comments[processed..] {
                    comment.position = aim::CommentPosition::Leading;
                    comment.attached_to = token.start as u32;
                }
                processed = comments.len();
            }
            saw_newline = false;
            preceding = match token.kind {
                Kind::Punct if token.text == "=" => Preceding::Equals,
                Kind::Punct if token.text == "(" => Preceding::LeftParen,
                _ => Preceding::Other,
            };
        }
    }
    comments
}

/// One statement, or `None` when it is outside the slice.
pub(crate) fn lower_statement<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    item: A::Item,
) -> Option<aim::Statement> {
    if let Some(span) = input.pending_declaration(item.clone()) {
        return Some(pending_declaration(span, source));
    }
    // `export <declaration>`: AIM's wrapper slot (`ExportNamed.declaration` /
    // `ExportDefault.declaration`). The bases answer the **inner** declaration, so the wrapper
    // is built once, here, and the declaration goes through exactly the lowering a bare one
    // does.
    if let Some(export) = input.exported_declaration(item.clone()) {
        return lower_export(input, source, export);
    }
    if let Some(module) = input.module_declaration(item.clone()) {
        return lower_module_declaration(input, source, module);
    }
    if let Some(statement) = input.statement(item.clone()) {
        return lower_nested_statement(input, source, statement);
    }
    if let Some(declaration) = input.declaration(item.clone()) {
        return lower_declaration(input, source, declaration);
    }
    let declaration = input.variable_declaration(item)?;
    Some(aim::Statement::Declaration(aim::Declaration::Variable(
        lower_variable_declaration(input, source, declaration)?,
    )))
}

/// One `var` / `let` / `const` declaration as `aim::VariableDeclaration`.
///
/// Two positions answer this payload — a statement of its own and a C-style `for`'s `init`
/// clause — and both go through this one function so the two cannot build different nodes from
/// the same source. Every field is answered by both bases, `definite` (`let x!: T`) included:
/// the typed base asks `Declarator::is_definite()` (the `BANG` token kind) and the `oxc` base
/// reads `VariableDeclarator.definite`, which is the same question, so a declarator that writes
/// the assertion is a declarator both bases build.
fn lower_variable_declaration<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    declaration: VarDeclIn<A::Declarator>,
) -> Option<aim::VariableDeclaration> {
    let mut declarations = Vec::with_capacity(declaration.declarations.len());
    for declarator in declaration.declarations {
        declarations.push(lower_declarator(
            input,
            source,
            input.declarator(declarator)?,
        )?);
    }
    let kind = match declaration.kind {
        VarKindIn::Var => aim::VariableKind::Var,
        VarKindIn::Let => aim::VariableKind::Let,
        VarKindIn::Const => aim::VariableKind::Const,
    };
    Some(aim::VariableDeclaration {
        kind,
        declarations,
        // `declare` is outside the slice (`VarDeclIn` doc), so this is always `false` here;
        // the field still has to be written.
        is_declare: false,
        span: declaration.span,
    })
}

/// One declarator's payload as `aim::VariableDeclarator`.
///
/// Both declarations that carry a binding list go through this one function — `var` / `let`
/// / `const` and `using` — so the two cannot build different nodes from the same `x = init`
/// spelling. `input.declarator` already answered the base-specific payload ([`DeclIn`]); what
/// is left is the expression mapping and the one `aim::VariableDeclarator` shape.
fn lower_declarator<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    lowered: DeclIn<A::Expr>,
) -> Option<aim::VariableDeclarator> {
    let init = match lowered.init {
        Some(expression) => Some(lower_expression(
            input,
            source,
            input.expression(expression)?,
        )?),
        None => None,
    };
    let type_facts = lower_type_annotation_slot(source, lowered.type_annotation);
    Some(aim::VariableDeclarator {
        binding: lower_binding_pattern(lowered.binding, &mut |expression| {
            lower_expression(input, source, input.expression(expression)?)
        })?,
        type_facts,
        init,
        definite: lowered.definite,
        span: lowered.span,
    })
}

/// A statement AIM has no node for, carried as its own source text.
///
/// `interface` and `type` are the two: AIM models nothing about them, so the honest carrier is
/// the slice itself (`aim::PendingDeclaration` — a transitional node with its own deletion
/// condition). This is also what today's production path does, in
/// `aim::frontend::statement::lower_statements`: it keeps such a statement verbatim instead of
/// dropping it, because dropping it loses *generated* output on the way back out.
#[allow(deprecated)] // `Statement::PendingDeclaration` is that transitional carrier
fn pending_declaration(span: AimSpan, source: &str) -> aim::Statement {
    aim::Statement::PendingDeclaration(aim::PendingDeclaration {
        raw: text(source, span).to_string(),
        span,
    })
}

/// One `export` statement as its AIM node.
///
/// `None` when the payload expression is outside the slice — the gate counts that as "skipped
/// by both", exactly as it does for a variable declaration whose initialiser is composite.
fn lower_module_declaration<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    module: ModuleIn<A::Expr>,
) -> Option<aim::Statement> {
    Some(aim::Statement::ModuleDeclaration(match module {
        ModuleIn::Import {
            span,
            specifiers,
            source: from,
            is_type_only,
            attributes,
            keyword,
        } => {
            // The front end fills the **source spelling** of each binding's runtime visibility:
            // `false` inside an `import type` statement and on a `{ type X }` specifier, `true`
            // otherwise. P6 (`aim::pass::imports`) lowers that ceiling on the final code — a
            // binding the program never reads is type-only whatever the clause said
            // (`aim::node::ImportSpecifier::value_used`).
            let specifiers: Vec<aim::ImportSpecifier> = specifiers
                .into_iter()
                .map(|specifier| match specifier {
                    ImportSpecifierIn::Named {
                        imported,
                        local,
                        type_only,
                    } => aim::ImportSpecifier::Named {
                        imported,
                        local,
                        value_used: !is_type_only && !type_only,
                    },
                    ImportSpecifierIn::Default { local } => aim::ImportSpecifier::Default {
                        local,
                        value_used: !is_type_only,
                    },
                    ImportSpecifierIn::Namespace { local } => aim::ImportSpecifier::Namespace {
                        local,
                        value_used: !is_type_only,
                    },
                })
                .collect();
            // A statement with no binding (`import './x'`, `import {} from 'x'`) runs code, so it
            // is runtime referenced whatever it brings in — the reading
            // `record.rs::module_record` has always given a side-effect import.
            let runtime_referenced =
                specifiers.is_empty() || specifiers.iter().any(aim::ImportSpecifier::value_used);
            aim::ModuleDeclaration::Import(aim::ImportDeclaration {
                specifiers,
                source: from,
                is_type_only,
                runtime_referenced,
                with_entries: attributes
                    .into_iter()
                    .map(|(key, value, span)| aim::ImportAttribute { key, value, span })
                    .collect(),
                with_keyword: keyword,
                span,
            })
        }
        ModuleIn::ExportNamed {
            span,
            specifiers,
            source: from,
            type_only,
        } => aim::ModuleDeclaration::ExportNamed(aim::ExportNamedDeclaration {
            // This arm is the specifier form (`export { a, b as c } [from 'm']`) only: the
            // `export <declaration>` forms are [`ExportIn`] and [`lower_export`] fills this
            // slot with the declaration for them.
            declaration: None,
            specifiers,
            source: from,
            type_only,
            span,
        }),
        ModuleIn::ExportAll {
            span,
            source: from,
            exported,
        } => aim::ModuleDeclaration::ExportAll(aim::ExportAllDeclaration {
            source: from,
            exported,
            span,
        }),
        ModuleIn::ExportDefaultExpression { span, expression } => {
            aim::ModuleDeclaration::ExportDefault(aim::ExportDefaultDeclaration {
                declaration: aim::ExportDefaultDeclarationKind::Expression(lower_expression(
                    input,
                    source,
                    input.expression(expression)?,
                )?),
                span,
            })
        }
        ModuleIn::ExportAssignment { span, expression } => {
            aim::ModuleDeclaration::TsExportAssignment(aim::TsExportAssignment {
                expression: lower_expression(input, source, input.expression(expression)?)?,
                span,
            })
        }
        ModuleIn::ExportAsNamespace { span, name } => {
            aim::ModuleDeclaration::TsNamespaceExport(aim::TsNamespaceExportDeclaration {
                name,
                span,
            })
        }
    }))
}

/// One `export` wrapper and the declaration it carries, as the AIM module declaration the
/// wrapper is.
///
/// `aim::ExportNamedDeclaration.declaration` and `aim::ExportDefaultDeclaration.declaration`
/// are the two slots this fills. The inner declaration is lowered by the same
/// [`lower_variable_declaration`] / [`lower_declaration`] a bare declaration uses, so
/// `export const x = 1` and `const x = 1` differ in exactly the wrapper — which is the fact
/// the printed text carries.
fn lower_export<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    export: ExportIn<A::Expr, A::Declarator, A::Item>,
) -> Option<aim::Statement> {
    let (span, is_default, declaration) = match export {
        ExportIn::Named { span, declaration } => (span, false, declaration),
        ExportIn::Default { span, declaration } => (span, true, declaration),
    };
    let declaration = match declaration {
        ExportedDeclIn::Variable(variable) => {
            aim::Declaration::Variable(lower_variable_declaration(input, source, variable)?)
        }
        ExportedDeclIn::Declaration(declaration) => {
            lower_declaration_value(input, source, declaration)?
        }
    };
    let module = if is_default {
        // `export default class` / `export default function` only: the two arms
        // `aim::ExportDefaultDeclarationKind` has for a declaration.
        let declaration = match declaration {
            aim::Declaration::Class(class) => {
                aim::ExportDefaultDeclarationKind::Class(Box::new(class))
            }
            aim::Declaration::Function(function) => {
                aim::ExportDefaultDeclarationKind::Function(Box::new(function))
            }
            // `export default enum` / `export default namespace` are not TypeScript. A base
            // that admits one has a bug; refusing keeps the lowering total (the gate counts
            // the statement as skipped rather than constructing an impossible node).
            _ => return None,
        };
        aim::ModuleDeclaration::ExportDefault(aim::ExportDefaultDeclaration { declaration, span })
    } else {
        aim::ModuleDeclaration::ExportNamed(aim::ExportNamedDeclaration {
            declaration: Some(Box::new(declaration)),
            specifiers: Vec::new(),
            source: None,
            // `export class` / `export function`: a declaration form, never `export type`.
            type_only: false,
            span,
        })
    };
    Some(aim::Statement::ModuleDeclaration(module))
}

/// One declaration the slice builds as its own AIM node ([`DeclarationIn`]).
///
/// `None` when a payload is outside the slice (an initializer expression neither base can
/// name), which is the same contract as [`lower_module_declaration`]: the statement stays
/// outside the slice on both bases and the gate counts it as skipped, never as a difference.
fn lower_declaration_value<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    declaration: DeclarationIn<A::Expr, A::Item>,
) -> Option<aim::Declaration> {
    Some(match declaration {
        DeclarationIn::Enum {
            name,
            members,
            is_const,
            span,
        } => {
            let mut lowered: Vec<aim::EnumMember> = Vec::with_capacity(members.len());
            for member in members {
                let init = match member.init {
                    Some(init) => Some(lower_expression(input, source, input.expression(init)?)?),
                    None => None,
                };
                lowered.push(aim::EnumMember {
                    name: member.name,
                    init,
                    // No syntax base answers "what number does the checker give this member"
                    // — production leaves it `None` here too (`EnumMemberIn` doc).
                    value: None,
                    span: member.span,
                });
            }
            aim::Declaration::Enum(aim::EnumDeclaration {
                name,
                members: lowered,
                is_const,
                span,
            })
        }
        DeclarationIn::Function {
            name,
            is_declare,
            params,
            return_type,
            type_parameters: _type_parameters,
            body,
            is_async,
            is_generator,
            decorators,
            span,
        } => {
            // The decorator (`.ets`) or the body's own prologue (a `.ts` that already carries
            // it) — the same two readings production's `lower_function_declaration` makes.
            let directives = directive_flags(
                &decorators,
                has_prologue(&body, "use sendable"),
                has_prologue(&body, "use concurrent"),
            );
            let return_type_facts = lower_type_annotation_slot(source, return_type);
            aim::Declaration::Function(aim::FunctionDeclaration {
                name,
                is_declare,
                params: lower_parameters(input, source, params)?,
                return_type_facts,
                // `Item::block_body()` (G34) answers the body's own range and its directive
                // prologue — the two fields of `aim::Block` production reads off `FunctionBody`.
                body: match body {
                    Some(body) => Some(lower_block(input, source, body)?),
                    None => None,
                },
                is_async,
                is_generator,
                // The decorators are the source fact `directives` stores; AIM's decorator
                // list stays empty because the back end prints the directive, and printing
                // `@Sendable` back would hand `es2abc` syntax it cannot read.
                decorators: Vec::new(),
                directives,
                span,
            })
        }
        DeclarationIn::Class(class) => aim::Declaration::Class(lower_class(input, source, class)?),
        DeclarationIn::Namespace {
            name,
            kind,
            is_declare,
            name_is_string,
            items,
            span,
        } => {
            // `aim::NamespaceDeclaration.body` is a statement list, not a block: the node has
            // no `Block` of its own, so the body's statements are lowered one by one and its
            // range does not appear anywhere.
            let mut body: Vec<aim::Statement> = Vec::with_capacity(items.len());
            for item in items {
                body.push(lower_statement(input, source, item)?);
            }
            aim::Declaration::Namespace(aim::NamespaceDeclaration {
                name,
                body,
                is_declare,
                name_is_string,
                kind: match kind {
                    NamespaceKindIn::Namespace => aim::NamespaceKind::Namespace,
                    NamespaceKindIn::Module => aim::NamespaceKind::Module,
                    NamespaceKindIn::Global => aim::NamespaceKind::Global,
                },
                span,
            })
        }
        // `using a = open(), b = open();` — the binding list goes through the same
        // [`lower_declarator`] a `let` declaration uses, and the node is AIM's own
        // `Declaration::Using` (`src/aim/node.rs:322`), not a variable declaration with a
        // keyword bit: the printer maps it back to `VariableDeclarationKind::Using`
        // (`src/aim/backend/declaration.rs:34`).
        DeclarationIn::Using {
            declarations,
            is_await,
            span,
        } => {
            let mut lowered: Vec<aim::VariableDeclarator> = Vec::with_capacity(declarations.len());
            for declaration in declarations {
                lowered.push(lower_declarator(input, source, declaration)?);
            }
            aim::Declaration::Using(aim::UsingDeclaration {
                declarations: lowered,
                is_await,
                span,
            })
        }
    })
}

/// One declaration statement: [`lower_declaration_value`] wrapped as the statement AIM stores.
/// The `DirectiveFlags` a declaration carries, read from both spellings of the same fact.
///
/// `.ets` writes `@Sendable` / `@Concurrent` on the declaration; a `.ts` that already carries
/// the fact spells it as the body's `"use sendable"` / `"use concurrent"` prologue. es2panda
/// derives its function flag from that prologue (`util/helpers.cpp:806-864`,
/// `Helpers::ScanDirectives` and `SetFuncFlagsForDirectives`), so reading it here is that rule —
/// the flag stays the independent field the printer and the back end consume, and
/// `Block.directives` keeps the spelling for the printer.
fn directive_flags<I>(
    decorators: &[DecoratorIn<I>],
    sendable_prologue: bool,
    concurrent_prologue: bool,
) -> aim::DirectiveFlags {
    aim::DirectiveFlags {
        sendable: decorators
            .iter()
            .any(|decorator| decorator.name == "Sendable")
            || sendable_prologue,
        concurrent: decorators
            .iter()
            .any(|decorator| decorator.name == "Concurrent")
            || concurrent_prologue,
    }
}

/// Whether a lowered block's prologue already spells `text` (`"use sendable"`).
fn has_prologue<I>(body: &Option<BlockIn<I>>, text: &str) -> bool {
    body.as_ref()
        .is_some_and(|body| body.directives.iter().any(|directive| directive == text))
}

/// Whether the class declares a constructor whose body writes `text` in its prologue — the
/// class-side reading of `SetFuncFlagsForDirectives` (`util/helpers.cpp:837-864`: the
/// constructor body's `"use sendable"` is what calls `ClassDefinition::SetSendable()`).
fn constructor_has_directive<I>(members: &[ClassElementIn<ExprIn<I>, I>], text: &str) -> bool {
    members.iter().any(|member| {
        matches!(
            member,
            ClassElementIn::Method {
                kind: MethodKindIn::Constructor,
                body: Some(body),
                ..
            } if body.directives.iter().any(|directive| directive == text)
        )
    })
}

fn lower_declaration<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    declaration: DeclarationIn<A::Expr, A::Item>,
) -> Option<aim::Statement> {
    Some(aim::Statement::Declaration(lower_declaration_value(
        input,
        source,
        declaration,
    )?))
}

/// One class — declaration or expression — as AIM's [`aim::ClassDeclaration`].
///
/// `None` when a member's body or initialiser is outside the slice, the same contract as
/// every other lowering here. The **name** is the empty string for an anonymous class
/// expression (`class { … }`), which is what production's `lower_class` stores.
fn lower_class<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    class: ClassIn<A::Item>,
) -> Option<aim::ClassDeclaration> {
    let ClassIn {
        name,
        type_parameters: _type_parameters,
        decorators,
        extends,
        members,
        is_abstract,
        is_declare,
        span,
        implements: _implements,
    } = class;
    // `@Sendable` on the class, or the prologue its constructor body carries (the class-side
    // `SetFuncFlagsForDirectives`). The source language has no `@Concurrent` on a class, so
    // that bit is always false.
    let directives = aim::DirectiveFlags {
        sendable: decorators
            .iter()
            .any(|decorator| decorator.name == "Sendable")
            || constructor_has_directive(&members, "use sendable"),
        concurrent: false,
    };
    let extends = match extends {
        Some(expression) => Some(lower_expression(input, source, expression)?),
        None => None,
    };
    let mut lowered: Vec<aim::ClassElement> = Vec::with_capacity(members.len());
    for member in members {
        lowered.push(match member {
            ClassElementIn::Method {
                kind,
                key,
                type_parameters: _type_parameters,
                computed,
                params,
                return_type,
                body,
                is_static,
                is_abstract,
                is_async,
                is_generator,
                accessibility,
                decorators,
                span,
            } => aim::ClassElement::Method(aim::MethodDefinition {
                return_type_facts: return_type
                    .as_ref()
                    .map_or_else(aim::TypeFacts::none, |annotation| annotation.facts.clone()),
                kind: match kind {
                    MethodKindIn::Constructor => aim::MethodKind::Constructor,
                    MethodKindIn::Method => aim::MethodKind::Method,
                    MethodKindIn::Get => aim::MethodKind::Get,
                    MethodKindIn::Set => aim::MethodKind::Set,
                },
                key,
                computed,
                params: lower_parameters(input, source, params)?,
                // `Member::block_body()` (G34) — the same three-field answer a
                // function's body gets, one member at a time.
                body: match body {
                    Some(body) => Some(lower_block(input, source, body)?),
                    None => None,
                },
                is_static,
                is_abstract,
                is_async,
                is_generator,
                accessibility: accessibility.map(accessibility_of),
                decorators: lower_decorators(input, source, decorators)?,
                span,
            }),
            ClassElementIn::Property {
                key,
                computed,
                type_annotation,
                init,
                is_static,
                readonly,
                accessibility,
                optional,
                is_abstract,
                definite,
                decorators,
                span,
            } => {
                let type_span = type_annotation
                    .as_ref()
                    .map(|annotation| annotation.type_span);
                let type_facts = lower_type_annotation_slot(source, type_annotation);
                // Projected from the same bytes the facts are, by the same function
                // production calls (`aim::frontend::declaration`), so the two cannot
                // drift.
                let (field_type, field_type_members) = match type_span {
                    Some(type_span) => (
                        crate::aim::types::field_type_from_text(text(source, type_span)),
                        crate::aim::types::field_type_members_from_text(text(source, type_span)),
                    ),
                    None => (aim::FieldType::none(), Vec::new()),
                };
                aim::ClassElement::Property(aim::PropertyDefinition {
                    key,
                    computed,
                    type_facts,
                    field_type,
                    field_type_members,
                    init: match init {
                        Some(init) => Some(lower_expression(input, source, init)?),
                        None => None,
                    },
                    is_static,
                    readonly,
                    accessibility: accessibility.map(accessibility_of),
                    optional,
                    is_abstract,
                    definite,
                    decorators: lower_decorators(input, source, decorators)?,
                    span,
                })
            }
            ClassElementIn::StaticBlock { items, span } => {
                let mut body: Vec<aim::Statement> = Vec::with_capacity(items.len());
                for item in items {
                    body.push(lower_statement(input, source, item)?);
                }
                aim::ClassElement::StaticBlock(aim::StaticBlock { body, span })
            }
        });
    }
    Some(aim::ClassDeclaration {
        name,
        // Reserved; no producer writes it (`S9-DESIGN.md` section 5 item 6).
        type_facts: aim::TypeFacts::none(),
        extends,
        members: lowered,
        decorators: lower_decorators(input, source, decorators)?,
        is_abstract,
        is_declare,
        directives,
        span,
    })
}

/// One binding pattern as AIM's [`aim::BindingPattern`].
///
/// `lower` maps the pattern's expression payload to an AIM expression, which is the one
/// difference between the two positions that carry a pattern: a declarator / parameter
/// hands the **syntax base's** handle (`AstInput::expression` then `lower_expression`), and
/// an assignment target hands an [`ExprIn`] that is already neutral (`lower_expression`
/// alone). Everything structural — the key reduction, the hole list, the three spans — is
/// shared, so the two positions cannot build different patterns from the same source.
fn lower_binding_pattern<E>(
    pattern: BindingPatternIn<E>,
    lower: &mut dyn FnMut(E) -> Option<aim::Expression>,
) -> Option<aim::BindingPattern> {
    Some(match pattern {
        BindingPatternIn::Identifier { name } => aim::BindingPattern::Identifier(name),
        BindingPatternIn::Object {
            properties,
            rest,
            span,
        } => {
            let mut lowered: Vec<(String, aim::BindingPattern)> =
                Vec::with_capacity(properties.len());
            for (key, value) in properties {
                lowered.push((key, lower_binding_pattern(value, &mut *lower)?));
            }
            aim::BindingPattern::Object(aim::ObjectBinding {
                properties: lowered,
                rest,
                span,
            })
        }
        BindingPatternIn::Array {
            elements,
            rest,
            span,
        } => {
            let mut lowered: Vec<Option<aim::BindingPattern>> = Vec::with_capacity(elements.len());
            for element in elements {
                lowered.push(match element {
                    Some(element) => Some(lower_binding_pattern(element, &mut *lower)?),
                    None => None,
                });
            }
            aim::BindingPattern::Array(aim::ArrayBinding {
                elements: lowered,
                rest,
                span,
            })
        }
        BindingPatternIn::Assignment { left, right, span } => {
            aim::BindingPattern::Assignment(aim::BindingAssignment {
                left: Box::new(lower_binding_pattern(*left, &mut *lower)?),
                right: Box::new(lower(*right)?),
                span,
            })
        }
        BindingPatternIn::Member { expression } => {
            aim::BindingPattern::Member(Box::new(lower(*expression)?))
        }
    })
}

/// One block a declaration or a class member writes, as AIM's [`aim::Block`].
///
/// `None` when any statement inside it is outside the slice — the same contract as
/// [`lower_nested_statement`]: a partially-built body would put a whole declaration into the
/// gate with a body production does not have.
fn lower_block<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    block: BlockIn<A::Item>,
) -> Option<aim::Block> {
    let mut statements: Vec<aim::Statement> = Vec::with_capacity(block.items.len());
    for item in block.items {
        statements.push(lower_statement(input, source, item)?);
    }
    Some(aim::Block {
        // `Directive::raw()` — the spelling, not `value()`: `oxc`'s `Directive.directive` is
        // the raw content with escapes left as is, and production stores exactly that
        // (`lower_function_body`).
        directives: block.directives,
        statements,
        span: block.span,
    })
}

/// One written decorator list as AIM's `Vec<aim::Decorator>`.
///
/// The four fields are the same four production's `lower_decorator` reads off
/// `oxc`: the name (identifier, or the callee's source spelling for
/// `@ns.Dec(…)`), the written arguments, whether the parentheses were written
/// (`is_call`) and the decorator's own range (`@` through the last real token).
/// An argument outside the slice refuses the decorator — a class built with a
/// decorator missing an argument would put a node into the gate that production
/// does not build.
fn lower_decorators<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    decorators: Vec<DecoratorIn<A::Item>>,
) -> Option<Vec<aim::Decorator>> {
    let mut lowered: Vec<aim::Decorator> = Vec::with_capacity(decorators.len());
    for decorator in decorators {
        let mut arguments: Vec<aim::Expression> = Vec::with_capacity(decorator.arguments.len());
        for argument in decorator.arguments {
            arguments.push(lower_expression(input, source, argument)?);
        }
        lowered.push(aim::Decorator {
            name: decorator.name,
            arguments,
            is_call: decorator.is_call,
            span: decorator.span,
        });
    }
    Some(lowered)
}

/// One written parameter as AIM's [`aim::Parameter`].
///
/// Shared by the arrow's parameter list and a declaration's: the three constructor
/// parameter-property modifiers are the only `Parameter` fields a written parameter cannot
/// answer, and they are `constructor(public x: T)` syntax, which neither an arrow nor a
/// function declaration can write.
///
/// `None` when the parameter's default expression is outside the slice — a default is an
/// ordinary expression, so it can carry an arrow whose block body in turn carries an
/// unsupported statement. The caller propagates, which keeps the whole statement outside the
/// slice on both bases rather than building a parameter with half a default.
fn lower_parameter<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    parameter: ParamIn<A::Item>,
) -> Option<aim::Parameter> {
    let type_facts = lower_type_annotation_slot(source, parameter.type_annotation);
    Some(aim::Parameter {
        binding: lower_binding_pattern(parameter.binding, &mut |expression| {
            lower_expression(input, source, expression)
        })?,
        type_facts,
        default: match parameter.default {
            Some(default) => Some(lower_expression(input, source, *default)?),
            None => None,
        },
        rest: parameter.rest,
        optional: parameter.optional,
        accessibility: parameter.accessibility.map(accessibility_of),
        readonly: parameter.readonly,
        is_override: parameter.is_override,
        span: parameter.span,
    })
}

fn lower_parameters<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    params: Vec<ParamIn<A::Item>>,
) -> Option<Vec<aim::Parameter>> {
    let mut lowered: Vec<aim::Parameter> = Vec::with_capacity(params.len());
    for parameter in params {
        lowered.push(lower_parameter(input, source, parameter)?);
    }
    Some(lowered)
}

/// One expression, from the neutral tree node to the AIM node.
///
/// The `match` is exhaustive on purpose: adding an [`ExprIn`] variant forces a decision here
/// instead of silently lowering to nothing.
pub(crate) fn lower_expression<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    expression: ExprIn<A::Item>,
) -> Option<aim::Expression> {
    Some(match expression {
        ExprIn::Boolean { span } => aim::Expression::Boolean(aim::BooleanLiteral {
            value: text(source, span) == "true",
            span,
        }),
        ExprIn::Null { span } => aim::Expression::Null(aim::NullLiteral { span }),
        ExprIn::Numeric { span } => aim::Expression::Numeric(aim::NumericLiteral {
            raw: text(source, span).to_string(),
            span,
        }),
        ExprIn::StringValue { value, span } => {
            aim::Expression::String(aim::StringLiteral { value, span })
        }
        ExprIn::Regex { span } => aim::Expression::RegExp(aim::RegExpLiteral {
            raw: text(source, span).to_string(),
            span,
        }),
        ExprIn::Identifier { name, span } => {
            aim::Expression::Identifier(aim::Identifier { name, span })
        }
        ExprIn::This { span } => aim::Expression::This(aim::ThisExpression { span }),
        ExprIn::Super { span } => aim::Expression::Super(aim::Super { span }),
        // `$$x`: one identifier named after the atom's spelling, which is the shape both other
        // readers build for the same bytes (see `ExprIn::DollarBinding`). `text` slices the
        // atom's own range, so the name is `$$` joined with the head it binds (`$$this`) — a
        // spelling, never a re-spelling.
        ExprIn::DollarBinding { span } => aim::Expression::Identifier(aim::Identifier {
            name: text(source, span).to_string(),
            span,
        }),
        ExprIn::Unary {
            operator,
            argument,
            span,
        } => aim::Expression::Unary(aim::UnaryExpression {
            operator: operator.to_string(),
            argument: Box::new(lower_expression(input, source, *argument)?),
            span,
        }),
        ExprIn::Await { argument, span } => aim::Expression::Await(aim::AwaitExpression {
            argument: Box::new(lower_expression(input, source, *argument)?),
            span,
        }),
        ExprIn::Yield {
            argument,
            delegate,
            span,
        } => aim::Expression::Yield(aim::YieldExpression {
            argument: match argument {
                Some(argument) => Some(Box::new(lower_expression(input, source, *argument)?)),
                None => None,
            },
            delegate,
            span,
        }),
        ExprIn::Binary {
            operator,
            left,
            right,
            span,
        } => aim::Expression::Binary(aim::BinaryExpression {
            left: Box::new(lower_expression(input, source, *left)?),
            operator: operator.to_string(),
            right: Box::new(lower_expression(input, source, *right)?),
            span,
        }),
        ExprIn::Logical {
            operator,
            left,
            right,
            span,
        } => aim::Expression::Logical(aim::LogicalExpression {
            left: Box::new(lower_expression(input, source, *left)?),
            operator: operator.to_string(),
            right: Box::new(lower_expression(input, source, *right)?),
            span,
        }),
        ExprIn::StaticMember {
            object,
            property,
            optional,
            span,
        } => aim::Expression::StaticMember(aim::StaticMemberExpression {
            object: Box::new(lower_expression(input, source, *object)?),
            property,
            optional,
            span,
        }),
        ExprIn::ComputedMember {
            object,
            index,
            optional,
            span,
        } => aim::Expression::ComputedMember(aim::ComputedMemberExpression {
            object: Box::new(lower_expression(input, source, *object)?),
            expression: Box::new(lower_expression(input, source, *index)?),
            optional,
            span,
        }),
        ExprIn::Parenthesized { expression, span } => {
            aim::Expression::Parenthesized(aim::ParenthesizedExpression {
                expression: Box::new(lower_expression(input, source, *expression)?),
                span,
            })
        }
        ExprIn::Conditional {
            test,
            consequent,
            alternate,
            span,
        } => aim::Expression::Conditional(aim::ConditionalExpression {
            test: Box::new(lower_expression(input, source, *test)?),
            consequent: Box::new(lower_expression(input, source, *consequent)?),
            alternate: Box::new(lower_expression(input, source, *alternate)?),
            span,
        }),
        ExprIn::Assignment {
            target,
            operator,
            right,
            span,
        } => aim::Expression::Assignment(aim::AssignmentExpression {
            left: match target {
                AssignmentTargetIn::Expression(target) => aim::AssignmentTarget::Expression(
                    Box::new(lower_expression(input, source, *target)?),
                ),
                AssignmentTargetIn::Pattern(pattern) => aim::AssignmentTarget::Pattern(
                    lower_binding_pattern(pattern, &mut |expression| {
                        lower_expression(input, source, expression)
                    })?,
                ),
            },
            operator: operator.to_string(),
            right: Box::new(lower_expression(input, source, *right)?),
            span,
        }),
        ExprIn::Update {
            operator,
            target,
            prefix,
            span,
        } => aim::Expression::Update(aim::UpdateExpression {
            operator: operator.to_string(),
            argument: Box::new(lower_expression(input, source, *target)?),
            prefix,
            span,
        }),
        ExprIn::TsNonNull { expression, span } => {
            aim::Expression::TsNonNull(aim::TsNonNullExpression {
                expression: Box::new(lower_expression(input, source, *expression)?),
                span,
            })
        }
        ExprIn::New {
            callee,
            arguments,
            span,
            type_arguments: _type_arguments,
        } => aim::Expression::New(aim::NewExpression {
            callee: Box::new(lower_expression(input, source, *callee)?),
            arguments: arguments
                .into_iter()
                .map(|argument| lower_expression(input, source, argument))
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        ExprIn::Call {
            callee,
            arguments,
            optional,
            span,
            type_arguments: _type_arguments,
        } => aim::Expression::Call(aim::CallExpression {
            callee: Box::new(lower_expression(input, source, *callee)?),
            arguments: arguments
                .into_iter()
                .map(|argument| match argument {
                    ArgumentIn::Expression(expression) => Some(aim::Argument::Expression(
                        lower_expression(input, source, *expression)?,
                    )),
                    ArgumentIn::Spread { argument, span } => {
                        Some(aim::Argument::Spread(aim::SpreadElement {
                            argument: Box::new(lower_expression(input, source, *argument)?),
                            span,
                        }))
                    }
                })
                .collect::<Option<Vec<_>>>()?,
            optional,
            span,
        }),
        ExprIn::TaggedTemplate {
            tag,
            quasis,
            substitutions,
            quasi_span,
            span,
        } => aim::Expression::TaggedTemplate(aim::TaggedTemplateExpression {
            tag: Box::new(lower_expression(input, source, *tag)?),
            quasi: aim::TemplateLiteral {
                quasis,
                expressions: substitutions
                    .into_iter()
                    .map(|substitution| lower_expression(input, source, substitution))
                    .collect::<Option<Vec<_>>>()?,
                span: quasi_span,
            },
            span,
        }),
        ExprIn::Template {
            quasis,
            substitutions,
            span,
        } => aim::Expression::Template(aim::TemplateLiteral {
            quasis,
            expressions: substitutions
                .into_iter()
                .map(|substitution| lower_expression(input, source, substitution))
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        ExprIn::Array { elements, span } => aim::Expression::Array(aim::ArrayExpression {
            elements: elements
                .into_iter()
                .map(|element| match element {
                    ArrayElementIn::Expression(expression) => Some(aim::ArrayElement::Expression(
                        lower_expression(input, source, *expression)?,
                    )),
                    ArrayElementIn::Spread { argument, span } => {
                        Some(aim::ArrayElement::Spread(aim::SpreadElement {
                            argument: Box::new(lower_expression(input, source, *argument)?),
                            span,
                        }))
                    }
                    ArrayElementIn::Elision(span) => Some(aim::ArrayElement::Elision(span)),
                })
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        ExprIn::Cast {
            expression,
            type_span: _type_span,
            operator,
            span,
        } => match operator {
            CastIn::As => aim::Expression::TsAs(aim::TsAsExpression {
                expression: Box::new(lower_expression(input, source, *expression)?),
                span,
            }),
            CastIn::Satisfies => aim::Expression::TsSatisfies(aim::TsSatisfiesExpression {
                expression: Box::new(lower_expression(input, source, *expression)?),
                span,
            }),
        },
        ExprIn::Object { entries, span } => {
            aim::Expression::Object(aim::ObjectExpression {
                properties: entries
                    .into_iter()
                    .map(|entry| match entry {
                        ObjectEntryIn::Pair {
                            key,
                            computed,
                            value,
                            method,
                            span,
                        } => Some(aim::ObjectProperty {
                            kind: aim::PropertyKind::Init,
                            key: Some(key),
                            computed,
                            value: Some(lower_expression(input, source, *value)?),
                            method,
                            shorthand: false,
                            span,
                        }),
                        ObjectEntryIn::Shorthand {
                            key,
                            key_span,
                            span,
                        } => Some(aim::ObjectProperty {
                            kind: aim::PropertyKind::Init,
                            key: Some(key.clone()),
                            computed: false,
                            // `{ a }` and `{ a: a }` store the same key and value; the value
                            // identifier's range is the key token's, and `shorthand` is the only
                            // record of the spelling (what production keeps it for).
                            value: Some(aim::Expression::Identifier(aim::Identifier {
                                name: key,
                                span: key_span,
                            })),
                            method: false,
                            shorthand: true,
                            span,
                        }),
                        ObjectEntryIn::Method {
                            key,
                            computed,
                            kind,
                            params,
                            return_type,
                            body,
                            is_async,
                            is_generator,
                            function_span,
                            span,
                        } => Some(aim::ObjectProperty {
                            kind: match kind {
                                PropertyKindIn::Init => aim::PropertyKind::Init,
                                PropertyKindIn::Get => aim::PropertyKind::Get,
                                PropertyKindIn::Set => aim::PropertyKind::Set,
                            },
                            key: Some(key),
                            computed,
                            value: Some(aim::Expression::Function(aim::FunctionExpression {
                                return_type_facts: return_type
                                    .as_ref()
                                    .map_or_else(aim::TypeFacts::none, |annotation| {
                                        annotation.facts.clone()
                                    }),
                                // An object method's function node has no name (`oxc`'s
                                // `Function.id` is `None`); the key is the property's.
                                name: None,
                                params: lower_parameters(input, source, params)?,
                                body: lower_block(input, source, body)?,
                                is_async,
                                is_generator,
                                span: function_span,
                            })),
                            // Production's rule again: only an `Init` method entry is marked as a
                            // method; a getter / setter keeps its own `PropertyKind`.
                            method: matches!(kind, PropertyKindIn::Init),
                            shorthand: false,
                            span,
                        }),
                        ObjectEntryIn::Spread { value, span } => Some(aim::ObjectProperty {
                            kind: aim::PropertyKind::Spread,
                            key: None,
                            computed: false,
                            value: Some(lower_expression(input, source, *value)?),
                            method: false,
                            shorthand: false,
                            span,
                        }),
                    })
                    .collect::<Option<Vec<_>>>()?,
                span,
            })
        }
        ExprIn::Arrow {
            params,
            return_type,
            body,
            is_async,
            span,
        } => aim::Expression::Arrow(aim::ArrowFunctionExpression {
            return_type_facts: return_type
                .as_ref()
                .map_or_else(aim::TypeFacts::none, |annotation| annotation.facts.clone()),
            params: lower_parameters(input, source, params)?,
            body: match body {
                ArrowBodyIn::Expression(body) => {
                    aim::ArrowBody::Expression(Box::new(lower_expression(input, source, *body)?))
                }
                // Production lowers an arrow's block body with `lower_function_body`
                // (`aim/frontend/expression.rs:504`), and `BlockIn` is the same three fields:
                // the statements with the prologue dropped, the prologue as the spelling, and
                // the body's own range.
                ArrowBodyIn::Block(block) => {
                    aim::ArrowBody::Block(lower_block(input, source, block)?)
                }
            },
            is_async,
            span,
        }),
        ExprIn::Chain { expression, span } => aim::Expression::Chain(aim::ChainExpression {
            expression: Box::new(lower_expression(input, source, *expression)?),
            span,
        }),
        ExprIn::Sequence { expressions, span } => {
            let mut lowered: Vec<aim::Expression> = Vec::with_capacity(expressions.len());
            for expression in expressions {
                lowered.push(lower_expression(input, source, expression)?);
            }
            aim::Expression::Sequence(aim::SequenceExpression {
                expressions: lowered,
                span,
            })
        }
        ExprIn::PrivateField {
            object,
            private_name,
            optional,
            span,
        } => aim::Expression::PrivateField(aim::PrivateFieldExpression {
            object: Box::new(lower_expression(input, source, *object)?),
            private_name,
            optional,
            span,
        }),
        ExprIn::Import {
            source: import_source,
            options,
            span,
        } => aim::Expression::Import(aim::ImportExpression {
            source: Box::new(lower_expression(input, source, *import_source)?),
            options: match options {
                Some(options) => Some(Box::new(lower_expression(input, source, *options)?)),
                None => None,
            },
            span,
        }),
        ExprIn::MetaProperty { raw, span } => {
            aim::Expression::MetaProperty(aim::MetaProperty { raw, span })
        }
        ExprIn::Function {
            name,
            params,
            return_type,
            body,
            is_async,
            is_generator,
            span,
        } => aim::Expression::Function(aim::FunctionExpression {
            return_type_facts: return_type
                .as_ref()
                .map_or_else(aim::TypeFacts::none, |annotation| annotation.facts.clone()),
            name,
            params: lower_parameters(input, source, params)?,
            body: lower_block(input, source, body)?,
            is_async,
            is_generator,
            span,
        }),
        ExprIn::Class { class, span } => aim::Expression::Class(aim::ClassExpression {
            class: Box::new(lower_class(input, source, *class)?),
            span,
        }),
        ExprIn::TypeAssertion {
            expression,
            type_span: _type_span,
            span,
        } => aim::Expression::TsTypeAssertion(aim::TsTypeAssertion {
            expression: Box::new(lower_expression(input, source, *expression)?),
            span,
        }),
    })
}

/// One statement the slice builds as a real AIM node ([`StatementIn`]).
///
/// `None` when a nested statement or expression is outside the slice — the whole statement is
/// then outside it, which is what keeps a partially-built `if` from entering the gate.
fn lower_nested_statement<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    statement: StatementIn<A::Item, A::Declarator>,
) -> Option<aim::Statement> {
    match statement {
        StatementIn::If {
            test,
            consequent,
            alternate,
            span,
        } => {
            let test = lower_expression(input, source, test)?;
            let consequent = Box::new(lower_statement(input, source, consequent)?);
            let alternate = match alternate {
                Some(alternate) => Some(Box::new(lower_statement(input, source, alternate)?)),
                None => None,
            };
            Some(aim::Statement::If(aim::IfStatement {
                test,
                consequent,
                alternate,
                span,
            }))
        }
        StatementIn::Block { items, span } => {
            let mut statements = Vec::with_capacity(items.len());
            for item in items {
                statements.push(lower_statement(input, source, item)?);
            }
            Some(aim::Statement::Block(aim::Block {
                // A **bare** block statement keeps an empty prologue even though
                // `BlockStatement::directives()` can answer one: `oxc`'s `BlockStatement` has no
                // `directives` field (only its `FunctionBody` does), and production's
                // `lower_block` writes an empty vector. Splitting the leading string statement
                // out here would make the two bases disagree about the same source. The one
                // block that *is* a function body — an arrow's block body — carries its
                // prologue through `ArrowBodyIn::Block` instead (`lower_block`).
                directives: Vec::new(),
                statements,
                span,
            }))
        }
        StatementIn::Expression { expression, span } => {
            Some(aim::Statement::Expression(aim::ExpressionStatement {
                expression: lower_expression(input, source, expression)?,
                span,
            }))
        }
        StatementIn::ForIn {
            left,
            right,
            body,
            span,
        } => {
            let right = lower_expression(input, source, *right)?;
            let body = Box::new(lower_statement(input, source, body)?);
            let left = match left {
                ForTargetIn::Variable {
                    kind,
                    name,
                    type_annotation,
                    init,
                    declaration,
                    span: declarator_span,
                } => {
                    let init = match init {
                        Some(init) => Some(lower_expression(input, source, init)?),
                        None => None,
                    };
                    aim::ForTarget::VariableDeclaration(aim::VariableDeclaration {
                        kind: match kind {
                            VarKindIn::Var => aim::VariableKind::Var,
                            VarKindIn::Let => aim::VariableKind::Let,
                            VarKindIn::Const => aim::VariableKind::Const,
                        },
                        declarations: vec![aim::VariableDeclarator {
                            type_facts: type_annotation
                                .as_ref()
                                .map_or_else(aim::TypeFacts::none, |annotation| {
                                    annotation.facts.clone()
                                }),
                            binding: aim::BindingPattern::Identifier(
                                text(source, name).to_string(),
                            ),
                            init,
                            definite: false,
                            span: declarator_span,
                        }],
                        is_declare: false,
                        span: declaration,
                    })
                }
                ForTargetIn::Assignment(expression) => {
                    aim::ForTarget::Assignment(lower_expression(input, source, expression)?)
                }
            };
            Some(aim::Statement::ForIn(aim::ForInStatement {
                left,
                right,
                body,
                span,
            }))
        }
        StatementIn::With { object, body, span } => {
            Some(aim::Statement::With(aim::WithStatement {
                object: lower_expression(input, source, *object)?,
                body: Box::new(lower_statement(input, source, body)?),
                span,
            }))
        }
        StatementIn::Return { argument, span } => {
            Some(aim::Statement::Return(aim::ReturnStatement {
                argument: match argument {
                    Some(argument) => Some(lower_expression(input, source, argument)?),
                    None => None,
                },
                span,
            }))
        }
        StatementIn::Throw { argument, span } => Some(aim::Statement::Throw(aim::ThrowStatement {
            argument: lower_expression(input, source, argument)?,
            span,
        })),
        StatementIn::Break { label, span } => {
            Some(aim::Statement::Break(aim::BreakStatement { label, span }))
        }
        StatementIn::Continue { label, span } => {
            Some(aim::Statement::Continue(aim::ContinueStatement {
                label,
                span,
            }))
        }
        StatementIn::For {
            init,
            test,
            update,
            body,
            span,
        } => {
            let init = match init {
                Some(ForInitIn::Declaration(declaration)) => {
                    Some(aim::ForInit::VariableDeclaration(
                        lower_variable_declaration(input, source, declaration)?,
                    ))
                }
                Some(ForInitIn::Expression(expression)) => Some(aim::ForInit::Expression(
                    lower_expression(input, source, expression)?,
                )),
                None => None,
            };
            Some(aim::Statement::For(aim::ForStatement {
                init,
                test: match test {
                    Some(test) => Some(lower_expression(input, source, test)?),
                    None => None,
                },
                update: match update {
                    Some(update) => Some(lower_expression(input, source, update)?),
                    None => None,
                },
                body: Box::new(lower_statement(input, source, body)?),
                span,
            }))
        }
        StatementIn::While { test, body, span } => {
            Some(aim::Statement::While(aim::WhileStatement {
                test: lower_expression(input, source, test)?,
                body: Box::new(lower_statement(input, source, body)?),
                span,
            }))
        }
        StatementIn::DoWhile { body, test, span } => {
            Some(aim::Statement::DoWhile(aim::DoWhileStatement {
                body: Box::new(lower_statement(input, source, body)?),
                test: lower_expression(input, source, test)?,
                span,
            }))
        }
        StatementIn::Switch {
            discriminant,
            cases,
            span,
        } => {
            let mut lowered: Vec<aim::SwitchCase> = Vec::with_capacity(cases.len());
            for case in cases {
                let mut statements = Vec::with_capacity(case.statements.len());
                for statement in case.statements {
                    statements.push(lower_statement(input, source, statement)?);
                }
                lowered.push(aim::SwitchCase {
                    test: match case.test {
                        Some(test) => Some(lower_expression(input, source, test)?),
                        None => None,
                    },
                    statements,
                    span: case.span,
                });
            }
            Some(aim::Statement::Switch(aim::SwitchStatement {
                discriminant: lower_expression(input, source, discriminant)?,
                cases: lowered,
                span,
            }))
        }
        StatementIn::Try {
            block,
            handler,
            finalizer,
            span,
        } => Some(aim::Statement::Try(aim::TryStatement {
            block: lower_block_list(input, source, block)?,
            handler: match handler {
                Some(handler) => Some(aim::CatchClause {
                    binding: handler.binding.map(aim::BindingPattern::Identifier),
                    type_facts: lower_type_annotation_slot(source, handler.type_annotation),
                    body: lower_block_list(input, source, handler.body)?,
                    span: handler.span,
                }),
                None => None,
            },
            finalizer: match finalizer {
                Some(finalizer) => Some(lower_block_list(input, source, finalizer)?),
                None => None,
            },
            span,
        })),
        StatementIn::Labeled { label, body, span } => {
            Some(aim::Statement::Labeled(aim::LabeledStatement {
                label,
                body: Box::new(lower_statement(input, source, body)?),
                span,
            }))
        }
        StatementIn::Empty { span } => Some(aim::Statement::Empty(aim::EmptyStatement { span })),
        StatementIn::Debugger { span } => {
            Some(aim::Statement::Debugger(aim::DebuggerStatement { span }))
        }
    }
}

/// A statement list AIM stores as a prologue-less `aim::Block` — the `try` block and the
/// `finally` block.
fn lower_block_list<A: AstInput + ?Sized>(
    input: &A,
    source: &str,
    block: BlockListIn<A::Item>,
) -> Option<aim::Block> {
    let mut statements = Vec::with_capacity(block.items.len());
    for item in block.items {
        statements.push(lower_statement(input, source, item)?);
    }
    Some(aim::Block {
        // `lower_block` on the production path writes the same empty vector: a `try` /
        // `catch` / `finally` block is a `BlockStatement`, and `BlockStatement` has no
        // directive prologue in `oxc` (only a `FunctionBody` does).
        directives: Vec::new(),
        statements,
        span: block.span,
    })
}

/// A whole file, or `None` when **any** statement is outside the slice.
///
/// All four `aim::AimFile` fields are filled from the base: the directive prologue
/// ([`AstInput::directives`]), the statements ([`AstInput::items`]), the components
/// ([`AstInput::components`], empty for a `.ts` program) and the comments
/// ([`AstInput::comments`]). The old front end built the same four (`aim::frontend::lower_program`);
/// leaving any of them empty here would silently lose a part of the file once P6 routes
/// `aim_stage` through this entry.
///
/// The slice used to be too narrow to cover a whole real fixture (measured: 0 of the 1381
/// corpus files entirely inside it — `ETS2AIM-TYPED.md` §4.1). It is not any more:
/// `SKIPPED_BOTH` is 0 on the corpus, so the gate also lowers every file whole and compares the
/// two bases' `AimFile`s (the `whole-file` tally in `tests.rs`).
pub(crate) fn lower_program<A: AstInput + ?Sized>(input: &A, source: &str) -> Option<aim::AimFile> {
    let mut statements = Vec::new();
    for item in input.items() {
        statements.push(lower_statement(input, source, item)?);
    }
    Some(aim::AimFile {
        directives: input.directives(),
        statements,
        components: input.components(),
        comments: input.comments(),
    })
}
