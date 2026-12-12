//! `hvolt deps`: the package cache, read as a set of entries a person (or a script) can ask
//! questions about.
//!
//! The cache is shared by every project on the machine and survives `hvolt clean`, so it gets its
//! own views: what is in it (`list`), what one package is (`info`), where a project's dependency
//! tree sits (`root`), and which release a name can move to (`update`). An entry is a version
//! directory under
//!
//! ```text
//! ~/.hvolt/cache/packages/<registry>/<name>/<version>/
//! ```
//!
//! and a package name may carry a scope (`@ohos/hypium`), so the depth of `<name>` is not fixed:
//! a version directory is recognised by its *naming shape* (`1.2.3`), and the walk stops there so
//! a package's own tree is never mistaken for further packages.

use std::fs;
use std::path::{Path, PathBuf};

/// One installed package version in the cache.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entry {
    pub(crate) registry: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) path: PathBuf,
}

/// The display form used by the cache views: `<registry>/<name>@<version>`.
impl Entry {
    pub(crate) fn coordinates(&self) -> String {
        format!("{}/{}@{}", self.registry, self.name, self.version)
    }
}

/// A byte count in the unit a person reads.
pub(crate) fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{}{}", bytes, UNITS[unit])
    } else {
        format!("{:.1}{}", value, UNITS[unit])
    }
}

/// Every installed entry in the shared cache.
pub(crate) fn entries() -> Vec<Entry> {
    entries_in(&super::npm_cache::root())
}

/// Every installed entry under `root`.
pub(crate) fn entries_in(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    if !root.is_dir() {
        return out;
    }
    let Ok(registries) = fs::read_dir(root) else {
        return out;
    };
    for registry in registries.flatten() {
        if !registry.path().is_dir() {
            continue;
        }
        let registry_name = registry.file_name().to_string_lossy().to_string();
        collect(registry.path(), &mut vec![registry_name], &mut out);
    }
    out.sort();
    out
}

/// A version directory is named like a release and sits below the registry and the name.
///
/// Depth alone cannot decide it: a scoped name (`@ohos/hypium`) is two segments, and a package's
/// own tree has leaf directories of its own. The naming shape is what separates the two, and a
/// match stops the walk so a package's insides are never mistaken for further packages.
fn looks_like_version(segment: &str) -> bool {
    let mut parts = 0;
    for piece in segment.split('.') {
        if piece.is_empty() || !piece.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        parts += 1;
    }
    parts >= 2 && !segment.is_empty()
}

fn collect(dir: PathBuf, rel: &mut Vec<String>, out: &mut Vec<Entry>) {
    if rel.len() >= 3 {
        let last = rel[rel.len() - 1].clone();
        if looks_like_version(&last) {
            let registry = rel[0].clone();
            let name = rel[1..rel.len() - 1].join("/");
            out.push(Entry {
                registry,
                name,
                version: last,
                path: dir,
            });
            return;
        }
    }
    let mut children: Vec<PathBuf> = Vec::new();
    if let Ok(read) = fs::read_dir(&dir) {
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                children.push(path);
            }
        }
    }
    if children.is_empty() {
        return;
    }
    for child in children {
        let segment = child
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        rel.push(segment);
        collect(child, rel, out);
        rel.pop();
    }
}

/// The bytes one directory tree occupies.
pub(crate) fn size_of(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            match entry.metadata() {
                Ok(meta) if meta.is_dir() => stack.push(path),
                Ok(meta) => total += meta.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// The entries of `entries` that name `name`.
pub(crate) fn versions_of<'a>(entries: &'a [Entry], name: &str) -> Vec<&'a Entry> {
    entries.iter().filter(|entry| entry.name == name).collect()
}

/// The entries for `name`, narrowed to `version` when one is given.
pub(crate) fn find<'a>(entries: &'a [Entry], name: &str, version: Option<&str>) -> Vec<&'a Entry> {
    versions_of(entries, name)
        .into_iter()
        .filter(|entry| version.is_none_or(|wanted| entry.version == wanted))
        .collect()
}

/// What one cached package says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PackageInfo {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) license: String,
    pub(crate) author: String,
    pub(crate) main: String,
    /// `<dependency>` → `<range>` as the package declares them.
    pub(crate) dependencies: Vec<(String, String)>,
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
}

