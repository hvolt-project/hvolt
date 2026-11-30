//! aim — ArkUI Intermediate Model.
//!
//! The explicit middle layer between an Ets front end and a bytecode back end: `ets2aim`
//! lowers a source language into these nodes, `aim2es` prints them back to the TypeScript
//! that `es2abc` consumes, and `aim2abc` is the adapter that drives that binary.
//!
//! `aim` does not depend on `build`; `build` does not reach into `aim` internals.

pub(crate) mod backend;
pub(crate) mod frontend;
pub(crate) mod node;
#[cfg(test)]
mod roundtrip;
