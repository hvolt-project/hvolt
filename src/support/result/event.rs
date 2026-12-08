// event: one line of the JSONL stream, and the terminal summary that closes it.
//
// Every line carries its own `schema` and `type`, so a truncated or concatenated log still says
// what each line is. `Summary` is a projection of the result envelope rather than a second tally:
// the counts it prints are computed from the envelope's diagnostics, so a stream and a result
// object cannot disagree about how many errors a run had.
//
// `run` deliberately carries no argv: `--p12-password` and its relatives would be written into
// a log that outlives the command.

use serde::ser::{Serialize, SerializeStruct, Serializer};

use super::diagnostic::{Diagnostic, Severity};
use super::envelope::{Artifact, Envelope};
use super::error::Error;
use super::EVENT_SCHEMA_V1;

/// Where a stage event sits in the stage's life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StageState {
    Start,
    Ok,
    Failed,
}

impl StageState {
    /// The identifier the event line carries.
    pub fn as_str(&self) -> &'static str {
        match self {
            StageState::Start => "start",
            StageState::Ok => "ok",
            StageState::Failed => "failed",
        }
    }
}

impl Serialize for StageState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// The error and warning counts a summary reports.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
struct Counts {
    error: usize,
    warning: usize,
}

/// The terminal line: the verdict, read from the envelope it closes.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    ok: bool,
    exit_code: i32,
    duration_ms: u64,
    counts: Counts,
    artifacts: Vec<Artifact>,
    error: Option<Error>,
}

impl Summary {
    /// Project `envelope` into the closing line of its stream.
    pub fn of(envelope: &Envelope) -> Self {
        let mut counts = Counts {
            error: 0,
            warning: 0,
        };
        for diagnostic in envelope.diagnostics() {
            match diagnostic.severity() {
                Severity::Error => counts.error += 1,
                Severity::Warning => counts.warning += 1,
                Severity::Note => {}
            }
        }
        Self {
            ok: envelope.ok(),
            exit_code: envelope.exit_code(),
            duration_ms: envelope.duration_ms(),
            counts,
            artifacts: envelope.artifacts().to_vec(),
            error: envelope.error().cloned(),
        }
    }

    pub fn ok(&self) -> bool {
        self.ok
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }
}

impl Serialize for Summary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Summary", 6)?;
        out.serialize_field("ok", &self.ok)?;
        out.serialize_field("exit_code", &self.exit_code)?;
        out.serialize_field("duration_ms", &self.duration_ms)?;
        out.serialize_field("diagnostics", &self.counts)?;
        out.serialize_field("artifacts", &self.artifacts)?;
        out.serialize_field("error", &self.error)?;
        out.end()
    }
}

