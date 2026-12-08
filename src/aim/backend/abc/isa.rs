//! The ISA side of the Code region: opcode lookup, operand decoding, encoding and a
//! disassembler.
//!
//! The table itself is generated from `abc-format/isa/isa.yaml` and lives in
//! [`super::isa_table`]. This module owns the three rules that table implies:
//!
//! * **Opcode id.** A plain instruction is one byte, `0x00..=0xE1`. Four values are
//!   prefixes (`0xFB` callruntime, `0xFC` deprecated, `0xFD` wide, `0xFE` throw) and take a
//!   second, per-prefix opcode byte. `0xE2..=0xFA` and `0xFF` are reserved: no instruction
//!   may decode from them, and `aim2abc` must never emit them.
//! * **Operand packing.** 4-bit fields share a byte, low nibble first; 8-bit fields are one
//!   byte; 16/32/64-bit fields are little-endian. Bit offsets in the table already count
//!   from the first opcode byte, so prefixed instructions start their payload at bit 16.
//! * **Jump offsets are signed and relative to the jump itself.** The immediate is
//!   sign-extended from its field width and added to the instruction's own byte offset
//!   (`pc + imm`) to get the target, matching `isa.yaml`'s jump group description
//!   ("offset bytes from the beginning of the current instruction"). Measured on every jump
//!   in 641 real `.abc` files: 4140/4140 targets land on an instruction boundary with
//!   `pc + imm`, only 2945/4140 with `pc + size + imm`; see `AIM2ABC-STAGE2.md` §4.
//!
//! Decoding is the load-bearing direction: the corpus reconciler decodes every instruction
//! stream in every sample and requires the stream to end exactly at `code_size`. A single
//! wrong `size` in the table would desynchronise that walk, so a clean walk is a real test
//! of the table, not of the specimen.

use core::fmt;

use super::isa_table::{
    OpcodeSpec, OperandSpec, FLAG_CONDITIONAL, FLAG_DYNAMIC, FLAG_JUMP, FLAG_RANGE, FLAG_RETURN,
    OPCODES,
};

/// First byte that means "this is a prefix, read a second opcode byte".
pub(crate) const MIN_PREFIX_OPCODE: u8 = 0xFB;
/// First reserved primary byte. `0xE2..=0xFA` is neither a plain opcode nor a prefix.
pub(crate) const RESERVED_PRIMARY_FIRST: u8 = 0xE2;
/// Last reserved primary byte.
pub(crate) const RESERVED_PRIMARY_LAST: u8 = 0xFA;
/// Second byte of a non-prefixed instruction. Not a value any prefix uses.
pub(crate) const NO_SECONDARY: u8 = 0xFF;
/// `isa.yaml`'s `isa_information.last_opcode_idx`: the highest plain opcode index.
pub(crate) const LAST_PLAIN_OPCODE: u8 = 0xE1;

/// Every encoding, `(primary, secondary)` ascending.
pub(crate) fn opcodes() -> &'static [OpcodeSpec] {
    &OPCODES
}

fn key(primary: u8, secondary: u8) -> u16 {
    (u16::from(primary) << 8) | u16::from(secondary)
}

/// Table index for one encoding, or `None` when the pair is not an instruction.
pub(crate) fn lookup(primary: u8, secondary: u8) -> Option<u16> {
    let want = key(primary, secondary);
    OPCODES
        .binary_search_by_key(&want, |spec| key(spec.primary, spec.secondary))
        .ok()
        .map(|index| index as u16)
}

/// The spec for a table index.
pub(crate) fn spec(index: u16) -> &'static OpcodeSpec {
    &OPCODES[index as usize]
}

/// True when `primary` is one of the four prefix bytes.
pub(crate) fn is_prefix(primary: u8) -> bool {
    primary >= MIN_PREFIX_OPCODE && primary != NO_SECONDARY
}

/// True when `primary` is in the reserved hole `0xDD..=0xFA` (or `0xFF`).
pub(crate) fn is_reserved(primary: u8) -> bool {
    (RESERVED_PRIMARY_FIRST..=RESERVED_PRIMARY_LAST).contains(&primary) || primary == NO_SECONDARY
}

