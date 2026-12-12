//! The run directory: one layout artifact per step, a manifest that pins every byte, and the
//! result object written last.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::support::result::Error;

use super::code;

/// One file this run produced: relative path, size and digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArtifactRecord {
    pub(crate) kind: String,
    pub(crate) path: String,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

/// Where one `hvolt test` invocation writes.
#[derive(Debug, Clone)]
pub(crate) struct TaskDir {
    root: PathBuf,
    id: String,
}

impl TaskDir {
    pub(crate) fn create(base: &Path) -> Result<Self, Error> {
        let id = task_id();
        let root = base.join(&id);
        std::fs::create_dir_all(root.join("steps")).map_err(|error| {
            Error::new(code("IO"), format!("create {}: {error}", root.display()))
        })?;
        Ok(Self { root, id })
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// `steps/00-assert_visible/layout.json`; the directory is created here.
    pub(crate) fn step_layout_path(&self, index: usize, action: &str) -> Result<PathBuf, Error> {
        let dir = self.root.join("steps").join(format!("{index:02}-{action}"));
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(code("IO"), format!("create {}: {error}", dir.display()))
        })?;
        Ok(dir.join("layout.json"))
    }

    /// `monkey/<suite>/fault-<id>.txt`: the fault record text kept as evidence.
    pub(crate) fn monkey_fault_path(&self, suite: &str, id: &str) -> Result<PathBuf, Error> {
        let dir = self.root.join("monkey").join(suite);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(code("IO"), format!("create {}: {error}", dir.display()))
        })?;
        Ok(dir.join(format!("fault-{id}.txt")))
    }

    /// `monkey/<suite>/report`: where a pulled `wukong` report tree lands.
    pub(crate) fn monkey_report_dir(&self, suite: &str) -> Result<PathBuf, Error> {
        let dir = self.root.join("monkey").join(suite).join("report");
        std::fs::create_dir_all(&dir).map_err(|error| {
            Error::new(code("IO"), format!("create {}: {error}", dir.display()))
        })?;
        Ok(dir)
    }

    /// Record an existing file. `bytes` is what the caller already holds for it, so the record
    /// and the digest describe the same buffer the assertion parsed.
    pub(crate) fn record(&self, kind: &str, absolute: &Path, bytes: &[u8]) -> ArtifactRecord {
        let relative = absolute
            .strip_prefix(&self.root)
            .unwrap_or(absolute)
            .to_string_lossy()
            .replace('\\', "/");
        ArtifactRecord {
            kind: kind.to_string(),
            path: relative,
            bytes: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        }
    }

    /// `result.json`, written after every step so a failed run still carries its own account.
    pub(crate) fn write_result(&self, data: &Value) -> Result<ArtifactRecord, Error> {
        let path = self.root.join("result.json");
        let bytes = serde_json::to_vec_pretty(data)
            .map_err(|error| Error::new(code("IO"), format!("serialize result: {error}")))?;
        write_atomic(&path, &bytes)?;
        Ok(self.record("result", &path, &bytes))
    }

    /// `manifest.json`: the artifact list with sizes and digests, plus the run's own identity.
    pub(crate) fn write_manifest(
        &self,
        task_id: &str,
        artifacts: &[ArtifactRecord],
    ) -> Result<PathBuf, Error> {
        let entries: Vec<Value> = artifacts
            .iter()
            .map(|artifact| {
                json!({
                    "kind": artifact.kind,
                    "path": artifact.path,
                    "bytes": artifact.bytes,
                    "sha256": artifact.sha256,
                })
            })
            .collect();
        let manifest = json!({
            "schema": "hvolt.test.manifest/v1",
            "task_id": task_id,
            "root": self.root.to_string_lossy(),
            "artifacts": entries,
        });
        let path = self.root.join("manifest.json");
        let bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|error| Error::new(code("IO"), format!("serialize manifest: {error}")))?;
        write_atomic(&path, &bytes)?;
        Ok(path)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let mut part = path.as_os_str().to_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    std::fs::write(&part, bytes)
        .map_err(|error| Error::new(code("IO"), format!("write {}: {error}", part.display())))?;
    std::fs::rename(&part, path).map_err(|error| {
        let _ = std::fs::remove_file(&part);
        Error::new(code("IO"), format!("rename {}: {error}", path.display()))
    })
}

/// `YYYYMMDDThhmmssZ-<pid>`: one directory per invocation, and two runs never share one.
fn task_id() -> String {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let stamp = crate::device::diag::utc_string(epoch)
        .trim_end_matches('Z')
        .replace(['-', ':'], "");
    format!("t{stamp}-{}", std::process::id())
}

/// Lower-case hex SHA-256.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
