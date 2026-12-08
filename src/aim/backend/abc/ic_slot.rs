//! The inline-cache slot table: which instructions take a slot, how many slots
//! each occupies, and how the slot number fits the instruction's encoding.
//!
//! **Generated from `isa.yaml`, do not edit by hand.** 134 encodings (of the 332 in
//! [`super::isa_table::OPCODES`]) carry `ic_slot` or `jit_ic_slot`; three sources give
//! every field:
//!
//! * `isa.yaml` `properties:` (`ic_slot` / `jit_ic_slot`, `one_slot` / `two_slot`,
//!   `eight_bit_ic` / `sixteen_bit_ic` / `eight_sixteen_bit_ic`). Groups inherit to
//!   their instructions (`abc-format/isa/isapi.rb:93`: "Instruction instances are
//!   created for every format of every isa.yaml instruction and inherit properties of
//!   its instruction group").
//! * `es2panda/compiler/templates/isa.h.erb:254-305` — `SetIcSlot(IcSizeType slot)`,
//!   the generated body that turns a cursor position into a slot number:
//!   `ret = one_slot ? 1 : 2`, and the 8-bit / 16-bit / 8-or-16 branches reproduced in
//!   [`set_ic_slot`].
//! * `es2panda/compiler/core/regAllocator.cpp:56-65` — `UpdateIcSlot`, which is called
//!   for **every instruction node as it is emitted** (`regAllocator.h:122-130`, `Alloc`
//!   calls `UpdateIcSlot`), so the cursor advances in emission order.
//!
//! The version is **24.0.0.0**, the same one `isa_table.rs` was generated from: 13.0.1.0
//! (the copy in `work/migrate-align/abc-format/isa/isa.yaml`) is a strict subset of it
//! with identical rows on the 129 encodings both have; 24.0.0.0 adds exactly five IC
//! encodings, `callthis0..3withname` and `callthisrangewithname`.

/// One instruction encoding's inline-cache facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IcSlots {
    /// `isa.yaml` mnemonic, e.g. `ldobjbyname`.
    pub(crate) mnemonic: &'static str,
    /// `isa.yaml` format, e.g. `op_imm_8_id_16`.
    pub(crate) format: &'static str,
    /// `one_slot` -> 1, `two_slot` -> 2: what `SetIcSlot` returns as its increment.
    pub(crate) slots: u8,
    /// The group may hold a slot above `0xFF` (`sixteen_bit_ic` / `eight_sixteen_bit_ic`);
    /// this encoding's own `imm` width is [`IcSlots::imm_bits`].
    pub(crate) wide: bool,
    /// The width of this encoding's first `imm` field, 8 or 16.
    pub(crate) imm_bits: u8,
    /// `eight_bit_ic`: `oneByteSlotOnly()` is true, so `ReArrangeIc` assigns these first.
    pub(crate) one_byte: bool,
}

