// verify: read-only signature verification for application packages (HAP/APP/HSP) and ELF.
//
// `hvolt sign --verify` is the read half of SIG-04. It reads the artifact once and hands the
// bytes to the `ApplicationVerifier` of `hapsigner` in process -- the same door
// `analyze --elf-sign` uses for ELF -- so neither `verify-app` nor `hap-sign-tool` is spawned
// and no second program gets to hold an opinion about the bytes.
//
// Two answers are kept apart. The verifier answers "does the signature match everything it
// covers" for the input form it was given; this module answers the questions the payload
// states: which input form the file is, which provisioning profile the signature covers,
// whether the certificate chain is still inside its validity window, and whether the device
// restriction of the profile agrees with its own type. A failure is classified (input /
// material / signature) so the CLI can answer with `SIGN.INPUT`, `SIGN.MATERIAL` or
// `SIGN.VERIFY` instead of one undifferentiated string.

use std::path::{Path, PathBuf};

use hapsigner::ApplicationVerifier;
use hapsigner::InputFormat;

/// The payload version `sign --verify` carries in `data.schema`.
pub(crate) const VERIFY_SCHEMA_V1: &str = "hvolt.sign.verify/v1";

/// The four bytes every ELF image starts with (the same gate `elf_sign` applies).
const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
/// A ZIP entry header, and the empty-archive end-of-central-directory header: the two ways a
/// package can begin. A HAP/APP/HSP is a ZIP, so the bytes decide the form and the suffix
/// only names the package kind.
const ZIP_LOCAL_HEADER: &[u8; 4] = b"PK\x03\x04";
const ZIP_EOCD: &[u8; 4] = b"PK\x05\x06";

/// The input form the bytes are, as distinct from the role the file name claims.
///
/// `Hap`, `App` and `Hsp` all route to the same ZIP verifier; the distinction is what the
/// payload reports, because "which package kind is this" belongs to the identity of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputKind {
    Hap,
    App,
    Hsp,
    Elf,
}

impl InputKind {
    /// The spelling the payload carries in `input.format` and `format`.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            InputKind::Hap => "hap",
            InputKind::App => "app",
            InputKind::Hsp => "hsp",
            InputKind::Elf => "elf",
        }
    }

    /// The form the verifier is asked for.
    fn input_format(self) -> InputFormat {
        match self {
            InputKind::Elf => InputFormat::Elf,
            InputKind::Hap | InputKind::App | InputKind::Hsp => InputFormat::Zip,
        }
    }

    /// The form name `hapsigner` itself reports, so a caller can tell a ZIP answer from an ELF
    /// answer without re-reading the input.
    pub(crate) fn input_form(self) -> &'static str {
        match self {
            InputKind::Elf => "Elf",
            InputKind::Hap | InputKind::App | InputKind::Hsp => "Zip",
        }
    }

    /// The package kind a ZIP suffix names. `.app` and `.hsp` are packages in their own right
    /// (an APP is the outer bundle-of-HAPs archive, an HSP a shared package), while every other
    /// suffix is treated as a HAP, which is what the signer dispatches on too.
    fn from_suffix(path: &Path) -> Self {
        let suffix = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase);
        match suffix.as_deref() {
            Some("app") => InputKind::App,
            Some("hsp") => InputKind::Hsp,
            _ => InputKind::Hap,
        }
    }
}

/// Why a verification stopped, at the granularity the CLI answers with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureClass {
    /// The input could not be read at all, or is neither a ZIP package nor an ELF image.
    Input,
    /// The signature verified, but the material it covers cannot be reported: an application
    /// package without a provisioning profile, or a profile whose required fields are unreadable.
    Material,
    /// The signature does not match the bytes it covers (unsigned, truncated or tampered).
    Verify,
}

impl FailureClass {
    /// The registered code this class answers with; the exit status follows from the code row.
    pub(crate) fn code(self) -> &'static str {
        match self {
            FailureClass::Input => "SIGN.INPUT",
            FailureClass::Material => "SIGN.MATERIAL",
            FailureClass::Verify => "SIGN.VERIFY",
        }
    }
}

