//! `hvolt test`: declaration, selectors, planning, artifacts and the read-only runner.
//!
//! This build implements T1 (declaration + validation) and T3 (read-only UI assertions).
//! Every other step action is refused by `plan` before a device is touched; the module has no
//! input-injection path at all, so there is nothing to gate behind a licence yet.

pub(crate) mod artifacts;
pub(crate) mod config;
pub(crate) mod input;
pub(crate) mod license;
pub(crate) mod monkey;
pub(crate) mod plan;
pub(crate) mod run;
pub(crate) mod selector;

use crate::support::result::{Code, Error};

/// A registered code, by text. The registry owns the stage/exit/retry facts.
pub(crate) fn code(text: &str) -> Code {
    Code::new(text).unwrap_or_else(|_| Code::internal())
}

/// A usage failure: the declaration cannot be run as written.
pub(crate) fn usage(message: impl Into<String>) -> Error {
    Error::new(code("CLI.USAGE"), message)
}

/// A refusal of a step this build does not implement.
pub(crate) fn unsupported(index: usize, action: &str, why: &str) -> Error {
    Error::new(
        code("TEST.STEP.UNSUPPORTED"),
        format!("step {index} (`{action}`): {why}"),
    )
}

/// A test-run failure after the device answered (assertion, layout, protocol).
pub(crate) fn failure(message: impl Into<String>) -> Error {
    Error::new(code("TEST"), message)
}

/// The target window is not the one the declaration asked for.
pub(crate) fn scope(message: impl Into<String>) -> Error {
    Error::new(code("TEST.SCOPE"), message)
}

#[cfg(test)]
mod tests;
