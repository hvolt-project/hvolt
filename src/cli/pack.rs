// pack: reassemble the declared packages from the intermediates the last build left in
// build/ — the compiler chain is not touched.
//
// The packing and the signing are the build's own implementations: the same `hap_pack::pack`
// over the same output directories the build planned (`build/hvolt-out` for the first package,
// `build/hvolt-out/<module>` for every later one), and — when `[app.signing]` declares
// materials for the product — the same `sign_app` call with the same fields. A shared module
// (HSP) is a package the build itself produces, so pack replays it through that one packer.
//
// Two containers ride on top of that replay, both following the reference build's own planning:
//   * a project with more than one HAP member is an application: the built packages are
//     assembled into `<name>-<product>-unsigned.app` with the merged app-level pack.info
//     (`app_pack`), then signed with the same materials into `output/<...>-signed.app`;
//   * a project with an `EntryCard/` directory at its root gets the card resource package
//     `build/pack.res` (`res_pack`), which the app carries at its root.
//
// A `[[app.hnp]]` declaration adds a native software package (`hnp_pack`, following `hnpcli
// pack`): the payload is assembled from the declared source tree and the built native libs of
// the named modules, then embedded in its owning HAP the way `app_packing_tool --hnp-path` and
// the reference module schema place it — `hnp/<abi>/<name>.hnp` in the archive, and
// `module.hnpPackages[{package, type}]` in that module's `module.json`. The container is signed
// by the same `sign_app` call as every other package, so the HAP signature covers the HNP; no
// standalone `.hnp` is left in `build/` as an unsigned deliverable.
//
// A `[[app.patch]]` declaration builds a quick-fix payload (`patch_pack`) from the module's
// real build output: an HQF whose root carries `patch.json` plus the full `ets/` tree, the
// built `libs/`, and an optional `resources/` tree, signed with the same HAP materials. A
// `[[app.appqf]]` declaration groups signed HQFs by file name after signing; the container is
// validated against the device rules (same app/version/patch fields, unique module names with
// disjoint device types) and is not signed itself.
//
// What pack does not do: HNP installation/running (device side), independent HNP signing,
// quick-fix deployment (device side), real cold-reload incremental abc generation, content
// encryption, SO deduplication, and the atomic-service size limits. (`pac.json` is a privacy
// profile, not encryption.) Those are named later slices, not silent partial output.

use std::path::{Path, PathBuf};

use crate::build::artifacts::{app_pack, hap_pack, hnp_pack, patch_pack, res_pack};

/// `hvolt pack`: reassemble the declared packages from build/ without recompiling.
pub(crate) fn pack(product: Option<String>) {
    match run_pack(Path::new("."), product.as_deref()) {
        Ok(outcome) => {
            println!("  sha256 {}", outcome.sha256);
        }
        Err(e) => {
            eprintln!("✗ {e}");
            crate::support::cli_exit(1);
        }
    }
}

/// What one pack answered with; the shape gate validates the producer's output.
///
/// The declared `pack.data` payload is the first package in declaration order — the entry HAP
/// whenever the project has one. The shared packages, the app container and the resource
/// package that ride beside it are reported as artifacts; the payload keeps its
/// single-package shape.
pub struct PackOutcome {
    pub product: String,
    pub package: String,
    pub unsigned: PathBuf,
    pub signed: Option<PathBuf>,
    pub bytes: u64,
    pub sha256: String,
}

/// The registry's `pack.data` payload — the same producer the command face reads.
pub fn pack_data(outcome: &PackOutcome) -> serde_json::Value {
    serde_json::json!({
        "product": outcome.product,
        "package": outcome.package,
        "unsigned": outcome.unsigned.display().to_string(),
        "signed": outcome.signed.as_ref().map(|path| path.display().to_string()),
        "bytes": outcome.bytes,
        "sha256": outcome.sha256,
    })
}

/// One package the build planned, replayed from its own intermediate directory.
#[derive(Clone)]
struct PlannedPack {
    name: String,
    is_hsp: bool,
    out_dir: PathBuf,
}

impl PlannedPack {
    /// The artifact's extension: a shared package is a `.hsp`, everything else a `.hap`.
    fn extension(&self) -> &'static str {
        if self.is_hsp {
            "hsp"
        } else {
            "hap"
        }
    }
}

