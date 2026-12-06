//! The Code region: one `CodeItem` per method body, reached through `MethodTag::CODE`.
//!
//! Layout, measured on 641 real `.abc` files (`AIM2ABC-STAGE2.md` §1):
//!
//! ```text
//! +0   num_vregs     uleb128    registers **excluding** the argument registers
//! +n   num_args      uleb128    argument count, `this` included
//! +n   code_size     uleb128    instruction bytes, exactly `instructions.len()`
//! +n   tries_size    uleb128    try block count
//! +n   instructions  u8[code_size]   bare bytecode, no alignment, no padding
//! +n   try_blocks    TryBlock[tries_size]
//! ```
//!
//! There is **no total-size field**: the item ends after the last try block, so a reader
//! must walk the instruction stream (bytecode is self-delimiting, [`super::isa`]) and then
//! `tries_size` blocks. Every real item is followed by another item at exactly that byte,
//! which is what the corpus check `code_extent` asserts.
//!
//! `TryBlock.start_pc` / `length` are **byte offsets**: `start_pc + length <= code_size` and
//! both land on instruction boundaries in every real try block (measured, §1.4). Catch
//! `type_idx` is the exception class's class-region-index **+1**; `0` means catch-all.

use core::fmt;

use super::isa::{decode_stream, DecodeError, Instruction};
use super::leb128::{read_uleb128, uleb128_len, write_uleb128};
use super::reader::ParseError;

/// `MethodTag::NOTHING` — terminator of a method's tag list.
pub(crate) const METHOD_TAG_NOTHING: u8 = 0x00;
/// `MethodTag::CODE` — payload is a `uint32_t` absolute offset to a [`CodeItem`].
pub(crate) const METHOD_TAG_CODE: u8 = 0x01;
/// `MethodTag::SOURCE_LANG` — payload is one byte.
pub(crate) const METHOD_TAG_SOURCE_LANG: u8 = 0x02;
/// `MethodTag::DEBUG_INFO` — payload is a `uint32_t` offset to an `InstDebugInfo`.
pub(crate) const METHOD_TAG_DEBUG_INFO: u8 = 0x05;
/// `MethodTag::ANNOTATION` — payload is a `uint32_t` offset; may repeat.
pub(crate) const METHOD_TAG_ANNOTATION: u8 = 0x06;

/// One catch block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CatchBlock {
    /// **Encoded** value: class-region-index + 1. `0` is the catch-all entry.
    pub(crate) type_index_plus_one: u32,
    pub(crate) handler_pc: u32,
    pub(crate) code_size: u32,
}

impl CatchBlock {
    /// Build a block from a class-region index; `None` is catch-all.
    pub(crate) fn new(class_index: Option<u32>, handler_pc: u32, code_size: u32) -> CatchBlock {
        CatchBlock {
            type_index_plus_one: class_index.map_or(0, |index| index + 1),
            handler_pc,
            code_size,
        }
    }

    /// Class-region index of the caught type, `None` for catch-all.
    pub(crate) fn class_index(&self) -> Option<u32> {
        if self.type_index_plus_one == 0 {
            None
        } else {
            Some(self.type_index_plus_one - 1)
        }
    }

    pub(crate) fn is_catch_all(&self) -> bool {
        self.type_index_plus_one == 0
    }

    fn size(&self) -> usize {
        uleb128_len(self.type_index_plus_one)
            + uleb128_len(self.handler_pc)
            + uleb128_len(self.code_size)
    }

    fn write(&self, out: &mut Vec<u8>) {
        write_uleb128(out, self.type_index_plus_one);
        write_uleb128(out, self.handler_pc);
        write_uleb128(out, self.code_size);
    }
}

/// One try block: a byte range of instructions and its handlers, in catch order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TryBlock {
    /// First covered instruction, byte offset.
    pub(crate) start_pc: u32,
    /// Covered length in **bytes** (not instruction count).
    pub(crate) length: u32,
    /// Handlers in runtime check order; the catch-all, when present, is last.
    pub(crate) catches: Vec<CatchBlock>,
}

impl TryBlock {
    pub(crate) fn new(start_pc: u32, length: u32, catches: Vec<CatchBlock>) -> TryBlock {
        TryBlock {
            start_pc,
            length,
            catches,
        }
    }

    /// The covered byte range, half-open.
    pub(crate) fn range(&self) -> (u32, u32) {
        (self.start_pc, self.start_pc + self.length)
    }

    fn size(&self) -> usize {
        uleb128_len(self.start_pc)
            + uleb128_len(self.length)
            + uleb128_len(self.catches.len() as u32)
            + self.catches.iter().map(CatchBlock::size).sum::<usize>()
    }

    fn write(&self, out: &mut Vec<u8>) {
        write_uleb128(out, self.start_pc);
        write_uleb128(out, self.length);
        write_uleb128(out, self.catches.len() as u32);
        for catch in &self.catches {
            catch.write(out);
        }
    }
}

