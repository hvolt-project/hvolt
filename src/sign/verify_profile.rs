// verify_profile: read-only verification of a provisioning profile (`.p7b`).
//
// `sign --verify-profile` answers three questions about one signed profile, all in process
// through `hapsigner`: does the CMS signature still match the content it covers, is the
// certificate chain that carries it valid, and does the content meet the conditions a
// profile must meet to be usable (type, bundle name, validity window, device restriction,
// and the application certificate it authorises).
//
// Nothing is written and no SDK tool is spawned: a signed profile is self-contained, so
// verification needs nothing but the bytes on disk. Failures are classified so the CLI can
// answer with a registered code instead of one undifferentiated string:
//
// - `SIGN.INPUT`   the file cannot be read, or is not a CMS-signed profile at all
// - `SIGN.VERIFY`  the CMS signature does not match the bytes it covers
// - `SIGN.CERT`    the signing chain, or the application certificate the profile names, is
//                  not valid (unreadable, outside its window, or expired)
// - `SIGN.PROFILE` the content contradicts the contract a profile is used under
//
// The two halves are kept apart on purpose. The verifier answers "is this signature
// authentic"; this module answers "what does the signed content claim, and is that claim
// internally consistent". A profile can verify cryptographically and still be unusable (an
// expired validity window, a debug profile whose device list and device-id-type disagree),
// and that second class is what a caller has to see as a distinct code.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use der::asn1::ObjectIdentifier;
use der::{Decode, Encode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use x509_cert::Certificate;

/// The payload version `sign --verify-profile` carries in `data.schema`.
pub(crate) const PROFILE_VERIFY_SCHEMA_V1: &str = "hvolt.sign.verify-profile/v1";

/// X.520 `commonName`: the one attribute this module reads out of a name.
const OID_COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");

/// The DER spelling of `OBJECT IDENTIFIER 1.2.840.113549.1.7.2` (`signedData`), which a CMS
/// `ContentInfo` carries directly after its outer SEQUENCE header.
const SIGNED_DATA_OID_DER: &[u8] = &[
    0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02,
];

/// Profile types whose device list is the install condition. `development` is the spelling
/// some toolchains use for the same debug identity.
const DEBUG_PROFILE_TYPES: &[&str] = &["debug", "development"];

/// A device id in a HarmonyOS profile is a UDID: 64 hex characters.
const UDID_LENGTH: usize = 64;

/// How close to `not-after` a certificate has to be before the report warns about it.
const EXPIRY_WARNING_WINDOW_SECONDS: i64 = 30 * 24 * 60 * 60;

// ---------------------------------------------------------------------------------------
// Failure classification
// ---------------------------------------------------------------------------------------

/// Why a profile verification stopped, at the granularity the CLI answers with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileFailureClass {
    /// The input cannot be read, or is not a CMS-signed profile at all.
    Input,
    /// The CMS signature does not match the bytes it covers (truncated or tampered).
    Signature,
    /// The signing chain, or the application certificate the profile names, is not valid.
    Certificate,
    /// The signed content contradicts the contract the profile is used under.
    Content,
}

impl ProfileFailureClass {
    /// The registered code this class answers with; the exit status follows from that row.
    pub(crate) fn code(self) -> &'static str {
        match self {
            ProfileFailureClass::Input => "SIGN.INPUT",
            ProfileFailureClass::Signature => "SIGN.VERIFY",
            ProfileFailureClass::Certificate => "SIGN.CERT",
            ProfileFailureClass::Content => "SIGN.PROFILE",
        }
    }
}

/// A classified profile-verification failure. It carries no contract type, so this module
/// stays independent of the CLI: the class names the row the caller registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileFailure {
    class: ProfileFailureClass,
    message: String,
}

impl ProfileFailure {
    fn new(class: ProfileFailureClass, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }

    /// Which contract row this failure answers with.
    pub(crate) fn class(&self) -> ProfileFailureClass {
        self.class
    }

    /// The one-line explanation the diagnostic carries.
    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for ProfileFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.class.code(), self.message)
    }
}

// ---------------------------------------------------------------------------------------
// Facts the report carries
// ---------------------------------------------------------------------------------------

/// One certificate of the chain that signs the profile, as the report states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CertificateFacts {
    /// The RFC 4514 rendering of the subject.
    pub(crate) subject: String,
    /// The RFC 4514 rendering of the issuer.
    pub(crate) issuer: String,
    /// The subject's `commonName`, when it has one.
    pub(crate) common_name: Option<String>,
    /// `notBefore` as Unix seconds.
    pub(crate) not_before: i64,
    /// `notAfter` as Unix seconds.
    pub(crate) not_after: i64,
    /// Whether the certificate is past `notAfter` at the time of the run.
    pub(crate) expired: bool,
    /// Whether the certificate is before `notBefore` at the time of the run.
    pub(crate) not_yet_valid: bool,
    /// The SHA-256 of the DER encoding, as lower-case hex.
    pub(crate) fingerprint_sha256: String,
}

/// The profile's own validity window (`validity.not-before` / `validity.not-after`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ValidityFacts {
    pub(crate) not_before: i64,
    pub(crate) not_after: i64,
    pub(crate) expired: bool,
    pub(crate) not_yet_valid: bool,
}

/// How the profile restricts the devices it is installable on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceRestriction {
    /// The profile names the devices it is installable on.
    Restricted,
    /// The profile names no device: any device trusting the chain may install it.
    Unrestricted,
}

impl DeviceRestriction {
    /// The spelling the payload carries in `device.restriction`.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            DeviceRestriction::Restricted => "restricted",
            DeviceRestriction::Unrestricted => "unrestricted",
        }
    }
}

/// What the profile declares about its device restriction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceFacts {
    /// The UDIDs the profile names, in profile order.
    pub(crate) ids: Vec<String>,
    /// `debug-info.device-id-type`, when declared.
    pub(crate) id_type: Option<String>,
    pub(crate) restriction: DeviceRestriction,
}

/// One finding the payload reports beside the verdict.
///
/// Findings are payload-level observations, not process failures: no value here changes the
/// exit status. A profile that does not meet the contract is a contract error instead, so it
/// never reaches this list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    pub(crate) id: String,
    pub(crate) severity: String,
    pub(crate) message: String,
}

/// Everything one `sign --verify-profile` run established about its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileVerifyReport {
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
    /// The CMS signature algorithm, in the spelling the signing docs use.
    pub(crate) algorithm: String,
    /// The chain that signs the profile, leaf first.
    pub(crate) chain: Vec<CertificateFacts>,
    pub(crate) profile_type: String,
    pub(crate) bundle_name: String,
    /// `bundle-info.app-id`, falling back to the newer `bundle-info.app-identifier`.
    pub(crate) app_id: Option<String>,
    pub(crate) developer_id: Option<String>,
    pub(crate) apl: Option<String>,
    pub(crate) app_feature: Option<String>,
    /// The profile issuer (`app_gallery`, `pki_internal`, ...).
    pub(crate) issuer: Option<String>,
    pub(crate) uuid: Option<String>,
    pub(crate) validity: ValidityFacts,
    pub(crate) device: DeviceFacts,
    /// The application certificate the profile authorises: the leaf of the chain the
    /// development/distribution field carries.
    pub(crate) application_certificate: CertificateFacts,
    /// How many certificates that field carries (one for a bare certificate, more for a
    /// PEM chain, which is what an official profile writes).
    pub(crate) application_certificate_count: usize,
    /// The Huawei-side view of the same profile: pinned provision anchor and the field
    /// constraints `Provisionsigntool.jar` ships (SIG-07, `provision_verify`).
    pub(crate) provision: crate::sign::provision_verify::ProvisionAssessment,
    pub(crate) findings: Vec<Finding>,
}

// ---------------------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------------------

/// Verify the signed profile at `path` without writing anything.
pub(crate) fn verify_profile_path(path: &Path) -> Result<ProfileVerifyReport, ProfileFailure> {
    let bytes = std::fs::read(path).map_err(|error| {
        ProfileFailure::new(
            ProfileFailureClass::Input,
            format!("cannot read `{}`: {error}", path.display()),
        )
    })?;
    verify_profile_bytes(path, &bytes)
}

