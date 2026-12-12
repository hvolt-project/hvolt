// code: the error-code registry, and the stage/exit/retry facts every code row carries.
//
// A code is a dotted, upper-case identifier: `DEVICE.TRANSPORT.CONNECT`, `BUILD.ARKTS.10605008`.
// `CODES` lists families, and a concrete code matches the longest prefix that ends on a segment
// boundary, so one row serves a whole upstream namespace instead of two hundred rows. Stage, exit
// status and retryability come from that row and nowhere else: spelling a code at a call site
// cannot silently skip them, and a new domain adds one row instead of a second lookup path.

use std::fmt;

use serde::ser::{Serialize, Serializer};

/// Process exit status of a finished command.
///
/// The business domain starts at 3 because clap already answers 2 for a usage error, so 2 never
/// needs a second meaning. `1` stays reserved for a failure that no code classifies. The boundary
/// values are absent on purpose: 101 belongs to the Rust panic exit, and -1 to the embedder's
/// `hvolt_run` when the command could not run at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Exit {
    Success,
    Internal,
    Usage,
    NotFound,
    Precondition,
    Failed,
    Transport,
    Timeout,
    Interrupted,
}

impl Exit {
    /// The value the process returns.
    pub fn as_i32(&self) -> i32 {
        match self {
            Exit::Success => 0,
            Exit::Internal => 1,
            Exit::Usage => 2,
            Exit::NotFound => 3,
            Exit::Precondition => 4,
            Exit::Failed => 5,
            Exit::Transport => 6,
            Exit::Timeout => 7,
            Exit::Interrupted => 130,
        }
    }
}

/// Where in a command's pipeline a failure happened.
///
/// `Resolve`, `Native`, `Imports`, `Compile` and `Pack` are the ids `ffi::report` already records,
/// so the two vocabularies agree by construction; the remaining variants name the stages a device,
/// signing or CLI command has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stage {
    Usage,
    Resolve,
    Native,
    Imports,
    Compile,
    Pack,
    Sign,
    Transport,
    Remote,
    Io,
    Internal,
}

impl Stage {
    /// The identifier the result JSON carries.
    pub fn as_str(&self) -> &'static str {
        match self {
            Stage::Usage => "usage",
            Stage::Resolve => "resolve",
            Stage::Native => "native",
            Stage::Imports => "imports",
            Stage::Compile => "compile",
            Stage::Pack => "pack",
            Stage::Sign => "sign",
            Stage::Transport => "transport",
            Stage::Remote => "remote",
            Stage::Io => "io",
            Stage::Internal => "internal",
        }
    }
}

impl Serialize for Stage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// One registry row: a prefix, and the three facts every code under it shares.
///
/// `prefix` is matched on segment boundaries, so `DEVICE.TRANSPORT` covers
/// `DEVICE.TRANSPORT.CONNECT` but not `DEVICE.TRANSPORTER`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeSpec {
    pub prefix: &'static str,
    pub stage: Stage,
    pub exit: Exit,
    pub retryable: bool,
}

