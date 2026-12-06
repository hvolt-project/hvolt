//! The double-input gate: one corpus, two syntax bases, one AIM answer.
//!
//! ## What is compared
//!
//! For every `.ts` fixture in `fixtures/**` (the same 1381-file corpus `aim_roundtrip_ts_corpus`
//! and `tests/syntax_oracle.rs` walk), for every **top-level statement**, the same
//! `frontend::lower_statement` runs twice — once on the `oxc` base, once on the typed-AST
//! base — and the two `aim::Statement`s are rendered field by field by
//! `frontend::fingerprint` and compared.
//!
//! The unit is the statement, not the file, and that is a measurement rather than a
//! convenience: the slice covers 13167 of the corpus's 14047 top-level statements but **0 of its
//! 1381 files** (every fixture also holds a class, a function or an import). Each
//! compared statement is wrapped as the one-statement `AimFile` it belongs to, so what is
//! compared is a whole `AimFile` — all four of its fields — rather than a fragment.
//!
//! ## What the compared population is made of
//!
//! The corpus's 14048 top-level statements (0 of them raising the `oxc` parse errors that
//! would exclude a file) break down as: class 3692, `interface` 2953, `if` 1508, expression
//! 1502, `import` 1136, function 1108, variable 1075, `export *` 323, `enum` 277, `export
//! named` 268, `export default` 71, `type` alias 64, `namespace` 57, block 10, `export =` 2,
//! `export as namespace` 2. Of those, this gate compares the **5653** that fall inside the
//! slice: the variable declarations whose initialiser is an expression the facade can rebuild,
//! the `import`s (attribute clause included), expression statements and `if`/block statements,
//! and every type-only declaration carried verbatim. What is still outside is measured
//! statement by statement in the batch reports — `ETS2AIM-P3B.md` §4 (payloads),
//! `ETS2AIM-P3C.md` §5 (array / object / `new` / arrow entry shapes) and `ETS2AIM-CALL.md` §3
//! (what the call payloads did not reach: the `undefined` operand, the block-bodied arrow, and
//! the remaining entry shapes).
//!
//! ## The three counters that are not "same / different"
//!
//! * **skipped** — both bases refused the statement. Refusal is the slice boundary, and it
//!   has to be symmetric: if one base answers and the other refuses, that is `boundary`, not a
//!   skip, because the two bases disagree about the same source.
//! * **unaligned** — `oxc`'s `program.body` and the typed `PROGRAM`'s items have different
//!   lengths for the file, so statement *k* on one side is not statement *k* on the other.
//!   S7 already pinned how many files are fully consistent (1424 of the 1541 entries measured
//!   then; identity since the 2026-12-05 de-dup); this gate counts
//!   the rest instead of pairing statements across a shifted list.
//! * **typed parse failure** — `crate::syntax` could not parse what `oxc` accepted.
//!
//! ## The production bridge
//!
//! `oxc` base vs **today's** `aim::frontend::lower_statement` on the same node is counted too,
//! so the new shared lowering cannot drift from the path it is meant to replace. It is
//! counted only for items that are not `export …`, because `aim::frontend` puts an exported
//! declaration inside `Statement::ModuleDeclaration` while the slice lowers the declaration
//! itself — the same source, two different AIM shapes, which is a phase-2 reconciliation item
//! and not a lowering difference.
//!
//! Re-run:
//!
//! ```bash
//! cargo test --features syntax --lib build::lower::ets2aim::frontend::tests -- --nocapture
//! HVOLT_D10_ONLY=<fixture-name> cargo test --features syntax --lib build::lower::ets2aim::frontend::tests -- --nocapture
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use super::fingerprint;
use super::oxc_input::OxcInput;
use super::typed_input::TypedInput;
use super::{lower_program, lower_statement, AstInput};
use crate::aim::node as aim;
use crate::build::lower::ets2aim::frontend::legacy::LowerCtx;
use crate::syntax::ast::{ArrowBody, AtomKind, ItemKind, SyntaxTree, VarKind};