/// A method body, decoded from the file or built for one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodeItem {
    pub(crate) num_vregs: u32,
    pub(crate) num_args: u32,
    /// The bytecode, exactly `code_size` bytes long.
    pub(crate) instructions: Vec<u8>,
    pub(crate) tries: Vec<TryBlock>,
}

impl CodeItem {
    pub(crate) fn new(num_vregs: u32, num_args: u32, instructions: Vec<u8>) -> CodeItem {
        CodeItem {
            num_vregs,
            num_args,
            instructions,
            tries: Vec::new(),
        }
    }

    pub(crate) fn with_tries(mut self, tries: Vec<TryBlock>) -> CodeItem {
        self.tries = tries;
        self
    }

    /// `code_size` as it is written: the instruction byte count.
    pub(crate) fn code_size(&self) -> u32 {
        self.instructions.len() as u32
    }

    pub(crate) fn tries_size(&self) -> u32 {
        self.tries.len() as u32
    }

    /// Encoded item length, computed without building the bytes.
    pub(crate) fn size(&self) -> usize {
        uleb128_len(self.num_vregs)
            + uleb128_len(self.num_args)
            + uleb128_len(self.code_size())
            + uleb128_len(self.tries_size())
            + self.instructions.len()
            + self.tries.iter().map(TryBlock::size).sum::<usize>()
    }

    /// Append the item to `out`.
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        write_uleb128(out, self.num_vregs);
        write_uleb128(out, self.num_args);
        write_uleb128(out, self.code_size());
        write_uleb128(out, self.tries_size());
        out.extend_from_slice(&self.instructions);
        for try_block in &self.tries {
            try_block.write(out);
        }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size());
        self.write(&mut out);
        out
    }

    /// Parse the item that starts at `offset`. `end` is the byte just past the last try
    /// block, i.e. where the next item starts.
    pub(crate) fn parse(buf: &[u8], offset: usize) -> Result<ParsedCodeItem, ParseError> {
        let mut pos = offset;
        let num_vregs =
            read_uleb128(buf, &mut pos).map_err(|_| ParseError::Truncated("code num_vregs"))?;
        let num_args =
            read_uleb128(buf, &mut pos).map_err(|_| ParseError::Truncated("code num_args"))?;
        let code_size =
            read_uleb128(buf, &mut pos).map_err(|_| ParseError::Truncated("code_size"))?;
        let tries_size =
            read_uleb128(buf, &mut pos).map_err(|_| ParseError::Truncated("tries_size"))?;
        let code_end = pos
            .checked_add(code_size as usize)
            .filter(|end| *end <= buf.len())
            .ok_or(ParseError::Truncated("code instructions"))?;
        let instructions = buf[pos..code_end].to_vec();
        pos = code_end;
        let mut tries = Vec::with_capacity(tries_size as usize);
        for _ in 0..tries_size {
            let start_pc =
                read_uleb128(buf, &mut pos).map_err(|_| ParseError::Truncated("try start_pc"))?;
            let length =
                read_uleb128(buf, &mut pos).map_err(|_| ParseError::Truncated("try length"))?;
            let num_catches = read_uleb128(buf, &mut pos)
                .map_err(|_| ParseError::Truncated("try num_catches"))?;
            let mut catches = Vec::with_capacity(num_catches as usize);
            for _ in 0..num_catches {
                let type_index_plus_one = read_uleb128(buf, &mut pos)
                    .map_err(|_| ParseError::Truncated("catch type_idx"))?;
                let handler_pc = read_uleb128(buf, &mut pos)
                    .map_err(|_| ParseError::Truncated("catch handler_pc"))?;
                let catch_size = read_uleb128(buf, &mut pos)
                    .map_err(|_| ParseError::Truncated("catch code_size"))?;
                catches.push(CatchBlock {
                    type_index_plus_one,
                    handler_pc,
                    code_size: catch_size,
                });
            }
            tries.push(TryBlock {
                start_pc,
                length,
                catches,
            });
        }
        Ok(ParsedCodeItem {
            offset,
            item: CodeItem {
                num_vregs,
                num_args,
                instructions,
                tries,
            },
            end: pos,
        })
    }

    /// Decode every instruction; the walk must end exactly at `code_size`.
    pub(crate) fn decode(&self) -> Result<Vec<Instruction>, DecodeError> {
        decode_stream(&self.instructions)
    }

    /// `pc: mnemonic …` lines.
    pub(crate) fn disassemble(&self) -> Result<Vec<String>, DecodeError> {
        super::isa::disassemble(&self.instructions)
    }

    /// Byte offsets at which an instruction starts.
    pub(crate) fn instruction_starts(&self) -> Result<Vec<u32>, DecodeError> {
        Ok(self.decode()?.iter().map(|i| i.pc as u32).collect())
    }

    /// Try blocks must stay inside the instruction stream and start on instruction
    /// boundaries, and handlers must start an instruction; catch-all must be last.
    pub(crate) fn validate(&self) -> Result<(), CodeError> {
        let starts = self
            .instruction_starts()
            .map_err(|_| CodeError::Undecodable)?;
        let mut boundary = vec![false; self.instructions.len() + 1];
        for start in &starts {
            boundary[*start as usize] = true;
        }
        boundary[self.instructions.len()] = true;
        for try_block in &self.tries {
            let (start, end) = try_block.range();
            if end > self.code_size() {
                return Err(CodeError::TryOutOfRange {
                    start,
                    length: try_block.length,
                    code_size: self.code_size(),
                });
            }
            if !boundary[start as usize] || !boundary[end as usize] {
                return Err(CodeError::TryNotOnBoundary { start, end });
            }
            let mut seen_catch_all = false;
            for (index, catch) in try_block.catches.iter().enumerate() {
                if catch.handler_pc > self.code_size()
                    || !boundary
                        .get(catch.handler_pc as usize)
                        .copied()
                        .unwrap_or(false)
                {
                    return Err(CodeError::HandlerNotOnBoundary(catch.handler_pc));
                }
                if seen_catch_all {
                    return Err(CodeError::CatchAllNotLast);
                }
                if catch.is_catch_all() {
                    seen_catch_all = true;
                    if index + 1 != try_block.catches.len() {
                        return Err(CodeError::CatchAllNotLast);
                    }
                }
            }
        }
        Ok(())
    }
}

