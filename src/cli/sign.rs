// Sign: sign one package with the given materials, the localSign test chain, or the AGC backend;
// `--elf` signs one local ELF image in process (the write half of SIG-05).
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::sign::elf_sign::ElfSignatureInfo;
use crate::sign::native_sign::LocalSign;
use crate::support::config::AppConfig;
use crate::support::result::{Artifact, Code, Envelope, Error};

#[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
pub(crate) fn sign(
    hap: Option<PathBuf>,
    local: bool,
    release: bool,
    debug: bool,
    apl: String,
    flavor: String,
    p12: Option<PathBuf>,
    profile: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: String,
    p12_password: String,
    key_password: String,
    bundle: Option<String>,
) {
    let kind = match flavor.as_str() {
        "debug" => crate::sign::sign_local::ProfileKind::Debug,
        _ => crate::sign::sign_local::ProfileKind::Release,
    };
    let project = std::path::Path::new(".");
    // A package named on the command line is signed where it lies; the project flow
    // below resolves its own unsigned HAP under build/ and writes into output/.
    if let Some(package) = hap {
        let result = match (p12, profile, cert) {
            (Some(p12), Some(profile), Some(cert)) => sign_with_materials(
                &package,
                p12,
                profile,
                cert,
                &key_alias,
                &p12_password,
                &key_password,
            ),
            (None, None, None) => {
                crate::sign::sign_local::sign_external(&package, &apl, kind, bundle.as_deref())
            }
            _ => Err(
                "--p12, --profile and --cert must be given together (or none of them, to \
                 use the localSign test chain)"
                    .to_string(),
            ),
        };
        if let Err(e) = result {
            eprintln!("✗ {}", e);
            crate::support::cli_exit(1);
        }
        return;
    }
    if local {
        if let Err(e) = crate::sign::sign_local::sign(project, &apl, kind) {
            eprintln!("✗ {}", e);
            crate::support::cli_exit(1);
        }
        return;
    }
    if debug {
        if let Err(e) = crate::sign::backend::sign_remote(project, false) {
            eprintln!("✗ {}", e);
            crate::support::cli_exit(1);
        }
        return;
    }
    if let Err(e) = crate::sign::backend::sign_remote(project, release) {
        eprintln!("✗ {}", e);
        crate::support::cli_exit(1);
    }
}

/// Sign one named package with materials given on the command line.
///
/// Three files are needed because a signature is only meaningful with all of them; a partial
/// set is a mistake at the call site, not something to guess around.
fn sign_with_materials(
    package: &std::path::Path,
    p12: std::path::PathBuf,
    profile: std::path::PathBuf,
    cert: std::path::PathBuf,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<(), String> {
    let env = crate::sdk::manage::detect("").map_err(|e| format!("SDK env: {}", e))?;
    let materials = crate::sign::package::Materials {
        store_file: &p12,
        store_password: p12_password,
        key_alias,
        key_password,
        certpath: &cert,
        profile: &profile,
        sign_alg: crate::sign::package::DEFAULT_SIGN_ALG,
    };
    crate::sign::package::sign_file(&env, package, &materials)?;
    Ok(())
}

/// The payload version `sign --elf` carries in `data.schema`.
const SIGN_ELF_SCHEMA_V1: &str = "hvolt.sign.elf/v1";

/// Signing files one ELF run uses, owned so the borrow handed to `LocalSign` outlives it.
struct ElfMaterials {
    store_file: PathBuf,
    store_password: String,
    key_alias: String,
    key_password: String,
    cert_chain: PathBuf,
    profile: PathBuf,
    sign_alg: String,
}

impl ElfMaterials {
    /// The borrowed view `native_sign::load_material` takes, so key and certificate handling
    /// stays in one place instead of a second parser here.
    fn borrowed(&self) -> LocalSign<'_> {
        LocalSign {
            store_file: &self.store_file,
            store_password: &self.store_password,
            key_alias: &self.key_alias,
            key_password: &self.key_password,
            cert_chain: &self.cert_chain,
            profile: &self.profile,
            sign_alg: &self.sign_alg,
        }
    }
}

/// One finished `sign --elf` result: input identity, output identity, and sign-block facts.
struct ElfSignReport {
    input: PathBuf,
    input_bytes: u64,
    input_sha256: String,
    output: PathBuf,
    output_bytes: u64,
    output_sha256: String,
    info: ElfSignatureInfo,
}