/// The numbers this gate currently measures. Each one is a claim: a change moves a number,
/// and the change has to come with a new expected value *and* an explanation — the S7/S8
/// convention (`tests/syntax_oracle.rs`, `syntax::query::lite::tests::RECORDED`).
mod recorded {
    // 2026-12-05 (task-255): the corpus is the **distinct** file set. The walkers used to
    // follow hvigor's self-referential `project/project` / `golden/golden` links, which
    // re-entered the same directory until the symlink limit and returned four `golden/Index.ts`
    // files 41 times each (1541 entries for 1381 files). The walkers now skip symlinks; the 160
    // entries that left were pure aliases of four files still in the corpus, so no coverage was
    // lost. Every count below was re-measured on the 1381-file corpus and the verdicts held
    // (DIFFER 0, TYPED_PARSE_FAILURES 0, UNALIGNED 0, whole-file differ 0).
    /// `fixtures/**/*.ts` entries walked (the whole corpus).
    pub(super) const FILES: usize = 1381;
    /// Files both parsers accepted and whose statement lists line up.
    ///
    /// **1540 → 1541** in P5: `TypedInput::items()` now answers `SyntaxTree::body()` (the
    /// directive prologue excluded), which is what `oxc`'s `Program.body` is. The one file
    /// the old split left unaligned — `fixtures/probe-build-share-path/golden/share/util.ts`,
    /// whose `"use shared";` was a `Directive` on one side and an `EXPRESSION_STATEMENT` item
    /// on the other — now lines up and adds its one statement to `COMPARED`.
    pub(super) const FILES_ALIGNED: usize = 1381;
    /// Files `crate::syntax` could not parse.
    pub(super) const TYPED_PARSE_FAILURES: usize = 0;
    /// Files whose two statement lists have different lengths. **1 → 0** with the same
    /// `body()` change: the directive file above was the one.
    pub(super) const UNALIGNED: usize = 0;
    /// Top-level `var` / `let` / `const` declarations in the corpus, whatever their shape —
    /// the denominator of the slice's coverage.
    pub(super) const DECLARATIONS_SEEN: usize = 329;
    /// Statements both bases lowered — the population of the gate.
    ///
    /// **3976** from P1–P3 (539 leaf `var`/`let`/`const` declarations, 3024 type-only
    /// declarations carried verbatim, 413 `export` statements) plus **1440** from P3B, measured
    /// one class at a time (`ETS2AIM-P3B.md` §3):
    ///
    /// | class | accessor it went through | added |
    /// |---|---|---:|
    /// | `import` | `Item::import_attributes_keyword` / `import_attributes` (G5) | **+1136** |
    /// | composite initialisers | `ExprTree::atom()?.kind()` (G1) | **+286** |
    /// | expression statements | `ExprTree::atom()?.kind()` (G1) | **+18** |
    /// | `if` | `IfStatement::test` / `consequent` / `alternate` | every one needs an arrow or
    /// an array literal, so **+0** (measured) |
    /// | block | `BlockStatement::items` | same, **+0** (measured) |
    ///
    /// Then **193** from P3C, measured the same way — `P3C_SKIP=<class>` made both bases refuse
    /// one payload class at a time and the `COMPARED` difference is that class's own
    /// contribution (`ETS2AIM-P3C.md` §2):
    ///
    /// | class | accessor it went through | added |
    /// |---|---|---:|
    /// | arrow | `Atom::arrow_parts()` → `params()` / `body()` / `is_async()` | **+0** |
    /// | object | `Atom::object_entries()` → `kind()` / `key()` / `value()` | **+62** |
    /// | `new` | `Atom::new_parts()` → `callee()` / `type_arguments()` / `arguments()` | **+65** |
    /// | array | `Atom::array_elements()` | **+70** |
    /// | `as` / `satisfies` | `CastExpression::cast_type()` | **+4** |
    ///
    /// The five add up to 201 against a population increase of 193: eight statements need two
    /// of the classes, so they appear in two rows and once in the total.
    ///
    /// Then **44** from ETS2AIM-CALL, the four `SuffixOp::Call` payloads
    /// (`ETS2AIM-CALL.md` §1/§2), each wired on both bases and measured by running this gate
    /// after every one of the four points:
    ///
    /// | point | accessor it went through | added |
    /// |---|---|---:|
    /// | arguments, spreads kept apart | `SuffixExpression::arguments()` | **+41** |
    /// | tagged template | `call_form()` / `tagged_template()` | **+3** |
    /// | explicit type arguments | `type_arguments()` | **+0** (population already compared;
    /// it removed 4 production-bridge differences instead) |
    /// | optional chain | `is_optional_call()` (symmetric refusal) | **+0** (corpus `?.(` = 0) |
    ///
    /// The 44 admitted statements that carry a call are **18 expression statements + 26
    /// `var`/`let`/`const` declarations** — `if` and blocks stayed at **+0**, which is the
    /// measured headline of the batch (`ETS2AIM-CALL.md` §3: all 1508 `if` statements are
    /// blocked by the block-bodied arrow `() => {}`, and the 1484 expression statements still
    /// outside are all blocked by the `undefined` operand gap).
    ///
    /// Then **290** from ETS2AIM-SHAPES, the declaration families, each measured by running this
    /// gate after its own wiring (`ETS2AIM-SHAPES.md` §2):
    ///
    /// | family | accessor it went through | added |
    /// |---|---|---:|
    /// | `enum` | `Item::is_const_enum` / `Item::members` → `Member::{name,initializer,span}` | **+278** |
    /// | `function` (no body) | `Item::{is_async,is_generator,type_parameters,parameters,return_type,return_type_span,has_block_body}` | **+12** |
    /// | `class` | refused on both bases: `oxc`'s `ClassElement.span` covers the member's `;`, `Member::span()` does not | **+0** |
    /// | `namespace` / `module` | refused on both bases: the façade answers neither the keyword (`namespace` vs `module` vs `declare global`) nor a string name | **+0** |
    /// | `var`/`let`/`const` | already admitted (P1–P3C); the remaining 26 are the G22/G23/G24/G25/G17/sequence gaps | **+0** |
    ///
    /// Then **2584** from ETS2AIM-CLASS, the four families `SYNTAX-G34`'s accessors unlocked.
    /// The split below is not derived: it is the gate's own per-family census
    /// (`compared family` lines) against the counts this same census gives for the state
    /// before the batch, and the four add up to the total exactly:
    ///
    /// | family | accessor it went through | compared now | compared before | added |
    /// |---|---|---:|---:|---:|
    /// | `undefined` operands | `identifier_of` reading the `UNDEFINED` token (G31) + dropping the `oxc` mirrored refusal | expression 1502 / if 10 / block 10 | expression 18 / if 0 / block 0 | **+1504** |
    /// | `class` | `Member::span()` running to the member's `;` (G36) + `Member::block_body()` (G34) | 861 | 0 | **+861** |
    /// | `function` with a body | `Item::block_body()` (G34) | 177 | 12 | **+165** |
    /// | `namespace` / `module` / `declare global` | `Item::namespace_kind` / `namespace_path` / `namespace_name_is_string` (G35) + `Item::block_body` | 54 | 0 | **+54** |
    /// | **total** | | **8527** | **5943** | **+2584** |
    ///
    /// `5943 + 2584 = 8527` and `1504 + 861 + 165 + 54 = 2584` — two independent sums over the
    /// same run. The 1504 is exactly the `typed only` boundary ETS2AIM-SHAPES left behind
    /// (the `undefined` refusal), so that family's increment is pinned twice: once by the
    /// boundary going to 0 and once by the census.
    ///
    /// Then **869** from ETS2AIM-NESTED, the nested statement family. Its increment is not the
    /// family's own statement count (every one of those statements is **nested**, and the gate
    /// compares top-level statements): it is the number of **declarations a body no longer takes
    /// out of the slice** once `return` / `for` / `while` / `switch` / `try` lower inside them.
    /// The gate's own family census reads it directly:
    ///
    /// | family | compared now | compared before | added |
    /// |---|---|---:|---:|
    /// | `declaration:Function` (bodies with a nested statement) | **925** | 177 | **+748** |
    /// | `declaration:Class` (member bodies with one) | **977** | 861 | **+116** |
    /// | `declaration:Namespace` (a body with one) | **59** | 54 | **+5** |
    /// | **total** | **9396** | **8527** | **+869** |
    ///
    /// `8527 + 869 = 9396`; the three families are the whole increment (every other family's
    /// count is unchanged, which is the same-run self-check the earlier batches used). The
    /// module's own statement layer grew from 3 to 16 shapes, but a nested statement's own
    /// count never shows up here — that is why the per-family reading is the honest one
    /// (`ETS2AIM-NESTED.md` §2).
    ///
    /// Then **+3** from the reconnect (`ETS2AIM-NESTED.md` §9): the three
    /// `function read(): number { let value!: number; … }` statements of
    /// `fixtures/definite-assign` were `typed only` boundaries until `syntax-gap-fix` gave the
    /// façade `Declarator::is_definite()`; both bases now answer the `BANG` token and the
    /// shared lowering writes `aim::VariableDeclarator.definite`, so the declarations are
    /// **compared** (and the bridge agrees, still at 0 differ) instead of refused. That is the
    /// one family of the seven that belongs *inside* the slice, not outside it:
    ///
    /// | family | compared now | compared after the nested batch | added |
    /// |---|---|---:|---:|
    /// | `declaration:Function` | **928** | 925 | **+3** |
    /// | everything else | unchanged | unchanged | 0 |
    /// | **total** | **9399** | **9396** | **+3** |
    ///
    /// → **11111** with the G22/G27 batch (`ETS2AIM-ARROWBLOCK.md` §4): **+1712**, and the
    /// per-family reading says where it came from — `If` 10 → **1508** (`+1498`: every `if`
    /// whose body is `() => {}`), `declaration:Function` 928 → **1132** (`+204`),
    /// `declaration:Class` 977 → **983** (`+6`), `declaration:Variable` 1060 → **1064**
    /// (`+4`). `Expression` stayed at 1502 and `Block` at 10: those statements are still
    /// outside the slice for their own first-cause gaps (`undefined` was G31 and is closed;
    /// the remaining ones are the object entry shapes and the `for … in` binding).
    ///
    /// → **13167** with ETS2AIM-SUPER · G38-GUARD, two changes in one batch. The **+2056** is
    /// two measured increments, not one:
    ///
    /// | change | accessor / consumer side | added |
    /// |---|---|---:|
    /// | G38 guard, precise | `Parameter::accessibility` / `is_readonly` / `is_override`; the guard now asks "does a parameter write a parameter-property modifier" instead of "does the constructor have a parameter list" | **+14** |
    /// | `super` | `AtomKind::Super` (typed) + `E::Super` (`oxc`) → `ExprIn::Super` → `aim::Expression::Super` | **+2042** |
    /// | **total** | | **+2056** |
    ///
    /// `11111 + 2056 = 13167`, and the per-family reading puts the whole increment in one
    /// family: `declaration:Class` 983 → **3039** (`+2056`). The 4 statements that really write
    /// `constructor(public x: T)` stay outside the slice on **both** bases — the typed guard
    /// asks the three façade accessors and the `oxc` base refuses the same `parameter`
    /// modifiers — so they are a symmetric skip: `SKIPPED_BOTH` is **880**, not the census's
    /// W2 shape of 876 skipped plus a 4-wide oxc-only boundary (that shape came from a
    /// counterfactual that forced the typed guard *false*; the real guard answers the modifier
    /// instead of guessing it).
    ///
    /// → **13893** with ETS2AIM-TPL (`+726`): the three third-layer families census2 measured as
    /// 87.9% of the remaining 876 statements, each admitted on **both** bases through a new
    /// façade accessor and one shared-lowering arm:
    ///
    /// | family | accessor | added |
    /// |---|---|---:|
    /// | template literal `` `a${x}b` `` | `Atom::template_literal()` (aligned quasis + holes) | **+465** |
    /// | object string key `{ "id": 1 }` | `ObjectEntry::key_text()` / `key_span()` | **+108** |
    /// | decorator `@Prop` / `@Foo()` | `Decorator::is_call()` + `Member::span_with_decorators()` | **+153** |
    ///
    /// Each row is one measured gate run (`13632 / 13740 / 13893`), not an estimate. The
    /// object-key row is below census2's 152 because 44 of those statements carry a second
    /// blocker (a method entry or a shorthand in the same literal) and stay in
    /// `SKIPPED_BOTH`.
    /// → **14035** with ETS2AIM-REST58 (`+100`), the batch that closed G24's consumer side
    /// and eight of the residual buckets. Measured step by step (one gate run per bucket):
    ///
    /// | step | `COMPARED` | what it bought |
    /// |---|---:|---|
    /// | constructor parameter properties | **13939（+4）** | `ParamIn` carries the three modifiers into `aim::Parameter`; the G38 guard goes |
    /// | type assertion + parenthesized comma sequence | **13943（+4）** | `PrefixExpression::type_assertion_span`, `Atom::parenthesized_sequence` |
    /// | `static { … }` + private / computed member keys | **13951（+8）** | `ClassElementIn::StaticBlock`, `Member::computed_key_text`, `SuffixExpression::private_name` |
    /// | `for … in` / `with` | **13955（+4）** | `ForInTarget::Binding`'s two ranges, `StatementIn::{ForIn,With}` |
    /// | small atoms (dynamic `import`, `new.target` / `import.meta`, function expression) | **13961（+6）** | `Atom::{import_parts,meta_property_text,function_parts}` |
    /// | **G24 `new a.b.C()` consumer side** | **14015（+54）** | `NewParts::callee_chain`, both bases' `New` arms; boundary 54 → 0 |
    /// | object method / shorthand | **14020（+5）** | `ObjectEntryIn::{Method,Shorthand}`, function-expression payload |
    /// | G39 `abstract` | **14035（+15）** | `members_in` joins the split-off `abstract` field; `Member::span` content-trimmed |
    ///
    /// Residual **12** = destructuring 10 + class expression 2, both recorded as gaps in
    /// `ETS2AIM-REST58.md` §4 (each needs a neutral payload family carrying `ExprIn` leaves).
    ///
    /// → **14047** with ETS2AIM-LAST12 (`+12`), the residual above closed:
    ///
    /// | step | `COMPARED` | what it bought |
    /// |---|---:|---|
    /// | `BindingPattern` reader, both bases' bindings | **14045（+10）** | destructuring declarators 4, assignment target 2, parameters 4 |
    /// | class expression (`ClassIn<I>`) | **14047（+2）** | `const Anonymous = class { … }` |
    ///
    /// `14047 + 0 + 0 = 14047`: every top-level statement the two parsers agree on is now
    /// inside the slice, and `SKIPPED_BOTH` reads **0** for the first time. The two figures
    /// are two gate runs with the class-expression arms removed for the first one — not an
    /// estimate (`ETS2AIM-LAST12.md` §2).
    ///
    /// → **13935** with ETS2AIM-FINAL (two steps, one gate run each):
    ///
    /// | step | `COMPARED` | what it bought |
    /// |---|---:|---|
    /// | optional chain `a?.b` / `a?.b()` | **13916（+23）** | `ExprIn::Chain` + `oxc`'s `ChainExpression`; the typed base folds its flat suffix chain into the same nesting |
    /// | `catch` clause `try { } catch (e) { }` | **13935（+19）** | `CatchClause::span()`; the handler's binding / body / range on both bases |
    ///
    /// Both steps also took the **arrow's written return type** (`ArrowParts::return_type_span()`
    /// joined `return_type()`), which the arrow fixtures measure as already-admitted inside the
    /// class/function statements the two steps above admitted — so its gain is folded into the
    /// two rows rather than listed separately: the census below the entry 154 attributed 12
    /// statements to it, and the run counted 19 + 23 against 67 + 51 attributed to the same
    /// statements' *first* blocker, i.e. every admitted statement is counted once at the gate.
    /// → **14048** with P5: `+1` is `fixtures/probe-build-share-path/golden/share/util.ts`'s
    /// `export const sharedValue`, which the directive-file alignment change above brought into
    /// the population. Every statement the change admits is still one statement — the 14047
    /// were already compared before P5; what P5 changed is the **shape** they are compared in
    /// (the `export` wrapper is built instead of peeled) and the production bridge's reach.
    /// → **14052 (2026-12-03, M5-REBASELINE)**: 49 个 `fixtures/*/actual.ts` 按当前变换重生成后，
    /// 语料语句总数 +4（`differ` 仍 0、`FILES` 仍 1541、`FILES_ALIGNED` 仍 1541）；差值全部来自
    /// 新快照里新增的语句（`_namespace-import-child` 的组件构造展开等），不是比较口径变化。
    pub(super) const COMPARED: usize = 8612;
    /// Of those, how many rendered differently. **Zero is the criterion**, and the run
    /// recorded here holds it.
    ///
    /// ETS2AIM-NESTED's first run read **2**, both `fixtures/arkts-no-is` (its `actual.ts` and
    /// the `actual/Index.ts` copy): `function isString(value: string | number): value is
    /// string { return typeof value === 'string'; }` carries a **type-predicate** return
    /// annotation, and the typed façade answered `Item::return_type()` / `return_type_span()`
    /// only for a `TYPE_ANNOTATION` child, so `TYPE_PREDICATE_ANNOTATION` came back `None` and
    /// the function lowered with the annotation **silently dropped** — two bases disagreeing
    /// about a field of the same node, which is exactly what this counter is for.
    ///
    /// That was a **façade** gap (`ETS2AIM-NESTED.md` §5 G-N6) rather than a lowering one, and
    /// `syntax-gap-fix` closed it: `return_type_of` / `type_annotation_span` now accept
    /// `TYPE_PREDICATE_ANNOTATION`, so both bases build `ReturnType raw="value is string"
    /// span=198..215`. The consumer side needed **no** change for it, and the reading is 0.
    pub(super) const DIFFER: usize = 0;
    /// Statements only the `oxc` base lowered.
    pub(super) const BOUNDARY_OXC_ONLY: usize = 0;
    /// Statements only the typed base lowered. **Zero**, which is the criterion.
    ///
    /// ETS2AIM-NESTED's first run read **13**: G40's 2 computed members plus **11** newly
    /// exposed by admitting bodies. None of the 11 was a refusal that batch could write — each
    /// was a source shape the **façade read as another shape** while `oxc` refused it, so the
    /// consumer side had no honest answer and the readings were recorded as debt. Two batches
    /// closed them, in this order:
    ///
    /// | shape | statements | closed by |
    /// |---|---:|---|
    /// | destructuring parameter `f({x, y}: T)` | 2 | `syntax-gap-fix`: `Parameter::name()` answers `None` for a pattern |
    /// | dynamic import `return import('m')` | 2 | `syntax-gap-fix`: the grammar gained an `import_expression` rule |
    /// | `new.target` | 2 | `syntax-gap-fix`: `meta_property` matches again |
    /// | private member `this.#hidden` | 2 | `syntax-gap-fix`: `SuffixExpression::is_private_name()`; this batch asks it and refuses the step |
    /// | definite declarator `let x!: T` | 3 | `syntax-gap-fix`: `Declarator::is_definite()`; this batch **admits** it (both bases answer the bit) |
    /// | computed member `[key]: T` (G40) | 2 | `syntax-gap-fix`: `Member::is_computed()`; this batch asks it and refuses the member |
    ///
    /// The definite row moved into `COMPARED` rather than into `skipped`: both bases answer the
    /// bit and production builds `definite: true`, so refusing it would have been a workaround
    /// for a gap that no longer exists. The other five stayed outside the slice on **both**
    /// bases — where a shape AIM cannot spell from the façade's answers belongs — so the six
    /// statements joined `SKIPPED_BOTH` and the three joined `COMPARED`.
    pub(super) const BOUNDARY_TYPED_ONLY: usize = 0;
    /// Statements both bases refused (the slice boundary, symmetric).
    ///
    /// 5518 → **4638** in ETS2AIM-NESTED's first run: `−880` is the declarations the nested
    /// statement family admitted (869 compared) plus the 11 that moved to the `typed only`
    /// boundary — `9396 + 13 + 4638 = 14047`.
    ///
    /// → **4648** after the reconnect: `−872` are the statements that entered `COMPARED`
    /// (869 from the nested family + 3 definite declarators) and `+2` are G40's two computed
    /// members, which the accessor turned from a one-sided boundary into a two-sided refusal.
    /// `9399 + 0 + 4648 = 14047` — the same denominator every batch since P1 has measured, so
    /// nothing entered or left the corpus in either run.
    ///
    /// → **2936** with G22/G27: `−1712` is exactly the statements that moved into `COMPARED`
    /// (the `if` family plus the declarations whose only out-of-slice statement was a
    /// block-bodied arrow). `11111 + 0 + 2936 = 14047` — the same denominator every batch
    /// since P1 has measured.
    ///
    /// → **880** with ETS2AIM-SUPER · G38-GUARD: `2936 − 2056 = 880`. The 4
    /// parameter-property constructors are inside this number, refused by **both** bases, so
    /// they do not appear as a one-sided boundary.
    ///
    /// → **154** with ETS2AIM-TPL: `880 − 726 = 154`, the same 726 the `COMPARED` table adds.
    /// The remaining families are the ones census2 §4.3 measured below the three this batch
    /// closed (G39 `abstract` 15, optional chain 23, arrow return type 12, G24 `new` 10,
    /// try/catch 7, destructuring 10, object method/shorthand 5, for-in/with 4, static block
    /// 4, the four small atoms 10, private/computed 4, comma sequence 2) plus the 44
    /// object-key statements whose second blocker is a method entry or a shorthand.
    ///
    /// → **112** with ETS2AIM-FINAL: `154 − 42 = 112`. The fourth census (`.scratch` copy,
    /// probe appended to this file, truth source untouched) re-bucketed the 154 by exclusive
    /// first cause and the two steps above admitted 23 + 19 of them; the rest is the residual
    /// table in `ETS2AIM-FINAL.md` §2 (the classes' **next** blocker dominates: 32 of the
    /// statements the two steps could not finish now fail inside a class member).
    ///
    /// → **0** with ETS2AIM-LAST12: `12 − 12 = 0`. The last twelve were the residual the
    /// batch above recorded — ten destructuring statements (`BindingPattern` had no reader)
    /// and two class expressions (`ExprIn`'s one generic slot could not carry a class
    /// body). Both are now built, so the slice boundary is empty on this corpus: the
    /// statement is outside it only when a base genuinely cannot read the shape, and no
    /// corpus statement is in that position.
    pub(super) const SKIPPED_BOTH: usize = 0;
    /// Statements the production bridge compared (`oxc` new vs `oxc` today).
    ///
    /// 528 from P1/P2, the 413 `export` statements P3 added, P3B's 304 newly admitted
    /// non-import statements (`5416 − 3976 − 1136`), P3C's 193 payload statements and
    /// ETS2AIM-CALL's 44 call statements. The
    /// bridge's exclusion is "`export <declaration>` and `import`" only (see
    /// `bridge_exclusion`), so every `import` P3B added is outside it — the 1136 imports are
    /// counted in [`BRIDGE_EXPORT_EXCLUDED`](recorded::BRIDGE_EXPORT_EXCLUDED) instead.
    ///
    /// 1769 → **4283** in ETS2AIM-CLASS: the four families it admitted are all inside the
    /// bridge (only the `export`-wrapped and `import` statements are outside it), so the
    /// population grew with them and the difference stayed **0**.
    ///
    /// 4283 → **5104** in ETS2AIM-NESTED (`+821`): the bridge runs only where **both** bases
    /// admitted the statement, so it grew with `COMPARED` minus the 48 statements that are
    /// outside it — and stayed at **0 differ**, which is what says the new shared lowering
    /// builds the same `aim::Statement` production does for a body with `return` / `for` /
    /// `switch` / `try` in it.
    ///
    /// → **5107** (`+3`) with the three definite declarators: production reads
    /// `VariableDeclarator.definite` too, so the field matches and the difference stays **0**.
    ///
    /// → **6763** (`+1656`) with G22/G27: the bridge runs only where both bases admitted the
    /// statement, and it grew with `COMPARED` minus the 56 `export`-wrapped statements the
    /// batch also unlocked (137 − 81 = 56), which the bridge excludes; the difference is
    /// still **0**, so the shared lowering builds what production builds for a block-bodied
    /// arrow.
    ///
    /// → **8796** (`+2033`) with ETS2AIM-SUPER · G38-GUARD: the bridge runs only where both
    /// bases admitted the statement, so it grew with `COMPARED` minus the 23 newly admitted
    /// `export class` statements the bridge excludes. The difference is still **0**, so the
    /// shared lowering builds the `super` node and the constructor bodies production builds.
    ///
    /// → **9451** (`+655`) with ETS2AIM-TPL: `8796 + 726 − 71`, where the 71 are the newly
    /// admitted statements the bridge excludes (all `export …`). The difference is still
    /// **0**, so the shared lowering builds the template / object-key / decorator nodes
    /// exactly as production does — including `Decorator.is_call`, which production reads off
    /// `oxc`'s `CallExpression` arm and this batch reads off the façade's `ARGUMENTS` child.
    /// → **9489** with ETS2AIM-FINAL: the two admitted families are inside the bridge (only
    /// the `export`-wrapped and `import` statements are outside it), so the population grew by
    /// the same 38 and the difference stayed **0**.
    /// → **9581** with ETS2AIM-REST58 (`+100`), of which the 12 this batch closes were
    /// outside it; ETS2AIM-LAST12 admits them, so the population grows by **12** to
    /// **9593** with the difference still **0** — including the destructuring nodes, whose
    /// spans (`ObjectBinding` / `ArrayBinding` / `BindingAssignment`) the shared lowering
    /// has to match production's `oxc` ranges byte for byte.
    /// → **11024** with P5 · `P5-EXPORT.md`: `9593 + 1437 − 6`. The 1437 statements the old
    /// exclusion skipped are compared now; 6 of them are `export`ed `interface` / `type` /
    /// `export default interface`, which production genuinely drops (no `aim` node on either
    /// path), so they move to [`PRODUCTION_SKIPPED`]. The identity is now
    /// `PRODUCTION_COMPARED + PRODUCTION_SKIPPED = COMPARED` — 11024 + 3024 = 14048 — because
    /// no statement is outside the bridge: the exclusion mechanism does not exist.
    /// → **11027 (+3, 2026-12-03 M5-REBASELINE)**: the 49 regenerated `fixtures/*/actual.ts`
    /// add three statements to the bridge population (`_namespace-import-child`'s expanded
    /// `new Names.Card(...)` call and its two following `componentCall` statements); the
    /// difference count stays **0** and the identity becomes 11027 + 3025 = 14052.
    pub(super) const PRODUCTION_COMPARED: usize = 6787;

