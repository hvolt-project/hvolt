// `hvolt dep sync`: registry packages already on disk → `vendor/<scope>/<name>@<version>/`.
//
// Named and shaped like Cargo's `vendor/`: one directory per package, the version in the
// name, and a `hvolt.lock` beside `hvolt.toml` recording what was vendored. The ohpm store
// shape (`oh_modules/.ohpm/<name>@<version>/oh_modules/<name>/`) is only an input.
//
// The flat project keeps its dependencies as ordinary directories that describe themselves
// with the same `hvolt.toml` format as a member module. That removes the ohpm store shape
// (`oh_modules/.ohpm/<name>@<version>/oh_modules/<name>/`) from the project: no `src/main/ets`
// layer, no `ets/modules.abc` inside a byte-code package, no hvigor manifest left behind.
//
// Only packages already on disk are converted. hvolt does not fetch from a registry, so a
// package that is not present is reported instead of downloaded.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::support::config::{AppConfig, Dependency};

/// One package that moved into `deps/`.
pub struct Moved {
    /// Package name as the root `[dependencies]` spells it.
    pub package: String,
    /// Directory it came from.
    pub from: PathBuf,
    /// Directory it now occupies, relative to the project root.
    pub dest: String,
}

/// What a package is, decided from the tree it ships.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    /// ArkTS sources compiled into the app's abc.
    Arkts,
    /// Byte-code HAR: the abc is merged, the `.d.ets` declarations describe it.
    ByteCode,
    /// Plain JavaScript tree compiled as it lies.
    Js,
}

impl Shape {
    fn as_str(self) -> &'static str {
        match self {
            Self::Arkts => "arkts",
            Self::ByteCode => "bytecode",
            Self::Js => "js",
        }
    }
}

/// Move every registry dependency of `project_dir` — the app-wide table and each member's own —
/// into `vendor/`, rewrite the declarations, and record the result in `hvolt.lock`.
pub fn sync(project_dir: &Path) -> Result<(Vec<Moved>, usize), String> {
    let root = project_dir.join("hvolt.toml");
    let text =
        std::fs::read_to_string(&root).map_err(|e| format!("read {}: {e}", root.display()))?;
    let mut app: AppConfig =
        toml::from_str(&text).map_err(|e| format!("parse {}: {e}", root.display()))?;

    let mut moved: Vec<Moved> = Vec::new();
    let mut locked: Vec<Locked> = Vec::new();

    // App-wide table first: every member sees these.
    let declared = sync_table(
        project_dir,
        project_dir,
        &app.dependencies,
        &mut moved,
        &mut locked,
    )?;
    app.dependencies = declared;
    let body = toml::to_string(&app).map_err(|e| format!("serialize hvolt.toml: {e}"))?;
    std::fs::write(&root, body).map_err(|e| format!("write {}: {e}", root.display()))?;

    // Then each member's own table. A member's `path` is relative to the member directory, so
    // the vendored location is written back relative to that directory too.
    for member in app.app.members.clone() {
        let dir = project_dir.join(&member);
        let toml_path = dir.join("hvolt.toml");
        if !toml_path.is_file() {
            continue;
        }
        let member_text = std::fs::read_to_string(&toml_path)
            .map_err(|e| format!("read {}: {e}", toml_path.display()))?;
        let mut cfg: crate::support::config::ModuleConfig = toml::from_str(&member_text)
            .map_err(|e| format!("parse {}: {e}", toml_path.display()))?;
        if cfg.dependencies.is_empty() {
            continue;
        }
        let updated = sync_table(
            project_dir,
            &dir,
            &cfg.dependencies,
            &mut moved,
            &mut locked,
        )?;
        if updated != cfg.dependencies {
            cfg.dependencies = updated;
            let body = toml::to_string(&cfg)
                .map_err(|e| format!("serialize {}: {e}", toml_path.display()))?;
            std::fs::write(&toml_path, body)
                .map_err(|e| format!("write {}: {e}", toml_path.display()))?;
        }
    }

    write_lock(project_dir, &locked)?;
    Ok((moved, locked.len()))
}