impl ElfSignReport {
    /// One `hvolt.sign.elf/v1` payload.
    fn payload(&self) -> Value {
        json!({
            "schema": SIGN_ELF_SCHEMA_V1,
            "input": {
                "path": reported_path(&self.input),
                "bytes": self.input_bytes,
                "sha256": self.input_sha256,
                "format": "elf",
            },
            "output": reported_path(&self.output),
            "output_bytes": self.output_bytes,
            "output_sha256": self.output_sha256,
            "signed": self.info.signed,
            "format": self.info.format,
            "algorithm": self.info.algorithm,
            "certificate_count": self.info.certificate_count as u64,
            "has_profile": self.info.has_profile,
            "signing_block_version": self.info.signing_block_version,
            "property_count": self.info.property_count as u64,
        })
    }

    fn summary(&self) {
        println!(
            "✓ signed {} ({} bytes, sha256 {})",
            self.output.display(),
            self.output_bytes,
            self.output_sha256
        );
        println!(
            "input: {} ({} bytes, sha256 {})",
            self.input.display(),
            self.input_bytes,
            self.input_sha256
        );
        println!(
            "signature: {} format, {} certificate(s), profile {}, algorithm {}",
            self.info.format,
            self.info.certificate_count,
            if self.info.has_profile { "yes" } else { "no" },
            self.info
                .algorithm
                .as_deref()
                .unwrap_or("not reported by the profile")
        );
    }
}

/// `hvolt sign --elf <FILE>`: sign one local ELF image in process.
///
/// Materials come from `--p12`/`--profile`/`--cert`, or from `[app.signing]` when none are
/// named. A run with neither is a configuration error: this command never invents a profile,
/// never reads a device, and never spawns an SDK tool.
#[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
pub(crate) fn sign_elf(
    elf: PathBuf,
    out: Option<PathBuf>,
    json: bool,
    p12: Option<PathBuf>,
    profile: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<(), Error> {
    let started = std::time::Instant::now();
    match sign_elf_run(
        &elf,
        out.as_deref(),
        p12,
        profile,
        cert,
        key_alias,
        p12_password,
        key_password,
    ) {
        Ok(report) => {
            if json {
                let envelope = Envelope::new("sign.elf")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_artifact(Artifact::new(
                        reported_path(&report.output),
                        report.output_bytes,
                    ))
                    .with_data(report.payload());
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).expect("envelope serialises")
                );
            } else {
                report.summary();
            }
            Ok(())
        }
        Err(error) => {
            if json {
                let envelope = Envelope::new("sign.elf")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).expect("envelope serialises")
                );
            }
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sign_elf_run(
    elf: &Path,
    out: Option<&Path>,
    p12: Option<PathBuf>,
    profile: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<ElfSignReport, Error> {
    let unsigned = std::fs::read(elf).map_err(|error| {
        Error::new(
            sign_code("IO"),
            format!("cannot read `{}`: {error}", elf.display()),
        )
    })?;
    let materials = elf_materials(p12, profile, cert, key_alias, p12_password, key_password)?;
    let borrowed = materials.borrowed();
    let material = crate::sign::native_sign::load_material(&borrowed)
        .map_err(|detail| Error::new(sign_code("SIGN.MATERIAL"), detail))?;
    let (signed, info) = crate::sign::elf_sign::sign_elf_bytes(material, &unsigned)
        .map_err(|detail| Error::new(sign_code("SIGN.ELF"), detail))?;
    let output = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::sign::package::signed_sibling(elf));
    if output.as_path() == elf {
        return Err(Error::new(
            sign_code("SIGN.MATERIAL"),
            format!("--out must not name the input itself: {}", elf.display()),
        ));
    }
    crate::sign::elf_sign::write_atomic(&output, &signed)
        .map_err(|detail| Error::new(sign_code("IO"), detail))?;
    Ok(ElfSignReport {
        input: elf.to_path_buf(),
        input_bytes: unsigned.len() as u64,
        input_sha256: crate::sign::elf_sign::sha256_hex(&unsigned),
        output,
        output_bytes: signed.len() as u64,
        output_sha256: crate::sign::elf_sign::sha256_hex(&signed),
        info,
    })
}