/// A classified verification failure. It carries no contract type so this module stays
/// independent of the CLI: the class names the row the caller registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifyFailure {
    class: FailureClass,
    message: String,
}

impl VerifyFailure {
    fn input(message: impl Into<String>) -> Self {
        Self {
            class: FailureClass::Input,
            message: message.into(),
        }
    }

    fn material(message: impl Into<String>) -> Self {
        Self {
            class: FailureClass::Material,
            message: message.into(),
        }
    }

    fn verify(message: impl Into<String>) -> Self {
        Self {
            class: FailureClass::Verify,
            message: message.into(),
        }
    }

    /// Which contract row this failure answers with.
    pub(crate) fn class(&self) -> FailureClass {
        self.class
    }

    /// The one-line explanation the diagnostic carries.
    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for VerifyFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// What the provisioning profile declares about the bundle and its device restriction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileFacts {
    pub(crate) bundle_name: String,
    pub(crate) app_id: Option<String>,
    pub(crate) profile_type: Option<String>,
    pub(crate) device_udids: Vec<String>,
    pub(crate) device_udid_consistent: bool,
}

/// What the certificate chain of the signature proves, independent of the profile it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CertChainFacts {
    pub(crate) present: bool,
    pub(crate) expired: bool,
}

/// One finding the payload reports beside the verdict.
///
/// Findings are payload-level observations, not process failures: `id` is a stable lower-case
/// name, and no value here changes the exit status. A verification that does not pass is a
/// contract error instead, so it never reaches this list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    pub(crate) id: String,
    pub(crate) severity: String,
    pub(crate) message: String,
}

/// Everything one `sign --verify` run established about its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifyReport {
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    pub(crate) kind: InputKind,
    pub(crate) algorithm: Option<String>,
    pub(crate) certificate_count: usize,
    pub(crate) profile: Option<ProfileFacts>,
    pub(crate) cert_chain: CertChainFacts,
    pub(crate) findings: Vec<Finding>,
}

/// Verify the artifact at `path` without writing anything.
pub(crate) fn verify_path(path: &Path) -> Result<VerifyReport, VerifyFailure> {
    let bytes = std::fs::read(path).map_err(|error| {
        VerifyFailure::input(format!("cannot read `{}`: {error}", path.display()))
    })?;
    verify_bytes(path, &bytes)
}

/// Verify bytes already in memory. `path` is only the identity the payload reports: its suffix
/// names the package kind and its name is echoed back.
pub(crate) fn verify_bytes(path: &Path, bytes: &[u8]) -> Result<VerifyReport, VerifyFailure> {
    if bytes.is_empty() {
        return Err(VerifyFailure::input(format!(
            "`{}` is empty: there is no signature to read",
            path.display()
        )));
    }
    let kind = detect(path, bytes)?;
    let verification = ApplicationVerifier::new(bytes)
        .verify(kind.input_format())
        .map_err(|error| VerifyFailure::verify(describe_verification_error(kind, &error)))?;
    let certificate_count = verification.certificates.len();
    let expired = expired_certificates(&verification.certificates)?;
    let cert_chain = CertChainFacts {
        present: certificate_count > 0,
        expired: expired > 0,
    };
    let profile = profile_facts(kind, verification.profile.as_deref())?;
    let mut findings = Vec::new();
    if cert_chain.expired {
        findings.push(Finding {
            id: "sign.cert.expired".to_string(),
            severity: "warning".to_string(),
            message: format!(
                "{expired} of {certificate_count} certificates are past their notAfter"
            ),
        });
    }
    match profile.as_ref() {
        Some(facts) => {
            if !facts.device_udid_consistent {
                findings.push(Finding {
                    id: "sign.profile.device".to_string(),
                    severity: "warning".to_string(),
                    message: format!(
                        "profile type `{}` and its device list disagree: {} udid(s) declared",
                        facts.profile_type.as_deref().unwrap_or("undeclared"),
                        facts.device_udids.len()
                    ),
                });
            }
        }
        None => findings.push(Finding {
            id: "sign.profile.absent".to_string(),
            severity: "info".to_string(),
            message: "the signature covers no provisioning profile, so no profile facts are \
                      reported"
                .to_string(),
        }),
    }
    // SIG-02: the purpose extensions the cryptographic verifier does not read. Reported, not
    // enforced — the signature is still valid — and only when they contradict code signing, so
    // a chain that simply states no purpose (the OpenHarmony public test chain) stays quiet.
    if let Some(finding) = crate::sign::cert_policy::contradiction(
        &verification.certificates,
        crate::sign::cert_facts::now_seconds(),
    ) {
        findings.push(Finding {
            id: finding.code.to_string(),
            severity: finding.severity.to_string(),
            message: finding.message,
        });
    }
    Ok(VerifyReport {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: crate::sign::elf_sign::sha256_hex(bytes),
        kind,
        algorithm: verification
            .algorithm
            .map(|algorithm| algorithm.hvigor_name().to_owned()),
        certificate_count,
        profile,
        cert_chain,
        findings,
    })
}

