// app_pack: assemble the App package (`.app`) from the HAP/HSP files a build produced.
//
// Replaces `java -jar app_packing_tool.jar --mode app` (the reference's `app_packager.cpp`).
// The container is a zip:
//
//   * one DEFLATED entry per package, named after the module (`entry.hap`, `shared.hsp`); a
//     debug package carries no compression, a release package the default level;
//   * each package is staged through a copy whose embedded `pack.info` is replaced by the
//     app-level one (`--replace-pack-info` defaults to true in the reference);
//   * the app-level `pack.info` at the root, stored;
//   * the card snapshot package `pack.res` at the root, stored, when the project has one.
//
// The app-level `pack.info` is the merge hvigor's `MakeProjectPackInfo` performs: the first
// package's `summary.app`, one `summary.modules` entry per module name, and the concatenation
// of every package's `packages` array.
//
// The reference also checks that the inputs form one bundle: same bundleName, bundleType,
// versionCode and debug flag, and unique module names. That check lives here because the app
// container is the first place the packages are considered together.
//
// Not here: HNP/HQF/APPQF/patch containers, content encryption (pac.json is a privacy
// profile, not encryption), SO deduplication and the
// atomic-service size limits.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// One built package that goes into the app.
pub struct AppPackage {
    /// The built `*-unsigned.hap` / `*.hsp` the build wrote.
    pub path: PathBuf,
    /// The zip entry name inside the app (the file name without the unsigned/signed mark).
    pub entry: String,
    /// `app.debug` from the package's manifest: debug packages carry no compression.
    pub debug: bool,
}

/// The fields the app container checks across its inputs, read from one package's manifest.
pub struct PackageFacts {
    pub bundle_name: String,
    pub bundle_type: String,
    pub version_code: u64,
    pub debug: bool,
    pub module_name: String,
}

/// The entry name inside the app: the file name with `-unsigned`/`-signed` removed.
pub fn entry_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return name;
    };
    let stem = stem
        .strip_suffix("-unsigned")
        .or_else(|| stem.strip_suffix("-signed"))
        .unwrap_or(stem);
    format!("{stem}.{extension}")
}

