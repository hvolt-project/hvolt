// hnp_pack: pack a native software tree into a `.hnp` package.
//
// Replaces `hnpcli pack` (OpenHarmony `startup_appspawn`, `service/hnp/pack`). The container
// is a zip whose entries keep the payload directory as their top-level name (the installer
// strips that first component when it extracts, `HnpUnZip`):
//
//   <name>/
//   <name>/hnp.json
//   <name>/bin/<binary>
//   <name>/libs/<abi>/*.so
//   <name>/<resources…>
//
// Every directory is its own entry; every file is DEFLATED at the best compression level and
// carries the source mode in the zip's external attributes (`ZipAddFile`). `hnp.json` is the
// package metadata: `{"type":"hnp-config","name":…,"version":…,"install":{…}}`. `hnpcli`
// reads an existing one (validating `type` and that every `install.links[].source` exists),
// and generates exactly that shape when the source tree has none (`GetHnpJsonBuff`).
//
// hvolt's declaration lives in `hvolt.toml` as `[[app.hnp]]`; the tree may come from a source
// directory and/or from the built native libraries of declared modules (`libs/<abi>` of the
// module's build output). That keeps the package made of real build artifacts, not a copy of
// an external .hnp.
//
// Not here: installing/running the package, signing it (hnpcli has no signature step; the HAP
// signature covers an embedded .hnp), or embedding it into a HAP/APP (`--hnp-path`).

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// One `[[app.hnp]]` declaration, as `hvolt.toml` writes it.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct HnpDeclaration {
    /// Package name: the output file is `<name>.hnp`, and `hnp.json.name` must match it.
    pub name: String,
    /// Package version: `hnp.json.version`.
    pub version: String,
    /// Payload directory, relative to the project root. It may already hold `hnp.json`,
    /// `bin/`, `libs/`, resources, etc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Module names whose built native libraries (`build/hvolt-out[/<module>]/libs/<abi>`)
    /// join the payload under `libs/<abi>/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<String>,
    /// `hnpPackages[].type` in the owning HAP's `module.json`: `public` or `private`.
    #[serde(default = "default_package_type", rename = "type")]
    pub package_type: String,
    /// HAP module that owns the package (the one whose `module.json` lists it and whose
    /// archive carries `hnp/<abi>/<name>.hnp`). Default: the first HAP package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hap: Option<String>,
    /// ABI the package is embedded under. Default: the single ABI of `modules`' built libs;
    /// declaring it allows a source-only package (no `modules`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi: Option<String>,
}

fn default_package_type() -> String {
    "private".to_string()
}

/// Read the `[[app.hnp]]` declarations from `hvolt.toml`.
///
/// The table is read straight from the TOML document instead of the typed `[app]` model: an
/// HNP is a packaging input, and adding it as an `AppFields` member would make every command's
/// config carry a field only `pack` consumes. A single `[app.hnp]` table is accepted as one
/// declaration too, matching the signing table's tolerance.
pub fn declarations(root_toml: &Path) -> Result<Vec<HnpDeclaration>, String> {
    let text = std::fs::read_to_string(root_toml)
        .map_err(|e| format!("read {}: {e}", root_toml.display()))?;
    let document: toml::Value =
        toml::from_str(&text).map_err(|e| format!("parse {}: {e}", root_toml.display()))?;
    let Some(hnp) = document.get("app").and_then(|app| app.get("hnp")) else {
        return Ok(Vec::new());
    };

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Form {
        Table(Vec<HnpDeclaration>),
        Single(HnpDeclaration),
    }

    let form: Form = hnp
        .clone()
        .try_into()
        .map_err(|e| format!("{}: [app.hnp] is malformed: {e}", root_toml.display()))?;
    let declarations = match form {
        Form::Table(declarations) => declarations,
        Form::Single(declaration) => vec![declaration],
    };
    let mut names = std::collections::BTreeSet::new();
    for declaration in &declarations {
        validate_name_version(declaration)?;
        if !names.insert(&declaration.name) {
            return Err(format!(
                "[app.hnp]: package name '{}' is declared more than once",
                declaration.name
            ));
        }
    }
    Ok(declarations)
}