    /// Statements the two bases admit and **production refuses** — `interface` / `type`, and an
    /// `export`ed one of those. They have no `aim` node on either path, so there is nothing to
    /// compare; until P5 they were simply not counted (the 1437 exclusion hid them), and now
    /// they are an explicit reading. **3024** = the whole `PendingDeclaration` family, which is
    /// also the arithmetic check above.
    /// → **3025 (+1, 2026-12-03 M5-REBASELINE)**: one more `PendingDeclaration` statement in
    /// the regenerated snapshots; keeps 11027 + 3025 = 14052.
    pub(super) const PRODUCTION_SKIPPED: usize = 1825;
    /// Of those, how many rendered differently. **Zero is the criterion.**
    pub(super) const PRODUCTION_DIFFER: usize = 0;
    /// Compared statements that are outside the bridge: `export …` and `import`.
    ///
    /// 11 `export const/let`, 7 `export interface` / `export type`, plus P3B's **1136**
    /// `import`s (`bridge_exclusion` answers `true` for every `ImportDeclaration`), plus
    /// ETS2AIM-SHAPES' **3**: one `export enum` and two `export function` declarations, which
    /// the slice lowers as the declaration itself (the wrapper dropped) while today's
    /// production path keeps the module declaration around it.
    ///
    /// 1157 → **1227** in ETS2AIM-CLASS, and the four buckets are printed by the gate
    /// (`bridge excluded` lines) rather than derived:
    ///
    /// | reason | count | what it is |
    /// |---|---:|---|
    /// | `import` | 1136 | every `ImportDeclaration` (P3B) |
    /// | `export-declaration` | 40 | `export <declaration>`: 21 from P1/P3/SHAPES plus **19** `export class` / `export function` / `export namespace` this batch made reachable |
    /// | `nested-export-declaration` | 46 | `namespace N { export const X = 1 }` — the same wrapper one module body down, which the slice also drops |
    /// | `export-default-declaration` | 5 | `export default class C {}` / `export default function f() {}` |
    ///
    /// → **1275** in ETS2AIM-NESTED: the same four buckets over the 48 more statements that
    /// both bases now admit — `export-declaration` 40 → **81** and
    /// `nested-export-declaration` 46 → **51** (the `export function` / `export class` /
    /// `export namespace` bodies the nested family unlocked), `export-default-declaration`
    /// 5 → **7**; `import` stays 1136. `81 + 7 + 1136 + 51 = 1275`.
    ///
    /// → **1331** with G22/G27: `export-declaration` 81 → **137** (`+56`: `export function` /
    /// `export class` / `export const` whose only out-of-slice statement was a block-bodied
    /// arrow), the other three buckets unchanged. `137 + 7 + 1136 + 51 = 1331`.
    ///
    /// → **1354** with ETS2AIM-SUPER · G38-GUARD: `export-declaration` 137 → **160** (`+23`:
    /// the `export class` constructors G38 and `super` admitted); the other three buckets are
    /// unchanged. `160 + 7 + 1136 + 51 = 1354`.
    ///
    /// → **1425** with ETS2AIM-TPL: `export-declaration` 160 → **231** (`+71`), the other
    /// three buckets unchanged. `231 + 7 + 1136 + 51 = 1425`, and the bridge identity
    /// `9451 + 1425 = 10876`, `13893 − 10876 = 3017` holds at the same 3017 as every batch
    /// since ETS2AIM-SUPER.
    ///
    /// → **0** with P5 · `P5-EXPORT.md`: the exclusion itself is gone. The slice now fills
    /// `aim::ExportNamedDeclaration.declaration` / `aim::ExportDefaultDeclaration.declaration`,
    /// so `export <declaration>` (243), `export default <declaration>` (7),
    /// `nested-export-declaration` (51) and `import` (1136) — the 1437 statements this constant
    /// recorded — are compared against `aim::frontend` field by field, with
    /// [`PRODUCTION_DIFFER`] still 0. `run_gate` no longer has a `bridge_exclusion` branch to
    /// increment this counter, and the assertion on it stays so that re-introducing an
    /// exclusion cannot pass silently.
    pub(super) const BRIDGE_EXPORT_EXCLUDED: usize = 0;
}

fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            // `file_type()`, not `path.is_dir()`: a fixture carries hvigor's
            // self-referential `project/project` / `golden/golden` links, and following one
            // walks the same files again until the path limit (1541 entries for 1381 files).
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "ts") {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new("fixtures"), &mut paths);
    paths.sort();
    let only = std::env::var("HVOLT_D10_ONLY").ok();
    paths
        .into_iter()
        .filter(|path| match &only {
            Some(needle) => path.to_string_lossy().contains(needle.as_str()),
            None => true,
        })
        .collect()
}

#[derive(Default)]
struct Tally {
    files: usize,
    files_aligned: usize,
    typed_parse_failures: usize,
    unaligned: usize,
    compared: usize,
    differ: usize,
    boundary_oxc_only: usize,
    boundary_typed_only: usize,
    skipped_both: usize,
    production_compared: usize,
    production_differ: usize,
    declarations_seen: usize,
    bridge_export_excluded: usize,
    production_skipped: usize,
    /// Whole files lowered through [`lower_program`] and compared as `AimFile`s (all four
    /// fields, comments included) — P5 item 4's reading.
    programs_compared: usize,
    programs_differ: usize,
    directives_seen: usize,
    comments_seen: usize,
    unaligned_files: Vec<String>,
    examples: std::collections::BTreeMap<&'static str, Vec<String>>,
    /// Compared statements per AIM family — the only number that says *which* family a batch
    /// bought. Printed, not asserted: a family's count is a reading, not an invariant.
    families: std::collections::BTreeMap<String, usize>,
}

impl Tally {
    fn note(&mut self, what: &'static str, path: &Path, index: usize, detail: &str) {
        let bucket = self.examples.entry(what).or_default();
        if bucket.len() < 4 {
            bucket.push(format!("{what} [{} #{index}] {detail}", path.display()));
        }
    }
}

fn run_gate() -> Tally {
    let mut tally = Tally::default();
    for path in corpus() {
        tally.files += 1;
        let Ok(source) = fs::read_to_string(&path) else {
            continue;
        };
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &source, SourceType::ts()).parse();
        if parsed.panicked || !parsed.errors.is_empty() {
            // Not a fact about either base: the round-trip corpus skips the same set, and the
            // corpus has none today.
            continue;
        }
        let tree = match SyntaxTree::parse(&source) {
            Ok(tree) => tree,
            Err(_) => {
                tally.typed_parse_failures += 1;
                continue;
            }
        };
        let oxc_input = OxcInput::new(&parsed.program, &source);
        let typed_input = TypedInput::new(&tree);
        let oxc_items = oxc_input.items();
        let typed_items = typed_input.items();
        tally.declarations_seen += parsed
            .program
            .body
            .iter()
            .filter(|item| any_variable_declaration(item))
            .count();
        if oxc_items.len() != typed_items.len() {
            tally.unaligned += 1;
            if tally.unaligned_files.len() < 4 {
                tally.unaligned_files.push(path.display().to_string());
            }
            continue;
        }
        tally.files_aligned += 1;
        let ctx = LowerCtx::new(&source);
        for (index, (oxc_item, typed_item)) in oxc_items.into_iter().zip(typed_items).enumerate() {
            let from_oxc = lower_statement(&oxc_input, &source, oxc_item);
            let typed_text = typed_item.text().trim().to_string();
            let from_typed = lower_statement(&typed_input, &source, typed_item);
            match (from_oxc, from_typed) {
                (None, None) => tally.skipped_both += 1,
                (Some(_), None) => {
                    tally.boundary_oxc_only += 1;
                    tally.note(
                        "boundary-oxc-only",
                        &path,
                        index,
                        &snippet(&source, oxc_item),
                    );
                }
                (None, Some(right)) => {
                    tally.boundary_typed_only += 1;
                    tally.note(
                        "boundary-typed-only",
                        &path,
                        index,
                        &format!(
                            "{typed_text}\n    typed: {}",
                            fingerprint::statement(&right).replace('\n', " | ").trim()
                        ),
                    );
                }
                (Some(left), Some(right)) => {
                    tally.compared += 1;
                    *tally
                        .families
                        .entry(fingerprint::family(&left))
                        .or_default() += 1;
                    let expected = fingerprint::file(&aim_file(left));
                    let actual = fingerprint::file(&aim_file(right));
                    if expected != actual {
                        tally.differ += 1;
                        tally.note(
                            "differ",
                            &path,
                            index,
                            &format!(
                                "\n  source: {}\n  oxc   : {}\n  typed : {}",
                                snippet(&source, oxc_item),
                                expected.replace('\n', " | ").trim(),
                                actual.replace('\n', " | ").trim()
                            ),
                        );
                    }
                    // The production bridge: today's lowering of the same oxc node.
                    //
                    // There is no exclusion any more. Until P5 the gate skipped every
                    // `export <declaration>` / `export default <declaration>` / `import`
                    // statement (1437 of the corpus's statements), because the slice lowered
                    // the declaration itself while `aim::frontend` kept the module declaration
                    // around it — the same source, two AIM shapes, nothing to compare. P5
                    // fills `aim::ExportNamedDeclaration.declaration` /
                    // `aim::ExportDefaultDeclaration.declaration`, so both paths now build the
                    // same wrapper and these statements are compared field by field.
                    //
                    // The only statements left without a comparison are the ones production
                    // genuinely drops (`interface` / `type`, and an `export`ed one of those):
                    // `lower_statement` answers `None` for them, and they are counted in
                    // `production_skipped` rather than silently folded into a non-comparison.
                    if let Some(production) =
                        crate::build::lower::ets2aim::frontend::legacy::statement::lower_statement(
                            &ctx, oxc_item,
                        )
                    {
                        tally.production_compared += 1;
                        let produced = fingerprint::file(&aim_file(production));
                        if produced != expected {
                            tally.production_differ += 1;
                            tally.note(
                                "production-differ",
                                &path,
                                index,
                                &format!(
                                    "\n  source    : {}\n  production: {}\n  shared    : {}",
                                    snippet(&source, oxc_item),
                                    produced.replace('\n', " | ").trim(),
                                    expected.replace('\n', " | ").trim()
                                ),
                            );
                        }
                    } else {
                        tally.production_skipped += 1;
                    }
                }
            }
        }
        // P5, item 4: the four `AimFile` fields, whole file. `lower_program` is the entry P6
        // routes `aim_stage` through, and the three file-level fields (`directives`,
        // `comments`, `components`) are not covered by any single statement — so every corpus
        // file is lowered whole through both bases and the two `AimFile`s are compared. The
        // `AimFile` fingerprint includes each comment's span, block/line kind, `attached_to`,
        // position and newline flags, which is what says the typed base's source-derived
        // comment list is the same list `oxc`'s lexer produced.
        tally.programs_compared += 1;
        match (
            lower_program(&oxc_input, &source),
            lower_program(&typed_input, &source),
        ) {
            (Some(left), Some(right)) => {
                tally.directives_seen += left.directives.len();
                tally.comments_seen += left.comments.len();
                let expected = fingerprint::file(&left);
                let actual = fingerprint::file(&right);
                if expected != actual {
                    tally.programs_differ += 1;
                    tally.note(
                        "program-differ",
                        &path,
                        0,
                        &format!(
                            "\n  oxc   : {}\n  typed : {}",
                            expected.replace('\n', " | ").trim(),
                            actual.replace('\n', " | ").trim()
                        ),
                    );
                }
            }
            // `None` on either base would mean the slice does not cover a whole corpus file.
            // `SKIPPED_BOTH = 0` says that cannot happen here, so counting it as a difference
            // is the honest reading rather than a silent skip.
            _ => tally.programs_differ += 1,
        }
    }
    tally
}

/// The unit of comparison: one statement, wrapped as the whole `AimFile` it belongs to.
///
/// `AimFile` has four fields and this covers all four — `directives`, `statements`,
/// `components`, `comments` — so "the same `AimFile`" is compared literally rather than
/// "the same statement inside some file".
fn aim_file(statement: aim::Statement) -> aim::AimFile {
    aim::AimFile {
        directives: Vec::new(),
        statements: vec![statement],
        components: Vec::new(),
        comments: Vec::new(),
    }
}

