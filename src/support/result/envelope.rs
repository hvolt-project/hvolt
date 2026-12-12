// envelope: the result object one command answers with, shared by `--json` and the embedder.
//
// `hvolt.result/v1` is one shape for every command: the command's own payload under `data`, the
// evidence under `diagnostics`, and the terminal failure under `error`. `ok` and `exit_code` are
// derived, never set, so a producer cannot publish an object that says it succeeded while
// carrying a failure — the two answers come from one field.
//
// The stage and artifact objects keep the spelling `ffi::report` already emits (`id`/`ms`/`ok`,
// `path`/`bytes`), so an existing embedder reads the same keys after the switch.

use serde::ser::{Serialize, SerializeStruct, Serializer};
use serde_json::Value;

use super::diagnostic::Diagnostic;
use super::error::Error;
use super::RESULT_SCHEMA_V1;

/// One finished stage: the stable identifier, how long it took, and whether it succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageRecord {
    id: String,
    ms: u64,
    ok: bool,
}

impl StageRecord {
    pub fn new(id: impl Into<String>, ms: u64, ok: bool) -> Self {
        Self {
            id: id.into(),
            ms,
            ok,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn ms(&self) -> u64 {
        self.ms
    }

    pub fn ok(&self) -> bool {
        self.ok
    }
}

impl Serialize for StageRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("StageRecord", 3)?;
        out.serialize_field("id", &self.id)?;
        out.serialize_field("ms", &self.ms)?;
        out.serialize_field("ok", &self.ok)?;
        out.end()
    }
}

/// One file the command wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    path: String,
    bytes: u64,
}

