use super::*;

// ---------------------------------------------------------------------------
// Instructions, labels and the assembler
// ---------------------------------------------------------------------------

/// One byte is eight bits: the operand tables in `isa.yaml` name bit positions, the emitter
/// writes byte offsets, and every width is divided or multiplied by exactly this.
const BITS_PER_BYTE: usize = 8;

/// Where an instruction's operand comes from.
#[derive(Clone, Debug)]
pub(in crate::aim::backend::abc::body) enum Operand {
    /// A plain immediate.
    Imm(i64),
    /// A virtual register.
    Reg(u32),
    /// A jump target, resolved to an offset by [`assemble`].
    Label(usize),
    /// A `u16` id operand whose value is not known until the file's entity-id table exists.
    ///
    /// Pass 1 writes a zero placeholder and records the symbolic reference. The writer builds
    /// the table after every body of the module is planned (`EntityIdTable::build`), then
    /// [`assemble`]'s patches are applied through `SkeletonCode::id_patches`
    /// — the same order `AsmEmitter::AddBytecodeIndexDependencies`
    /// (`assembler/assembly-emitter.cpp:541-591`) uses: dependencies are collected from a
    /// finished instruction stream, and only then does `ItemContainer::IndexHeaderItem::Add`
    /// (`libpandafile/file_item_container.cpp:928-950`) give them slots.
    Symbol(IdRef),
}

/// One emitted instruction, before the labels are resolved to offsets.
#[derive(Clone, Debug)]
pub(in crate::aim::backend::abc::body) struct Insn {
    pub(in crate::aim::backend::abc::body) mnemonic: &'static str,
    pub(in crate::aim::backend::abc::body) format: &'static str,
    pub(in crate::aim::backend::abc::body) operands: Vec<Operand>,
}

/// The body under construction: instructions and label markers, in program order.
#[derive(Clone, Debug)]
pub(in crate::aim::backend::abc::body) enum Item {
    Label(usize),
    Insn(Insn),
    /// A source-span marker the walker pushes at a node dispatch. It emits no bytes;
    /// [`assemble`] tracks the latest marker as the current node span for the instructions
    /// that follow, the way each IR instruction carries its AST node
    /// (`FunctionEmitter::GenInstructionDebugInfo`, `emitter.cpp:171-243`).
    Span(aim::AimSpan),
}

/// One unresolved jump: where it is, and which label it goes to.
#[derive(Clone, Copy, Debug)]
pub(in crate::aim::backend::abc::body) struct Branch {
    pub(in crate::aim::backend::abc::body) pc: usize,
    pub(in crate::aim::backend::abc::body) label: usize,
    pub(in crate::aim::backend::abc::body) mnemonic: &'static str,
    pub(in crate::aim::backend::abc::body) format: &'static str,
}

/// The encodings of one jump mnemonic, narrowest first: `(format, immediate bits, size)`.
///
/// `isa.yaml`'s jump group gives `jmp`, `jeqz` and `jnez` three encodings each
/// (`imm8`/`imm16`/`imm32`); the emitter writes the narrowest and widens when the offset does
/// not fit (`libpandafile/bytecode_emitter.cpp:ReserveSpaceForOffsets`, and the generated
/// `GetSuitableJump` in `bytecode_emitter_gen.h`).
pub(in crate::aim::backend::abc::body) fn jump_forms(
    mnemonic: &str,
) -> Option<&'static [(&'static str, u8, usize)]> {
    Some(match mnemonic {
        "jmp" => &[
            ("op_imm_8", 8, 2),
            ("op_imm_16", 16, 3),
            ("op_imm_32", 32, 5),
        ],
        "jeqz" => &[
            ("op_imm_8", 8, 2),
            ("op_imm_16", 16, 3),
            ("op_imm_32", 32, 5),
        ],
        "jnez" => &[
            ("op_imm_8", 8, 2),
            ("op_imm_16", 16, 3),
            ("op_imm_32", 32, 5),
        ],
        _ => return None,
    })
}

/// The narrowest encoding of `mnemonic` whose immediate reaches `need` bits, if any.
fn wider_jump(mnemonic: &'static str, need: u8) -> Option<(&'static str, usize)> {
    jump_forms(mnemonic)?
        .iter()
        .find(|(_, bits, _)| *bits >= need)
        .map(|(format, _, size)| (*format, *size))
}

