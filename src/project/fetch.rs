// `hvolt dep fetch`: registry package -> `vendor/<scope>/<name>@<version>/`.
//
// hvolt owns the whole path: it asks the registry for the version's tarball, unpacks it where the
// build reads it, resolves the `file:` dependencies the package declares against the archives it
// ships, and records the result in `hvolt.lock`. Nothing here shells out to ohpm.

use std::io::Read;
use std::path::Path;

/// One registry dependency to fetch.
pub struct Requested {
    pub name: String,
    pub version: String,
}

/// What a fetch produced.
pub struct Fetched {
    pub package: String,
    pub version: String,
    /// Directory relative to the project root.
    pub vendor: String,
}

const DEFAULT_REGISTRY: &str = "https://ohpm.openharmony.cn/ohpm";

fn registry_of(project_dir: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(project_dir.join("hvolt.toml")) else {
        return DEFAULT_REGISTRY.to_string();
    };
    let Ok(v) = toml::from_str::<toml::Value>(&text) else {
        return DEFAULT_REGISTRY.to_string();
    };
    v.get("registries")
        .and_then(|r| r.get("default"))
        .and_then(|d| d.get("url"))
        .and_then(|u| u.as_str())
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| DEFAULT_REGISTRY.to_string())
}

/// `@scope/name` + version -> the directory the build reads.
fn vendor_relative(name: &str, version: &str) -> String {
    format!("vendor/{name}@{version}")
}

/// The tarball URL a version's metadata names.
fn tarball_for(metadata: &str, version: &str) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_str(metadata).map_err(|e| format!("registry json: {e}"))?;
    v.get("versions")
        .and_then(|vs| vs.get(version))
        .and_then(|entry| entry.get("dist"))
        .and_then(|dist| dist.get("tarball"))
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("registry has no tarball for version {version}"))
}

/// The `file:` dependencies a package's own `oh-package.json5` declares, as (name, archive).
fn file_dependencies(dir: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(dir.join("oh-package.json5")) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_json5(&text)) else {
        return Vec::new();
    };
    let Some(map) = v.get("dependencies").and_then(|d| d.as_object()) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(name, spec)| {
            let spec = spec.as_str()?;
            let archive = spec.strip_prefix("file:")?;
            Some((name.clone(), archive.trim_start_matches("./").to_string()))
        })
        .collect()
}

/// JSON5 without comments is what these manifests actually contain.
fn strip_json5(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_line_comment = false;
    let mut in_string = false;
    let mut previous = '\0';
    for ch in text.chars() {
        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
                out.push(ch);
            }
            continue;
        }
        if !in_string && ch == '/' && previous == '/' {
            in_line_comment = true;
            out.pop();
            continue;
        }
        if ch == '"' && previous != '\\' {
            in_string = !in_string;
        }
        out.push(ch);
        previous = ch;
    }
    out
}