impl Artifact {
    pub fn new(path: impl Into<String>, bytes: u64) -> Self {
        Self {
            path: path.into(),
            bytes,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Serialize for Artifact {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Artifact", 2)?;
        out.serialize_field("path", &self.path)?;
        out.serialize_field("bytes", &self.bytes)?;
        out.end()
    }
}

/// The result object. Build it while the command runs, then serialise it once.
///
/// `fail` may be called once; a second call replaces the first, because a command stops once.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    command: String,
    duration_ms: u64,
    data: Option<Value>,
    diagnostics: Vec<Diagnostic>,
    stages: Vec<StageRecord>,
    artifacts: Vec<Artifact>,
    error: Option<Error>,
}

impl Envelope {
    /// An empty, successful result for `command` (the registry's dotted id, e.g. `hap.info`).
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            duration_ms: 0,
            data: None,
            diagnostics: Vec::new(),
            stages: Vec::new(),
            artifacts: Vec::new(),
            error: None,
        }
    }

    pub fn with_duration_ms(mut self, duration_ms: u64) -> Self {
        self.duration_ms = duration_ms;
        self
    }

    /// The command's own payload. Absent on failure: a half-filled `data` reads as a result.
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn with_stage(mut self, stage: StageRecord) -> Self {
        self.stages.push(stage);
        self
    }

    pub fn with_diagnostic(mut self, diagnostic: Diagnostic) -> Self {
        self.diagnostics.push(diagnostic);
        self
    }

    pub fn with_artifact(mut self, artifact: Artifact) -> Self {
        self.artifacts.push(artifact);
        self
    }

    /// Record the terminal failure. `ok` and `exit_code` follow from it.
    pub fn fail(mut self, error: Error) -> Self {
        self.error = Some(error);
        self
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    /// Whether the command finished what it was asked to do.
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }

    /// The status the process returns; 0 exactly when `ok` is true.
    pub fn exit_code(&self) -> i32 {
        match &self.error {
            Some(error) => error.exit_code(),
            None => 0,
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub fn data(&self) -> Option<&Value> {
        self.data.as_ref()
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn stages(&self) -> &[StageRecord] {
        &self.stages
    }

    pub fn artifacts(&self) -> &[Artifact] {
        &self.artifacts
    }

    pub fn error(&self) -> Option<&Error> {
        self.error.as_ref()
    }
}

impl Serialize for Envelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Envelope", 10)?;
        out.serialize_field("schema", RESULT_SCHEMA_V1)?;
        out.serialize_field("command", &self.command)?;
        out.serialize_field("ok", &self.ok())?;
        out.serialize_field("exit_code", &self.exit_code())?;
        out.serialize_field("duration_ms", &self.duration_ms)?;
        out.serialize_field("data", &self.data)?;
        out.serialize_field("diagnostics", &self.diagnostics)?;
        out.serialize_field("error", &self.error)?;
        out.serialize_field("stages", &self.stages)?;
        out.serialize_field("artifacts", &self.artifacts)?;
        out.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::result::code::Code;
    use crate::support::result::diagnostic::Severity;

    fn code(text: &str) -> Code {
        Code::new(text).expect("registered family")
    }

    #[test]
    fn the_empty_envelope_pins_the_contract() {
        let envelope = Envelope::new("device.app.info");
        assert_eq!(
            serde_json::to_string(&envelope).expect("envelope serialises"),
            concat!(
                r#"{"schema":"hvolt.result/v1","command":"device.app.info","ok":true,"exit_code":0,"#,
                r#""duration_ms":0,"data":null,"diagnostics":[],"error":null,"stages":[],"#,
                r#""artifacts":[]}"#
            )
        );
    }

    #[test]
    fn a_failure_flips_ok_and_the_exit_status_together() {
        let envelope = Envelope::new("device.file.pull").fail(Error::new(
            code("DEVICE.NOT_CONFIGURED"),
            "no device configured",
        ));
        assert!(!envelope.ok());
        assert_eq!(envelope.exit_code(), 3);
        let value = serde_json::to_value(&envelope).expect("json");
        assert_eq!(value["ok"], serde_json::Value::Bool(false));
        assert_eq!(value["exit_code"], 3);
        assert_eq!(value["error"]["code"], "DEVICE.NOT_CONFIGURED");
        assert_eq!(value["error"]["stage"], "resolve");
    }

    #[test]
    fn a_warning_alone_does_not_fail_the_command() {
        let envelope = Envelope::new("build")
            .with_diagnostic(Diagnostic::warning(code("BUILD.ARKTS"), "see the FAQ"));
        assert!(envelope.ok());
        assert_eq!(envelope.exit_code(), 0);
        assert_eq!(envelope.diagnostics().len(), 1);
        assert_eq!(envelope.diagnostics()[0].severity(), Severity::Warning);
    }

    #[test]
    fn stages_and_artifacts_keep_the_report_spelling() {
        let envelope = Envelope::new("build")
            .with_stage(StageRecord::new("compile", 7903, true))
            .with_artifact(Artifact::new("build/entry-default-signed.hap", 48213));
        let value = serde_json::to_value(&envelope).expect("json");
        assert_eq!(
            value["stages"],
            serde_json::json!([{"id": "compile", "ms": 7903, "ok": true}])
        );
        assert_eq!(
            value["artifacts"],
            serde_json::json!([{"path": "build/entry-default-signed.hap", "bytes": 48213}])
        );
    }

    #[test]
    fn the_payload_sits_under_data_and_only_when_set() {
        let envelope =
            Envelope::new("skill.list").with_data(serde_json::json!({"version": "26.0.0-9"}));
        assert_eq!(
            envelope.data(),
            Some(&serde_json::json!({"version": "26.0.0-9"}))
        );
        assert_eq!(
            serde_json::to_value(&envelope).expect("json")["schema"],
            "hvolt.result/v1"
        );
    }

    #[test]
    fn the_last_failure_wins() {
        let envelope = Envelope::new("build")
            .fail(Error::new(code("BUILD.ARKTS"), "first"))
            .fail(Error::new(code("DEVICE.TRANSPORT"), "second"));
        assert_eq!(envelope.error().expect("error").to_string(), "second");
        assert_eq!(envelope.exit_code(), 6);
    }

    #[test]
    fn a_missing_error_is_reported_as_none_not_as_success() {
        let envelope = Envelope::new("doctor");
        assert_eq!(
            serde_json::to_value(&envelope).expect("json")["error"],
            serde_json::Value::Null
        );
        assert!(envelope.error().is_none());
    }
}