/// The size of one encoding, from the ISA table.
fn encoded_size(mnemonic: &'static str, format: &'static str) -> Option<usize> {
    isa::opcodes()
        .iter()
        .find(|spec| spec.mnemonic == mnemonic && spec.format == format)
        .map(|spec| spec.size as usize)
}

/// Encode one instruction with raw operand values.
pub(in crate::aim::backend::abc::body) fn encode_insn(
    mnemonic: &'static str,
    format: &'static str,
    values: &[u64],
) -> Result<Vec<u8>, &'static str> {
    let index = isa::opcodes()
        .iter()
        .position(|spec| spec.mnemonic == mnemonic && spec.format == format)
        .ok_or("missing-opcode")? as u16;
    isa::encode(index, values).map_err(|e| {
        if std::env::var("HVOLT_TRACE_ENCODE").is_ok() {
            eprintln!("[ENCODE] {mnemonic} {format} values={values:?} err={e}");
        }
        "encode"
    })
}

/// Where a jump's immediate sits: `(bits, byte offset)`.
fn imm_field(mnemonic: &'static str, format: &'static str) -> Option<(u8, usize)> {
    let spec = isa::opcodes()
        .iter()
        .find(|spec| spec.mnemonic == mnemonic && spec.format == format)?;
    let field = spec.operands.iter().find(|op| op.name.starts_with("imm"))?;
    Some((field.bits, usize::from(field.bit) / BITS_PER_BYTE))
}

/// Write a jump's immediate into an already-sized instruction.
fn write_imm(
    bytes: &mut [u8],
    pc: usize,
    mnemonic: &'static str,
    format: &'static str,
    value: i64,
) -> Result<(), &'static str> {
    let (bits, offset) = imm_field(mnemonic, format).ok_or("missing-opcode")?;
    let raw = value as u64;
    for index in 0..(usize::from(bits) / BITS_PER_BYTE) {
        bytes[pc + offset + index] = (raw >> (BITS_PER_BYTE * index)) as u8;
    }
    Ok(())
}

/// Rewrite an instruction's opcode bytes, keeping its size and any immediate behind it.
fn write_opcode(
    bytes: &mut [u8],
    pc: usize,
    mnemonic: &'static str,
    format: &'static str,
) -> Result<(), &'static str> {
    let spec = isa::opcodes()
        .iter()
        .find(|spec| spec.mnemonic == mnemonic && spec.format == format)
        .ok_or("missing-opcode")?;
    bytes[pc] = spec.primary;
    if spec.secondary != isa::NO_SECONDARY {
        bytes[pc + 1] = spec.secondary;
    }
    Ok(())
}

/// The field width a signed distance needs, in the producer's own ladder.
fn bits_for_signed(value: i64) -> u8 {
    if (-8..=7).contains(&value) {
        4
    } else if (i64::from(i8::MIN)..=i64::from(i8::MAX)).contains(&value) {
        8
    } else if (i64::from(i16::MIN)..=i64::from(i16::MAX)).contains(&value) {
        16
    } else {
        32
    }
}

/// The worst-case distance from a branch to its target, as the producer estimates it.
///
/// Copied from `BytecodeEmitter::EstimateMaxDistance`: every branch between the jump and its
/// target that has not been widened yet is assumed to grow to its longest encoding, because
/// widening one of them moves everything behind it.
fn estimate_max_distance(
    insn_pc: usize,
    target_pc: usize,
    bias: usize,
    remaining: &[Branch],
) -> i64 {
    if target_pc == insn_pc {
        return 0;
    }
    let own_orig_pc = insn_pc.saturating_sub(bias);
    let (start, end, mut distance) = if target_pc > insn_pc {
        (
            own_orig_pc,
            target_pc.saturating_sub(bias),
            target_pc as i64 - insn_pc as i64,
        )
    } else {
        (
            target_pc.saturating_sub(bias),
            own_orig_pc,
            target_pc as i64 - insn_pc as i64,
        )
    };
    for branch in remaining {
        if branch.pc < start || branch.pc >= end {
            continue;
        }
        let Some(forms) = jump_forms(branch.mnemonic) else {
            continue;
        };
        let longest = forms.last().map(|form| form.2).unwrap_or(0);
        let current = encoded_size(branch.mnemonic, branch.format).unwrap_or(0);
        distance += longest as i64 - current as i64;
    }
    distance
}

