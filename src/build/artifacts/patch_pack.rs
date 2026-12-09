//! HQF / APPQF packaging for quick-fix payloads.
//!
//! Mirrors `app_packing_tool --mode hqf|appqf` and the device-side rules in
//! `bundlemanager_bundle_factory/quick_fix`:
//!   * an HQF is a zip with `patch.json` at its root plus optional `ets/`, `libs/` and
//!     `resources/` trees (contents of the declared directories);
//!   * the patch manifest carries the installed app identity (`bundleName`, `versionCode`,
//!     `versionName`), the patch version, and the target module (`name`, `type`,
//!     `deviceTypes`, `originalModuleHash`);
//!   * an APPQF is a zip of one or more signed HQFs by file name; the container itself is not
//!     signed, and its inputs must agree on every app/patch field and use unique module
//!     names (device-type sets must not overlap).
//!
//! The payload is the full built `ets/` tree in this slice. A real incremental patch needs the
//! Ark compiler's cold-reload output, which hvolt does not produce; nothing here pretends a
//! full payload is a delta.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// One `[[app.patch]]` declaration.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PatchDeclaration {
    /// Output stem: `build/<name>-unsigned.hqf` and `output/<name>-signed.hqf`.
    pub name: String,
    /// HAP module the patch targets.
    pub module: String,
    /// `app.patchVersionCode`; must be positive.
    pub patch_version: u32,
    /// `app.patchVersionName`; defaults to the decimal patch version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_version_name: Option<String>,
    /// `module.type`: `patch` (default) or `hotreload`.
    #[serde(default = "default_patch_type", rename = "type")]
    pub patch_type: String,
    /// Optional project-relative directory whose contents join the archive under `resources/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<String>,
    /// Include the module's built `libs/` tree (default true; a module without libs omits it).
    #[serde(default = "default_true")]
    pub libs: bool,
}

fn default_patch_type() -> String {
    "patch".to_string()
}

fn default_true() -> bool {
    true
}

/// One `[[app.appqf]]` declaration: a named group of patch declarations.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct AppqfDeclaration {
    /// Output is `build/<name>.appqf`.
    pub name: String,
    /// `[[app.patch]].name` entries that make up the container.
    #[serde(default)]
    pub patches: Vec<String>,
}

/// Read `[[app.patch]]` and `[[app.appqf]]` from `hvolt.toml`.
///
/// Like `[[app.hnp]]`, these are packaging inputs read straight from the document instead of
/// the typed app model: only `pack` consumes them.
pub fn declarations(
    root_toml: &Path,
) -> Result<(Vec<PatchDeclaration>, Vec<AppqfDeclaration>), String> {
    let text = std::fs::read_to_string(root_toml)
        .map_err(|e| format!("read {}: {e}", root_toml.display()))?;
    let document: toml::Value =
        toml::from_str(&text).map_err(|e| format!("parse {}: {e}", root_toml.display()))?;
    let app = document.get("app");
    let patches = read_form::<PatchDeclaration>(
        app.and_then(|app| app.get("patch")),
        "[app.patch]",
        root_toml,
    )?;
    let appqfs = read_form::<AppqfDeclaration>(
        app.and_then(|app| app.get("appqf")),
        "[app.appqf]",
        root_toml,
    )?;

    let mut names = std::collections::BTreeSet::new();
    for patch in &patches {
        validate_patch(patch)?;
        if !names.insert(&patch.name) {
            return Err(format!(
                "[app.patch]: patch name '{}' is declared more than once",
                patch.name
            ));
        }
    }
    let mut aqf_names = std::collections::BTreeSet::new();
    for appqf in &appqfs {
        if appqf.name.trim().is_empty() {
            return Err("[app.appqf]: name is empty".to_string());
        }
        if appqf.patches.is_empty() {
            return Err(format!(
                "[app.appqf] '{}': patches is empty (an APPQF needs at least one HQF)",
                appqf.name
            ));
        }
        if !aqf_names.insert(&appqf.name) {
            return Err(format!(
                "[app.appqf]: container name '{}' is declared more than once",
                appqf.name
            ));
        }
    }
    Ok((patches, appqfs))
}

fn read_form<T: for<'de> Deserialize<'de>>(
    value: Option<&toml::Value>,
    table: &str,
    root_toml: &Path,
) -> Result<Vec<T>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Form<T> {
        Table(Vec<T>),
        Single(T),
    }
    let form: Form<T> = value
        .clone()
        .try_into()
        .map_err(|e| format!("{}: {table} is malformed: {e}", root_toml.display()))?;
    Ok(match form {
        Form::Table(items) => items,
        Form::Single(item) => vec![item],
    })
}