/// A decode failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// The stream ended inside an instruction.
    Truncated { pc: usize, need: usize },
    /// The opcode bytes name no instruction ([`lookup`] said no).
    UnknownOpcode {
        pc: usize,
        primary: u8,
        secondary: u8,
    },
    /// The table entry itself is impossible: a field wider than the instruction.
    BadField {
        pc: usize,
        bits: u8,
        bit: u16,
        size: u8,
    },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated { pc, need } => {
                write!(f, "truncated instruction at pc {pc}: needs {need} bytes")
            }
            DecodeError::UnknownOpcode {
                pc,
                primary,
                secondary,
            } => {
                if *primary >= MIN_PREFIX_OPCODE && *primary != NO_SECONDARY {
                    write!(
                        f,
                        "unknown opcode at pc {pc}: {primary:#04x} {secondary:#04x}"
                    )
                } else {
                    write!(f, "unknown opcode at pc {pc}: {primary:#04x}")
                }
            }
            DecodeError::BadField {
                pc,
                bits,
                bit,
                size,
            } => write!(
                f,
                "table error at pc {pc}: {bits}-bit field at bit {bit} does not fit {size} bytes"
            ),
        }
    }
}

impl std::error::Error for DecodeError {}

/// One decoded instruction. `operands` are the raw unsigned field values in table order;
/// sign extension is a *semantic* step done by [`Instruction::signed_imm`], so an
/// encode/decode round trip is bit-exact even for negative immediates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Instruction {
    /// Byte offset of the opcode inside the instruction stream.
    pub(crate) pc: usize,
    /// Index into the generated table.
    pub(crate) opcode: u16,
    pub(crate) operands: Vec<u64>,
}

impl Instruction {
    pub(crate) fn spec(&self) -> &'static OpcodeSpec {
        spec(self.opcode)
    }

    pub(crate) fn mnemonic(&self) -> &'static str {
        self.spec().mnemonic
    }

    pub(crate) fn size(&self) -> usize {
        self.spec().size as usize
    }

    /// Byte offset just past this instruction.
    pub(crate) fn next_pc(&self) -> usize {
        self.pc + self.size()
    }

    pub(crate) fn flags(&self) -> u16 {
        self.spec().flags
    }

    pub(crate) fn is_jump(&self) -> bool {
        self.flags() & FLAG_JUMP != 0
    }

    pub(crate) fn is_conditional(&self) -> bool {
        self.flags() & FLAG_CONDITIONAL != 0
    }

    pub(crate) fn is_return(&self) -> bool {
        self.flags() & FLAG_RETURN != 0
    }

    pub(crate) fn is_range(&self) -> bool {
        self.flags() & FLAG_RANGE != 0
    }

    pub(crate) fn is_dynamic(&self) -> bool {
        self.flags() & FLAG_DYNAMIC != 0
    }

    /// First `imm` operand, sign-extended from its declared width.
    pub(crate) fn signed_imm(&self) -> Option<i64> {
        let (index, operand) = self
            .spec()
            .operands
            .iter()
            .enumerate()
            .find(|(_, op)| op.name.starts_with("imm"))?;
        let value = *self.operands.get(index)?;
        Some(sign_extend(value, operand.bits))
    }

    /// Byte offset a jump instruction transfers control to: `pc + imm`.
    pub(crate) fn jump_target(&self) -> Option<i64> {
        if !self.is_jump() {
            return None;
        }
        self.signed_imm().map(|imm| self.pc as i64 + imm)
    }

    /// Re-encode this instruction.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        encode(self.opcode, &self.operands)
    }

    /// `mnemonic op=0x…, op=0x…`; jumps also show `-> target`.
    pub(crate) fn format(&self) -> String {
        let mut text = String::from(self.mnemonic());
        let spec = self.spec();
        for (index, op) in spec.operands.iter().enumerate() {
            if let Some(value) = self.operands.get(index) {
                if index == 0 {
                    text.push(' ');
                } else {
                    text.push_str(", ");
                }
                match op.name {
                    "v" | "v1" | "v2" | "v3" | "v4" => {
                        text.push_str(&format!("v{}", value));
                    }
                    name => {
                        text.push_str(&format!("{name}=0x{value:x}"));
                    }
                }
            }
        }
        if let Some(target) = self.jump_target() {
            text.push_str(&format!(" -> 0x{target:x}"));
        }
        text
    }
}

fn sign_extend(value: u64, bits: u8) -> i64 {
    debug_assert!(bits > 0 && bits <= 64);
    if bits >= 64 {
        return value as i64;
    }
    let shift = 64 - u32::from(bits);
    ((value << shift) as i64) >> shift
}

