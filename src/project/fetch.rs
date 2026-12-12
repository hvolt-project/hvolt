// `hvolt dep fetch`: registry package -> `vendor/<scope>/<name>@<version>/`.
//
// hvolt owns the whole path: it asks the registry for the version's tarball, unpacks it where the
// build reads it, resolves the `file:` dependencies the package declares against the archives it
// ships, and records the result in `hvolt.lock`. Nothing here shells out to ohpm.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

/// One registry dependency to fetch.
pub struct Requested {
    pub name: String,
    pub version: String,
}

/// What a fetch produced.
#[derive(Debug)]
pub struct Fetched {
    pub package: String,
    pub version: String,
    /// Directory relative to the project root.
    pub vendor: String,
}

const DEFAULT_REGISTRY: &str = "https://ohpm.openharmony.cn/ohpm";

/// The parts of a version's `dist` the fetch needs.
struct Dist {
    tarball: String,
    shasum: Option<String>,
    integrity: Option<String>,
}

/// Where the shared download cache lives.
fn cache_root() -> PathBuf {
    if let Ok(dir) = std::env::var("HVOLT_DEP_FETCH_CACHE") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    crate::sdk::manage::home_dir()
        .join(".hvolt")
        .join("cache")
        .join("dep-fetch")
}

fn cache_component(value: &str) -> String {
    let mut safe: String = value
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            ':' if cfg!(windows) => '_',
            c => c,
        })
        .collect();
    safe = safe.trim_matches('.').trim().to_string();
    if safe.is_empty() {
        safe.push('_');
    }
    safe
}

fn cache_paths(registry_host: &str, name: &str, version: &str) -> (PathBuf, PathBuf) {
    let dir = cache_root()
        .join(cache_component(registry_host))
        .join(cache_component(name));
    let file = dir.join(format!("{}.tgz", cache_component(version)));
    let sidecar = file.with_extension("tgz.sha256");
    (file, sidecar)
}

fn registry_host(registry: &str) -> String {
    let without_scheme = registry
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(registry);
    let host = without_scheme
        .split('/')
        .next()
        .unwrap_or(without_scheme)
        .trim();
    if host.is_empty() {
        "registry".to_string()
    } else {
        host.to_string()
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn verify_dist(bytes: &[u8], dist: &Dist, name: &str, version: &str) -> Result<(), String> {
    if let Some(shasum) = dist.shasum.as_deref() {
        let expected = shasum
            .trim()
            .strip_prefix("sha1-")
            .unwrap_or(shasum.trim())
            .split('?')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let actual = sha1_hex(bytes);
        if actual != expected {
            return Err(format!(
                "dependency '{name}': shasum mismatch for {version} (expected {expected}, got {actual})"
            ));
        }
    }
    if let Some(integrity) = dist.integrity.as_deref() {
        let (algorithm, rest) = integrity
            .split_once('-')
            .ok_or_else(|| format!("dependency '{name}': integrity '{integrity}' is malformed"))?;
        let expected = rest.split('?').next().unwrap_or(rest);
        use base64::Engine;
        let actual = match algorithm {
            "sha512" => base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes)),
            "sha256" => base64::engine::general_purpose::STANDARD.encode(Sha256::digest(bytes)),
            other => {
                return Err(format!(
                    "dependency '{name}': unsupported integrity algorithm '{other}'"
                ))
            }
        };
        if actual != expected {
            return Err(format!(
                "dependency '{name}': integrity mismatch for {version} (expected {expected}, got {actual})"
            ));
        }
    }
    Ok(())
}

fn verify_cached(
    bytes: &[u8],
    sidecar: &Path,
    dist: &Dist,
    name: &str,
    version: &str,
) -> Result<(), String> {
    let recorded = std::fs::read_to_string(sidecar)
        .map_err(|e| format!("sha256 sidecar: {e}"))?
        .trim()
        .to_ascii_lowercase();
    if recorded.len() != 64 || !recorded.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("sha256 sidecar is malformed".to_string());
    }
    let actual = sha256_hex(bytes);
    if actual != recorded {
        return Err(format!(
            "sha256 mismatch (expected {recorded}, got {actual})"
        ));
    }
    verify_dist(bytes, dist, name, version)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    if path.exists() {
        return Err(format!(
            "refusing to overwrite {} (a corrupt cache entry is moved aside first)",
            path.display()
        ));
    }
    let part = path.with_extension(format!(
        "{}.part-{}",
        path.extension().and_then(|e| e.to_str()).unwrap_or("tmp"),
        std::process::id()
    ));
    {
        use std::io::Write;
        let mut file =
            std::fs::File::create(&part).map_err(|e| format!("create {}: {e}", part.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("write {}: {e}", part.display()))?;
        file.sync_all()
            .map_err(|e| format!("sync {}: {e}", part.display()))?;
    }
    std::fs::rename(&part, path).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("rename {} -> {}: {e}", part.display(), path.display())
    })
}

