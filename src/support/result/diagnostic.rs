// diagnostic: one structured finding — what happened, where, from which cause, and what to do.
//
// The object below is the only place a finding is described. A human line, a JSON array entry and
// a JSONL event all read these fields; none of them re-derives a fact from printed text. Severity,
// stage and retryability default from the code's registry row, so a finding cannot be emitted with
// facts that contradict its code unless the call site overrides them on purpose.

use serde::ser::{Serialize, SerializeStruct, Serializer};

use super::code::{Code, Stage};

/// How loud a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Severity {
    Error,
    Warning,
    Note,
}

impl Severity {
    /// The identifier the result JSON carries.
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        }
    }
}

impl Serialize for Severity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// Where a failure came from, so a consumer knows what kind of detail to expect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CauseKind {
    /// An upstream tool reported it; `native_code` carries that tool's own identifier.
    Upstream,
    /// A local filesystem or OS operation failed.
    Io,
    /// The device wire protocol failed.
    Protocol,
    /// A spawned process exited unsuccessfully.
    Process,
    /// A value could not be read in the shape it was expected to have.
    Parse,
}

impl CauseKind {
    /// The identifier the result JSON carries.
    pub fn as_str(&self) -> &'static str {
        match self {
            CauseKind::Upstream => "upstream",
            CauseKind::Io => "io",
            CauseKind::Protocol => "protocol",
            CauseKind::Process => "process",
            CauseKind::Parse => "parse",
        }
    }
}

impl Serialize for CauseKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The underlying reason, kept apart from the message a reader sees.
///
/// `detail` is the innermost original text — an OS error string, a protocol token, an upstream
/// diagnostic's own words — so a failure never degrades into a paraphrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cause {
    kind: CauseKind,
    detail: String,
    native_code: Option<String>,
}

impl Cause {
    pub fn new(kind: CauseKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
            native_code: None,
        }
    }

    /// A cause an upstream tool reported, with that tool's own code.
    pub fn upstream(native_code: impl Into<String>) -> Self {
        let native_code = native_code.into();
        Self {
            kind: CauseKind::Upstream,
            detail: native_code.clone(),
            native_code: Some(native_code),
        }
    }

    pub fn kind(&self) -> CauseKind {
        self.kind
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    pub fn native_code(&self) -> Option<&str> {
        self.native_code.as_deref()
    }
}

impl Serialize for Cause {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Cause", 3)?;
        out.serialize_field("kind", &self.kind)?;
        out.serialize_field("detail", &self.detail)?;
        out.serialize_field("native_code", &self.native_code)?;
        out.end()
    }
}

/// What kind of help a hint offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HintKind {
    /// A command the reader can run next.
    Action,
    /// A concrete correction to what was written.
    Suggestion,
    /// A document to read.
    Doc,
}

impl HintKind {
    /// The identifier the result JSON carries.
    pub fn as_str(&self) -> &'static str {
        match self {
            HintKind::Action => "action",
            HintKind::Suggestion => "suggestion",
            HintKind::Doc => "doc",
        }
    }
}

impl Serialize for HintKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// A command a hint points at. `argv` is a complete invocation, so a caller can run it as-is
/// instead of translating prose into arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    argv: Vec<String>,
}

impl Action {
    pub fn new(argv: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            argv: argv.into_iter().map(Into::into).collect(),
        }
    }

    pub fn argv(&self) -> &[String] {
        &self.argv
    }
}

impl Serialize for Action {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Action", 1)?;
        out.serialize_field("argv", &self.argv)?;
        out.end()
    }
}

/// The repair advice attached to a finding.
///
/// A hint exists only when the code's row justifies one; a guess is worse than no hint, so an
/// empty hint is never constructed here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    kind: HintKind,
    text: String,
    action: Option<Action>,
}

impl Hint {
    /// A hint whose text names a command that is also given as `action`.
    pub fn action(text: impl Into<String>, action: Action) -> Self {
        Self {
            kind: HintKind::Action,
            text: text.into(),
            action: Some(action),
        }
    }

    /// A hint that corrects what the reader wrote, with no command to run.
    pub fn suggestion(text: impl Into<String>) -> Self {
        Self {
            kind: HintKind::Suggestion,
            text: text.into(),
            action: None,
        }
    }