/// Downloads and unpacks one package, then the `file:` archives it ships.
pub fn fetch(project_dir: &Path, requests: &[Requested]) -> Result<Vec<Fetched>, String> {
    let registry = registry_of(project_dir);
    let mut done = Vec::new();
    for request in requests {
        let url = format!("{}/{}", registry.trim_end_matches('/'), request.name);
        // Not every declared dependency is published on its own: `@tencentcloud/foundation` only
        // exists as the archive `@tencentcloud/cos` ships, so a 404 here is a declaration the
        // registry cannot serve rather than a failure of the whole fetch.
        let metadata = match ureq::get(&url).call() {
            Ok(response) => response
                .into_string()
                .map_err(|e| format!("read registry body: {e}"))?,
            Err(ureq::Error::Status(404, _)) => {
                eprintln!("  skip {}: not published on the registry", request.name);
                continue;
            }
            Err(e) => return Err(format!("registry {}: {e}", request.name)),
        };
        let tarball = tarball_for(&metadata, &request.version)?;
        let dest_rel = vendor_relative(&request.name, &request.version);
        let dest = project_dir.join(&dest_rel);
        // The registry ships the package as hvigor built it: flatten it the way `dep sync` does,
        // so the flat layout and its `hvolt.toml` are what the build reads.
        let staging = project_dir.join(format!(
            ".hvolt-fetch-{}-{}",
            // `/` is the only character a package name cannot otherwise contain, so replacing it
            // with `+` stays injective: `@a/b_c` and `@a_b/c` keep different staging trees.
            request.name.replace('/', "+"),
            request.version
        ));
        if staging.exists() {
            std::fs::remove_dir_all(&staging).ok();
        }
        unpack(&tarball, &staging)?;
        // Read the package's own `file:` dependencies from the unpacked tree: flatten keeps the
        // sources and drops the archives they point at, so the deployment list has to be taken
        // before that happens.
        let file_deps = file_dependencies(&staging);
        let shape = crate::project::dep_sync::flatten(&staging, &dest)?;
        let entry = crate::project::dep_sync::package_entry(&staging, shape);
        crate::project::dep_sync::write_manifest(&dest, &request.name, shape, entry.as_deref())?;
        for (dependency, archive) in file_deps {
            // The declaration names the archive the package was built against
            // (`file:./foundation100.har`), while the version actually shipped may carry another
            // number (`foundation123.har`). Fall back to the one archive whose name starts with
            // the declared stem.
            let declared = staging.join(&archive);
            let inner = if declared.is_file() {
                declared
            } else {
                let stem = std::path::Path::new(&archive)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.trim_end_matches(|c: char| c.is_ascii_digit()))
                    .unwrap_or("")
                    .to_string();
                std::fs::read_dir(&staging)
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|path| {
                        path.extension().and_then(|e| e.to_str()) == Some("har")
                            && path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(|n| !stem.is_empty() && n.starts_with(&stem))
                                .unwrap_or(false)
                    })
                    .unwrap_or(declared)
            };
            if inner.is_file() {
                let nested_rel = vendor_relative(&dependency, "1.0.0");
                let nested_dest = project_dir.join(&nested_rel);
                let nested_staging = project_dir.join(format!(
                    ".hvolt-fetch-{}-1.0.0",
                    dependency.replace('/', "+")
                ));
                if nested_staging.exists() {
                    std::fs::remove_dir_all(&nested_staging).ok();
                }
                unpack_path(&inner, &nested_staging)?;
                let shape = crate::project::dep_sync::flatten(&nested_staging, &nested_dest)?;
                let entry = crate::project::dep_sync::package_entry(&nested_staging, shape);
                crate::project::dep_sync::write_manifest(
                    &nested_dest,
                    &dependency,
                    shape,
                    entry.as_deref(),
                )?;
                std::fs::remove_dir_all(&nested_staging).ok();
                done.push(Fetched {
                    package: dependency,
                    version: "1.0.0".to_string(),
                    vendor: nested_rel,
                });
            }
        }
        done.push(Fetched {
            package: request.name.clone(),
            version: request.version.clone(),
            vendor: dest_rel,
        });
        // The staging tree outlives the loop: the archives the package ships are read from it.
        std::fs::remove_dir_all(&staging).ok();
    }
    write_lock(project_dir, &done)?;
    Ok(done)
}

fn unpack(url: &str, dest: &Path) -> Result<(), String> {
    let mut bytes = Vec::new();
    ureq::get(url)
        .call()
        .map_err(|e| format!("download {url}: {e}"))?
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {url}: {e}"))?;
    unpack_bytes(&bytes, dest)
}

pub(crate) fn unpack_path(archive: &Path, dest: &Path) -> Result<(), String> {
    let bytes = std::fs::read(archive).map_err(|e| format!("read {}: {e}", archive.display()))?;
    unpack_bytes(&bytes, dest)
}

fn unpack_bytes(bytes: &[u8], dest: &Path) -> Result<(), String> {
    // A `.har` from the registry is a gzip'd tar whose members sit under `package/`; a
    // byte-code HAR unpacked from a toolchain is a plain zip. The magic decides which.
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return unpack_tar_gz(bytes, dest);
    }
    let reader = std::io::Cursor::new(bytes);
    let mut zip = zip::ZipArchive::new(reader).map_err(|e| format!("open archive: {e}"))?;
    std::fs::create_dir_all(dest).map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| format!("entry {index}: {e}"))?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let target = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).ok();
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let mut buffer = Vec::new();
        entry
            .read_to_end(&mut buffer)
            .map_err(|e| format!("read entry: {e}"))?;
        std::fs::write(&target, buffer).map_err(|e| format!("write {}: {e}", target.display()))?;
    }
    Ok(())
}

/// The `name -> source` pairs an existing `hvolt.lock` carries.
///
/// Both `dep fetch` and `dep sync` write this file, so each keeps what the other recorded: a
/// package downloaded from the registry stays `registry`, one that came from a local directory
/// stays `path`, and re-running either command leaves the file's content unchanged.
pub(crate) fn read_lock_sources(project_dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(project_dir.join("hvolt.lock")) else {
        return out;
    };
    let mut name = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("name = \"") {
            name = rest.trim_end_matches('"').to_string();
        } else if let Some(rest) = line.strip_prefix("source = \"") {
            if !name.is_empty() {
                out.insert(name.clone(), rest.trim_end_matches('"').to_string());
            }
        }
    }
    out
}

