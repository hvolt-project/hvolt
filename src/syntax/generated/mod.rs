//! L0 — the generated layer. **Machine output; do not hand-edit.**
//!
//! `grammar.rs` comes from `grammar/typescript.abnf` (repo root since
//! 2026-11-30; its working copy is `work/migrate-align/grammar/`), 1416 lines
//! / 86621 bytes / sha256 `6b80512e…`, through two mechanical steps and
//! nothing else:
//!
//! ```text
//! rowan-peg 0.2.10  typescript.abnf  >  raw.rs
//! python3 scripts/syntax-postprocess.py  raw.rs  src/syntax/generated/grammar.rs
//! ```
//!
//! | object | sha256 | lines / bytes |
//! |---|---|---|
//! | raw `rowan-peg` output | `f6a1858e…c0fe` | 5900 / 403281 |
//! | the file in this directory | `48cda38d…bafa` | 5900 / 403561 |
//!
//! History: until 2026-11-30 these were `5a9071b6…463b54` / 5532 / 361452 and
//! `9f8c4975…071eed` / 5532 / 361672, generated from the 1072-line pre-ArkTS
//! `.abnf` (`b027b684…`, 405 rules). The ArkTS extension took the grammar to
//! **414 rules / 414 kinds** (shas above, `5cfe11aa…`), and S5's `_ws` split
//! (`_WS` retired for `_WS_NL` + `_WS_SP`, so automatic semicolon insertion can
//! ask "was there a line break" by kind instead of by text) took it to
//! **415 rules / 415 kinds** with the shas in the table. S6 added `_sp`, the
//! no-line-terminator trivia (`_sp = *( comment / html_comment / _ws_sp )`),
//! which is a node rule: **416 rules / 416 kinds / 180 token / 236 node**. S6's
//! error recovery then added `_error_tok` + `error_statement` (the last
//! alternative of `statement`, `class_body` and `object_type`), taking it to
//! **418 rules / 418 kinds / 181 token / 237 node**. The earlier readings, both
//! regeneration shas per batch and the parse-rate evidence, are in
//! `work/migrate-align/GRAMMAR-REGEN.md`, `work/migrate-align/SYNTAX-S5.md` and
//! `work/migrate-align/SYNTAX-S6.md`. The C1/C2 batch
//! (`work/migrate-align/ABNF-C1C2.md`) then moved five keyword literals in
//! front of `_identifier` in `primary_expression` and put a `!_idc` word
//! boundary guard on all 83 keyword token rules' use sites: **same 418 rules /
//! 181 token / 237 node**, only rule bodies changed, so the shas above are the
//! C1/C2 ones and the counts did not move. The C3/C4 batch
//! (`work/migrate-align/ABNF-C3C4.md`) then closed the grammar gaps behind
//! S6's 27 recovery-region files (`const enum`, `struct extends`, unnamed
//! `struct`, `get`/`set` method names, `let x!: T`, `@Sendable type`) and the
//! three silent misparses of D1 (type predicate, class expression,
//! `import { X as Y }`): again **418 rules / 181 token / 237 node**, rule
//! bodies and two choice orders only, so the counts still do not move and
//! `kind.rs` needed no edit — only the shas above are new. The `GRAMMAR-FIX` batch (2026-12-01) then
//! changed **four rule bodies and nothing else** -- `call_expression`
//! (`:658`, the optional-call branch), `method_definition` (`:850`, `async`
//! before `(` is a name, not a modifier), `_extends_clause_single` (`:922`,
//! a generic heritage) and `_module` (`:938`, a dotted namespace) -- so the
//! grammar is still **418 rules / 418 kinds / 181 token / 237 node**,
//! `kind.rs` needed no edit, and the shas above are the post-`GRAMMAR-FIX`
//! ones; `work/migrate-align/GRAMMAR-FIX.md` has the four red-to-green
//! transcripts. The `SYNTAX-GAP` batch (2026-12-02) then **added one rule**,
//! `import_expression = import_kw !_idc _ arguments` (ES `ImportCall : import (
//! AssignmentExpression ,? )`), and moved `meta_property` in front of
//! `_identifier` in `primary_expression`, because until then a dynamic
//! `import('m')` was read as `Call(Identifier "import")` and `new.target` /
//! `import.meta` as "identifier + member tail" — the shapes the dual-base gate
//! recorded as **differ 2 / boundary (typed only) 13**. The grammar is now
//! **419 rules / 419 kinds / 181 token / 238 node** (`kind.rs`'s two count
//! constants and `src/syntax/tests.rs`'s three assertions moved with it, which
//! is the mechanical consequence of one new `SyntaxKind`), the new kind is the
//! **last** one (`IMPORT_EXPRESSION`, after `DOLLAR_BINDING_EXPRESSION`) because
//! the rule was appended at the end of the `.abnf`, and the shas above are the
//! post-`SYNTAX-GAP` ones. `work/migrate-align/SYNTAX-GAP.md` has the red and
//! green transcripts of the six gates.
//!
//! The `ARROWBLOCK` batch (2026-12-02) then changed **one rule body: the order of
//! `arrow_function`'s two body alternatives**, and nothing else --
//! `grammar/typescript.abnf:639`, `( expression / statement_block )` ->
//! `( statement_block / expression )`. TypeScript's `ConciseBody` is
//! `ExpressionBody | FunctionBody`, and `FunctionBody` starts with `{`, so
//! `=> {` is always a function body while an object body has to be
//! parenthesised (`=> ({ ... })`); the old order let `expression`'s `object`
//! branch eat `{}` and read `() => {}` as an empty object literal (P3C G22,
//! measured on 4 statements in `fixtures/builder-param-proxy`; the census then
//! found 1498 `if` statements whose body is exactly `() => {}`). The grammar is
//! still **419 rules / 419 kinds / 181 token / 238 node**, so `kind.rs`'s two
//! count constants and `src/syntax/tests.rs`'s three assertions did not move,
//! and the shas above are the post-`ARROWBLOCK` ones.
//! `work/migrate-align/ETS2AIM-ARROWBLOCK.md` has the readings.
//!
//! The `G24` batch (2026-12-02) then changed **one rule body**, and nothing
//! else -- `grammar/typescript.abnf:676`, `new_expression`'s callee widened
//! from `primary_expression` to that followed by the same suffix loop
//! `expression` runs, `*( _ ( member_expression / subscript_expression ) )`.
//! TS is `MemberExpression : ... | new MemberExpression Arguments` (ES2015
//! §12.3) and a `MemberExpression` carries the `.name` and `[expr]` suffixes,
//! while tree-sitter -- where this grammar was converted from -- writes the
//! callee as `primary_expression` alone, so `new worker.Worker('...')` came out
//! as `(new worker).Worker('...')` (the ets2aim census's `R:expr_new_suffix`
//! bucket, `ETS2AIM-SKIP-CENSUS2.md` §11). The rule count did not move:
//! **419 rules / 419 kinds / 181 token / 238 node**, so `kind.rs` and
//! `src/syntax/tests.rs`'s count assertions are untouched -- only this file,
//! the `.abnf`, and three parse gates in `src/syntax/tests.rs` moved. The
//! generated `NewExpression` node consequently gained the two `AstChildren`
//! accessors the loop implies (`member_expressions` /
//! `subscript_expressions`); that is machine output, not a hand edit.
//! `work/migrate-align/GRAMMAR-G24.md` has the red-to-green transcripts.
//!
//! The `GRAMMAR-USING` batch (2026-12-02) then **added one rule**, and nothing
//! else: `using_declaration = using_kw !_idc _sp variable_declarator _ *( _ (
//! comma _ variable_declarator ) ) _ _semicolon` (TS 5.2 explicit resource
//! management, `UsingDeclaration : using [no LineTerminator here] BindingList ;`),
//! referenced from `declaration` in front of `lexical_declaration`. Until then
//! `using_kw` was a token rule no production named, so `using x = y();` parsed
//! as `using;` + `x = y();` and the typed base printed the declaration away.
//! The grammar is now **420 rules / 420 kinds / 181 token / 239 node**
//! (`kind.rs`'s two count constants and `src/syntax/tests.rs`'s three
//! assertions moved with it, the mechanical consequence of one new
//! `SyntaxKind`); the new kind is the **last** one (`USING_DECLARATION`, after
//! `IMPORT_EXPRESSION`) because the rule was appended at the end of the
//! `.abnf`, and the shas above are the post-`GRAMMAR-USING` ones.
//! `work/migrate-align/GRAMMAR-USING.md` has the red and green transcripts.
//!
//! The `C12/C13 gap` batch (2026-12-04) then **added one rule and reordered one
//! choice, and nothing else**. (a) `mapped_type` — `{ readonly? [ K in T as U? ]
//! ? : V ;? }` — appended at the end of the `.abnf` and referenced from
//! `primary_type` in front of `object_type`, because TypeScript's
//! `parseNonArrayType` routes `{` through `lookAhead(isStartOfMappedType)`
//! (`typescript.js:34760`, `:34532`/`:34549` for the recognition and the body;
//! the same split is `es2panda`'s `ParseTypeLiteralOrMappedType`,
//! `TSparser.cpp:887-903`). C12 recorded the missing shape as gap `10605083`
//! (`TyForm` had no `Mapped`; `{ [K in "a"]: number }` read as `TyForm::Object`
//! plus an `in` expression, so the typed arm printed `10605040`/`10605066` where
//! oxc printed `10605083`). (b) `object_type`'s member choice now lists
//! `call_signature` / `construct_signature` / `index_signature` before
//! `property_signature`, the order TypeScript's `parseTypeMember`
//! (`typescript.js:34480-34498`) and `es2panda`'s
//! `ParseTypeLiteralOrInterfaceMember` (`TSparser.cpp:1737-1767`) try them in;
//! with `property_identifier` being a literal character class here, the old
//! order read `{ new (): void }` as the property `new` plus a following
//! `CALL_SIGNATURE` and the construct-signature node never existed (gaps
//! `10605015` / `10605027`). The grammar is now **421 rules / 421 kinds / 181
//! token / 240 node** (`kind.rs`'s two count constants and
//! `src/syntax/tests.rs`'s three assertions moved with it, the mechanical
//! consequence of one new `SyntaxKind`); the new kind is the **last** one
//! (`MAPPED_TYPE`, after `USING_DECLARATION`) because the rule was appended at
//! the end of the `.abnf`, and the shas above are the post-batch ones.
//! `work/migrate-align/C12-C13-GRAMMAR-GAP.md` has the before/after trees, the
//! closed-gap table and the readings.
//!
//! Re-running both steps reproduces the committed file byte for byte, and
//! `scripts/syntax-postprocess.py --check raw.rs <this file>` is how that claim
//! is tested: it re-derives and compares. **The `.abnf` is the only real
//! source.** To change the tree shape, change the grammar and regenerate — a
//! hand edit here would break the one property the layer rests on.
//!
//! The post-process exists because `rowan-peg` emits edition-2024 code while
//! this crate is edition 2021: its 56 token `*_tokens` accessors return
//! `impl Iterator<Item = SyntaxToken>` borrowing from `&self`, which edition
//! 2021 rejects with 55 x `E0700`. Adding `+ '_` is the pre-2024 spelling of
//! the same type and is valid in both editions, so the rewrite is
//! behaviour-preserving whatever edition this crate moves to later. One
//! pattern, 56 sites, no per-site judgement — hence a script and not edits.
//!
//! The `allow` below is deliberately local to this module and covers machine
//! output only — the crate-level lint configuration in `Cargo.toml` is
//! untouched. Two of them need a reason:
//!
//! * `unsafe_code` — the two `From<rowan::SyntaxKind>` impls in the output
//!   `transmute` a `u16` into `SyntaxKind`, guarded by an `assert!` that the
//!   discriminant is in range.
//! * `nonstandard_style` / `clippy::all` / `clippy::pedantic` — generated
//!   naming (`_typeTail`, `_TYPE_TAIL`) and shape cannot satisfy the review
//!   gate, and rewriting it by hand is exactly the drift this layer exists to
//!   prevent. Measured: with the allow in place, `cargo clippy --features
//!   syntax --lib` reports the same 14 warnings as the default build, i.e.
//!   none from this file.

#![allow(
    unused,
    dead_code,
    nonstandard_style,
    unsafe_code,
    clippy::all,
    clippy::pedantic
)]

// `#[rustfmt::skip]` is load-bearing: rustfmt does not evaluate `cfg`, so it
// would otherwise reformat the machine output and silently break the byte-level
// reproducibility that makes the `.abnf` the only source of this file.
#[rustfmt::skip]
pub(crate) mod grammar;

pub(crate) use grammar::*;