/// A parsed item plus its position in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedCodeItem {
    pub(crate) offset: usize,
    pub(crate) item: CodeItem,
    /// Byte just past the item.
    pub(crate) end: usize,
}

/// A Code region that cannot be emitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeError {
    /// The instruction stream does not decode to exactly `code_size`.
    Undecodable,
    TryOutOfRange {
        start: u32,
        length: u32,
        code_size: u32,
    },
    TryNotOnBoundary {
        start: u32,
        end: u32,
    },
    HandlerNotOnBoundary(u32),
    CatchAllNotLast,
}

impl fmt::Display for CodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodeError::Undecodable => write!(f, "instruction stream does not decode exactly"),
            CodeError::TryOutOfRange {
                start,
                length,
                code_size,
            } => write!(
                f,
                "try block [{start}, {start}+{length}) is outside code_size {code_size}"
            ),
            CodeError::TryNotOnBoundary { start, end } => {
                write!(
                    f,
                    "try block [{start}, {end}) does not start on instruction boundaries"
                )
            }
            CodeError::HandlerNotOnBoundary(pc) => {
                write!(f, "catch handler {pc} is not an instruction boundary")
            }
            CodeError::CatchAllNotLast => write!(f, "catch-all handler must be last"),
        }
    }
}

impl std::error::Error for CodeError {}

#[cfg(test)]
mod tests {
    use super::super::isa::index_of;
    use super::*;

    /// `lda v0; sta v1; return` -- lda/sta are 2 bytes, return is 1.
    fn straight_line() -> CodeItem {
        CodeItem::new(2, 1, vec![0x60, 0x00, 0x61, 0x01, 0x64])
    }

    fn item_with_try() -> CodeItem {
        // jeqz +4 at pc 0 skips the two-byte `return`; handler is the second `return`.
        let instructions = vec![0x4F, 0x02, 0x64, 0x64];
        CodeItem::new(3, 1, instructions).with_tries(vec![TryBlock::new(
            0,
            3,
            vec![CatchBlock::new(Some(4), 3, 1), CatchBlock::new(None, 3, 1)],
        )])
    }

    #[test]
    fn encoded_fields_are_uleb128_in_order() {
        let item = CodeItem::new(300, 4, vec![0x64]);
        let bytes = item.encode();
        // 300 = 0xac 0x02, 4 = 0x04, code_size 1, tries 0, then `return`.
        assert_eq!(bytes, vec![0xAC, 0x02, 0x04, 0x01, 0x00, 0x64]);
        assert_eq!(item.size(), bytes.len());
    }

    #[test]
    fn parses_back_what_it_wrote() {
        for item in [straight_line(), item_with_try()] {
            let bytes = item.encode();
            let parsed = CodeItem::parse(&bytes, 0).unwrap();
            assert_eq!(parsed.item, item);
            assert_eq!(parsed.offset, 0);
            assert_eq!(parsed.end, bytes.len());
            assert_eq!(parsed.item.size(), bytes.len());
        }
    }

