// error: the one failure a command returns, as distinct from the findings it reports along the way.
//
// A command may report many diagnostics and still succeed; it returns exactly one `Error` when it
// stops. The type is a newtype over the terminal diagnostic, so the JSON of a failure and the
// JSON of a diagnostic cannot drift: there is one serialisation, in `diagnostic`.
//
// Severity is fixed to error by construction — `Error::new` builds the diagnostic through
// `Diagnostic::new`, and neither this type nor its constructors offer a way to lower it.

use std::fmt;

use serde::ser::{Serialize, Serializer};

use super::code::{Code, UnknownCode};
use super::diagnostic::{Cause, Diagnostic, Hint};

/// Why a command stopped.
///
/// The finding lives behind a box because a `Result` is the common return type of every command:
/// a 200-byte `Err` variant would inflate each of them, and a failure is rare enough that the
/// allocation costs nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    primary: Box<Diagnostic>,
}

impl Error {
    /// The failure a command returns. Stage and retryability follow the code's registry row.
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            primary: Box::new(Diagnostic::new(code, message)),
        }
    }

    /// Attach the position the failure belongs to. `line` and `column` are 1-based.
    pub fn at(mut self, file: impl Into<String>, line: u32, column: u32) -> Self {
        let primary = *self.primary;
        self.primary = Box::new(primary.at(file, line, column));
        self
    }

    /// Attach the underlying reason; the last one written wins, so the innermost is kept.
    pub fn cause(mut self, cause: Cause) -> Self {
        let primary = *self.primary;
        self.primary = Box::new(primary.cause(cause));
        self
    }

    /// Attach the repair advice.
    pub fn hint(mut self, hint: Hint) -> Self {
        let primary = *self.primary;
        self.primary = Box::new(primary.hint(hint));
        self
    }

    /// Override the retryability the registry row implies.
    pub fn retryable(mut self, retryable: bool) -> Self {
        let primary = *self.primary;
        self.primary = Box::new(primary.retryable(retryable));
        self
    }

    /// Mark a failure whose file name did not resolve to exactly one staged file.
    pub fn ambiguous(mut self, ambiguous: bool) -> Self {
        let primary = *self.primary;
        self.primary = Box::new(primary.ambiguous(ambiguous));
        self
    }

    /// The status the process returns for this failure.
    pub fn exit_code(&self) -> i32 {
        self.primary.code().exit().as_i32()
    }

    /// The terminal finding, for a caller that reports rather than returns.
    pub fn diagnostic(&self) -> &Diagnostic {
        self.primary.as_ref()
    }

    /// The terminal finding, by value.
    pub fn into_diagnostic(self) -> Diagnostic {
        *self.primary
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.primary.message())
    }
}

impl std::error::Error for Error {}

impl Serialize for Error {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.primary.as_ref().serialize(serializer)
    }
}

/// A code the registry does not know becomes the internal fallback rather than a panic: a command
/// must still answer with a well-formed result when its own registry is incomplete. The refused
/// text survives in the cause, so the defect is visible in the output instead of being dropped.
impl From<UnknownCode> for Error {
    fn from(unknown: UnknownCode) -> Self {
        Self::new(
            Code::internal(),
            "an error code outside the registry was used",
        )
        .cause(Cause::new(
            super::diagnostic::CauseKind::Parse,
            unknown.text(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> Code {
        Code::new(text).expect("registered family")
    }

    #[test]
    fn the_display_is_the_message_and_nothing_else() {
        let error = Error::new(code("DEVICE.TRANSPORT.CONNECT"), "connect refused");
        assert_eq!(error.to_string(), "connect refused");
    }

    #[test]
    fn the_exit_status_comes_from_the_code() {
        assert_eq!(Error::new(code("CLI.USAGE"), "bad flag").exit_code(), 2);
        assert_eq!(
            Error::new(code("DEVICE.TRANSPORT.TIMEOUT"), "read timed out").exit_code(),
            7
        );
        assert_eq!(
            Error::new(code("DEVICE.REMOTE.REJECTED"), "install refused").exit_code(),
            5
        );
    }

    #[test]
    fn the_json_is_the_terminal_diagnostic() {
        let error = Error::new(code("BUILD.ARKTS.10605008"), "unexpected token")
            .at("ets/pages/Index.ets", 6, 20)
            .cause(Cause::upstream("10605008"));
        assert_eq!(
            serde_json::to_value(&error).expect("error serialises"),
            serde_json::to_value(error.diagnostic()).expect("diagnostic serialises")
        );
    }

    #[test]
    fn the_terminal_finding_is_always_an_error() {
        let error = Error::new(code("BUILD.ARKTS"), "compile failed");
        assert_eq!(
            serde_json::to_value(&error).expect("json")["severity"],
            "error"
        );
    }

    #[test]
    fn a_retryable_code_can_be_marked_permanent() {
        let error = Error::new(code("DEVICE.TRANSPORT"), "connect refused").retryable(false);
        assert_eq!(
            serde_json::to_value(&error).expect("json")["retryable"],
            serde_json::Value::Bool(false)
        );
    }

    #[test]
    fn an_unknown_code_degrades_instead_of_panicking() {
        let unknown = Code::new("NOPE.THING").expect_err("family is not registered");
        let error = Error::from(unknown);
        assert_eq!(error.exit_code(), 1);
        let value = serde_json::to_value(&error).expect("json");
        assert_eq!(value["code"], "HVOLT.INTERNAL");
        assert_eq!(value["cause"]["kind"], "parse");
        assert_eq!(value["cause"]["detail"], "NOPE.THING");
    }

    #[test]
    fn an_unknown_code_propagates_with_the_question_mark() {
        fn build(text: &str) -> Result<(), Error> {
            let code = Code::new(text)?;
            Err(Error::new(code, "later failure"))
        }
        let error = build("NOPE.THING").expect_err("must fall back");
        assert_eq!(error.diagnostic().code().as_str(), "HVOLT.INTERNAL");
        assert_eq!(
            error.diagnostic().stage(),
            crate::support::result::Stage::Internal
        );
    }
}
