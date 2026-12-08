//! Method bodies: the expression walker (W1) and the control-flow walker (W2).
//!
//! Every expression the walker can evaluate lowers to instructions that leave the value in
//! the accumulator; an expression whose value has to survive another evaluation is spilled to
//! a virtual register first. Anything the walker cannot lower **refuses the whole body**: a
//! half-generated body would make the runtime fail on the device, while a body that just
//! returns `undefined` is at least an instruction stream the verifier and the interpreter
//! accept. Refusals are counted by reason in [`LowerReport::body_degraded`], never silently
//! dropped and never a panic.
//!
//! # What W2 lowers
//!
//! | source | instructions (after the prologue) |
//! |---|---|
//! | `{}` / `{ return; }` | `ldundefined`, `returnundefined` |
//! | `return <int literal>;` | `ldai <imm>`, `return` |
//! | `return <boolean>;` | `ldtrue` / `ldfalse`, `return` |
//! | `return null;` | `ldnull`, `return` |
//! | `return <param>;` | `lda v(3 + index)`, `return` |
//! | `return <local>;` | `lda v(local)`, `return` |
//! | `return <a> <op> <b>;` | `<a>`, `sta v<temp>`, `<b>`, `<op> <ic-slot>, v<temp>`, `return` |
//! | `<statement>; <statement>; …` | one statement after the other, in order |
//! | `const`/`let`/`var <name> = <expr>;` | `<expr>`, `sta v<local>` (`var` also stores `undefined` at entry) |
//! | `if (<test>) <then> [else <else>]` | `<test>` with a false branch, `<then>`, `jmp end`, `jmp-else`, `<else>` |
//! | `while (<test>) <body>` | `test:`, `<test>` false branch, `<body>`, `jmp test`, `end:` |
//! | `do <body> while (<test>)` | `test:`, `<body>`, `test:` continue, `<test>` false branch, `jmp test` |
//! | `for (<init>; <test>; <update>) <body>` | `<init>`, `test:`, `<test>`, `<body>`, `<update>`, `jmp test` |
//! | `switch (<tag>) { case <k>: … default: … }` | `<tag>`, `sta v<tag>`, one compare-jump per case |
//! | `break` / `continue` | `jmp` to the innermost break / continue label |
//! | `a && b` / `a \|\| b` / `a ? b : c` / `!a` / `-a` | the branch forms below |
//! | `throw <expr>;` | `<expr>`, `throw` |
//! | `(a, b)` / `(a)` | `a`, `b` / `a` |
//! | `"<text>"` | `lda.str <string_id>` |
//! | `this` | `lda v(FRAME_ARGS - 1)` |
//! | `a.b` | `<a>`, `sta v`, `lda v`, `ldobjbyname <ic-slot>, "b"` |
//! | `a.b = <expr>` / `a.b <op>= <expr>` | `<a>`, `sta v`, `<expr>`, `stobjbyname <ic-slot>, "b", v` (compound reads `lda v`, `ldobjbyname` first) |
//! | `<f>(<args>)` | `<f>`, `sta v`, one `sta` per argument, `lda v`, `callargN` / `callrange` |
//! | `a.b(<args>)` | `<a>`, `sta v(this)`, `lda v(this)`, `ldobjbyname`, `sta v(callee)`, arguments, `lda v(callee)`, `callthisNwithname` / `callthisrangewithname` |
//! | `() => …` / `function () { … }` | `definefunc <ic-slot>, <method-id>, <FormalParamsLength>` |
//! | `{ k: <const>, … }` | `createobjectwithbuffer <ic-slot>, <literal-array-id>`, `sta v`, `lda v` |
//! | `[<const>, …]` | `createarraywithbuffer <ic-slot>, <literal-array-id>`, `sta v` |
//! | `<name>` the file binds nowhere | `tryldglobalbyname <ic-slot>, "<name>"` |
//! | `undefined` / `NaN` / `Infinity` / `globalThis` | `ldundefined` / `ldnan` / `ldinfinity` / `ldglobal` |
//! | anything else | `ldundefined`, `returnundefined` (degraded, counted) |
//!
//! # The frame, measured rather than assumed
//!
//! Two constants come out of the corpus (`8745` method bodies over the `248` checked-in
//! `modules.abc` files) and both are load-bearing for byte equality:
//!
//! * **`num_args = source_params + 3`.** Every 0-parameter record method has `num_args = 3`
//!   and starts with `mov v0, a0; mov v1, a1; mov v2, a2`; every 1-parameter method has
//!   `num_args = 4`, and so on. The three extra slots are the frame registers the producer
//!   inserts in front of the declared parameters (the disassembler prints them as `a0…a2`),
//!   so the first declared parameter is copied into `v3`.
//! * **`num_vregs = num_args + 1 + locals + temporaries`.** The parameters are copied into
//!   `v0..v(num_args-1)` at entry — that copy *is* the prologue — declared locals start at
//!   `v(num_args)`, and the function object occupies one register after them
//!   (`FunctionBuilder::funcObj_`, `compiler/function/functionBuilder.cpp:29`, allocated by
//!   `pg_->AllocReg()`; `FunctionInit` runs after the function's own register scope).
//!
//! # Register allocation, from the producer's own code
//!
//! `FunctionRegScope` (`compiler/core/regScope.cpp:88-125`) is the whole model:
//!
//! 1. every parameter of `ParamScope()->Params()` takes the next `AllocReg()` — `v0…`, the
//!    three mandatory ones first, then the declared ones (so a declared parameter `i` lives
//!    in `v(3 + i)`);
//! 2. every non-parameter binding of `funcScope->Bindings()` takes the next `AllocReg()`, in
//!    `Bindings()` order — and `Bindings()` is a `std::map` (`binder/scope.h:52,340-347`), so
//!    **function-scope locals are allocated in name order**, not declaration order;
//! 3. `Hoisting::Hoist` (`compiler/base/hoisting.cpp`) then stores `undefined` into every
//!    hoisted `var`, also in `Bindings()` order — those instructions come before the body;
//! 4. `LocalRegScope` (`compiler/core/regScope.cpp:54-84`) does the same for a nested block's
//!    own bindings, at block entry, and restores the register count at block exit.
//!
//! Everything else allocates from a stack: `RegScope` saves `usedRegs_`, every `AllocReg()`
//! in it takes the next number, and the destructor restores `usedRegs_` and raises
//! `totalRegs_` to the high-water mark (`compiler/core/regScope.cpp:25-31`). `num_vregs` is
//! that high-water mark, which is why a temporary is exactly one register above the locals.
//!
//! # The prologue
//!
//! Every body opens with one `mov` per argument, copying the incoming argument register
//! `v(num_vregs + i)` into `v(i)` (`PandaGen::CopyFunctionArguments`,
//! `compiler/core/pandagen.cpp:285-297`, prepended by `FrontAllocator` after the body has been
//! compiled, so the source register is the final frame size). The producer picks the 4-bit
//! operand form when both registers fit four bits and the 8-bit form otherwise; both forms are
//! `mov` in the table and are selected here by format, not by mnemonic.
//!
//! # Jumps
//!
//! A jump's immediate is a *signed offset relative to the jump instruction itself*
//! (`isa.yaml` jump group: "offset bytes from the beginning of the current instruction";
//! `BytecodeEmitter::UpdateBranches`, `libpandafile/bytecode_emitter.cpp`, computes
//! `label_pc - insn_pc`). The producer always emits the narrowest encoding first
//! (`BytecodeEmitter` picks `group[0]`, the `imm8` form) and widens in
//! `ReserveSpaceForOffsets` when the offset does not fit — including its worst-case estimate
//! of how much the branches in between may grow (`EstimateMaxDistance`). [`assemble`] below
//! is that algorithm, so a body with a long branch gets the same encoding the producer gives
//! it.
//!
//! # Symbol-id operands
//!
//! `lda.str`, `ldobjbyname`, `stobjbyname` and the `callthis*withname` family name an item in
//! the file's single `METHOD_STRING_LITERAL` table. The walker does not guess that id: it
//! emits [`Operand::Symbol`] with the item's text, [`assemble`] turns the site into an
//! [`IdPatch`], and the writer fills the `u16` in once the whole module is planned and laid
//! out (see [`super::id_table`] and [`super::writer`]). The producer's own creation point is
//! `AsmEmitter::AddBytecodeIndexDependencies` (`assembler/assembly-emitter.cpp:540-591`),
//! which runs on the finished instruction stream in `function_table` (mangled name) order x
//! instruction order; [`super::item_container`] creates body strings in exactly that sequence,
//! and [`super::deps`] names the strings of the bodies this walker still refuses, so the table
//! is the size the producer made it.
//!
//! # What is deliberately *not* generated
//!
//! `try`/`catch`, closures, class buffers, `async`/generators, parameter defaults and
//! destructuring all degrade, as do computed member keys (`a[b]`), `super`, `new`, object and
//! array literals, templates and optional chains. `try`/`catch` needs the code item's
//! try-block table,
//! which the writer does not emit yet; the layout and the missing piece are recorded in
//! `work/migrate-align/ABC-W2-CONTROLFLOW.md`. A degraded body is byte-identical to what the
//! producer emits for `{}` (prologue, `ldundefined`, `returnundefined`), so it still parses,
//! verifies and executes — it just returns `undefined` instead of the source's value.