    #[test]
    fn catch_type_index_is_encoded_plus_one() {
        let catch_all = CatchBlock::new(None, 0, 0);
        assert_eq!(catch_all.type_index_plus_one, 0);
        assert!(catch_all.is_catch_all());
        assert_eq!(catch_all.class_index(), None);

        let typed = CatchBlock::new(Some(7), 0, 0);
        assert_eq!(typed.type_index_plus_one, 8);
        assert_eq!(typed.class_index(), Some(7));
        assert!(!typed.is_catch_all());
    }

    #[test]
    fn try_block_bytes_are_the_measured_shape() {
        // try @0 len 3, two catches: (class 4 -> encoded 5, handler 3, size 1) and catch-all.
        let item = item_with_try();
        let bytes = item.encode();
        let code_size = straight_line().instructions.len();
        assert_eq!(&bytes[..4], &[0x03, 0x01, 0x04, 0x01]);
        let tries = &bytes[4 + code_size - 1..];
        // start_pc 0, length 3, num_catches 2, then 05 03 01, 00 03 01.
        assert_eq!(
            tries,
            &[0x00, 0x03, 0x02, 0x05, 0x03, 0x01, 0x00, 0x03, 0x01]
        );
    }

    #[test]
    fn decodes_and_disassembles_its_instructions() {
        let item = straight_line();
        let decoded = item.decode().unwrap();
        assert_eq!(decoded.len(), 3);
        assert_eq!(item.instruction_starts().unwrap(), vec![0, 2, 4]);
        assert_eq!(
            item.disassemble().unwrap(),
            vec![
                "0000: lda v0".to_string(),
                "0002: sta v1".to_string(),
                "0004: return".to_string(),
            ]
        );
        item.validate().unwrap();
    }

    #[test]
    fn rejects_a_stream_that_does_not_end_on_code_size() {
        // ldai is 5 bytes but only 2 are present; the item itself is structurally fine.
        let item = CodeItem::new(1, 0, vec![0x62, 0x01]);
        assert_eq!(
            item.decode().unwrap_err(),
            DecodeError::Truncated { pc: 0, need: 5 }
        );
        assert_eq!(item.validate(), Err(CodeError::Undecodable));
    }

    #[test]
    fn rejects_try_blocks_that_leave_the_stream_or_the_boundaries() {
        let outside = CodeItem::new(1, 0, vec![0x64]).with_tries(vec![TryBlock::new(
            0,
            2,
            vec![CatchBlock::new(None, 0, 1)],
        )]);
        assert_eq!(
            outside.validate(),
            Err(CodeError::TryOutOfRange {
                start: 0,
                length: 2,
                code_size: 1
            })
        );

        let misaligned = CodeItem::new(2, 0, vec![0x60, 0x00, 0x64])
            .with_tries(vec![TryBlock::new(0, 1, vec![CatchBlock::new(None, 0, 1)])]);
        assert_eq!(
            misaligned.validate(),
            Err(CodeError::TryNotOnBoundary { start: 0, end: 1 })
        );

        let bad_handler = CodeItem::new(2, 0, vec![0x60, 0x00, 0x64])
            .with_tries(vec![TryBlock::new(0, 2, vec![CatchBlock::new(None, 1, 1)])]);
        assert_eq!(
            bad_handler.validate(),
            Err(CodeError::HandlerNotOnBoundary(1))
        );

        let catch_all_first =
            CodeItem::new(2, 0, vec![0x60, 0x00, 0x64]).with_tries(vec![TryBlock::new(
                0,
                2,
                vec![CatchBlock::new(None, 2, 1), CatchBlock::new(Some(1), 2, 1)],
            )]);
        assert_eq!(catch_all_first.validate(), Err(CodeError::CatchAllNotLast));
    }

    #[test]
    fn a_real_method_body_from_a_sample_decodes_cleanly() {
        // Constructor of a fixture class: mov v0, v6 / mov v1, v7 / lda v0 / sta v5 / return.
        let instructions = vec![0x44, 0x60, 0x44, 0x71, 0x60, 0x00, 0x61, 0x05, 0x64];
        let item = CodeItem::new(6, 4, instructions);
        assert_eq!(item.decode().unwrap().last().unwrap().mnemonic(), "return");
        assert!(index_of("mov").is_some());
        item.validate().unwrap();
        let parsed = CodeItem::parse(&item.encode(), 0).unwrap();
        assert_eq!(parsed.item.num_vregs, 6);
        assert_eq!(parsed.item.num_args, 4);
    }

    #[test]
    fn truncated_items_are_named() {
        assert_eq!(
            CodeItem::parse(&[], 0).unwrap_err(),
            ParseError::Truncated("code num_vregs")
        );
        // num_vregs, num_args, code_size=10 but no instructions.
        assert_eq!(
            CodeItem::parse(&[0x01, 0x01, 0x0A, 0x00], 0).unwrap_err(),
            ParseError::Truncated("code instructions")
        );
    }
}