fn field_bits_ok(op: &OperandSpec, size: u8) -> bool {
    matches!(op.bits, 4 | 8 | 16 | 32 | 64)
        && usize::from(op.bit) + usize::from(op.bits) <= usize::from(size) * 8
}

fn read_field(bytes: &[u8], base: usize, op: &OperandSpec, size: u8) -> Result<u64, DecodeError> {
    if !field_bits_ok(op, size) {
        return Err(DecodeError::BadField {
            pc: base,
            bits: op.bits,
            bit: op.bit,
            size,
        });
    }
    let first = base + usize::from(op.bit) / 8;
    match op.bits {
        4 => {
            let byte = *bytes.get(first).ok_or(DecodeError::Truncated {
                pc: base,
                need: usize::from(size),
            })?;
            Ok(u64::from((byte >> (op.bit % 8)) & 0x0F))
        }
        8 => {
            let byte = *bytes.get(first).ok_or(DecodeError::Truncated {
                pc: base,
                need: usize::from(size),
            })?;
            Ok(u64::from(byte))
        }
        bits => {
            let width = usize::from(bits) / 8;
            let slice = bytes
                .get(first..first + width)
                .ok_or(DecodeError::Truncated {
                    pc: base,
                    need: usize::from(size),
                })?;
            let mut value = 0u64;
            for (i, byte) in slice.iter().enumerate() {
                value |= u64::from(*byte) << (8 * i);
            }
            Ok(value)
        }
    }
}

/// Decode the instruction that starts at byte `pc`.
pub(crate) fn decode_one(bytes: &[u8], pc: usize) -> Result<Instruction, DecodeError> {
    let primary = *bytes
        .get(pc)
        .ok_or(DecodeError::Truncated { pc, need: 1 })?;
    let secondary = if is_prefix(primary) {
        *bytes
            .get(pc + 1)
            .ok_or(DecodeError::Truncated { pc, need: 2 })?
    } else {
        NO_SECONDARY
    };
    let opcode = lookup(primary, secondary).ok_or(DecodeError::UnknownOpcode {
        pc,
        primary,
        secondary,
    })?;
    let spec = spec(opcode);
    let size = spec.size;
    let end = pc + usize::from(size);
    if end > bytes.len() {
        return Err(DecodeError::Truncated {
            pc,
            need: usize::from(size),
        });
    }
    let mut operands = Vec::with_capacity(spec.operands.len());
    for op in spec.operands {
        operands.push(read_field(bytes, pc, op, size)?);
    }
    Ok(Instruction {
        pc,
        opcode,
        operands,
    })
}

/// Decode a whole instruction stream. The walk must land exactly on the end.
pub(crate) fn decode_stream(bytes: &[u8]) -> Result<Vec<Instruction>, DecodeError> {
    let mut out = Vec::new();
    let mut pc = 0usize;
    while pc < bytes.len() {
        let instruction = decode_one(bytes, pc)?;
        pc = instruction.next_pc();
        out.push(instruction);
    }
    if pc != bytes.len() {
        // `decode_one` already refuses to step past the end, so this is unreachable unless
        // a size in the table is zero.
        return Err(DecodeError::Truncated {
            pc: bytes.len(),
            need: 1,
        });
    }
    Ok(out)
}

/// Disassemble a stream, one line per instruction.
pub(crate) fn disassemble(bytes: &[u8]) -> Result<Vec<String>, DecodeError> {
    Ok(decode_stream(bytes)?
        .iter()
        .map(|instruction| format!("{:04x}: {}", instruction.pc, instruction.format()))
        .collect())
}