use crate::aim::node as aim;

use super::code::{CatchBlock, TryBlock};
use super::ic_slot;
use super::id_table::{IdPatch, IdRef};
use super::isa;
use super::lexscope::{self, LexModel};
use super::literal::{LiteralArray, LiteralValue};
use super::lower::{LowerReport, ACC_PUBLIC, ACC_STATIC};
use super::mangle::{self, StaticItem};
use super::writer::{SkeletonCode, SkeletonMethod};

/// Registers the producer reserves in front of a method's source parameters.
///
/// Measured on every checked-in `modules.abc`: `num_args = source_params + 3`. See the module
/// docs; this is not a format rule, it is what `es2abc` emits for a module-level function.
pub(crate) const FRAME_ARGS: u32 = 3;

/// The opcode byte of `returnundefined`, for the fallback body a frame too large cannot hold.
pub(in crate::aim::backend::abc::body) const RETURN_UNDEFINED: u8 = 0x65;

/// Highest register number an 8-bit operand can name.
pub(in crate::aim::backend::abc::body) const MAX_REGISTER: u32 = 0xFF;

/// Highest register number a 4-bit operand can name (`op_v1_4_v2_4`, `op_imm1_4_imm2_4`).
pub(in crate::aim::backend::abc::body) const MAX_REGISTER_4: u32 = 0xF;

