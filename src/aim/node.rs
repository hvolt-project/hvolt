//! The AIM node set: 74 kinds, exported from `oxc_ast-0.75.1`'s own enums rather than
//! written from memory, so `aim2es` can map every one back to an oxc node.
//!
//! Every node carries a `Span`. Types are the one exception to structural modelling: the
//! only transformations that touch a type annotation are checks, so a type travels as
//! `TypeAnnotation` holding its source text verbatim.

#![allow(dead_code)]

use oxc_span::Span;

/// A whole file.
#[derive(Clone)]
pub(crate) struct AimFile {
    /// File-level directive prologue such as `"use shared"` before any statement.
    pub(crate) directives: Vec<String>,
    pub(crate) statements: Vec<Statement>,
    /// The file's `@Component` / `@ComponentV2` structs, in source order.
    ///
    /// They live beside the statements rather than inside them because a struct is not a
    /// statement in any source language: it is a platform fact the back end lowers into a
    /// class skeleton. A file with no struct leaves this empty, and the round-trip gate is
    /// unaffected -- it never produces one.
    pub(crate) components: Vec<Component>,
    /// Comments in source order. `oxc_codegen` re-attaches them by span, so a file printed
    /// from AIM keeps every comment the source had.
    pub(crate) comments: Vec<AimComment>,
}

#[derive(Clone)]
pub(crate) struct AimComment {
    pub(crate) span: AimSpan,
    /// `true` for `/* … */`, `false` for `// …`.
    pub(crate) block: bool,
}

/// A source range, kept as oxc's `Span`.
pub(crate) type AimSpan = Span;

// ---------------------------------------------------------------------------
// Statements (18) — mirrors `oxc_ast::ast::Statement`
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum Statement {
    Block(Block),
    Break(BreakStatement),
    Continue(ContinueStatement),
    Debugger(DebuggerStatement),
    DoWhile(DoWhileStatement),
    Empty(EmptyStatement),
    Expression(ExpressionStatement),
    ForIn(ForInStatement),
    ForOf(ForOfStatement),
    For(ForStatement),
    If(IfStatement),
    Labeled(LabeledStatement),
    Return(ReturnStatement),
    Switch(SwitchStatement),
    Throw(ThrowStatement),
    Try(TryStatement),
    While(WhileStatement),
    With(WithStatement),
    /// `var`/`let`/`const`, `function` and `class` declarations, and everything under
    /// `Declaration` in oxc. Kept as a separate axis so a declaration is not pretended to
    /// be an expression statement.
    Declaration(Declaration),
    /// `import` / `export`.
    ModuleDeclaration(ModuleDeclaration),
}

