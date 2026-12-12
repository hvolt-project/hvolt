//! `hvolt deps update`: which declared dependencies can move to a newer release.
//!
//! ohpm's `update` re-resolves every declared range and installs the newest release the registry
//! offers. hvolt splits the same job in two: the *decision* (this module — what the newest
//! release is and what the project currently sits on) and the *move* (the existing `dep fetch`
//! path, which downloads, verifies, unpacks and vendors). The decision is a report unless asked
//! to act, so reading the plan never changes a project.
//!
//! Two sources answer "newest": the shared package cache (always) and the registry (only when the
//! caller asks). A cache-only answer is what a machine without registry access can still give,
//! and it is reported as coming from the cache so a reader is never told a local release is what
//! the registry offers.

use std::path::Path;

use super::query::Entry;

/// Where a candidate release was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The new release is already in the shared cache.
    Cache,
    /// The registry named it (`deps update --remote`).
    Registry,
}

/// One declared dependency's standing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) name: String,
    /// The range the project declares (`^1.2.0`, `1.0.0`, `*`).
    pub(crate) declared: String,
    /// The release the project currently resolves to (from `hvolt.lock`), if any.
    pub(crate) current: Option<String>,
    /// The newest release the usable sources can offer, if any.
    pub(crate) newest: Option<String>,
    pub(crate) origin: Option<Origin>,
}

impl Change {
    /// Whether acting on the plan would move this dependency.
    pub(crate) fn moves(&self) -> bool {
        match (&self.newest, &self.current) {
            (Some(newest), Some(current)) => newest != current,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// What one `deps update` run decided.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) changes: Vec<Change>,
    /// Dependencies that are not registry packages (a local `path`, or nothing to resolve).
    pub(crate) skipped: Vec<String>,
}

impl Plan {
    /// The changes that would move a dependency.
    pub(crate) fn moving(&self) -> Vec<&Change> {
        self.changes
            .iter()
            .filter(|change| change.moves())
            .collect()
    }
}

/// Decide what every declared dependency could move to.
///
/// `ask_registry` makes one metadata request per dependency the cache cannot answer; without it
/// the plan is what the local cache knows, and a dependency the cache cannot answer for stays
/// `newest = None` rather than being guessed.
pub(crate) fn plan(project_dir: &Path, ask_registry: bool) -> Result<Plan, String> {
    let config = crate::support::config::AppConfig::from_file(&project_dir.join("hvolt.toml"))?;
    let lock = super::npm::Lock::read(project_dir);
    let entries = super::query::entries();
    let mut plan = Plan::default();
    for (name, dependency) in &config.dependencies {
        if dependency.path.is_some() {
            plan.skipped.push(name.clone());
            continue;
        }
        let declared = dependency
            .version
            .clone()
            .unwrap_or_else(|| "*".to_string());
        let registry = dependency.registry.as_deref().unwrap_or("default");
        let current = lock.version_of(name);
        let mut newest = newest_in(&entries, registry, name, &declared);
        let mut origin = newest.is_some().then_some(Origin::Cache);
        if newest.is_none() && ask_registry {
            if let Ok(release) = super::registry::resolve_version(registry, name, &declared) {
                newest = Some(release);
                origin = Some(Origin::Registry);
            }
        }
        plan.changes.push(Change {
            name: name.clone(),
            declared,
            current,
            newest,
            origin,
        });
    }
    Ok(plan)
}

/// Move the plan's dependencies: download each new release through `dep fetch`'s own path.
pub(crate) fn apply(
    project_dir: &Path,
    plan: &Plan,
) -> Result<Vec<crate::project::fetch::Fetched>, String> {
    let requests: Vec<crate::project::fetch::Requested> = plan
        .moving()
        .into_iter()
        .filter_map(|change| {
            change
                .newest
                .as_ref()
                .map(|version| crate::project::fetch::Requested {
                    name: change.name.clone(),
                    version: version.clone(),
                })
        })
        .collect();
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    crate::project::fetch::fetch(project_dir, &requests)
}

/// The newest cached release of `name` that satisfies `range`.
pub(crate) fn newest_in(
    entries: &[Entry],
    registry: &str,
    name: &str,
    range: &str,
) -> Option<String> {
    let mut best: Option<(Vec<u32>, String)> = None;
    for entry in entries {
        if entry.registry != registry || entry.name != name {
            continue;
        }
        if !super::registry::range_satisfied(&entry.version, range) {
            continue;
        }
        let Some(parsed) = super::registry::parsed_version(&entry.version) else {
            continue;
        };
        if best.as_ref().is_none_or(|(current, _)| parsed > *current) {
            best = Some((parsed, entry.version.clone()));
        }
    }
    best.map(|(_, version)| version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(version: &str) -> Entry {
        Entry {
            registry: "default".to_string(),
            name: "liba".to_string(),
            version: version.to_string(),
            path: PathBuf::from(format!("/cache/default/liba/{version}")),
        }
    }

    #[test]
    fn the_newest_cached_release_inside_the_range_wins() {
        let entries = vec![
            entry("1.0.0"),
            entry("1.2.0"),
            entry("1.3.0"),
            entry("2.0.0"),
        ];
        assert_eq!(
            newest_in(&entries, "default", "liba", "^1.0.0").as_deref(),
            Some("1.3.0")
        );
        assert_eq!(
            newest_in(&entries, "default", "liba", "~1.2").as_deref(),
            Some("1.2.0")
        );
        assert_eq!(
            newest_in(&entries, "default", "liba", "*").as_deref(),
            Some("2.0.0")
        );
        assert_eq!(
            newest_in(&entries, "default", "liba", "^3.0.0").as_deref(),
            None
        );
        assert_eq!(newest_in(&entries, "other", "liba", "*").as_deref(), None);
        assert_eq!(newest_in(&entries, "default", "libb", "*").as_deref(), None);
    }

    #[test]
    fn a_change_moves_only_when_a_newer_release_exists() {
        let up_to_date = Change {
            name: "liba".to_string(),
            declared: "^1.0.0".to_string(),
            current: Some("1.2.0".to_string()),
            newest: Some("1.2.0".to_string()),
            origin: Some(Origin::Cache),
        };
        assert!(!up_to_date.moves());
        let changes = Change {
            newest: Some("1.3.0".to_string()),
            ..up_to_date.clone()
        };
        assert!(changes.moves());
        let fresh = Change {
            current: None,
            ..up_to_date.clone()
        };
        assert!(fresh.moves());
        let unknown = Change {
            newest: None,
            origin: None,
            ..up_to_date
        };
        assert!(!unknown.moves());
    }

    #[test]
    fn a_plan_without_a_registry_never_names_a_registry_release() {
        let plan = Plan {
            changes: vec![Change {
                name: "liba".to_string(),
                declared: "^1.0.0".to_string(),
                current: Some("1.0.0".to_string()),
                newest: Some("1.2.0".to_string()),
                origin: Some(Origin::Cache),
            }],
            skipped: vec!["local".to_string()],
        };
        assert_eq!(plan.moving().len(), 1);
        assert_eq!(plan.moving()[0].origin, Some(Origin::Cache));
    }
}