fn cached_tarball(
    url: &str,
    registry: &str,
    name: &str,
    version: &str,
    dist: &Dist,
) -> Result<Vec<u8>, String> {
    let (path, sidecar) = cache_paths(&registry_host(registry), name, version);
    if path.is_file() {
        let bytes = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        match verify_cached(&bytes, &sidecar, dist, name, version) {
            Ok(()) => {
                println!(
                    "  cache hit {name}@{version} ({} B, sha256 {})",
                    bytes.len(),
                    sha256_hex(&bytes)
                );
                return Ok(bytes);
            }
            Err(reason) => {
                println!("  cache invalid for {name}@{version}: {reason}; refetching");
                let corrupt = path.with_extension(format!(
                    "tgz.corrupt-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                ));
                std::fs::rename(&path, &corrupt).map_err(|e| {
                    format!(
                        "move corrupt {} -> {}: {e}",
                        path.display(),
                        corrupt.display()
                    )
                })?;
                let _ = std::fs::remove_file(&sidecar);
            }
        }
    } else {
        println!("  cache miss {name}@{version}");
    }

    let bytes = download_bytes(url, name)?;
    verify_dist(&bytes, dist, name, version)?;
    let digest = sha256_hex(&bytes);
    write_atomic(&path, &bytes)?;
    write_atomic(&sidecar, format!("{digest}\n").as_bytes())?;
    println!(
        "  cached {name}@{version} → {} ({} B, sha256 {digest})",
        path.display(),
        bytes.len()
    );
    Ok(bytes)
}

fn download_bytes(url: &str, name: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    ureq::get(url)
        .call()
        .map_err(|e| format!("download {url} for '{name}': {e}"))?
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {url}: {e}"))?;
    Ok(bytes)
}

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

fn dist_for(metadata: &str, version: &str) -> Result<Dist, String> {
    let v: serde_json::Value =
        serde_json::from_str(metadata).map_err(|e| format!("registry json: {e}"))?;
    let dist = v
        .get("versions")
        .and_then(|vs| vs.get(version))
        .and_then(|entry| entry.get("dist"))
        .ok_or_else(|| format!("registry has no tarball for version {version}"))?;
    let tarball = dist
        .get("tarball")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("registry has no tarball for version {version}"))?;
    Ok(Dist {
        tarball,
        shasum: dist
            .get("shasum")
            .and_then(|s| s.as_str())
            .map(str::to_string),
        integrity: dist
            .get("integrity")
            .and_then(|s| s.as_str())
            .map(str::to_string),
    })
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
        let dist = dist_for(&metadata, &request.version)?;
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
        let bytes = cached_tarball(
            &dist.tarball,
            &registry,
            &request.name,
            &request.version,
            &dist,
        )?;
        unpack_bytes(&bytes, &staging)?;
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
            dist_for(metadata, "1.0.30").expect("tarball").tarball,
            "https://example.test/hypium-1.0.30.har"
        );
        assert!(dist_for(metadata, "9.9.9").is_err());
        assert!(dist_for("not json", "1.0.30").is_err());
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

    fn tar_gz_package() -> Vec<u8> {
        use std::io::Write;
        let mut tar = tar::Builder::new(Vec::new());
        for (name, body) in [
            (
                "package/oh-package.json5",
                r#"{"name":"remote","version":"1.0.0","dependencies":{}}"#,
            ),
            ("package/Index.ets", "export const value = 1;\n"),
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
        encoder.finish().expect("gzip")
    }

    /// A tiny HTTP registry: `/remote` serves metadata, `/remote-1.0.0.tgz` the tarball.
    struct RegistryServer {
        url: String,
        metadata: std::sync::Arc<std::sync::Mutex<String>>,
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl RegistryServer {
        fn start(tarball: Vec<u8>, shasum: String, integrity: String) -> Self {
            use std::io::{BufRead, BufReader, Write};
            use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
            use std::sync::{Arc, Mutex};

            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            listener.set_nonblocking(true).expect("nonblocking");
            let addr = listener.local_addr().expect("addr");
            let url = format!("http://{addr}");
            let tarball_url = format!("{url}/remote-1.0.0.tgz");
            let metadata = Arc::new(Mutex::new(format!(
                r#"{{"versions":{{"1.0.0":{{"dist":{{"tarball":"{tarball_url}","shasum":"{shasum}","integrity":"{integrity}"}}}}}}}}"#
            )));
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let thread_metadata = metadata.clone();
            let thread_hits = hits.clone();
            let thread_stop = stop.clone();
            let handle = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    };
                    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                    let mut request = String::new();
                    let _ = reader.read_line(&mut request);
                    let path = request.split_whitespace().nth(1).unwrap_or("/");
                    let (status, body): (&str, Vec<u8>) = if path == "/remote" {
                        (
                            "200 OK",
                            thread_metadata
                                .lock()
                                .expect("metadata")
                                .clone()
                                .into_bytes(),
                        )
                    } else if path == "/remote-1.0.0.tgz" {
                        thread_hits.fetch_add(1, Ordering::SeqCst);
                        ("200 OK", tarball.clone())
                    } else {
                        ("404 Not Found", b"missing".to_vec())
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            Self {
                url,
                metadata,
                hits,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for RegistryServer {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    #[test]
    fn dist_checksums_are_enforced_when_present() {
        use sha1::Sha1;
        use sha2::{Digest, Sha512};
        let bytes = b"payload";
        let shasum = format!("{:x}", Sha1::digest(bytes));
        use base64::Engine;
        let integrity = format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
        );
        let good = Dist {
            tarball: "http://example.test/x.tgz".to_string(),
            shasum: Some(shasum.clone()),
            integrity: Some(integrity.clone()),
        };
        verify_dist(bytes, &good, "pkg", "1.0.0").expect("good checksums");
        let bad_shasum = Dist {
            shasum: Some("0".repeat(40)),
            ..good
        };
        assert!(verify_dist(bytes, &bad_shasum, "pkg", "1.0.0")
            .unwrap_err()
            .contains("shasum mismatch"));
        let bad_integrity = Dist {
            shasum: Some(shasum),
            integrity: Some(format!("sha512-{}", "A".repeat(88))),
            ..bad_shasum
        };
        assert!(verify_dist(bytes, &bad_integrity, "pkg", "1.0.0")
            .unwrap_err()
            .contains("integrity mismatch"));
    }

    #[test]
    fn the_download_cache_hits_refetches_and_rejects_bad_checksums() {
        use sha1::Sha1;
        use sha2::{Digest, Sha512};

        let root = scratch("cache-e2e");
        let cache = root.join("cache");
        std::env::set_var("HVOLT_DEP_FETCH_CACHE", &cache);
        let tarball = tar_gz_package();
        let sha1 = format!("{:x}", Sha1::digest(&tarball));
        let sha512 = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&tarball))
        };
        let server = RegistryServer::start(tarball.clone(), sha1, format!("sha512-{sha512}"));
        write(
            &root.join("hvolt.toml"),
            &format!(
                r#"[app]
bundle = "com.example.demo"
name = "demo"
version = "1.0.0"

[registries.default]
url = "{url}"

[dependencies]
remote = "^1.0.0"
"#,
                url = server.url
            ),
        );
        let requests = vec![Requested {
            name: "remote".to_string(),
            version: "1.0.0".to_string(),
        }];

        let first = fetch(&root, &requests).expect("first fetch");
        assert_eq!(first[0].vendor, "vendor/remote@1.0.0");
        let (cache_file, sidecar) = cache_paths(&registry_host(&server.url), "remote", "1.0.0");
        assert!(cache_file.is_file(), "cache written");
        assert_eq!(
            std::fs::read_to_string(&sidecar).unwrap().trim(),
            sha256_hex(&tarball)
        );
        assert_eq!(server.hits.load(std::sync::atomic::Ordering::SeqCst), 1);

        let second = fetch(&root, &requests).expect("second fetch");
        assert_eq!(second[0].vendor, first[0].vendor);
        assert_eq!(
            server.hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "second fetch is a cache hit (no tarball request)"
        );

        // Tampering with the cache must fall back to the registry and repair the entry.
        std::fs::write(&cache_file, b"tampered").expect("tamper");
        fetch(&root, &requests).expect("refetch after tamper");
        assert_eq!(
            server.hits.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "tampered cache is refetched"
        );
        assert_eq!(std::fs::read(&cache_file).expect("cache"), tarball);
        let corrupt = std::fs::read_dir(cache_file.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(corrupt, "corrupt entry is preserved aside, not overwritten");

        // Deleting the cache also falls back to the registry.
        std::fs::remove_file(&cache_file).expect("delete cache");
        std::fs::remove_file(&sidecar).expect("delete sidecar");
        fetch(&root, &requests).expect("refetch after delete");
        assert_eq!(
            server.hits.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "a deleted cache entry is refetched"
        );

        // A checksum mismatch rejects the download and leaves no cache entry.
        server
            .metadata
            .lock()
            .expect("metadata")
            .clone_from(&format!(
                r#"{{"versions":{{"1.0.0":{{"dist":{{"tarball":"{}/remote-1.0.0.tgz","shasum":"{}"}}}}}}}}"#,
                server.url,
                "0".repeat(40)
            ));
        let _ = std::fs::remove_dir_all(&cache);
        let error = fetch(&root, &requests).expect_err("checksum mismatch must fail");
        assert!(error.contains("shasum mismatch"), "{error}");
        assert!(!cache_file.exists(), "mismatched bytes are not cached");

        std::env::remove_var("HVOLT_DEP_FETCH_CACHE");
        let _ = std::fs::remove_dir_all(&root);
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