/// Which input form the bytes are. The bytes decide between ZIP and ELF; only the package kind
/// reads the suffix, so a mislabelled `.hap` is still verified as the archive it is.
pub(crate) fn detect(path: &Path, bytes: &[u8]) -> Result<InputKind, VerifyFailure> {
    if bytes.starts_with(ELF_MAGIC) {
        return Ok(InputKind::Elf);
    }
    if bytes.starts_with(ZIP_LOCAL_HEADER) || bytes.starts_with(ZIP_EOCD) {
        return Ok(InputKind::from_suffix(path));
    }
    Err(VerifyFailure::input(format!(
        "`{}` is neither a ZIP package (HAP/APP/HSP) nor an ELF image: leading bytes {}",
        path.display(),
        hex_prefix(bytes)
    )))
}

/// The leading bytes of an input, for a message that says what was found instead.
fn hex_prefix(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<String>>()
        .join(" ")
}

/// Translate a verifier failure into the case the caller reports.
fn describe_verification_error(kind: InputKind, error: &hapsigner::SignError) -> String {
    let detail = error.to_string();
    if kind == InputKind::Elf {
        if detail.contains("ELF sign head is truncated") {
            return "ELF image is truncated: shorter than the 32-byte elf sign head".to_string();
        }
        if detail.contains("ELF sign head magic or version is invalid") {
            return "ELF image is not signed (or its elf sign head is truncated)".to_string();
        }
        return format!("ELF signature verification failed: {detail}");
    }
    if detail.contains("no signing block") || detail.contains("no signature block") {
        return "package is not signed: it carries no signing block".to_string();
    }
    format!("package signature verification failed: {detail}")
}

/// How many certificates in the chain are outside their validity window.
///
/// A chain that does not parse is unreadable material, not a signature failure: the verifier
/// already proved the signature, so this is the payload contract that cannot be met.
fn expired_certificates(certificates: &[Vec<u8>]) -> Result<usize, VerifyFailure> {
    use der::Decode;
    use x509_cert::Certificate;

    let now = std::time::SystemTime::now();
    let mut expired = 0;
    for (index, der) in certificates.iter().enumerate() {
        let certificate = Certificate::from_der(der).map_err(|error| {
            VerifyFailure::material(format!(
                "certificate #{index} in the signing chain cannot be read: {error}"
            ))
        })?;
        if certificate
            .tbs_certificate
            .validity
            .not_after
            .to_system_time()
            < now
        {
            expired += 1;
        }
    }
    Ok(expired)
}