/// One `[dependencies]` table: every entry without a `path` is vendored, and the returned table
/// names its new location. `level_dir` is the directory the table's `path` values are relative
/// to — the project root for the app table, the member directory for a member's own.
fn sync_table(
    project_dir: &Path,
    level_dir: &Path,
    deps: &BTreeMap<String, Dependency>,
    moved: &mut Vec<Moved>,
    locked: &mut Vec<Locked>,
) -> Result<BTreeMap<String, Dependency>, String> {
    let mut declared: BTreeMap<String, Dependency> = BTreeMap::new();
    for (name, dep) in deps.clone() {
        if let Some(path) = dep.path.clone() {
            // A dependency already pointing into `vendor/` is vendored: it belongs in the lock
            // for the same reason a freshly moved one does. Any other `path` (native sources,
            // a module directory) is not a vendored package and is left out.
            if path.contains("vendor/") {
                let version = dep.version.clone().unwrap_or_else(|| "0.0.0".to_string());
                // The lock records one form for every entry: the location relative to the
                // project root, whichever level declared it.
                locked.push(Locked {
                    name: name.clone(),
                    version,
                    source: "vendor".to_string(),
                    dest: path.trim_start_matches("../").to_string(),
                });
            }
            declared.insert(name, dep);
            continue;
        }
        let version = dep.version.clone().unwrap_or_else(|| "0.0.0".to_string());
        let dest_rel = dest_relative(&name, &version);
        let Some(from) = package_dir(project_dir, &name, dep.version.as_deref()) else {
            // `dep fetch` already put the package in `vendor/` and wrote the lock. A later
            // `dep sync` must record that tree rather than fail looking for the ohpm store it
            // never had: the two commands describe the same vendored layout.
            if project_dir.join(&dest_rel).is_dir() {
                let path = relative_from(level_dir, project_dir, &dest_rel);
                let mut dep = dep;
                dep.path = Some(path);
                declared.insert(name.clone(), dep);
                locked.push(Locked {
                    name,
                    version,
                    source: "vendor".to_string(),
                    dest: dest_rel,
                });
                continue;
            }
            return Err(format!(
                "dependency '{name}' is declared but no copy exists under oh_modules/. \
                 hvolt does not fetch packages: place it there once and re-run `hvolt dep sync`"
            ));
        };
        let dest = project_dir.join(&dest_rel);
        // Already vendored: recording it is enough. Re-running `hvolt dep sync` must be a
        // no-op, not a failure, or a project that was vendored once can never be re-surveyed.
        if dest.exists() {
            let path = relative_from(level_dir, project_dir, &dest_rel);
            let mut dep = dep;
            dep.path = Some(path);
            declared.insert(name.clone(), dep);
            let source = from
                .strip_prefix(project_dir)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| from.display().to_string());
            locked.push(Locked {
                name: name.clone(),
                version,
                source,
                dest: dest_rel.clone(),
            });
            continue;
        }
        let shape = flatten(&from, &dest)?;
        let entry = package_entry(&from, shape);
        write_manifest(&dest, &name, shape, entry.as_deref())?;
        let path = relative_from(level_dir, project_dir, &dest_rel);
        let mut dep = dep;
        dep.path = Some(path);
        declared.insert(name.clone(), dep);
        let source = from
            .strip_prefix(project_dir)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| from.display().to_string());
        locked.push(Locked {
            name: name.clone(),
            version,
            source,
            dest: dest_rel.clone(),
        });
        moved.push(Moved {
            package: name,
            from,
            dest: dest_rel,
        });
    }
    Ok(declared)
}

/// The `path` a member writes for a vendored package: relative to its own directory.
fn relative_from(level_dir: &Path, project_dir: &Path, dest_rel: &str) -> String {
    if level_dir == project_dir {
        return dest_rel.to_string();
    }
    format!("../{dest_rel}")
}

/// One `[[package]]` entry of `hvolt.lock`.
struct Locked {
    name: String,
    version: String,
    source: String,
    dest: String,
}

/// Writes `hvolt.lock` beside `hvolt.toml`, in the shape Cargo uses: a `[[package]]` array with
/// the name, the version, where it came from, and where it now sits.
fn write_lock(project_dir: &Path, locked: &[Locked]) -> Result<(), String> {
    let path = project_dir.join("hvolt.lock");
    if locked.is_empty() {
        return Ok(());
    }
    let mut body = String::from("# Generated by `hvolt dep sync`. Do not edit.\n\n");
    let previous = crate::project::fetch::read_lock_sources(project_dir);
    // One ordering for both commands: by package name, so a fetch and a sync that record the same
    // set produce the same file byte for byte.
    let mut ordered: Vec<&Locked> = locked.iter().collect();
    ordered.sort_by(|left, right| left.name.cmp(&right.name));
    for entry in ordered {
        // The source stays what first recorded the package: a registry download is not downgraded
        // to `path` just because `dep sync` was the last command to run.
        let source = previous
            .get(&entry.name)
            .map(|value| value.as_str())
            .unwrap_or(entry.source.as_str());
        body.push_str("[[package]]\n");
        body.push_str(&format!("name = \"{}\"\n", entry.name));
        body.push_str(&format!("version = \"{}\"\n", entry.version));
        body.push_str(&format!("source = \"{source}\"\n"));
        body.push_str(&format!("vendor = \"{}\"\n\n", entry.dest));
    }
    std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))
}

