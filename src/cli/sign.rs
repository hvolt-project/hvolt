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
            crate::support::cli::fail("SIGN.MATERIAL", e);
        }
        return;
    }
    if local {
        if let Err(e) = crate::sign::sign_local::sign(project, &apl, kind) {
            crate::support::cli::fail("SIGN.MATERIAL", e);
        }
        return;
    }
    if debug {
        if let Err(e) = crate::sign::backend::sign_remote(project, false) {
            crate::support::cli::fail("AGC.BACKEND", e);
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
        crate::support::cli::fail("AGC.BACKEND", e);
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
    // SIG-01: name the identity the package will carry, with the fingerprints every other PKI
    // tool prints, before the package is touched.
    let (identity, policy) = crate::sign::cert_policy::describe_certificate_file(
        &cert,
        crate::sign::cert_policy::Purpose::CodeSigning,
    );
    for line in identity.iter().chain(policy.iter()) {
        println!("  {line}");
    }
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

/// The `--key-alias` clap default (`support::cli::Sign::key_alias`). A run that leaves the flag
/// at its default and falls back to `[app.signing]` uses the declared alias: the flag cannot
/// tell "the user typed hvolt" from "the user typed nothing", and the declared material is what
/// the project means by its signing identity.
const DEFAULT_KEY_ALIAS: &str = "hvolt";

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
    /// SIG-01: the certificate that signed, with the fingerprints every PKI tool prints.
    identity: Vec<String>,
    /// SIG-02: what the purpose extensions said, when they said anything worth reporting.
    policy: Vec<String>,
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
        for line in &self.identity {
            println!("{line}");
        }
        for line in &self.policy {
            println!("{line}");
        }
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
    p12: Option<PathBuf>,
    profile: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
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
                crate::support::cli::emit(&envelope);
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
                crate::support::cli::emit(&envelope);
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
    let loaded = crate::sign::native_sign::load_material(&borrowed)
        .map_err(|detail| Error::new(sign_code("SIGN.MATERIAL"), detail))?;
    let identity = loaded.policy.identity_lines();
    let policy = crate::sign::cert_policy::summary_lines(&loaded.policy.findings);
    let (signed, info) = crate::sign::elf_sign::sign_elf_bytes(loaded.material, &unsigned)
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
        identity,
        policy,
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
        // The explicit files win, but the alias may still be the clap default: those files are
        // named as flags, so an alias left at the default is the caller's, not the project's.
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
    let declared_alias = if key_alias == DEFAULT_KEY_ALIAS {
        signing.key_alias.clone()
    } else {
        key_alias.to_string()
    };
    Ok(ElfMaterials {
        store_file: resolve(&signing.store_file),
        store_password: if p12_password.is_empty() {
            signing.store_password.clone()
        } else {
            p12_password.to_string()
        },
        key_alias: declared_alias,
        key_password: if key_password.is_empty() {
            signing.key_password.clone()
        } else {
            key_password.to_string()
        },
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
        identity: vec![
            "signing certificate: OpenHarmony Application Release (EC 256 bit, sha256 \
             C0:FF:EE:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC, \
             sha1 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33)"
                .to_string(),
        ],
        policy: vec!["certificate policy: [warning] sign.cert.purpose.absent: the signing \
                      certificate declares no extendedKeyUsage"
            .to_string()],
    }
    .payload()
}

/// `hvolt sign --verify <PATH> [--json]`: report what a signature proves, writing nothing.
///
/// The input is read once and verified in process through `hapsigner`. No signing material is
/// loaded from the command line (a signed artifact carries its own chain and profile), no
/// device is opened, no SDK tool is spawned and no file is written.
pub(crate) fn verify_run(path: &Path) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match crate::sign::verify::verify_path(path) {
        Ok(report) => {
            if json {
                let envelope = Envelope::new("sign.verify")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(sign_verify_payload(&report));
                crate::support::cli::emit(&envelope);
            } else {
                sign_verify_summary(&report);
            }
            Ok(())
        }
        Err(failure) => {
            let error = Error::new(
                sign_code(failure.class().code()),
                failure.message().to_string(),
            );
            if json {
                let envelope = Envelope::new("sign.verify")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            Err(error)
        }
    }
}

/// One `hvolt.sign.verify/v1` payload: the input identity, the verdict, and every fact the
/// verifier and the embedded profile establish.
///
/// `valid` is always true here: a signature that does not verify is the `SIGN.VERIFY` contract
/// error, never a payload that says false. The same split `analyze --elf-sign` uses for
/// `signed`, so a consumer never has to reconcile a payload with an exit status.
fn sign_verify_payload(report: &crate::sign::verify::VerifyReport) -> Value {
    json!({
        "schema": crate::sign::verify::VERIFY_SCHEMA_V1,
        "input": {
            "path": reported_path(&report.path),
            "bytes": report.bytes,
            "sha256": report.sha256,
            "format": report.kind.as_str(),
        },
        "valid": true,
        "format": report.kind.as_str(),
        "input_form": report.kind.input_form(),
        "algorithm": report.algorithm,
        "certificate_count": report.certificate_count as u64,
        "profile": report.profile.as_ref().map(|facts| json!({
            "bundle_name": facts.bundle_name,
            "app_id": facts.app_id,
            "type": facts.profile_type,
            "device_udids": facts.device_udids,
            "device_udid_consistent": facts.device_udid_consistent,
        })),
        "cert_chain": {
            "present": report.cert_chain.present,
            "expired": report.cert_chain.expired,
        },
        "diagnostics": report.findings.iter().map(|finding| json!({
            "id": finding.id,
            "severity": finding.severity,
            "message": finding.message,
        })).collect::<Vec<Value>>(),
    })
}

/// The human summary of one verified input: what the signature proves, in the same order the
/// payload lists it.
fn sign_verify_summary(report: &crate::sign::verify::VerifyReport) {
    println!(
        "✓ verified {} ({} bytes, sha256 {}, {}, {})",
        reported_path(&report.path),
        report.bytes,
        report.sha256,
        report.kind.as_str(),
        report.kind.input_form()
    );
    println!("valid: yes");
    println!(
        "signature: {} certificate(s), algorithm {}",
        report.certificate_count,
        report
            .algorithm
            .as_deref()
            .unwrap_or("not reported by the profile")
    );
    match report.profile.as_ref() {
        Some(facts) => {
            println!(
                "profile: {} (app-id {}, type {})",
                facts.bundle_name,
                facts.app_id.as_deref().unwrap_or("not declared"),
                facts.profile_type.as_deref().unwrap_or("not declared")
            );
            println!(
                "device restriction: {} udid(s), consistent with the profile type: {}",
                facts.device_udids.len(),
                if facts.device_udid_consistent {
                    "yes"
                } else {
                    "no"
                }
            );
        }
        None => println!("profile: not carried by the signature"),
    }
    println!(
        "certificate chain: {}, expired: {}",
        if report.cert_chain.present {
            "present"
        } else {
            "absent"
        },
        if report.cert_chain.expired {
            "yes"
        } else {
            "no"
        }
    );
    if report.findings.is_empty() {
        println!("diagnostics: none");
    } else {
        for finding in &report.findings {
            println!(
                "diagnostics: [{}] {}: {}",
                finding.severity, finding.id, finding.message
            );
        }
    }
}

/// A synthetic `sign.verify` payload for the skill shape gate, built through the same producer
/// a real run uses so the sample cannot drift from the emitted JSON.
#[cfg(test)]
pub(crate) fn sample_sign_verify_data() -> Value {
    use crate::sign::verify::{CertChainFacts, InputKind, ProfileFacts, VerifyReport};

    sign_verify_payload(&VerifyReport {
        path: PathBuf::from("output/entry-signed.hap"),
        bytes: 2_698_717,
        sha256: "9f2c6a19b3e4d7c08152a6b4c3d0e1f2a3b4c5d6e7f809a1b2c3d4e5f6a7b8c9".to_string(),
        kind: InputKind::Hap,
        algorithm: Some("SHA256withECDSA".to_string()),
        certificate_count: 3,
        profile: Some(ProfileFacts {
            bundle_name: "com.example.hvolt".to_string(),
            app_id: Some("123456789".to_string()),
            profile_type: Some("debug".to_string()),
            device_udids: vec!["A1B2C3D4E5F60718".to_string()],
            device_udid_consistent: true,
        }),
        cert_chain: CertChainFacts {
            present: true,
            expired: false,
        },
        findings: Vec::new(),
    })
}

/// `hvolt sign --verify-profile <FILE> [--json]`: report what a signed provisioning profile
/// proves, writing nothing.
///
/// The file is read once and verified in process through `hapsigner`. No signing material is
/// loaded from the command line (a signed profile carries its own chain and certificate), no
/// device is opened, no SDK tool is spawned and no file is written.
pub(crate) fn verify_profile_run(path: &Path) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    match crate::sign::verify_profile::verify_profile_path(path) {
        Ok(report) => {
            if json {
                let envelope = Envelope::new("sign.verify-profile")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(crate::sign::verify_profile::payload(&report));
                crate::support::cli::emit(&envelope);
            } else {
                println!("{}", crate::sign::verify_profile::summary(&report));
            }
            Ok(())
        }
        Err(failure) => {
            let error = Error::new(
                sign_code(failure.class().code()),
                failure.message().to_string(),
            );
            if json {
                let envelope = Envelope::new("sign.verify-profile")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .fail(error.clone());
                crate::support::cli::emit(&envelope);
            }
            Err(error)
        }
    }
}

/// The material set one `sign --materials` run reports, after the flag/config fallback.
struct MaterialSource {
    p12: Option<PathBuf>,
    cert: PathBuf,
    key_alias: String,
    p12_password: String,
    key_password: String,
    sign_alg: String,
}

/// `hvolt sign --materials [--p12 …] --cert … [--json]`: report the signing material without
/// signing with it (SIG-01 read half; the verdict is the SIG-02 purpose check).
///
/// Explicit files win; with no `--cert` the project's `[app.signing]` block is read, the same
/// material the signing paths would use. Nothing is written, no device is opened, and the p12
/// (when given) is opened only to prove the alias and password work.
pub(crate) fn materials_run(
    p12: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    let started = std::time::Instant::now();
    let source = match material_source(p12, cert, key_alias, p12_password, key_password) {
        Ok(source) => source,
        Err(error) => return fail_materials(started, error),
    };
    match crate::sign::materials::inspect(
        source.p12,
        source.cert,
        &source.key_alias,
        &source.p12_password,
        &source.key_password,
        &source.sign_alg,
    ) {
        Ok(facts) => {
            if json {
                let envelope = Envelope::new("sign.materials")
                    .with_duration_ms(started.elapsed().as_millis() as u64)
                    .with_data(crate::sign::materials::payload(&facts));
                crate::support::cli::emit(&envelope);
            } else {
                println!("{}", crate::sign::materials::summary(&facts));
            }
            Ok(())
        }
        Err(failure) => {
            let error = Error::new(sign_code(failure.class().code()), failure.message());
            fail_materials(started, error)
        }
    }
}

/// The error path of `sign --materials`, in the same shape the other `sign` modes use.
fn fail_materials(started: std::time::Instant, error: Error) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    if json {
        let envelope = Envelope::new("sign.materials")
            .with_duration_ms(started.elapsed().as_millis() as u64)
            .fail(error.clone());
        crate::support::cli::emit(&envelope);
    }
    Err(error)
}