/// The profile the signature covers, or the reason it cannot be reported.
///
/// An application package whose signature covers no profile is missing the material this
/// command exists to report (bundle, app-id, device restriction), so it answers
/// `SIGN.MATERIAL`. An ELF is the documented exception: `sign --elf` signs a profileless image
/// on purpose and `analyze --elf-sign` already reports it as signed, so an absent profile is a
/// fact here, not a failure.
fn profile_facts(
    kind: InputKind,
    profile: Option<&[u8]>,
) -> Result<Option<ProfileFacts>, VerifyFailure> {
    let Some(profile) = profile else {
        if kind == InputKind::Elf {
            return Ok(None);
        }
        return Err(VerifyFailure::material(format!(
            "the {} signature carries no provisioning profile: bundle, app-id and device \
             restriction cannot be reported",
            kind.as_str()
        )));
    };
    let content = profile_content(profile)?;
    let bundle_info = content
        .get("bundle-info")
        .and_then(|value| value.as_object());
    let bundle_name = bundle_info
        .and_then(|info| info.get("bundle-name"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            VerifyFailure::material("the provisioning profile carries no bundle-info.bundle-name")
        })?
        .to_string();
    let app_id = bundle_info
        .and_then(|info| info.get("app-id"))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let profile_type = content
        .get("type")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let debug_info = content.get("debug-info");
    let device_udids: Vec<String> = debug_info
        .and_then(|info| info.get("device-ids"))
        .and_then(|value| value.as_array())
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let device_id_type = debug_info
        .and_then(|info| info.get("device-id-type"))
        .and_then(|value| value.as_str());
    let device_udid_consistent =
        device_restriction_is_consistent(profile_type.as_deref(), &device_udids, device_id_type);
    Ok(Some(ProfileFacts {
        bundle_name,
        app_id,
        profile_type,
        device_udids,
        device_udid_consistent,
    }))
}

/// The profile JSON content: a CMS-signed profile when the signature wraps one, a bare JSON
/// document when it does not (the ELF block form the signer can write).
fn profile_content(profile: &[u8]) -> Result<serde_json::Value, VerifyFailure> {
    match hapsigner::ProfileVerifier::verify(profile) {
        Ok(verified) => serde_json::from_slice(&verified.content).map_err(|error| {
            VerifyFailure::material(format!(
                "the provisioning profile content is not readable JSON: {error}"
            ))
        }),
        Err(_) => serde_json::from_slice(profile).map_err(|error| {
            VerifyFailure::material(format!(
                "the provisioning profile is neither CMS-signed nor JSON: {error}"
            ))
        }),
    }
}

