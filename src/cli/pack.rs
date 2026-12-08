// pack: reassemble the declared HAP from the intermediates the last build left in build/ —
// the compiler chain is not touched.
//
// The packing and the signing are the build's own implementations: the same `hap_pack::pack`
// over the same output directory the build planned, and — when `[app.signing]` declares
// materials for the product — the same `sign_app` call with the same fields. pack is a
// replayed pipeline segment, not a second producer.

use std::path::{Path, PathBuf};

/// `hvolt pack`: reassemble the declared package from build/ without recompiling.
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
    let shared: Vec<&str> = modules
        .iter()
        .filter(|(_, cfg)| cfg.module.is_hsp())
        .map(|(_, cfg)| cfg.module.name.as_str())
        .collect();
    if !shared.is_empty() {
        return Err(format!(
            "hvolt pack reassembles the HAP chain only; shared package(s) {} would need the \
             hsp slice",
            shared.join(", ")
        ));
    }
    let packages: Vec<_> = modules
        .iter()
        .filter(|(_, cfg)| !cfg.module.is_har())
        .collect();
    if packages.is_empty() {
        missing.push("a HAP member (a [module] of type \"har\" produces no package)".to_string());
    }
    if packages.len() > 1 {
        return Err(format!(
            "hvolt pack currently reassembles the single declared HAP package; this project \
             declares {} — multi-package reassembly is a later slice",
            packages.len()
        ));
    }
    if !missing.is_empty() {
        return Err(format!("hvolt.toml is missing: {}", missing.join("; ")));
    }

    let (dir, cfg) = packages[0];
    let _ = dir;
    let name = cfg.module.name.as_str();
    // The first package keeps build/hvolt-out itself — the same rule the build plans by, so
    // the single-module layout does not move.
    let out_dir = project.join("build/hvolt-out");
    let missing_parts: Vec<&str> = [
        "module.json",
        "resources.index",
        "resources",
        "pack.info",
        "pkgContextInfo.json",
        "ets/modules.abc",
    ]
    .iter()
    .filter(|part| !out_dir.join(part).exists())
    .copied()
    .collect();
    if !missing_parts.is_empty() {
        return Err(format!(
            "{}: intermediates missing ({}) — run `hvolt build` first",
            out_dir.display(),
            missing_parts.join(", ")
        ));
    }

    let inputs = crate::build::artifacts::hap_pack::inputs_from_hvolt_out(&out_dir);
    let unsigned = project.join("build").join(format!("{name}-unsigned.hap"));
    crate::build::artifacts::hap_pack::pack(&inputs, &unsigned)?;
    println!("✓ packed {}", unsigned.display());

    // Signing rides the build's own implementation: the declared materials through `sign_app`,
    // exactly the call `hvolt build` makes.
    let signed = match app.signing_for(&product_name) {
        None => {
            println!("  (no signing config, unsigned package left in build/)");
            None
        }
        Some(signing) if signing.passwords_look_encoded() => {
            println!(
                "  (signing skipped: store_password/key_password in hvolt.toml look \
                 DevEco-encoded, not plaintext — replace them with the real keystore passwords)"
            );
            println!("  unsigned HAP left in build/");
            None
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
            Some(crate::build::deps::pipeline::find_signed_hap(project)?)
        }
    };

    let (bytes, sha256) = digest(signed.as_ref().unwrap_or(&unsigned))?;
    Ok(PackOutcome {
        product: product_name,
        package: name.to_string(),
        unsigned,
        signed,
        bytes,
        sha256,
    })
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