/// Resolve where the material comes from: explicit flags win, otherwise `[app.signing]` of the
/// default product, exactly as `sign --elf` resolves it.
fn material_source(
    p12: Option<PathBuf>,
    cert: Option<PathBuf>,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
) -> Result<MaterialSource, Error> {
    if let Some(cert) = cert {
        return Ok(MaterialSource {
            p12,
            cert,
            key_alias: key_alias.to_string(),
            p12_password: p12_password.to_string(),
            key_password: key_password.to_string(),
            sign_alg: crate::sign::package::DEFAULT_SIGN_ALG.to_string(),
        });
    }
    let project = std::env::current_dir().map_err(|error| {
        Error::new(
            sign_code("SIGN.MATERIAL"),
            format!("cannot resolve the project directory: {error}; pass --cert"),
        )
    })?;
    let toml_path = project.join("hvolt.toml");
    let declared = AppConfig::from_file(&toml_path).map_err(|error| {
        Error::new(
            sign_code("SIGN.MATERIAL"),
            format!(
                "no --cert given, and {} cannot be read: {error}; pass --p12/--cert or declare \
                 [app.signing]",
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
                "[app.signing.{product}] is not declared in {}; pass --p12/--cert or declare \
                 the materials",
                toml_path.display()
            ),
        )
    })?;
    let resolve = |path: &str| -> PathBuf {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            path
        } else {
            project.join(path)
        }
    };
    let cert = if signing.certpath.trim().is_empty() {
        return Err(Error::new(
            sign_code("SIGN.MATERIAL"),
            format!(
                "[app.signing.{product}].certpath is empty in {}; hvolt does not invent \
                 signing material",
                toml_path.display()
            ),
        ));
    } else {
        resolve(&signing.certpath)
    };
    let alias = if key_alias.is_empty() || key_alias == DEFAULT_KEY_ALIAS {
        signing.key_alias.clone()
    } else {
        key_alias.to_string()
    };
    let store_password = if p12_password.is_empty() {
        signing.store_password.clone()
    } else {
        p12_password.to_string()
    };
    let entry_password = if key_password.is_empty() {
        signing.key_password.clone()
    } else {
        key_password.to_string()
    };
    let p12 = if signing.store_file.trim().is_empty() {
        None
    } else {
        Some(resolve(&signing.store_file))
    };
    let sign_alg = if signing.sign_alg.trim().is_empty() {
        crate::sign::package::DEFAULT_SIGN_ALG.to_string()
    } else {
        signing.sign_alg.clone()
    };
    Ok(MaterialSource {
        p12,
        cert,
        key_alias: alias,
        p12_password: store_password,
        key_password: entry_password,
        sign_alg,
    })
}