/// Verify a signed profile already in memory. `path` is only the identity the report echoes.
pub(crate) fn verify_profile_bytes(
    path: &Path,
    bytes: &[u8],
) -> Result<ProfileVerifyReport, ProfileFailure> {
    if bytes.is_empty() {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Input,
            format!(
                "`{}` is empty: there is no profile to verify",
                path.display()
            ),
        ));
    }
    if !is_cms_signed_data(bytes) {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Input,
            format!(
                "`{}` is not a CMS-signed provisioning profile: leading bytes {}",
                path.display(),
                hex_prefix(bytes)
            ),
        ));
    }
    let now = unix_seconds(SystemTime::now());
    let verified = hapsigner::ProfileVerifier::verify(bytes)
        .map_err(|error| classify_verifier_error(&error))?;
    let chain = chain_facts(&verified.certificates, now)?;
    let content: Value = serde_json::from_slice(&verified.content).map_err(|error| {
        ProfileFailure::new(
            ProfileFailureClass::Content,
            format!("the profile content is not readable JSON: {error}"),
        )
    })?;
    let profile_type = required_string(&content, "type", "type")?;
    let bundle_info = content.get("bundle-info").ok_or_else(|| {
        ProfileFailure::new(
            ProfileFailureClass::Content,
            "the profile carries no bundle-info".to_string(),
        )
    })?;
    let bundle_name = required_string(bundle_info, "bundle-name", "bundle-info.bundle-name")?;
    if !bundle_name_is_valid(&bundle_name) {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!(
                "bundle-info.bundle-name `{bundle_name}` is not a package name: it must start \
                 with a letter, consist of letters, digits, underscores and dots, contain at \
                 least two dot-separated segments, and be 7..=128 characters long"
            ),
        ));
    }
    let validity = validity_facts(&content, now)?;
    let device = device_facts(&content)?;
    let (application_certificate, application_certificate_count) =
        application_certificate_facts(bundle_info, &profile_type, now)?;
    let provision = crate::sign::provision_verify::assess(&verified.certificates, &content);
    let mut findings = findings_for(
        &chain,
        &device,
        &application_certificate,
        &profile_type,
        &content,
        now,
    );
    // SIG-07: the Huawei-side questions the CMS verifier does not ask — does the chain reach a
    // pinned provision anchor, and is every constrained field inside fieldConstraints.json.
    for (severity, id, message) in crate::sign::provision_verify::findings(&provision) {
        findings.push(Finding {
            id: id.to_string(),
            severity: severity.to_string(),
            message,
        });
    }
    // SIG-02: the purpose extensions the cryptographic verifier does not read.
    if let Some(finding) = crate::sign::cert_policy::contradiction(
        &verified.certificates,
        crate::sign::cert_facts::now_seconds(),
    ) {
        findings.push(Finding {
            id: finding.code.to_string(),
            severity: finding.severity.to_string(),
            message: finding.message,
        });
    }
    Ok(ProfileVerifyReport {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
        algorithm: verified.algorithm.hvigor_name().to_string(),
        chain,
        profile_type,
        bundle_name,
        app_id: optional_string(bundle_info, "app-id")
            .or_else(|| optional_string(bundle_info, "app-identifier")),
        developer_id: optional_string(bundle_info, "developer-id"),
        apl: optional_string(bundle_info, "apl"),
        app_feature: optional_string(bundle_info, "app-feature"),
        issuer: optional_string(&content, "issuer"),
        uuid: optional_string(&content, "uuid"),
        validity,
        device,
        application_certificate,
        application_certificate_count,
        provision,
        findings,
    })
}

/// Whether the bytes start like a CMS `ContentInfo` whose content type is `signedData`.
///
/// This is a shape probe, not a parse: it lets the report tell "not a profile at all" (a
/// bare JSON template, a certificate, a random file) apart from "a signed profile whose
/// signature or chain does not hold", which is what the `Input` class exists for.
fn is_cms_signed_data(bytes: &[u8]) -> bool {
    if bytes.first() != Some(&0x30) {
        return false;
    }
    let Some(&first_length) = bytes.get(1) else {
        return false;
    };
    // A profile is far below 16 MiB, so the outer length never needs more than three
    // length bytes: short form, or long form with one to three length bytes.
    let header = if first_length < 0x80 {
        2
    } else {
        let count = usize::from(first_length & 0x7f);
        if count == 0 || count > 3 {
            return false;
        }
        2 + count
    };
    bytes
        .get(header..)
        .is_some_and(|rest| rest.starts_with(SIGNED_DATA_OID_DER))
}

/// Translate a `ProfileVerifier` failure into the class the caller reports.
fn classify_verifier_error(error: &hapsigner::SignError) -> ProfileFailure {
    use hapsigner::SignError as E;

    let detail = error.to_string();
    match error {
        E::VerificationFailed(_) => ProfileFailure::new(
            ProfileFailureClass::Signature,
            format!("the profile CMS signature does not match its content: {detail}"),
        ),
        E::SigningFailed(_) => ProfileFailure::new(
            ProfileFailureClass::Signature,
            format!(
                "the profile CMS signature does not verify with the certificate it names: \
                 {detail}"
            ),
        ),
        E::NoCertificate => ProfileFailure::new(
            ProfileFailureClass::Certificate,
            "the profile signature carries no signing certificate chain".to_string(),
        ),
        E::DerError(_) => ProfileFailure::new(
            ProfileFailureClass::Certificate,
            format!("the profile signing certificate chain is not valid: {detail}"),
        ),
        _ => ProfileFailure::new(
            ProfileFailureClass::Input,
            format!("the profile cannot be verified: {detail}"),
        ),
    }
}

/// The facts of every certificate in the signing chain, and the now-based validity check.
///
/// The verifier already proved the chain was valid when it was used; this pass answers the
/// question the report states instead: is the chain still valid now.
fn chain_facts(
    certificates: &[Vec<u8>],
    now: i64,
) -> Result<Vec<CertificateFacts>, ProfileFailure> {
    let mut facts = Vec::with_capacity(certificates.len());
    for (index, der) in certificates.iter().enumerate() {
        let certificate = Certificate::from_der(der).map_err(|error| {
            ProfileFailure::new(
                ProfileFailureClass::Certificate,
                format!("certificate #{index} in the signing chain cannot be read: {error}"),
            )
        })?;
        let certificate = certificate_facts(&certificate, der, now);
        if certificate.expired {
            return Err(ProfileFailure::new(
                ProfileFailureClass::Certificate,
                format!(
                    "certificate #{index} in the signing chain ({}) expired at {}",
                    certificate.subject,
                    rfc3339_utc(certificate.not_after)
                ),
            ));
        }
        if certificate.not_yet_valid {
            return Err(ProfileFailure::new(
                ProfileFailureClass::Certificate,
                format!(
                    "certificate #{index} in the signing chain ({}) is not valid before {}",
                    certificate.subject,
                    rfc3339_utc(certificate.not_before)
                ),
            ));
        }
        facts.push(certificate);
    }
    Ok(facts)
}

/// The reported facts of one certificate, with its validity judged at `now`.
fn certificate_facts(certificate: &Certificate, der: &[u8], now: i64) -> CertificateFacts {
    let validity = &certificate.tbs_certificate.validity;
    let not_before = unix_seconds(validity.not_before.to_system_time());
    let not_after = unix_seconds(validity.not_after.to_system_time());
    CertificateFacts {
        subject: certificate.tbs_certificate.subject.to_string(),
        issuer: certificate.tbs_certificate.issuer.to_string(),
        common_name: common_name(&certificate.tbs_certificate.subject),
        not_before,
        not_after,
        expired: now > not_after,
        not_yet_valid: now < not_before,
        fingerprint_sha256: sha256_hex(der),
    }
}