/// `@cxy/sandboxfinder` + `1.0.5` → `vendor/@cxy/sandboxfinder@1.0.5`; `yaml` + `2.8.1` →
/// `vendor/yaml@2.8.1`. The scope stays a directory and the version stays in the name, the way
/// Cargo's `vendor/<name>-<version>` keeps it.
fn dest_relative(name: &str, version: &str) -> String {
    format!("vendor/{name}@{version}")
}

/// Where a package currently lives: the flat `oh_modules/<name>`, else the `.ohpm` store.
fn package_dir(project_dir: &Path, name: &str, version: Option<&str>) -> Option<PathBuf> {
    let flat = project_dir.join("oh_modules").join(name);
    if flat.is_dir() {
        return Some(flat);
    }
    let store = project_dir.join("oh_modules").join(".ohpm");
    let escaped = name.replace('/', "+");
    let wanted = version.map(|v| format!("{escaped}@{v}"));
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&store)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let dir_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            dir_name.starts_with(&format!("{escaped}@"))
        })
        .collect();
    candidates.sort();
    if let Some(wanted) = wanted {
        if let Some(hit) = candidates.iter().find(|path| {
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .as_deref()
                == Some(wanted.as_str())
        }) {
            let nested = hit.join("oh_modules").join(name);
            if nested.is_dir() {
                return Some(nested);
            }
        }
    }
    for candidate in candidates.iter().rev() {
        let nested = candidate.join("oh_modules").join(name);
        if nested.is_dir() {
            return Some(nested);
        }
    }
    None
}

/// Copy a package into `dest` in the shape the flat layout uses, and report what it is.
pub(crate) fn flatten(from: &Path, dest: &Path) -> Result<Shape, String> {
    let shape = detect(from);
    std::fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    match shape {
        Shape::Arkts => {
            // Everything the package ships is carried first: a HAR may hold native headers and
            // prebuilt libraries (`include/`, `libs/`, `cpp/`) beside its ArkTS sources, and a tree
            // that kept only the sources left those unbuildable.
            copy_tree(from, dest)?;
            for name in HVIGOR_ONLY {
                let stale = dest.join(name);
                if stale.is_file() {
                    let _ = std::fs::remove_file(stale);
                }
            }
            // Sources under `src/main/ets` move to the package root; files that already sit at
            // the root (`Index.ets`) stay beside them.
            let ets = from.join("src").join("main").join("ets");
            if ets.is_dir() {
                copy_tree(&ets, dest)?;
            }
            copy_root_sources(from, dest)?;
            // A package root file may address its own sources through the old layout
            // (`./src/main/ets/components/x`). Once those sources live at the package root,
            // those specifiers have to point there instead.
            rewrite_root_relative_imports(dest)?;
        }
        Shape::ByteCode => {
            let abc = from.join("ets").join("modules.abc");
            std::fs::copy(&abc, dest.join("modules.abc"))
                .map_err(|e| format!("copy {}: {e}", abc.display()))?;
            copy_root_sources(from, dest)?;
        }
        Shape::Js => {
            copy_tree(from, dest)?;
            for name in ["oh-package.json5", "package.json", "build-profile.json5"] {
                let stale = dest.join(name);
                if stale.is_file() {
                    let _ = std::fs::remove_file(stale);
                }
            }
        }
    }
    Ok(shape)
}

fn detect(from: &Path) -> Shape {
    // A package that ships a prebuilt `ets/modules.abc` is a byte-code HAR: the abc is what the
    // app merges, and its `src/` holds declarations rather than code to compile.
    if from.join("ets").join("modules.abc").is_file() {
        return Shape::ByteCode;
    }
    if from.join("src").join("main").join("ets").is_dir()
        || [from.join("Index.ets"), from.join("index.ets")]
            .iter()
            .any(|path| path.is_file())
    {
        return Shape::Arkts;
    }
    Shape::Js
}