/// An encode failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EncodeError {
    /// Table index beyond `OPCODES`.
    UnknownOpcode(u16),
    /// Operand count does not match the spec.
    OperandCount {
        expected: usize,
        got: usize,
        mnemonic: &'static str,
    },
    /// Operand value does not fit its field.
    OperandWidth {
        name: &'static str,
        bits: u8,
        value: u64,
    },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::UnknownOpcode(index) => write!(f, "unknown opcode index {index}"),
            EncodeError::OperandCount {
                expected,
                got,
                mnemonic,
            } => write!(f, "{mnemonic} takes {expected} operands, {got} given"),
            EncodeError::OperandWidth { name, bits, value } => {
                write!(f, "operand {name}={value:#x} does not fit {bits} bits")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

fn write_field(out: &mut [u8], spec: &OperandSpec, value: u64) -> Result<(), EncodeError> {
    // An immediate field is signed: `ldai -1` arrives as the two's-complement u64
    // (`0xFFFF_FFFF_FFFF_FFFF`) and must fit the field's signed range, not its unsigned one
    // (`isa.yaml` `imm` operands; the reference writes the low `bits` bits verbatim).
    let signed = value as i64;
    let fits = spec.bits >= 64
        || value < (1u64 << spec.bits)
        || (signed < 0 && signed >= -(1i64 << (spec.bits - 1)));
    if !fits {
        return Err(EncodeError::OperandWidth {
            name: spec.name,
            bits: spec.bits,
            value,
        });
    }
    let first = usize::from(spec.bit) / 8;
    match spec.bits {
        4 => out[first] |= ((value as u8) & 0x0F) << (spec.bit % 8),
        8 => out[first] = value as u8,
        bits => {
            let width = usize::from(bits) / 8;
            for i in 0..width {
                out[first + i] = ((value >> (8 * i)) & 0xFF) as u8;
            }
        }
    }
    Ok(())
}

/// Encode one instruction from a table index and raw operand values.
pub(crate) fn encode(opcode: u16, operands: &[u64]) -> Result<Vec<u8>, EncodeError> {
    let spec = OPCODES
        .get(opcode as usize)
        .ok_or(EncodeError::UnknownOpcode(opcode))?;
    if operands.len() != spec.operands.len() {
        return Err(EncodeError::OperandCount {
            expected: spec.operands.len(),
            got: operands.len(),
            mnemonic: spec.mnemonic,
        });
    }
    let mut out = vec![0u8; spec.size as usize];
    out[0] = spec.primary;
    if spec.secondary != NO_SECONDARY {
        out[1] = spec.secondary;
    }
    for (op, &value) in spec.operands.iter().zip(operands) {
        write_field(&mut out, op, value)?;
    }
    Ok(out)
}

/// Table index of the first encoding with this mnemonic, for the writer's convenience.
pub(crate) fn index_of(mnemonic: &str) -> Option<u16> {
    OPCODES
        .iter()
        .position(|spec| spec.mnemonic == mnemonic)
        .map(|index| index as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mnemonics the Code region must be able to emit and read back. Two requested names
    /// do not exist in `isa.yaml` 13.0.1.0 and are corrected here (see the stage-2 report):
    /// `newobj` → `newobjrange` / `newobjapply`, `callarg2..4` → `callargs2` / `callargs3`.
    const REQUIRED: &[&str] = &[
        "ldai",
        "lda",
        "sta",
        "mov",
        "return",
        "returnundefined",
        "callarg1",
        "callargs2",
        "callargs3",
        "callthis0",
        "callthis1",
        "callthis2",
        "callthis3",
        "callthisrange",
        "newobjrange",
        "newobjapply",
        "jeqz",
        "jmp",
        "ldobjbyname",
        "stobjbyname",
    ];

    #[test]
    fn the_table_has_332_sorted_unique_encodings() {
        assert_eq!(OPCODES.len(), 332);
        for pair in OPCODES.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            assert!(
                key(a.primary, a.secondary) < key(b.primary, b.secondary),
                "table not sorted at {} -> {}",
                a.enum_name,
                b.enum_name
            );
        }
    }

    #[test]
    fn prefix_and_secondary_bytes_agree() {
        let mut prefixes = [0usize; 5];
        for spec in OPCODES.iter() {
            if spec.primary >= MIN_PREFIX_OPCODE && spec.primary != NO_SECONDARY {
                assert_ne!(spec.secondary, NO_SECONDARY, "{}", spec.enum_name);
                assert!(
                    spec.size >= 2,
                    "{} has a prefix but no room for the second byte",
                    spec.enum_name
                );
                prefixes[(spec.primary - MIN_PREFIX_OPCODE) as usize] += 1;
            } else {
                assert_eq!(
                    spec.secondary, NO_SECONDARY,
                    "{} is plain but carries a secondary byte",
                    spec.enum_name
                );
            }
        }
        // Type-checked against `isa.yaml` 24.0.0.0 `isa_information`: 28 callruntime, 47
        // deprecated, 21 wide (`last_wide_prefixed_opcode_idx: 0x14`), 10 throw.
        assert_eq!(prefixes, [28, 47, 21, 10, 0]);
    }

    #[test]
    fn every_size_matches_its_operand_payload() {
        for spec in OPCODES.iter() {
            let opcode_bytes = if spec.secondary == NO_SECONDARY { 1 } else { 2 };
            // Operand bit offsets already include the opcode byte(s), so subtract them
            // before rounding the payload up to whole bytes.
            let last_bit = spec
                .operands
                .iter()
                .map(|op| usize::from(op.bit) + usize::from(op.bits))
                .max()
                .unwrap_or(0);
            let payload_bits = last_bit.saturating_sub(opcode_bytes * 8);
            let expected = opcode_bytes + payload_bits.div_ceil(8);
            assert_eq!(
                usize::from(spec.size),
                expected,
                "{} ({}) size is wrong",
                spec.enum_name,
                spec.format
            );
            for op in spec.operands {
                assert!(
                    field_bits_ok(op, spec.size),
                    "{} field out of range",
                    spec.enum_name
                );
            }
        }
    }

    #[test]
    fn the_plain_opcode_space_has_no_holes() {
        let mut seen = [false; 256];
        for spec in OPCODES.iter() {
            if spec.secondary == NO_SECONDARY {
                assert!(u16::from(spec.primary) <= u16::from(LAST_PLAIN_OPCODE));
                assert!(
                    !seen[usize::from(spec.primary)],
                    "{:#04x} twice",
                    spec.primary
                );
                seen[usize::from(spec.primary)] = true;
            }
        }
        let count = seen.iter().filter(|seen| **seen).count();
        assert_eq!(count, usize::from(LAST_PLAIN_OPCODE) + 1);
        for primary in 0u8..=LAST_PLAIN_OPCODE {
            assert!(
                seen[usize::from(primary)],
                "plain opcode {primary:#04x} missing"
            );
        }
    }

    #[test]
    fn the_required_mnemonics_exist() {
        for mnemonic in REQUIRED {
            assert!(
                index_of(mnemonic).is_some(),
                "{mnemonic} is not in the ISA table"
            );
        }
    }

    #[test]
    fn lookup_rejects_the_reserved_bytes() {
        for primary in RESERVED_PRIMARY_FIRST..=RESERVED_PRIMARY_LAST {
            assert!(is_reserved(primary), "{primary:#04x}");
            assert_eq!(lookup(primary, NO_SECONDARY), None, "{primary:#04x}");
        }
        assert!(is_reserved(0xFF));
        assert_eq!(lookup(0xFF, NO_SECONDARY), None);
    }

    #[test]
    fn decodes_a_hand_checked_prologue() {
        // `44 60 44 71 60 00 61 05 64` from a real constructor (hello-native modules.abc):
        // mov v0, v6 / mov v1, v7 / lda v0 / sta v5 / return.
        let stream = [0x44u8, 0x60, 0x44, 0x71, 0x60, 0x00, 0x61, 0x05, 0x64];
        let decoded = decode_stream(&stream).unwrap();
        let text: Vec<String> = decoded.iter().map(Instruction::format).collect();
        assert_eq!(
            text,
            vec![
                "mov v0, v6".to_string(),
                "mov v1, v7".to_string(),
                "lda v0".to_string(),
                "sta v5".to_string(),
                "return".to_string(),
            ]
        );
        assert_eq!(decoded[0].pc, 0);
        assert_eq!(decoded[1].pc, 2);
        assert_eq!(decoded[4].next_pc(), stream.len());
    }

    #[test]
    fn decodes_prefixed_instructions() {
        // callruntime.supercallforwardallargs v5, throw.ifsupernotcorrectcall imm 1,
        // wide.newlexenv imm16 1 -- the three prefix bytes real constructors use.
        let stream = [0xFBu8, 0x19, 0x05, 0xFE, 0x07, 0x01, 0xFD, 0x02, 0x01, 0x00];
        let decoded = decode_stream(&stream).unwrap();
        assert_eq!(decoded[0].mnemonic(), "callruntime.supercallforwardallargs");
        assert_eq!(decoded[0].operands, vec![5]);
        assert_eq!(decoded[0].size(), 3);
        assert_eq!(decoded[1].mnemonic(), "throw.ifsupernotcorrectcall");
        assert_eq!(decoded[1].operands, vec![1]);
        assert_eq!(decoded[1].pc, 3);
        assert_eq!(decoded[2].mnemonic(), "wide.newlexenv");
        assert_eq!(decoded[2].operands, vec![1]);
        assert_eq!(decoded[2].pc, 6);
        assert_eq!(decoded[2].next_pc(), stream.len());
    }

    #[test]
    fn immediate_sign_and_jump_targets() {
        // The jump offset is relative to the jump itself: jmp -2 at pc 2 targets 0.
        let decoded = decode_stream(&[0x60u8, 0x00, 0x4d, 0xfe]).unwrap();
        assert!(decoded[1].is_jump());
        assert_eq!(decoded[1].pc, 2);
        assert_eq!(decoded[1].signed_imm(), Some(-2));
        assert_eq!(decoded[1].jump_target(), Some(0));
        // jeqz +4 at pc 0 targets pc 4, which is the second `lda`.
        let decoded = decode_stream(&[0x4fu8, 0x04, 0x60, 0x01, 0x60, 0x02]).unwrap();
        assert_eq!(decoded[0].mnemonic(), "jeqz");
        assert!(decoded[0].is_conditional());
        assert_eq!(decoded[0].jump_target(), Some(4));
        assert_eq!(decoded[2].pc, 4);
        // `return` is not a jump but is flagged as a return.
        let decoded = decode_stream(&[0x64u8]).unwrap();
        assert!(decoded[0].is_return());
        assert_eq!(decoded[0].jump_target(), None);
    }

    #[test]
    fn every_encoding_survives_encode_then_decode() {
        for (index, spec) in OPCODES.iter().enumerate() {
            // Give every field its maximum value so the width checks exercise both ends.
            let operands: Vec<u64> = spec
                .operands
                .iter()
                .map(|op| {
                    if op.bits >= 64 {
                        0x0123_4567_89AB_CDEF
                    } else {
                        (1u64 << op.bits) - 1
                    }
                })
                .collect();
            let bytes = encode(index as u16, &operands).unwrap();
            assert_eq!(bytes.len(), usize::from(spec.size), "{}", spec.enum_name);
            assert_eq!(bytes[0], spec.primary, "{}", spec.enum_name);
            let decoded = decode_stream(&bytes).unwrap();
            assert_eq!(decoded.len(), 1, "{}", spec.enum_name);
            assert_eq!(decoded[0].opcode, index as u16, "{}", spec.enum_name);
            assert_eq!(decoded[0].operands, operands, "{}", spec.enum_name);
            assert_eq!(decoded[0].encode().unwrap(), bytes, "{}", spec.enum_name);
        }
    }

    #[test]
    fn encode_rejects_wide_operands_and_wrong_arity() {
        let mov = index_of("mov").unwrap();
        let spec = spec(mov);
        assert_eq!(
            spec.operands.len(),
            2,
            "the first `mov` encoding is the 4-bit one"
        );
        let err = encode(mov, &[0x10, 0]).unwrap_err();
        assert_eq!(
            err,
            EncodeError::OperandWidth {
                name: "v",
                bits: 4,
                value: 0x10
            }
        );
        assert_eq!(
            encode(mov, &[1]).unwrap_err(),
            EncodeError::OperandCount {
                expected: 2,
                got: 1,
                mnemonic: "mov"
            }
        );
    }

    #[test]
    fn refuses_truncated_and_unknown_streams() {
        assert_eq!(
            decode_stream(&[0x62u8, 0x01]).unwrap_err(),
            DecodeError::Truncated { pc: 0, need: 5 }
        );
        // A prefix at the very end has no second byte.
        assert_eq!(
            decode_stream(&[0xFBu8]).unwrap_err(),
            DecodeError::Truncated { pc: 0, need: 2 }
        );
        // 0xE2 is the first reserved primary byte: 0xDD..=0xE1 are the  calls.
        assert_eq!(
            decode_stream(&[0xE2u8]).unwrap_err(),
            DecodeError::UnknownOpcode {
                pc: 0,
                primary: 0xE2,
                secondary: NO_SECONDARY
            }
        );
        // callruntime only defines secondaries 0x00..=0x1B.
        assert_eq!(
            decode_stream(&[0xFBu8, 0x1C]).unwrap_err(),
            DecodeError::UnknownOpcode {
                pc: 0,
                primary: 0xFB,
                secondary: 0x1C
            }
        );
    }

    #[test]
    fn disassembly_is_pc_annotated() {
        let lines = disassemble(&[0x60u8, 0x00, 0x64]).unwrap();
        assert_eq!(
            lines,
            vec!["0000: lda v0".to_string(), "0002: return".to_string()]
        );
    }
}
