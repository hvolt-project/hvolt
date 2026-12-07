use super::*;

// ---------------------------------------------------------------------------
// The inline-cache slot cursor
// ---------------------------------------------------------------------------

/// One instruction that takes an inline-cache slot, as the cursor needs it.
#[derive(Clone, Copy, Debug)]
pub(in crate::aim::backend::abc::body) struct IcSite {
    /// Index into the item list.
    pub(in crate::aim::backend::abc::body) index: usize,
    /// The narrowest encoding of this instruction: the one the walker emitted, whose first
    /// operand is the zero placeholder.
    pub(in crate::aim::backend::abc::body) narrow: (&'static str, &'static str),
    pub(in crate::aim::backend::abc::body) spec: ic_slot::IcSlots,
}

/// Give every slot-taking instruction in `items` its slot number.
///
/// Two mechanisms, both from the frontend:
///
/// * `RegAllocator::UpdateIcSlot` (`compiler/core/regAllocator.cpp:56-65`) runs for every
///   instruction node as it is emitted (`regAllocator.h:122-130`), so the first assignment
///   walks the instruction stream in emission order. `isa.h.erb:254-305` is the generated
///   body that turns the cursor position into a slot number; [`ic_slot::set_ic_slot`]
///   reproduces it.
/// * When some instruction cannot be given a slot (`SetIcSlot` left `invalid` in its
///   immediate, which `UpdateIcSlot` turns into `SetIcOverFlow()`),
///   `PandaGen::ReArrangeIc` (`compiler/core/pandagen.cpp:2245-2270`) resets the cursor and
///   assigns the slots **twice**: first every `oneByteSlotOnly()` instruction, then the rest.
///   That way the 8-bit-only instructions take the low slots and the 8-or-16-bit ones, which
///   can name a slot above `0xFF`, take what is left.
pub(in crate::aim::backend::abc::body) fn assign_ic_slots(
    items: &mut [Item],
) -> Result<u32, &'static str> {
    let mut sites: Vec<IcSite> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Item::Insn(insn) = item else {
            continue;
        };
        let Some(spec) = ic_slot::spec(insn.mnemonic, insn.format) else {
            continue;
        };
        sites.push(IcSite {
            index,
            narrow: (insn.mnemonic, insn.format),
            spec,
        });
    }
    // `callruntime.supercallforwardallargs` is the api>=18 optimization of the generated
    // constructor's `SuperCallSpread` (`ir/expressions/callExpression.cpp:62-87`): it carries
    // no inline-cache operand of its own, but the reference it canonicalizes to reserves the
    // two slots `supercallspread` takes (`ic_slot.rs`), so the slot cursor advances by two for
    // each one — the `SlotNumber` annotation and every later slot match the spread form.
    let forward_super = items
        .iter()
        .filter(|item| matches!(item, Item::Insn(insn) if insn.mnemonic == "callruntime.supercallforwardallargs"))
        .count() as u32;
    let extra = forward_super * 2;
    if sites.is_empty() {
        return Ok(extra);
    }
    let order: Vec<usize> = (0..sites.len()).collect();
    let (overflow, cursor) = assign_ic_pass(items, &sites, &order)?;
    if !overflow {
        return Ok(cursor + extra);
    }
    // `ReArrangeIc`: the eight-bit-only instructions first, then the rest, over one cursor.
    let mut rearranged = Vec::with_capacity(order.len());
    rearranged.extend(
        order
            .iter()
            .copied()
            .filter(|slot| sites[*slot].spec.one_byte),
    );
    rearranged.extend(
        order
            .iter()
            .copied()
            .filter(|slot| !sites[*slot].spec.one_byte),
    );
    let (_, cursor) = assign_ic_pass(items, &sites, &rearranged)?;
    Ok(cursor + extra)
}

/// One pass of [`assign_ic_slots`] with the cursor starting at zero. `Ok(true)` reports that
/// some instruction ended up with [`ic_slot::INVALID`], which is what `UpdateIcSlot` turns
/// into `SetIcOverFlow()`.
fn assign_ic_pass(
    items: &mut [Item],
    sites: &[IcSite],
    order: &[usize],
) -> Result<(bool, u32), &'static str> {
    let mut cursor = 0_u32;
    let mut overflow = false;
    for slot in order {
        let site = sites[*slot];
        let (value, increment) = ic_slot::set_ic_slot(site.spec, cursor);
        if value == ic_slot::INVALID {
            overflow = true;
        }
        write_ic_slot(&mut items[site.index], site, value)?;
        cursor += increment;
    }
    Ok((overflow, cursor))
}

/// Write one slot number into its instruction.
///
/// A number above `0xFF` does not fit the 8-bit `imm`, and `isa.yaml` spells the 16-bit form
/// as a second encoding of the same instruction (`ldobjbyname` at `0x42` and at `0x90`), so
/// the encoding is switched before [`assemble`] sizes it. `0x100` from
/// [`ic_slot::set_ic_slot`] is exactly that signal.
fn write_ic_slot(item: &mut Item, site: IcSite, value: u32) -> Result<(), &'static str> {
    let Item::Insn(insn) = item else {
        return Err("ic-slot-not-an-instruction");
    };
    let (mnemonic, format) = site.narrow;
    let (mnemonic, format) = if value > u32::from(u8::MAX) {
        ic_slot::wide_form(mnemonic, format).ok_or("ic-slot-wide")?
    } else {
        (mnemonic, format)
    };
    insn.mnemonic = mnemonic;
    insn.format = format;
    let Some(Operand::Imm(slot)) = insn.operands.first_mut() else {
        return Err("ic-slot-operand");
    };
    *slot = i64::from(value);
    Ok(())
}
