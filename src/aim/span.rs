//! AIM's own source range.
//!
//! The node set stores exactly one range type and it is this one: a pair of byte offsets into
//! the source an AIM file was lowered from, nothing more. This file deliberately has no
//! `oxc_*` import, so the conversions to and from `oxc_span::Span` live at the two boundaries
//! (`frontend` and `backend`); removing oxc deletes those and leaves this file untouched.
//!
//! The field order matches oxc's `Span` (`start`, then `end`, two `u32`s), so a boundary
//! conversion is a field-by-field copy. The sizes do differ: `oxc_span::Span` in 0.75.1 also
//! carries `_align: PointerAlign([usize; 0])` to align it to 8 on 64-bit, which AIM has no
//! reason to reproduce — nothing in `aim` depends on the two types being layout-compatible,
//! only on the conversions in `frontend`/`backend`.

/// A half-open byte range `[start, end)` in the source an AIM file came from.
///
/// Two `u32`s, the same pair `oxc_span::Span` exposes; see the module docs.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(C)]
pub(crate) struct AimSpan {
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl AimSpan {
    /// A range from two byte offsets.
    pub(crate) const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
}
