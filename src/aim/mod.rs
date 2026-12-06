//! aim — ArkUI Intermediate Model.
//!
//! The explicit middle layer between an Ets front end and a bytecode back end: `ets2aim`
//! lowers a source language into these nodes, `aim2es` prints them back to the TypeScript
//! that `es2abc` consumes, and `aim2abc` is the adapter that drives that binary.
//!
//! The front end that lowers `oxc` nodes into these nodes lives in
//! `build/lower/ets2aim/frontend/legacy`: it needs a parser, and this layer does not (S9-3).

// `todo!()` marks a node the lowering does not handle yet -- an explicit reservation, not an
// oversight. 36 are reachable today (HEAD `3af983d`, 2026-11-30). Enumerate them with
// `rg 'todo!' src/aim` rather than reading clippy output; this allow exists so that a newly
// introduced clippy error in this module stays visible instead of drowning among the 36 known
// reservations, and so the clippy gate means something again.
#![allow(clippy::todo)]

pub(crate) mod backend;
#[cfg(test)]
mod gate;
pub(crate) mod node;
pub(crate) mod pass;
#[cfg(test)]
mod roundtrip;
pub(crate) mod span;
pub(crate) mod types;