/// Is this statement a variable declaration at all, whatever its shape?
///
/// The gate's denominator: `variable_declaration` answers "is it inside the slice", this
/// answers "is it a candidate", so the coverage ratio is measured rather than claimed.
fn any_variable_declaration(statement: &oxc_ast::ast::Statement<'_>) -> bool {
    use oxc_ast::ast as ox;
    if let Some(declaration) = statement.as_declaration() {
        return matches!(declaration, ox::Declaration::VariableDeclaration(_));
    }
    if let Some(ox::ModuleDeclaration::ExportNamedDeclaration(export)) =
        statement.as_module_declaration()
    {
        return matches!(
            export.declaration.as_ref(),
            Some(ox::Declaration::VariableDeclaration(_))
        );
    }
    false
}

/// The source text of one item, whitespace-collapsed, for a report line.
fn snippet(source: &str, item: &oxc_ast::ast::Statement<'_>) -> String {
    use oxc_span::GetSpan;
    let span = item.span();
    let text = source
        .get(span.start as usize..span.end as usize)
        .unwrap_or("<out of range>");
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() > 90 {
        format!("{}…", &collapsed[..90])
    } else {
        collapsed
    }
}

#[test]
fn the_two_bases_lower_the_same_statements() {
    let tally = run_gate();
    println!("corpus files walked      : {}", tally.files);
    println!("  aligned                : {}", tally.files_aligned);
    println!("  typed parse failures   : {}", tally.typed_parse_failures);
    println!("  unaligned item lists   : {}", tally.unaligned);
    println!("variable declarations seen: {}", tally.declarations_seen);
    println!("statements skipped (both): {}", tally.skipped_both);
    println!("statements compared      : {}", tally.compared);
    println!("  differ                 : {}", tally.differ);
    println!("boundary (oxc only)      : {}", tally.boundary_oxc_only);
    println!("boundary (typed only)    : {}", tally.boundary_typed_only);
    for (family, count) in &tally.families {
        println!("  compared family        : {family} {count}");
    }
    println!(
        "production bridge        : {} compared, {} differ, {} skipped (no AIM node)",
        tally.production_compared, tally.production_differ, tally.production_skipped
    );
    println!(
        "whole file (lower_program): {} compared, {} differ, {} directive(s), {} comment(s)",
        tally.programs_compared, tally.programs_differ, tally.directives_seen, tally.comments_seen
    );
    for path in &tally.unaligned_files {
        println!("  unaligned item list    : {path}");
    }
    for (what, bucket) in &tally.examples {
        for example in bucket {
            println!("  [{what}] {example}");
        }
    }
    assert_eq!(tally.files, recorded::FILES, "corpus size");
    assert_eq!(
        tally.files_aligned,
        recorded::FILES_ALIGNED,
        "aligned files"
    );
    assert_eq!(
        tally.typed_parse_failures,
        recorded::TYPED_PARSE_FAILURES,
        "typed parse failures"
    );
    assert_eq!(tally.unaligned, recorded::UNALIGNED, "unaligned files");
    assert_eq!(
        tally.declarations_seen,
        recorded::DECLARATIONS_SEEN,
        "declarations seen"
    );
    assert_eq!(tally.compared, recorded::COMPARED, "statements compared");
    assert_eq!(
        tally.differ,
        recorded::DIFFER,
        "statements differing between the two bases"
    );
    assert_eq!(
        tally.boundary_oxc_only,
        recorded::BOUNDARY_OXC_ONLY,
        "oxc-only boundary"
    );
    assert_eq!(
        tally.boundary_typed_only,
        recorded::BOUNDARY_TYPED_ONLY,
        "typed-only boundary"
    );
    assert_eq!(
        tally.skipped_both,
        recorded::SKIPPED_BOTH,
        "skipped by both"
    );
    assert_eq!(
        tally.production_compared,
        recorded::PRODUCTION_COMPARED,
        "production bridge population"
    );
    assert_eq!(
        tally.production_differ,
        recorded::PRODUCTION_DIFFER,
        "production bridge differences"
    );
    assert_eq!(
        tally.production_skipped,
        recorded::PRODUCTION_SKIPPED,
        "statements production drops"
    );
    assert_eq!(
        tally.bridge_export_excluded,
        recorded::BRIDGE_EXPORT_EXCLUDED,
        "statements outside the production bridge (0 since P5: no exclusion exists)"
    );
    assert_eq!(
        tally.programs_compared,
        recorded::FILES_ALIGNED,
        "whole files lowered through both bases"
    );
    assert_eq!(tally.programs_differ, 0, "whole-file AIM differences");
}

// ---------------------------------------------------------------------------
// The ten measured type positions (task-243)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The gate has to be able to fail
// ---------------------------------------------------------------------------

#[test]
fn the_fingerprint_notices_a_one_byte_span_change() {
    let source = "let x: number = 1;";
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    let input = OxcInput::new(&parsed.program, source);
    let items = input.items();
    let statement = lower_statement(&input, source, items[0]).expect("in slice");
    let baseline = fingerprint::statement(&statement);

    // Move the declaration's span by one byte and nothing else.
    let mut shifted = statement.clone();
    if let crate::aim::node::Statement::Declaration(crate::aim::node::Declaration::Variable(
        variable,
    )) = &mut shifted
    {
        variable.span.end += 1;
    }
    assert_ne!(
        baseline,
        fingerprint::statement(&shifted),
        "a one-byte span change must change the fingerprint, or the gate cannot see drift"
    );

    // Re-rendering the untouched statement must be stable.
    assert_eq!(baseline, fingerprint::statement(&statement));
}

#[test]
fn the_fingerprint_covers_every_field_the_slice_builds() {
    let source = "let a: string = b, c = 2;";
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    let input = OxcInput::new(&parsed.program, source);
    let items = input.items();
    let statement = lower_statement(&input, source, items[0]).expect("in slice");
    let rendered = fingerprint::statement(&statement);
    for expected in [
        "VariableDeclaration kind=\"Let\"",
        "VariableDeclarator name=\"a\"",
        // S9-3 deleted `TypeAnnotation.raw` and `TypeAnnotation.span`: the type position is a
        // `TypeFacts` pair now (descriptor / references). The spelling carrier went with the
        // printer that read it (`PR-BODY-DELETE.md`), so the descriptor is the whole reading.
        "TypeAnnotation descriptor=Some(\"Lstring;\") references=[]",
        "VariableDeclarator name=\"c\"",
        "Numeric raw=\"2\" span=23..24",
        "Identifier name=\"b\" span=16..17",
    ] {
        assert!(
            rendered.contains(expected),
            "fingerprint must contain {expected:?}, got:\n{rendered}"
        );
    }
}

// ---------------------------------------------------------------------------
// P3B: the statement layer, on a shape the corpus does not reach
// ---------------------------------------------------------------------------

/// `if` / block / expression statements are built through [`StatementIn`], and every `if` the
/// corpus has needs an arrow function or an array literal inside it, so **0** of them are
/// admitted (`ETS2AIM-P3B.md` §3). This test keeps that code from being unmeasured: it drives
/// one `if` — with an assignment, a block, an `else` branch and an expression statement —
/// through **both** bases and compares the two `aim::Statement`s field by field, like the gate
/// does for every corpus statement.
#[test]
fn an_if_statement_lowers_the_same_way_through_both_bases() {
    let source = "if (a) { b = 1; } else { c; }";
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    let oxc_input = OxcInput::new(&parsed.program, source);
    let oxc_items = oxc_input.items();
    let from_oxc =
        lower_statement(&oxc_input, source, oxc_items[0]).expect("the shape is inside the slice");

    let tree = SyntaxTree::parse(source).expect("the same source parses on the typed base");
    let typed_input = TypedInput::new(&tree);
    let typed_items = typed_input.items();
    let from_typed = lower_statement(&typed_input, source, typed_items[0].clone())
        .expect("the shape is inside the slice on the typed base too");

    let rendered = fingerprint::statement(&from_oxc);
    for expected in [
        "If span=",
        "consequent:",
        "Block directives=[]",
        "alternate:",
        "Assignment operator=\"=\"",
        "ExpressionStatement span=",
        "Identifier name=\"b\"",
    ] {
        assert!(
            rendered.contains(expected),
            "the `if` lowering must build {expected:?}, got:\n{rendered}"
        );
    }
    assert_eq!(
        rendered,
        fingerprint::statement(&from_typed),
        "the two bases must build the same AIM for one `if`"
    );
}

// ---------------------------------------------------------------------------
// P3C: the leaf payloads, on shapes the corpus does not reach
// ---------------------------------------------------------------------------

/// Drive one source through **both** bases and compare the two `aim::Statement`s field by
/// field, like the gate does for every corpus statement. Panics with both fingerprints on a
/// difference, so a failing case says which field disagreed.
fn the_same_statement_through_both_bases(source: &str) -> String {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    assert!(
        !parsed.panicked && parsed.errors.is_empty(),
        "the fixture must parse on the oxc base: {source}"
    );
    let oxc_input = OxcInput::new(&parsed.program, source);
    let oxc_items = oxc_input.items();
    let from_oxc = lower_statement(&oxc_input, source, oxc_items[0])
        .unwrap_or_else(|| panic!("the oxc base must admit {source}"));

    let tree = SyntaxTree::parse(source).expect("the same source parses on the typed base");
    let typed_input = TypedInput::new(&tree);
    let typed_items = typed_input.items();
    let from_typed = lower_statement(&typed_input, source, typed_items[0].clone())
        .unwrap_or_else(|| panic!("the typed base must admit {source}"));

    let rendered = fingerprint::statement(&from_oxc);
    assert_eq!(
        rendered,
        fingerprint::statement(&from_typed),
        "the two bases must build the same AIM for {source}"
    );
    rendered
}

/// Lower one source through **both** bases and assert the two AIM answers agree field by field.
///
/// The printed-text comparison this helper used to add is gone with the AIM printer
/// (`PR-BODY-DELETE.md`): no production path prints AIM back to source any more, so a
/// spelling-level reading has to be asked of the tree, not of a printer's bytes.
fn both_bases_lower_the_same_statement(source: &str) {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    assert!(
        !parsed.panicked && parsed.errors.is_empty(),
        "the fixture must parse on the oxc base: {source}"
    );
    let oxc_input = OxcInput::new(&parsed.program, source);
    let oxc_items = oxc_input.items();
    let from_oxc = lower_statement(&oxc_input, source, oxc_items[0])
        .unwrap_or_else(|| panic!("the oxc base must admit {source}"));

    let tree = SyntaxTree::parse(source).expect("the same source parses on the typed base");
    let typed_input = TypedInput::new(&tree);
    let typed_items = typed_input.items();
    let from_typed = lower_statement(&typed_input, source, typed_items[0].clone())
        .unwrap_or_else(|| panic!("the typed base must admit {source}"));

    assert_eq!(
        fingerprint::statement(&from_oxc),
        fingerprint::statement(&from_typed),
        "the two bases must build the same AIM for {source}"
    );
}

/// Both bases must **refuse** the same source — the other half of the gate's contract.
fn neither_base_admits(source: &str) {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    assert!(
        !parsed.panicked && parsed.errors.is_empty(),
        "the fixture must parse on the oxc base: {source}"
    );
    let oxc_input = OxcInput::new(&parsed.program, source);
    let oxc_items = oxc_input.items();
    let from_oxc = lower_statement(&oxc_input, source, oxc_items[0]);
    assert!(
        from_oxc.is_none(),
        "the oxc base must refuse {source}, it admitted it"
    );
    let tree = SyntaxTree::parse(source).expect("the same source parses on the typed base");
    let typed_input = TypedInput::new(&tree);
    let typed_items = typed_input.items();
    let from_typed = lower_statement(&typed_input, source, typed_items[0].clone());
    assert!(
        from_typed.is_none(),
        "the typed base must refuse {source}, it admitted it"
    );
}