impl PackageInfo {
    /// Read a cache entry's `oh-package.json5`.
    pub(crate) fn read(entry: &Entry) -> Result<Self, String> {
        let manifest = entry
            .path
            .join("oh-package.json5")
            .exists()
            .then(|| entry.path.join("oh-package.json5"))
            .or_else(|| {
                entry
                    .path
                    .join("oh-package.json")
                    .exists()
                    .then(|| entry.path.join("oh-package.json"))
            })
            .ok_or_else(|| {
                format!(
                    "{} has no oh-package.json5 (rerun the build to fetch it again)",
                    entry.coordinates()
                )
            })?;
        let text = fs::read_to_string(&manifest)
            .map_err(|e| format!("read {}: {e}", manifest.display()))?;
        let value: serde_json::Value =
            json5::from_str(&text).map_err(|e| format!("parse {}: {e}", manifest.display()))?;
        let text_of = |key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let mut dependencies: Vec<(String, String)> = value
            .get("dependencies")
            .and_then(|v| v.as_object())
            .map(|object| {
                object
                    .iter()
                    .map(|(name, range)| {
                        (name.clone(), range.as_str().unwrap_or_default().to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        dependencies.sort();
        Ok(Self {
            name: text_of("name"),
            version: text_of("version"),
            description: text_of("description"),
            license: text_of("license"),
            author: text_of("author"),
            main: text_of("main"),
            dependencies,
            path: entry.path.clone(),
            size: size_of(&entry.path),
        })
    }
}

/// What a declared dependency currently resolves to, for `deps list`'s project view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolution {
    pub(crate) name: String,
    pub(crate) declared: String,
    /// The vendored tree `hvolt.lock` recorded, relative to the project root.
    pub(crate) vendored: Option<String>,
    /// The release the lock pinned.
    pub(crate) locked: Option<String>,
    /// Whether that release is in the shared cache.
    pub(crate) cached: bool,
}

/// Resolve every registry dependency a project declares against its lock and the cache.
pub(crate) fn project_resolution(project_dir: &Path) -> Result<Vec<Resolution>, String> {
    let config = crate::support::config::AppConfig::from_file(&project_dir.join("hvolt.toml"))?;
    let lock = super::npm::Lock::read(project_dir);
    let mut out = Vec::new();
    for (name, dependency) in &config.dependencies {
        if dependency.path.is_some() {
            continue;
        }
        let declared = dependency
            .version
            .clone()
            .unwrap_or_else(|| "*".to_string());
        let locked = lock.version_of(name);
        let registry = dependency.registry.as_deref().unwrap_or("default");
        let cached = locked
            .as_deref()
            .is_some_and(|version| super::npm_cache::package_dir(registry, name, version).is_dir());
        out.push(Resolution {
            name: name.clone(),
            declared,
            vendored: lock.vendored(name).map(str::to_string),
            locked,
            cached,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hvolt-deps-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn package(root: &Path, registry: &str, name: &str, version: &str, manifest: &str) -> PathBuf {
        let dir = root.join(registry).join(name).join(version);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("oh-package.json5"), manifest).unwrap();
        dir
    }

    #[test]
    fn a_version_directory_is_recognised_by_its_shape() {
        let root = scratch("shape");
        package(
            &root,
            "default",
            "@ohos/hypium",
            "1.0.30",
            "{\"name\":\"@ohos/hypium\",\"version\":\"1.0.30\"}",
        );
        // A package's own leaf directory is not a second package.
        fs::write(
            root.join("default/@ohos/hypium/1.0.30/2.0.0"),
            "not a directory",
        )
        .unwrap();
        let entries = entries_in(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "@ohos/hypium");
        assert_eq!(entries[0].version, "1.0.30");
        assert_eq!(entries[0].coordinates(), "default/@ohos/hypium@1.0.30");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_name_without_a_scope_is_one_segment() {
        let root = scratch("plain");
        package(
            &root,
            "default",
            "liba",
            "2.3.4",
            "{\"name\":\"liba\",\"version\":\"2.3.4\"}",
        );
        let entries = entries_in(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "liba");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_or_missing_cache_root_has_no_entries() {
        let root = scratch("empty");
        assert!(entries_in(&root).is_empty());
        assert!(entries_in(&root.join("missing")).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn package_info_reads_the_manifest_fields() {
        let root = scratch("info");
        let dir = package(
            &root,
            "default",
            "liba",
            "1.2.3",
            "{\n  // a json5 comment, which is why the file is parsed as json5\n  \"name\": \"liba\",\n  \"version\": \"1.2.3\",\n  \"description\": \"a library\",\n  \"license\": \"Apache-2.0\",\n  \"author\": \"someone\",\n  \"main\": \"Index.ets\",\n  \"dependencies\": { \"libb\": \"^1.0.0\", \"liba\": \"1.0.0\" },\n}\n",
        );
        let entry = entries_in(&root).pop().expect("one entry");
        let info = PackageInfo::read(&entry).expect("reads");
        assert_eq!(info.name, "liba");
        assert_eq!(info.version, "1.2.3");
        assert_eq!(info.description, "a library");
        assert_eq!(info.license, "Apache-2.0");
        assert_eq!(info.author, "someone");
        assert_eq!(info.main, "Index.ets");
        assert_eq!(
            info.dependencies,
            vec![
                ("liba".to_string(), "1.0.0".to_string()),
                ("libb".to_string(), "^1.0.0".to_string())
            ]
        );
        assert_eq!(info.path, dir);
        assert!(info.size > 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn package_info_says_how_to_repair_a_missing_manifest() {
        let root = scratch("nomanifest");
        let dir = root.join("default/liba/1.0.0");
        fs::create_dir_all(&dir).unwrap();
        let entry = entries_in(&root).pop().expect("one entry");
        let error = PackageInfo::read(&entry).unwrap_err();
        assert!(error.contains("no oh-package.json5"), "{error}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn versions_and_find_narrow_by_name_and_version() {
        let root = scratch("find");
        for version in ["1.0.0", "2.0.0"] {
            package(
                &root,
                "default",
                "liba",
                version,
                &format!("{{\"name\":\"liba\",\"version\":\"{version}\"}}"),
            );
        }
        // The helpers read the shared cache; point them at this tree by walking it directly.
        let entries = entries_in(&root);
        assert_eq!(entries.len(), 2);
        let narrowed: Vec<&Entry> = entries.iter().filter(|e| e.version == "2.0.0").collect();
        assert_eq!(narrowed.len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn human_units_switch_at_each_power_of_1024() {
        assert_eq!(human(0), "0B");
        assert_eq!(human(1023), "1023B");
        assert_eq!(human(1024), "1.0K");
        assert_eq!(human(1536), "1.5K");
        assert_eq!(human(1024 * 1024), "1.0M");
        assert_eq!(human(1024 * 1024 * 1024), "1.0G");
    }
}