/// `op_none`: no operands.
pub(in crate::aim::backend::abc::body) const OP_NONE: &str = "op_none";

/// `util::Helpers::MAX_INT8` (`util/helpers.h:212`): the widest index the `op_imm_8`
/// forms of `ldexternalmodulevar` / `ldlocalmodulevar` / `stmodulevar` take before the
/// `wide.` prefixed one is used (`compiler/core/pandagen.cpp:1893-1940`).
pub(in crate::aim::backend::abc::body) const MAX_INT8: u32 = 127;
/// `op_imm_8`: one 8-bit immediate (`neg 0x0`, the inline-cache slot the instruction carries).
pub(in crate::aim::backend::abc::body) const OP_IMM_8: &str = "op_imm_8";
/// `pref_op_v_8`: a prefixed instruction with one 8-bit register
/// (`callruntime.supercallforwardallargs v5`,
/// `PandaGen::SuperCallForwardAllArgs`, `compiler/core/pandagen.cpp:1488-1491`).
pub(in crate::aim::backend::abc::body) const OP_PREF_V_8: &str = "pref_op_v_8";
/// `op_imm_32`: one 32-bit immediate.
pub(in crate::aim::backend::abc::body) const OP_IMM_32: &str = "op_imm_32";
/// `pref_op_imm_8`: a prefixed instruction with an 8-bit immediate (`callruntime.istrue 0x0`).
pub(in crate::aim::backend::abc::body) const OP_PREF_IMM_8: &str = "pref_op_imm_8";