/// The intermediate parts every package needs before it can be packed.
const INTERMEDIATE_PARTS: [&str; 6] = [
    "module.json",
    "resources.index",
    "resources",
    "pack.info",
    "pkgContextInfo.json",
    "ets/modules.abc",
];

/// Plan one artifact per non-HAR member, in declaration order.
///
/// The first package keeps `build/hvolt-out` itself and every later one gets
/// `build/hvolt-out/<name>` — the exact layout `native_build` plans, so a project the build
/// already produced is found where the build left it. HAR members produce no package and are
/// filtered out by the caller.
fn plan_packages(packages: &[(String, bool)], out_root: &Path) -> Vec<PlannedPack> {
    packages
        .iter()
        .enumerate()
        .map(|(index, (name, is_hsp))| PlannedPack {
            name: name.clone(),
            is_hsp: *is_hsp,
            out_dir: if index == 0 {
                out_root.to_path_buf()
            } else {
                out_root.join(name)
            },
        })
        .collect()
}

/// The members that produce a package, in declaration order: every non-HAR module, with
/// whether it is a shared package.
fn declared_packages(
    modules: &[(String, crate::support::config::ModuleConfig)],
) -> Vec<(String, bool)> {
    modules
        .iter()
        .filter(|(_, cfg)| !cfg.module.is_har())
        .map(|(_, cfg)| (cfg.module.name.clone(), cfg.module.is_hsp()))
        .collect()
}

/// A project is an application when it declares more than one HAP member: the reference
/// packages that set into `.app`, while one HAP keeps the per-package output unchanged.
fn assembles_app(packages: &[(String, bool)]) -> bool {
    packages.iter().filter(|(_, is_hsp)| !*is_hsp).count() > 1
}

/// The name the app artifact carries: the project's declared name, or the bundle when the
/// project leaves the name empty.
fn app_name(app: &crate::support::config::AppFields) -> String {
    let name = app.name.trim();
    if name.is_empty() {
        app.bundle.trim().to_string()
    } else {
        name.to_string()
    }
}