/// The registry. Rows are families, plus the one child that has to differ:
/// `DEVICE.TRANSPORT.TIMEOUT` exits 7 rather than 6, which is what longest-prefix matching is for.
///
/// A domain batch appends its own rows here; it does not add a second lookup path beside this one.
pub const CODES: &[CodeSpec] = &[
    CodeSpec {
        prefix: "CLI.USAGE",
        stage: Stage::Usage,
        exit: Exit::Usage,
        retryable: false,
    },
    CodeSpec {
        prefix: "CLI.CONFLICT",
        stage: Stage::Usage,
        exit: Exit::Usage,
        retryable: false,
    },
    CodeSpec {
        prefix: "CLI.INTERRUPTED",
        stage: Stage::Usage,
        exit: Exit::Interrupted,
        retryable: false,
    },
    CodeSpec {
        prefix: "HVOLT.INTERNAL",
        stage: Stage::Internal,
        exit: Exit::Internal,
        retryable: false,
    },
    CodeSpec {
        prefix: "IO",
        stage: Stage::Io,
        exit: Exit::Precondition,
        retryable: false,
    },
    // A path the caller named that is not there. `IO`'s own status is a precondition (4); a
    // missing input is its own class in the frozen table (3).
    CodeSpec {
        prefix: "IO.NOT_FOUND",
        stage: Stage::Io,
        exit: Exit::NotFound,
        retryable: false,
    },
    // A package the project or the cache was asked for and does not have.
    CodeSpec {
        prefix: "DEPS.NOT_FOUND",
        stage: Stage::Resolve,
        exit: Exit::NotFound,
        retryable: false,
    },
    // This build carries no AppGallery Connect backend (the `agc-local` feature is off).
    CodeSpec {
        prefix: "AGC.BACKEND",
        stage: Stage::Resolve,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.NOT_CONFIGURED",
        stage: Stage::Resolve,
        exit: Exit::NotFound,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.NOT_FOUND",
        stage: Stage::Resolve,
        exit: Exit::NotFound,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.TRANSPORT",
        stage: Stage::Transport,
        exit: Exit::Transport,
        retryable: true,
    },
    CodeSpec {
        prefix: "DEVICE.TRANSPORT.TIMEOUT",
        stage: Stage::Transport,
        exit: Exit::Timeout,
        retryable: true,
    },
    CodeSpec {
        prefix: "DEVICE.REMOTE",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.PATH",
        stage: Stage::Resolve,
        exit: Exit::NotFound,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.PERMISSION",
        stage: Stage::Remote,
        exit: Exit::Precondition,
        retryable: false,
    },
    // The tool ran and answered, but the answer does not match the documented shape (an
    // unparseable listing, a delete without the success marker, an export without a path). The
    // device-side work is done; the client cannot read the result, so this is a remote failure.
    CodeSpec {
        prefix: "DEVICE.PROTOCOL",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.LOG.TRUNCATED",
        stage: Stage::Transport,
        exit: Exit::Transport,
        retryable: true,
    },
    CodeSpec {
        prefix: "DEVICE.DIAG",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.FAULT",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.FAULT.UNSUPPORTED",
        stage: Stage::Remote,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.FAULT.EXPIRED",
        stage: Stage::Remote,
        exit: Exit::NotFound,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.FILE.PARTIAL",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "DEVICE.FILE",
        stage: Stage::Transport,
        exit: Exit::Transport,
        retryable: true,
    },
    CodeSpec {
        prefix: "BUILD.CONFIG",
        stage: Stage::Resolve,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "BUILD.RESOLVE",
        stage: Stage::Resolve,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "BUILD.ARKTS",
        stage: Stage::Compile,
        exit: Exit::Failed,
        retryable: false,
    },
    // The build tree's import-graph findings (B4's `BUILD.IMPORTS.*` records).
    CodeSpec {
        prefix: "BUILD.IMPORTS",
        stage: Stage::Imports,
        exit: Exit::Failed,
        retryable: false,
    },
    // The terminal failure summary a build stage answers with.
    CodeSpec {
        prefix: "BUILD.FAILED",
        stage: Stage::Compile,
        exit: Exit::Failed,
        retryable: false,
    },
    // ELF code signing (`sign --elf`): absent or incomplete material is a configuration
    // precondition, while a malformed or unsignable image is a signing failure.
    CodeSpec {
        prefix: "SIGN.MATERIAL",
        stage: Stage::Sign,
        exit: Exit::Precondition,
        retryable: false,
    },
    // Nothing to install: the build produced no signed package (exit 4 — a precondition of the
    // deployment, with no device involved).
    CodeSpec {
        prefix: "SIGN.MATERIAL.MISSING",
        stage: Stage::Sign,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "SIGN.ELF",
        stage: Stage::Sign,
        exit: Exit::Failed,
        retryable: false,
    },
    // Read-only verification of a package or ELF signature (`sign --verify`): an unreadable
    // input is a usage-class failure (exit 2), an unreadable signature material is a
    // precondition (exit 4, `SIGN.MATERIAL` above), and a signature that does not match the
    // bytes it covers is a signing failure (exit 5).
    CodeSpec {
        prefix: "SIGN.INPUT",
        stage: Stage::Sign,
        exit: Exit::Usage,
        retryable: false,
    },
    CodeSpec {
        prefix: "SIGN.VERIFY",
        stage: Stage::Sign,
        exit: Exit::Failed,
        retryable: false,
    },
    // Read-only verification of a provisioning profile (`sign --verify-profile`): the
    // certificate chain (or the application certificate the profile names) that carries the
    // signature is no longer valid, or the profile content contradicts the contract it is
    // used under (type, bundle name, validity window, device restriction).
    CodeSpec {
        prefix: "SIGN.CERT",
        stage: Stage::Sign,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "SIGN.PROFILE",
        stage: Stage::Sign,
        exit: Exit::Precondition,
        retryable: false,
    },
    // The test runner: a step this build refuses, a target-window mismatch, and the run's own
    // assertion failures. Longest-prefix matching keeps the two specific rows ahead of `TEST`.
    CodeSpec {
        prefix: "TEST.STEP.UNSUPPORTED",
        stage: Stage::Usage,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST.SCOPE",
        stage: Stage::Remote,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST.LICENSE.NOT_GRANTED",
        stage: Stage::Usage,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST.LICENSE.EXHAUSTED",
        stage: Stage::Usage,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST.BOUNDARY",
        stage: Stage::Usage,
        exit: Exit::Precondition,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST.INPUT",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST.MONKEY",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    // A format finding is the same tier as every other findings gate (`check` must not answer
    // one status for `--fmt` and another for the default mode). The tool *missing* is not a
    // finding — that stays `CHECK.FMT.TOOL_MISSING` on the internal tier.
    CodeSpec {
        prefix: "CHECK.FMT",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "CHECK.FMT.TOOL_MISSING",
        stage: Stage::Io,
        exit: Exit::Internal,
        retryable: false,
    },
    // Offline artifact analysis: an unrecognised input or a foreign schema is the caller's
    // problem (usage), while a declared payload that cannot be read or parsed is a data failure.
    CodeSpec {
        prefix: "ANALYZE.INPUT",
        stage: Stage::Usage,
        exit: Exit::Usage,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.SCHEMA",
        stage: Stage::Usage,
        exit: Exit::Usage,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.TRACE",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.PERF",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.DIAG",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.PACKAGE",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.ABC",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.ELF",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "TEST",
        stage: Stage::Remote,
        exit: Exit::Failed,
        retryable: false,
    },
    // ANA-TAIL analyzers: each reads one artifact family and answers with data. A malformed or
    // truncated image is a data failure (exit 5), like the ABC/ELF rows above.
    CodeSpec {
        prefix: "ANALYZE.SYSCAP",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.IDL",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.TAIHE",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    CodeSpec {
        prefix: "ANALYZE.RAWHEAP",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
    // A gate that ran and found something to report (`doctor`, `check`, `test`): the gate ran
    // to completion, so its status is the failure tier (5) — the same status the test runner's
    // assertion codes answer. `Exit::Internal` (1) is the unclassified bucket; a findings gate
    // is classified by this row, not by that fallback.
    CodeSpec {
        prefix: "GATE.FINDINGS",
        stage: Stage::Internal,
        exit: Exit::Failed,
        retryable: false,
    },
    // NAT-03 FileCheck: "the checks do not hold" is the gate's answer, not an internal defect.
    // It shares `CHECK.FMT`'s status so a `check` gate has one failure tier (5), and keeps its
    // own family so a consumer can tell a format finding from an assertion verdict.
    CodeSpec {
        prefix: "CHECK.FILECHECK",
        stage: Stage::Io,
        exit: Exit::Failed,
        retryable: false,
    },
];

/// A registered error code.
///
/// Constructed only through [`Code::new`] or [`Code::internal`], so the row behind it always
/// exists; the text is kept as written (a child is longer than the prefix it matched).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    text: String,
    spec: &'static CodeSpec,
}

impl Code {
    /// Register `text` if its family is in [`CODES`].
    ///
    /// Fails for an unknown family and for a malformed identifier, so a typo surfaces where it is
    /// written rather than in a consumer that cannot match on it.
    pub fn new(text: impl Into<String>) -> Result<Self, UnknownCode> {
        let text = text.into();
        if !is_well_formed(&text) {
            return Err(UnknownCode { text });
        }
        match spec_of(&text) {
            Some(spec) => Ok(Self { text, spec }),
            None => Err(UnknownCode { text }),
        }
    }

    /// The fallback code for a failure the registry does not classify.
    ///
    /// Infallible by construction: the row is in [`CODES`], and `the_internal_fallback_is_registered`
    /// fails first if it is removed.
    pub fn internal() -> Self {
        let text = "HVOLT.INTERNAL";
        Self {
            text: text.to_string(),
            spec: spec_of(text).expect("HVOLT.INTERNAL is a registry row"),
        }
    }

    /// The code as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The exit status this code maps to.
    pub fn exit(&self) -> Exit {
        self.spec.exit
    }

    /// The stage this code is attributed to.
    pub fn stage(&self) -> Stage {
        self.spec.stage
    }

    /// Whether a caller may retry the same command unchanged.
    pub fn retryable(&self) -> bool {
        self.spec.retryable
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Serialize for Code {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

/// A code whose family is not registered, keeping the text so the caller can report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCode {
    text: String,
}

impl UnknownCode {
    /// The text that was refused.
    pub fn text(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for UnknownCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unregistered error code: {}", self.text)
    }
}

impl std::error::Error for UnknownCode {}

/// A dotted identifier of upper-case segments: `DEVICE.FILE`, `BUILD.ARKTS.10605008`.
fn is_well_formed(text: &str) -> bool {
    if text.is_empty() || text.starts_with('.') || text.ends_with('.') || text.contains("..") {
        return false;
    }
    text.split('.').all(|segment| {
        segment
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

/// The longest row whose prefix ends where `text` ends or on a segment boundary.
fn spec_of(text: &str) -> Option<&'static CodeSpec> {
    CODES
        .iter()
        .filter(|row| {
            text == row.prefix
                || text
                    .strip_prefix(row.prefix)
                    .is_some_and(|rest| rest.starts_with('.'))
        })
        .max_by_key(|row| row.prefix.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_usable() {
        for row in CODES {
            assert_ne!(
                row.exit,
                Exit::Success,
                "{} must not map to success",
                row.prefix
            );
            assert!(
                is_well_formed(row.prefix),
                "{} is not a well-formed prefix",
                row.prefix
            );
        }
        let mut prefixes: Vec<&str> = CODES.iter().map(|row| row.prefix).collect();
        let count = prefixes.len();
        prefixes.sort_unstable();
        prefixes.dedup();
        assert_eq!(prefixes.len(), count, "duplicate prefix in CODES");
    }

    #[test]
    fn a_family_row_covers_its_children() {
        let code = Code::new("DEVICE.TRANSPORT.CONNECT").expect("registered family");
        assert_eq!(code.stage(), Stage::Transport);
        assert_eq!(code.exit(), Exit::Transport);
        assert!(code.retryable());
        assert_eq!(code.as_str(), "DEVICE.TRANSPORT.CONNECT");
    }

    #[test]
    fn the_longest_prefix_wins() {
        let code = Code::new("DEVICE.TRANSPORT.TIMEOUT").expect("registered family");
        assert_eq!(code.exit().as_i32(), 7);
        assert_eq!(code.exit(), Exit::Timeout);
    }

    #[test]
    fn a_prefix_must_end_on_a_segment_boundary() {
        assert!(Code::new("DEVICE.TRANSPORTER").is_err());
    }

    #[test]
    fn an_upstream_native_id_rides_the_family() {
        let code = Code::new("BUILD.ARKTS.10605008").expect("registered family");
        assert_eq!(code.stage(), Stage::Compile);
        assert_eq!(code.exit(), Exit::Failed);
        assert!(!code.retryable());
    }

    #[test]
    fn an_unknown_family_keeps_its_text() {
        let unknown = Code::new("NOPE.THING").expect_err("family is not registered");
        assert_eq!(unknown.text(), "NOPE.THING");
        assert_eq!(unknown.to_string(), "unregistered error code: NOPE.THING");
    }

    #[test]
    fn a_malformed_identifier_is_refused_under_a_known_family() {
        for text in [
            "CLI..USAGE",
            "CLI.USAGE.",
            ".CLI.USAGE",
            "cli.usage",
            "CLI.US AGE",
            "",
        ] {
            assert!(Code::new(text).is_err(), "{text:?} must be refused");
        }
    }

    #[test]
    fn a_config_failure_is_a_precondition_in_resolve() {
        let code = Code::new("BUILD.CONFIG.MISSING").expect("registered family");
        assert_eq!(code.stage(), Stage::Resolve);
        assert_eq!(code.exit(), Exit::Precondition);
        assert_eq!(code.exit().as_i32(), 4);
        assert!(!code.retryable());
    }

    #[test]
    fn a_resolve_failure_is_a_precondition_in_resolve() {
        let code = Code::new("BUILD.RESOLVE.DEPENDENCY").expect("registered family");
        assert_eq!(code.stage(), Stage::Resolve);
        assert_eq!(code.exit(), Exit::Precondition);
        assert_eq!(code.exit().as_i32(), 4);
        assert!(!code.retryable());
    }

    #[test]
    fn the_internal_fallback_is_registered() {
        let code = Code::internal();
        assert_eq!(code.as_str(), "HVOLT.INTERNAL");
        assert_eq!(code.exit(), Exit::Internal);
        assert_eq!(code.stage(), Stage::Internal);
    }

    #[test]
    fn exit_values_follow_the_frozen_table() {
        let table = [
            (Exit::Success, 0),
            (Exit::Internal, 1),
            (Exit::Usage, 2),
            (Exit::NotFound, 3),
            (Exit::Precondition, 4),
            (Exit::Failed, 5),
            (Exit::Transport, 6),
            (Exit::Timeout, 7),
            (Exit::Interrupted, 130),
        ];
        for (exit, want) in table {
            assert_eq!(exit.as_i32(), want, "{exit:?}");
        }
    }

    #[test]
    fn stages_serialise_as_their_identifier() {
        let stages = [
            Stage::Usage,
            Stage::Resolve,
            Stage::Native,
            Stage::Imports,
            Stage::Compile,
            Stage::Pack,
            Stage::Sign,
            Stage::Transport,
            Stage::Remote,
            Stage::Io,
            Stage::Internal,
        ];
        for stage in stages {
            let json = serde_json::to_string(&stage).expect("stage serialises");
            assert_eq!(json, format!("\"{}\"", stage.as_str()));
        }
    }

    #[test]
    fn a_code_serialises_as_its_text() {
        let code = Code::new("BUILD.ARKTS.10605008").expect("registered family");
        assert_eq!(
            serde_json::to_string(&code).expect("code serialises"),
            "\"BUILD.ARKTS.10605008\""
        );
    }
}