/// Rewrites `hvolt.lock` from what was fetched.
fn write_lock(project_dir: &Path, fetched: &[Fetched]) -> Result<(), String> {
    if fetched.is_empty() {
        return Ok(());
    }
    // Keep the entries this run did not touch: `dep sync` also records local directory
    // dependencies, and a fetch must not drop them from the file it rewrites.
    let existing = std::fs::read_to_string(project_dir.join("hvolt.lock")).unwrap_or_default();
    let mut carried: Vec<(String, String, String, String)> = Vec::new();
    let mut name = String::new();
    let mut version = String::new();
    let mut source = String::new();
    for line in existing.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("name = \"") {
            name = rest.trim_end_matches('"').to_string();
            version.clear();
            source.clear();
        } else if let Some(rest) = line.strip_prefix("version = \"") {
            version = rest.trim_end_matches('"').to_string();
        } else if let Some(rest) = line.strip_prefix("source = \"") {
            source = rest.trim_end_matches('"').to_string();
        } else if let Some(rest) = line.strip_prefix("vendor = \"") {
            let vendor = rest.trim_end_matches('"').to_string();
            if !name.is_empty() && !fetched.iter().any(|item| item.package == name) {
                carried.push((name.clone(), version.clone(), source.clone(), vendor));
            }
        }
    }
    // One ordering for both commands: by package name, so a fetch and a sync that record the same
    // set produce the same file byte for byte.
    let mut rows: Vec<(String, String, String, String)> = carried;
    for entry in fetched {
        rows.push((
            entry.package.clone(),
            entry.version.clone(),
            "registry".to_string(),
            entry.vendor.clone(),
        ));
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    let mut body = String::from("# Generated by `hvolt dep sync`. Do not edit.\n\n");
    for (name, version, source, vendor) in &rows {
        body.push_str("[[package]]\n");
        body.push_str(&format!("name = \"{name}\"\n"));
        body.push_str(&format!("version = \"{version}\"\n"));
        body.push_str(&format!("source = \"{source}\"\n"));
        body.push_str(&format!("vendor = \"{vendor}\"\n\n"));
    }
    let path = project_dir.join("hvolt.lock");
    std::fs::write(&path, body).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Every registry dependency the app-level `[dependencies]` declares without a `path`.
pub fn declared_requests(project_dir: &Path) -> Result<Vec<Requested>, String> {
    let text = std::fs::read_to_string(project_dir.join("hvolt.toml"))
        .map_err(|e| format!("read hvolt.toml: {e}"))?;
    let app: crate::support::config::AppConfig =
        toml::from_str(&text).map_err(|e| format!("parse hvolt.toml: {e}"))?;
    let mut out = Vec::new();
    for (name, dependency) in &app.dependencies {
        let Some(version) = dependency.version.as_ref() else {
            continue;
        };
        // A declaration is a fetch candidate when it is a registry one, or when its `path` names a
        // directory that is not there any more: that second case is how a project rebuilds a
        // vendored tree from the lock's declaration alone.
        let missing = dependency
            .path
            .as_ref()
            .map(|path| !project_dir.join(path).is_dir())
            .unwrap_or(true);
        if !missing {
            continue;
        }
        out.push(Requested {
            name: name.clone(),
            version: version.clone(),
        });
    }
    Ok(out)
}

/// Unpacks a gzip'd tar, then lifts the `package/` prefix the registry adds.
fn unpack_tar_gz(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let staging = dest.with_extension("unpacking");
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok();
    }
    std::fs::create_dir_all(&staging).map_err(|e| format!("mkdir {}: {e}", staging.display()))?;
    archive
        .unpack(&staging)
        .map_err(|e| format!("untar: {e}"))?;
    let inner = if staging.join("package").is_dir() {
        staging.join("package")
    } else {
        staging.clone()
    };
    std::fs::create_dir_all(dest).map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
    for entry in std::fs::read_dir(&inner)
        .map_err(|e| format!("read {}: {e}", inner.display()))?
        .flatten()
    {
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| format!("copy {}: {e}", from.display()))?;
        }
    }
    std::fs::remove_dir_all(&staging).ok();
    Ok(())
}