fn run_pack(project: &Path, product: Option<&str>) -> Result<PackOutcome, String> {
    let root_toml = project.join("hvolt.toml");
    let declared = crate::support::config::AppConfig::from_file(&root_toml)
        .map_err(|e| format!("read {}: {e}", root_toml.display()))?;
    let product_name = product
        .map(str::to_string)
        .unwrap_or_else(|| declared.default_product_name().to_string());
    let app_config = declared.with_product(&product_name)?;
    let app = &app_config.app;
    let hnp = hnp_pack::declarations(&root_toml)?;
    let (patches, appqfs) = patch_pack::declarations(&root_toml)?;
    let (modules, _) = crate::translator::discover_modules(project, &app_config)?;

    // Name what is missing instead of guessing around it.
    let mut missing: Vec<String> = Vec::new();
    if app.bundle.is_empty() {
        missing.push("[app] bundle".to_string());
    }
    if modules.is_empty() {
        missing.push("a module member ([app] members)".to_string());
    }
    let packages = declared_packages(&modules);
    if packages.is_empty() {
        missing.push(
            "a HAP or HSP member (a [module] of type \"har\" produces no package)".to_string(),
        );
    }
    if !missing.is_empty() {
        return Err(format!("hvolt.toml is missing: {}", missing.join("; ")));
    }

    let out_root = project.join("build/hvolt-out");
    let plans = plan_packages(&packages, &out_root);

    // Patches are signed on the HAP chain, so their declarations can be rejected before any
    // package is written; an APPQF that names an undeclared patch fails here too.
    let signing = app.signing_for(&product_name);
    let signing_ready = signing
        .map(|signing| !signing.passwords_look_encoded())
        .unwrap_or(false);
    patch_pack::check(&patches, &appqfs, &packages, signing_ready)?;

    // Check every package before writing any, so a missing intermediate names every part and
    // leaves no half-rewritten build directory behind.
    for plan in &plans {
        let missing_parts: Vec<&str> = INTERMEDIATE_PARTS
            .iter()
            .filter(|part| !plan.out_dir.join(part).exists())
            .copied()
            .collect();
        if !missing_parts.is_empty() {
            return Err(format!(
                "{}: intermediates missing ({}) — run `hvolt build` first",
                plan.out_dir.display(),
                missing_parts.join(", ")
            ));
        }
    }

    // Validate every HNP declaration before writing any package: a bad source or a module
    // without native output must not leave half a build directory behind.
    if !hnp.is_empty() {
        let roots: Vec<(String, PathBuf)> = plans
            .iter()
            .map(|plan| (plan.name.clone(), plan.out_dir.join("libs")))
            .collect();
        hnp_pack::check(&hnp, project, &roots)?;
    }

    // Resolve every package's owning HAP and embed ABI before any package is written: a
    // declaration pointing at an HSP (or an unknown module) must fail here, not after the HAP
    // that was supposed to carry it has already been assembled.
    let hap_plans: Vec<&PlannedPack> = plans
        .iter()
        .filter(|plan| plan.extension() == "hap")
        .collect();
    let mut hnp_by_module: std::collections::BTreeMap<String, Vec<&hnp_pack::HnpDeclaration>> =
        std::collections::BTreeMap::new();
    for declaration in &hnp {
        let target = match &declaration.hap {
            Some(hap) => hap.clone(),
            None => hap_plans
                .first()
                .map(|plan| plan.name.clone())
                .ok_or_else(|| {
                    format!(
                        "[app.hnp] '{}': the project has no HAP package to carry it",
                        declaration.name
                    )
                })?,
        };
        let Some(plan) = hap_plans.iter().find(|plan| plan.name == target) else {
            return Err(format!(
                "[app.hnp] '{}': hap '{target}' is not a HAP package (declared: {})",
                declaration.name,
                hap_plans
                    .iter()
                    .map(|plan| plan.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        let roots: Vec<PathBuf> = declaration
            .modules
            .iter()
            .map(|module| plan_lib_root(module, &plans))
            .collect::<Result<_, String>>()?;
        if declaration.abi.is_none() {
            hnp_pack::package_abi(&roots)?;
        }
        let _ = plan;
        hnp_by_module.entry(target).or_default().push(declaration);
    }

    let build_dir = project.join("build");
    let hnp_staging = build_dir.join(format!(".hnp-embed-{}", std::process::id()));
    if !hnp.is_empty() {
        std::fs::create_dir_all(&hnp_staging)
            .map_err(|e| format!("create HNP staging {}: {e}", hnp_staging.display()))?;
    }
    // Removes the staging tree on every exit path, including an early `?`.
    struct HnpStaging(PathBuf);
    impl Drop for HnpStaging {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _hnp_staging_guard = (!hnp.is_empty()).then(|| HnpStaging(hnp_staging.clone()));

    let mut packed: Vec<(PlannedPack, PathBuf)> = Vec::with_capacity(plans.len());
    for plan in &plans {
        let mut inputs = hap_pack::inputs_from_hvolt_out(&plan.out_dir);
        let mut embedded: Vec<String> = Vec::new();
        if let Some(declarations) = hnp_by_module.get(&plan.name) {
            for declaration in declarations {
                let roots: Vec<PathBuf> = declaration
                    .modules
                    .iter()
                    .map(|module| plan_lib_root(module, &plans))
                    .collect::<Result<_, String>>()?;
                let abi = match &declaration.abi {
                    Some(abi) => abi.clone(),
                    None => hnp_pack::package_abi(&roots)?,
                };
                let out = hnp_staging
                    .join("hnp")
                    .join(&abi)
                    .join(format!("{}.hnp", declaration.name));
                hnp_pack::pack(declaration, project, &roots, &out)?;
                embedded.push(format!("hnp/{abi}/{}.hnp", declaration.name));
                println!(
                    "✓ packed native package {}.hnp ({}, {} B)",
                    declaration.name,
                    declaration.package_type,
                    std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0)
                );
            }
            let staged_json = hnp_staging.join(format!("{}.module.json", plan.name));
            declare_hnp_packages(
                &plan.out_dir.join("module.json"),
                &staged_json,
                declarations,
            )?;
            inputs.module_json = staged_json;
            inputs.hnp_dir = Some(hnp_staging.join("hnp"));
        }
        let unsigned = build_dir.join(format!("{}-unsigned.{}", plan.name, plan.extension()));
        hap_pack::pack(&inputs, &unsigned)?;
        record_artifact(&unsigned);
        println!("✓ packed {}", unsigned.display());
        for entry in &embedded {
            println!("  embedded {entry}");
        }
        packed.push((plan.clone(), unsigned));
    }

    // Quick-fix payloads: an HQF per declaration, built from the module's real build output
    // (full `ets/` tree in this slice, plus built libs and an optional resources directory).
    // The HAP signing pass below does not pick `.hqf` files up, so they are signed separately
    // on the same materials after that pass.
    let mut unsigned_hqfs: Vec<(PathBuf, &patch_pack::PatchDeclaration)> = Vec::new();
    for declaration in &patches {
        let plan = plans
            .iter()
            .find(|plan| plan.name == declaration.module)
            .ok_or_else(|| {
                format!(
                    "[app.patch] '{}': module '{}' produces no package",
                    declaration.name, declaration.module
                )
            })?;
        let out = build_dir.join(format!("{}-unsigned.hqf", declaration.name));
        patch_pack::build_hqf(declaration, project, &plan.out_dir, &out)?;
        record_artifact(&out);
        println!("✓ packed {}", out.display());
        unsigned_hqfs.push((out, declaration));
    }

    // The card resource package is the reference build's `EntryCard/` trigger: the directory
    // exists at the project root, so it is packed and the app carries it.
    let entry_card = project.join(res_pack::ENTRY_CARD_DIR);
    let pack_res = if entry_card.is_dir() {
        let out = build_dir.join(res_pack::PACK_RES);
        res_pack::pack(&entry_card, &out)?;
        record_artifact(&out);
        println!("✓ packed {}", out.display());
        Some(out)
    } else {
        None
    };

    // Signing rides the build's own implementation: the declared materials through `sign_app`,
    // exactly the call `hvolt build` makes. `sign_app` signs every unsigned package in build/,
    // so the declared shared packages are signed by that same call into the product's output
    // directory.
    let mut signed_hqfs: Vec<(String, PathBuf)> = Vec::new();
    let signed: Vec<PathBuf> = match signing {
        None => {
            println!("  (no signing config, unsigned package left in build/)");
            Vec::new()
        }
        Some(signing) if signing.passwords_look_encoded() => {
            println!(
                "  (signing skipped: store_password/key_password in hvolt.toml look \
                 DevEco-encoded, not plaintext — replace them with the real keystore passwords)"
            );
            println!("  unsigned package left in build/");
            Vec::new()
        }
        Some(signing) => {
            let sdk_env = crate::sdk::manage::detect(app.sdk_path.as_deref().unwrap_or(""))
                .map_err(|e| format!("SDK not available: {e}"))?;
            crate::sign::package::sign_app(
                &sdk_env,
                project,
                &product_name,
                &signing.store_file,
                &signing.store_password,
                &signing.key_alias,
                &signing.key_password,
                &signing.certpath,
                &signing.profile,
                &signing.sign_alg,
            )
            .map_err(|e| format!("Sign failed: {e}"))?;
            let output = crate::sign::package::output_dir(project, &product_name);
            packed
                .iter()
                .map(|(_, unsigned)| {
                    let path = output.join(
                        crate::sign::package::signed_sibling(unsigned)
                            .file_name()
                            .map(|name| name.to_owned())
                            .unwrap_or_default(),
                    );
                    if !path.is_file() {
                        return Err(format!(
                            "signing reported success but {} is missing",
                            path.display()
                        ));
                    }
                    record_artifact(&path);
                    Ok(path)
                })
                .collect::<Result<Vec<_>, String>>()?
        }
    };

    // Sign the HQFs with the same materials and the same in-process signer as HAPs. The signed
    // files land in the product output directory as `<name>-signed.hqf`; an APPQF is only
    // assembled from these, never from the unsigned build intermediates.
    if let Some(signing) = signing {
        if !signing.passwords_look_encoded() && !unsigned_hqfs.is_empty() {
            let sdk_env = crate::sdk::manage::detect(app.sdk_path.as_deref().unwrap_or(""))
                .map_err(|e| format!("SDK not available: {e}"))?;
            let output = crate::sign::package::output_dir(project, &product_name);
            std::fs::create_dir_all(&output)
                .map_err(|e| format!("create {}: {e}", output.display()))?;
            for (unsigned, declaration) in &unsigned_hqfs {
                let name = crate::sign::package::signed_sibling(unsigned)
                    .file_name()
                    .map(|name| name.to_owned())
                    .unwrap_or_default();
                let signed = output.join(name);
                crate::sign::package::sign_package(
                    &sdk_env,
                    unsigned,
                    &signed,
                    &signing.store_file,
                    &signing.store_password,
                    &signing.key_alias,
                    &signing.key_password,
                    &signing.certpath,
                    &signing.profile,
                    &signing.sign_alg,
                )
                .map_err(|e| format!("Sign failed ({}): {e}", declaration.name))?;
                record_artifact(&signed);
                println!("✓ signed {}", signed.display());
                signed_hqfs.push((declaration.name.clone(), signed));
            }
        }
    }

    // APPQF containers: only signed HQFs, and every input must agree on bundle/version/patch
    // fields; `patch_pack::pack_appqf` validates before it writes a single entry.
    for appqf in &appqfs {
        let paths: Vec<PathBuf> = appqf
            .patches
            .iter()
            .map(|name| {
                signed_hqfs
                    .iter()
                    .find(|(patch, _)| patch == name)
                    .map(|(_, path)| path.clone())
                    .ok_or_else(|| {
                        format!(
                            "[app.appqf] '{}': patch '{}' has no signed HQF (missing signing?)",
                            appqf.name, name
                        )
                    })
            })
            .collect::<Result<_, String>>()?;
        let out = build_dir.join(format!("{}.appqf", appqf.name));
        patch_pack::pack_appqf(&paths, &out)?;
        record_artifact(&out);
        println!("✓ packed {}", out.display());
    }

    // More than one HAP: assemble the application container from the built packages, then sign
    // the container with the same materials (`sign-app` in the reference). The per-package
    // signatures above are independent of it.
    let app_unsigned = if assembles_app(&packages) {
        Some(assemble_app(
            project,
            &product_name,
            app,
            &packed,
            pack_res.as_deref(),
        )?)
    } else {
        None
    };
    if let (Some(unsigned), Some(signing)) = (&app_unsigned, signing) {
        if !signing.passwords_look_encoded() {
            let signed_app = sign_artifact(project, &product_name, signing, unsigned)?;
            record_artifact(&signed_app);
            println!("✓ signed {}", signed_app.display());
        }
    }

    let (first_plan, first_unsigned) = &packed[0];
    let first_signed = signed.first().cloned();
    let (bytes, sha256) = digest(first_signed.as_deref().unwrap_or(first_unsigned))?;
    Ok(PackOutcome {
        product: product_name,
        package: first_plan.name.clone(),
        unsigned: first_unsigned.clone(),
        signed: first_signed,
        bytes,
        sha256,
    })
}

/// The `libs/` directory of one declared module's build output.
///
/// The HNP payload copies `<out_dir>/libs/<abi>/*.so`; a module that produces no package or has
/// no native libs is named in the error instead of yielding an empty `libs/` tree.
fn plan_lib_root(module: &str, plans: &[PlannedPack]) -> Result<PathBuf, String> {
    let Some(plan) = plans.iter().find(|plan| plan.name == module) else {
        return Err(format!(
            "[app.hnp]: module '{module}' produces no package (declared: {})",
            plans
                .iter()
                .map(|plan| plan.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    Ok(plan.out_dir.join("libs"))
}

/// Add this module's packages to `module.hnpPackages` and stage the rewritten manifest for
/// `hap_pack`. The reference schema requires `{package, type}`; `package` is relative to the
/// ABI directory (`hnp/<abi>/<package>`), `type` selects the public/private install root.
fn declare_hnp_packages(
    source: &Path,
    staged: &Path,
    declarations: &[&hnp_pack::HnpDeclaration],
) -> Result<(), String> {
    let text =
        std::fs::read_to_string(source).map_err(|e| format!("read {}: {e}", source.display()))?;
    let mut manifest: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{}: module.json is not JSON: {e}", source.display()))?;
    let module = manifest
        .get_mut("module")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| format!("{}: no `module` object", source.display()))?;
    let packages = module
        .entry("hnpPackages")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    let packages = packages
        .as_array_mut()
        .ok_or_else(|| format!("{}: module.hnpPackages is not an array", source.display()))?;
    for declaration in declarations {
        let package = format!("{}.hnp", declaration.name);
        let entry = serde_json::json!({
            "package": package,
            "type": declaration.package_type,
        });
        match packages
            .iter_mut()
            .find(|existing| existing.get("package").and_then(|v| v.as_str()) == Some(&package))
        {
            Some(existing) => *existing = entry,
            None => packages.push(entry),
        }
    }
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(
        staged,
        serde_json::to_vec(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("write {}: {e}", staged.display()))
}

/// Assemble `<name>-<product>-unsigned.app` from the built packages and the app-level
/// pack.info merged from their own.
fn assemble_app(
    project: &Path,
    product: &str,
    app: &crate::support::config::AppFields,
    packed: &[(PlannedPack, PathBuf)],
    pack_res: Option<&Path>,
) -> Result<PathBuf, String> {
    let build_dir = project.join("build");
    let infos: Vec<PathBuf> = packed
        .iter()
        .map(|(plan, _)| plan.out_dir.join("pack.info"))
        .collect();
    let merged = app_pack::merge_pack_info(&infos)?;
    let app_pack_info = build_dir.join("pack.info");
    app_pack::write_pack_info(&merged, &app_pack_info)?;
    record_artifact(&app_pack_info);
    println!("✓ merged {}", app_pack_info.display());

    let packages: Vec<app_pack::AppPackage> = packed
        .iter()
        .map(|(_, unsigned)| {
            let facts = app_pack::package_facts(unsigned)?;
            Ok(app_pack::AppPackage {
                path: unsigned.clone(),
                entry: app_pack::entry_name(unsigned),
                debug: facts.debug,
            })
        })
        .collect::<Result<_, String>>()?;

    let unsigned = build_dir.join(format!("{}-{}-unsigned.app", app_name(app), product));
    app_pack::pack(&packages, &app_pack_info, pack_res, &unsigned)?;
    record_artifact(&unsigned);
    println!("✓ packed {}", unsigned.display());
    Ok(unsigned)
}

/// Sign the app container with the declared materials — the same `native_sign` implementation
/// `sign_app` uses for packages, so the app carries the same identity.
fn sign_artifact(
    project: &Path,
    product: &str,
    signing: &crate::support::config::SigningConfig,
    unsigned: &Path,
) -> Result<PathBuf, String> {
    let materials = crate::sign::native_sign::LocalSign {
        store_file: Path::new(&signing.store_file),
        store_password: &signing.store_password,
        key_alias: &signing.key_alias,
        key_password: &signing.key_password,
        cert_chain: Path::new(&signing.certpath),
        profile: Path::new(&signing.profile),
        sign_alg: &signing.sign_alg,
    };
    let output = crate::sign::package::output_dir(project, product);
    let signed = output.join(
        crate::sign::package::signed_sibling(unsigned)
            .file_name()
            .map(|name| name.to_owned())
            .unwrap_or_default(),
    );
    crate::sign::native_sign::sign_package(&materials, unsigned, &signed)
        .map_err(|e| format!("Sign app failed: {e}"))?;
    if !signed.is_file() {
        return Err(format!(
            "signing reported success but {} is missing",
            signed.display()
        ));
    }
    Ok(signed)
}

/// Record one package this command wrote on the FFI report, in the units the contract's
/// `artifacts` list carries. The FFI batch owns the outlet; pack only fills it.
fn record_artifact(path: &Path) {
    let bytes = path.metadata().map(|meta| meta.len()).unwrap_or(0);
    crate::ffi::report::artifact(&reported_path(path), bytes);
}

/// The path an envelope shows: project-relative without a leading `./`.
fn reported_path(path: &Path) -> String {
    let shown = path.display().to_string();
    shown.strip_prefix("./").unwrap_or(&shown).to_string()
}

/// Size and SHA-256 of one artifact, the two facts a later report can verify.
fn digest(path: &Path) -> Result<(u64, String), String> {
    use sha2::{Digest, Sha256};
    let body = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&body);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((body.len() as u64, hex))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, is_hsp: bool) -> (String, bool) {
        (name.to_string(), is_hsp)
    }

    fn module_config(text: &str) -> crate::support::config::ModuleConfig {
        toml::from_str(text).expect("module config")
    }

    #[test]
    fn a_shared_module_is_planned_from_its_own_output_directory() {
        let packages = [package("entry", false), package("shared", true)];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].name, "entry");
        assert_eq!(plans[0].out_dir, Path::new("build/hvolt-out"));
        assert_eq!(plans[0].extension(), "hap");
        assert_eq!(plans[1].name, "shared");
        assert_eq!(plans[1].out_dir, Path::new("build/hvolt-out/shared"));
        assert_eq!(plans[1].extension(), "hsp");
    }

    #[test]
    fn every_shared_module_is_planned_not_only_the_first() {
        let packages = [
            package("entry", false),
            package("shared", true),
            package("shared2", true),
        ];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        let face: Vec<(&str, &str)> = plans
            .iter()
            .map(|plan| (plan.name.as_str(), plan.extension()))
            .collect();
        assert_eq!(
            face,
            vec![("entry", "hap"), ("shared", "hsp"), ("shared2", "hsp")]
        );
    }

    #[test]
    fn a_leading_shared_module_keeps_the_root_output_directory_like_the_build() {
        let packages = [package("shared", true), package("entry", false)];
        let plans = plan_packages(&packages, Path::new("build/hvolt-out"));
        assert_eq!(plans[0].out_dir, Path::new("build/hvolt-out"));
        assert_eq!(plans[0].extension(), "hsp");
        assert_eq!(plans[1].out_dir, Path::new("build/hvolt-out/entry"));
    }

    #[test]
    fn a_har_member_is_not_a_package() {
        let modules = vec![
            (
                "src".to_string(),
                module_config(
                    "[module]\nname = \"entry\"\ndevice_types = [\"phone\"]\n\
                     entry = \"EntryAbility.ets\"\n",
                ),
            ),
            (
                "mylib".to_string(),
                module_config(
                    "[module]\nname = \"mylib\"\ntype = \"har\"\ndevice_types = [\"phone\"]\n",
                ),
            ),
            (
                "shared".to_string(),
                module_config(
                    "[module]\nname = \"shared\"\ntype = \"shared\"\ndevice_types = [\"phone\"]\n",
                ),
            ),
        ];
        assert_eq!(
            declared_packages(&modules),
            vec![package("entry", false), package("shared", true)]
        );
    }

    #[test]
    fn an_app_is_assembled_only_when_more_than_one_hap_is_declared() {
        assert!(!assembles_app(&[
            package("entry", false),
            package("shared", true)
        ]));
        assert!(!assembles_app(&[package("shared", true)]));
        assert!(assembles_app(&[
            package("entry", false),
            package("entry2", false)
        ]));
        assert!(assembles_app(&[
            package("entry", false),
            package("entry2", false),
            package("shared", true)
        ]));
    }

    #[test]
    fn the_app_artifact_is_named_after_the_declared_project_name() {
        let mut app = crate::support::config::AppConfig::default_for("demo").app;
        app.name = "demo".to_string();
        assert_eq!(app_name(&app), "demo");
        app.name.clear();
        assert_eq!(app_name(&app), "com.example.demo");
    }

    #[test]
    fn an_hnp_module_resolves_to_its_built_lib_directory() {
        let plans = vec![
            PlannedPack {
                name: "entry".to_string(),
                is_hsp: false,
                out_dir: PathBuf::from("build/hvolt-out"),
            },
            PlannedPack {
                name: "shared".to_string(),
                is_hsp: true,
                out_dir: PathBuf::from("build/hvolt-out/shared"),
            },
        ];
        assert_eq!(
            plan_lib_root("entry", &plans).unwrap(),
            Path::new("build/hvolt-out/libs")
        );
        assert_eq!(
            plan_lib_root("shared", &plans).unwrap(),
            Path::new("build/hvolt-out/shared/libs")
        );
        let error = plan_lib_root("missing", &plans).unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert!(error.contains("entry, shared"), "{error}");
    }

    #[test]
    fn reported_paths_drop_the_projects_leading_dot() {
        assert_eq!(
            reported_path(Path::new("./build/entry-unsigned.hap")),
            "build/entry-unsigned.hap"
        );
        assert_eq!(
            reported_path(Path::new("output/shared-signed.hsp")),
            "output/shared-signed.hsp"
        );
    }
}