/// The ABI a package is embedded under: the union of the named modules' built lib directories.
/// A package rides one ABI per HAP (`hnp/<abi>/<name>.hnp`); several ABI trees would need one
/// package per ABI, which is not a thing the reference HAP layout supports.
pub fn package_abi(lib_roots: &[PathBuf]) -> Result<String, String> {
    let mut abis = std::collections::BTreeSet::new();
    for root in lib_roots {
        if !root.is_dir() {
            continue;
        }
        let entries =
            std::fs::read_dir(root).map_err(|e| format!("read {}: {e}", root.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", root.display()))?;
            if entry
                .file_type()
                .map_err(|e| format!("stat {}: {e}", entry.path().display()))?
                .is_dir()
            {
                if let Some(name) = entry.file_name().to_str() {
                    abis.insert(name.to_string());
                }
            }
        }
    }
    match abis.len() {
        0 => Err("no native libs to name the ABI: declare `abi` or list `modules`".to_string()),
        1 => Ok(abis.into_iter().next().expect("one abi")),
        _ => Err(format!(
            "modules build several ABIs ({}); an HNP rides one ABI per HAP",
            abis.into_iter().collect::<Vec<_>>().join(", ")
        )),
    }
}

fn validate_name_version(declaration: &HnpDeclaration) -> Result<(), String> {
    if declaration.package_type != "public" && declaration.package_type != "private" {
        return Err(format!(
            "[app.hnp] '{}': type must be 'public' or 'private', not '{}'",
            declaration.name, declaration.package_type
        ));
    }
    let name = declaration.name.trim();
    if name.is_empty() {
        return Err("[app.hnp]: name is empty".to_string());
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(format!(
            "[app.hnp]: name '{name}' must be a bare file stem (no path separators or '..')"
        ));
    }
    if declaration.version.trim().is_empty() {
        return Err(format!("[app.hnp] '{name}': version is empty"));
    }
    Ok(())
}

/// Check declarations against the project before any package is written: the payload source
/// must exist and every referenced module must have built native libs.
pub fn check(
    declarations: &[HnpDeclaration],
    project: &Path,
    lib_roots: &[(String, PathBuf)],
) -> Result<(), String> {
    for declaration in declarations {
        if let Some(source) = &declaration.source {
            let dir = project.join(source);
            if !dir.is_dir() {
                return Err(format!(
                    "[app.hnp] '{}': source '{}' is not a directory",
                    declaration.name, source
                ));
            }
            // The source hnp.json is the metadata: a name/version mismatch or a link to a
            // file outside the payload must fail before any artifact is written, not after
            // the HAP has already been packed.
            check_source_metadata(&dir, declaration)?;
        }
        if declaration.source.is_none() && declaration.modules.is_empty() {
            return Err(format!(
                "[app.hnp] '{}': declare `source`, `modules`, or both — an empty package is not written",
                declaration.name
            ));
        }
        for module in &declaration.modules {
            let Some((_, root)) = lib_roots.iter().find(|(name, _)| name == module) else {
                return Err(format!(
                    "[app.hnp] '{}': module '{module}' produces no package",
                    declaration.name
                ));
            };
            if !root.is_dir() {
                return Err(format!(
                    "[app.hnp] '{}': module '{module}' has no native libs at {} — run \
                     `hvolt build` with a [native] block, or drop it from the modules list",
                    declaration.name,
                    root.display()
                ));
            }
        }
    }
    Ok(())
}

/// Build `out` (the `<name>.hnp` file) from the declared source tree and the built libs.
pub fn pack(
    declaration: &HnpDeclaration,
    project: &Path,
    lib_roots: &[PathBuf],
    out: &Path,
) -> Result<(), String> {
    validate_name_version(declaration)?;
    let staging_root = out
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".hnp-staging-{}", std::process::id()));
    let staged = staging_root.join(&declaration.name);
    if staging_root.exists() {
        std::fs::remove_dir_all(&staging_root)
            .map_err(|e| format!("clean {}: {e}", staging_root.display()))?;
    }
    std::fs::create_dir_all(&staged).map_err(|e| format!("create {}: {e}", staged.display()))?;

    let built = (|| -> Result<(), String> {
        if let Some(source) = &declaration.source {
            let source = project.join(source);
            copy_tree(&source, &staged)?;
            // The metadata is the one file copied separately: `write_or_check_hnp_json` reads
            // it as input (existing) or generates it (absent), never both.
            let metadata = source.join("hnp.json");
            if metadata.is_file() {
                std::fs::copy(&metadata, staged.join("hnp.json"))
                    .map_err(|e| format!("copy {}: {e}", metadata.display()))?;
            }
        }
        for root in lib_roots {
            copy_libs(root, &staged.join("libs"))?;
        }
        write_or_check_hnp_json(&staged, declaration)?;
        write_zip(&staged, &declaration.name, out)
    })();
    let _ = std::fs::remove_dir_all(&staging_root);
    built
}