/// One assembled body: the bytes, the sites the entity-id table still has to fill in, and the
/// try blocks whose label ranges have been resolved to byte offsets.
pub(in crate::aim::backend::abc::body) struct Assembled {
    pub(in crate::aim::backend::abc::body) bytes: Vec<u8>,
    pub(in crate::aim::backend::abc::body) patches: Vec<IdPatch>,
    pub(in crate::aim::backend::abc::body) tries: Vec<TryBlock>,
    /// Per-instruction source spans (body-relative pc) plus the slot count. Additive: it
    /// does not change `bytes`. `finish_body` shifts the pcs past the prelude.
    pub(in crate::aim::backend::abc::body) debug: crate::aim::backend::abc::writer::BodyDebug,
}

/// Byte offset of an id operand inside its own encoding, read from the ISA table.
///
/// `op_id_16` (`lda.str`) puts the `u16` at bit 8, `op_imm_8_id_16` (`ldobjbyname`) at bit
/// 16, `op_imm_8_id_16_v_8` (`stobjbyname`) at bit 16 too — the operand list is the only
/// place that knows, so it is read rather than hard-coded.
pub(in crate::aim::backend::abc::body) fn id_field(
    mnemonic: &'static str,
    format: &'static str,
    index: usize,
) -> Result<usize, &'static str> {
    let spec = isa::opcodes()
        .iter()
        .find(|spec| spec.mnemonic == mnemonic && spec.format == format)
        .ok_or("missing-opcode")?;
    let field = spec.operands.get(index).ok_or("operand-out-of-range")?;
    if !field.name.ends_with("_id") {
        return Err("operand-is-not-an-id");
    }
    Ok(usize::from(field.bit) / BITS_PER_BYTE)
}