/// Files a flattened package never carries.
///
/// They are artifacts of the hvigor build the package shipped with: `hvigorfile.ts` is its build
/// script, `ResourceTable.txt` and `obfuscation*.txt` are its build outputs. hvolt writes its own
/// `res/ResourceTable.txt` (`ets_assemble.rs`) and takes the obfuscation switch from `module.json`
/// at `import` time, so nothing reads these copies; keeping them made a vendored package look
/// like a hvigor project.
const HVIGOR_ONLY: [&str; 2] = ["hvigorfile.ts", "ResourceTable.txt"];

/// Source files at the package root, which the flattened tree keeps beside the moved ones.
fn copy_root_sources(from: &Path, dest: &Path) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(from) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" {
            continue;
        }
        if HVIGOR_ONLY.contains(&name.as_str()) {
            continue;
        }
        let is_source = matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("ets") | Some("ts") | Some("d.ets")
        );
        if is_source {
            std::fs::copy(&path, dest.join(&name))
                .map_err(|e| format!("copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Drop the `src/main/ets/` prefix from relative specifiers at the package root.
fn rewrite_root_relative_imports(dest: &Path) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dest) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_source = matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("ets") | Some("ts")
        );
        if !is_source {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let rewritten = text
            .replace("'./src/main/ets/", "'./")
            .replace("\"./src/main/ets/", "\"./")
            .replace("\"src/main/ets/", "\"");
        if rewritten != text {
            std::fs::write(&path, rewritten)
                .map_err(|e| format!("rewrite {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    let entries = std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let target = dest.join(&name);
        let file_name = name.to_string_lossy().to_string();
        if file_name == "oh_modules"
            || file_name == ".DS_Store"
            || HVIGOR_ONLY.contains(&file_name.as_str())
        {
            continue;
        }
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else if path.is_file() {
            std::fs::copy(&path, &target).map_err(|e| format!("copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// The entry file at a package root, spelled as the directory spells it.
///
/// `is_file()` cannot be used to pick between `Index.ets` and `index.ets`: on a case-insensitive
/// filesystem both probes succeed, and the manifest would name a file that does not exist.
fn root_entry(from: &Path) -> Option<String> {
    let entries = std::fs::read_dir(from).ok()?;
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    for wanted in ["Index.ets", "index.ets", "Index.ts", "index.ts"] {
        if names.iter().any(|name| name == wanted) {
            return Some(wanted.to_string());
        }
    }
    None
}

/// The entry a package is addressed by, taken from the tree it ships.
pub(crate) fn package_entry(from: &Path, shape: Shape) -> Option<String> {
    match shape {
        Shape::Arkts => root_entry(from),
        Shape::ByteCode => Some("Index.d.ets".to_string()),
        Shape::Js => {
            if from.join("browser/dist/index.js").is_file() {
                Some("browser/dist/index".to_string())
            } else if from.join("index.js").is_file() {
                Some("index".to_string())
            } else {
                None
            }
        }
    }
}

/// Write the package's own `hvolt.toml`.
pub(crate) fn write_manifest(
    dest: &Path,
    name: &str,
    shape: Shape,
    entry: Option<&str>,
) -> Result<(), String> {
    let mut lines = vec![
        "[module]".to_string(),
        format!("name = {}", toml_string(name)),
        format!("type = {}", toml_string(shape.as_str())),
    ];
    if let Some(entry) = entry {
        lines.push(format!("main = {}", toml_string(entry)));
    }
    let body = format!("{}\n", lines.join("\n"));
    let path = dest.join("hvolt.toml");
    std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hvolt-dep-sync-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(path, text).expect("write");
    }

    #[test]
    fn flatten_carries_the_tree_and_drops_build_scripts() {
        let dir = scratch("flatten");
        let from = dir.join("from");
        write(
            &from.join("Index.ets"),
            "@Entry\n@Component\nstruct Index {}\n",
        );
        write(
            &from.join("src/main/ets/Foo.ets"),
            "export const foo = 1;\n",
        );
        write(&from.join("libs/arm64-v8a/libx.so"), "binary");
        write(&from.join("README.md"), "readme");
        write(&from.join("hvigorfile.ts"), "build script");
        write(&from.join("ResourceTable.txt"), "build output");
        let dest = dir.join("vendor/foo@1.0.0");
        let shape = flatten(&from, &dest).expect("flatten");
        assert!(matches!(shape, Shape::Arkts));
        assert!(dest.join("Index.ets").is_file());
        assert!(
            dest.join("Foo.ets").is_file(),
            "src/main/ets moves to the root"
        );
        assert!(dest.join("libs/arm64-v8a/libx.so").is_file());
        assert!(dest.join("README.md").is_file());
        assert!(!dest.join("hvigorfile.ts").exists());
        assert!(!dest.join("ResourceTable.txt").exists());
        assert_eq!(package_entry(&from, shape).as_deref(), Some("Index.ets"));
        write_manifest(&dest, "foo", shape, Some("Index.ets")).expect("manifest");
        let manifest = std::fs::read_to_string(dest.join("hvolt.toml")).expect("manifest");
        assert!(manifest.contains("name = \"foo\""), "{manifest}");
        assert!(manifest.contains("type = \"arkts\""), "{manifest}");
        assert!(manifest.contains("main = \"Index.ets\""), "{manifest}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_adopts_a_tree_that_fetch_already_vendored() {
        let dir = scratch("fetched");
        write(
            &dir.join("hvolt.toml"),
            r#"[app]
bundle = "com.example.demo"
name = "demo"
version = "1.0.0"
members = []

[dependencies]
foo = "1.0.0"
"#,
        );
        write(
            &dir.join("vendor/foo@1.0.0/Index.ets"),
            "@Entry\n@Component\nstruct Index {}\n",
        );
        let lock = "# Generated by `hvolt dep sync`. Do not edit.\n\n\
                    [[package]]\nname = \"foo\"\nversion = \"1.0.0\"\n\
                    source = \"registry\"\nvendor = \"vendor/foo@1.0.0\"\n\n";
        write(&dir.join("hvolt.lock"), lock);

        let (moved, locked) = sync(&dir).expect("sync sees the fetched tree");
        assert!(moved.is_empty());
        assert_eq!(locked, 1);
        let app: AppConfig =
            toml::from_str(&std::fs::read_to_string(dir.join("hvolt.toml")).expect("toml"))
                .expect("parse");
        assert_eq!(
            app.dependencies
                .get("foo")
                .and_then(|dep| dep.path.as_deref()),
            Some("vendor/foo@1.0.0")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("hvolt.lock")).expect("lock"),
            lock,
            "the registry source and bytes survive the sync"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_vendors_the_store_and_is_idempotent() {
        let dir = scratch("sync");
        write(
            &dir.join("hvolt.toml"),
            r#"[app]
bundle = "com.example.demo"
name = "demo"
version = "1.0.0"
members = []

[dependencies]
foo = "1.0.0"
"#,
        );
        let package = dir.join("oh_modules/.ohpm/foo@1.0.0/oh_modules/foo");
        write(
            &package.join("src/main/ets/Index.ets"),
            "@Entry\n@Component\nstruct Index {}\n",
        );
        write(&package.join("oh-package.json5"), "{\"name\":\"foo\"}\n");

        let (moved, locked) = sync(&dir).expect("first sync");
        assert_eq!(moved.len(), 1);
        assert_eq!(locked, 1);
        let vendor = dir.join("vendor/foo@1.0.0");
        assert!(vendor.join("Index.ets").is_file());
        let app: AppConfig =
            toml::from_str(&std::fs::read_to_string(dir.join("hvolt.toml")).expect("toml"))
                .expect("parse");
        assert_eq!(
            app.dependencies
                .get("foo")
                .and_then(|dep| dep.path.as_deref()),
            Some("vendor/foo@1.0.0")
        );
        let lock = std::fs::read_to_string(dir.join("hvolt.lock")).expect("lock");
        assert!(lock.contains("name = \"foo\""), "{lock}");
        assert!(lock.contains("version = \"1.0.0\""), "{lock}");
        assert!(lock.contains("vendor = \"vendor/foo@1.0.0\""), "{lock}");
        let before = std::fs::read(vendor.join("Index.ets")).expect("index");
        let lock_before = lock.clone();

        let (moved_again, locked_again) = sync(&dir).expect("second sync");
        assert!(
            moved_again.is_empty(),
            "a vendored package must not move again"
        );
        assert_eq!(locked_again, 1);
        assert_eq!(
            std::fs::read(vendor.join("Index.ets")).expect("index"),
            before
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("hvolt.lock")).expect("lock"),
            lock_before
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
