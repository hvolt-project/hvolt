//! The AIM node set: 74 kinds, exported from `oxc_ast-0.75.1`'s own enums rather than
//! written from memory, so `aim2es` can map every one back to an oxc node.
//!
//! Every node carries an `AimSpan`. Types are the one exception to structural modelling: the
//! only transformations that touch a type position are checks, so a type position travels as
//! structured facts (`TypeFacts`, `FieldTypeMember`; S9-0/S9-1) instead of syntax.

#![allow(dead_code)]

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
    /// Start offset of the token this comment is attached to, as the parser computed it.
    ///
    /// `oxc_codegen` prints a comment at the node whose span starts here: `build_comments`
    /// keys its map by `attached_to` and `print_leading_comments` looks the node up by its own
    /// `span.start`. The offset therefore has to travel with the comment; re-deriving it from
    /// `span` would re-attach the comment to a different token.
    pub(crate) attached_to: u32,
    /// Which side of that token the comment sits on.
    ///
    /// `oxc_codegen` keeps a comment only when it is leading (`oxc_codegen-0.75.1/src/
    /// comment.rs:28`: `is_leading()` gates every branch that sets `add`), so a comment stored
    /// without this field is a comment that is never printed at all.
    pub(crate) position: CommentPosition,
    /// Whether a newline precedes and/or follows the comment.
    pub(crate) newlines: CommentNewlines,
}

/// Which side of the token a comment is on.
///
/// AIM's own copy of the `oxc_ast` enum, beside `AimSpan`: the node set carries no
/// types, and the conversion sits at the `frontend` / `backend` boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommentPosition {
    /// Before the token: `// why` on the line above the statement it explains.
    Leading,
    /// After the token, on the same line.
    Trailing,
}

/// Whether a newline precedes and/or follows a comment.
///
/// `oxc_codegen` reads both flags (`preceded_by_newline` / `followed_by_newline`) when it
/// decides whether a printed comment needs a line of its own, so they travel with the comment.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CommentNewlines {
    /// A newline separates the comment from what comes before it.
    pub(crate) before: bool,
    /// A newline separates the comment from what comes after it.
    pub(crate) after: bool,
}

/// A source range in the file this node came from.
///
/// AIM's own type, not oxc's: the node set carries no foreign range type. The
/// conversions to and from `oxc_span::Span` sit at the `frontend` / `backend` boundaries.
pub(crate) use crate::aim::span::AimSpan;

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
    /// **临时透传，不是 AIM 的目标节点**：一条 AIM 还没有节点的声明（`interface` / `type`），
    /// 原文照抄。存在的理由、删除条件与删除时要同步改的地方都写在 `note` 里，也说在
    /// [`PendingDeclaration`] 的文档里。
    ///
    /// 挂 `#[deprecated]` 不是装饰：它让「谁在碰这条临时通道」在编译器层面可枚举 —— 每个使用点
    /// 都配一个 `#[expect(deprecated)]`，等这个变体被真节点取代时，那些 `expect` 会因为不再被满足
    /// 而变成编译错误，于是清理是编译器催出来的，不是靠记忆。
    #[deprecated(
        note = "临时透传（pending passthrough）：`through_aim` 往返会吃掉生成代码里 AIM 未建模的\
                声明。实测证据：`CMP_DEBUG=1` 报 golden 有 `InterfaceDeclaration \
                Identifier:VisualPage_Params` 而 actual 没有，142 个 oracle fixture 因此 AST 差异。\
                删除条件：`interface` 与 `type` 在 AIM 里有真节点之后。\
                删的时候要同步改两处：`frontend/statement.rs::lower_statements` 的保留分支，\
                与 `gate/walk_src.rs::stmts` 的 source mirror（一处构造、一处配对，都不能单独活）。"
    )]
    PendingDeclaration(PendingDeclaration),
}