/// The curve a generated key sits on, for the summary lines.
fn curve_suffix(algorithm: crate::sign::generate::KeyAlgorithm) -> &'static str {
    use crate::sign::generate::KeyAlgorithm as Alg;
    match algorithm {
        Alg::EcP256 => ", NIST P-256",
        Alg::EcP384 => ", NIST P-384",
        Alg::Rsa2048 | Alg::Rsa3072 | Alg::Rsa4096 => "",
    }
}

/// `hvolt sign --generate <recipe>`: the creation half of SIG-01/SIG-02.
///
/// Each recipe writes under `--generate-out` and prints what it wrote; `--json` answers with
/// `hvolt.sign.generate/v1`. Nothing is signed here, and no device is opened.
#[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
pub(crate) fn generate_run(
    recipe: &str,
    algorithm: &str,
    subject: Option<String>,
    days: u32,
    out: PathBuf,
) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    use crate::sign::generate::{self, CertKind, KeyAlgorithm};

    let started = std::time::Instant::now();
    let algorithm = match KeyAlgorithm::parse(algorithm) {
        Ok(algorithm) => algorithm,
        Err(message) => return generate_fail(started, message),
    };
    let result = match recipe {
        "keypair" => generate::keypair(&out, algorithm).map(|output| {
            let lines = vec![
                format!(
                    "generate keypair: {} ({} bits{})",
                    output.algorithm.label(),
                    output.algorithm.bits(),
                    curve_suffix(output.algorithm)
                ),
                format!("  private key: {}", reported_path(&output.key_path)),
                format!("  public key:  {}", reported_path(&output.public_path)),
                format!("  SPKI SHA-256: {}", output.spki_sha256),
            ];
            let data = json!({
                "recipe": "keypair",
                "algorithm": output.algorithm.label(),
                "bits": output.algorithm.bits(),
                "private_key": reported_path(&output.key_path),
                "public_key": reported_path(&output.public_path),
                "spki_sha256": output.spki_sha256,
            });
            (lines, data)
        }),
        "csr" => generate::csr(&out, subject.as_deref(), algorithm).map(|output| {
            let verdict = if output.verification.verified {
                "self-signature verified"
            } else {
                "self-signature not verified in this build"
            };
            let lines = vec![
                format!("generate csr: {}", output.algorithm.label()),
                format!("  subject: {}", output.subject),
                format!("  request: {}", reported_path(&output.path)),
                format!("  signature: {} ({verdict})", output.verification.algorithm),
            ];
            let data = json!({
                "recipe": "csr",
                "algorithm": output.algorithm.label(),
                "subject": output.subject,
                "request": reported_path(&output.path),
                "signature_algorithm": output.verification.algorithm,
                "self_signature_verified": output.verification.verified,
            });
            (lines, data)
        }),
        "ca" => generate::ca(&out, subject.as_deref(), algorithm, days).map(|output| {
            let lines = vec![
                format!("generate ca: {}", output.algorithm.label()),
                format!(
                    "  root:         {} ({}, self-signed, SHA-256 {})",
                    reported_path(&output.paths.root_cert),
                    output.root.subject,
                    output.root.fingerprint_sha256
                ),
                format!(
                    "  root key:     {} (0600)",
                    reported_path(&output.paths.root_key)
                ),
                format!(
                    "  intermediate: {} ({}, issued by the root, path-len 0, SHA-256 {})",
                    reported_path(&output.paths.intermediate_cert),
                    output.intermediate.subject,
                    output.intermediate.fingerprint_sha256
                ),
                format!(
                    "  intermediate key: {} (0600)",
                    reported_path(&output.paths.intermediate_key)
                ),
                format!(
                    "  chain:        {} (intermediate + root)",
                    reported_path(&output.paths.chain)
                ),
            ];
            let data = json!({
                "recipe": "ca",
                "algorithm": output.algorithm.label(),
                "root": reported_path(&output.paths.root_cert),
                "root_key": reported_path(&output.paths.root_key),
                "root_subject": output.root.subject,
                "root_sha256": output.root.fingerprint_sha256,
                "intermediate": reported_path(&output.paths.intermediate_cert),
                "intermediate_key": reported_path(&output.paths.intermediate_key),
                "intermediate_subject": output.intermediate.subject,
                "intermediate_sha256": output.intermediate.fingerprint_sha256,
                "chain": reported_path(&output.paths.chain),
            });
            (lines, data)
        }),
        other => CertKind::parse(other).and_then(|kind| {
            generate::issue(&out, kind, subject.as_deref(), algorithm, days).map(|output| {
                let lines = vec![
                    format!(
                        "generate {}: {}",
                        output.kind.label(),
                        output.algorithm.label()
                    ),
                    format!("  subject: {}", output.facts.subject),
                    format!("  issuer:  {}", output.facts.issuer),
                    format!("  serial:  {}", output.facts.serial),
                    format!("  SHA-256: {}", output.facts.fingerprint_sha256),
                    format!("  certificate: {}", reported_path(&output.cert_path)),
                    format!(
                        "  chain:       {} ({} certificates)",
                        reported_path(&output.chain_path),
                        output.chain_facts.len()
                    ),
                    format!("  private key: {} (0600)", reported_path(&output.key_path)),
                ];
                let data = json!({
                    "recipe": output.kind.label(),
                    "algorithm": output.algorithm.label(),
                    "subject": output.facts.subject,
                    "issuer": output.facts.issuer,
                    "serial": output.facts.serial,
                    "sha256": output.facts.fingerprint_sha256,
                    "certificate": reported_path(&output.cert_path),
                    "chain": reported_path(&output.chain_path),
                    "chain_length": output.chain_facts.len(),
                    "private_key": reported_path(&output.key_path),
                });
                (lines, data)
            })
        }),
    };
    match result {
        Ok((lines, data)) => {
            if json {
                let payload = json!({
                    "schema": "hvolt.sign.generate/v1",
                    "ok": true,
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "data": data,
                });
                crate::support::cli::emit_value(&payload);
            } else {
                for line in lines {
                    println!("{line}");
                }
            }
            Ok(())
        }
        Err(message) => generate_fail(started, message),
    }
}

/// The error path of `sign --generate`, in the same shape the other `sign` modes use.
fn generate_fail(started: std::time::Instant, message: String) -> Result<(), Error> {
    let json = crate::support::cli::json_requested();
    if json {
        let payload = json!({
            "schema": "hvolt.sign.generate/v1",
            "ok": false,
            "duration_ms": started.elapsed().as_millis() as u64,
            "error": message,
        });
        crate::support::cli::emit_value(&payload);
    }
    Err(Error::new(sign_code("SIGN.MATERIAL"), message))
}
