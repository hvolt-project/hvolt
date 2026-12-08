//! AIM's back end: the byte-code writer.
//!
//! This module used to also carry `aim2es` -- the AIM-to-TypeScript printer the product
//! re-parsed until the PR batch handed AIM to `program_emit` directly. That printer is gone
//! (`PR-BODY-DELETE.md`): the prepared text is what the product consumes, so nothing prints
//! AIM back to source. What remains is the writer the product actually calls.

pub(crate) mod abc;

#[cfg(test)]
mod tests {
    /// The module surface is the writer only: the printer's `print_program` (and the oxc
    /// boundary it needed) must not come back.
    #[test]
    fn the_back_end_exposes_the_writer_and_no_printer() {
        let source = include_str!("mod.rs");
        let retired = concat!("fn print", "_program");
        assert!(
            !source.contains(retired),
            "the AIM-to-text printer is retired (PR-BODY-DELETE.md)"
        );
    }
}
