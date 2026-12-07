//! Monotonic synthetic source positions for the nodes a direct construction builds by hand.
//!
//! # Why spans matter as more than debug carriers
//!
//! `abc/lexscope.rs` models the binder's lexical scopes from the AIM tree, and it records every
//! scope slot together with the **site** that declares it: a block's entry position for a name
//! the block declares, the declaring node's span for the function scope's own declarations
//! (`LexModel::slot_sites`). `abc/body/frame.rs::slot_named` then matches a reference to its own
//! slot by that site -- two sibling blocks that each declare `const deep` are two bindings, and a
//! store has to reach *its* one. A hand-built body carries `(0, 0)` everywhere, so every slot's
//! site is the same `(0, 1)` (`block_declarations` clamps to `scope_start.max(1)`) and the
//! identity collapses: the emitted `stlexvar`/`ldlexvar` take the wrong slot (`list-item-comment`:
//! text `stlexvar 0x0, 0x1` against a direct `0x0, 0x3`).
//!
//! # What this allocator gives
//!
//! `(n, n + 1)` with `n` increasing by two per node: **unique** (no two nodes collide) and
//! **ordered** (construction order is source order, which is what `slot_named`'s "nearest
//! declaration at or before the reference" compares). The values are not real source offsets and
//! are not meant to be: a span that participates in the lexical model only has to be unique and
//! monotonic.
//!
//! A file's direct construction calls [`reset_synthetic_spans`] before it builds anything, so the
//! same fixture lowers to the same bytes on every run. The **text** arm never resets and never
//! calls this: its nodes carry the parser's real spans.

use std::cell::Cell;

use crate::aim::node::AimSpan;

thread_local! {
    /// The next synthetic position. Starts at 1 so no synthetic node is `(0, 0)` -- that value
    /// means "no declaration of its own" to `slot_named`.
    static NEXT: Cell<u32> = const { Cell::new(1) };
}

/// A unique, construction-ordered span: `(n, n + 1)`.
pub(crate) fn synthetic_span() -> AimSpan {
    NEXT.with(|next| {
        let start = next.get();
        next.set(start + 2);
        AimSpan::new(start, start + 1)
    })
}

/// Start a fresh sequence for one file's direct construction.
pub(crate) fn reset_synthetic_spans() {
    NEXT.with(|next| next.set(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Strictly increasing and unique: the two properties `slot_named` needs.
    #[test]
    fn spans_are_unique_and_ordered() {
        reset_synthetic_spans();
        let first = synthetic_span();
        let second = synthetic_span();
        assert!(first.start < second.start, "{first:?} {second:?}");
        assert_ne!(first, second);
        assert_ne!(
            (first.start, first.end),
            (0, 0),
            "zero means no declaration"
        );
        reset_synthetic_spans();
        assert_eq!(synthetic_span(), first, "a reset reproduces the sequence");
    }
}
