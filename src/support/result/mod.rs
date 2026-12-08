// result: the output contract a command answers with — envelope, diagnostic, error, exit status
// and the JSONL event line.
//
// One definition serves both faces of the tool: the object `--json` prints and the envelope
// `hvolt_run` returns to the embedder. This module is `pub` where its siblings are `pub(crate)`
// because a later batch consumes the API before any command emits it, and reachability from
// outside the crate is also what keeps it free of `dead_code` suppression.
//
// Exit status is derived from the code registry in `code`, never written at a call site, and a
// diagnostic's stage and retryability come from the same row.

mod code;
mod diagnostic;
mod envelope;
mod error;
mod event;

pub use code::{Code, CodeSpec, Exit, Stage, UnknownCode, CODES};
pub use diagnostic::{Action, Cause, CauseKind, Diagnostic, Hint, HintKind, Severity};
pub use envelope::{Artifact, Envelope, StageRecord};
pub use error::Error;
pub use event::{Event, StageState, Summary};

/// The tag every result object carries.
pub const RESULT_SCHEMA_V1: &str = "hvolt.result/v1";

/// The tag every JSONL event line carries.
pub const EVENT_SCHEMA_V1: &str = "hvolt.event/v1";