/// The `commonName` of a subject or issuer, when the name carries one.
fn common_name(name: &x509_cert::name::Name) -> Option<String> {
    name.0
        .iter()
        .flat_map(|set| set.0.iter())
        .find(|attribute| attribute.oid == OID_COMMON_NAME)
        .and_then(|attribute| std::str::from_utf8(attribute.value.value()).ok())
        .map(str::to_string)
}

/// The profile's validity window, and the now-based checks that make it usable.
fn validity_facts(content: &Value, now: i64) -> Result<ValidityFacts, ProfileFailure> {
    let validity = content.get("validity").ok_or_else(|| {
        ProfileFailure::new(
            ProfileFailureClass::Content,
            "the profile carries no validity window".to_string(),
        )
    })?;
    let not_before = json_i64(validity.get("not-before")).ok_or_else(|| {
        ProfileFailure::new(
            ProfileFailureClass::Content,
            "the profile carries no validity.not-before".to_string(),
        )
    })?;
    let not_after = json_i64(validity.get("not-after")).ok_or_else(|| {
        ProfileFailure::new(
            ProfileFailureClass::Content,
            "the profile carries no validity.not-after".to_string(),
        )
    })?;
    if not_after <= not_before {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!(
                "the profile validity window is empty: not-before {} is not before not-after {}",
                rfc3339_utc(not_before),
                rfc3339_utc(not_after)
            ),
        ));
    }
    let expired = now > not_after;
    if expired {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!(
                "the profile expired at {}; verify a freshly issued profile",
                rfc3339_utc(not_after)
            ),
        ));
    }
    let not_yet_valid = now < not_before;
    if not_yet_valid {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!(
                "the profile is not valid before {}",
                rfc3339_utc(not_before)
            ),
        ));
    }
    Ok(ValidityFacts {
        not_before,
        not_after,
        expired,
        not_yet_valid,
    })
}

/// The device restriction the content declares, and the contradiction check inside it.
///
/// A device list without a `device-id-type` (or the reverse) is a malformed profile, not a
/// policy choice: it names devices it cannot identify, or identifies a kind it lists nothing
/// of. The two list/type combinations that do not contradict each other are both usable, so
/// neither is a failure here.
fn device_facts(content: &Value) -> Result<DeviceFacts, ProfileFailure> {
    let debug_info = content.get("debug-info");
    let ids: Vec<String> = debug_info
        .and_then(|info| info.get("device-ids"))
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let id_type = debug_info
        .and_then(|info| info.get("device-id-type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(str::to_string);
    match (ids.is_empty(), id_type.as_deref()) {
        (true, Some(kind)) => Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!(
                "debug-info declares device-id-type `{kind}` but lists no device ids: the \
                 profile names no device it is installable on"
            ),
        )),
        (false, None) => Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            "debug-info carries device ids without a device-id-type: the ids cannot be read \
             as UDIDs"
                .to_string(),
        )),
        (false, Some(kind)) if !kind.eq_ignore_ascii_case("udid") => Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!("debug-info.device-id-type `{kind}` is not `udid`"),
        )),
        (false, Some(_)) => Ok(DeviceFacts {
            ids,
            id_type,
            restriction: DeviceRestriction::Restricted,
        }),
        (true, None) => Ok(DeviceFacts {
            ids,
            id_type,
            restriction: DeviceRestriction::Unrestricted,
        }),
    }
}

/// The application certificate the profile authorises, with its own contract checks.
///
/// Which field carries it is decided by the profile type, exactly as the signer decides: a
/// debug profile authorises a `development-certificate`, a release profile a
/// `distribution-certificate`. A certificate that cannot be read, or that is expired now, is
/// a certificate failure; a missing field or a certificate without a common name is a
/// content failure.
fn application_certificate_facts(
    bundle_info: &Value,
    profile_type: &str,
    now: i64,
) -> Result<(CertificateFacts, usize), ProfileFailure> {
    let kind = profile_type.to_ascii_lowercase();
    let field = if DEBUG_PROFILE_TYPES.contains(&kind.as_str()) {
        "development-certificate"
    } else if kind == "release" {
        "distribution-certificate"
    } else {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!("profile type `{profile_type}` is not one of debug, development or release"),
        ));
    };
    let encoded = bundle_info
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ProfileFailure::new(
                ProfileFailureClass::Content,
                format!(
                    "bundle-info.{field} is missing: a `{profile_type}` profile must name the \
                     application certificate it authorises"
                ),
            )
        })?;
    let chain = decode_certificate_chain(encoded).map_err(|error| {
        ProfileFailure::new(
            ProfileFailureClass::Certificate,
            format!("bundle-info.{field} is not a readable certificate: {error}"),
        )
    })?;
    let certificate = &chain[leaf_of(&chain)];
    let der = certificate.to_der().unwrap_or_default();
    let facts = certificate_facts(certificate, &der, now);
    if facts.expired {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Certificate,
            format!(
                "the application certificate bundle-info.{field} expired at {}",
                rfc3339_utc(facts.not_after)
            ),
        ));
    }
    if facts.not_yet_valid {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Certificate,
            format!(
                "the application certificate bundle-info.{field} is not valid before {}",
                rfc3339_utc(facts.not_before)
            ),
        ));
    }
    if facts
        .common_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .is_none()
    {
        return Err(ProfileFailure::new(
            ProfileFailureClass::Content,
            format!("the application certificate bundle-info.{field} carries no common name"),
        ));
    }
    Ok((facts, chain.len()))
}

/// The leaf of a decoded chain: the certificate nothing else in the chain was issued by.
///
/// Profiles do not agree on the order they write the field in (the OpenHarmony test chain is
/// written root first, an AGC profile writes the single application certificate), so the leaf
/// is found by the chain relation rather than by position. A set of certificates that names
/// no such relation (mutually self-signed blocks, which is not one chain) falls back to the
/// first block.
fn leaf_of(chain: &[Certificate]) -> usize {
    let subject = |certificate: &Certificate| certificate.tbs_certificate.subject.to_string();
    let issuer = |certificate: &Certificate| certificate.tbs_certificate.issuer.to_string();
    (0..chain.len())
        .find(|&index| {
            !chain.iter().enumerate().any(|(other, certificate)| {
                other != index && issuer(certificate) == subject(&chain[index])
            })
        })
        .unwrap_or(0)
}

/// Read the certificate chain an application-certificate field carries.
///
/// An official profile puts the whole PEM chain in the one field (a debug profile written by
/// hvolt carries three blocks), so every block is read and the leaf is the first one. A bare
/// Base64 DER, which DevEco Studio writes in some profiles, is the single-certificate form of
/// the same field.
fn decode_certificate_chain(encoded: &str) -> Result<Vec<Certificate>, String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";

    let mut chain = Vec::new();
    let mut rest = encoded;
    while let Some(begin) = rest.find(BEGIN) {
        let body = &rest[begin + BEGIN.len()..];
        let end = body
            .find(END)
            .ok_or_else(|| "a PEM certificate block has no END line".to_string())?;
        let compact: String = body[..end].split_ascii_whitespace().collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(&compact)
            .map_err(|error| format!("a PEM certificate block is not Base64: {error}"))?;
        chain.push(Certificate::from_der(&der).map_err(|error| {
            format!("a PEM certificate block is not an X.509 certificate: {error}")
        })?);
        rest = &body[end + END.len()..];
    }
    if !chain.is_empty() {
        return Ok(chain);
    }
    let compact: String = encoded.split_ascii_whitespace().collect();
    if compact.is_empty() {
        return Err("it is empty".to_string());
    }
    let der = base64::engine::general_purpose::STANDARD
        .decode(&compact)
        .map_err(|error| format!("it is neither a PEM certificate chain nor Base64: {error}"))?;
    let certificate = Certificate::from_der(&der)
        .map_err(|error| format!("its Base64 payload is not an X.509 certificate: {error}"))?;
    Ok(vec![certificate])
}

