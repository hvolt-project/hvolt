//! The single-task input licence.
//!
//! One `hvolt test --allow-input` invocation grants exactly one `InputLicense`. Every injection
//! (UI input step or monkey suite) must receive `&mut InputLicense`; the constructor is only
//! reachable through [`InputLicense::grant`], which the runner calls once after the CLI flag was
//! seen and after planning. There is no per-command prompt and no `device ui input` path.

use std::time::{Duration, Instant};

use crate::support::result::Error;

use super::code;

/// The caps one run carries. `[test.input]` fills them; the CLI may tighten `max_ops`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) max_ops: u32,
    pub(crate) min_interval: Duration,
    pub(crate) max_duration: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_ops: 200,
            min_interval: Duration::from_millis(500),
            max_duration: Duration::from_secs(600),
        }
    }
}

/// One granted licence. Not `Clone`: copying it would let two code paths spend one grant.
#[derive(Debug)]
pub(crate) struct InputLicense {
    task_id: String,
    bundle: String,
    window_id: Option<u32>,
    granted_at: Instant,
    expires_at: Instant,
    max_ops: u32,
    ops_used: u32,
    sensitive_ops: u32,
    min_interval: Duration,
    last_op: Option<Instant>,
}

impl InputLicense {
    /// Grant the run's only licence. Called once, from `execute`, after planning accepted the
    /// declaration and the CLI asked for input.
    pub(crate) fn grant(task_id: &str, bundle: &str, limits: Limits, now: Instant) -> Self {
        Self {
            task_id: task_id.to_string(),
            bundle: bundle.to_string(),
            window_id: None,
            granted_at: now,
            expires_at: now + limits.max_duration,
            max_ops: limits.max_ops,
            ops_used: 0,
            sensitive_ops: 0,
            min_interval: limits.min_interval,
            last_op: None,
        }
    }

    pub(crate) fn task_id(&self) -> &str {
        &self.task_id
    }

    pub(crate) fn bundle(&self) -> &str {
        &self.bundle
    }

    pub(crate) fn set_window_id(&mut self, window_id: u32) {
        self.window_id = Some(window_id);
    }

    pub(crate) fn ops_used(&self) -> u32 {
        self.ops_used
    }

    pub(crate) fn max_ops(&self) -> u32 {
        self.max_ops
    }

    pub(crate) fn sensitive_ops(&self) -> u32 {
        self.sensitive_ops
    }

    /// Spend one operation. Enforces expiry, the op budget and the inter-op interval.
    pub(crate) fn charge(&mut self, sensitive: bool, now: Instant) -> Result<u32, Error> {
        self.check(now)?;
        if let Some(last) = self.last_op {
            let next = last + self.min_interval;
            if now < next {
                return Err(Error::new(
                    code("TEST.LICENSE.EXHAUSTED"),
                    format!(
                        "input interval is {} ms; {} ms short",
                        self.min_interval.as_millis(),
                        (next - now).as_millis()
                    ),
                ));
            }
        }
        self.ops_used += 1;
        if sensitive {
            self.sensitive_ops += 1;
        }
        self.last_op = Some(now);
        Ok(self.ops_used)
    }

    /// The non-spending half of [`Self::charge`], used before a device call.
    pub(crate) fn check(&self, now: Instant) -> Result<(), Error> {
        if now >= self.expires_at {
            return Err(Error::new(
                code("TEST.LICENSE.EXHAUSTED"),
                format!(
                    "the licence granted at the start of the run has expired ({:?} budget)",
                    self.expires_at.duration_since(self.granted_at)
                ),
            ));
        }
        if self.ops_used >= self.max_ops {
            return Err(Error::new(
                code("TEST.LICENSE.EXHAUSTED"),
                format!("the run used its {} input operation(s)", self.max_ops),
            ));
        }
        Ok(())
    }
}

/// The refusal a declaration earns when it asks for input and the run was not granted any.
pub(crate) fn not_granted(index: usize, action: &str) -> Error {
    Error::new(
        code("TEST.LICENSE.NOT_GRANTED"),
        format!(
            "step {index} (`{action}`) needs input injection; run `hvolt test --allow-input` to grant this one run"
        ),
    )
}

/// The same refusal for a whole monkey suite.
pub(crate) fn not_granted_suite(suite: &str) -> Error {
    Error::new(
        code("TEST.LICENSE.NOT_GRANTED"),
        format!(
            "suite {suite:?} runs monkey input; run `hvolt test --allow-input` to grant this one run"
        ),
    )
}