/// One line of the stream.
///
/// The variants are the pipeline's own events. A domain that needs a line shape of its own (device
/// log records, for one) adds a variant here rather than writing a line by hand, so `schema` and
/// `type` keep one definition.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event {
    Run {
        command: String,
        pid: u32,
        started_at_unix_ms: u64,
    },
    Stage {
        id: String,
        state: StageState,
        ms: Option<u64>,
    },
    Diagnostic(Diagnostic),
    Progress {
        id: String,
        done: u64,
        total: u64,
        unit: &'static str,
    },
    Artifact(Artifact),
    Summary(Summary),
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Event::Run {
                command,
                pid,
                started_at_unix_ms,
            } => {
                let mut out = serializer.serialize_struct("Event", 5)?;
                out.serialize_field("schema", EVENT_SCHEMA_V1)?;
                out.serialize_field("type", "run")?;
                out.serialize_field("command", command)?;
                out.serialize_field("pid", pid)?;
                out.serialize_field("started_at_unix_ms", started_at_unix_ms)?;
                out.end()
            }
            Event::Stage { id, state, ms } => {
                let mut out = serializer.serialize_struct("Event", 5)?;
                out.serialize_field("schema", EVENT_SCHEMA_V1)?;
                out.serialize_field("type", "stage")?;
                out.serialize_field("id", id)?;
                out.serialize_field("state", state)?;
                out.serialize_field("ms", ms)?;
                out.end()
            }
            Event::Diagnostic(diagnostic) => {
                let mut out = serializer.serialize_struct("Event", 3)?;
                out.serialize_field("schema", EVENT_SCHEMA_V1)?;
                out.serialize_field("type", "diagnostic")?;
                out.serialize_field("diagnostic", diagnostic)?;
                out.end()
            }
            Event::Progress {
                id,
                done,
                total,
                unit,
            } => {
                let mut out = serializer.serialize_struct("Event", 6)?;
                out.serialize_field("schema", EVENT_SCHEMA_V1)?;
                out.serialize_field("type", "progress")?;
                out.serialize_field("id", id)?;
                out.serialize_field("done", done)?;
                out.serialize_field("total", total)?;
                out.serialize_field("unit", unit)?;
                out.end()
            }
            Event::Artifact(artifact) => {
                let mut out = serializer.serialize_struct("Event", 3)?;
                out.serialize_field("schema", EVENT_SCHEMA_V1)?;
                out.serialize_field("type", "artifact")?;
                out.serialize_field("artifact", artifact)?;
                out.end()
            }
            Event::Summary(summary) => {
                let mut out = serializer.serialize_struct("Event", 3)?;
                out.serialize_field("schema", EVENT_SCHEMA_V1)?;
                out.serialize_field("type", "summary")?;
                out.serialize_field("summary", summary)?;
                out.end()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::result::code::Code;
    use crate::support::result::envelope::StageRecord;

    fn code(text: &str) -> Code {
        Code::new(text).expect("registered family")
    }

    fn line(event: &Event) -> serde_json::Value {
        serde_json::to_value(event).expect("event serialises")
    }

    #[test]
    fn every_line_names_its_schema_and_type() {
        let lines = [
            (
                Event::Run {
                    command: "build".to_string(),
                    pid: 4711,
                    started_at_unix_ms: 1_765_170_011_000,
                },
                "run",
            ),
            (
                Event::Stage {
                    id: "compile".to_string(),
                    state: StageState::Start,
                    ms: None,
                },
                "stage",
            ),
            (
                Event::Diagnostic(Diagnostic::new(code("BUILD.ARKTS"), "failed")),
                "diagnostic",
            ),
            (
                Event::Progress {
                    id: "pack".to_string(),
                    done: 3,
                    total: 7,
                    unit: "hap",
                },
                "progress",
            ),
            (Event::Artifact(Artifact::new("out.hap", 48213)), "artifact"),
            (
                Event::Summary(Summary::of(&Envelope::new("build"))),
                "summary",
            ),
        ];
        for (event, want) in lines {
            let value = line(&event);
            assert_eq!(value["schema"], "hvolt.event/v1", "{want}");
            assert_eq!(value["type"], want, "{want}");
        }
    }

    #[test]
    fn a_stage_line_carries_its_own_state() {
        let start = line(&Event::Stage {
            id: "resolve".to_string(),
            state: StageState::Start,
            ms: None,
        });
        assert_eq!(start["id"], "resolve");
        assert_eq!(start["state"], "start");
        assert_eq!(start["ms"], serde_json::Value::Null);

        let done = line(&Event::Stage {
            id: "resolve".to_string(),
            state: StageState::Ok,
            ms: Some(11),
        });
        assert_eq!(done["state"], "ok");
        assert_eq!(done["ms"], 11);
    }

    #[test]
    fn the_summary_counts_the_envelope_it_closes() {
        let envelope = Envelope::new("build")
            .with_duration_ms(8421)
            .with_stage(StageRecord::new("compile", 7903, false))
            .with_diagnostic(Diagnostic::new(code("BUILD.ARKTS.10605008"), "one"))
            .with_diagnostic(Diagnostic::new(code("BUILD.ARKTS.10505001"), "two"))
            .with_diagnostic(Diagnostic::warning(code("BUILD.ARKTS"), "faq"))
            .fail(Error::new(code("BUILD.ARKTS"), "2 type error(s)"));
        let summary = line(&Event::Summary(Summary::of(&envelope)));
        assert_eq!(summary["summary"]["ok"], serde_json::Value::Bool(false));
        assert_eq!(summary["summary"]["exit_code"], 5);
        assert_eq!(summary["summary"]["duration_ms"], 8421);
        assert_eq!(summary["summary"]["diagnostics"]["error"], 2);
        assert_eq!(summary["summary"]["diagnostics"]["warning"], 1);
        assert_eq!(summary["summary"]["error"]["code"], "BUILD.ARKTS");
    }

    #[test]
    fn a_successful_summary_reports_zero_errors_and_no_failure() {
        let envelope = Envelope::new("skill.list");
        let summary = line(&Event::Summary(Summary::of(&envelope)));
        assert_eq!(summary["summary"]["ok"], serde_json::Value::Bool(true));
        assert_eq!(summary["summary"]["exit_code"], 0);
        assert_eq!(summary["summary"]["diagnostics"]["error"], 0);
        assert_eq!(summary["summary"]["error"], serde_json::Value::Null);
    }

    #[test]
    fn a_diagnostic_line_embeds_the_object_unchanged() {
        let diagnostic =
            Diagnostic::new(code("DEVICE.TRANSPORT.TIMEOUT"), "read timed out").retryable(true);
        let event = line(&Event::Diagnostic(diagnostic.clone()));
        assert_eq!(
            event["diagnostic"],
            serde_json::to_value(&diagnostic).expect("diagnostic serialises")
        );
    }

    #[test]
    fn stage_states_serialise_as_their_identifier() {
        for state in [StageState::Start, StageState::Ok, StageState::Failed] {
            assert_eq!(
                serde_json::to_string(&state).expect("state serialises"),
                format!("\"{}\"", state.as_str())
            );
        }
    }
}