/// Read the bundle/module facts one package declares in its `module.json`.
pub fn package_facts(path: &Path) -> Result<PackageFacts, String> {
    let text = read_zip_entry(path, "module.json")?;
    let manifest: Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: module.json is not JSON: {e}", path.display()))?;
    let app = manifest
        .get("app")
        .ok_or_else(|| format!("{}: module.json has no app block", path.display()))?;
    let module = manifest
        .get("module")
        .ok_or_else(|| format!("{}: module.json has no module block", path.display()))?;
    Ok(PackageFacts {
        bundle_name: app
            .get("bundleName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        bundle_type: app
            .get("bundleType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        version_code: app.get("versionCode").and_then(Value::as_u64).unwrap_or(0),
        debug: app.get("debug").and_then(Value::as_bool).unwrap_or(false),
        module_name: module
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// Merge the packages' `pack.info` files into the app-level one.
///
/// The first file names the app block; every distinct module contributes its
/// `summary.modules` entry; the `packages` arrays concatenate in input order, which is the
/// order the packages were declared in.
pub fn merge_pack_info(infos: &[PathBuf]) -> Result<Value, String> {
    if infos.is_empty() {
        return Err("an app needs at least one package's pack.info".to_string());
    }
    let mut app: Option<Value> = None;
    let mut modules: Vec<Value> = Vec::new();
    let mut packages: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for path in infos {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let info: Value = serde_json::from_str(&text)
            .map_err(|e| format!("{}: pack.info is not JSON: {e}", path.display()))?;
        let summary = info
            .get("summary")
            .ok_or_else(|| format!("{}: pack.info has no summary block", path.display()))?;
        if app.is_none() {
            app = summary.get("app").cloned();
        }
        let module = summary
            .get("modules")
            .and_then(|modules| modules.get(0))
            .cloned()
            .ok_or_else(|| format!("{}: pack.info has no summary.modules[0]", path.display()))?;
        let module_name = module
            .get("distro")
            .and_then(|distro| distro.get("moduleName"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        // One module contributes one digest even when the product list repeats it; the package
        // array still concatenates every entry, as the reference merge does.
        if module_name.is_empty() || seen.insert(module_name) {
            modules.push(module);
        }
        let list = info
            .get("packages")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{}: pack.info has no packages array", path.display()))?;
        packages.extend(list.iter().cloned());
    }
    Ok(json!({
        "summary": {
            "app": app.unwrap_or_else(|| json!({})),
            "modules": modules,
        },
        "packages": packages,
    }))
}

/// Write the merged app-level `pack.info`.
pub fn write_pack_info(value: &Value, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| format!("render pack.info: {e}"))?;
    std::fs::write(out, text).map_err(|e| format!("write {}: {e}", out.display()))
}

/// Check that the packages form one bundle, the way the reference validates an app.
pub fn validate(packages: &[AppPackage]) -> Result<(), String> {
    let facts: Vec<(&AppPackage, PackageFacts)> = packages
        .iter()
        .map(|package| Ok((package, package_facts(&package.path)?)))
        .collect::<Result<_, String>>()?;
    let Some((first_package, first)) = facts.first() else {
        return Err("no package to assemble into an app".to_string());
    };
    let mut modules: BTreeSet<&str> = BTreeSet::new();
    for (package, fact) in &facts {
        for (field, mine, theirs) in [
            (
                "bundleName",
                fact.bundle_name.as_str(),
                first.bundle_name.as_str(),
            ),
            (
                "bundleType",
                fact.bundle_type.as_str(),
                first.bundle_type.as_str(),
            ),
        ] {
            if mine != theirs {
                return Err(format!(
                    "{} and {} disagree on {field}: {mine} vs {theirs} — an app holds one bundle",
                    first_package.path.display(),
                    package.path.display()
                ));
            }
        }
        if fact.version_code != first.version_code {
            return Err(format!(
                "{} and {} disagree on versionCode: {} vs {}",
                first_package.path.display(),
                package.path.display(),
                fact.version_code,
                first.version_code
            ));
        }
        if fact.debug != first.debug {
            return Err(format!(
                "{} and {} disagree on debug: {} vs {}",
                first_package.path.display(),
                package.path.display(),
                fact.debug,
                first.debug
            ));
        }
        if !modules.insert(fact.module_name.as_str()) {
            return Err(format!(
                "{}: module name '{}' is declared by more than one package",
                package.path.display(),
                fact.module_name
            ));
        }
    }
    Ok(())
}

/// Build the app at `out` from the built packages, the app-level pack.info and, when the
/// project has one, the card resource package.
pub fn pack(
    packages: &[AppPackage],
    pack_info: &Path,
    pack_res: Option<&Path>,
    out: &Path,
) -> Result<(), String> {
    if packages.is_empty() {
        return Err("an app needs at least one HAP or HSP".to_string());
    }
    validate(packages)?;
    let staging = staging_dir(out);
    if staging.exists() {
        std::fs::remove_dir_all(&staging)
            .map_err(|e| format!("clean {}: {e}", staging.display()))?;
    }
    std::fs::create_dir_all(&staging).map_err(|e| format!("create {}: {e}", staging.display()))?;
    let assembled = assemble(packages, pack_info, pack_res, out, &staging);
    let _ = std::fs::remove_dir_all(&staging);
    assembled
}

fn staging_dir(out: &Path) -> PathBuf {
    out.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".app-staging-{}", std::process::id()))
}

fn assemble(
    packages: &[AppPackage],
    pack_info: &Path,
    pack_res: Option<&Path>,
    out: &Path,
    staging: &Path,
) -> Result<(), String> {
    // Stage each package through a copy whose embedded pack.info is the app-level one.
    let mut staged: Vec<PathBuf> = Vec::with_capacity(packages.len());
    for (index, package) in packages.iter().enumerate() {
        let target = staging.join(format!("{index}-{}", package.entry));
        rewrite_pack_info(&package.path, pack_info, &target)?;
        staged.push(target);
    }

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    for (package, path) in packages.iter().zip(&staged) {
        // The reference deflates a debug package at zlib level 0 (no compression) and a release
        // package at the wrapper's default level. This writer rejects level 0 for DEFLATED, so
        // a debug package is STORED: the same "no compression" result, a different method tag.
        let options = if package.debug {
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .unix_permissions(0o644)
        } else {
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(0o644)
        };
        writer
            .start_file(package.entry.as_str(), options)
            .map_err(|e| format!("zip entry {}: {e}", package.entry))?;
        let body = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        writer
            .write_all(&body)
            .map_err(|e| format!("write {}: {e}", package.entry))?;
    }
    // `CompressOtherFiles` restores the STORED default before adding the metadata entries.
    let stored = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o644);
    writer
        .start_file("pack.info", stored)
        .map_err(|e| format!("zip entry pack.info: {e}"))?;
    let body =
        std::fs::read(pack_info).map_err(|e| format!("read {}: {e}", pack_info.display()))?;
    writer
        .write_all(&body)
        .map_err(|e| format!("write pack.info: {e}"))?;
    if let Some(pack_res) = pack_res {
        writer
            .start_file("pack.res", stored)
            .map_err(|e| format!("zip entry pack.res: {e}"))?;
        let body =
            std::fs::read(pack_res).map_err(|e| format!("read {}: {e}", pack_res.display()))?;
        writer
            .write_all(&body)
            .map_err(|e| format!("write pack.res: {e}"))?;
    }
    writer.finish().map_err(|e| format!("finish: {e}"))?;
    Ok(())
}

/// Copy one package into `out`, replacing its embedded `pack.info` with `pack_info`.
fn rewrite_pack_info(package: &Path, pack_info: &Path, out: &Path) -> Result<(), String> {
    let file =
        std::fs::File::open(package).map_err(|e| format!("open {}: {e}", package.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("{}: not a package archive: {e}", package.display()))?;
    let target =
        std::fs::File::create(out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let mut writer = zip::ZipWriter::new(target);
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("{}: entry {index}: {e}", package.display()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if name == "pack.info" {
            continue;
        }
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(entry.unix_mode().unwrap_or(0o644));
        writer
            .start_file(name.clone(), options)
            .map_err(|e| format!("zip entry {name}: {e}"))?;
        let mut body = Vec::new();
        entry
            .read_to_end(&mut body)
            .map_err(|e| format!("read {name}: {e}"))?;
        writer
            .write_all(&body)
            .map_err(|e| format!("write {name}: {e}"))?;
    }
    let stored = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o644);
    writer
        .start_file("pack.info", stored)
        .map_err(|e| format!("zip entry pack.info: {e}"))?;
    let body =
        std::fs::read(pack_info).map_err(|e| format!("read {}: {e}", pack_info.display()))?;
    writer
        .write_all(&body)
        .map_err(|e| format!("write pack.info: {e}"))?;
    writer.finish().map_err(|e| format!("finish: {e}"))?;
    Ok(())
}

fn read_zip_entry(path: &Path, wanted: &str) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("{}: not a package archive: {e}", path.display()))?;
    let mut entry = archive
        .by_name(wanted)
        .map_err(|e| format!("{}: no {wanted}: {e}", path.display()))?;
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("hvolt-app-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch");
        root
    }

    fn module_json(bundle: &str, version: u64, module: &str, debug: bool) -> String {
        json!({
            "app": {
                "bundleName": bundle,
                "bundleType": "app",
                "versionCode": version,
                "debug": debug,
            },
            "module": { "name": module, "type": "entry" },
        })
        .to_string()
    }

    fn package_archive(root: &Path, name: &str, module_json: &str) -> PathBuf {
        let path = root.join(name);
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file("module.json", options).unwrap();
        writer.write_all(module_json.as_bytes()).unwrap();
        writer.start_file("pack.info", options).unwrap();
        writer.write_all(b"{}").unwrap();
        writer.start_file("resources.index", options).unwrap();
        writer.write_all(b"index").unwrap();
        writer.finish().unwrap();
        path
    }

    fn pack_info(module: &str, product: &str) -> String {
        json!({
            "summary": {
                "app": {"bundleName": "com.example.demo", "bundleType": "app",
                        "version": {"code": 1000000, "name": "1.0.0"}},
                "modules": [{"distro": {"moduleName": module, "moduleType": "entry",
                                         "deliveryWithInstall": true, "installationFree": false}}],
            },
            "packages": [{"name": format!("{module}-{product}"), "moduleType": "entry"}],
        })
        .to_string()
    }

    #[test]
    fn entry_names_drop_the_build_and_sign_marks() {
        assert_eq!(
            entry_name(Path::new("build/entry-unsigned.hap")),
            "entry.hap"
        );
        assert_eq!(
            entry_name(Path::new("output/shared-signed.hsp")),
            "shared.hsp"
        );
        assert_eq!(entry_name(Path::new("build/plain.hsp")), "plain.hsp");
    }

    #[test]
    fn merging_pack_info_keeps_one_digest_per_module_and_all_packages() {
        let one = merge_pack_info(&[PathBuf::from("/dev/null")]);
        assert!(one.is_err(), "an unreadable pack.info must fail");

        let root = scratch("merge");
        let a = root.join("a.pack.info");
        let b = root.join("b.pack.info");
        std::fs::write(&a, pack_info("entry", "default")).unwrap();
        std::fs::write(&b, pack_info("entry2", "default")).unwrap();
        let merged = merge_pack_info(&[a, b]).expect("merge");
        assert_eq!(merged["summary"]["app"]["bundleName"], "com.example.demo");
        assert_eq!(
            merged["summary"]["modules"].as_array().map(Vec::len),
            Some(2)
        );
        assert_eq!(merged["packages"].as_array().map(Vec::len), Some(2));
        assert_eq!(merged["packages"][1]["name"], "entry2-default");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn inconsistent_bundles_are_refused_across_packages() {
        let root = scratch("validate");
        let a = package_archive(
            &root,
            "a-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
        );
        let b = package_archive(
            &root,
            "b-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
        );
        let packages = vec![
            AppPackage {
                path: a,
                entry: "entry.hap".to_string(),
                debug: true,
            },
            AppPackage {
                path: b,
                entry: "entry.hap".to_string(),
                debug: true,
            },
        ];
        let error = validate(&packages).unwrap_err();
        assert!(error.contains("module name 'entry'"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The container keeps the packages under their module names, replaces their embedded
    /// pack.info, and stores the metadata entries at the root.
    #[test]
    fn the_app_carries_the_packages_pack_info_and_pack_res() {
        let root = scratch("container");
        let first = package_archive(
            &root,
            "entry-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry", true),
        );
        let second = package_archive(
            &root,
            "entry2-unsigned.hap",
            &module_json("com.example.demo", 1000000, "entry2", true),
        );
        let info = root.join("pack.info");
        std::fs::write(&info, pack_info("entry", "default")).unwrap();
        let res = root.join("pack.res");
        std::fs::write(&res, b"res-bytes").unwrap();
        let out = root.join("demo-default-unsigned.app");
        let packages = vec![
            AppPackage {
                path: first,
                entry: "entry.hap".to_string(),
                debug: true,
            },
            AppPackage {
                path: second,
                entry: "entry2.hap".to_string(),
                debug: true,
            },
        ];
        pack(&packages, &info, Some(&res), &out).expect("pack");

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["entry.hap", "entry2.hap", "pack.info", "pack.res"]
        );

        // The inner package still carries a pack.info, now the app-level one.
        let mut inner = Vec::new();
        archive
            .by_name("entry.hap")
            .unwrap()
            .read_to_end(&mut inner)
            .unwrap();
        let mut inner_zip = zip::ZipArchive::new(std::io::Cursor::new(inner)).expect("inner zip");
        let mut embedded = String::new();
        inner_zip
            .by_name("pack.info")
            .unwrap()
            .read_to_string(&mut embedded)
            .unwrap();
        assert!(embedded.contains("\"entry-default\""), "{embedded}");
        let _ = std::fs::remove_dir_all(root);
    }
}