    /// A hint that points at documentation.
    pub fn doc(text: impl Into<String>) -> Self {
        Self {
            kind: HintKind::Doc,
            text: text.into(),
            action: None,
        }
    }

    pub fn kind(&self) -> HintKind {
        self.kind
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl Serialize for Hint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Hint", 3)?;
        out.serialize_field("kind", &self.kind)?;
        out.serialize_field("text", &self.text)?;
        out.serialize_field("action", &self.action)?;
        out.end()
    }
}

/// One finding: the code, how loud it is, where it is, why it happened and what to do about it.
///
/// `line` and `column` are 1-based and 0 means "no position": a finding that belongs to the file
/// as a whole leaves them zero and a renderer prints a dash, which is the form the ArkTS golden
/// files already use. `ambiguous` keeps the existing meaning it has in `compile::diagnostics`:
/// the file was named by base name only and more than one staged file matched, so a consumer may
/// list it but must not mark a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    code: Code,
    severity: Severity,
    stage: Stage,
    file: Option<String>,
    line: u32,
    column: u32,
    message: String,
    cause: Option<Cause>,
    hint: Option<Hint>,
    retryable: bool,
    ambiguous: bool,
}

impl Diagnostic {
    /// A finding whose severity, stage and retryability come from the code's registry row.
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            stage: code.stage(),
            retryable: code.retryable(),
            code,
            severity: Severity::Error,
            file: None,
            line: 0,
            column: 0,
            message: message.into(),
            cause: None,
            hint: None,
            ambiguous: false,
        }
    }

    /// A finding that reports without failing the command.
    pub fn warning(code: Code, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::new(code, message)
        }
    }

    /// Attach a position. `line` and `column` are 1-based.
    pub fn at(mut self, file: impl Into<String>, line: u32, column: u32) -> Self {
        self.file = Some(file.into());
        self.line = line;
        self.column = column;
        self
    }

    /// Attach the underlying reason. The last cause written wins, so the innermost one is kept:
    /// intermediate context belongs in `message`, not in a chain nobody serialises.
    pub fn cause(mut self, cause: Cause) -> Self {
        self.cause = Some(cause);
        self
    }

    /// Attach the repair advice.
    pub fn hint(mut self, hint: Hint) -> Self {
        self.hint = Some(hint);
        self
    }

    /// Override the retryability the registry row implies.
    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// Mark a finding whose file name did not resolve to exactly one staged file.
    pub fn ambiguous(mut self, ambiguous: bool) -> Self {
        self.ambiguous = ambiguous;
        self
    }

    pub fn code(&self) -> &Code {
        &self.code
    }

    pub fn severity(&self) -> Severity {
        self.severity
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// The repair advice, when the producer gave one.
    pub fn repair_hint(&self) -> Option<&Hint> {
        self.hint.as_ref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn file(&self) -> Option<&str> {
        self.file.as_deref()
    }

    pub fn line(&self) -> u32 {
        self.line
    }

    pub fn column(&self) -> u32 {
        self.column
    }
}

impl Serialize for Diagnostic {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Diagnostic", 11)?;
        out.serialize_field("code", &self.code)?;
        out.serialize_field("severity", &self.severity)?;
        out.serialize_field("stage", &self.stage)?;
        out.serialize_field("file", &self.file)?;
        out.serialize_field("line", &self.line)?;
        out.serialize_field("column", &self.column)?;
        out.serialize_field("message", &self.message)?;
        out.serialize_field("cause", &self.cause)?;
        out.serialize_field("hint", &self.hint)?;
        out.serialize_field("retryable", &self.retryable)?;
        out.serialize_field("ambiguous", &self.ambiguous)?;
        out.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> Code {
        Code::new(text).expect("registered family")
    }

    #[test]
    fn the_json_carries_exactly_the_contract_fields() {
        let diagnostic = Diagnostic::new(code("BUILD.ARKTS.10605008"), "unexpected token");
        let value = serde_json::to_value(&diagnostic).expect("diagnostic serialises");
        let mut keys: Vec<&str> = value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "ambiguous",
                "cause",
                "code",
                "column",
                "file",
                "hint",
                "line",
                "message",
                "retryable",
                "severity",
                "stage",
            ]
        );
    }

    #[test]
    fn defaults_come_from_the_registry_row() {
        let diagnostic = Diagnostic::new(code("DEVICE.TRANSPORT.CONNECT"), "connect refused");
        assert_eq!(diagnostic.severity(), Severity::Error);
        assert_eq!(diagnostic.stage(), Stage::Transport);
        assert_eq!(
            serde_json::to_value(&diagnostic).expect("json")["retryable"],
            serde_json::Value::Bool(true)
        );
        assert_eq!(diagnostic.line(), 0);
        assert_eq!(diagnostic.file(), None);
    }

    #[test]
    fn a_position_and_a_cause_land_in_their_fields() {
        let diagnostic = Diagnostic::new(code("BUILD.ARKTS.10605008"), "unexpected token")
            .at("ets/pages/Index.ets", 6, 20)
            .cause(Cause::upstream("10605008"));
        let value = serde_json::to_value(&diagnostic).expect("json");
        assert_eq!(value["file"], "ets/pages/Index.ets");
        assert_eq!(value["line"], 6);
        assert_eq!(value["column"], 20);
        assert_eq!(value["cause"]["kind"], "upstream");
        assert_eq!(value["cause"]["native_code"], "10605008");
        assert_eq!(value["cause"]["detail"], "10605008");
    }

    #[test]
    fn the_last_cause_written_is_the_one_kept() {
        let diagnostic = Diagnostic::new(code("IO"), "write failed")
            .cause(Cause::new(CauseKind::Io, "outer context"))
            .cause(Cause::new(
                CauseKind::Io,
                "No such file or directory (os error 2)",
            ));
        let value = serde_json::to_value(&diagnostic).expect("json");
        assert_eq!(
            value["cause"]["detail"],
            "No such file or directory (os error 2)"
        );
    }

    #[test]
    fn a_hint_carries_an_invocation_verbatim() {
        let diagnostic =
            Diagnostic::new(code("DEVICE.NOT_CONFIGURED"), "no device").hint(Hint::action(
                "connect a device first",
                Action::new(["hvolt", "device", "connect"]),
            ));
        let value = serde_json::to_value(&diagnostic).expect("json");
        assert_eq!(value["hint"]["kind"], "action");
        assert_eq!(value["hint"]["text"], "connect a device first");
        assert_eq!(
            value["hint"]["action"]["argv"],
            serde_json::json!(["hvolt", "device", "connect"])
        );
    }

    #[test]
    fn a_warning_keeps_the_code_but_not_the_severity() {
        let diagnostic = Diagnostic::warning(code("BUILD.ARKTS"), "for details see the FAQ");
        assert_eq!(diagnostic.severity(), Severity::Warning);
        assert_eq!(diagnostic.code().as_str(), "BUILD.ARKTS");
        assert_eq!(
            serde_json::to_value(&diagnostic).expect("json")["severity"],
            "warning"
        );
    }

    #[test]
    fn retryability_and_ambiguity_can_be_overridden() {
        let diagnostic = Diagnostic::new(code("DEVICE.TRANSPORT"), "connect refused")
            .retryable(false)
            .ambiguous(true);
        let value = serde_json::to_value(&diagnostic).expect("json");
        assert_eq!(value["retryable"], serde_json::Value::Bool(false));
        assert_eq!(value["ambiguous"], serde_json::Value::Bool(true));
    }

    #[test]
    fn a_finding_without_a_position_leaves_nulls_and_zeros() {
        let diagnostic = Diagnostic::new(code("HVOLT.INTERNAL"), "bug");
        let value = serde_json::to_value(&diagnostic).expect("json");
        assert_eq!(value["file"], serde_json::Value::Null);
        assert_eq!(value["cause"], serde_json::Value::Null);
        assert_eq!(value["hint"], serde_json::Value::Null);
        assert_eq!(value["stage"], "internal");
    }

    #[test]
    fn severities_serialise_as_their_identifier() {
        for severity in [Severity::Error, Severity::Warning, Severity::Note] {
            assert_eq!(
                serde_json::to_string(&severity).expect("severity serialises"),
                format!("\"{}\"", severity.as_str())
            );
        }
    }
}
