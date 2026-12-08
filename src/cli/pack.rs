// pack: reassemble the declared packages from the intermediates the last build left in
// build/ — the compiler chain is not touched.
//
// The packing and the signing are the build's own implementations: the same `hap_pack::pack`
// over the same output directories the build planned (`build/hvolt-out` for the first package,
// `build/hvolt-out/<module>` for every later one), and — when `[app.signing]` declares
// materials for the product — the same `sign_app` call with the same fields. A shared module
// (HSP) is a package the build itself produces, so pack replays it through that one packer:
// there is no format subcommand and no second producer.
//
// What pack does not do: APP/RES/HNP/patch containers and multi-HAP reassembly. Those are
// named refusals below, not silent partial output.

use std::path::{Path, PathBuf};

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
/// whenever the project has one. The shared packages that ride beside it are the same replay;
/// they are written and reported too, while the payload keeps its single-package shape.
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

/// Refuse a second HAP: assembling several HAPs into one APP is a later slice, while any
/// number of shared packages beside one HAP is what the build already produces.
fn one_hap_only(packages: &[(String, bool)]) -> Result<(), String> {
    let haps = packages.iter().filter(|(_, is_hsp)| !*is_hsp).count();
    if haps > 1 {
        return Err(format!(
            "hvolt pack reassembles one HAP plus its declared shared packages; this project \
             declares {haps} HAP members — multi-HAP reassembly (APP) is a later slice"
        ));
    }
    Ok(())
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
    one_hap_only(&packages)?;

    let out_root = project.join("build/hvolt-out");
    let plans = plan_packages(&packages, &out_root);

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

    let build_dir = project.join("build");
    let mut packed: Vec<(PlannedPack, PathBuf)> = Vec::with_capacity(plans.len());
    for plan in plans {
        let inputs = crate::build::artifacts::hap_pack::inputs_from_hvolt_out(&plan.out_dir);
        let unsigned = build_dir.join(format!("{}-unsigned.{}", plan.name, plan.extension()));
        crate::build::artifacts::hap_pack::pack(&inputs, &unsigned)?;
        record_artifact(&unsigned);
        println!("✓ packed {}", unsigned.display());
        packed.push((plan, unsigned));
    }

    // Signing rides the build's own implementation: the declared materials through `sign_app`,
    // exactly the call `hvolt build` makes. `sign_app` signs every unsigned package in build/,
    // so the declared shared packages are signed by that same call into the product's output
    // directory.
    let signed: Vec<PathBuf> = match app.signing_for(&product_name) {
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
                    let name = crate::sign::package::signed_sibling(unsigned)
                        .file_name()
                        .map(|name| name.to_owned())
                        .unwrap_or_default();
                    let path = output.join(name);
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
    fn shared_packages_pass_the_single_hap_gate_but_a_second_hap_does_not() {
        one_hap_only(&[package("entry", false), package("shared", true)])
            .expect("one HAP plus shared packages is the supported shape");
        one_hap_only(&[package("shared", true)])
            .expect("a shared-only package set is not a multi-HAP project");
        let error = one_hap_only(&[package("entry", false), package("src2", false)]).unwrap_err();
        assert!(error.contains("2 HAP members"), "{error}");
        assert!(error.contains("APP"), "{error}");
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