/// Resolve the material source: explicit files win, otherwise `[app.signing]` of the default
/// product. Every path is project-relative in `hvolt.toml`, as the rest of the build reads it.
#[allow(clippy::too_many_arguments)]
fn elf_materials(
    p12: Option<PathBuf>,
    profile: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<ElfMaterials, Error> {
    let explicit = [p12.is_some(), profile.is_some(), cert.is_some()];
    if explicit.iter().any(|given| *given) {
        let (Some(store_file), Some(profile), Some(cert_chain)) = (p12, profile, cert) else {
            return Err(Error::new(
                sign_code("SIGN.MATERIAL"),
                "--p12, --profile and --cert must be given together; a partial set cannot sign",
            ));
        };
        return Ok(ElfMaterials {
            store_file,
            store_password: p12_password.to_string(),
            key_alias: key_alias.to_string(),
            key_password: key_password.to_string(),
            cert_chain,
            profile,
            sign_alg: crate::sign::package::DEFAULT_SIGN_ALG.to_string(),
        });
    }

    let project = std::env::current_dir().map_err(|error| {
        Error::new(
            sign_code("SIGN.MATERIAL"),
            format!("cannot resolve the project directory: {error}"),
        )
    })?;
    let toml_path = project.join("hvolt.toml");
    let declared = AppConfig::from_file(&toml_path).map_err(|error| {
        Error::new(
            sign_code("SIGN.MATERIAL"),
            format!(
                "no signing materials on the command line, and {} cannot be read: {error}; \
                 pass --p12/--profile/--cert or declare [app.signing]",
                toml_path.display()
            ),
        )
    })?;
    let product = declared.default_product_name().to_string();
    let effective = declared
        .with_product(&product)
        .map_err(|error| Error::new(sign_code("SIGN.MATERIAL"), error))?;
    let signing = effective.app.signing_for(&product).ok_or_else(|| {
        Error::new(
            sign_code("SIGN.MATERIAL"),
            format!(
                "[app.signing.{product}] is not declared in {}; pass --p12/--profile/--cert \
                 or declare the materials",
                toml_path.display()
            ),
        )
    })?;
    let missing: Vec<&str> = [
        ("store_file", &signing.store_file),
        ("store_password", &signing.store_password),
        ("key_alias", &signing.key_alias),
        ("key_password", &signing.key_password),
        ("certpath", &signing.certpath),
        ("profile", &signing.profile),
    ]
    .into_iter()
    .filter(|(_, value)| value.trim().is_empty())
    .map(|(name, _)| name)
    .collect();
    if !missing.is_empty() {
        return Err(Error::new(
            sign_code("SIGN.MATERIAL"),
            format!(
                "[app.signing.{product}] in {} is missing: {}; hvolt does not invent signing \
                 material",
                toml_path.display(),
                missing.join(", ")
            ),
        ));
    }
    if signing.passwords_look_encoded() {
        return Err(Error::new(
            sign_code("SIGN.MATERIAL"),
            format!(
                "[app.signing.{product}] store_password/key_password look DevEco-encoded, not \
                 plaintext; replace them with the real keystore passwords"
            ),
        ));
    }
    let resolve = |path: &str| -> PathBuf {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            path
        } else {
            project.join(path)
        }
    };
    Ok(ElfMaterials {
        store_file: resolve(&signing.store_file),
        store_password: signing.store_password.clone(),
        key_alias: signing.key_alias.clone(),
        key_password: signing.key_password.clone(),
        cert_chain: resolve(&signing.certpath),
        profile: resolve(&signing.profile),
        sign_alg: signing.sign_alg.clone(),
    })
}

/// The registered error code, with the internal fallback the rest of the CLI uses.
fn sign_code(text: &str) -> Code {
    Code::new(text).unwrap_or_else(|_| Code::internal())
}

/// The path an envelope shows: project-relative without a leading `./`.
fn reported_path(path: &Path) -> String {
    let shown = path.display().to_string();
    shown.strip_prefix("./").unwrap_or(&shown).to_string()
}

/// A synthetic `sign.elf` payload for the skill shape test, built through the same producer a
/// real run uses so the sample cannot drift from the emitted JSON.
#[cfg(test)]
pub(crate) fn sample_sign_elf_data() -> Value {
    ElfSignReport {
        input: PathBuf::from("libs/arm64-v8a/libentry.so"),
        input_bytes: 4_821_333,
        input_sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9"
            .to_string(),
        output: PathBuf::from("libs/arm64-v8a/libentry-signed.so"),
        output_bytes: 4_833_792,
        output_sha256: "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90"
            .to_string(),
        info: ElfSignatureInfo {
            signed: true,
            format: "Elf".to_string(),
            algorithm: Some("SHA256withECDSA".to_string()),
            certificate_count: 1,
            has_profile: true,
            signing_block_version: None,
            property_count: 0,
        },
    }
    .payload()
}