fn copy_dir_all(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("mkdir {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from)
        .map_err(|e| format!("read {}: {e}", from.display()))?
        .flatten()
    {
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir_all(&source, &target)?;
        } else {
            std::fs::copy(&source, &target)
                .map_err(|e| format!("copy {}: {e}", source.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hvolt-fetch-{name}-{}-{}",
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
    fn the_vendor_path_keeps_the_scope_and_version() {
        assert_eq!(
            vendor_relative("@ohos/hypium", "1.0.30"),
            "vendor/@ohos/hypium@1.0.30"
        );
        assert_eq!(vendor_relative("yaml", "2.8.1"), "vendor/yaml@2.8.1");
    }

    #[test]
    fn the_tarball_comes_from_the_requested_version() {
        let metadata = r#"{
            "versions": {
                "1.0.30": {"dist": {"tarball": "https://example.test/hypium-1.0.30.har"}},
                "2.0.0": {"dist": {"tarball": "https://example.test/hypium-2.0.0.har"}}
            }
        }"#;
        assert_eq!(
            tarball_for(metadata, "1.0.30").expect("tarball"),
            "https://example.test/hypium-1.0.30.har"
        );
        assert!(tarball_for(metadata, "9.9.9").is_err());
        assert!(tarball_for("not json", "1.0.30").is_err());
    }

    #[test]
    fn only_registry_declarations_are_fetch_candidates() {
        let dir = scratch("requests");
        write(
            &dir.join("hvolt.toml"),
            r#"[app]
bundle = "com.example.demo"
name = "demo"
version = "1.0.0"

[dependencies]
remote = "^1.0.0"
present = { path = "vendor/present@1.0.0", version = "1.0.0" }
gone = { path = "vendor/gone@1.0.0", version = "1.0.0" }
no-version = { path = "vendor/no-version@1.0.0" }
"#,
        );
        std::fs::create_dir_all(dir.join("vendor/present@1.0.0")).expect("present");
        let requests = declared_requests(&dir).expect("requests");
        let names: Vec<&str> = requests.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"remote"), "{names:?}");
        assert!(
            names.contains(&"gone"),
            "a missing path is a fetch candidate"
        );
        assert!(!names.contains(&"present"));
        assert!(!names.contains(&"no-version"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tarball_is_unpacked_without_its_package_prefix() {
        use std::io::Write;

        let mut tar = tar::Builder::new(Vec::new());
        for (name, body) in [
            ("package/Index.ets", "@Entry\n@Component\nstruct Index {}\n"),
            ("package/src/main/ets/Foo.ets", "export const foo = 1;\n"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, body.as_bytes())
                .expect("append");
        }
        let tar_bytes = tar.into_inner().expect("tar");
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar_bytes).expect("gzip");
        let gz = encoder.finish().expect("gzip");

        let dest = scratch("unpack").join("package");
        unpack_bytes(&gz, &dest).expect("unpack");
        assert!(
            dest.join("Index.ets").is_file(),
            "package/ prefix is lifted"
        );
        assert!(dest.join("src/main/ets/Foo.ets").is_file());
        assert!(!dest.join("package").exists());
    }

    #[test]
    fn the_lock_is_sorted_idempotent_and_keeps_sync_entries() {
        let dir = scratch("lock");
        write(
            &dir.join("hvolt.lock"),
            "# Generated by `hvolt dep sync`. Do not edit.\n\n\
             [[package]]\nname = \"local\"\nversion = \"1.0.0\"\n\
             source = \"oh_modules/local\"\nvendor = \"vendor/local@1.0.0\"\n\n",
        );
        let fetched = vec![
            Fetched {
                package: "zebra".to_string(),
                version: "2.0.0".to_string(),
                vendor: "vendor/zebra@2.0.0".to_string(),
            },
            Fetched {
                package: "@ohos/hypium".to_string(),
                version: "1.0.30".to_string(),
                vendor: "vendor/@ohos/hypium@1.0.30".to_string(),
            },
        ];
        write_lock(&dir, &fetched).expect("first lock");
        let first = std::fs::read_to_string(dir.join("hvolt.lock")).expect("lock");
        assert!(
            first.find("@ohos/hypium").expect("hypium") < first.find("zebra").expect("zebra"),
            "names are sorted: {first}"
        );
        assert!(first.contains("source = \"registry\""), "{first}");
        assert!(first.contains("source = \"oh_modules/local\""), "{first}");
        write_lock(&dir, &fetched).expect("second lock");
        let second = std::fs::read_to_string(dir.join("hvolt.lock")).expect("lock");
        assert_eq!(
            first, second,
            "re-fetching the same set rewrites the same bytes"
        );
        let sources = read_lock_sources(&dir);
        assert_eq!(
            sources.get("@ohos/hypium").map(String::as_str),
            Some("registry")
        );
        assert_eq!(
            sources.get("local").map(String::as_str),
            Some("oh_modules/local")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