/// Whether the device restriction of the profile agrees with the type that declares it.
///
/// A debug or development profile is installable only on the devices it names, so it must
/// carry a non-empty udid list; every other type must carry none. This is a consistency check
/// inside the signed material: no device is read, so it can be answered offline.
fn device_restriction_is_consistent(
    profile_type: Option<&str>,
    device_udids: &[String],
    device_id_type: Option<&str>,
) -> bool {
    let profile_type = profile_type.unwrap_or_default().to_ascii_lowercase();
    if profile_type == "debug" || profile_type == "development" {
        !device_udids.is_empty()
            && device_id_type.is_some_and(|declared| declared.eq_ignore_ascii_case("udid"))
    } else {
        device_udids.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hapsigner::{
        HapSigner, InputFormat, ProfileSigner, SignOptions, SigningAlgorithm, SigningKey,
        SigningMaterial,
    };

    /// ELF magic plus padding: enough for the signer, not enough to be signed.
    const UNSIGNED_ELF: &[u8] =
        b"\x7fELF\x02\x01\x01\0hvolt cli elf fixture padded to thirty-two bytes";

    /// A minimal unsigned HAP: one stored `module.json` and one `.abc` entry, ZIP_STORED.
    ///
    /// Generated once with Python `zipfile` (ZIP_STORED, no compression) and embedded, so the
    /// always-on tests exercise the ZIP verifier without a project or a build chain on disk.
    const UNSIGNED_HAP_B64: &str = "UEsDBBQAAAAAAAB6i11MsQL1GwAAABsAAAALAAAAbW9kdWxlLmpzb257Im1vZHVsZSI6eyJuYW1lIjoiZW50cnkifX1QSwMEFAAAAAAAAHqLXTZjjXVAAAAAQAAAAA8AAABldHMvbW9kdWxlcy5hYmMAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAUEsBAhQDFAAAAAAAAHqLXUyxAvUbAAAAGwAAAAsAAAAAAAAAAAAAAIABAAAAAG1vZHVsZS5qc29uUEsBAhQDFAAAAAAAAHqLXTZjjXVAAAAAQAAAAA8AAAAAAAAAAAAAAIABRAAAAGV0cy9tb2R1bGVzLmFiY1BLBQYAAAAAAgACAHYAAACxAAAAAAA=";

    struct TestIdentity {
        key_der: Vec<u8>,
        key_pem: String,
        cert_der: Vec<u8>,
        cert_pem: String,
    }

    fn test_identity(name: &str) -> TestIdentity {
        let certified =
            rcgen::generate_simple_self_signed(vec![name.to_owned()]).expect("test identity");
        TestIdentity {
            key_der: certified.signing_key.serialize_der(),
            key_pem: certified.signing_key.serialize_pem(),
            cert_der: certified.cert.der().to_vec(),
            cert_pem: certified.cert.pem(),
        }
    }

    /// A profile uniform enough to sign with: the signer only requires the type and the
    /// matching embedded certificate, so the bundle facts are what the tests vary.
    fn profile_json(bundle_name: Option<&str>, app: &TestIdentity) -> serde_json::Value {
        let mut bundle_info = serde_json::json!({
            "development-certificate": app.cert_pem,
            "app-id": "123456789",
        });
        if let Some(name) = bundle_name {
            bundle_info["bundle-name"] = serde_json::json!(name);
        }
        serde_json::json!({
            "version-name": "1.0.0",
            "type": "debug",
            "bundle-info": bundle_info,
            "debug-info": {
                "device-id-type": "udid",
                "device-ids": ["A1B2C3D4E5F60718"],
            },
        })
    }

    fn material(bundle_name: Option<&str>) -> SigningMaterial {
        let app = test_identity("hvolt verify app");
        let profile_signer = test_identity("hvolt verify profile");
        let profile = profile_json(bundle_name, &app);
        let profile_key = SigningKey::from_pem(&profile_signer.key_pem, &profile_signer.cert_pem)
            .expect("profile key");
        let signed_profile = ProfileSigner::new(profile_key, SigningAlgorithm::EcdsaSha256)
            .sign(profile.to_string().as_bytes())
            .expect("sign test profile");
        SigningMaterial::from_der(
            app.key_der,
            vec![app.cert_der],
            signed_profile,
            SigningAlgorithm::EcdsaSha256,
        )
        .expect("profile material")
    }

    fn unsigned_hap() -> Vec<u8> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(UNSIGNED_HAP_B64)
            .expect("embedded unsigned HAP")
    }

    fn sign_elf(material: SigningMaterial) -> Vec<u8> {
        HapSigner::new(material, SignOptions::default())
            .sign_application(UNSIGNED_ELF, InputFormat::Elf)
            .expect("sign test ELF")
    }

    fn sign_package(bundle_name: Option<&str>) -> Vec<u8> {
        HapSigner::new(material(bundle_name), SignOptions::default())
            .sign(&unsigned_hap())
            .expect("sign test package")
    }

    #[test]
    fn a_signed_elf_reports_its_profile_and_chain() {
        let signed = sign_elf(material(Some("com.example.hvolt.verify")));
        let report = verify_bytes(Path::new("libentry.so"), &signed).expect("signed ELF");

        assert_eq!(report.kind, InputKind::Elf);
        assert_eq!(report.kind.as_str(), "elf");
        assert_eq!(report.kind.input_form(), "Elf");
        assert_eq!(report.bytes, signed.len() as u64);
        assert_eq!(report.certificate_count, 1);
        assert!(report.cert_chain.present);
        assert!(!report.cert_chain.expired);
        assert_eq!(report.algorithm.as_deref(), Some("SHA256withECDSA"));
        let profile = report.profile.expect("profile facts");
        assert_eq!(profile.bundle_name, "com.example.hvolt.verify");
        assert_eq!(profile.app_id.as_deref(), Some("123456789"));
        assert_eq!(profile.profile_type.as_deref(), Some("debug"));
        assert_eq!(profile.device_udids, ["A1B2C3D4E5F60718"]);
        assert!(profile.device_udid_consistent);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn a_signed_package_reports_zip_facts() {
        let signed = sign_package(Some("com.example.hvolt.verify"));
        let report = verify_bytes(Path::new("entry.hap"), &signed).expect("signed package");

        assert_eq!(report.kind, InputKind::Hap);
        assert_eq!(report.kind.input_form(), "Zip");
        assert_eq!(report.algorithm.as_deref(), Some("SHA256withECDSA"));
        assert_eq!(report.certificate_count, 1);
        assert!(report.cert_chain.present);
        assert_eq!(
            report.profile.expect("profile facts").bundle_name,
            "com.example.hvolt.verify"
        );
    }

    #[test]
    fn an_unsigned_package_is_a_signature_failure() {
        let failure = verify_bytes(Path::new("entry.hap"), &unsigned_hap()).expect_err("unsigned");
        assert_eq!(failure.class(), FailureClass::Verify);
        assert_eq!(failure.class().code(), "SIGN.VERIFY");
        assert!(failure.message().contains("not signed"), "{failure}");
    }

    #[test]
    fn a_tampered_package_is_a_signature_failure() {
        let mut signed = sign_package(Some("com.example.hvolt.verify"));
        signed[64] ^= 0xff;
        let failure = verify_bytes(Path::new("entry.hap"), &signed).expect_err("tampered");
        assert_eq!(failure.class(), FailureClass::Verify);
        assert!(failure.message().contains("failed"), "{failure}");
    }

    #[test]
    fn a_tampered_elf_is_a_signature_failure() {
        let mut signed = sign_elf(material(Some("com.example.hvolt.verify")));
        signed[5] ^= 0xff; // a byte inside the fs-verity digest the signature covers.
        let failure = verify_bytes(Path::new("libentry.so"), &signed).expect_err("tampered");
        assert_eq!(failure.class(), FailureClass::Verify);
        assert!(
            failure.message().contains("verification failed"),
            "{failure}"
        );
    }

    #[test]
    fn an_unsigned_elf_is_a_signature_failure() {
        let failure = verify_bytes(Path::new("libentry.so"), UNSIGNED_ELF).expect_err("unsigned");
        assert_eq!(failure.class(), FailureClass::Verify);
        assert!(failure.message().contains("not signed"), "{failure}");
    }

    #[test]
    fn a_profile_without_a_bundle_name_is_a_material_failure() {
        let signed = sign_package(None);
        let failure = verify_bytes(Path::new("entry.hap"), &signed).expect_err("no bundle name");
        assert_eq!(failure.class(), FailureClass::Material);
        assert_eq!(failure.class().code(), "SIGN.MATERIAL");
        assert!(failure.message().contains("bundle-name"), "{failure}");
    }

    #[test]
    fn a_profileless_elf_reports_an_absent_profile_instead_of_failing() {
        let app = test_identity("hvolt verify profileless");
        let key = SigningKey::from_pem(&app.key_pem, &app.cert_pem).expect("key");
        let signed = sign_elf(SigningMaterial::without_profile(
            key,
            SigningAlgorithm::EcdsaSha256,
        ));
        let report = verify_bytes(Path::new("libentry.so"), &signed).expect("signed ELF");

        assert!(report.profile.is_none());
        assert!(!report.cert_chain.present);
        assert_eq!(report.certificate_count, 0);
        assert_eq!(report.algorithm, None);
        let ids: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.id.as_str())
            .collect();
        assert_eq!(ids, ["sign.profile.absent"]);
    }

    /// SIG-02 in the verify half: a certificate issued for another purpose still produces a
    /// mathematically valid signature, and the report says so instead of staying silent.
    #[test]
    fn a_signature_by_an_identity_of_another_purpose_carries_a_purpose_finding() {
        use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyPair, KeyUsagePurpose};
        let key_pair = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
        let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
        params
            .distinguished_name
            .push(DnType::CommonName, "TLS Only Signer");
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let app = params.self_signed(&key_pair).expect("cert");
        let app = TestIdentity {
            key_der: key_pair.serialize_der(),
            key_pem: key_pair.serialize_pem(),
            cert_der: app.der().to_vec(),
            cert_pem: app.pem(),
        };
        // The profile half is a normal identity: only the certificate that signs the package
        // carries the conflicting purpose, which is the case the verifier cannot see.
        let profile_signer = test_identity("hvolt verify profile");
        let profile = profile_json(Some("com.example.hvolt.verify"), &app);
        let profile_key = SigningKey::from_pem(&profile_signer.key_pem, &profile_signer.cert_pem)
            .expect("profile key");
        let signed_profile = ProfileSigner::new(profile_key, SigningAlgorithm::EcdsaSha256)
            .sign(profile.to_string().as_bytes())
            .expect("sign test profile");
        let signed = HapSigner::new(
            SigningMaterial::from_der(
                app.key_der,
                vec![app.cert_der],
                signed_profile,
                SigningAlgorithm::EcdsaSha256,
            )
            .expect("material"),
            SignOptions::default(),
        )
        .sign(&unsigned_hap())
        .expect("sign test package");
        let report = verify_bytes(Path::new("entry.hap"), &signed).expect("signed package");
        let finding = report
            .findings
            .iter()
            .find(|finding| finding.id == "sign.cert.purpose")
            .expect("the purpose contradiction is reported");
        assert_eq!(finding.severity, "warning");
        assert!(
            finding.message.contains("serverAuthentication"),
            "{}",
            finding.message
        );
        assert!(
            finding.message.contains("codeSignature"),
            "{}",
            finding.message
        );
    }

    #[test]
    fn an_input_that_is_neither_a_package_nor_an_elf_is_an_input_failure() {
        let failure =
            verify_bytes(Path::new("notes.txt"), b"hello, not a package").expect_err("text");
        assert_eq!(failure.class(), FailureClass::Input);
        assert_eq!(failure.class().code(), "SIGN.INPUT");
        assert!(
            failure.message().contains("neither a ZIP package"),
            "{failure}"
        );
    }

    #[test]
    fn an_empty_input_is_an_input_failure() {
        let failure = verify_bytes(Path::new("empty.hap"), b"").expect_err("empty");
        assert_eq!(failure.class(), FailureClass::Input);
        assert!(failure.message().contains("empty"), "{failure}");
    }

    #[test]
    fn a_missing_file_is_an_input_failure() {
        let failure = verify_path(Path::new("absent.hap")).expect_err("missing");
        assert_eq!(failure.class(), FailureClass::Input);
        assert_eq!(failure.class().code(), "SIGN.INPUT");
        assert!(failure.message().contains("cannot read"), "{failure}");
    }

    #[test]
    fn the_package_kind_follows_the_suffix_and_the_bytes_decide_the_form() {
        assert_eq!(
            detect(Path::new("bundle.app"), ZIP_LOCAL_HEADER),
            Ok(InputKind::App)
        );
        assert_eq!(
            detect(Path::new("shared.hsp"), ZIP_LOCAL_HEADER),
            Ok(InputKind::Hsp)
        );
        assert_eq!(
            detect(Path::new("entry.hap"), ZIP_LOCAL_HEADER),
            Ok(InputKind::Hap)
        );
        assert_eq!(detect(Path::new("entry.hap"), ZIP_EOCD), Ok(InputKind::Hap));
        assert_eq!(
            detect(Path::new("libentry.so"), ELF_MAGIC),
            Ok(InputKind::Elf)
        );
    }

    #[test]
    fn the_device_restriction_must_agree_with_the_profile_type() {
        let udid = vec!["A1B2C3D4E5F60718".to_string()];
        assert!(device_restriction_is_consistent(
            Some("debug"),
            &udid,
            Some("udid")
        ));
        assert!(!device_restriction_is_consistent(
            Some("debug"),
            &[],
            Some("udid")
        ));
        assert!(!device_restriction_is_consistent(
            Some("debug"),
            &udid,
            Some("sn")
        ));
        assert!(!device_restriction_is_consistent(
            Some("debug"),
            &udid,
            None
        ));
        assert!(device_restriction_is_consistent(Some("release"), &[], None));
        assert!(!device_restriction_is_consistent(
            Some("release"),
            &udid,
            Some("udid")
        ));
        assert!(device_restriction_is_consistent(None, &[], None));
    }

    /// The SIG-04 evidence set: the signed, unsigned and tampered forms of both input kinds,
    /// written where `HVOLT_SIG04_FIXTURE_DIR` points. Env-gated so an ordinary
    /// `cargo test --lib` run writes nothing; the evidence runs the built binary on these
    /// files.
    #[test]
    fn sig04_fixture_set() {
        let Some(directory) = std::env::var_os("HVOLT_SIG04_FIXTURE_DIR").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(&directory).expect("fixture directory");

        let unsigned = unsigned_hap();
        std::fs::write(directory.join("unsigned.hap"), &unsigned).expect("write unsigned HAP");
        let signed = sign_package(Some("com.example.hvolt.verify"));
        std::fs::write(directory.join("signed.hap"), &signed).expect("write signed HAP");
        let mut tampered = signed.clone();
        tampered[64] ^= 0xff;
        std::fs::write(directory.join("tampered.hap"), &tampered).expect("write tampered HAP");
        let no_bundle = sign_package(None);
        std::fs::write(directory.join("no-bundle-name.hap"), &no_bundle)
            .expect("write material gap");
        std::fs::write(directory.join("unsigned.elf"), UNSIGNED_ELF).expect("write unsigned ELF");
        let signed_elf = sign_elf(material(Some("com.example.hvolt.verify")));
        std::fs::write(directory.join("signed.elf"), &signed_elf).expect("write signed ELF");
        let mut tampered_elf = signed_elf.clone();
        tampered_elf[5] ^= 0xff;
        std::fs::write(directory.join("tampered.elf"), &tampered_elf).expect("write tampered ELF");

        verify_bytes(&directory.join("signed.hap"), &signed).expect("signed HAP verifies");

        // A HAP built by this tool, when the caller supplies one: the same verify path on an
        // archive with a real module/resource tree instead of the embedded minimal ZIP.
        if let Some(source) = std::env::var_os("HVOLT_SIG04_UNSIGNED_HAP").map(PathBuf::from) {
            let bytes = std::fs::read(&source).expect("real unsigned HAP");
            std::fs::write(directory.join("real-unsigned.hap"), &bytes)
                .expect("write real unsigned HAP");
            let signed = HapSigner::new(
                material(Some("com.example.hvolt.verify")),
                SignOptions::default(),
            )
            .sign(&bytes)
            .expect("sign real HAP");
            std::fs::write(directory.join("real-signed.hap"), &signed)
                .expect("write real signed HAP");
            let mut tampered = signed.clone();
            let middle = tampered.len() / 2;
            tampered[middle] ^= 0xff;
            std::fs::write(directory.join("real-tampered.hap"), &tampered)
                .expect("write real tampered HAP");
            verify_bytes(&directory.join("real-signed.hap"), &signed).expect("real HAP verifies");
        }
        verify_bytes(&directory.join("signed.elf"), &signed_elf).expect("signed ELF verifies");
        assert_eq!(
            verify_path(&directory.join("no-bundle-name.hap"))
                .expect_err("missing bundle name")
                .class(),
            FailureClass::Material
        );
    }
}