fn validate_patch(patch: &PatchDeclaration) -> Result<(), String> {
    if patch.name.trim().is_empty() {
        return Err("[app.patch]: name is empty".to_string());
    }
    if patch.module.trim().is_empty() {
        return Err(format!("[app.patch] '{}': module is empty", patch.name));
    }
    if patch.patch_version == 0 {
        return Err(format!(
            "[app.patch] '{}': patch_version must be positive",
            patch.name
        ));
    }
    if patch.patch_type != "patch" && patch.patch_type != "hotreload" {
        return Err(format!(
            "[app.patch] '{}': type must be 'patch' or 'hotreload', not '{}'",
            patch.name, patch.patch_type
        ));
    }
    Ok(())
}

/// Validate declarations against the packages the build produced and the signing setup.
///
/// `packages` is `(module name, is shared package)` in build order. Every patch must target a
/// HAP; every APPQF entry must name a declared patch. Patches require signing materials because
/// an unsigned HQF cannot be deployed and an APPQF must contain signed HQFs.
pub fn check(
    patches: &[PatchDeclaration],
    appqfs: &[AppqfDeclaration],
    packages: &[(String, bool)],
    signing_ready: bool,
) -> Result<(), String> {
    if patches.is_empty() && appqfs.is_empty() {
        return Ok(());
    }
    if !patches.is_empty() && !signing_ready {
        return Err(
            "[app.patch]: signing materials are required — HQFs are signed on the HAP chain; \
             configure [app.signing] with plaintext passwords first"
                .to_string(),
        );
    }
    for patch in patches {
        let Some((_, is_hsp)) = packages.iter().find(|(name, _)| name == &patch.module) else {
            return Err(format!(
                "[app.patch] '{}': module '{}' produces no package (declared: {})",
                patch.name,
                patch.module,
                packages
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        if *is_hsp {
            return Err(format!(
                "[app.patch] '{}': module '{}' is a shared package; a patch targets a HAP",
                patch.name, patch.module
            ));
        }
    }
    for appqf in appqfs {
        for name in &appqf.patches {
            if !patches.iter().any(|patch| &patch.name == name) {
                return Err(format!(
                    "[app.appqf] '{}': patch '{}' is not declared under [[app.patch]]",
                    appqf.name, name
                ));
            }
        }
        let mut unique = std::collections::BTreeSet::new();
        for name in &appqf.patches {
            if !unique.insert(name) {
                return Err(format!(
                    "[app.appqf] '{}': patch '{}' is listed more than once",
                    appqf.name, name
                ));
            }
        }
    }
    Ok(())
}

/// Build one unsigned HQF at `out` from the module's build directory.
pub fn build_hqf(
    declaration: &PatchDeclaration,
    project: &Path,
    out_dir: &Path,
    out: &Path,
) -> Result<serde_json::Value, String> {
    validate_patch(declaration)?;
    let manifest = patch_manifest(declaration, out_dir)?;
    let body = serde_json::to_vec(&manifest).map_err(|e| format!("render patch.json: {e}"))?;

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    entries.push(("patch.json".to_string(), PathBuf::new())); // marker: written from memory
    collect_tree(&out_dir.join("ets"), "ets/", &mut entries)?;
    if declaration.libs && out_dir.join("libs").is_dir() {
        collect_tree(&out_dir.join("libs"), "libs/", &mut entries)?;
    }
    if let Some(resources) = &declaration.resources {
        let dir = project.join(resources);
        if !dir.is_dir() {
            return Err(format!(
                "[app.patch] '{}': resources '{}' is not a directory",
                declaration.name, resources
            ));
        }
        collect_tree(&dir, "resources/", &mut entries)?;
    }
    if entries.len() == 1 {
        return Err(format!(
            "[app.patch] '{}': nothing to pack — {} has no ets/libs/resources payload",
            declaration.name,
            out_dir.display()
        ));
    }

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let stamp = zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0)
        .map_err(|e| format!("zip timestamp: {e}"))?;
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(stamp)
        .unix_permissions(0o644);
    writer
        .start_file("patch.json", options)
        .map_err(|e| format!("zip patch.json: {e}"))?;
    writer
        .write_all(&body)
        .map_err(|e| format!("write patch.json: {e}"))?;
    for (name, path) in &entries {
        if name == "patch.json" {
            continue;
        }
        writer
            .start_file(name.clone(), options)
            .map_err(|e| format!("zip {name}: {e}"))?;
        let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        writer
            .write_all(&bytes)
            .map_err(|e| format!("write {name}: {e}"))?;
    }
    writer
        .finish()
        .map_err(|e| format!("finish {}: {e}", out.display()))?;
    Ok(manifest)
}

fn collect_tree(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
        .map(|entry| entry.map(|entry| entry.path()).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let entry = format!("{prefix}{name}");
        if path.is_dir() {
            collect_tree(&path, &format!("{entry}/"), out)?;
        } else if path.is_file() {
            out.push((entry, path));
        }
    }
    Ok(())
}

/// The `patch.json` an HQF carries, derived from the built module manifest.
fn patch_manifest(
    declaration: &PatchDeclaration,
    out_dir: &Path,
) -> Result<serde_json::Value, String> {
    let module_path = out_dir.join("module.json");
    let text = std::fs::read_to_string(&module_path)
        .map_err(|e| format!("read {}: {e}", module_path.display()))?;
    let module: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: not JSON: {e}", module_path.display()))?;
    let app = module
        .get("app")
        .ok_or_else(|| format!("{}: no app object", module_path.display()))?;
    let module_obj = module
        .get("module")
        .ok_or_else(|| format!("{}: no module object", module_path.display()))?;
    let bundle_name = app
        .get("bundleName")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("{}: app.bundleName is missing", module_path.display()))?;
    let version_code = app
        .get("versionCode")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| format!("{}: app.versionCode is missing", module_path.display()))?;
    let version_name = app
        .get("versionName")
        .and_then(|v| v.as_str())
        .or_else(|| app.get("version").and_then(|v| v.as_str()))
        .unwrap_or_default();
    let module_name = module_obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if module_name != declaration.module {
        return Err(format!(
            "[app.patch] '{}': module.json names '{}', declaration says '{}'",
            declaration.name, module_name, declaration.module
        ));
    }
    let device_types = module_obj
        .get("deviceTypes")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    let patch_version_name = declaration
        .patch_version_name
        .clone()
        .unwrap_or_else(|| declaration.patch_version.to_string());
    Ok(serde_json::json!({
        "app": {
            "bundleName": bundle_name,
            "versionCode": version_code,
            "versionName": version_name,
            "patchVersionCode": declaration.patch_version,
            "patchVersionName": patch_version_name,
        },
        "module": {
            "name": declaration.module,
            "type": declaration.patch_type,
            "deviceTypes": device_types,
            "originalModuleHash": "",
        },
    }))
}