/// All 134 encodings that carry an inline-cache slot, by `(primary, secondary)`.
#[rustfmt::skip]
pub(crate) static IC_SLOTS: [IcSlots; 134] = [
    IcSlots { mnemonic: "callruntime.definefieldbyvalue", format: "pref_op_imm_8_v1_8_v2_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callruntime.definefieldbyindex", format: "pref_op_imm1_8_imm2_32_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "createemptyarray", format: "op_imm_8", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "callruntime.defineprivateproperty", format: "pref_op_imm1_8_imm2_16_imm3_16_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "createarraywithbuffer", format: "op_imm_8_id_16", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "callruntime.callinit", format: "pref_op_imm_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "createobjectwithbuffer", format: "op_imm_8_id_16", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "callruntime.definesendableclass", format: "pref_op_imm1_16_id1_16_id2_16_imm2_16_v_8", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "newobjrange", format: "op_imm1_8_imm2_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "add2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "sub2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "mul2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "div2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "mod2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "eq", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "noteq", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "less", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "lesseq", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "greater", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callruntime.istrue", format: "pref_op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "greatereq", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callruntime.isfalse", format: "pref_op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "shl2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "shr2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "ashr2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "and2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "or2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "xor2", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "exp", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "typeof", format: "op_imm_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "tonumber", format: "op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "tonumeric", format: "op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "neg", format: "op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "not", format: "op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "inc", format: "op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "dec", format: "op_imm_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "isin", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "instanceof", format: "op_imm_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "strictnoteq", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "stricteq", format: "op_imm_8_v_8", slots: 1, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callarg0", format: "op_imm_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callarg1", format: "op_imm_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callargs2", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callargs3", format: "op_imm_8_v1_8_v2_8_v3_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis0", format: "op_imm_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis1", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis2", format: "op_imm_8_v1_8_v2_8_v3_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis3", format: "op_imm_8_v1_8_v2_8_v3_8_v4_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthisrange", format: "op_imm1_8_imm2_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "supercallthisrange", format: "op_imm1_8_imm2_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "definefunc", format: "op_imm1_8_id_16_imm2_8", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "definemethod", format: "op_imm1_8_id_16_imm2_8", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "defineclasswithbuffer", format: "op_imm1_8_id1_16_id2_16_imm2_16_v_8", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldobjbyvalue", format: "op_imm_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stobjbyvalue", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldsuperbyvalue", format: "op_imm_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldobjbyindex", format: "op_imm1_8_imm2_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stobjbyindex", format: "op_imm1_8_v_8_imm2_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "tryldglobalbyname", format: "op_imm_8_id_16", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "trystglobalbyname", format: "op_imm_8_id_16", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldglobalvar", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldobjbyname", format: "op_imm_8_id_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stobjbyname", format: "op_imm_8_id_16_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldsuperbyname", format: "op_imm_8_id_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stconsttoglobalrecord", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "sttoglobalrecord", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldthisbyname", format: "op_imm_8_id_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stthisbyname", format: "op_imm_8_id_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldthisbyvalue", format: "op_imm_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stthisbyvalue", format: "op_imm_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "getiterator", format: "op_imm_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "closeiterator", format: "op_imm_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "createregexpwithliteral", format: "op_imm1_8_id_16_imm2_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "createregexpwithliteral", format: "op_imm1_16_id_16_imm2_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "callrange", format: "op_imm1_8_imm2_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "definefunc", format: "op_imm1_16_id_16_imm2_8", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "defineclasswithbuffer", format: "op_imm1_16_id1_16_id2_16_imm2_16_v_8", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "gettemplateobject", format: "op_imm_8", slots: 1, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "setobjectwithproto", format: "op_imm_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stownbyvalue", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stownbyindex", format: "op_imm1_8_v_8_imm2_16", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stownbyname", format: "op_imm_8_id_16_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stglobalvar", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "createemptyarray", format: "op_imm_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "createarraywithbuffer", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "createobjectwithbuffer", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "newobjrange", format: "op_imm1_16_imm2_8_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "typeof", format: "op_imm_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldobjbyvalue", format: "op_imm_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stobjbyvalue", format: "op_imm_16_v1_8_v2_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldsuperbyvalue", format: "op_imm_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldobjbyindex", format: "op_imm1_16_imm2_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stobjbyindex", format: "op_imm1_16_v_8_imm2_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "tryldglobalbyname", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "trystglobalbyname", format: "op_imm_16_id_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbynamewithnameset", format: "op_imm_8_id_16_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "ldobjbyname", format: "op_imm_16_id_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stobjbyname", format: "op_imm_16_id_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldsuperbyname", format: "op_imm_16_id_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldthisbyname", format: "op_imm_16_id_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stthisbyname", format: "op_imm_16_id_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "ldthisbyvalue", format: "op_imm_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stthisbyvalue", format: "op_imm_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbyvaluewithnameset", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "getiterator", format: "op_imm_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "closeiterator", format: "op_imm_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "newobjapply", format: "op_imm_8_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "newobjapply", format: "op_imm_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "supercallspread", format: "op_imm_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "apply", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "supercallarrowrange", format: "op_imm1_8_imm2_8_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "definemethod", format: "op_imm1_16_id_16_imm2_8", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "gettemplateobject", format: "op_imm_16", slots: 1, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "setobjectwithproto", format: "op_imm_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbyvalue", format: "op_imm_16_v1_8_v2_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stsuperbyvalue", format: "op_imm_8_v1_8_v2_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stsuperbyvalue", format: "op_imm_16_v1_8_v2_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbyindex", format: "op_imm1_16_v_8_imm2_16", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbyname", format: "op_imm_16_id_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stsuperbyname", format: "op_imm_8_id_16_v_8", slots: 2, wide: true, imm_bits: 8, one_byte: false },
    IcSlots { mnemonic: "stsuperbyname", format: "op_imm_16_id_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbyvaluewithnameset", format: "op_imm_16_v1_8_v2_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "stownbynamewithnameset", format: "op_imm_16_id_16_v_8", slots: 2, wide: true, imm_bits: 16, one_byte: false },
    IcSlots { mnemonic: "getasynciterator", format: "op_imm_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "ldprivateproperty", format: "op_imm1_8_imm2_16_imm3_16", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "stprivateproperty", format: "op_imm1_8_imm2_16_imm3_16_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "testin", format: "op_imm1_8_imm2_16_imm3_16", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "definefieldbyname", format: "op_imm_8_id_16_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "definepropertybyname", format: "op_imm_8_id_16_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis0withname", format: "op_imm_8_id_16_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis1withname", format: "op_imm_8_id_16_v1_8_v2_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis2withname", format: "op_imm_8_id_16_v1_8_v2_8_v3_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthis3withname", format: "op_imm_8_id_16_v1_8_v2_8_v3_8_v4_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
    IcSlots { mnemonic: "callthisrangewithname", format: "op_imm1_8_imm2_8_id_16_v_8", slots: 2, wide: false, imm_bits: 8, one_byte: true },
];

/// The IC facts of one encoding, or `None` when it takes no slot.
pub(crate) fn spec(mnemonic: &str, format: &str) -> Option<IcSlots> {
    IC_SLOTS
        .iter()
        .copied()
        .find(|spec| spec.mnemonic == mnemonic && spec.format == format)
}

/// `invalid` from `isa.h.erb:265`: the marker `SetIcSlot` leaves when it cannot give
/// the instruction a slot. `UpdateIcSlot` turns it into `SetIcOverFlow()`
/// (`regAllocator.cpp:60-63`).
pub(crate) const INVALID: u32 = 0xFF;

/// The low boundary `SetIcSlot` never crosses with an 8-bit slot: when a slot would
/// straddle it, the 8-or-16-bit forms write `0x100` (use the 16-bit encoding) and the
/// 8-bit-only ones write [`INVALID`].
pub(crate) const BOUNDARY: u32 = 0x100;

/// The widest slot a 16-bit field can hold; above it `SetIcSlot` writes [`INVALID`].
pub(crate) const MAX_WIDE: u32 = 0xFFFF;

/// `isa.h.erb:254-305` `SetIcSlot`: the slot number to write and how far the cursor
/// advances, given the cursor position.
///
/// The three upstream branches, verbatim:
///
/// * not `wide` (8-bit only): a slot that does not fit is [`INVALID`] and the cursor
///   drains to `0x100` (`return 0x100 - slot`);
/// * `wide`: under `0xFF` it fits whole or straddles (writing `0x100` and draining to
///   `0x100`), up to `0xFFFF` it fits, above that it is [`INVALID`] and the cursor does
///   not move.
pub(crate) fn set_ic_slot(spec: IcSlots, slot: u32) -> (u32, u32) {
    let increment = u32::from(spec.slots);
    if spec.wide {
        if slot <= INVALID {
            if slot + increment > INVALID {
                return (BOUNDARY, increment + (BOUNDARY - slot));
            }
            return (slot, increment);
        }
        if slot <= MAX_WIDE {
            return (slot, increment);
        }
        return (INVALID, 0);
    }
    if slot <= INVALID {
        if slot + increment > INVALID {
            return (INVALID, BOUNDARY - slot);
        }
        return (slot, increment);
    }
    (INVALID, 0)
}

/// The 16-bit encoding of the same mnemonic, when it has one.
///
/// A slot of `0x100`-and-above must be written into a 16-bit `imm`, and `isa.yaml`
/// spells that as a second encoding of the same instruction under a second opcode
/// (`ldobjbyname`: `op_imm_8_id_16` at `0x42` and `op_imm_16_id_16` at `0x90`).
pub(crate) fn wide_form(mnemonic: &str, format: &str) -> Option<(&'static str, &'static str)> {
    let narrow = spec(mnemonic, format)?;
    if narrow.imm_bits == 16 {
        return None;
    }
    IC_SLOTS
        .iter()
        .find(|spec| spec.mnemonic == mnemonic && spec.imm_bits == 16)
        .map(|spec| (spec.mnemonic, spec.format))
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The table and `isa_table` describe the same encodings: every row is a real opcode, and
    /// the `imm` field it points at is as wide as the row says.
    #[test]
    fn every_row_matches_the_isa_table() {
        for row in &IC_SLOTS {
            let spec = super::super::isa::opcodes()
                .iter()
                .find(|spec| spec.mnemonic == row.mnemonic && spec.format == row.format)
                .unwrap_or_else(|| panic!("{} {} is not an encoding", row.mnemonic, row.format));
            let field = spec
                .operands
                .first()
                .unwrap_or_else(|| panic!("{} {} has no operand", row.mnemonic, row.format));
            assert!(
                field.name.starts_with("imm"),
                "{} {} does not start with an imm operand",
                row.mnemonic,
                row.format
            );
            assert_eq!(field.bits, row.imm_bits, "{} {}", row.mnemonic, row.format);
            assert!((1..=2).contains(&row.slots));
        }
    }

    /// 59 eight-bit-only encodings, 35 eight-bit encodings of instructions that can also use a
    /// 16-bit one, and 40 sixteen-bit encodings: the split `isa.h.erb` branches on.
    #[test]
    fn the_table_holds_the_documented_split() {
        assert_eq!(IC_SLOTS.len(), 134);
        let one_byte = IC_SLOTS.iter().filter(|row| row.one_byte).count();
        let wide_eight = IC_SLOTS
            .iter()
            .filter(|row| row.wide && row.imm_bits == 8)
            .count();
        let wide_sixteen = IC_SLOTS
            .iter()
            .filter(|row| row.wide && row.imm_bits == 16)
            .count();
        assert_eq!((one_byte, wide_eight, wide_sixteen), (59, 35, 40));
        assert_eq!(one_byte + wide_eight + wide_sixteen, IC_SLOTS.len());
    }

    /// `isin` occupies one slot and `instanceof` two (`isa.yaml`: `one_slot` / `two_slot`), and
    /// neither has a 16-bit form, so their slot must stay under `0xFF`.
    #[test]
    fn the_two_slot_takers_carry_one_and_two_slots() {
        let isin = spec("isin", "op_imm_8_v_8").expect("isin takes a slot");
        assert_eq!((isin.slots, isin.wide, isin.one_byte), (1, false, true));
        let instance_of = spec("instanceof", "op_imm_8_v_8").expect("instanceof takes a slot");
        assert_eq!(
            (instance_of.slots, instance_of.wide, instance_of.one_byte),
            (2, false, true)
        );
        // `wide.callthisrangwithname` is `sig: wide.callthisrangwithname imm:u16, string_id, v`
        // with `properties: [range_1, string_id]` -- no `jit_ic_slot`, so the 16-bit form of
        // that one instruction carries no slot at all.
        assert!(spec("wide.callthisrangwithname", "pref_op_imm_16_id_16_v_8").is_none());
    }

    /// `SetIcSlot` at the boundaries the generated body has: fits, straddles, above the
    /// 16-bit ceiling.
    #[test]
    fn set_ic_slot_reproduces_the_generated_body() {
        let eight = IcSlots {
            mnemonic: "isin",
            format: "op_imm_8_v_8",
            slots: 1,
            wide: false,
            imm_bits: 8,
            one_byte: true,
        };
        let two_eight = IcSlots { slots: 2, ..eight };
        let wide = IcSlots {
            wide: true,
            ..eight
        };
        let two_wide = IcSlots {
            wide: true,
            ..two_eight
        };
        // fits: the slot goes in whole and the cursor takes the increment
        assert_eq!(set_ic_slot(eight, 0), (0, 1));
        assert_eq!(set_ic_slot(two_eight, 0xFD), (0xFD, 2));
        assert_eq!(set_ic_slot(two_wide, 0x100), (0x100, 2));
        // 8-bit only, straddling: `invalid`, and the cursor drains to 0x100
        assert_eq!(set_ic_slot(two_eight, 0xFF), (INVALID, 1));
        assert_eq!(set_ic_slot(eight, 0xFF), (INVALID, 1));
        assert_eq!(set_ic_slot(eight, 0x100), (INVALID, 0));
        // wide, straddling: 0x100 is the "use the 16-bit encoding" signal
        assert_eq!(set_ic_slot(two_wide, 0xFF), (BOUNDARY, 3));
        // wide, above the 16-bit ceiling: `invalid`, the cursor does not move
        assert_eq!(set_ic_slot(wide, 0x1_0000), (INVALID, 0));
    }

    /// An 8-bit form that can widen has a 16-bit sibling in the table and that sibling is 16
    /// bits wide; the 8-bit-only ones are their own widest form and have none.
    #[test]
    fn widening_finds_the_second_encoding() {
        let (mnemonic, format) = wide_form("ldobjbyname", "op_imm_8_id_16").expect("sibling");
        assert_eq!((mnemonic, format), ("ldobjbyname", "op_imm_16_id_16"));
        assert_eq!(spec(mnemonic, format).expect("row").imm_bits, 16);
        assert!(wide_form("isin", "op_imm_8_v_8").is_none());
        assert!(wide_form("ldobjbyname", "op_imm_16_id_16").is_none());
        for row in IC_SLOTS.iter().filter(|row| row.wide && row.imm_bits == 8) {
            assert!(
                wide_form(row.mnemonic, row.format).is_some(),
                "{} {}",
                row.mnemonic,
                row.format
            );
        }
    }
}
