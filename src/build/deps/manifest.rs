//! The `oh-package.json5` a package project carries: its version and its scripts.
//!
//! `hvolt`'s own projects keep their configuration in `hvolt.toml` — a manifest is folded into
//! the toml when a project is migrated — but a versioned package (a HAR/HSP that is published,
//! and any project that still carries the file) needs the manifest for the two ohpm commands that
//! read and write it: `ohpm script` runs a `scripts` entry, `ohpm version` prints or bumps the
//! version. Those are the two commands this module serves, and it reads the file the reference
//! reads (`oh-package.json5`, falling back to `oh-package.json`), as JSON5 because DevEco writes
//! comments into it.
//!
//! `ohpm version` writes the file as `JSON.stringify(manifest, null, 2)` — plain JSON, two-space
//! indent, no trailing comment — so a bump here writes the same shape. The comments a json5 file
//! carried are therefore dropped by a bump, exactly as upstream drops them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A project's package manifest.
#[derive(Debug, Clone)]
pub(crate) struct PackageManifest {
    pub(crate) path: PathBuf,
    value: serde_json::Value,
}

impl PackageManifest {
    /// Locate the manifest: `oh-package.json5`, then `oh-package.json`.
    pub(crate) fn find(dir: &Path) -> Option<PathBuf> {
        for name in ["oh-package.json5", "oh-package.json"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    /// Read the manifest in `dir`.
    pub(crate) fn load(dir: &Path) -> Result<Self, String> {
        let path = Self::find(dir).ok_or_else(|| {
            format!(
                "no oh-package.json5 in {} (a package manifest names the project's own version \
                 and scripts; hvolt projects keep their configuration in hvolt.toml)",
                dir.display()
            )
        })?;
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let value: serde_json::Value =
            json5::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
        Ok(Self { path, value })
    }

    /// The package name.
    pub(crate) fn name(&self) -> String {
        self.value
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }

    /// The package version, when the manifest declares one.
    pub(crate) fn version(&self) -> Option<String> {
        self.value
            .get("version")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    /// The `scripts` table, keyed by script name.
    pub(crate) fn scripts(&self) -> BTreeMap<String, String> {
        self.value
            .get("scripts")
            .and_then(|v| v.as_object())
            .map(|object| {
                object
                    .iter()
                    .filter_map(|(name, command)| {
                        command
                            .as_str()
                            .map(|command| (name.clone(), command.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Set the version and write the manifest back in the shape `ohpm version` writes.
    pub(crate) fn set_version(&mut self, version: &str) -> Result<(), String> {
        let object = self
            .value
            .as_object_mut()
            .ok_or_else(|| format!("{} is not a JSON object", self.path.display()))?;
        object.insert(
            "version".to_string(),
            serde_json::Value::String(version.to_string()),
        );
        let text = serde_json::to_string_pretty(&self.value)
            .map_err(|e| format!("serialize {}: {e}", self.path.display()))?;
        std::fs::write(&self.path, format!("{text}\n"))
            .map_err(|e| format!("write {}: {e}", self.path.display()))
    }
}

/// The version `ohpm version <argument>` produces from `current`.
///
/// An explicit version replaces the old one; `major`/`minor`/`patch` bump one part and reset the
/// parts below. Anything else is refused — the upstream command's own rule is that the argument
/// is either a semver version or one of those three keywords.
pub(crate) fn next_version(current: &str, argument: &str) -> Result<String, String> {
    let argument = argument.trim();
    let current_clean = clean_version(current);
    if argument.starts_with(|c: char| c.is_ascii_digit()) {
        let proposed = clean_version(argument);
        let Some(proposed_parts) = proposed.as_deref().and_then(parse_version) else {
            return Err(format!("'{argument}' is not a valid version"));
        };
        if current_clean.as_deref().and_then(parse_version) == Some(proposed_parts) {
            return Err(format!(
                "version '{argument}' is already the package version"
            ));
        }
        return Ok(if proposed.is_some() {
            argument.to_string()
        } else {
            current.to_string()
        });
    }
    match argument {
        "major" | "minor" | "patch" => {
            let parts = current_clean
                .as_deref()
                .and_then(parse_version)
                .ok_or_else(|| {
                    format!(
                        "cannot bump '{current}': the manifest's current version is not a semver \
                         version"
                    )
                })?;
            let bumped = match argument {
                "major" => (parts.0 + 1, 0, 0),
                "minor" => (parts.0, parts.1 + 1, 0),
                _ => (parts.0, parts.1, parts.2 + 1),
            };
            Ok(format!("{}.{}.{}", bumped.0, bumped.1, bumped.2))
        }
        _ => Err(format!(
            "'{argument}' is not a version to set (give MAJOR.MINOR.PATCH, major, minor or patch)"
        )),
    }
}

/// Strip a leading `v` and a build/prerelease suffix the way `semver.clean` does.
fn clean_version(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    let text = text
        .split(['-', '+'])
        .next()
        .unwrap_or(text)
        .trim()
        .to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-manifest-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_json5_manifest_is_read_with_its_comments_and_scripts() {
        let root = scratch("read");
        std::fs::write(
            root.join("oh-package.json5"),
            "{\n  // the manifest of a published package\n  \"name\": \"@ohos/liba\",\n  \"version\": \"1.2.3\",\n  \"scripts\": {\n    \"test\": \"hvigorw test\",\n    \"lint\": \"ets2panda lint\",\n  },\n}\n",
        )
        .unwrap();
        let manifest = PackageManifest::load(&root).expect("reads");
        assert_eq!(manifest.name(), "@ohos/liba");
        assert_eq!(manifest.version().as_deref(), Some("1.2.3"));
        let scripts = manifest.scripts();
        assert_eq!(
            scripts.get("test").map(String::as_str),
            Some("hvigorw test")
        );
        assert_eq!(
            scripts.get("lint").map(String::as_str),
            Some("ets2panda lint")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_manifest_says_what_hvolt_projects_use_instead() {
        let root = scratch("missing");
        let error = PackageManifest::load(&root).unwrap_err();
        assert!(error.contains("no oh-package.json5"), "{error}");
        assert!(error.contains("hvolt.toml"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_json_fallback_is_read_when_no_json5_exists() {
        let root = scratch("json");
        std::fs::write(
            root.join("oh-package.json"),
            "{\"name\":\"liba\",\"version\":\"0.1.0\"}",
        )
        .unwrap();
        let manifest = PackageManifest::load(&root).expect("reads");
        assert_eq!(manifest.version().as_deref(), Some("0.1.0"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn setting_the_version_writes_plain_json_with_two_spaces() {
        let root = scratch("write");
        std::fs::write(
            root.join("oh-package.json5"),
            "{\n  // comment dropped by a bump, as upstream does\n  \"name\": \"liba\",\n  \"version\": \"1.0.0\",\n}\n",
        )
        .unwrap();
        let mut manifest = PackageManifest::load(&root).expect("reads");
        manifest.set_version("1.0.1").expect("writes");
        let text = std::fs::read_to_string(root.join("oh-package.json5")).unwrap();
        assert!(!text.contains("//"), "{text}");
        let reloaded = PackageManifest::load(&root).expect("re-reads");
        assert_eq!(reloaded.version().as_deref(), Some("1.0.1"));
        assert_eq!(reloaded.name(), "liba");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn version_arguments_bump_or_set() {
        assert_eq!(next_version("1.2.3", "major").unwrap(), "2.0.0");
        assert_eq!(next_version("1.2.3", "minor").unwrap(), "1.3.0");
        assert_eq!(next_version("1.2.3", "patch").unwrap(), "1.2.4");
        assert_eq!(next_version("1.2.3", "2.0.0").unwrap(), "2.0.0");
        assert_eq!(next_version("v1.2.3", "patch").unwrap(), "1.2.4");
        assert!(next_version("1.2.3", "1.2.3")
            .unwrap_err()
            .contains("already"));
        assert!(next_version("1.2.3", "nope").is_err());
        assert!(next_version("not-a-version", "patch").is_err());
    }
}