/// 一条 AIM 还没有节点的声明，原文照抄 —— 过渡实现（pending passthrough）。
///
/// **为什么存在。** `ets_component` 在文本层生成 `interface <Name>_Params`，这段文本随后被送进
/// `build/lower/aim_stage.rs::roundtrip`。AIM 的 `frontend/declaration.rs::lower_declaration` 对
/// `interface` 与 `type` 返回 `None`（这是对的：AIM 里它们还没有节点），而
/// `frontend/statement.rs::lower_statements` 过去用 `filter_map` 把这个 `None` 直接丢掉。于是
/// 「生成代码里的 interface」在往返后消失：`CMP_DEBUG=1` 报 golden 有
/// `InterfaceDeclaration Identifier:VisualPage_Params`、actual 没有，142 个 oracle fixture 判
/// AST 差异。旧实现的前提是「源码里的类型声明被丢掉时，门禁的 source mirror 也丢同样的语句，
/// 两边节点序列因此对齐」—— 这对源码里的类型声明成立，对生成代码里的 interface 不成立，因为
/// 那是**要交给 `es2abc` 的产物**，丢掉就是丢产物。
///
/// 现在未建模的声明原样通过而不是被吃掉：建模范围可以逐步扩大，未建模的部分透传，每一步都不
/// 产生 fail。
///
/// **什么条件下才能删。** `interface` 与 `type` 在 AIM 里有真节点之后（`AIM-TYPES-AUDIT.md` §2
/// 的 `Declaration::Interface` / `Declaration::TypeAlias`）。这个结构体与
/// `Statement::PendingDeclaration` 一起删，`#[deprecated]` 的 `note` 会把条件再复述一遍。
///
/// **删的时候要同步改哪里。** ① `frontend/statement.rs::lower_statements` 的保留分支（那个
/// `unwrap_or_else` 现在把 `None` 变成原文，要变回按真节点构造）；② `gate/walk_src.rs::stmts`
/// 的 source mirror（它现在为同一条语句发一条 `Statement::Raw` 记录，要跟着改）。少改任何一处，
/// 「节点守恒」这一组判据都会在第一个带 `interface` 的 fixture 上红。
#[derive(Clone)]
pub(crate) struct PendingDeclaration {
    /// 语句的源文本，逐字保留：`span` 覆盖的源码切片，不做任何重新格式化。
    pub(crate) raw: String,
    pub(crate) span: AimSpan,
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
    /// `catch (e: Error)` -- the caught binding's annotation as structured facts (S9-0). The
    /// source spelling rides in `TypeFacts.spelling`; the printer rebuilds `: T` from it. No
    /// type node is kept (S9-3), so the facts are the only carrier of the position.
    pub(crate) type_facts: TypeFacts,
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
// Declarations (6) — mirrors `oxc_ast::ast::Declaration`
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum Declaration {
    Variable(VariableDeclaration),
    Function(FunctionDeclaration),
    Class(ClassDeclaration),
    Using(UsingDeclaration),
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
    /// The type position as structured facts (S9-0); the source spelling is not kept.
    pub(crate) type_facts: TypeFacts,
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

/// The `"use …"` directive prologue a declaration carries: `@Sendable` and `@Concurrent`.
///
/// These are **source-level** facts, not text. The ArkTS back end turns a set bit into the
/// directive `es2abc` reads (`build/ets/sendable.rs`: `"use sendable"`, `"use concurrent"`),
/// so AIM stores the fact and the back end writes the spelling. Verbatim directive *text*
/// is the other axis and lives on `Block.directives` / `AimFile.directives`; a flag here
/// must never be printed by the round-trip printer.
#[derive(Clone, Copy, Default)]
pub(crate) struct DirectiveFlags {
    /// `@Sendable` on the declaration — sendable across task-pool threads.
    pub(crate) sendable: bool,
    /// `@Concurrent` on the declaration — runnable by the task pool.
    pub(crate) concurrent: bool,
}

#[derive(Clone)]
pub(crate) struct FunctionDeclaration {
    pub(crate) name: String,
    /// `export declare function helper(): string` — `.d.ts` style ambient declaration.
    pub(crate) is_declare: bool,
    /// The written type-parameter list's source bytes between the angle brackets
    /// (`T extends object` in `function f<T extends object>()`), `None` when the function
    /// wrote none. A function's `<...>` is type-only (S9-3 keeps no type-parameter node), so
    /// these bytes are the only thing the printer can put `f<T>(...)` back from.
    pub(crate) params: Vec<Parameter>,
    /// The return type position as structured facts (S9-0).
    pub(crate) return_type_facts: TypeFacts,
    pub(crate) body: Option<Block>,
    pub(crate) is_async: bool,
    pub(crate) is_generator: bool,
    pub(crate) decorators: Vec<Decorator>,
    /// `@Sendable` / `@Concurrent` on the declaration.
    pub(crate) directives: DirectiveFlags,
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct ClassDeclaration {
    pub(crate) name: String,
    /// `class Box<T>` / `class Holder<T extends Named>` -- the written list's source bytes
    /// between the angle brackets, `None` when the class writes none. The list is type-only
    /// and AIM keeps no type-parameter node (S9-3), so these bytes are the only thing the
    /// printer can put `<T>` back from.
    pub(crate) extends: Option<Expression>,
    /// The written `implements` clause's types as source bytes between the first and the last
    /// entry (`Shape`, `A, B<T>`), `None` when the class implements nothing. The clause is a
    /// type position and AIM keeps no node for it (S9-3), so the printer rebuilds the entries
    /// from these bytes; the `type_facts` reservation below never had a producer.
    /// Reserved for the `implements` references (S9-DESIGN.md section 1.3). **No producer
    /// writes it** and no criterion reads it: section 5 item 6 records that the corpus has no
    /// sample proving the binder's rule for this position, so the rule is not written here.
    pub(crate) type_facts: TypeFacts,
    pub(crate) members: Vec<ClassElement>,
    pub(crate) decorators: Vec<Decorator>,
    /// `abstract class X`
    pub(crate) is_abstract: bool,
    /// `declare class X`
    pub(crate) is_declare: bool,
    /// `@Sendable` / `@Concurrent` on the declaration.
    pub(crate) directives: DirectiveFlags,
    pub(crate) span: AimSpan,
}

/// One `enum` member: its name, its initializer as written, and the value TypeScript gives it.
///
/// Mirrors `oxc`'s `TSEnumMember` plus the resolved value: `fill_enum_initializers`
/// (`build/lower/enum_init.rs`) writes that value into the emitted source today, so the back
/// end needs it as data instead.
#[derive(Clone)]
pub(crate) struct EnumMember {
    pub(crate) name: String,
    /// `B = 2` — the initializer as the source spells it; `None` when the member is implicit.
    pub(crate) init: Option<Expression>,
    /// The value the checker gives the member (`Off = 0`, `On = 1`, `B = A * 2` folded to `2`).
    /// `None` until `ets2aim` evaluates the initializer, and for a member that is not a
    /// compile-time constant.
    pub(crate) value: Option<ConstValue>,
    pub(crate) span: AimSpan,
}

/// A compile-time constant, the two shapes an `enum` member can settle to in this language.
///
/// These are the same two `enum_init::Value` distinguishes; the string is the **content**,
/// without quotes. A quote is a spelling the back end chooses, not part of the value.
#[derive(Clone)]
pub(crate) enum ConstValue {
    Number(f64),
    String(String),
}

#[derive(Clone)]
pub(crate) struct EnumDeclaration {
    pub(crate) name: String,
    pub(crate) members: Vec<EnumMember>,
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
    /// Whether this import is visible at run time: `true` when at least one of its bindings is
    /// read in a **value** position, or when the statement has no binding at all (a bare
    /// `import './x'`, which runs code elsewhere).
    ///
    /// The reference decides the same fact per binding: `AddImportDecl(isType)` builds a
    /// `TypeAliasDecl` clause for a type-only import and a `ConstDecl` otherwise
    /// (`parser/statementParser.cpp:2945-2954`), and a type alias never reaches the module record
    /// (`parser/module/sourceTextModuleRecord.cpp:175-201`). AIM keeps the fact on the nodes so
    /// the back end can build the same table without a text pass: the front end fills the source
    /// spelling ([`ImportSpecifier::value_used`]) and P6
    /// (`aim::pass::imports::settle_imports`, which runs last) lowers it where the final code
    /// never reads the binding.
    pub(crate) runtime_referenced: bool,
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

/// One binding an `import` brings in.
///
/// `value_used` is that binding's **runtime visibility**: `true` when the file reads the local
/// name in a value position, `false` when the name only ever appears as a type. The reference
/// builds a type-only binding as a `TypeAliasDecl` (`parser/statementParser.cpp:2945-2954`), and
/// `AssignIndexToModuleVariable` only numbers a `ModuleVariable`
/// (`parser/module/sourceTextModuleRecord.cpp:175-201`), so such a binding never enters the module
/// record's `regular` table and never takes an index. The printed text used to say that by
/// splitting the statement into a value clause and an `import type` clause; the node says it now
/// (`D11-DESIGN.md` §3.3 P6).
///
/// The **front end** fills the source spelling: `false` for every binding of an `import type`
/// statement and for a `{ type X }` specifier, `true` otherwise. P6
/// (`aim::pass::imports::settle_imports`) then lowers the ceiling on the code the other passes
/// left, where a binding's last value read may be gone (P4's literals, P5's deletions).
#[derive(Clone)]
pub(crate) enum ImportSpecifier {
    Named {
        imported: String,
        local: String,
        value_used: bool,
    },
    Default {
        local: String,
        value_used: bool,
    },
    Namespace {
        local: String,
        value_used: bool,
    },
}

impl ImportSpecifier {
    /// The local name this binding introduces (`c` in `import { b as c }`, `ns` in
    /// `import * as ns`).
    pub(crate) fn local(&self) -> &str {
        match self {
            Self::Named { local, .. }
            | Self::Default { local, .. }
            | Self::Namespace { local, .. } => local,
        }
    }

    /// Whether the program reads this binding in a value position (`value_used`).
    pub(crate) fn value_used(&self) -> bool {
        match self {
            Self::Named { value_used, .. }
            | Self::Default { value_used, .. }
            | Self::Namespace { value_used, .. } => *value_used,
        }
    }

    /// Settle the binding from the final code: it stays a value only if the source spelled it as
    /// one **and** the settled file still reads the name in a value position. Answers whether the
    /// field changed.
    ///
    /// The source spelling is a ceiling, so this can only lower a binding, never turn a
    /// type-only-spelled one on — which is what makes P6 idempotent and keeps `import type …` /
    /// `{ type X }` authoritative (`aim::pass::imports`).
    pub(crate) fn settle_value_used(&mut self, read_in_value_position: bool) -> bool {
        let slot = match self {
            Self::Named { value_used, .. }
            | Self::Default { value_used, .. }
            | Self::Namespace { value_used, .. } => value_used,
        };
        let settled = *slot && read_in_value_position;
        if *slot == settled {
            return false;
        }
        *slot = settled;
        true
    }
}

#[derive(Clone)]
pub(crate) struct ExportNamedDeclaration {
    pub(crate) declaration: Option<Box<Declaration>>,
    pub(crate) specifiers: Vec<(String, String)>,
    pub(crate) source: Option<String>,
    /// `export type { A }` — the clause names types only (`import_kind`/`export_kind` in oxc).
    ///
    /// Without it the printer writes `export_kind: Value` and a type-only export becomes a
    /// value export, which is a different program once the type declaration is gone
    /// (`PIPELINE.md` section 3.7 item 3). The corpus spells `export type` zero times today,
    /// so this is the potential case the design asks for, filled from the source's own kind.
    pub(crate) type_only: bool,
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
// Class elements (4) — mirrors `oxc_ast::ast::ClassElement`
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) enum ClassElement {
    StaticBlock(StaticBlock),
    Method(MethodDefinition),
    Property(PropertyDefinition),
    Accessor(AccessorProperty),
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
    /// `identity<T>(input: T)` -- the written list's source bytes between the angle brackets,
    /// `None` when the method writes none. Type-only, so AIM keeps no type-parameter node
    /// (S9-3); the printer rebuilds `<...>` from these bytes.
    /// `[key]() {}` — see `PropertyDefinition::computed`.
    pub(crate) computed: bool,
    pub(crate) params: Vec<Parameter>,
    /// The same return type position as structured facts (S9-0).
    pub(crate) return_type_facts: TypeFacts,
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
    /// The type position as structured facts (S9-0).
    pub(crate) type_facts: TypeFacts,
    /// The same type position, projected for a back end (`aim::types`).
    pub(crate) field_type: FieldType,
    /// The `AddFieldType` operand sequence of the same type position (S9-0, additive).
    /// Empty when the member writes no annotation.
    pub(crate) field_type_members: Vec<FieldTypeMember>,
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
    /// The type position as structured facts (S9-0).
    pub(crate) type_facts: TypeFacts,
    /// The same type position, projected for a back end (`aim::types`).
    pub(crate) field_type: FieldType,
    pub(crate) decorators: Vec<Decorator>,
    pub(crate) span: AimSpan,
}

// ---------------------------------------------------------------------------
// Shared declaration pieces
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct Parameter {
    pub(crate) binding: BindingPattern,
    /// The type position as structured facts (S9-0).
    pub(crate) type_facts: TypeFacts,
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

/// One type position, projected: the `TypeId` code a back end writes and why it is that code.
///
/// Two bytes of payload, `Copy`, no `String`, no span: a back end reads neither the source
/// spelling nor the span (`work/migrate-align/TYPES-PROJECTION-DESIGN.md` §1.1). The shape is
/// not decoration. Three codes carry four states -- no annotation and a written `any` are both
/// `any` without degradation, `void` on a field and every reference type are both `any` with
/// degradation -- and `LowerReport::reference_fields` counts that last pair. One `u8` cannot
/// tell a pair apart, so the projection carries the shape beside the code.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FieldType {
    /// The field item's `TypeId`. `0x01..=0x0C` and `0x0E` are the 13 values the writer
    /// accepts; `0x00` (invalid) and `0x0D` (reference) are never produced
    /// (`abc/writer.rs::is_supported_field_type`).
    pub(crate) code: u8,
    /// Why this code -- the degradation count can be read only from here.
    pub(crate) shape: FieldTypeShape,
}

/// The four ways a type position arrives, as `abc/lower.rs::field_type_code` counts them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldTypeShape {
    /// No annotation: `any`, nothing degraded.
    Absent,
    /// `number` / `boolean` / `bigint` / `any` / `unknown`: the code as written, nothing
    /// degraded.
    Primitive,
    /// `void` written on a field: `any`, degraded.
    VoidOnField,
    /// Everything else (class, interface, `string`, array, union, generic): `any`, degraded.
    Reference,
}

/// The structured facts of one type position: what a back end reads instead of the source
/// spelling (S9-0 of `work/migrate-align/S9-DESIGN.md`, section 1.3).
///
/// The facts are computed once by the producer, so a consumer stops slicing
/// the raw type text:
///
/// * `descriptor` -- the normalised type descriptor `abc/lower.rs::type_name` (`:821`) prints.
///   Its rule is that function's rule, verbatim: a built-in word answers its `pandasm`
///   spelling (`number` -> `f64`, not the source word), everything else answers
///   `L<no-whitespace spelling>;`. The measurement behind "spelling, not source word" is in
///   `S9-0-FACTS.md`.
/// * `spelling` -- the type's own source bytes, verbatim. The descriptor is this spelling's
///   projection and is deliberately lossy (`value is string` -> `Lvalueisstring;`): right for
///   the abc side, unusable for the printer, which has to put the program back exactly as the
///   source wrote it (S9-3 I1), and no normalisation can put an erased space back. The
///   producer hands in the bytes it already slices for the descriptor, so this is a kept copy,
///   not a second derivation.
/// * `references` -- the set of dotted-chain roots the binder makes lexical
///   (`binder/binder.cpp:317-345`: `SetLexical` on the leftmost identifier of a
///   `TSQualifiedName`, and never on a bare identifier). `A.B` answers `A`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TypeFacts {
    /// `abc/lower.rs::type_name`'s answer for the same type; `None` when there is no
    /// annotation at all.
    pub(crate) descriptor: Option<String>,
    /// Dotted-chain roots in source order, first occurrence kept. A bare identifier is not a
    /// member (the binder skips the plain `TSTypeReference` case), so `Foo` answers nothing.
    pub(crate) references: Vec<String>,
}

impl TypeFacts {
    /// No type position: what a node built without an annotation carries.
    pub(crate) const fn none() -> Self {
        Self {
            descriptor: None,
            references: Vec::new(),
        }
    }
}

/// One operand of `AddFieldType` (`ir/base/classDefinition.cpp:516-591`), in the shape
/// `abc/record.rs::single_field_type` reads it today.
///
/// The sequence is a union's top-level `|` operands in source order; a `@Sendable` class field
/// writes one byte per operand into the field-type buffer. Keeping the sequence means the
/// consumer never splits a union out of raw type text again (S9-1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FieldTypeMember {
    /// The keyword arm (`classDefinition.cpp:518-552`): the six words that name a bit.
    Keyword(FieldKeyword),
    /// The type-reference arm (`:554-591`): the name with any trailing type-argument list
    /// removed, and whether the name is dotted. `TSQualifiedName` is not an identifier, so a
    /// qualified name takes the `GENERIC` branch whatever it names.
    Reference { qualified: bool, name: String },
    /// A spelling the reference arm cannot read (`abc/record.rs::reference_name` answers
    /// `None`). The producer then refuses the whole buffer, as `field_type_bits` returns
    /// `None` today.
    Unsupported,
}

/// The six keyword operands `AddFieldType` writes a bit for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKeyword {
    Number,
    String,
    Boolean,
    BigInt,
    Null,
    Undefined,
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
    pub(crate) params: Vec<Parameter>,
    /// The return type position as structured facts (S9-0).
    pub(crate) return_type_facts: TypeFacts,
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
    /// The written type-argument list's source bytes between the angle brackets
    /// (`string, string` in `f<string, string>()`), `None` when the call wrote none. Like
    /// [`TypeFacts::spelling`], this is the printer's copy: AIM keeps no type node for the
    /// list (S9-3), so the bytes the source wrote are the only thing that can put it back.
    pub(crate) arguments: Vec<Argument>,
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
    /// The return type position as structured facts (S9-0).
    pub(crate) return_type_facts: TypeFacts,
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
    /// The written type-argument list's source bytes between the angle brackets
    /// (`string, string` in `new Map<string, string>([])`), `None` when the construction wrote
    /// none. Same reason as [`CallExpression::type_arguments`]: AIM keeps no type node.
    pub(crate) arguments: Vec<Expression>,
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
    /// `{ a }` versus `{ a: a }`: the same key and the same value, spelled two ways. The
    /// source's spelling is the only thing that tells them apart — nothing downstream of the
    /// node can, and `oxc_codegen` re-derives the shorthand from the key and the value alone
    /// (`oxc_codegen-0.75.1/src/gen.rs:1581-1590`), so it has to be stored here.
    pub(crate) shorthand: bool,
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
    /// The asserted type's source bytes (`Foo` in `x as Foo`). The shell keeps no type node (S9-3), so these bytes are what the printer
    /// rebuilds the position from.
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsSatisfiesExpression {
    pub(crate) expression: Box<Expression>,
    /// The constrained type's source bytes (`Foo` in `x satisfies Foo`). The shell keeps no type node (S9-3), so these bytes are what the printer
    /// rebuilds the position from.
    pub(crate) span: AimSpan,
}

#[derive(Clone)]
pub(crate) struct TsTypeAssertion {
    pub(crate) expression: Box<Expression>,
    /// The asserted type's source bytes (`Foo` in `<Foo>x`). The shell keeps no type node (S9-3), so these bytes are what the printer
    /// rebuilds the position from.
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
    /// The written type-argument list's source bytes between the angle brackets
    /// (`Foo` in `f<Foo>`), `None` when the instantiation wrote none. AIM keeps no type node
    /// (S9-3), so these bytes are what the printer rebuilds the list from.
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
    /// The declared type as a **name**, the same shape `Backstore::type_name` stores (S9-0).
    /// Filled from the emitter's `FieldInfo::type_text`; `None` when the member writes none.
    pub(crate) type_name: Option<String>,
    /// The same type position, projected for a back end (`aim::types`).
    pub(crate) field_type: FieldType,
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
    /// The type this backstore wraps, by name: `private __x: <class><type_name>`.
    ///
    /// The type's spelling as an owned name -- `number`, `Map<string, string>`,
    /// `ResourceStr[]` -- because that is all the declaration is spelled with. It is *not* a
    /// source slice: no span comes with it, so a lowering that has no source position can
    /// produce it, and neither reader (`backend/component.rs::backstore_type`, the type
    /// argument of the `createLocalStorage*` factory call) ever looked at a span.
    ///
    /// Filled beside `StateField::type_annotation` from the same `FieldInfo::type_text`, in
    /// one function, so the name and the annotation cannot drift apart.
    pub(crate) type_name: Option<String>,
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