/// The observations the payload reports beside the verdict; none of them changes the exit
/// status.
fn findings_for(
    chain: &[CertificateFacts],
    device: &DeviceFacts,
    application_certificate: &CertificateFacts,
    profile_type: &str,
    content: &Value,
    now: i64,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let kind = profile_type.to_ascii_lowercase();
    let debug = DEBUG_PROFILE_TYPES.contains(&kind.as_str());
    for (index, certificate) in chain.iter().enumerate() {
        if certificate.not_after - now <= EXPIRY_WARNING_WINDOW_SECONDS {
            findings.push(Finding {
                id: "sign.cert.expiring".to_string(),
                severity: "warning".to_string(),
                message: format!(
                    "certificate #{index} in the signing chain ({}) expires {}",
                    certificate.subject,
                    rfc3339_utc(certificate.not_after)
                ),
            });
        }
    }
    if application_certificate.not_after - now <= EXPIRY_WARNING_WINDOW_SECONDS {
        findings.push(Finding {
            id: "sign.cert.expiring".to_string(),
            severity: "warning".to_string(),
            message: format!(
                "the application certificate ({}) expires {}",
                application_certificate
                    .common_name
                    .as_deref()
                    .unwrap_or(&application_certificate.subject),
                rfc3339_utc(application_certificate.not_after)
            ),
        });
    }
    match device.restriction {
        DeviceRestriction::Unrestricted if debug => findings.push(Finding {
            id: "sign.profile.device.unrestricted".to_string(),
            severity: "warning".to_string(),
            message: "the debug profile names no device: any device trusting its chain may \
                      install it"
                .to_string(),
        }),
        DeviceRestriction::Restricted if !debug => findings.push(Finding {
            id: "sign.profile.device.unexpected".to_string(),
            severity: "warning".to_string(),
            message: format!(
                "the {profile_type} profile names {} device(s), which a release profile \
                 normally does not",
                device.ids.len()
            ),
        }),
        _ => {}
    }
    let malformed = device.ids.iter().filter(|id| !is_udid(id)).count();
    if malformed > 0 {
        findings.push(Finding {
            id: "sign.profile.device.format".to_string(),
            severity: "warning".to_string(),
            message: format!(
                "{malformed} of {} device id(s) are not {UDID_LENGTH}-character hex UDIDs",
                device.ids.len()
            ),
        });
    }
    let apl = content
        .get("bundle-info")
        .and_then(|info| optional_string(info, "apl"));
    if apl.is_none() {
        findings.push(Finding {
            id: "sign.profile.apl.absent".to_string(),
            severity: "info".to_string(),
            message: "the profile declares no bundle-info.apl, so a package cross-check has \
                      nothing to compare against"
                .to_string(),
        });
    }
    findings
}

// ---------------------------------------------------------------------------------------
// Projections: the payload and the human summary the CLI prints
// ---------------------------------------------------------------------------------------

/// One `hvolt.sign.verify-profile/v1` payload: the input identity, the verdict, and every
/// fact the verifier and the embedded profile establish.
///
/// `valid` is always true here: a profile that does not verify is the `SIGN.*` contract
/// error, never a payload that says false, so a consumer never has to reconcile a payload
/// with an exit status.
pub(crate) fn payload(report: &ProfileVerifyReport) -> Value {
    json!({
        "schema": PROFILE_VERIFY_SCHEMA_V1,
        "input": {
            "path": reported_path(&report.path),
            "bytes": report.bytes,
            "sha256": &report.sha256,
        },
        "valid": true,
        "profile": {
            "type": &report.profile_type,
            "bundle_name": &report.bundle_name,
            "app_id": &report.app_id,
            "developer_id": &report.developer_id,
            "apl": &report.apl,
            "app_feature": &report.app_feature,
            "issuer": &report.issuer,
            "uuid": &report.uuid,
        },
        "validity": {
            "not_before": report.validity.not_before,
            "not_after": report.validity.not_after,
            "expired": report.validity.expired,
            "not_yet_valid": report.validity.not_yet_valid,
        },
        "device": {
            "restriction": report.device.restriction.as_str(),
            "id_type": &report.device.id_type,
            "ids": &report.device.ids,
        },
        "application_certificate": {
            "chain_count": report.application_certificate_count,
            "leaf": certificate_payload(&report.application_certificate),
        },
        "certificate_chain": {
            "count": report.chain.len() as u64,
            "algorithm": &report.algorithm,
            "certificates": report.chain.iter().map(certificate_payload).collect::<Vec<Value>>(),
        },
        "diagnostics": report.findings.iter().map(|finding| json!({
            "id": finding.id,
            "severity": finding.severity,
            "message": finding.message,
        })).collect::<Vec<Value>>(),
    })
}

/// One certificate as the payload states it.
fn certificate_payload(facts: &CertificateFacts) -> Value {
    json!({
        "subject": &facts.subject,
        "issuer": &facts.issuer,
        "common_name": &facts.common_name,
        "not_before": facts.not_before,
        "not_after": facts.not_after,
        "expired": facts.expired,
        "not_yet_valid": facts.not_yet_valid,
        "sha256": &facts.fingerprint_sha256,
    })
}

/// The human summary of one verified profile, in the same order the payload lists it.
pub(crate) fn summary(report: &ProfileVerifyReport) -> String {
    let mut lines = vec![
        format!(
            "✓ verified {} ({} bytes, sha256 {}, profile {})",
            reported_path(&report.path),
            report.bytes,
            report.sha256,
            report.profile_type
        ),
        format!(
            "bundle: {} (app-id {}, developer-id {})",
            report.bundle_name,
            report.app_id.as_deref().unwrap_or("not declared"),
            report.developer_id.as_deref().unwrap_or("not declared")
        ),
        format!(
            "validity: {} .. {} (valid)",
            rfc3339_utc(report.validity.not_before),
            rfc3339_utc(report.validity.not_after)
        ),
        format!("device restriction: {}", device_line(&report.device)),
        format!(
            "application certificate: {} (issuer {}, expires {})",
            report
                .application_certificate
                .common_name
                .as_deref()
                .unwrap_or(&report.application_certificate.subject),
            report.application_certificate.issuer,
            rfc3339_utc(report.application_certificate.not_after)
        ),
        format!(
            "signature: {} with {} certificate(s) in the chain",
            report.algorithm,
            report.chain.len()
        ),
    ];
    lines.extend(crate::sign::provision_verify::summary_lines(
        &report.provision,
    ));
    if report.findings.is_empty() {
        lines.push("diagnostics: none".to_string());
    } else {
        for finding in &report.findings {
            lines.push(format!(
                "diagnostics: [{}] {}: {}",
                finding.severity, finding.id, finding.message
            ));
        }
    }
    lines.join("\n")
}

/// The one-line device restriction the summary prints.
fn device_line(device: &DeviceFacts) -> String {
    match device.restriction {
        DeviceRestriction::Restricted => format!(
            "{} udid(s) named by the profile ({})",
            device.ids.len(),
            device.id_type.as_deref().unwrap_or("type not declared")
        ),
        DeviceRestriction::Unrestricted => {
            "none: any device trusting the chain may install it".to_string()
        }
    }
}

// ---------------------------------------------------------------------------------------
// Small shared helpers
// ---------------------------------------------------------------------------------------

/// A required non-empty string field, named as the caller spells it.
fn required_string(value: &Value, key: &str, label: &str) -> Result<String, ProfileFailure> {
    optional_string(value, key).ok_or_else(|| {
        ProfileFailure::new(
            ProfileFailureClass::Content,
            format!("the profile carries no {label}"),
        )
    })
}

/// A non-empty trimmed string field, or `None`.
fn optional_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// A JSON number read as Unix seconds.
fn json_i64(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
}

/// Whether `name` is a package name (bundleName) in the shape a profile may carry.
///
/// The rule is the documented one: 7..=128 characters, at least two dot-separated segments,
/// every segment non-empty and drawn from ASCII letters, digits and underscores, and the
/// whole name starting with a letter.
fn bundle_name_is_valid(name: &str) -> bool {
    if name.len() < 7 || name.len() > 128 {
        return false;
    }
    if !name.starts_with(|character: char| character.is_ascii_alphabetic()) {
        return false;
    }
    if !name.contains('.') {
        return false;
    }
    name.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
    })
}