/// Copy the payload tree, preserving each file's mode (the installer restores it from the zip's
/// external attributes; `ZipAddFile` stores `st_mode`).
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    if !from.is_dir() {
        return Err(format!("{}: not a directory", from.display()));
    }
    for entry in sorted_entries(from)? {
        let name = entry
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if name == "hnp.json" {
            // The metadata is written by `write_or_check_hnp_json` after the libs land, so a
            // source copy cannot overwrite a generated one or hide a mismatch.
            continue;
        }
        let target = to.join(&name);
        let metadata = std::fs::symlink_metadata(&entry)
            .map_err(|e| format!("stat {}: {e}", entry.display()))?;
        if metadata.is_symlink() {
            return Err(format!(
                "{}: symlinks are not packed — copy the target into the payload",
                entry.display()
            ));
        }
        if metadata.is_dir() {
            std::fs::create_dir_all(&target)
                .map_err(|e| format!("create {}: {e}", target.display()))?;
            copy_permissions(&metadata, &target)?;
            copy_tree(&entry, &target)?;
        } else if metadata.is_file() {
            std::fs::copy(&entry, &target).map_err(|e| format!("copy {}: {e}", entry.display()))?;
            copy_permissions(&metadata, &target)?;
        }
    }
    Ok(())
}

/// Copy every `<root>/<abi>/*.so` into `<libs>/<abi>/`.
fn copy_libs(root: &Path, libs: &Path) -> Result<(), String> {
    if !root.is_dir() {
        return Err(format!("{}: native lib dir is missing", root.display()));
    }
    let mut copied = 0usize;
    for abi_entry in sorted_entries(root)? {
        if !abi_entry.is_dir() {
            continue;
        }
        let abi = abi_entry
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let target_dir = libs.join(&abi);
        for file in sorted_entries(&abi_entry)? {
            let name = file
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            if !name.ends_with(".so") {
                continue;
            }
            std::fs::create_dir_all(&target_dir)
                .map_err(|e| format!("create {}: {e}", target_dir.display()))?;
            let target = target_dir.join(&name);
            std::fs::copy(&file, &target).map_err(|e| format!("copy {}: {e}", file.display()))?;
            let metadata =
                std::fs::metadata(&file).map_err(|e| format!("stat {}: {e}", file.display()))?;
            copy_permissions(&metadata, &target)?;
            copied += 1;
        }
    }
    if copied == 0 {
        return Err(format!(
            "{}: no *.so libraries to pack — the build produced no native output",
            root.display()
        ));
    }
    Ok(())
}