/// Lay the instructions out, resolve every label to an offset and return the bytes.
///
/// Three passes, the same three the producer makes:
///
/// 1. size every instruction, record the byte offset of every label, of every jump and of
///    every id operand;
/// 2. walk the jumps in program order and widen each one whose offset does not fit;
/// 3. write each offset as `label_pc - jump_pc`, which is what `isa.yaml` means by
///    "offset bytes from the beginning of the current instruction", and turn every recorded
///    id operand into an [`IdPatch`] at its final byte offset.
pub(in crate::aim::backend::abc::body) fn assemble(
    items: &[Item],
    label_count: usize,
    try_sites: &[(usize, usize, usize, usize)],
) -> Result<Assembled, &'static str> {
    let mut label_pc = vec![usize::MAX; label_count];
    let mut bytes: Vec<u8> = Vec::new();
    let mut branches: Vec<Branch> = Vec::new();
    // Pass 1 records each id operand as `(origin pc, byte offset in the instruction, symbol)`.
    let mut symbol_sites: Vec<(usize, usize, IdRef)> = Vec::new();
    // The current node span (latest `Item::Span` marker) and the first one seen, which is
    // the fallback for instructions the walker did not cover. `debug_sites` records each
    // instruction's origin pc and span, shifted past the jump widenings exactly like the id
    // sites. `slots_num` sums the inline-cache increments (`ic_slot::spec.slots`), which is
    // the cursor `GetCurrentSlot` reports for the `SlotNumber` annotation.
    let mut current_span = aim::AimSpan::default();
    let mut function_span = aim::AimSpan::default();
    let mut have_span = false;
    let mut debug_sites: Vec<(usize, aim::AimSpan)> = Vec::new();
    let mut slots_num = 0u32;
    for item in items {
        match item {
            Item::Label(id) => label_pc[*id] = bytes.len(),
            Item::Span(span) => {
                current_span = *span;
                if !have_span {
                    function_span = *span;
                    have_span = true;
                }
            }
            Item::Insn(insn) => {
                debug_sites.push((bytes.len(), current_span));
                if let Some(spec) = ic_slot::spec(insn.mnemonic, insn.format) {
                    slots_num += u32::from(spec.slots);
                }
                let mut target = None;
                let mut values = Vec::with_capacity(insn.operands.len());
                for (index, operand) in insn.operands.iter().enumerate() {
                    match operand {
                        Operand::Imm(value) => values.push(*value as u64),
                        Operand::Reg(register) => values.push(u64::from(*register)),
                        Operand::Label(id) => {
                            values.push(0);
                            target = Some(*id);
                        }
                        // Pass 1 leaves the id operand at its placeholder and files the
                        // symbol; pass 2 fills the placeholder in once the table exists.
                        Operand::Symbol(reference) => {
                            let field = id_field(insn.mnemonic, insn.format, index)?;
                            symbol_sites.push((bytes.len(), field, reference.clone()));
                            values.push(0);
                        }
                    }
                }
                if let Some(label) = target {
                    branches.push(Branch {
                        pc: bytes.len(),
                        label,
                        mnemonic: insn.mnemonic,
                        format: insn.format,
                    });
                }
                bytes.extend_from_slice(&encode_insn(insn.mnemonic, insn.format, &values)?);
            }
        }
    }
    if label_pc.contains(&usize::MAX) {
        return Err("unbound-label");
    }

    let mut bias = 0usize;
    let mut resolved: Vec<Branch> = Vec::with_capacity(branches.len());
    // Each widening inserts bytes *after* the jump it widens; a site at a later origin pc
    // therefore moves by that much. Recorded in pass 2, applied to the id sites in pass 3.
    let mut widenings: Vec<(usize, usize)> = Vec::new();
    for index in 0..branches.len() {
        let branch = branches[index];
        let insn_pc = branch.pc + bias;
        let size = encoded_size(branch.mnemonic, branch.format).ok_or("missing-opcode")?;
        let distance =
            estimate_max_distance(insn_pc, label_pc[branch.label], bias, &branches[index..]);
        let need = bits_for_signed(distance);
        let mut format = branch.format;
        let mut extra = 0usize;
        if need > imm_field(branch.mnemonic, branch.format).map_or(0, |field| field.0) {
            let (wider, wider_size) = wider_jump(branch.mnemonic, need).ok_or("jump-too-far")?;
            extra = wider_size - size;
            bytes.splice(
                insn_pc + size..insn_pc + size,
                std::iter::repeat_n(0u8, extra),
            );
            for pc in &mut label_pc {
                if *pc > insn_pc {
                    *pc += extra;
                }
            }
            write_opcode(&mut bytes, insn_pc, branch.mnemonic, wider)?;
            format = wider;
            widenings.push((branch.pc, extra));
        }
        resolved.push(Branch {
            pc: insn_pc,
            label: branch.label,
            mnemonic: branch.mnemonic,
            format,
        });
        bias += extra;
    }
    for branch in &resolved {
        let offset = label_pc[branch.label] as i64 - branch.pc as i64;
        write_imm(
            &mut bytes,
            branch.pc,
            branch.mnemonic,
            branch.format,
            offset,
        )?;
    }
    // Pass 3: id operands. A jump's widening happens after the jump's own start, so a site
    // moves by every widening whose origin pc is before it.
    let mut patches = Vec::with_capacity(symbol_sites.len());
    for (origin, field, reference) in symbol_sites {
        let moved: usize = widenings
            .iter()
            .filter(|(at, _)| *at < origin)
            .map(|(_, extra)| *extra)
            .sum();
        patches.push(IdPatch::new(origin + moved + field, reference));
    }
    // `TryBlock` offsets are byte offsets into the finished instruction stream, which is why
    // this runs after the jump widening moved everything.
    let mut tries = Vec::with_capacity(try_sites.len());
    for (start, end, handler, handler_end) in try_sites {
        let narrow = |value: usize| u32::try_from(value).map_err(|_| "frame-too-large");
        tries.push(TryBlock::new(
            narrow(label_pc[*start])?,
            narrow(label_pc[*end] - label_pc[*start])?,
            // A `catchall` handler has no class index: `type_index_plus_one` is `0`
            // (`code::CatchBlock::new(None, ..)`).
            vec![CatchBlock::new(
                None,
                narrow(label_pc[*handler])?,
                narrow(label_pc[*handler_end] - label_pc[*handler])?,
            )],
        ));
    }
    // The debug pcs move by every widening whose origin pc is before them, the same rule
    // the id patches use. This runs after pass 2 populated `widenings`.
    let mut debug_insns = Vec::with_capacity(debug_sites.len());
    for (origin, span) in debug_sites {
        let moved: usize = widenings
            .iter()
            .filter(|(at, _)| *at < origin)
            .map(|(_, extra)| *extra)
            .sum();
        debug_insns.push(crate::aim::backend::abc::writer::InsnDebug {
            pc: (origin + moved) as u32,
            start: span.start,
            end: span.end,
        });
    }
    let debug = crate::aim::backend::abc::writer::BodyDebug {
        insns: debug_insns,
        function_start: function_span.start,
        function_end: function_span.end,
        slots_num,
        // The local-variable carrier is filled by `finish_body`, which knows the prelude
        // instruction count and the function-scope bindings; `assemble` only sees the body.
        locals: Vec::new(),
    };
    Ok(Assembled {
        bytes,
        patches,
        tries,
        debug,
    })
}