/// Whether `id` has the shape of a HarmonyOS UDID.
fn is_udid(id: &str) -> bool {
    id.len() == UDID_LENGTH && id.chars().all(|character| character.is_ascii_hexdigit())
}

/// The path a payload shows: project-relative without a leading `./`.
fn reported_path(path: &Path) -> String {
    let shown = path.display().to_string();
    shown.strip_prefix("./").unwrap_or(&shown).to_string()
}

/// The first four bytes of an input as hex, for a message that says what was found instead.
fn hex_prefix(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<String>>()
        .join(" ")
}

/// The SHA-256 of `bytes`, lower-case hex.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Unix seconds since the epoch; a time before the epoch stays negative instead of wrapping.
fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

/// Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (UTC), for the messages a human reads.
fn rfc3339_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let mut rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = rest / 3_600;
    rest %= 3_600;
    let minute = rest / 60;
    let second = rest % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's `civil_from_days`: the UTC date of a day count since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

// ---------------------------------------------------------------------------------------
// Shape-gate sample
// ---------------------------------------------------------------------------------------

/// A synthetic `sign.verify-profile` payload for the skill shape gate, built through the same
/// producer a real run uses, so the sample cannot drift from the emitted JSON.
#[cfg(test)]
pub(crate) fn sample_payload() -> Value {
    let leaf = |subject: &str,
                issuer: &str,
                common_name: &str,
                not_before: i64,
                not_after: i64,
                sha256: &str| {
        CertificateFacts {
            subject: subject.to_string(),
            issuer: issuer.to_string(),
            common_name: Some(common_name.to_string()),
            not_before,
            not_after,
            expired: false,
            not_yet_valid: false,
            fingerprint_sha256: sha256.to_string(),
        }
    };
    payload(&ProfileVerifyReport {
        path: PathBuf::from("signing/debug/debug.p7b"),
        bytes: 4081,
        sha256: "33d32236608fa9a20c534621486825461366843746250968674a10e4b50a217c".to_string(),
        algorithm: "SHA256withECDSA".to_string(),
        chain: vec![
            leaf(
                "CN=HOS Profile Management Debug,OU=HOS AppGallery,O=Huawei,C=CN",
                "CN=Huawei CBG Software Signing Service CA,OU=Huawei CBG,O=Huawei,C=CN",
                "HOS Profile Management Debug",
                1_682_317_489,
                1_840_170_289,
                "55385dcecfec59ededb1d0e6a99e51ef6616437a2a5fbe8546a1b10ec37b629a",
            ),
            leaf(
                "CN=Huawei CBG Software Signing Service CA,OU=Huawei CBG,O=Huawei,C=CN",
                "CN=Huawei CBG Root CA G2,OU=Huawei CBG,O=Huawei,C=CN",
                "Huawei CBG Software Signing Service CA",
                1_584_361_959,
                2_215_513_959,
                "c57758ec30df54de35ead6f03609bc11d6e1ce33a6ddd049c8c6c25790968c28",
            ),
            leaf(
                "CN=Huawei CBG Root CA G2,OU=Huawei CBG,O=Huawei,C=CN",
                "CN=Huawei CBG Root CA G2,OU=Huawei CBG,O=Huawei,C=CN",
                "Huawei CBG Root CA G2",
                1_584_327_879,
                2_499_476_679,
                "df21a3c09f7954579305f85c64f80cad86f79853ee3a887c1dec95d218df3a37",
            ),
        ],
        profile_type: "debug".to_string(),
        bundle_name: "com.example.native_demo".to_string(),
        app_id: Some("6918749897224094858".to_string()),
        developer_id: Some("70086000195119114".to_string()),
        apl: Some("normal".to_string()),
        app_feature: Some("hos_normal_app".to_string()),
        issuer: Some("app_gallery".to_string()),
        uuid: Some("aac1c7b1-234b-4dea-b04f-78fbd507f1fa".to_string()),
        validity: ValidityFacts {
            not_before: 1_796_810_423,
            not_after: 1_828_346_423,
            expired: false,
            not_yet_valid: false,
        },
        device: DeviceFacts {
            ids: vec![
                "13CB1B5F8720BE6AD92E9E8CAA83DF81CFB8AF618717F8FA642084FBA05CC065".to_string(),
            ],
            id_type: Some("udid".to_string()),
            restriction: DeviceRestriction::Restricted,
        },
        application_certificate: leaf(
            "CN=Development,OU=1505842614711151425,O=Example,C=CN",
            "CN=Huawei CBG Developer Relations CA G2,OU=Huawei CBG,O=Huawei,C=CN",
            "Development",
            1_796_810_423,
            1_828_346_423,
            "36b574dade88338025659f63ea56ff061bceeac7352fb87b0312f6c4dcd12de5",
        ),
        application_certificate_count: 1,
        provision: crate::sign::provision_verify::ProvisionAssessment {
            anchor: Some(crate::sign::provision_verify::Anchor::HuaweiG2),
            build_type: Some("debug".to_string()),
            distribution_type: None,
            violations: Vec::new(),
        },
        findings: vec![Finding {
            id: "sign.cert.expiring".to_string(),
            severity: "warning".to_string(),
            message: "certificate #2 in the signing chain (Huawei CBG Root CA G2) expires \
                      2049-03-21T00:00:00Z"
                .to_string(),
        }],
    })
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use hapsigner::{ProfileSigner, SigningAlgorithm, SigningKey};

    /// A 64-character UDID, the shape a profile's device list carries.
    const UDID_A: &str = "13CB1B5F8720BE6AD92E9E8CAA83DF81CFB8AF618717F8FA642084FBA05CC065";
    const UDID_B: &str = "69C7505BE341BDA5948C3C0CB44ABCD530296054159EFE0BD16A16CD0129CC42";

    /// A throwaway signing identity: a self-signed certificate and its key, in PEM.
    struct TestIdentity {
        key_pem: String,
        cert_pem: String,
    }

    fn identity(name: &str) -> TestIdentity {
        let mut params = rcgen::CertificateParams::new(vec![name.to_owned()]).expect("params");
        params.distinguished_name = distinguished_name(name);
        let key_pair = rcgen::KeyPair::generate().expect("key pair");
        let certificate = params
            .self_signed(&key_pair)
            .expect("self-signed certificate");
        TestIdentity {
            key_pem: key_pair.serialize_pem(),
            cert_pem: certificate.pem(),
        }
    }

    /// A minimal distinguished name whose common name is `name`: the simple generator names
    /// every certificate "rcgen self signed cert", which would make the CN assertions moot.
    fn distinguished_name(name: &str) -> rcgen::DistinguishedName {
        let mut distinguished = rcgen::DistinguishedName::new();
        distinguished.push(rcgen::DnType::CommonName, name);
        distinguished
    }

    /// An identity whose certificate stopped being valid in 2021.
    fn expired_identity(name: &str) -> TestIdentity {
        let mut params = rcgen::CertificateParams::new(vec![name.to_owned()]).expect("params");
        params.distinguished_name = distinguished_name(name);
        params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        params.not_after = rcgen::date_time_ymd(2021, 1, 1);
        let key_pair = rcgen::KeyPair::generate().expect("key pair");
        let certificate = params
            .self_signed(&key_pair)
            .expect("self-signed certificate");
        TestIdentity {
            key_pem: key_pair.serialize_pem(),
            cert_pem: certificate.pem(),
        }
    }

    /// CMS-sign `content` the way `sign-profile` does.
    fn signed(content: &serde_json::Value, signer: &TestIdentity) -> Vec<u8> {
        let key = SigningKey::from_pem(&signer.key_pem, &signer.cert_pem).expect("signing key");
        ProfileSigner::new(key, SigningAlgorithm::EcdsaSha256)
            .sign(content.to_string().as_bytes())
            .expect("sign test profile")
    }

    /// A debug profile shaped like the official one: device-bound, with a development
    /// certificate.
    fn debug_profile() -> serde_json::Value {
        let application = identity("hvolt profile application");
        serde_json::json!({
            "version-name": "2.0.0",
            "version-code": 2,
            "uuid": "0f0e0d0c-0b0a-0908-0706-050403020100",
            "validity": { "not-before": 1_700_000_000_i64, "not-after": 2_000_000_000_i64 },
            "type": "debug",
            "bundle-info": {
                "developer-id": "70086000195119114",
                "development-certificate": application.cert_pem,
                "bundle-name": "com.example.hvolt.verify",
                "apl": "normal",
                "app-feature": "hos_normal_app",
                "app-identifier": "6918749897224094858",
            },
            "debug-info": { "device-ids": [UDID_A], "device-id-type": "udid" },
            "acls": { "allowed-acls": [] },
            "issuer": "app_gallery",
        })
    }

    /// A release profile: distribution certificate, no device restriction.
    fn release_profile() -> serde_json::Value {
        let application = identity("hvolt profile distribution");
        let mut content = debug_profile();
        content["type"] = serde_json::json!("release");
        let bundle_info = content["bundle-info"].as_object_mut().expect("bundle-info");
        let _ = bundle_info.remove("development-certificate");
        bundle_info.insert(
            "distribution-certificate".to_string(),
            serde_json::json!(application.cert_pem),
        );
        let _ = content
            .as_object_mut()
            .expect("profile")
            .remove("debug-info");
        content
    }

    /// Verify one profile, or panic with the failure's own words.
    fn verified(content: &serde_json::Value) -> ProfileVerifyReport {
        let signer = identity("hvolt profile signer");
        let bytes = signed(content, &signer);
        verify_profile_bytes(Path::new("profile.p7b"), &bytes)
            .unwrap_or_else(|failure| panic!("expected a verified profile, got {failure}"))
    }

    /// Verify one profile that must fail, and return the failure.
    fn refused(content: &serde_json::Value) -> ProfileFailure {
        let signer = identity("hvolt profile signer");
        let bytes = signed(content, &signer);
        verify_profile_bytes(Path::new("profile.p7b"), &bytes)
            .expect_err("expected a verification failure")
    }

    #[test]
    fn a_debug_profile_reports_its_bundle_chain_and_device_restriction() {
        let report = verified(&debug_profile());

        assert!(report.bytes > 0);
        assert_eq!(report.sha256.len(), 64);
        assert_eq!(report.algorithm, "SHA256withECDSA");
        assert_eq!(report.profile_type, "debug");
        assert_eq!(report.bundle_name, "com.example.hvolt.verify");
        assert_eq!(report.app_id.as_deref(), Some("6918749897224094858"));
        assert_eq!(report.developer_id.as_deref(), Some("70086000195119114"));
        assert_eq!(report.apl.as_deref(), Some("normal"));
        assert_eq!(report.app_feature.as_deref(), Some("hos_normal_app"));
        assert_eq!(report.issuer.as_deref(), Some("app_gallery"));
        assert_eq!(
            report.uuid.as_deref(),
            Some("0f0e0d0c-0b0a-0908-0706-050403020100")
        );
        assert_eq!(report.chain.len(), 1);
        assert_eq!(
            report.chain[0].common_name.as_deref(),
            Some("hvolt profile signer")
        );
        assert!(!report.chain[0].expired);
        assert!(!report.chain[0].not_yet_valid);
        assert_eq!(report.chain[0].fingerprint_sha256.len(), 64);
        assert!(!report.validity.expired);
        assert!(!report.validity.not_yet_valid);
        assert_eq!(report.device.restriction, DeviceRestriction::Restricted);
        assert_eq!(report.device.id_type.as_deref(), Some("udid"));
        assert_eq!(report.device.ids, vec![UDID_A.to_string()]);
        assert_eq!(
            report.application_certificate.common_name.as_deref(),
            Some("hvolt profile application")
        );
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn a_release_profile_names_the_distribution_certificate_and_stays_unrestricted() {
        let report = verified(&release_profile());

        assert_eq!(report.profile_type, "release");
        assert_eq!(report.device.restriction, DeviceRestriction::Unrestricted);
        assert!(report.device.ids.is_empty());
        assert_eq!(
            report.application_certificate.common_name.as_deref(),
            Some("hvolt profile distribution")
        );
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn a_debug_profile_without_a_device_list_is_reported_as_unrestricted() {
        let mut content = debug_profile();
        let _ = content
            .as_object_mut()
            .expect("profile")
            .remove("debug-info");
        let report = verified(&content);

        assert_eq!(report.device.restriction, DeviceRestriction::Unrestricted);
        let ids: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.id.as_str())
            .collect();
        assert_eq!(ids, ["sign.profile.device.unrestricted"]);
    }

    #[test]
    fn a_release_profile_that_names_devices_is_reported_but_still_verified() {
        let mut content = release_profile();
        content["debug-info"] =
            serde_json::json!({ "device-ids": [UDID_A, UDID_B], "device-id-type": "udid" });
        let report = verified(&content);

        assert_eq!(report.device.restriction, DeviceRestriction::Restricted);
        let ids: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.id.as_str())
            .collect();
        assert_eq!(ids, ["sign.profile.device.unexpected"]);
    }

    #[test]
    fn a_device_id_that_is_not_a_udid_is_reported_as_a_finding() {
        let mut content = debug_profile();
        content["debug-info"] =
            serde_json::json!({ "device-ids": ["not-a-udid"], "device-id-type": "udid" });
        let report = verified(&content);

        let ids: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.id.as_str())
            .collect();
        assert_eq!(ids, ["sign.profile.device.format"]);
        assert!(report.findings[0].message.contains("not 64-character"));
    }

    #[test]
    fn a_profile_without_an_apl_is_reported_as_a_finding() {
        let mut content = debug_profile();
        let _ = content["bundle-info"]
            .as_object_mut()
            .expect("bundle-info")
            .remove("apl");
        let report = verified(&content);

        assert_eq!(report.apl, None);
        let ids: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.id.as_str())
            .collect();
        assert_eq!(ids, ["sign.profile.apl.absent"]);
    }

    #[test]
    fn a_tampered_signature_byte_is_a_verify_failure() {
        let signer = identity("hvolt profile signer");
        let mut bytes = signed(&debug_profile(), &signer);
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;

        let failure = verify_profile_bytes(Path::new("tampered.p7b"), &bytes)
            .expect_err("a flipped signature byte must not verify");
        assert_eq!(failure.class(), ProfileFailureClass::Signature);
        assert_eq!(failure.class().code(), "SIGN.VERIFY");
        assert!(failure.message().contains("CMS signature"), "{failure}");
    }

    #[test]
    fn a_tampered_content_byte_is_a_verify_failure() {
        let signer = identity("hvolt profile signer");
        let mut bytes = signed(&debug_profile(), &signer);
        let needle = b"hos_normal_app";
        let position = bytes
            .windows(needle.len())
            .position(|window| window == needle)
            .expect("the signed content carries the probe string");
        bytes[position] ^= 0x20;

        let failure = verify_profile_bytes(Path::new("tampered.p7b"), &bytes)
            .expect_err("a changed content byte must not verify");
        assert_eq!(failure.class(), ProfileFailureClass::Signature);
        assert_eq!(failure.class().code(), "SIGN.VERIFY");
    }

    #[test]
    fn an_unsigned_json_template_is_an_input_failure() {
        let template = debug_profile().to_string();
        let failure = verify_profile_bytes(Path::new("profile.json"), template.as_bytes())
            .expect_err("an unsigned template carries no signature");
        assert_eq!(failure.class(), ProfileFailureClass::Input);
        assert_eq!(failure.class().code(), "SIGN.INPUT");
        assert!(
            failure
                .message()
                .contains("not a CMS-signed provisioning profile"),
            "{failure}"
        );
    }

    #[test]
    fn random_bytes_are_an_input_failure() {
        let failure = verify_profile_bytes(Path::new("profile.p7b"), b"hello, not a profile")
            .expect_err("random bytes carry no signature");
        assert_eq!(failure.class(), ProfileFailureClass::Input);
        assert!(
            failure.message().contains("leading bytes 68 65 6c 6c"),
            "{failure}"
        );
    }

    #[test]
    fn an_empty_input_is_an_input_failure() {
        let failure = verify_profile_bytes(Path::new("empty.p7b"), b"").expect_err("empty input");
        assert_eq!(failure.class(), ProfileFailureClass::Input);
        assert!(failure.message().contains("empty"), "{failure}");
    }

    #[test]
    fn a_missing_file_is_an_input_failure() {
        let failure = verify_profile_path(Path::new("absent-sig03-profile.p7b"))
            .expect_err("a missing file cannot be verified");
        assert_eq!(failure.class(), ProfileFailureClass::Input);
        assert_eq!(failure.class().code(), "SIGN.INPUT");
        assert!(failure.message().contains("cannot read"), "{failure}");
    }

    #[test]
    fn a_profile_without_a_bundle_name_is_a_content_failure() {
        let mut content = debug_profile();
        let _ = content["bundle-info"]
            .as_object_mut()
            .expect("bundle-info")
            .remove("bundle-name");
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert_eq!(failure.class().code(), "SIGN.PROFILE");
        assert!(failure.message().contains("bundle-name"), "{failure}");
    }

    #[test]
    fn a_bundle_name_that_is_not_a_package_name_is_a_content_failure() {
        for name in ["nodot", "1com.example", "com..example", "com.exa mple"] {
            let mut content = debug_profile();
            content["bundle-info"]["bundle-name"] = serde_json::json!(name);
            let failure = refused(&content);
            assert_eq!(failure.class(), ProfileFailureClass::Content, "{name}");
            assert!(failure.message().contains(name), "{name}: {failure}");
        }
    }

    #[test]
    fn an_unsupported_profile_type_is_a_content_failure() {
        let mut content = debug_profile();
        content["type"] = serde_json::json!("enterprise");
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(failure.message().contains("enterprise"), "{failure}");
    }

    #[test]
    fn an_expired_validity_window_is_a_content_failure() {
        let mut content = debug_profile();
        content["validity"] =
            serde_json::json!({ "not-before": 1_000_000_000_i64, "not-after": 1_100_000_000_i64 });
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(
            failure.message().contains("expired at 2004-11-09"),
            "{failure}"
        );
    }

    #[test]
    fn a_future_validity_window_is_a_content_failure() {
        let mut content = debug_profile();
        content["validity"] =
            serde_json::json!({ "not-before": 4_000_000_000_i64, "not-after": 4_100_000_000_i64 });
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(failure.message().contains("not valid before"), "{failure}");
    }

    #[test]
    fn an_empty_validity_window_is_a_content_failure() {
        let mut content = debug_profile();
        content["validity"] =
            serde_json::json!({ "not-before": 1_800_000_000_i64, "not-after": 1_700_000_000_i64 });
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(failure.message().contains("empty"), "{failure}");
    }

    #[test]
    fn device_ids_without_a_device_id_type_are_a_content_failure() {
        let mut content = debug_profile();
        content["debug-info"] = serde_json::json!({ "device-ids": [UDID_A] });
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(failure.message().contains("device-id-type"), "{failure}");
    }

    #[test]
    fn a_device_id_type_without_ids_is_a_content_failure() {
        let mut content = debug_profile();
        content["debug-info"] = serde_json::json!({ "device-ids": [], "device-id-type": "udid" });
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(
            failure.message().contains("lists no device ids"),
            "{failure}"
        );
    }

    #[test]
    fn a_device_id_type_that_is_not_udid_is_a_content_failure() {
        let mut content = debug_profile();
        content["debug-info"] =
            serde_json::json!({ "device-ids": [UDID_A], "device-id-type": "sn" });
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(failure.message().contains("`sn`"), "{failure}");
    }

    #[test]
    fn a_debug_profile_without_the_development_certificate_is_a_content_failure() {
        let mut content = debug_profile();
        let _ = content["bundle-info"]
            .as_object_mut()
            .expect("bundle-info")
            .remove("development-certificate");
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(
            failure.message().contains("development-certificate"),
            "{failure}"
        );
    }

    #[test]
    fn a_release_profile_without_the_distribution_certificate_is_a_content_failure() {
        let mut content = release_profile();
        let _ = content["bundle-info"]
            .as_object_mut()
            .expect("bundle-info")
            .remove("distribution-certificate");
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Content);
        assert!(
            failure.message().contains("distribution-certificate"),
            "{failure}"
        );
    }

    /// A root CA and a leaf it signed, in the order a profile may write them.
    fn signed_chain(root_first: bool) -> (String, String) {
        let root_key = rcgen::KeyPair::generate().expect("root key");
        let mut root_params = rcgen::CertificateParams::new(vec!["hvolt chain root".to_owned()])
            .expect("root params");
        root_params.distinguished_name = distinguished_name("hvolt chain root");
        root_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let root_certificate = root_params
            .self_signed(&root_key)
            .expect("root certificate");

        let leaf_key = rcgen::KeyPair::generate().expect("leaf key");
        let mut leaf_params = rcgen::CertificateParams::new(vec!["hvolt chain leaf".to_owned()])
            .expect("leaf params");
        leaf_params.distinguished_name = distinguished_name("hvolt chain leaf");
        let issuer = rcgen::Issuer::from_params(&root_params, &root_key);
        let leaf_certificate = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf certificate");

        let (first, second) = if root_first {
            (root_certificate.pem(), leaf_certificate.pem())
        } else {
            (leaf_certificate.pem(), root_certificate.pem())
        };
        (format!("{first}{second}"), "hvolt chain leaf".to_string())
    }

    #[test]
    fn the_leaf_of_a_chain_is_found_by_relation_not_by_position() {
        for root_first in [true, false] {
            let (chain, leaf) = signed_chain(root_first);
            let mut content = debug_profile();
            content["bundle-info"]["development-certificate"] = serde_json::json!(chain);
            let report = verified(&content);
            assert_eq!(report.application_certificate_count, 2);
            assert_eq!(
                report.application_certificate.common_name.as_deref(),
                Some(leaf.as_str()),
                "root_first={root_first}"
            );
        }
    }

    #[test]
    fn an_application_certificate_chain_reports_its_leaf_and_length() {
        let leaf = identity("hvolt chain leaf");
        let intermediate = identity("hvolt chain intermediate");
        let root = identity("hvolt chain root");
        let chain = format!(
            "{}{}{}",
            leaf.cert_pem, intermediate.cert_pem, root.cert_pem
        );
        let mut content = debug_profile();
        content["bundle-info"]["development-certificate"] = serde_json::json!(chain);
        let report = verified(&content);

        assert_eq!(report.application_certificate_count, 3);
        assert_eq!(
            report.application_certificate.common_name.as_deref(),
            Some("hvolt chain leaf")
        );
    }

    #[test]
    fn an_application_certificate_that_does_not_parse_is_a_certificate_failure() {
        let mut content = debug_profile();
        content["bundle-info"]["development-certificate"] = serde_json::json!("not a certificate");
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Certificate);
        assert_eq!(failure.class().code(), "SIGN.CERT");
        assert!(
            failure.message().contains("readable certificate"),
            "{failure}"
        );
    }

    #[test]
    fn an_expired_application_certificate_is_a_certificate_failure() {
        let mut content = debug_profile();
        let expired = expired_identity("hvolt expired application");
        content["bundle-info"]["development-certificate"] = serde_json::json!(expired.cert_pem);
        let failure = refused(&content);

        assert_eq!(failure.class(), ProfileFailureClass::Certificate);
        assert!(
            failure.message().contains("expired at 2021-01-01"),
            "{failure}"
        );
    }

    #[test]
    fn a_signing_chain_that_is_already_expired_is_a_certificate_failure() {
        let signer = expired_identity("hvolt expired signer");
        let bytes = signed(&debug_profile(), &signer);
        let failure = verify_profile_bytes(Path::new("profile.p7b"), &bytes)
            .expect_err("an expired signing chain must not verify");

        assert_eq!(failure.class(), ProfileFailureClass::Certificate);
        assert_eq!(failure.class().code(), "SIGN.CERT");
        assert!(failure.message().contains("expired"), "{failure}");
    }

    #[test]
    fn the_payload_states_the_same_facts_as_the_report() {
        let report = verified(&debug_profile());
        let payload = payload(&report);

        assert_eq!(payload["schema"], PROFILE_VERIFY_SCHEMA_V1);
        assert_eq!(payload["valid"], true);
        assert_eq!(payload["input"]["bytes"], report.bytes);
        assert_eq!(payload["input"]["sha256"], report.sha256);
        assert_eq!(
            payload["profile"]["bundle_name"],
            "com.example.hvolt.verify"
        );
        assert_eq!(payload["profile"]["type"], "debug");
        assert_eq!(payload["device"]["restriction"], "restricted");
        assert_eq!(payload["device"]["ids"][0], UDID_A);
        assert_eq!(payload["certificate_chain"]["count"], 1);
        assert_eq!(payload["certificate_chain"]["algorithm"], "SHA256withECDSA");
        assert_eq!(
            payload["certificate_chain"]["certificates"][0]["common_name"],
            "hvolt profile signer"
        );
        assert_eq!(
            payload["application_certificate"]["leaf"]["common_name"],
            "hvolt profile application"
        );
        assert_eq!(payload["application_certificate"]["chain_count"], 1);
        assert_eq!(
            payload["diagnostics"]
                .as_array()
                .expect("diagnostics")
                .len(),
            0
        );
    }

    #[test]
    fn the_summary_names_the_verdict_and_the_profile_facts() {
        let report = verified(&debug_profile());
        let summary = summary(&report);

        assert!(summary.starts_with("✓ verified profile.p7b"), "{summary}");
        assert!(
            summary.contains("bundle: com.example.hvolt.verify"),
            "{summary}"
        );
        assert!(
            summary.contains("validity: 2023-11-14T22:13:20Z"),
            "{summary}"
        );
        assert!(
            summary.contains("device restriction: 1 udid(s)"),
            "{summary}"
        );
        assert!(
            summary.contains("signature: SHA256withECDSA with 1"),
            "{summary}"
        );
        assert!(summary.contains("diagnostics: none"), "{summary}");
    }

    #[test]
    fn the_cms_shape_probe_tells_profiles_apart_from_other_bytes() {
        let signer = identity("hvolt profile signer");
        let bytes = signed(&debug_profile(), &signer);

        assert!(is_cms_signed_data(&bytes));
        assert!(!is_cms_signed_data(b""));
        assert!(!is_cms_signed_data(b"{\"type\":\"debug\"}"));
        assert!(!is_cms_signed_data(b"\x30\x80not a signed data"));
    }

    #[test]
    fn the_bundle_name_grammar_covers_the_official_shapes() {
        for valid in [
            "com.example.app",
            "com.Example_1.app",
            "com.example.hvolt.verify",
            "com.Example_1.app",
        ] {
            assert!(bundle_name_is_valid(valid), "{valid} must be valid");
        }
        for invalid in [
            "",
            "nodot",
            "1com.example",
            "com..app",
            ".com.example",
            "com.example.",
            "com.exa-mple",
            "com.exa mple",
        ] {
            assert!(!bundle_name_is_valid(invalid), "{invalid} must be invalid");
        }
        for too_short in ["a.b", "com.ab"] {
            assert!(
                !bundle_name_is_valid(too_short),
                "{too_short} is shorter than the 7-character minimum"
            );
        }
    }

    #[test]
    fn rfc3339_formats_unix_seconds_in_utc() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(rfc3339_utc(2_000_000_000), "2033-05-18T03:33:20Z");
    }

    #[test]
    fn the_device_restriction_follows_the_declared_list_and_type() {
        let restricted = device_facts(
            &serde_json::json!({ "debug-info": { "device-ids": [UDID_A], "device-id-type": "udid" } }),
        )
        .expect("restricted device facts");
        assert_eq!(restricted.restriction, DeviceRestriction::Restricted);
        assert_eq!(restricted.ids, vec![UDID_A.to_string()]);

        let unrestricted = device_facts(&serde_json::json!({})).expect("unrestricted device facts");
        assert_eq!(unrestricted.restriction, DeviceRestriction::Unrestricted);

        let contradictory =
            device_facts(&serde_json::json!({ "debug-info": { "device-ids": [UDID_A] } }))
                .expect_err("a list without a type contradicts itself");
        assert_eq!(contradictory.class(), ProfileFailureClass::Content);
    }

    #[test]
    fn the_validity_window_is_judged_against_the_run_time() {
        let valid = validity_facts(
            &serde_json::json!({ "validity": { "not-before": 1_700_000_000_i64, "not-after": 2_000_000_000_i64 } }),
            1_800_000_000,
        )
        .expect("a window around the run time");
        assert!(!valid.expired && !valid.not_yet_valid);

        let expired = validity_facts(
            &serde_json::json!({ "validity": { "not-before": 1_000_000_000_i64, "not-after": 1_100_000_000_i64 } }),
            1_800_000_000,
        )
        .expect_err("an expired window");
        assert!(expired.message().contains("expired at 2004-11-09"));

        let future = validity_facts(
            &serde_json::json!({ "validity": { "not-before": 4_000_000_000_i64, "not-after": 4_100_000_000_i64 } }),
            1_800_000_000,
        )
        .expect_err("a window that starts in the future");
        assert!(future.message().contains("not valid before"));
    }

    /// The SIG-03 evidence set: the verified, tampered, expired, contractless and unsigned
    /// forms, written where `HVOLT_SIG03_PROFILE_FIXTURE_DIR` points. Env-gated so an
    /// ordinary `cargo test --lib` run writes nothing; the evidence runs the built binary on
    /// these files.
    #[test]
    fn sig03_profile_fixture_set() {
        let Some(directory) =
            std::env::var_os("HVOLT_SIG03_PROFILE_FIXTURE_DIR").map(PathBuf::from)
        else {
            return;
        };
        std::fs::create_dir_all(&directory).expect("fixture directory");
        let signer = identity("hvolt profile signer");

        let good = signed(&debug_profile(), &signer);
        std::fs::write(directory.join("valid.p7b"), &good).expect("write valid profile");

        let mut tampered = good.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        std::fs::write(directory.join("tampered.p7b"), &tampered).expect("write tampered profile");

        let mut expired = debug_profile();
        expired["validity"] =
            serde_json::json!({ "not-before": 1_000_000_000_i64, "not-after": 1_100_000_000_i64 });
        std::fs::write(directory.join("expired.p7b"), signed(&expired, &signer))
            .expect("write expired profile");

        let mut no_bundle = debug_profile();
        let _ = no_bundle["bundle-info"]
            .as_object_mut()
            .expect("bundle-info")
            .remove("bundle-name");
        std::fs::write(
            directory.join("no-bundle-name.p7b"),
            signed(&no_bundle, &signer),
        )
        .expect("write profile without a bundle name");

        std::fs::write(directory.join("unsigned.json"), debug_profile().to_string())
            .expect("write unsigned profile template");

        let report = verify_profile_bytes(&directory.join("valid.p7b"), &good)
            .expect("the valid fixture verifies");
        assert_eq!(report.bundle_name, "com.example.hvolt.verify");
        assert_eq!(
            verify_profile_path(&directory.join("tampered.p7b"))
                .expect_err("the tampered fixture must fail")
                .class(),
            ProfileFailureClass::Signature
        );
        assert_eq!(
            verify_profile_path(&directory.join("expired.p7b"))
                .expect_err("the expired fixture must fail")
                .class(),
            ProfileFailureClass::Content
        );
        assert_eq!(
            verify_profile_path(&directory.join("no-bundle-name.p7b"))
                .expect_err("the contractless fixture must fail")
                .class(),
            ProfileFailureClass::Content
        );
    }
}