/// Read one HQF's `patch.json`.
pub fn hqf_manifest(path: &Path) -> Result<serde_json::Value, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("{}: not a zip: {e}", path.display()))?;
    let mut text = String::new();
    {
        use std::io::Read;
        let mut entry = archive
            .by_name("patch.json")
            .map_err(|e| format!("{}: no patch.json: {e}", path.display()))?;
        entry
            .read_to_string(&mut text)
            .map_err(|e| format!("{}: read patch.json: {e}", path.display()))?;
    }
    serde_json::from_str(&text).map_err(|e| format!("{}: bad patch.json: {e}", path.display()))
}

/// Check the cross-HQF invariants `hqf_verify.cpp` enforces before building an APPQF.
pub fn validate_appqf(paths: &[PathBuf]) -> Result<Vec<serde_json::Value>, String> {
    if paths.is_empty() {
        return Err("an APPQF needs at least one HQF".to_string());
    }
    let manifests: Vec<serde_json::Value> = paths
        .iter()
        .map(|path| hqf_manifest(path))
        .collect::<Result<_, _>>()?;
    let first = &manifests[0];
    let app = first.get("app").cloned().unwrap_or_default();
    for (index, manifest) in manifests.iter().enumerate().skip(1) {
        let other = manifest.get("app").cloned().unwrap_or_default();
        for field in [
            "bundleName",
            "versionCode",
            "versionName",
            "patchVersionCode",
            "patchVersionName",
        ] {
            if app.get(field) != other.get(field) {
                let got = other
                    .get(field)
                    .map(serde_json::Value::to_string)
                    .unwrap_or_default();
                let want = app
                    .get(field)
                    .map(serde_json::Value::to_string)
                    .unwrap_or_default();
                return Err(format!(
                    "[app.appqf]: {} ({}) has {field}={got}, expected {field}={want}",
                    paths[index].display(),
                    index,
                ));
            }
        }
    }

    for left in 0..manifests.len() {
        for right in left + 1..manifests.len() {
            let left_module = manifests[left]
                .get("module")
                .and_then(|m| m.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let right_module = manifests[right]
                .get("module")
                .and_then(|m| m.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if left_module != right_module {
                continue;
            }
            let left_types = device_types(&manifests[left]);
            let right_types = device_types(&manifests[right]);
            if left_types.is_empty()
                || right_types.is_empty()
                || !left_types.is_disjoint(&right_types)
            {
                return Err(format!(
                    "[app.appqf]: module '{}' is duplicated ({} and {}) with overlapping device types",
                    left_module,
                    paths[left].display(),
                    paths[right].display()
                ));
            }
        }
    }
    Ok(manifests)
}

fn device_types(manifest: &serde_json::Value) -> std::collections::BTreeSet<String> {
    manifest
        .get("module")
        .and_then(|m| m.get("deviceTypes"))
        .and_then(|v| v.as_array())
        .map(|types| {
            types
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Build an unsigned APPQF container from signed HQF files, in declaration order.
pub fn pack_appqf(paths: &[PathBuf], out: &Path) -> Result<(), String> {
    validate_appqf(paths)?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let stamp = zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0)
        .map_err(|e| format!("zip timestamp: {e}"))?;
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(stamp)
        .unix_permissions(0o644);
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{}: no file name", path.display()))?;
        writer
            .start_file(name, options)
            .map_err(|e| format!("zip {name}: {e}"))?;
        let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        writer
            .write_all(&bytes)
            .map_err(|e| format!("write {name}: {e}"))?;
    }
    writer
        .finish()
        .map_err(|e| format!("finish {}: {e}", out.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hvolt-hqf-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    fn module_out(root: &Path) -> PathBuf {
        let out = root.join("hvolt-out");
        std::fs::create_dir_all(out.join("ets")).expect("ets");
        std::fs::write(out.join("ets/modules.abc"), b"abc").expect("abc");
        std::fs::create_dir_all(out.join("libs/arm64-v8a")).expect("libs");
        std::fs::write(out.join("libs/arm64-v8a/libentry.so"), b"so").expect("so");
        std::fs::write(
            out.join("module.json"),
            r#"{"app":{"bundleName":"com.example.demo","versionCode":1000001,"version":"1.0.0"},"module":{"name":"entry","deviceTypes":["phone","tablet"]}}"#,
        )
        .expect("module.json");
        out
    }

    fn declaration(name: &str, version: u32) -> PatchDeclaration {
        PatchDeclaration {
            name: name.to_string(),
            module: "entry".to_string(),
            patch_version: version,
            patch_version_name: None,
            patch_type: "patch".to_string(),
            resources: None,
            libs: true,
        }
    }

    #[test]
    fn an_hqf_carries_patch_json_ets_and_libs() {
        let root = scratch("hqf");
        let out = module_out(&root);
        let manifest = build_hqf(
            &declaration("entry-v1", 3000001),
            &root,
            &out,
            &root.join("entry-v1.hqf"),
        )
        .expect("build hqf");
        assert_eq!(manifest["app"]["bundleName"], "com.example.demo");
        assert_eq!(manifest["app"]["versionCode"], 1000001);
        assert_eq!(manifest["module"]["name"], "entry");
        assert_eq!(manifest["app"]["patchVersionCode"], 3000001);

        let file = std::fs::File::open(root.join("entry-v1.hqf")).expect("hqf");
        let mut zip = zip::ZipArchive::new(file).expect("zip");
        let mut names: Vec<String> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "ets/modules.abc",
                "libs/arm64-v8a/libentry.so",
                "patch.json",
            ]
        );
        let mut text = String::new();
        use std::io::Read;
        zip.by_name("patch.json")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
            manifest
        );
    }

    #[test]
    fn an_optional_resources_tree_joins_the_archive() {
        let root = scratch("resources");
        let out = module_out(&root);
        let resources = root.join("patch-res");
        std::fs::create_dir_all(resources.join("rawfile")).expect("resources");
        std::fs::write(resources.join("rawfile/patch.txt"), b"patch").expect("rawfile");
        let mut decl = declaration("entry-v1", 3000001);
        decl.resources = Some("patch-res".to_string());
        build_hqf(&decl, &root, &out, &root.join("entry-v1.hqf")).expect("hqf");
        let file = std::fs::File::open(root.join("entry-v1.hqf")).expect("hqf");
        let mut zip = zip::ZipArchive::new(file).expect("zip");
        let names: Vec<String> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().to_string())
            .collect();
        assert!(
            names.contains(&"resources/rawfile/patch.txt".to_string()),
            "{names:?}"
        );
    }

    #[test]
    fn an_appqf_accepts_matching_hqfs_and_rejects_mismatches() {
        let root = scratch("appqf");
        let out = module_out(&root);
        let one = root.join("entry-v1.hqf");
        let two = root.join("entry2-v1.hqf");
        build_hqf(&declaration("entry-v1", 3000001), &root, &out, &one).expect("one");
        let mut second = declaration("entry2-v1", 3000001);
        second.module = "entry2".to_string();
        let mut out2 = out.clone();
        out2.set_file_name("hvolt-out2");
        std::fs::create_dir_all(out2.join("ets")).expect("out2 ets");
        std::fs::write(out2.join("ets/modules.abc"), b"abc2").expect("abc2");
        std::fs::write(
            out2.join("module.json"),
            r#"{"app":{"bundleName":"com.example.demo","versionCode":1000001,"version":"1.0.0"},"module":{"name":"entry2","deviceTypes":["phone"]}}"#,
        )
        .expect("module2");
        build_hqf(&second, &root, &out2, &two).expect("two");
        assert_eq!(
            validate_appqf(&[one.clone(), two.clone()]).unwrap().len(),
            2
        );

        let container = root.join("both.appqf");
        pack_appqf(&[one.clone(), two.clone()], &container).expect("appqf");
        let file = std::fs::File::open(&container).expect("open");
        let mut zip = zip::ZipArchive::new(file).expect("zip");
        let names: Vec<String> = (0..zip.len())
            .map(|index| zip.by_index(index).unwrap().name().to_string())
            .collect();
        assert_eq!(names, vec!["entry-v1.hqf", "entry2-v1.hqf"]);

        let mismatch = root.join("entry2-v2.hqf");
        let mut mismatch_decl = declaration("entry2-v2", 3000002);
        mismatch_decl.module = "entry2".to_string();
        build_hqf(&mismatch_decl, &root, &out2, &mismatch).expect("v2");
        let error = validate_appqf(&[one, mismatch]).unwrap_err();
        assert!(error.contains("patchVersionCode"), "{error}");
    }

    #[test]
    fn duplicate_module_in_one_appqf_is_rejected() {
        let root = scratch("dup");
        let out = module_out(&root);
        let one = root.join("entry-v1.hqf");
        let two = root.join("entry-v2.hqf");
        build_hqf(&declaration("entry-v1", 3000001), &root, &out, &one).expect("one");
        build_hqf(&declaration("entry-v2", 3000001), &root, &out, &two).expect("two");
        let error = validate_appqf(&[one, two]).unwrap_err();
        assert!(error.contains("duplicated"), "{error}");
    }

    #[test]
    fn declarations_parse_both_forms() {
        let root = scratch("toml");
        let toml = r#"
[app]
bundle = "com.example.demo"
name = "demo"

[[app.patch]]
name = "entry-v1"
module = "entry"
patch_version = 3000001

[[app.patch]]
name = "entry2-v1"
module = "entry2"
patch_version = 3000001
type = "hotreload"
libs = false

[[app.appqf]]
name = "both"
patches = ["entry-v1", "entry2-v1"]
"#;
        std::fs::write(root.join("hvolt.toml"), toml).expect("write");
        let (patches, appqfs) = declarations(&root.join("hvolt.toml")).expect("parse");
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[1].patch_type, "hotreload");
        assert!(!patches[1].libs);
        assert_eq!(appqfs.len(), 1);
        assert_eq!(appqfs[0].patches, vec!["entry-v1", "entry2-v1"]);
    }

    #[test]
    fn check_requires_signing_and_a_hap_module() {
        let packages = vec![
            (String::from("entry"), false),
            (String::from("shared"), true),
        ];
        let patches = vec![declaration("entry-v1", 3000001)];
        assert!(check(&patches, &[], &packages, true).is_ok());
        assert!(check(&patches, &[], &packages, false)
            .unwrap_err()
            .contains("signing"));
        let mut wrong = declaration("shared-v1", 3000001);
        wrong.module = "shared".to_string();
        assert!(check(&[wrong], &[], &packages, true)
            .unwrap_err()
            .contains("HAP"));
    }
}