/// Keep a source `hnp.json` (after the checks `hnpcli` performs) or generate the reference's
/// shape: `type`, `name`, `version`, and an empty `install` object.
fn write_or_check_hnp_json(staged: &Path, declaration: &HnpDeclaration) -> Result<(), String> {
    let path = staged.join("hnp.json");
    let text = if path.is_file() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("{}: hnp.json is not JSON: {e}", path.display()))?;
        check_metadata(&value, declaration, &path)?;
        check_link_sources(&value, staged, &path)?;
        text
    } else {
        let value = serde_json::json!({
            "type": "hnp-config",
            "name": declaration.name,
            "version": declaration.version,
            "install": {},
        });
        let mut generated =
            serde_json::to_string_pretty(&value).map_err(|e| format!("render hnp.json: {e}"))?;
        // `AddHnpCfgFileToZip` writes `strlen + 1`: the installer mallocs exactly the entry
        // length and hands it to cJSON without appending a terminator, so the generated
        // metadata carries the NUL byte. A source file is copied verbatim, as `hnpcli` does.
        generated.push('\0');
        generated
    };
    std::fs::write(&path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Validate a source `hnp.json` against the declaration and the payload, the way `hnpcli`
/// reads it; absent metadata is fine because `pack` generates the reference shape.
fn check_source_metadata(source: &Path, declaration: &HnpDeclaration) -> Result<(), String> {
    let path = source.join("hnp.json");
    if !path.is_file() {
        return Ok(());
    }
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: hnp.json is not JSON: {e}", path.display()))?;
    check_metadata(&value, declaration, &path)?;
    check_link_sources(&value, source, &path)
}

/// The metadata fields `hnpcli` validates: `type` is `hnp-config`, and `name`/`version` are
/// the declared ones.
fn check_metadata(
    value: &serde_json::Value,
    declaration: &HnpDeclaration,
    path: &Path,
) -> Result<(), String> {
    if value.get("type").and_then(serde_json::Value::as_str) != Some("hnp-config") {
        return Err(format!("{}: type must be \"hnp-config\"", path.display()));
    }
    for field in ["name", "version"] {
        let found = value
            .get(field)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let declared = if field == "name" {
            &declaration.name
        } else {
            &declaration.version
        };
        if found != declared {
            return Err(format!(
                "{}: {field} '{}' does not match the declaration '{}'",
                path.display(),
                found,
                declared
            ));
        }
    }
    Ok(())
}

/// Every declared symlink source must exist in the payload (`GetHnpCfgInfo`); `..` is refused
/// the same way the installer refuses it at install time.
fn check_link_sources(value: &serde_json::Value, staged: &Path, path: &Path) -> Result<(), String> {
    let Some(links) = value
        .get("install")
        .and_then(|install| install.get("links"))
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(());
    };
    for link in links {
        let source = link
            .get("source")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| format!("{}: a link has no source", path.display()))?;
        let target = link.get("target").and_then(serde_json::Value::as_str);
        if source.contains("..") || target.is_some_and(|target| target.contains("..")) {
            return Err(format!(
                "{}: link source/target '..' is refused",
                path.display()
            ));
        }
        let relative = source.trim_start_matches('/');
        if !staged.join(relative).exists() {
            return Err(format!(
                "{}: link source '{}' does not exist in the payload ({} is missing)",
                path.display(),
                source,
                staged.join(relative).display()
            ));
        }
    }
    Ok(())
}

/// Write the package: the payload directory as a top-level entry, every directory as its own
/// entry, and every file DEFLATED at the best level with its mode in the external attributes.
fn write_zip(staged: &Path, name: &str, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let dir_options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9))
        .unix_permissions(0);
    writer
        .start_file(format!("{name}/"), dir_options)
        .map_err(|e| format!("zip entry {name}/: {e}"))?;
    walk_into_zip(staged, name, &mut writer, dir_options)?;
    writer.finish().map_err(|e| format!("finish: {e}"))?;
    Ok(())
}

fn walk_into_zip(
    dir: &Path,
    prefix: &str,
    writer: &mut zip::ZipWriter<std::fs::File>,
    dir_options: zip::write::SimpleFileOptions,
) -> Result<(), String> {
    for entry in sorted_entries(dir)? {
        let name = entry
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let zip_path = format!("{prefix}/{name}");
        let metadata = std::fs::symlink_metadata(&entry)
            .map_err(|e| format!("stat {}: {e}", entry.display()))?;
        if metadata.is_dir() {
            writer
                .start_file(format!("{zip_path}/"), dir_options)
                .map_err(|e| format!("zip entry {zip_path}/: {e}"))?;
            walk_into_zip(&entry, &zip_path, writer, dir_options)?;
        } else if metadata.is_file() {
            let mode = mode_of(&metadata);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(9))
                .unix_permissions(mode);
            writer
                .start_file(zip_path.clone(), options)
                .map_err(|e| format!("zip entry {zip_path}: {e}"))?;
            let body =
                std::fs::read(&entry).map_err(|e| format!("read {}: {e}", entry.display()))?;
            use std::io::Write;
            writer
                .write_all(&body)
                .map_err(|e| format!("write {zip_path}: {e}"))?;
        } else {
            return Err(format!("{}: not a regular file", entry.display()));
        }
    }
    Ok(())
}

fn sorted_entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("read {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    Ok(entries)
}

fn mode_of(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0o644
    }
}