#[derive(Clone)]
pub(crate) struct Block {
    /// "use sendable" and friends. In oxc these live on , not on
    /// the statement list, so they need their own slot or they vanish.
    pub(crate) directives: Vec<String>,
    pub(crate) statements: Vec<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct BreakStatement {
    pub(crate) label: Option<String>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ContinueStatement {
    pub(crate) label: Option<String>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct DebuggerStatement {
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct DoWhileStatement {
    pub(crate) body: Box<Statement>,
    pub(crate) test: Expression,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct EmptyStatement {
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ExpressionStatement {
    pub(crate) expression: Expression,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ForInStatement {
    pub(crate) left: ForTarget,
    pub(crate) right: Expression,
    pub(crate) body: Box<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ForOfStatement {
    pub(crate) left: ForTarget,
    pub(crate) right: Expression,
    /// The `await` in `for await (...)`.
    pub(crate) is_await: bool,
    pub(crate) body: Box<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ForStatement {
    pub(crate) init: Option<ForInit>,
    pub(crate) test: Option<Expression>,
    pub(crate) update: Option<Expression>,
    pub(crate) body: Box<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum ForInit {
    VariableDeclaration(VariableDeclaration),
    Expression(Expression),
}

#[derive(Clone)]
pub(crate) enum ForTarget {
    VariableDeclaration(VariableDeclaration),
    Assignment(Expression),
    /// `for ([a, b] of xs)` — a destructuring target, which is not an `Expression`.
    Pattern(BindingPattern),
}

#[derive(Clone)]
pub(crate) struct IfStatement {
    pub(crate) test: Expression,
    pub(crate) consequent: Box<Statement>,
    pub(crate) alternate: Option<Box<Statement>>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct LabeledStatement {
    pub(crate) label: String,
    pub(crate) body: Box<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ReturnStatement {
    pub(crate) argument: Option<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct SwitchStatement {
    pub(crate) discriminant: Expression,
    pub(crate) cases: Vec<SwitchCase>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct SwitchCase {
    pub(crate) test: Option<Expression>,
    pub(crate) statements: Vec<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ThrowStatement {
    pub(crate) argument: Expression,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TryStatement {
    pub(crate) block: Block,
    pub(crate) handler: Option<CatchClause>,
    pub(crate) finalizer: Option<Block>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct CatchClause {
    pub(crate) binding: Option<BindingPattern>,
    /// `catch (e: Error)` — oxc keeps this on `BindingPattern.type_annotation`.
    pub(crate) parameter_type: Option<TypeAnnotation>,
    pub(crate) body: Block,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct WhileStatement {
    pub(crate) test: Expression,
    pub(crate) body: Box<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct WithStatement {
    pub(crate) object: Expression,
    pub(crate) body: Box<Statement>,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// Declarations (8) — mirrors `oxc_ast::ast::Declaration`
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum Declaration {
    Variable(VariableDeclaration),
    Function(FunctionDeclaration),
    Class(ClassDeclaration),
    Using(UsingDeclaration),
    Interface(InterfaceDeclaration),
    TypeAlias(TypeAlias),
    Enum(EnumDeclaration),
    Namespace(NamespaceDeclaration),
}

#[derive(Clone)]
pub(crate) struct VariableDeclaration {
    pub(crate) kind: VariableKind,
    pub(crate) declarations: Vec<VariableDeclarator>,
    /// `declare const x: T` — otherwise the `declare` disappears.
    pub(crate) is_declare: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum VariableKind {
    Var,
    Let,
    Const,
    Using,
    AwaitUsing,
}

#[derive(Clone)]
pub(crate) struct VariableDeclarator {
    pub(crate) binding: BindingPattern,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) init: Option<Expression>,
    /// `let value!: number` — the definite-assignment assertion.
    pub(crate) definite: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct UsingDeclaration {
    pub(crate) declarations: Vec<VariableDeclarator>,
    pub(crate) is_await: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct FunctionDeclaration {
    pub(crate) name: String,
    /// `export declare function helper(): string` — `.d.ts` style ambient declaration.
    pub(crate) is_declare: bool,
    pub(crate) type_parameters: Vec<TypeParameter>,
    pub(crate) params: Vec<Parameter>,
    pub(crate) return_type: Option<TypeAnnotation>,
    pub(crate) body: Option<Block>,
    pub(crate) is_async: bool,
    pub(crate) is_generator: bool,
    pub(crate) decorators: Vec<Decorator>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ClassDeclaration {
    pub(crate) name: String,
    pub(crate) type_parameters: Vec<TypeParameter>,
    pub(crate) extends: Option<Expression>,
    pub(crate) implements: Vec<TypeAnnotation>,
    pub(crate) members: Vec<ClassElement>,
    pub(crate) decorators: Vec<Decorator>,
    /// `abstract class X`
    pub(crate) is_abstract: bool,
    /// `declare class X`
    pub(crate) is_declare: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct InterfaceDeclaration {
    pub(crate) name: String,
    pub(crate) type_parameters: Vec<TypeParameter>,
    pub(crate) extends: Vec<TypeAnnotation>,
    pub(crate) members: Vec<ClassElement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TypeAlias {
    pub(crate) name: String,
    /// `type Pair<T> = …` — a generic alias is not rare in the corpus.
    pub(crate) type_parameters: Vec<TypeParameter>,
    pub(crate) aliased: TypeAnnotation,
    pub(crate) span: AimSpan,
}

/// One `<T extends U = V>` slot, kept verbatim where the pieces are type-level.
#[derive(Clone)]
pub(crate) struct TypeParameter {
    pub(crate) name: String,
    pub(crate) constraint: Option<TypeAnnotation>,
    pub(crate) default: Option<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct EnumDeclaration {
    pub(crate) name: String,
    pub(crate) members: Vec<(String, Option<Expression>)>,
    pub(crate) is_const: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct NamespaceDeclaration {
    pub(crate) name: String,
    pub(crate) body: Vec<Statement>,
    /// `declare module 'virtual'` — without this the printer drops `declare`.
    pub(crate) is_declare: bool,
    /// `module 'x'` takes a string name; `namespace x` does not.
    pub(crate) name_is_string: bool,
    /// `namespace` / `module` / `global` — oxc's `TSModuleDeclarationKind`.
    pub(crate) kind: NamespaceKind,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum ModuleDeclaration {
    Import(ImportDeclaration),
    ExportNamed(ExportNamedDeclaration),
    ExportDefault(ExportDefaultDeclaration),
    ExportAll(ExportAllDeclaration),
    /// `export = 5;` — oxc's `TSExportAssignment`.
    TsExportAssignment(TsExportAssignment),
    /// `export as namespace React;` — oxc's `TSNamespaceExportDeclaration`.
    TsNamespaceExport(TsNamespaceExportDeclaration),
}

#[derive(Clone)]
pub(crate) struct ImportDeclaration {
    pub(crate) specifiers: Vec<ImportSpecifier>,
    pub(crate) source: String,
    /// `import type …`
    pub(crate) is_type_only: bool,
    /// `import x from 'y' assert { type: 'json' }` — oxc keeps this on
    /// `ImportDeclaration.with_clause`; without it the whole clause is lost.
    pub(crate) with_entries: Vec<ImportAttribute>,
    /// The `with` / `assert` keyword that introduced the clause.
    pub(crate) with_keyword: Option<String>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ImportAttribute {
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum ImportSpecifier {
    Named { imported: String, local: String },
    Default { local: String },
    Namespace { local: String },
}

#[derive(Clone)]
pub(crate) struct ExportNamedDeclaration {
    pub(crate) declaration: Option<Box<Declaration>>,
    pub(crate) specifiers: Vec<(String, String)>,
    pub(crate) source: Option<String>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ExportDefaultDeclaration {
    pub(crate) declaration: ExportDefaultDeclarationKind,
    pub(crate) span: AimSpan,
}

/// `export default …` — oxc's `ExportDefaultDeclarationKind` has `FunctionDeclaration`,
/// `ClassDeclaration`, `TSInterfaceDeclaration` plus the inherited `Expression` variants;
/// there is no generic `Declaration` variant.
#[derive(Clone)]
pub(crate) enum ExportDefaultDeclarationKind {
    Function(Box<FunctionDeclaration>),
    Class(Box<ClassDeclaration>),
    Interface(Box<InterfaceDeclaration>),
    Expression(Expression),
}

#[derive(Clone)]
pub(crate) struct ExportAllDeclaration {
    pub(crate) source: String,
    pub(crate) exported: Option<String>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsExportAssignment {
    pub(crate) expression: Expression,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsNamespaceExportDeclaration {
    pub(crate) name: String,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// Class elements (5) — mirrors `oxc_ast::ast::ClassElement`
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum ClassElement {
    StaticBlock(StaticBlock),
    Method(MethodDefinition),
    Property(PropertyDefinition),
    Accessor(AccessorProperty),
    IndexSignature(TsIndexSignature),
    /// `interface X { (a: T): R; }` — oxc's `TSCallSignatureDeclaration`.
    CallSignature(CallSignature),
    /// `interface X { new (a: T): R; }` — oxc's `TSConstructSignatureDeclaration`.
    ConstructSignature(ConstructSignature),
}

#[derive(Clone)]
pub(crate) struct CallSignature {
    pub(crate) params: Vec<Parameter>,
    pub(crate) return_type: Option<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ConstructSignature {
    pub(crate) params: Vec<Parameter>,
    pub(crate) return_type: Option<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct StaticBlock {
    pub(crate) body: Vec<Statement>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct MethodDefinition {
    pub(crate) kind: MethodKind,
    pub(crate) key: String,
    /// `[key]() {}` — see `PropertyDefinition::computed`.
    pub(crate) computed: bool,
    pub(crate) type_parameters: Vec<TypeParameter>,
    pub(crate) params: Vec<Parameter>,
    pub(crate) return_type: Option<TypeAnnotation>,
    pub(crate) body: Option<Block>,
    pub(crate) is_static: bool,
    pub(crate) is_abstract: bool,
    pub(crate) is_async: bool,
    pub(crate) is_generator: bool,
    pub(crate) accessibility: Option<Accessibility>,
    pub(crate) decorators: Vec<Decorator>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum MethodKind {
    Constructor,
    Method,
    Get,
    Set,
}

#[derive(Clone)]
pub(crate) struct PropertyDefinition {
    pub(crate) key: String,
    /// `[key]: number` — oxc keeps this on the node, not on `PropertyKey`.
    pub(crate) computed: bool,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) init: Option<Expression>,
    pub(crate) is_static: bool,
    pub(crate) readonly: bool,
    /// `private` / `protected` / `public`; `None` when the member writes none.
    pub(crate) accessibility: Option<Accessibility>,
    /// `_Params` 的 `title?: string` 与接口成员的 `x?: T` 都靠这一位。
    pub(crate) optional: bool,
    /// `declare value!: T` — the definite-assignment assertion on a class field.
    pub(crate) definite: bool,
    /// `abstract name: string` — an abstract *property*, which oxc flags on the node.
    pub(crate) is_abstract: bool,
    pub(crate) decorators: Vec<Decorator>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum Accessibility {
    Public,
    Protected,
    Private,
}

#[derive(Clone)]
pub(crate) struct AccessorProperty {
    pub(crate) key: String,
    /// `accessor [key]` — see `PropertyDefinition::computed`.
    pub(crate) computed: bool,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) decorators: Vec<Decorator>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsIndexSignature {
    pub(crate) parameter: Parameter,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// Shared declaration pieces
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct Parameter {
    pub(crate) binding: BindingPattern,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) default: Option<Expression>,
    /// The `...` in a rest parameter.
    pub(crate) rest: bool,
    /// `function f(text?: string)` — the `?` before the type.
    pub(crate) optional: bool,
    /// Constructor parameter properties: `constructor(public label: string)`.
    pub(crate) accessibility: Option<Accessibility>,
    pub(crate) readonly: bool,
    pub(crate) is_override: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum BindingPattern {
    Identifier(String),
    Object(ObjectBinding),
    Array(ArrayBinding),
    /// `{ a = 1 }` / `[a = 1]` — oxc's `AssignmentPattern`.
    Assignment(BindingAssignment),
    /// `[a.b] = xs` — a member target on the left of a destructuring assignment.
    Member(Box<Expression>),
}

#[derive(Clone)]
pub(crate) struct BindingAssignment {
    pub(crate) left: Box<BindingPattern>,
    /// Boxed: `BindingPattern -> BindingAssignment -> Expression -> AssignmentExpression
    /// -> AssignmentTarget -> BindingPattern` is otherwise an infinite-size type (`E0072`).
    pub(crate) right: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ObjectBinding {
    pub(crate) properties: Vec<(String, BindingPattern)>,
    pub(crate) rest: Option<String>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ArrayBinding {
    pub(crate) elements: Vec<Option<BindingPattern>>,
    pub(crate) rest: Option<String>,
    pub(crate) span: AimSpan,
}

/// A type annotation, verbatim.
///
/// Types are only ever *checked*; nothing rewrites them, and `es2abc` wants the source
/// spelling. Modelling them structurally would add ten node kinds with no consumer.
#[derive(Clone)]
pub(crate) struct TypeAnnotation {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// Expressions (39) — mirrors `oxc_ast::ast::Expression`
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum Expression {
    Boolean(BooleanLiteral),
    Null(NullLiteral),
    Numeric(NumericLiteral),
    BigInt(BigIntLiteral),
    RegExp(RegExpLiteral),
    String(StringLiteral),
    Template(TemplateLiteral),
    Identifier(Identifier),
    MetaProperty(MetaProperty),
    Super(Super),
    Array(ArrayExpression),
    Arrow(ArrowFunctionExpression),
    Assignment(AssignmentExpression),
    Await(AwaitExpression),
    Binary(BinaryExpression),
    Call(CallExpression),
    Chain(ChainExpression),
    Class(ClassExpression),
    Conditional(ConditionalExpression),
    Function(FunctionExpression),
    Import(ImportExpression),
    Logical(LogicalExpression),
    New(NewExpression),
    Object(ObjectExpression),
    Parenthesized(ParenthesizedExpression),
    Sequence(SequenceExpression),
    TaggedTemplate(TaggedTemplateExpression),
    This(ThisExpression),
    Unary(UnaryExpression),
    Update(UpdateExpression),
    Yield(YieldExpression),
    PrivateIn(PrivateInExpression),
    JsxElement(JsxElement),
    JsxFragment(JsxFragment),
    TsAs(TsAsExpression),
    TsSatisfies(TsSatisfiesExpression),
    TsTypeAssertion(TsTypeAssertion),
    TsNonNull(TsNonNullExpression),
    TsInstantiation(TsInstantiationExpression),
    // `MemberExpression`'s three variants, injected into oxc's `Expression` by
    // `inherit_variants!` (js.rs:150). `a.b`, `a[b]` and `a.#b` are the most common
    // expressions in real code, so they cannot be folded into `Call`/`Identifier`.
    ComputedMember(ComputedMemberExpression),
    StaticMember(StaticMemberExpression),
    PrivateField(PrivateFieldExpression),
}

#[derive(Clone)]
pub(crate) struct BooleanLiteral {
    pub(crate) value: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct NullLiteral {
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct NumericLiteral {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct BigIntLiteral {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct RegExpLiteral {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct StringLiteral {
    pub(crate) value: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TemplateLiteral {
    pub(crate) quasis: Vec<String>,
    pub(crate) expressions: Vec<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct Identifier {
    pub(crate) name: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct MetaProperty {
    /// `import.meta` / `new.target`
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct Super {
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ArrayExpression {
    pub(crate) elements: Vec<ArrayElement>,
    pub(crate) span: AimSpan,
}

/// `[...a]` and `[a, , b]` both need a slot the plain `Expression` list cannot give.
#[derive(Clone)]
pub(crate) enum ArrayElement {
    Expression(Expression),
    Spread(SpreadElement),
    /// The gap between two commas.
    Elision(AimSpan),
}

#[derive(Clone)]
pub(crate) struct ArrowFunctionExpression {
    pub(crate) type_parameters: Vec<TypeParameter>,
    pub(crate) params: Vec<Parameter>,
    pub(crate) return_type: Option<TypeAnnotation>,
    pub(crate) body: ArrowBody,
    pub(crate) is_async: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum ArrowBody {
    Block(Block),
    Expression(Box<Expression>),
}

#[derive(Clone)]
pub(crate) struct AssignmentExpression {
    pub(crate) left: AssignmentTarget,
    pub(crate) operator: String,
    pub(crate) right: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum AssignmentTarget {
    Expression(Box<Expression>),
    Pattern(BindingPattern),
}

#[derive(Clone)]
pub(crate) struct AwaitExpression {
    pub(crate) argument: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct BinaryExpression {
    pub(crate) left: Box<Expression>,
    pub(crate) operator: String,
    pub(crate) right: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct CallExpression {
    pub(crate) callee: Box<Expression>,
    pub(crate) arguments: Vec<Argument>,
    pub(crate) type_arguments: Vec<TypeAnnotation>,
    /// `a?.b()` — the optional flag belongs to the chain, not the call.
    pub(crate) optional: bool,
    pub(crate) span: AimSpan,
}

/// `f(a, ...rest)` — a spread argument is not an ordinary expression slot.
#[derive(Clone)]
pub(crate) enum Argument {
    Expression(Expression),
    Spread(SpreadElement),
}

/// `...argument` in an array literal, an object literal or a call.
///
/// oxc keeps this out of `Expression` (it is a variant of `ArrayExpressionElement` and of
/// `Argument`), so AIM defines it once here rather than three times.
#[derive(Clone)]
pub(crate) struct SpreadElement {
    pub(crate) argument: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ChainExpression {
    /// The innermost expression the `?.` chain wraps.
    pub(crate) expression: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ClassExpression {
    /// Boxed: `ClassDeclaration` holds `Option<Expression>`, so an inline class here is a
    /// recursive type with infinite size (`E0072`).
    pub(crate) class: Box<ClassDeclaration>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ConditionalExpression {
    pub(crate) test: Box<Expression>,
    pub(crate) consequent: Box<Expression>,
    pub(crate) alternate: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct FunctionExpression {
    pub(crate) name: Option<String>,
    pub(crate) params: Vec<Parameter>,
    pub(crate) return_type: Option<TypeAnnotation>,
    pub(crate) body: Block,
    pub(crate) is_async: bool,
    pub(crate) is_generator: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ImportExpression {
    pub(crate) source: Box<Expression>,
    pub(crate) options: Option<Box<Expression>>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct LogicalExpression {
    pub(crate) left: Box<Expression>,
    pub(crate) operator: String,
    pub(crate) right: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct NewExpression {
    pub(crate) callee: Box<Expression>,
    pub(crate) arguments: Vec<Expression>,
    /// Kept verbatim: `oxc_codegen` drops `new` arguments of a parameterised construction,
    /// and the reference keeps the type arguments (`Repeat<Item>(source)`).
    pub(crate) type_arguments: Vec<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ObjectExpression {
    pub(crate) properties: Vec<ObjectProperty>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ObjectProperty {
    pub(crate) kind: PropertyKind,
    /// `None` for `{...o}`.
    pub(crate) key: Option<String>,
    /// `{[k]: v}` — the key above is not a bare name.
    pub(crate) computed: bool,
    /// The spread target for `{...o}` (`kind: Spread`); `None` only for an accessor pair
    /// whose body this node does not carry.
    pub(crate) value: Option<Expression>,
    /// `{ f(): void {} }` is a method, `{ f: function () {} }` is not. Same semantics,
    /// different text — the round-trip gate compares text.
    pub(crate) method: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) enum PropertyKind {
    Init,
    Get,
    Set,
    Spread,
}

#[derive(Clone)]
pub(crate) struct ParenthesizedExpression {
    pub(crate) expression: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct SequenceExpression {
    pub(crate) expressions: Vec<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TaggedTemplateExpression {
    pub(crate) tag: Box<Expression>,
    pub(crate) quasi: TemplateLiteral,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ThisExpression {
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct UnaryExpression {
    pub(crate) operator: String,
    pub(crate) argument: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct UpdateExpression {
    pub(crate) operator: String,
    pub(crate) argument: Box<Expression>,
    pub(crate) prefix: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct YieldExpression {
    pub(crate) argument: Option<Box<Expression>>,
    pub(crate) delegate: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct PrivateInExpression {
    pub(crate) private_name: String,
    pub(crate) right: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct JsxElement {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct JsxFragment {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsAsExpression {
    pub(crate) expression: Box<Expression>,
    pub(crate) type_annotation: TypeAnnotation,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsSatisfiesExpression {
    pub(crate) expression: Box<Expression>,
    pub(crate) type_annotation: TypeAnnotation,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsTypeAssertion {
    pub(crate) expression: Box<Expression>,
    pub(crate) type_annotation: TypeAnnotation,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsNonNullExpression {
    pub(crate) expression: Box<Expression>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsInstantiationExpression {
    pub(crate) expression: Box<Expression>,
    pub(crate) type_arguments: Vec<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ComputedMemberExpression {
    pub(crate) object: Box<Expression>,
    pub(crate) expression: Box<Expression>,
    /// `a?.[b]`
    pub(crate) optional: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct StaticMemberExpression {
    pub(crate) object: Box<Expression>,
    pub(crate) property: String,
    /// `a?.b`
    pub(crate) optional: bool,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct PrivateFieldExpression {
    pub(crate) object: Box<Expression>,
    pub(crate) private_name: String,
    /// `a?.#b`
    pub(crate) optional: bool,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// AIM semantic layer (8)
// ---------------------------------------------------------------------------

/// One `@Component` / `@ComponentV2` struct, after its protocol is decided.
///
/// The platform facts live here rather than in a front end: `@Entry`, `@CustomDialog` and
/// `@Reusable` are ArkUI concepts, not syntax, so any source language that can state them
/// gets the same lowering from `aim2abc`.
#[derive(Clone)]
pub(crate) struct Component {
    pub(crate) name: String,
    pub(crate) protocol: ComponentProtocol,
    /// `@Entry`: the struct is a page root and gets the route footer.
    pub(crate) is_entry: bool,
    /// `@CustomDialog`: the class carries the controller setter its call site assigns through.
    pub(crate) is_dialog: bool,
    /// `@Reusable`: the struct joins the module's `recycleComponents`.
    pub(crate) is_reusable: bool,
    /// Where the declaration starts in the source, decorators included: the emitted class
    /// stands where its struct stood.
    pub(crate) declaration_offset: usize,
    pub(crate) decorators: Vec<Decorator>,
    pub(crate) fields: Vec<StateField>,
    pub(crate) methods: Vec<MethodDefinition>,
    pub(crate) lifecycle: Vec<LifecycleMember>,
    pub(crate) build: Option<Frame>,
    pub(crate) span: AimSpan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComponentProtocol {
    V1,
    V2,
}

#[derive(Clone)]
pub(crate) struct Decorator {
    pub(crate) name: String,
    pub(crate) arguments: Vec<Expression>,
    /// `@markIt()` vs `@markIt` — both are legal, and they print differently.
    pub(crate) is_call: bool,
    pub(crate) span: AimSpan,
}

/// A decorated struct member together with the accessor the protocol derives from it.
#[derive(Clone)]
pub(crate) struct StateField {
    pub(crate) name: String,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) decorators: Vec<Decorator>,
    /// The accessibility the source wrote (`private` / `protected` / `public`), verbatim.
    ///
    /// V1 defaults the backstore to `private` when the source wrote none; V2 keeps exactly what
    /// was written. Keeping the source's word and the defaulting rule apart is why this is
    /// `Option` rather than a pre-defaulted string.
    pub(crate) accessibility: Option<String>,
    /// `readonly name: T`: the modifier survives into the emitted declaration.
    pub(crate) is_readonly: bool,
    /// `name?: T`: the marker stays on the backstore too.
    pub(crate) is_optional: bool,
    /// The initializer as written, without the `=`. `None` when the member has none.
    pub(crate) initial: Option<String>,
    /// The argument of a keyed decorator (`@StorageLink('key')`), as written, without quotes.
    pub(crate) key: Option<String>,
    /// Where that argument sits, so a printed literal keeps the quote style the source used.
    pub(crate) key_span: Option<AimSpan>,
    pub(crate) backstore: Option<Backstore>,
    pub(crate) accessor: Option<Accessor>,
    pub(crate) span: AimSpan,
}

/// The 15 `ObservedProperty*` / `SynchedProperty*` / `createStorage*` / `initializeConsume`
/// forms, named so `aim2es` can pick the constructor.
#[derive(Clone)]
pub(crate) struct Backstore {
    /// The class the constructor names (`new <kind>(...)`).
    pub(crate) kind: BackstoreKind,
    /// The class the field is *declared* with, when it differs.
    ///
    /// `v1_backstore_type` documents the asymmetry on purpose: a `@Link` whose type is not
    /// simple declares `SynchedPropertySimpleOneWayPU` while its constructor builds
    /// `SynchedPropertyObjectTwoWayPU`. One field cannot carry both, and `aim2es` needs the
    /// declaration to print the member back verbatim. `None` means they are the same.
    pub(crate) declared_as: Option<BackstoreKind>,
    pub(crate) type_annotation: Option<TypeAnnotation>,
    pub(crate) span: AimSpan,
}

/// The classes a V1 member is backed by.
///
/// The list is what `stage/process_component_member.rs::emit_v1_field_init` and
/// `pre_define.rs` actually name, not what the runtime happens to export. Four names that a
/// first pass listed from ArkTS knowledge were removed after checking: `ObjectPU`,
/// `SynchedPropertyOneWayPU` and `SynchedPropertyTwoWayPU` have no producer (the code only
/// ever builds the `Simple`/`Object` variants), and `CreateStoragePropReuseDecl` survives only
/// in one comment. Two that do exist had been missing: `LocalStorage` has its own pair of
/// factory calls.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackstoreKind {
    ObservedPropertySimplePU,
    ObservedPropertyObjectPU,
    ObservedPropertyAbstractPU,
    SynchedPropertySimpleOneWayPU,
    SynchedPropertySimpleTwoWayPU,
    SynchedPropertyObjectOneWayPU,
    SynchedPropertyObjectTwoWayPU,
    SynchedPropertyNesedObjectPU,
    CreateStorageLink,
    CreateStorageProp,
    CreateLocalStorageLink,
    CreateLocalStorageProp,
    InitializeConsume,
}

/// `private __x: <backstore><T>` plus its get/set pair. `@ObjectLink` has no setter.
#[derive(Clone)]
pub(crate) struct Accessor {
    pub(crate) has_setter: bool,
    pub(crate) span: AimSpan,
}

/// One of the 11 protocol members.
#[derive(Clone)]
pub(crate) struct LifecycleMember {
    pub(crate) kind: LifecycleKind,
    pub(crate) body: Option<Block>,
    pub(crate) span: AimSpan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LifecycleKind {
    SetInitiallyProvidedValue,
    UpdateStateVars,
    PurgeVariableDependenciesOnElmtId,
    AboutToBeDeleted,
    UpdateRecycleElmtId,
    ResetStateVarsOnReuse,
    InitParam,
    ResetParam,
    ResetConsumer,
    ResetComputed,
    ResetMonitorsOnReuse,
}

/// One `observeComponentCreation2` frame: the component call, its position and its children.
///
/// This is the whole shape of `process_component_build.rs`: a flat, nested sequence of
/// these frames replaces the declared component tree.
#[derive(Clone)]
pub(crate) struct Frame {
    pub(crate) view_class: String,
    pub(crate) construct_params: Vec<Expression>,
    pub(crate) page: Option<String>,
    pub(crate) line: u32,
    pub(crate) column: u32,
    pub(crate) param_generator: Option<ParamGenerator>,
    pub(crate) children: Vec<Frame>,
    pub(crate) span: AimSpan,
}

/// The `paramsLambda` assigned to `componentCall.paramsGenerator_`.
#[derive(Clone)]
pub(crate) struct ParamGenerator {
    pub(crate) params: Vec<Parameter>,
    pub(crate) body: Option<Block>,
    pub(crate) span: AimSpan,
}

/// A fragment the reference requires verbatim, because `oxc_codegen` would print it
/// differently: `new` arguments, object-property aliasing, import aliasing.
#[derive(Clone)]
pub(crate) struct RawFragment {
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
}
#[derive(Clone)]
pub(crate) enum NamespaceKind {
    Namespace,
    Module,
    Global,
}