/// `fldai`'s encoding (`isa_table.rs:160`: primary `0x63`, one 64-bit immediate).
pub(in crate::aim::backend::abc::body) const OP_IMM_64: &str = "op_imm_64";
/// `op_imm_8_v_8`: an 8-bit immediate then an 8-bit register (`add2 0x0, v5`).
pub(in crate::aim::backend::abc::body) const OP_IMM_8_V_8: &str = "op_imm_8_v_8";
/// `op_v_8`: one 8-bit register.
pub(in crate::aim::backend::abc::body) const OP_V_8: &str = "op_v_8";
/// `op_v1_4_v2_4`: two 4-bit registers sharing a byte.
pub(in crate::aim::backend::abc::body) const OP_V1_4_V2_4: &str = "op_v1_4_v2_4";
/// `op_v1_8_v2_8`: two 8-bit registers.
pub(in crate::aim::backend::abc::body) const OP_V1_8_V2_8: &str = "op_v1_8_v2_8";
/// `op_v1_8_v2_8_v3_8_v4_8`: `definegettersetterbyvalue` — the object, the property key and
/// the getter/setter registers (`PandaGen::DefineGetterSetterByValue`,
/// `compiler/core/pandagen.cpp:1696-1701`).
pub(in crate::aim::backend::abc::body) const OP_V1_8_V2_8_V3_8_V4_8: &str =
    "op_v1_8_v2_8_v3_8_v4_8";
/// `op_id_16`: one 16-bit entity-id operand (`lda.str <string_id>`).
pub(in crate::aim::backend::abc::body) const OP_ID_16: &str = "op_id_16";
/// `pref_op_none`: a prefixed instruction with no operands (`throw` = `fe 00`).
pub(in crate::aim::backend::abc::body) const OP_PREF_NONE: &str = "pref_op_none";
/// `op_imm_8_id_16`: an 8-bit immediate then a 16-bit entity id (`newlexenvwithname 0x1, 0x2a`).
pub(in crate::aim::backend::abc::body) const OP_IMM_8_ID_16: &str = "op_imm_8_id_16";
/// `pref_op_imm_16`: a prefixed instruction with a 16-bit immediate (`wide.newlexenv`).
pub(in crate::aim::backend::abc::body) const OP_PREF_IMM_16: &str = "pref_op_imm_16";
/// `pref_op_imm_16_id_16`: `wide.newlexenvwithname`.
pub(in crate::aim::backend::abc::body) const OP_PREF_IMM_16_ID_16: &str = "pref_op_imm_16_id_16";
/// `pref_op_id_16`: one 16-bit entity id behind a prefix
/// (`throw.undefinedifholewithname "<name>"`).
pub(in crate::aim::backend::abc::body) const OP_PREF_ID_16: &str = "pref_op_id_16";
/// `pref_op_imm_8_v1_8_v2_8`: an inline-cache slot and two registers behind a prefix, which is
/// `callruntime.definefieldbyvalue <ic-slot>, v<property>, v<object>`
/// (`PandaGen::DefineFieldByValue`, `compiler/core/pandagen.cpp:654-657`; `isa_table.rs:288`).
pub(in crate::aim::backend::abc::body) const OP_PREF_IMM_8_V1_8_V2_8: &str =
    "pref_op_imm_8_v1_8_v2_8";
/// `op_imm_8_v1_8_v2_8`: an 8-bit immediate then two registers (`callargs2 0x0, v5, v6`).
pub(in crate::aim::backend::abc::body) const OP_IMM_8_V1_8_V2_8: &str = "op_imm_8_v1_8_v2_8";
/// `op_imm_8_v1_8_v2_8_v3_8`: `callargs3`.
pub(in crate::aim::backend::abc::body) const OP_IMM_8_V1_8_V2_8_V3_8: &str =
    "op_imm_8_v1_8_v2_8_v3_8";
/// `op_imm_8_id_16_v_8`: an 8-bit immediate, a 16-bit entity id, then one register.
///
/// Two instructions share it: `stobjbyname 0x0, <string_id>, v5` and
/// `callthis0withname 0x0, <string_id>, v5`.
pub(in crate::aim::backend::abc::body) const OP_IMM_8_ID_16_V_8: &str = "op_imm_8_id_16_v_8";
/// `op_imm_8_id_16_v1_8_v2_8`: `callthis1withname`.
pub(in crate::aim::backend::abc::body) const OP_IMM_8_ID_16_V1_8_V2_8: &str =
    "op_imm_8_id_16_v1_8_v2_8";
/// `op_imm_8_id_16_v1_8_v2_8_v3_8`: `callthis2withname`.
pub(in crate::aim::backend::abc::body) const OP_IMM_8_ID_16_V1_8_V2_8_V3_8: &str =
    "op_imm_8_id_16_v1_8_v2_8_v3_8";
/// `op_imm_8_id_16_v1_8_v2_8_v3_8_v4_8`: `callthis3withname`.
pub(in crate::aim::backend::abc::body) const OP_IMM_8_ID_16_V1_8_V2_8_V3_8_V4_8: &str =
    "op_imm_8_id_16_v1_8_v2_8_v3_8_v4_8";