fn copy_permissions(from: &std::fs::Metadata, to: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        std::fs::set_permissions(to, from.permissions())
            .map_err(|e| format!("mode {}: {e}", to.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = (from, to);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-hnp-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    fn declaration(source: Option<&str>, modules: &[&str]) -> HnpDeclaration {
        HnpDeclaration {
            name: "hnpsample".to_string(),
            version: "1.1".to_string(),
            source: source.map(str::to_string),
            modules: modules.iter().map(|module| module.to_string()).collect(),
            package_type: "private".to_string(),
            hap: None,
            abi: None,
        }
    }

    /// The package keeps the payload directory as its top-level entry, stores a generated
    /// hnp.json, and copies the built libs under `libs/<abi>/`.
    #[test]
    fn the_package_carries_the_tree_metadata_and_built_libs() {
        let root = scratch("tree");
        let project = root.join("project");
        let source = project.join("hnp/hnpsample");
        std::fs::create_dir_all(source.join("bin")).unwrap();
        std::fs::write(source.join("bin/hnpsample"), b"#!/bin/sh\n").unwrap();
        let libs = project.join("build/hvolt-out/libs/arm64-v8a");
        std::fs::create_dir_all(&libs).unwrap();
        std::fs::write(libs.join("libhnpsample.so"), b"so-bytes").unwrap();

        let out = project.join("build/hnpsample.hnp");
        pack(
            &declaration(Some("hnp/hnpsample"), &["entry"]),
            &project,
            &[project.join("build/hvolt-out/libs")],
            &out,
        )
        .expect("pack");

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "hnpsample/",
                "hnpsample/bin/",
                "hnpsample/bin/hnpsample",
                "hnpsample/hnp.json",
                "hnpsample/libs/",
                "hnpsample/libs/arm64-v8a/",
                "hnpsample/libs/arm64-v8a/libhnpsample.so",
            ]
        );
        let mut json = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("hnpsample/hnp.json").unwrap(),
            &mut json,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(json.trim_end_matches('\0')).unwrap();
        assert_eq!(value["type"], "hnp-config");
        assert_eq!(value["name"], "hnpsample");
        assert_eq!(value["version"], "1.1");
        assert_eq!(value["install"], serde_json::json!({}));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A source hnp.json must match the declaration and every link source must exist.
    #[test]
    fn a_source_hnp_json_is_checked_not_copied_blindly() {
        let root = scratch("json");
        let project = root.join("project");
        let source = project.join("payload");
        std::fs::create_dir_all(source.join("bin")).unwrap();
        std::fs::write(source.join("bin/tool"), b"elf").unwrap();
        std::fs::write(
            source.join("hnp.json"),
            r#"{"type":"hnp-config","name":"other","version":"1.1","install":{}}"#,
        )
        .unwrap();
        let error = pack(
            &declaration(Some("payload"), &[]),
            &project,
            &[],
            &project.join("build/hnpsample.hnp"),
        )
        .unwrap_err();
        assert!(error.contains("name 'other'"), "{error}");

        std::fs::write(
            source.join("hnp.json"),
            r#"{"type":"hnp-config","name":"hnpsample","version":"1.1","install":{"links":[{"source":"/bin/missing","target":"tool"}]}}"#,
        )
        .unwrap();
        let error = pack(
            &declaration(Some("payload"), &[]),
            &project,
            &[],
            &project.join("build/hnpsample.hnp"),
        )
        .unwrap_err();
        assert!(error.contains("/bin/missing"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A declaration with no payload source and no modules is refused instead of writing an
    /// empty container.
    #[test]
    fn an_empty_package_is_not_written() {
        let project = scratch("empty");
        let error = check(&[declaration(None, &[])], &project, &[]).unwrap_err();
        assert!(error.contains("source"), "{error}");
        let _ = std::fs::remove_dir_all(project);
    }

    #[test]
    fn declarations_parse_either_an_array_or_one_table() {
        let root = scratch("declarations");
        let array = root.join("array.toml");
        std::fs::write(
            &array,
            "[[app.hnp]]\nname = \"a\"\nversion = \"1\"\n[[app.hnp]]\nname = \"b\"\nversion = \"2\"\n",
        )
        .unwrap();
        let parsed = declarations(&array).expect("array");
        assert_eq!(parsed.len(), 2);
        let single = root.join("single.toml");
        std::fs::write(&single, "[app.hnp]\nname = \"a\"\nversion = \"1\"\n").unwrap();
        assert_eq!(declarations(&single).expect("single").len(), 1);
        let none = root.join("none.toml");
        std::fs::write(&none, "[app]\nbundle = \"com.example.demo\"\n").unwrap();
        assert!(declarations(&none).expect("none").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
