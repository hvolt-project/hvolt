use super::*;

/// One closed register scope that owns register-bound bindings: the instruction ordinal at its
/// `LocalRegScope` construction and close (`regScope.cpp:64` `insStartIndex_`, `:47`
/// `SetScopeEnd(pg_->insns_.back())`), and the `(name, register)` pairs `declare` bound. The
/// ordinals count real instructions only, which is the index `BuildLineNumberProgram` walks.
#[derive(Clone, Debug)]
pub(in crate::aim::backend::abc::body) struct DebugScope {
    pub(in crate::aim::backend::abc::body) start: usize,
    pub(in crate::aim::backend::abc::body) end: usize,
    pub(in crate::aim::backend::abc::body) bindings: Vec<(String, u32)>,
}

impl<'a> Walker<'a> {
    // -- registers and scopes -------------------------------------------------

    /// `PandaGen::AllocReg`: take the next number and raise the high-water mark.
    pub(super) fn alloc(&mut self) -> Result<u32, &'static str> {
        if self.used > MAX_REGISTER {
            return Err("frame-too-large");
        }
        let register = self.used;
        self.used += 1;
        self.high = self.high.max(self.used);
        Ok(register)
    }

    /// `RegScope`'s constructor: remember the register base and open a scope.
    pub(super) fn enter(&mut self) -> u32 {
        let base = self.used;
        self.scopes.push(Vec::new());
        self.debug_scope_stack.push(DebugScope {
            start: self.insn_count,
            end: 0,
            bindings: Vec::new(),
        });
        base
    }

    /// `RegScope`'s destructor: raise the high-water mark and hand the registers back.
    pub(super) fn exit(&mut self, base: u32) {
        self.high = self.high.max(self.used);
        self.used = base;
        self.scopes.pop();
        // `LocalRegScope::~LocalRegScope` -> `DebuggerCloseScope` (`regScope.cpp:33-48`): the
        // scope ends at the last instruction emitted. Only a scope that bound a register is a
        // `variableDebugInfo` entry with anything to emit; a temporary `RegScope` bound none.
        if let Some(mut scope) = self.debug_scope_stack.pop() {
            scope.end = self.insn_count;
            if !scope.bindings.is_empty() {
                self.debug_scopes.push(scope);
            }
        }
    }

    /// `LocalRegScope`: bind one local of the current block at the next register.
    ///
    /// A `LexicalBound()` binding is not bound to a register at all
    /// (`compiler/core/regScope.cpp:57-66`): its scope entry is the function's env, whose slot
    /// the model already carries, so the walker records only its assignability and returns
    /// `None`.
    pub(super) fn declare(
        &mut self,
        name: &str,
        assignable: bool,
    ) -> Result<Option<u32>, &'static str> {
        if self.own_slot(name).is_some() {
            self.own_assignable.insert(name.to_string(), assignable);
            return Ok(None);
        }
        let register = self.alloc()?;
        self.scopes.last_mut().ok_or("frame-too-large")?.push((
            name.to_string(),
            register,
            assignable,
        ));
        if let Some(scope) = self.debug_scope_stack.last_mut() {
            scope.bindings.push((name.to_string(), register));
        }
        Ok(Some(register))
    }

    /// The register a name resolves to, and whether it may be assigned to.
    pub(super) fn binding(&self, name: &str) -> Option<(u32, bool)> {
        for scope in self.scopes.iter().rev() {
            if let Some((_, register, assignable)) =
                scope.iter().rev().find(|(local, _, _)| local == name)
            {
                return Some((*register, *assignable));
            }
        }
        // A lexically bound parameter keeps its frame register but never writes it
        // (`FunctionRegScope` skips `BindVReg`, `compiler/core/regScope.cpp:96-101`), so the
        // name resolves to the env instead.
        self.params
            .iter()
            .enumerate()
            .find(|(_, parameter)| *parameter == name && self.own_slot(parameter).is_none())
            .map(|(index, _)| (FRAME_ARGS + index as u32, true))
    }

    pub(super) fn lookup(&self, name: &str) -> Option<u32> {
        self.binding(name).map(|(register, _)| register)
    }
}
