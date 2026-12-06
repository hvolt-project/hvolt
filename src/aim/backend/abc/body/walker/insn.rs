use super::*;

impl<'a> Walker<'a> {
    // -- labels and instructions ---------------------------------------------

    pub(super) fn label(&mut self) -> usize {
        let id = self.label_count;
        self.label_count += 1;
        id
    }

    pub(super) fn place(&mut self, label: usize) {
        self.items.push(Item::Label(label));
    }

    pub(super) fn emit(
        &mut self,
        mnemonic: &'static str,
        format: &'static str,
        operands: &[Operand],
    ) -> Result<(), &'static str> {
        self.items.push(Item::Insn(Insn {
            mnemonic,
            format,
            operands: operands.to_vec(),
        }));
        self.insn_count += 1;
        Ok(())
    }

    /// `PandaGen::Branch`: an unconditional jump.
    pub(super) fn branch(&mut self, label: usize) -> Result<(), &'static str> {
        self.emit("jmp", "op_imm_8", &[Operand::Label(label)])
    }

    /// `PandaGen::BranchIfTrue` (`compiler/core/pandagen.cpp:1181-1185`) after
    /// `PandaGen::IsTrue` (`:1130-1139`): `callruntime.istrue <ic-slot>` then `jnez`.
    ///
    /// `IsTrue` emits the plain `istrue` only for the default (oldest) target API; every
    /// newer API gets `callruntime.istrue`, which carries an inline-cache slot. The reference
    /// bodies (`fb 13` / `fb 14` at the branch sites) are the newer form, so it is the one
    /// emitted here.
    pub(super) fn branch_if_true(&mut self, label: usize) -> Result<(), &'static str> {
        self.emit("callruntime.istrue", OP_PREF_IMM_8, &[Operand::Imm(0)])?;
        self.emit("jnez", "op_imm_8", &[Operand::Label(label)])
    }

    /// `PandaGen::BranchIfFalse` (`compiler/core/pandagen.cpp:1193-1204`):
    /// `callruntime.isfalse <ic-slot>` then `jnez`, for the same API reason as
    /// [`Walker::branch_if_true`].
    pub(super) fn branch_if_false(&mut self, label: usize) -> Result<(), &'static str> {
        self.emit("callruntime.isfalse", OP_PREF_IMM_8, &[Operand::Imm(0)])?;
        self.emit("jnez", "op_imm_8", &[Operand::Label(label)])
    }

    /// `PandaGen::BranchIfStrictNull` (`compiler/core/pandagen.cpp:1206-1214`): a `RegScope`
    /// allocates one temporary, `StoreAccumulator` parks the accumulator in it, then
    /// `ldnull` / `stricteq 0x0, tmp` and `jnez <target>`.
    pub(super) fn branch_if_strict_null(&mut self, target: usize) -> Result<(), &'static str> {
        let base = self.enter();
        let tmp = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(tmp)])?;
        self.emit("ldnull", OP_NONE, &[])?;
        self.emit(
            "stricteq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(tmp)],
        )?;
        self.emit("jnez", "op_imm_8", &[Operand::Label(target)])?;
        self.exit(base);
        Ok(())
    }

    /// `PandaGen::BranchIfStrictNotUndefined` (`compiler/core/pandagen.cpp:1171-1179`): the
    /// same temporary, `ldundefined` instead of `ldnull`, and `jeqz` because the branch is
    /// taken when the comparison is false.
    pub(super) fn branch_if_strict_not_undefined(
        &mut self,
        target: usize,
    ) -> Result<(), &'static str> {
        let base = self.enter();
        let tmp = self.alloc()?;
        self.emit("sta", OP_V_8, &[Operand::Reg(tmp)])?;
        self.emit("ldundefined", OP_NONE, &[])?;
        self.emit(
            "stricteq",
            OP_IMM_8_V_8,
            &[Operand::Imm(0), Operand::Reg(tmp)],
        )?;
        self.emit("jeqz", "op_imm_8", &[Operand::Label(target)])?;
        self.exit(base);
        Ok(())
    }
}