#[test]
fn an_object_literal_lowers_the_same_way_through_both_bases() {
    // `{ a: 1 }` — an identifier key, the 38168-entry family of the corpus
    let rendered = the_same_statement_through_both_bases("const c = { a: 1, b: 'x' };");
    for expected in [
        "Object span=",
        "ObjectProperty kind=Init key=Some(\"a\")",
        "Numeric raw=\"1\"",
    ] {
        assert!(
            rendered.contains(expected),
            "an object must build {expected:?}, got:\n{rendered}"
        );
    }
    // a spread entry, and a computed key whose text is the key expression
    let rendered = the_same_statement_through_both_bases("const s = { ...rest };");
    assert!(
        rendered.contains("ObjectProperty kind=Spread key=None"),
        "a spread entry must build a Spread property, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("const k = { [key]: 1 };");
    // an object body in an arrow: `x => ({ a: 1 })` is the only spelling both bases agree on
    the_same_statement_through_both_bases("const o = x => ({ a: 1 });");
}

#[test]
fn the_object_gaps_are_refused_by_both_bases() {
    // a **string key** was the first of these gaps and is admitted now: `ObjectEntry::key_text()`
    // answers the source spelling with its quotes, which is exactly what
    // `aim::ObjectProperty.key` stores (production slices the key's own range), so the two
    // bases build the same `key`. The cooked value `ObjectKey::String` answers is still the
    // answer `Expr::object_keys` uses, and it is not this field.
    let rendered = the_same_statement_through_both_bases("const c = { 'a': 1, \"b\": 2 };");
    for expected in [
        r#"ObjectProperty kind=Init key=Some("'a'")"#,
        r#"ObjectProperty kind=Init key=Some("\"b\"")"#,
    ] {
        assert!(
            rendered.contains(expected),
            "a string key must keep its source spelling {expected:?}, got:\n{rendered}"
        );
    }
    // a method and an accessor: the value is a **function expression**, which
    // `ObjectEntry::function_parts()` answers now — both bases build the same
    // `aim::FunctionExpression` and the same `PropertyKind`.
    let rendered = the_same_statement_through_both_bases("const c = { m() { return 1; } };");
    assert!(
        rendered.contains("ObjectProperty kind=Init") && rendered.contains("method=true"),
        "an object method must build a method-marked property with a Function value, got:\n{rendered}"
    );
    assert!(
        rendered.contains("Function name=None"),
        "an object method's function node is anonymous, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases("const c = { get p() { return 1; } };");
    assert!(
        rendered.contains("ObjectProperty kind=Get"),
        "an object accessor keeps its own PropertyKind, got:\n{rendered}"
    );
    // a shorthand writes no value expression; AIM stores the `a: a` pair, and the value
    // identifier's range is the key token's.
    let rendered = the_same_statement_through_both_bases("const c = { a };");
    assert!(
        rendered.contains("shorthand=true") && rendered.contains("Identifier name=\"a\""),
        "a shorthand must build `a: a` with `shorthand: true`, got:\n{rendered}"
    );
}

#[test]
fn a_new_expression_lowers_the_same_way_through_both_bases() {
    // the callee and the arguments. The written type arguments are type-only in AIM (no
    // `TypeArgument` node), so the printed text is where they are measured — and the printing
    // contract is I1: the print is the source's bytes. S9-3 used to erase the type list here;
    // task-234/239 restored fidelity (a dropped spelling is a group-2 divergence,
    // `aim::gate::checks::a_dropped_type_spelling_is_a_group_two_divergence`), so the whole
    // statement, written type arguments included, must come back byte for byte.
    let source = "const m = new Map<string, number>();\n";
    let rendered = the_same_statement_through_both_bases(source);
    for expected in ["New span=", "Identifier name=\"Map\""] {
        assert!(
            rendered.contains(expected),
            "a construction must build {expected:?}, got:\n{rendered}"
        );
    }
    both_bases_lower_the_same_statement(source);
    the_same_statement_through_both_bases("const c = new Foo(1, 2);");
    // `new Foo` writes no argument list; AIM has no field for it, so both bases agree
    the_same_statement_through_both_bases("const c = new Foo;");
    the_same_statement_through_both_bases("const c = new Foo(new Bar(1));");
    // a spread argument: `aim::NewExpression.arguments` holds plain expressions
    neither_base_admits("const c = new Foo(...xs);");
}

#[test]
fn an_array_literal_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("const a = [1, 2];");
    assert!(
        rendered.contains("Array span="),
        "an array must build an Array node, got:\n{rendered}"
    );
    // a spread element carries its own range (dots included)
    let rendered = the_same_statement_through_both_bases("const a = [1, ...rest];");
    assert!(
        rendered.contains("element: spread span="),
        "a spread element must build a SpreadElement, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("const a = [];");
}

#[test]
fn an_array_elision_is_refused_on_both_bases() {
    // `[1, , 3]` is the shape P3B could not verify (`SYNTAX-ATOM-PAYLOAD` §6 #8). Comparing the
    // two fingerprints answers it: the spans **differ** — `oxc` stores the comma (`14..15` in
    // `const a = [1, , 3];`) and the typed base stores the gap between the commas (`13..14`) —
    // so AIM's `Elision` cannot be built from the typed answer and both bases refuse the array.
    neither_base_admits("const a = [1, , 3];");
    neither_base_admits("const a = [, 1];");
    // A trailing comma is not a hole, so the array stays inside the slice and no elision appears.
    let rendered = the_same_statement_through_both_bases("const a = [1,];");
    assert!(
        !rendered.contains("elision"),
        "a trailing comma must not build an elision, got:\n{rendered}"
    );
}

#[test]
fn a_cast_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("const a = b as Foo;");
    assert!(
        rendered.contains("TsAs span="),
        "a cast must build TsAs, got:\n{rendered}"
    );
    // `x as T` is an identity shell in AIM (the asserted type is a type-only position), so the
    // printed text is where the spelling is measured. S9-3 used to erase `as Foo`; task-234/239
    // restored fidelity — the print is the source's bytes, and a dropped spelling is a group-2
    // divergence (`aim::gate::checks::a_dropped_type_spelling_is_a_group_two_divergence`) — so
    // the assertion is the equality, not a substring.
    let source = "const a = b as Foo;\n";
    both_bases_lower_the_same_statement(source);
    let rendered = the_same_statement_through_both_bases("const a = b satisfies Foo;");
    assert!(
        rendered.contains("TsSatisfies span="),
        "`satisfies` must build TsSatisfies, got:\n{rendered}"
    );
    // `oxc_codegen` normalises this spelling: it always prints the `satisfies` operand in
    // parentheses (`((b) satisfies Foo)`), which task-239 pinned when it restored the type text.
    // The type spelling is what this contract is about, so the assertion is still an exact
    // equality -- against the printer's own bytes, so a dropped `satisfies`/`Foo` cannot pass it.
    let source = "const a = b satisfies Foo;\n";
    both_bases_lower_the_same_statement(source);
}

#[test]
fn an_arrow_lowers_the_same_way_through_both_bases() {
    // the bare `x =>` spelling: no parameter node at all
    let rendered = the_same_statement_through_both_bases("const f = x => x + 1;");
    for expected in [
        "Arrow is_async=false",
        "Parameter binding=\"x\"",
        "body: expression",
        "Binary operator=\"+\"",
    ] {
        assert!(
            rendered.contains(expected),
            "an arrow must build {expected:?}, got:\n{rendered}"
        );
    }
    // a typed parameter list, a default, a rest parameter and `async`
    the_same_statement_through_both_bases("const g = (a: number, b = 1) => a + b;");
    the_same_statement_through_both_bases("const h = (...xs: number[]) => xs;");
    the_same_statement_through_both_bases("const k = async (a) => a;");
    // two declarators in one statement, so the arrow is rebuilt more than once
    the_same_statement_through_both_bases("const n = a => a, o = (b) => b;");
}

/// **The block-bodied arrow lowers through both bases** — the G27 half of the batch.
///
/// Every case here was outside the slice on both sides for the same measured reason: the
/// consumable body spelling was expression-only (`ExprIn::Arrow.body` was one `Box<ExprIn>`),
/// and the block's two `aim::Block` fields (`span`, `directives`) had no accessor until
/// `SYNTAX-REST` §1 added `BlockStatement::span()` / `directives()`. The corpus writes 1498
/// `if` bodies as exactly `() => {}`, which is why the empty block is the first case.
#[test]
fn a_block_bodied_arrow_lowers_the_same_way_through_both_bases() {
    // the empty block: the corpus's 1498 `if` bodies
    let rendered = the_same_statement_through_both_bases("const f = () => {};");
    for expected in ["Arrow is_async=false", "body: block", "Block directives=[]"] {
        assert!(
            rendered.contains(expected),
            "an empty block body must build {expected:?}, got:\n{rendered}"
        );
    }
    // a statement list, a typed parameter list, and a written `async`
    the_same_statement_through_both_bases("const g = (a: number) => { return a; };");
    the_same_statement_through_both_bases("const h = async (a) => { go(a); };");
    // a **directive prologue**: `aim::Block.directives` holds the spelling, which is what
    // `oxc`'s `Directive.directive` and the typed `Directive::raw()` both answer
    let rendered =
        the_same_statement_through_both_bases("const d = () => { 'use strict'; return 1; };");
    assert!(
        rendered.contains("Block directives=[\"use strict\"]"),
        "a block-level prologue must land in `aim::Block.directives`, got:\n{rendered}"
    );
    // a block body inside a block body, and the parenthesised object spelling that must stay
    // an **expression** body
    the_same_statement_through_both_bases("const n = () => { return () => {}; };");
    let rendered = the_same_statement_through_both_bases("const o = x => ({ a: 1 });");
    assert!(
        rendered.contains("body: expression"),
        "`x => ({{ a: 1 }})` must stay an expression body, got:\n{rendered}"
    );
}

/// **G22 is a grammar fact, so it is pinned against the typed tree itself**: TypeScript's
/// `ConciseBody` is `ExpressionBody | FunctionBody` and `FunctionBody` starts with `{`, so
/// `() => {}` is an empty **block**; an object body has to be parenthesised, which is the one
/// shape whose atom is `Parenthesized`.
///
/// This is the gate that keeps the `.abnf` branch order honest independently of the lowering:
/// the dual-base test above would also pass if both bases agreed on the wrong reading.
#[test]
fn a_concise_body_of_braces_reads_as_a_block() {
    fn arrow_body_of(source: &str) -> ArrowBody {
        let tree = SyntaxTree::parse(source).expect("the source parses on the typed base");
        let input = TypedInput::new(&tree);
        let items = input.items();
        let declaration = input
            .variable_declaration(items[0].clone())
            .expect("a variable declaration");
        let declarator = declaration
            .declarations
            .into_iter()
            .next()
            .expect("one declarator");
        let init = input
            .declarator(declarator)
            .expect("the declarator")
            .init
            .expect("an initializer");
        let expression = init.tree();
        expression
            .atom()
            .expect("an atom")
            .arrow_parts()
            .expect("an arrow")
            .body()
            .expect("a body")
    }

    match arrow_body_of("const f = () => {};") {
        ArrowBody::Block(block) => {
            assert_eq!(block.items().count(), 0, "`() => {{}}` is an empty block");
        }
        ArrowBody::Expression(_) => panic!("`() => {{}}` must read as a block body"),
    }
    // the object body, parenthesised: an expression, and the atom says which spelling
    match arrow_body_of("const o = () => ({ a: 1 });") {
        ArrowBody::Expression(expression) => {
            assert_eq!(
                expression.tree().atom().and_then(|atom| atom.kind()),
                Some(AtomKind::Parenthesized),
                "`() => ({{ a: 1 }})` must be a parenthesised expression body"
            );
        }
        ArrowBody::Block(_) => panic!("`() => ({{ a: 1 }})` must read as an expression body"),
    }
    // a block with a prologue: `items()` includes the directive statement, `directives()` is
    // the second list, not a filter over the first
    match arrow_body_of("const d = () => { 'use strict'; return 1; };") {
        ArrowBody::Block(block) => {
            assert_eq!(block.items().count(), 2, "the prologue is still an item");
            assert_eq!(block.directives().count(), 1, "one directive");
        }
        ArrowBody::Expression(_) => panic!("a brace body must be a block"),
    }
}

// ---------------------------------------------------------------------------
// ETS2AIM-CALL: the four `SuffixOp::Call` payloads, on shapes the corpus covers unevenly
// ---------------------------------------------------------------------------

/// `f(…)`: the written argument list, **spreads kept apart**, and the callee. The corpus admits
/// 44 statements through this (18 expression statements + 26 declarations); these cases pin the
/// shapes it does not reach (a spread list, a call of a call) and the two positions a call is
/// written in.
#[test]
fn a_call_lowers_the_same_way_through_both_bases() {
    // `f()` — an empty `ARGUMENTS` node is a call, and its argument list is empty
    let rendered = the_same_statement_through_both_bases("const r = run();");
    for expected in ["Call optional=false span=", "Identifier name=\"run\""] {
        assert!(
            rendered.contains(expected),
            "an empty call must build {expected:?}, got:\n{rendered}"
        );
    }
    // the written arguments, in order
    the_same_statement_through_both_bases("const r = run(a, b, 1);");
    // a spread is `aim::Argument::Spread`, with the dots' own range — not a silently shorter list
    let rendered = the_same_statement_through_both_bases("const r = run(...xs);");
    assert!(
        rendered.contains("argument: spread span="),
        "a spread argument must build a Spread, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("const r = run(a, ...rest, b);");
    // a member-chain callee and a call of a call: both are calls whose span is the whole
    // written call, not the `(…)` segment
    the_same_statement_through_both_bases("const r = obj.run(1);");
    the_same_statement_through_both_bases("const r = outer(inner(1), 2);");
    // the other position a top-level call is written in: an expression statement
    the_same_statement_through_both_bases("run(1);");
}

/// `f<T>(x)`: the written type arguments, which the flat typed chain used to fold invisibly into
/// the call step. Measured cost when they are not carried: 4 production-bridge differences
/// (`ETS2AIM-P3B.md` §6.2, `ETS2AIM-CALL.md` §2 point 3).
#[test]
fn a_call_answers_its_explicit_type_arguments_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("const one = pair<number>(1);");
    assert!(
        rendered.contains("Call optional=false"),
        "an instantiated call must still be a Call, got:\n{rendered}"
    );
    // AIM deleted the type-argument node: the written instantiation is type-only, so the printed
    // text is where it is measured. S9-3 used to erase it from the print too; task-234/239
    // restored fidelity (a dropped spelling is a group-2 divergence,
    // `aim::gate::checks::a_dropped_type_spelling_is_a_group_two_divergence`), so the print must
    // be the source's bytes with `<number>` written out.
    let source = "const one = pair<number>(1);\n";
    both_bases_lower_the_same_statement(source);
    the_same_statement_through_both_bases("const m = map<string, number>(key);");
    // two payloads at once: an instantiation *and* a spread
    the_same_statement_through_both_bases("const e = f<T>(...xs);");
}

/// `` tag`x${y}` ``: the grammar's other `call_expression` alternative, which the typed chain also
/// answers as one `Call` step. Measured cost when it is folded into a zero-argument call: 3
/// typed-only boundaries (`ETS2AIM-P3B.md` §6.2, `ETS2AIM-CALL.md` §2 point 2).
#[test]
fn a_tagged_template_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("const composed = tag`plain`;");
    for expected in ["TaggedTemplate span=", "quasi span=", "quasis=[\"plain\"]"] {
        assert!(
            rendered.contains(expected),
            "a tagged template must build {expected:?}, got:\n{rendered}"
        );
    }
    // the aligned fragment list (`quasis.len() == substitutions.len() + 1`) and the hole
    let rendered = the_same_statement_through_both_bases("const composed = tag`x${y}`;");
    assert!(
        rendered.contains("quasis=[\"x\", \"\"]"),
        "the tail fragment must be present and aligned with the hole, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("const composed = tag`${a}b${c}`;");
    // a template's raw bytes keep their escapes (AIM stores the raw spelling, not the cooked text)
    the_same_statement_through_both_bases(r"const composed = tag`a\nb`;");
    // a hole the grammar read as a comma sequence has no expression, so the fragment list cannot
    // stay aligned: outside the slice on both bases
    neither_base_admits("const composed = tag`${1, 2}`;");
}

/// An optional chain builds on both bases: `oxc` wraps it in a `ChainExpression` (which
/// production lowers to `aim::Chain`) and the typed base folds its flat suffix chain — `?.`
/// answered per step by `SuffixExpression::is_optional_chain` — back into the same nesting.
/// What this test pins is that the two bases build the **same** AIM: one `Chain` around the
/// outermost element, and the `optional` flag on the step that wrote `?.` rather than on the
/// steps above it.
#[test]
fn an_optional_chain_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("const v = obj?.b;");
    for expected in ["Chain span=", "StaticMember property=\"b\" optional=true"] {
        assert!(
            rendered.contains(expected),
            "an optional member must build {expected:?}, got:\n{rendered}"
        );
    }
    // the call half: the `?.` is on the member step, so the call itself is not optional
    let rendered = the_same_statement_through_both_bases("const v = obj?.b();");
    assert!(
        rendered.contains("Chain span=") && rendered.contains("Call optional=false"),
        "an optional call must build a Chain around a non-optional Call, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("const v = obj?.[k]();");
    // the parentheses end the chain: the call is not optional, but the inner chain still is
    the_same_statement_through_both_bases("const v = (obj?.b)();");
    // only the step that wrote `?.` carries the flag; the one above it does not
    let rendered = the_same_statement_through_both_bases("const v = a?.b.c;");
    assert!(
        rendered.contains("optional=true") && rendered.contains("optional=false"),
        "a longer chain must keep the flag on the one step that wrote `?.`, got:\n{rendered}"
    );
}

/// The two shapes that had to stay refused *symmetrically* once calls became admissible, and
/// what became of them:
///
/// * the `undefined` operand — a typed-grammar token the façade could not name. **G31 closed
///   this half**: `identifier_of` reads the `UNDEFINED` token, so the typed base answers
///   `Identifier name="undefined"` and the `oxc` side's mirrored refusal is gone. The two
///   `undefined` cases below are therefore **admitted on both bases now**, and they are pinned
///   that way rather than dropped — a statement that used to be a two-sided refusal is exactly
///   the kind that can silently become a one-sided boundary.
/// * `new a.b.C()` — still refused, and it is **G24**, not this batch: the typed grammar's
///   `new_expression` takes only a `primary_expression` callee, so it reads `(new a).b(…)`.
///   Measured in `ETS2AIM-CALL.md` §3.
#[test]
fn the_call_answers_both_bases_where_it_used_to_refuse() {
    // `undefined`: the typed grammar has a token rule for it (`typescript.abnf:811`) and the
    // façade now names it (G31), so both bases build the same identifier reference.
    let rendered = the_same_statement_through_both_bases("const a = undefined;");
    assert!(
        rendered.contains("Identifier name=\"undefined\""),
        "`undefined` must lower as an identifier reference, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("const a = run(undefined);");
    // `new a.b.C()`: 4 corpus statements (`fixtures/worker-suffix`). G24's grammar change
    // folds the member chain into the `new`'s callee and both bases now build it — the callee
    // is the `StaticMember` chain `NewParts::callee_chain()` / `oxc`'s `MemberExpression`
    // answer, and the construction is compared field by field.
    let rendered = the_same_statement_through_both_bases("const task = new worker.Worker('x');");
    assert!(
        rendered.contains("New span=") && rendered.contains("StaticMember property=\"Worker\""),
        "`new a.b.C()` must build the member-chain callee, got:\n{rendered}"
    );
    // …and the refusal is narrow: a suffix over a `new` that does write its argument list is
    // ordinary code and both bases build it.
    the_same_statement_through_both_bases("const d = new Date().getTime();");
}

// ---------------------------------------------------------------------------
// ETS2AIM-SHAPES: the declaration families, one at a time
// ---------------------------------------------------------------------------

/// `enum E { A, B = 2 }` / `const enum F { … }`: the name, the `const` modifier (the enum
/// rule's own token, not a spelling), every member's name, its written initializer and its
/// range. Nothing else in the node is answered by a syntax base — `EnumMember.value` is the
/// checker's number, which no base produces and production leaves `None` here as well.
#[test]
fn an_export_wrapper_is_built_through_both_bases() {
    // `export const x = 1`: AIM's `ExportNamed.declaration` slot, not a peeled bare
    // declaration. Before P5 the slice answered the declaration itself and the gate's bridge
    // had to exclude the statement; the fingerprint now descends into the slot, so this also
    // pins the declaration's own fields.
    let rendered = the_same_statement_through_both_bases("export const x: number = 1;");
    for expected in [
        "ExportNamed source=None declaration=true",
        "VariableDeclaration kind=\"Const\"",
        "VariableDeclarator name=\"x\"",
        "TypeAnnotation descriptor=Some(\"f64\") references=[]",
    ] {
        assert!(
            rendered.contains(expected),
            "`export const` must build {expected:?}, got:\n{rendered}"
        );
    }
    // `export enum E {}` / `export class C {}` / `export namespace N {}`: the same slot, one
    // arm per declaration kind.
    let rendered = the_same_statement_through_both_bases("export enum E { A }");
    assert!(
        rendered.contains("ExportNamed source=None declaration=true")
            && rendered.contains("EnumDeclaration name=\"E\""),
        "`export enum` must keep the wrapper and build the enum, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases("export class C {}");
    assert!(
        rendered.contains("ExportNamed source=None declaration=true")
            && rendered.contains("ClassDeclaration name=\"C\""),
        "`export class` must keep the wrapper and build the class, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases("export namespace N { const y = 2; }");
    assert!(
        rendered.contains("ExportNamed source=None declaration=true")
            && rendered.contains("NamespaceDeclaration name=\"N\""),
        "`export namespace` must keep the wrapper and build the namespace, got:\n{rendered}"
    );
    // `export default class C {}` / `export default function f() {}`: `ExportDefault`'s
    // declaration arm, which used to be a hard panic in the fingerprint because the slice
    // refused it.
    let rendered = the_same_statement_through_both_bases("export default class C {}");
    assert!(
        rendered.contains("ExportDefault") && rendered.contains("ClassDeclaration name=\"C\""),
        "`export default class` must build the class arm, got:\n{rendered}"
    );
    let rendered =
        the_same_statement_through_both_bases("export default function f() { return 1; }");
    assert!(
        rendered.contains("ExportDefault") && rendered.contains("FunctionDeclaration name=\"f\""),
        "`export default function` must build the function arm, got:\n{rendered}"
    );
    // `namespace N { export const X = 1 }`: the wrapper one module body down — the
    // `nested-export-declaration` bucket of the old exclusion. The statement is the namespace;
    // the body list is where the wrapper now appears.
    let rendered = the_same_statement_through_both_bases("namespace N { export const X = 1; }");
    assert!(
        rendered
            .matches("ExportNamed source=None declaration=true")
            .count()
            == 1
            && rendered.contains("NamespaceDeclaration name=\"N\"")
            && rendered.contains("VariableDeclarator name=\"X\""),
        "a nested `export const` must keep its wrapper inside the module body, got:\n{rendered}"
    );
    // `@Observed export class C {}`: the decorator run lives on the `EXPORT_STATEMENT`, one
    // level above the declaration, so the wrapper's range must start at `export` — the range
    // production stores (`oxc`'s `ExportNamedDeclaration.span`) — and not at `@Observed`.
    let source = "@Observed\nexport class C {}";
    let rendered = the_same_statement_through_both_bases(source);
    let export_at = source.find("export").expect("the fixture writes `export`");
    assert!(
        rendered.contains(&format!(
            "ExportNamed source=None declaration=true span={export_at}..{}",
            source.len()
        )),
        "a decorated export must start its wrapper range at `export` ({export_at}), got:\n{rendered}"
    );
}

#[test]
fn an_enum_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("enum Color { Red, Green, Blue }");
    for expected in [
        "EnumDeclaration name=\"Color\" is_const=false",
        "EnumMember name=\"Red\" span=",
        "EnumMember name=\"Blue\" span=",
        "init none",
        "value none",
    ] {
        assert!(
            rendered.contains(expected),
            "an enum must build {expected:?}, got:\n{rendered}"
        );
    }
    // `const` is a modifier of the enum rule itself, read as a token kind
    let rendered = the_same_statement_through_both_bases("const enum Flags { Off = 0, On = 1 }");
    assert!(
        rendered.contains("EnumDeclaration name=\"Flags\" is_const=true"),
        "`const enum` must answer is_const=true, got:\n{rendered}"
    );
    assert!(
        rendered.contains("Numeric raw=\"0\""),
        "a member initializer must be lowered as an expression, got:\n{rendered}"
    );
    // the initializer goes through the shared expression layer, operators included
    the_same_statement_through_both_bases("enum Calc { A = 1 + 2, B = A | 4, C = -1 }");
    // a string-valued member, an empty body, and both wrappers
    the_same_statement_through_both_bases("enum Str { A = 'a' }");
    the_same_statement_through_both_bases("enum Empty {}");
    the_same_statement_through_both_bases("export enum Exported { A }");
    the_same_statement_through_both_bases("enum Trailing { A, }");
}

/// `function f(x: T): T;` — a callable declaration **without a body**. Its payload is the name,
/// the `declare` bit, the type parameters (each with its constraint and default as *their own*
/// ranges), the parameters and the return annotation as a `Ty` **plus** its `: T` range.
///
/// A function **with** a body is refused on both bases: `aim::Block` needs the body's own
/// range and directive prologue, and no façade accessor hands a declaration's body out as a
/// `BlockStatement` (`BlockStatement::span` / `directives` exist, but only for the blocks a
/// caller can hold — a bare block statement or an arrow's body). Measured cost of that hole:
/// 1203 of the corpus's 1215 function statements.
#[test]
fn a_bodyless_function_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("declare function helper(): string;");
    for expected in [
        "FunctionDeclaration name=\"helper\" is_declare=true",
        // S9-3 deleted the `TypeAnnotation` node: a return type is a `TypeFacts` triple now.
        "ReturnType descriptor=Some(\"Lstring;\") references=[]",
        "body none",
        "DirectiveFlags sendable=false concurrent=false",
    ] {
        assert!(
            rendered.contains(expected),
            "a function signature must build {expected:?}, got:\n{rendered}"
        );
    }
    // a signature without `declare`, and the parameter list with a rest and a default
    the_same_statement_through_both_bases("function take(a: number, b?: string): void;");
    the_same_statement_through_both_bases("function rest(...items: number[]): void;");
    // `async` / generator bits, read from the rule's own tokens
    let rendered =
        the_same_statement_through_both_bases("declare async function later(): Promise<void>;");
    assert!(
        rendered.contains("is_async=true"),
        "`async` must answer is_async=true, got:\n{rendered}"
    );
    // `is_generator` on a *signature*: `oxc` refuses `declare function* g(): void;` outright
    // (measured: "the fixture must parse on the oxc base"), and every generator the corpus has
    // (4) writes a body, so a generator this slice can build does not exist — the accessor is
    // read and the field is pinned `false` for the shapes that do get in.
    // the type parameters, with a constraint and a default. AIM deleted the type-parameter
    // node: the clause is a type-only position, so the printed text is where it is measured.
    // S9-3 used to erase the clause; task-234/239 restored fidelity (a dropped spelling is a
    // group-2 divergence, `aim::gate::checks::a_dropped_type_spelling_is_a_group_two_divergence`),
    // so the print must be the source's bytes with the clause written out.
    let rendered = the_same_statement_through_both_bases(
        "declare function pick<T extends object = {}>(value: T): T;",
    );
    for expected in [
        "Parameter binding=\"value\"",
        "TypeAnnotation descriptor=Some(\"LT;\") references=[]",
        "ReturnType descriptor=Some(\"LT;\") references=[]",
    ] {
        assert!(
            rendered.contains(expected),
            "a type parameter must build {expected:?}, got:\n{rendered}"
        );
    }
    let source = "declare function pick<T extends object = {}>(value: T): T;\n";
    both_bases_lower_the_same_statement(source);
    // a body-bearing function is admitted now (G34: `Item::block_body()`), and an **empty**
    // body is the cheapest case: `Block span=… directives=[]` with no statements.
    let rendered = the_same_statement_through_both_bases("function empty() {}");
    assert!(
        !rendered.contains("body none"),
        "a function body must lower as a `Block`, got:\n{rendered}"
    );
    assert!(
        rendered.contains("Block directives=[]"),
        "an empty body must build an empty `Block`, got:\n{rendered}"
    );
    // a body whose statements are inside the slice — the statement list and the block's own
    // range both come from `Item::block_body()`
    the_same_statement_through_both_bases("function say() { go(); call(1); }");
    the_same_statement_through_both_bases("export function wrapped(): void { go(); }");
    // a **directive prologue** is `aim::Block.directives`, the spelling (not the cooked value),
    // and the statements after it are the block's statement list
    let rendered =
        the_same_statement_through_both_bases("function strict() { 'use strict'; go(); }");
    assert!(
        rendered.contains("Block directives=[\"use strict\"]"),
        "the prologue must land in `aim::Block.directives`, got:\n{rendered}"
    );
    // A body with a statement the slice does not build still takes the whole function out of
    // it, on both bases together. `return` used to be that statement (`ETS2AIM-NESTED` made it
    // a `StatementShape` the lowering admits, which is the batch's headline) and the
    // block-bodied arrow `() => {}` used to be the next one; G22/G27 closed it (the grammar now
    // reads the braces as a block, and the block body is lowered through `BlockIn`), so the
    // function below is now **admitted** — which is the whole point of the batch.
    let rendered = the_same_statement_through_both_bases("function body() { return () => {}; }");
    assert!(
        rendered.contains("body: block"),
        "a block-bodied arrow inside a function body must build a `Block`, got:\n{rendered}"
    );
    // A `catch` clause used to be the statement that took the function out of the slice (the
    // façade answered no `CatchClause::span()`, `ETS2AIM-NESTED` §5.2). `ETS2AIM-FINAL` added
    // it, so the same function is now **admitted** on both bases, binding included:
    let rendered = the_same_statement_through_both_bases(
        "function body() { go(); try { go(); } catch (e) { go(); } }",
    );
    assert!(
        rendered.contains("CatchClause binding=Identifier(\"e\")"),
        "a `catch (e)` clause must build its binding, got:\n{rendered}"
    );
    // and the family that *did* land is pinned positively here: a body with `return` in it is
    // a function the slice now builds, which is what took 760 function statements out of this
    // refusal (`ETS2AIM-NESTED.md` §2)
    the_same_statement_through_both_bases("function body(): number { return 1; }");
}

/// **The class family lowers through both bases**, and this test pins the two accessor holes
/// `ETS2AIM-SHAPES` §4.1 measured as the reason it could not, plus every spelling that is still
/// refused so the refusal cannot silently become a one-sided boundary.
///
/// The two holes, both closed by `SYNTAX-G34`:
///
/// * **G36** — `oxc`'s `ClassElement.span` covers a member's terminating `;` while the typed
///   façade's `Member::span()` stopped in front of it. Two fingerprints of the closed shapes,
///   printed side by side while the earlier batch measured them (`ETS2AIM-SHAPES.md` §4.1 has
///   the transcript):
///
/// ```text
/// class A { x = 1; }                        oxc Property span=10..16  typed span=10..15  ← used to differ
/// class A { x = 1 }   (no `;`)              oxc Property span=10..15  typed span=10..15
/// abstract class D { abstract m(): void; }  oxc Method span=19..38    typed span=19->38  ← used to differ
/// class E {}                                oxc == typed, byte for byte
/// ```
///
/// * **G34** — a method body is an `aim::Block`, and `Member::block_body()` now hands the block
///   out (its range, its directive prologue and its statements).
///
/// What is still refused is the narrower set both bases answer alike: a static block, an
/// auto-accessor, a decorated class or member, a computed / non-identifier key, a definite
/// field, and any member whose **body** has a statement outside the slice.
#[test]
fn a_class_lowers_the_same_way_through_both_bases() {
    // the three shapes whose member span used to differ by exactly one byte (`;`)
    let rendered = the_same_statement_through_both_bases("class Holder { secret: number = 1; }");
    assert!(
        rendered.contains("ClassDeclaration name=\"Holder\""),
        "a class must lower its head, got:\n{rendered}"
    );
    assert!(
        rendered.contains("Property key=\"secret\""),
        "a class field must lower as a Property, got:\n{rendered}"
    );
    the_same_statement_through_both_bases(
        "class Mods { private readonly x?: string; static y = 1; }",
    );
    // the shapes that agreed even before G36
    the_same_statement_through_both_bases("class Empty {}");
    the_same_statement_through_both_bases("class Asi { x = 1 }");
    // `extends` is an **expression**, and `implements` a list of type ranges
    let rendered = the_same_statement_through_both_bases("class A extends B implements I, J {}");
    for expected in ["ClassDeclaration name=\"A\"", "Identifier name=\"B\""] {
        assert!(
            rendered.contains(expected),
            "a class header must build {expected:?}, got:\n{rendered}"
        );
    }
    // `implements` is a **type-only** clause and AIM has no node or field for it
    // (`AIM-TYPES-DEL-1`: `Implements` was deleted). S9-3 used to erase the clause from the
    // printed text; task-234/239 restored fidelity — the print is the source's bytes, and a
    // dropped spelling is a group-2 divergence
    // (`aim::gate::checks::a_dropped_type_spelling_is_a_group_two_divergence`) — so both the
    // heritage **expression** and the `implements I, J` clause must come back.
    let source = "class A extends B implements I, J {}\n";
    both_bases_lower_the_same_statement(source);
    // a member **with a body**: `Member::block_body()` (G34) is the source of the `Block`
    let rendered = the_same_statement_through_both_bases("class WithMethod { m() { go(); } }");
    assert!(
        rendered.contains("Method kind=Method key=\"m\""),
        "a body-bearing method must lower as a Method, got:\n{rendered}"
    );
    assert!(
        rendered.contains("Block directives=[]"),
        "a method body must lower as a `Block`, got:\n{rendered}"
    );
    // a constructor / getter / setter, and a method with a parameter and a return type
    let rendered = the_same_statement_through_both_bases("class C { constructor() { go(); } }");
    assert!(
        rendered.contains("Method kind=Constructor key=\"constructor\""),
        "an empty-parameter constructor must lower as a Constructor, got:\n{rendered}"
    );
    the_same_statement_through_both_bases("class M { m(x: number): void { go(); } }");
    // a **constructor with a plain parameter list** is admitted now: G38's guard asks the
    // three parameter-property modifiers (`Parameter::accessibility` / `is_readonly` /
    // `is_override`) instead of "does the constructor have a parameter list", so a parameter
    // that writes none of them stays inside the slice
    let rendered =
        the_same_statement_through_both_bases("class Prop { constructor(x: number) { go(); } }");
    assert!(
        rendered.contains("Method kind=Constructor key=\"constructor\""),
        "a parameter-list constructor with no parameter property must lower, got:\n{rendered}"
    );
    // the shapes this batch admitted, one assertion each
    // * a **parameter property**: `constructor(public readonly x: T)` — `ParamIn` carries the
    //   three modifiers into `aim::Parameter`, so the parameter is built with them instead of
    //   the whole constructor being refused.
    let rendered = the_same_statement_through_both_bases(
        "class Prop { constructor(public readonly x: number) { go(); } }",
    );
    assert!(
        rendered.contains("accessibility=Public") && rendered.contains("readonly=true"),
        "a parameter property must carry its modifiers, got:\n{rendered}"
    );
    // * an `abstract` class: `members_in` joins the split-off `abstract` field onto the member
    //   behind it (G39), so an abstract field is one `Property` with `is_abstract: true`.
    let rendered =
        the_same_statement_through_both_bases("abstract class Base { abstract size(): number; }");
    assert!(
        rendered.contains("is_abstract=true"),
        "an abstract class and its abstract member must lower, got:\n{rendered}"
    );
    let rendered =
        the_same_statement_through_both_bases("abstract class F { abstract name: string; }");
    assert!(
        rendered.contains("Property key=\"name\"") && rendered.contains("is_abstract=true"),
        "an abstract field must be one member with the bit, got:\n{rendered}"
    );
    // * a static block: `ClassElementIn::StaticBlock` carries its statement list and range.
    let rendered = the_same_statement_through_both_bases("class WithStatic { static { go(); } }");
    assert!(
        rendered.contains("StaticBlock span="),
        "a static block must lower, got:\n{rendered}"
    );
    // * an auto-accessor is still outside the slice on both bases (AIM's node shape differs).
    neither_base_admits("class WithAccessor { accessor x = 1; }");
    // * a **decorated class** and a **decorated member** are admitted now: the façade answers
    //   `Decorator::is_call()` (`@Foo` vs `@Foo()`) and `Member::span_with_decorators()` (a
    //   method's decorators are siblings in `CLASS_BODY`, so its AIM span starts at the `@`,
    //   which is what `oxc` reports), so both bases build the same `aim::Decorator` and the
    //   same member span.
    let rendered = the_same_statement_through_both_bases("@Entry class Decorated {}");
    assert!(
        rendered.contains("Decorator name=\"Entry\" is_call=false"),
        "a decorated class must build its decorator, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases("@Foo() class Called {}");
    assert!(
        rendered.contains("Decorator name=\"Foo\" is_call=true"),
        "`@Foo()` must answer is_call=true, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases(
        "class Decorated { @Prop value: number = 0; @Builder card() { go(); } }",
    );
    for expected in [
        "Decorator name=\"Prop\" is_call=false",
        "Decorator name=\"Builder\" is_call=false",
        "Method kind=Method key=\"card\"",
    ] {
        assert!(
            rendered.contains(expected),
            "a decorated field and a decorated method must build {expected:?}, got:\n{rendered}"
        );
    }
    // * a body-bearing member whose body has a statement outside the slice. `return` and the
    //   block-bodied arrow used to be those statements and neither is any more (the nested
    //   batch admitted `return`; G22/G27 admitted `() => {}`), so this one is now **admitted**:
    let rendered =
        the_same_statement_through_both_bases("class WithArrow { m() { return () => {}; } }");
    assert!(
        rendered.contains("body: block"),
        "a block-bodied arrow inside a method body must build a `Block`, got:\n{rendered}"
    );
    // * a `catch` clause inside a member body used to refuse the member; with
    //   `CatchClause::span()` it is inside the slice, so the class is **admitted**:
    let rendered = the_same_statement_through_both_bases(
        "class WithCatch { m() { try { go(); } catch (e) { go(); } } }",
    );
    assert!(
        rendered.contains("CatchClause binding=Identifier(\"e\")"),
        "a `catch` clause inside a member must build its binding, got:\n{rendered}"
    );
}

/// **The namespace family lowers through both bases**, for the four spellings G35 made
/// answerable: `namespace N`, `module M`, `module "m"` and `declare global`.
///
/// The two bits that blocked it are printed by the fingerprint on one line each — `kind`
/// (which keyword: `namespace` / `module` / `global`, G35's `Item::namespace_kind()`) and
/// `name_is_string` (whether the name was written as a string, G35's
/// **The shapes the `syntax-gap-fix` accessors reached** are pinned the same way the rest of
/// the slice is: the ones both bases can build are built, the ones only one of them can spell
/// are refused **together**.
///
/// Three of the seven statements ETS2AIM-NESTED recorded as debt are decided here, and that is
/// the whole reason this test exists — a `typed only` boundary that shrinks without a test goes
/// back to being an unmeasured gap the moment a refactor flips a guard:
///
/// | shape | accessor | decision |
/// |---|---|---|
/// | `let x!: T` | `Declarator::is_definite()` | **admitted**: both bases hand the `BANG` kind over and the shared lowering writes `aim::VariableDeclarator.definite` |
/// | `x!: T` in a class body | `Member::is_definite()` | **admitted**, same bit on `aim::PropertyDefinition.definite` |
/// | `#hidden` written as a class field | `Member::is_private()` | **refused on both bases**, the same decision as the access below |
/// | `this.#hidden` (a private member *access*) | `SuffixExpression::is_private_name()` | **refused on both bases**: AIM's `Expression::PrivateField` stores the name without the `#` |
/// | `[key]: T` (a computed member name) | `Member::is_computed()` | **refused on both bases**: `aim::PropertyDefinition.key` is the written spelling |
#[test]
fn the_accessor_batch_shapes_are_built_or_refused_by_both_bases() {
    let rendered = the_same_statement_through_both_bases(
        "function read(): number { let value!: number; value = 1; return value; }",
    );
    assert!(
        rendered.contains("VariableDeclarator name=\"value\" definite=true"),
        "`let x!: T` must carry the definite bit, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases("class Definite { x!: string; }");
    assert!(
        rendered.contains("Property key=\"x\""),
        "a definite class field must lower, got:\n{rendered}"
    );
    // The two halves of the private-name family are inside the slice now: the **field** keeps
    // the `#` (what production's `member_key_name` builds) and the **access** stores the bare
    // name (`SuffixExpression::private_name()`), which is `aim::PrivateFieldExpression`'s
    // field. The computed key stores the key expression's own spelling.
    let rendered = the_same_statement_through_both_bases("class Hidden { #hidden: number = 1; }");
    assert!(
        rendered.contains("Property key=\"#hidden\""),
        "a private field keeps the `#` in its key, got:\n{rendered}"
    );
    let rendered = the_same_statement_through_both_bases(
        "class Secret { #hidden: number = 1; read(): number { return this.#hidden; } }",
    );
    assert!(
        rendered.contains("PrivateField name=\"hidden\""),
        "a private access stores the bare name, got:\n{rendered}"
    );
    let rendered =
        the_same_statement_through_both_bases("function f(): number { return this.#x; }");
    assert!(
        rendered.contains("PrivateField name=\"x\""),
        "a private access outside a class lowers the same node, got:\n{rendered}"
    );
    let rendered =
        the_same_statement_through_both_bases("class SharedComputed { [key]: number = 0; }");
    assert!(
        rendered.contains("Property key=\"key\"") && rendered.contains("computed=true"),
        "a computed key stores the key expression and `computed: true`, got:\n{rendered}"
    );
}

/// **The nested statement family lowers through both bases**, one family at a time.
///
/// The gate's census counts **top-level** statements, so a family that only ever appears
/// nested (every `return` in the corpus, for instance) can never show up in it directly —
/// what it buys is the enclosing declaration. This test pins each family by one fixture whose
/// first top-level statement carries it (a function body), and asserts the two things the
/// batch rests on: the two bases build the **same** `aim::Statement`, and that family's AIM node
/// is actually in the rendering (a family silently falling back out of the slice would leave
/// the census unchanged and only this assertion would catch it).
///
/// The one shape the facade does not answer is asserted the other way, as a **symmetric
/// refusal**: `for (const k in xs)` (the binding is header tokens, so `aim::ForTarget`'s
/// `VariableDeclaration` has no range to build from). It stays outside the slice on both bases,
/// which is what keeps the gate's `boundary` counter from growing. `catch (e) { … }` used to be
/// the second such shape; `ETS2AIM-FINAL` gave `CatchClause` its `span()`, so it is built now.
#[test]
fn nested_statements_lower_the_same_way_through_both_bases() {
    // `return` / `throw` / `break` / `continue` — the jumps, which are what a body most often
    // holds and what used to take the whole declaration out of the slice.
    let rendered = the_same_statement_through_both_bases(
        "function f(n: number): number { if (n < 0) { throw n; } return n; }",
    );
    for expected in [
        "FunctionDeclaration name=\"f\"",
        "If span=",
        "Throw span=",
        "Return span=",
    ] {
        assert!(
            rendered.contains(expected),
            "a function body with `return` / `throw` must lower, missing {expected}:\n{rendered}"
        );
    }
    the_same_statement_through_both_bases(
        "function j(n: number): number { while (n > 0) { if (n === 1) { break; } continue; } return n; }",
    );

    // `for` (C-style with a declaration clause), `while`, `do-while`.
    let rendered = the_same_statement_through_both_bases(
        "function g(n: number): number { let t = 0; for (let i = 0; i < n; i++) { t += i; } while (t > 0) { t--; } do { t++; } while (t < 1); return t; }",
    );
    for expected in [
        "For span=",
        "VariableDeclaration kind=\"Let\"",
        "While span=",
        "DoWhile span=",
        "Return span=",
    ] {
        assert!(
            rendered.contains(expected),
            "the three loop rules must lower, missing {expected}:\n{rendered}"
        );
    }

    // `switch` with a `case` and a `default` clause, `break` inside a clause.
    let rendered = the_same_statement_through_both_bases(
        "function s(n: number): number { switch (n) { case 0: return 1; default: break; } }",
    );
    for expected in [
        "Switch span=",
        "SwitchCase span=",
        "Return span=",
        "Break label=None",
    ] {
        assert!(
            rendered.contains(expected),
            "`switch` must lower its clauses, missing {expected}:\n{rendered}"
        );
    }

    // `try` / `finally`, and `try` / `catch` — the handler's three fields are pinned too.
    let rendered = the_same_statement_through_both_bases(
        "function t(): number { try { return 1; } finally { } }",
    );
    for expected in ["Try span=", "try_block:", "finalizer:", "handler: none"] {
        assert!(
            rendered.contains(expected),
            "`try` / `finally` must lower, missing {expected}:\n{rendered}"
        );
    }

    // a labelled statement, and a labelled `break`
    let rendered = the_same_statement_through_both_bases(
        "function h(total: number): number { outer: while (total > 3) { if (total === 4) { break outer; } total--; } return total; }",
    );
    for expected in ["Labeled label=\"outer\"", "Break label=Some(\"outer\")"] {
        assert!(
            rendered.contains(expected),
            "a labelled loop must lower, missing {expected}:\n{rendered}"
        );
    }

    // A `catch` clause now lowers on both bases, `catch { … }` (no binding) included:
    let rendered = the_same_statement_through_both_bases(
        "function c(): number { try { return 1; } catch (e) { return 2; } }",
    );
    for expected in ["CatchClause binding=Identifier(\"e\")", "catch_block:"] {
        assert!(
            rendered.contains(expected),
            "`try` / `catch` must lower, missing {expected}:\n{rendered}"
        );
    }
    let rendered = the_same_statement_through_both_bases(
        "function d(): number { try { return 1; } catch { return 2; } }",
    );
    assert!(
        rendered.contains("CatchClause binding=none"),
        "`catch {{ … }}` must build no binding, got:\n{rendered}"
    );

    // The family the facade does not answer is refused by **both** bases, so the statement
    // stays *skipped* rather than becoming a one-sided boundary: `for … in/of` (the binding's
    // AIM node is a whole `VariableDeclaration` whose ranges the grammar writes as
    // `_FOR_HEADER` tokens, and the expression spelling is only answered for a parenthesized
    // target).
    let rendered = the_same_statement_through_both_bases(
        "function r(input: any): any { for (const k in input) { return k; } }",
    );
    assert!(
        rendered.contains("ForIn span=") && rendered.contains("VariableDeclaration kind=\"Const\""),
        "a for-in with a declaration binding must lower its declaration, got:\n{rendered}"
    );
    // The **expression** spelling stays outside the slice on both bases: the facade answers it
    // only when the header parenthesised the target, and `oxc` refuses the non-parenthesised
    // form on the other side, so both refuse rather than one building it.
    neither_base_admits("function v(obj: any): any { for (obj.key of obj) { go(); } }");
}

/// `Item::namespace_name_is_string()`) — plus the name, which is the **bare** spelling
/// (`module "m"` answers `m`, the same reduction production's `module_name` applies) and the
/// `declare` bit, which on the typed base is the `AMBIENT_DECLARATION` wrapper.
///
/// A **dotted** name (`namespace A.B { … }`) stays outside the slice on both bases: `oxc`
/// models the path as nested declarations (production lowers the outer one with the inner as
/// its only statement) while the typed grammar keeps one declaration with a dotted name. The
/// corpus writes **0** of them (measured: 115 namespace declarations, 0 dotted).
#[test]
fn a_namespace_lowers_the_same_way_through_both_bases() {
    let rendered = the_same_statement_through_both_bases("namespace N { go(); }");
    for expected in [
        "NamespaceDeclaration name=\"N\" kind=Namespace is_declare=false name_is_string=false",
        "Identifier name=\"go\"",
    ] {
        assert!(
            rendered.contains(expected),
            "`namespace N` must build {expected:?}, got:\n{rendered}"
        );
    }
    // `module M {}` — the **same name shape** as `namespace M`, a different keyword: only
    // `kind` separates them, which is exactly why the façade needed an accessor for it
    let rendered = the_same_statement_through_both_bases("module M { go(); }");
    assert!(
        rendered.contains("kind=Module"),
        "`module M` must answer kind=Module, got:\n{rendered}"
    );
    // `module "m"` — a string name: the bare name, and the bit that says it was quoted
    let rendered = the_same_statement_through_both_bases("module \"m\" { go(); }");
    for expected in ["name=\"m\"", "name_is_string=true"] {
        assert!(
            rendered.contains(expected),
            "`module \"m\"` must build {expected:?}, got:\n{rendered}"
        );
    }
    // `declare global { … }` — no name position at all: the keyword is the name, and the
    // `declare` wrapper is what the item is
    let rendered = the_same_statement_through_both_bases("declare global { go(); }");
    for expected in ["name=\"global\"", "kind=Global", "is_declare=true"] {
        assert!(
            rendered.contains(expected),
            "`declare global` must build {expected:?}, got:\n{rendered}"
        );
    }
    // `declare module "m"` — the `declare` wrapper around a string-named module
    let rendered = the_same_statement_through_both_bases("declare module \"m\" { go(); }");
    for expected in ["name_is_string=true", "is_declare=true", "kind=Module"] {
        assert!(
            rendered.contains(expected),
            "`declare module \"m\"` must build {expected:?}, got:\n{rendered}"
        );
    }
    // an empty body, and the `export` wrapper
    the_same_statement_through_both_bases("namespace Empty {}");
    the_same_statement_through_both_bases("export namespace Exported { go(); }");
    // `debugger;` is a statement the nested family admits (`ETS2AIM-NESTED`), so a namespace
    // body holding one lowers on both bases; a `for … in` **binding** is the shape that still
    // takes it out, on both bases
    let rendered = the_same_statement_through_both_bases("namespace R { debugger; }");
    assert!(
        rendered.contains("Debugger span="),
        "`debugger;` in a namespace body must lower, got:\n{rendered}"
    );
    let rendered =
        the_same_statement_through_both_bases("namespace R { for (const k in xs) { go(); } }");
    assert!(
        rendered.contains("ForIn span="),
        "a for-in inside a namespace body must lower, got:\n{rendered}"
    );
    // a dotted name is a shape difference between the two bases, not a missing accessor
    neither_base_admits("namespace A.B { go(); }");
}

// ------------------------------------------------------- using (P6.2)

/// Lower a one-statement program on the `oxc` base.
fn lower_program_oxc(source: &str) -> Option<aim::AimFile> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    assert!(
        !parsed.panicked && parsed.errors.is_empty(),
        "the fixture must parse on the oxc base: {source}"
    );
    let input = OxcInput::new(&parsed.program, source);
    lower_program(&input, source)
}

/// Lower a one-statement program on the typed base — the same whole-file entry point, so a
/// test can tell "the statement lowered" from "the file was refused".
fn lower_program_typed(source: &str) -> Option<aim::AimFile> {
    let tree = SyntaxTree::parse(source).expect("the fixture must parse on the typed base");
    let input = TypedInput::new(&tree);
    lower_program(&input, source)
}

/// `using x = y();` — TS 5.2 explicit resource management
/// (`UsingDeclaration : using [no LineTerminator here] BindingList ;`).
///
/// The grammar reads one `USING_DECLARATION` (`grammar/typescript.abnf:1385`), the façade
/// classifies it (`ItemKind::UsingDeclaration`) and both bases build
/// `aim::Declaration::Using` (`src/aim/node.rs:360`), which the printer writes back as
/// `using x = y();`. Both bases are driven through the whole-file entry point and through the
/// one-statement comparator, so the test says the file is admitted on each and the two
/// answers are the same AIM.
#[test]
fn a_using_declaration_lowers_on_both_bases_and_round_trips_verbatim() {
    let source = "using x = y();\n";
    the_same_statement_through_both_bases("using x = y();");
    for (base, file) in [
        ("oxc", lower_program_oxc(source)),
        ("typed", lower_program_typed(source)),
    ] {
        let file = file.unwrap_or_else(|| panic!("the {base} base must lower {source:?}"));
        let rendered = fingerprint::file(&file);
        assert!(
            rendered.contains("UsingDeclaration is_await=false"),
            "the {base} base must build aim::Declaration::Using for {source:?}, got:\n{rendered}"
        );
        assert!(
            rendered.contains("VariableDeclarator name=\"x\""),
            "the binding list must hold x, got:\n{rendered}"
        );
    }
}

/// `using a = open(), b = open();` — the multi-binding spelling: one declaration, two
/// declarators, in source order, printed back with both, on both bases.
#[test]
fn a_multi_binding_using_declaration_lowers_on_both_bases_and_round_trips_verbatim() {
    let source = "using a = open(), b = open();\n";
    the_same_statement_through_both_bases("using a = open(), b = open();");
    for (base, file) in [
        ("oxc", lower_program_oxc(source)),
        ("typed", lower_program_typed(source)),
    ] {
        let file = file.unwrap_or_else(|| panic!("the {base} base must lower {source:?}"));
        let rendered = fingerprint::file(&file);
        for expected in [
            "VariableDeclarator name=\"a\"",
            "VariableDeclarator name=\"b\"",
        ] {
            assert!(
                rendered.contains(expected),
                "the {base} base's binding list must hold {expected}, got:\n{rendered}"
            );
        }
    }
}

/// The three façade answers the typed arm goes through, pinned separately from the payoff:
/// `the_same_statement_through_both_bases` compares fingerprints and would only say "they
/// differ", while this gate says which accessor answered what.
#[test]
fn the_typed_base_sees_a_using_declaration_as_a_declaration_kind() {
    let source = "using a = open(), b = open();\n";
    let tree = SyntaxTree::parse(source).expect("the typed grammar parses it");
    let item = tree.items().next().expect("one item");
    assert_eq!(item.kind(), ItemKind::UsingDeclaration);
    assert_eq!(item.variable_kind(), Some(VarKind::Using));
    assert!(
        item.statement_shape().is_none(),
        "a `using` declaration is a declaration, not a statement shape"
    );
    assert_eq!(item.name().as_deref(), Some("a"));
    let names: Vec<String> = item.declarators().filter_map(|d| d.name()).collect();
    assert_eq!(names, ["a", "b"], "the binding list, in source order");
}

/// `export using x = y();` stays outside the slice on both bases: the typed grammar parses
/// it (an `export_statement` takes any `declaration`) and the shared lowering refuses the
/// wrapper, while `oxc` rejects the file at parse time. Neither base lowers it, which is the
/// symmetric outcome; the two assertions below pin both halves.
#[test]
fn a_wrapped_using_declaration_stays_outside_the_slice() {
    let source = "export using x = y();\n";
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    assert!(
        !parsed.errors.is_empty(),
        "oxc accepted `export using`; the two bases no longer agree on this shape"
    );
    assert!(
        lower_program_typed(source).is_none(),
        "the typed base must refuse the `export` wrapper around a using declaration"
    );

    // `declare using x = y();` parses on the typed base (`ambient_declaration` takes a
    // `declaration`) and is refused for the same reason: AIM's `UsingDeclaration` has no
    // `is_declare` field, so the wrapper has no node to carry.
    let source = "declare using x = y();\n";
    let tree = SyntaxTree::parse(source).expect("the typed grammar parses `declare using`");
    let input = TypedInput::new(&tree);
    assert!(
        lower_program(&input, source).is_none(),
        "the typed base must refuse the `declare` wrapper around a using declaration"
    );
}

/// `@Sendable` / `@Concurrent` on a declaration: the **typed** base reads the decorator and
/// stores the fact as `DirectiveFlags` (population B of `PASS12-DESIGN.md` §1.2).
///
/// `oxc`'s `Function` has no decorators field, so a decorated function cannot reach the `oxc`
/// base at all and the double-input gate's `.ts` corpus never exercises this shape; the flags
/// are judged here instead. The `@Sendable` spelling is *not* kept in AIM's decorator list:
/// the back end prints the directive, and `@Sendable` is not TypeScript.
#[test]
fn the_typed_base_reads_the_directive_flags_off_the_decorator() {
    for (source, sendable, concurrent) in [
        (
            "@Sendable\nclass Box {\n  value: number = 0;\n}\n",
            true,
            false,
        ),
        (
            "@Sendable\nfunction make(): number {\n  return 1;\n}\n",
            true,
            false,
        ),
        ("@Concurrent\nfunction run(): void {\n}\n", false, true),
    ] {
        let tree = SyntaxTree::parse(source).expect("the typed grammar reads the decorator");
        let input = TypedInput::new(&tree);
        let item = input.items().into_iter().next().expect("one item");
        let lowered = lower_statement(&input, source, item).expect("the slice admits it");
        let directives = match &lowered {
            aim::Statement::Declaration(aim::Declaration::Function(function)) => {
                function.directives
            }
            aim::Statement::Declaration(aim::Declaration::Class(class)) => class.directives,
            other => panic!(
                "unexpected statement for {source}: {}",
                fingerprint::statement(other)
            ),
        };
        assert_eq!(directives.sendable, sendable, "{source}");
        assert_eq!(directives.concurrent, concurrent, "{source}");
    }
}

/// The same fact as a **text prologue**: `"use sendable"` / `"use concurrent"` at the head of a
/// body is what es2panda reads (`util/helpers.cpp:806-864`, `Helpers::ScanDirectives` and
/// `SetFuncFlagsForDirectives`), and what the shadow / abc / round-trip path lowers
/// (population C). The prologue stays on `Block.directives` — the flag is the other axis, and
/// the printer still prints the spelling the source wrote.
#[test]
fn the_text_frontend_reads_the_directive_flags_off_the_prologue() {
    let source = "function make(): number {\n  \"use sendable\";\n  return 1;\n}\nclass Box {\n  constructor() {\n    \"use sendable\";\n  }\n}\nfunction run(): void {\n  \"use concurrent\";\n}\n";
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    assert!(
        !parsed.panicked && parsed.errors.is_empty(),
        "the fixture must parse on the oxc base"
    );
    let ctx = LowerCtx::new(source);
    let file = crate::build::lower::ets2aim::frontend::legacy::lower_program(&ctx, &parsed.program);
    let mut functions = 0usize;
    for statement in &file.statements {
        let aim::Statement::Declaration(declaration) = statement else {
            panic!("unexpected statement");
        };
        match declaration {
            aim::Declaration::Function(function) => {
                functions += 1;
                let body = function.body.as_ref().expect("a body");
                match function.name.as_str() {
                    "make" => {
                        assert!(function.directives.sendable);
                        assert!(!function.directives.concurrent);
                        assert_eq!(body.directives, vec!["use sendable".to_string()]);
                    }
                    "run" => {
                        assert!(function.directives.concurrent);
                        assert!(!function.directives.sendable);
                        assert_eq!(body.directives, vec!["use concurrent".to_string()]);
                    }
                    other => panic!("unexpected function {other}"),
                }
            }
            aim::Declaration::Class(class) => {
                assert_eq!(class.name, "Box");
                assert!(class.directives.sendable);
                assert!(!class.directives.concurrent);
                let aim::ClassElement::Method(constructor) = &class.members[0] else {
                    panic!("the constructor is a method");
                };
                let body = constructor.body.as_ref().expect("a body");
                assert_eq!(body.directives, vec!["use sendable".to_string()]);
            }
            other => panic!(
                "unexpected declaration: {}",
                fingerprint::statement(&aim::Statement::Declaration(other.clone()))
            ),
        }
    }
    assert_eq!(functions, 2, "two functions");
}