/// `op_imm1_8_imm2_8_v_8`: `callrange` / `callthisrange`, whose second immediate is the
/// number of argument registers.
pub(in crate::aim::backend::abc::body) const OP_IMM1_8_IMM2_8_V_8: &str = "op_imm1_8_imm2_8_v_8";
/// `op_imm1_8_imm2_8_id_16_v_8`: `callthisrangewithname`.
pub(in crate::aim::backend::abc::body) const OP_IMM1_8_IMM2_8_ID_16_V_8: &str =
    "op_imm1_8_imm2_8_id_16_v_8";
/// `op_imm1_8_v_8_imm2_16`: `stownbyindex <ic-slot>, v<object>, <index>`
/// (`PandaGen::StOwnByIndex`, `compiler/core/pandagen.cpp:677-684`).
pub(in crate::aim::backend::abc::body) const OP_IMM1_8_V_8_IMM2_16: &str = "op_imm1_8_v_8_imm2_16";
/// `op_imm1_8_id_16_imm2_8`: `definefunc` / `definemethod` — an inline-cache slot, the method
/// item's id and `FormalParamsLength()` (`pandagen.cpp:1516-1529`).
pub(in crate::aim::backend::abc::body) const OP_IMM1_8_ID_16_IMM2_8: &str =
    "op_imm1_8_id_16_imm2_8";
/// `op_imm1_8_id1_16_id2_16_imm2_16_v_8`: `defineclasswithbuffer` — an inline-cache slot, the
/// constructor's method id, the class buffer's literal-array id, the formal parameter count and
/// the base-class register (`pandagen.cpp:1865-1875`).
pub(in crate::aim::backend::abc::body) const OP_IMM1_8_ID1_16_ID2_16_IMM2_16_V_8: &str =
    "op_imm1_8_id1_16_id2_16_imm2_16_v_8";

/// `util::Helpers::MAX_INT8` (`es2panda/util/helpers.h:204`): the widest count the 8-bit
/// encoding of `newlexenv*` can carry. Above it `NewLexEnv`/`NewLexEnvWithScopeInfo` switch
/// to the `wide.` encoding (`compiler/core/pandagen.cpp:2063-2066`, `:2078-2080`).
pub(in crate::aim::backend::abc::body) const MAX_INT8_COUNT: u32 = i8::MAX as u32;

mod degrade;
mod encode;
mod frame;
mod ic_cursor;
mod literal;
// The test-only oracle of P3 (`aim::pass::enum_members`): the value the back end derives
// from an initializer, so the pass's settled `value` can be held to it over the corpus.
#[cfg(test)]
pub(crate) use literal::enum_member_values;
mod scope;
mod walker;

#[cfg(test)]
mod tests;

pub(in crate::aim::backend::abc::body) use self::degrade::*;
pub(in crate::aim::backend::abc::body) use self::encode::*;
pub(in crate::aim::backend::abc::body) use self::frame::*;
pub(in crate::aim::backend::abc::body) use self::ic_cursor::*;
pub(in crate::aim::backend::abc::body) use self::literal::*;
pub(in crate::aim::backend::abc::body) use self::scope::*;
pub(in crate::aim::backend::abc::body) use self::walker::*;
#[cfg(test)]
pub(crate) use frame::closure_body;
pub(crate) use frame::closure_body_at;
pub(crate) use frame::degraded_body_with_env;
pub(crate) use frame::enum_body;
#[cfg(test)]
pub(crate) use frame::generated_label;
pub(crate) use frame::implicit_constructor_body;
pub(crate) use frame::method_body_in_class;
pub(crate) use frame::module_decorator_variables;
pub(crate) use frame::module_entry_body;
pub(crate) use frame::namespace_body;
pub(crate) use frame::scope_info_literal;
pub(crate) use frame::static_initializer_body;
pub(crate) use frame::BodyContext;
pub(crate) use frame::ClosureSource;
pub(crate) use frame::DegradedBodySource;
pub(crate) use frame::EnclosingFrame;
pub(crate) use frame::Header;
pub(crate) use literal::cook_template;
pub(crate) use literal::formal_params_length;
pub(crate) use literal::regexp_parts;
