//! SIG-02: the explicit `keyUsage` / `extendedKeyUsage` check a signing path performs.
//!
//! `hapsigner`'s chain verification proves three things: every signature on the chain holds,
//! every issuer is the next certificate's subject, and the whole chain was inside its validity
//! window when it was used. It does **not** answer the question a signing identity has to answer
//! before it may produce a signature: *is this certificate allowed to sign code at all?*
//!
//! That question lives in two X.509 extensions:
//!
//! * `extendedKeyUsage` (RFC 5280 §4.2.1.12) — when present it must name `codeSignature`
//!   (`1.3.6.1.5.5.7.3.3`). A certificate issued for `serverAuthentication` is a TLS identity and
//!   must not sign an application package.
//! * `keyUsage` (RFC 5280 §4.2.1.3) — when present it must set the `digitalSignature` bit, or the
//!   certificate states that its key is not to be used for signatures at all.
//!
//! Both extensions are optional in the wire format, and the real material proves the two
//! distinguishable cases: the AGC identity carries `Code Signing` and `Digital Signature`, while
//! the OpenHarmony public test chain carries `Digital Signature` and no `extendedKeyUsage` at
//! all. So the rule is *contradiction fails, silence is reported*:
//!
//! * an extension that is present and excludes code signing is a hard violation — the signing
//!   path refuses before a byte is touched;
//! * an extension that is absent is a finding — accepted, and said out loud, because "the
//!   certificate does not say" is not the same as "the certificate allows".
//!
//! `CA=true` on a leaf is the third check: a CA certificate signs certificates, not packages.

use std::fmt::Write as _;
use std::path::Path;

use crate::sign::cert_facts::{self, CertFacts};

/// What the identity is about to sign. Both read the same two extensions; the profile half
/// additionally reminds the caller that the profile certificate is a different key from the
/// application certificate, which is why a chain that signs a profile is judged on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// An application package or a local ELF image (`sign-app` / `-mode localSign`).
    CodeSigning,
    /// A provisioning profile (`sign-profile` / `-mode localSign`).
    ProfileSigning,
}

impl Purpose {
    /// The word a message uses for what is being signed.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Purpose::CodeSigning => "the application package",
            Purpose::ProfileSigning => "the provisioning profile",
        }
    }
}

/// One observation a policy run reports beside its verdict. Never changes an exit status by
/// itself: a verifier projects these into its findings, a signer prints them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PolicyFinding {
    /// A stable id (`sign.cert.purpose.absent`), or the violation code for a projected
    /// violation.
    pub(crate) code: &'static str,
    /// `warning` / `info`, the vocabulary the verify payloads already use.
    pub(crate) severity: &'static str,
    pub(crate) message: String,
}

/// A hard violation: the materials cannot be used for this purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PolicyViolation {
    /// The stable code a caller can match on (`sign.cert.purpose`, ...).
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

impl std::fmt::Display for PolicyViolation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

/// The result of a policy run that found nothing contradicting the purpose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChainPolicy {
    pub(crate) purpose: Purpose,
    /// Index of the certificate that signs, in the caller's order.
    pub(crate) leaf_index: usize,
    /// The facts of every certificate, in the caller's order.
    pub(crate) certificates: Vec<CertFacts>,
    /// Observations that do not contradict the purpose.
    pub(crate) findings: Vec<PolicyFinding>,
}

impl ChainPolicy {
    /// The certificate that signs, by the chain relation.
    pub(crate) fn leaf(&self) -> &CertFacts {
        &self.certificates[self.leaf_index]
    }

    /// One line per certificate, leaf first: what the signing identity is.
    pub(crate) fn identity_lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "signing certificate: {}",
            self.leaf().identity_line()
        )];
        lines.extend(
            self.certificates
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != self.leaf_index)
                .map(|(_, certificate)| {
                    format!("chain certificate: {}", certificate.identity_line())
                }),
        );
        lines
    }
}

/// Check a DER certificate chain against the purpose it is about to serve.
///
/// `ders` is the chain in the file's own order; the leaf is located by the chain relation, so a
/// root-first `.cer` (AGC/DevEco) and a leaf-first `.pem` (hvolt's signer) are judged the same.
pub(crate) fn check_chain(
    ders: &[Vec<u8>],
    purpose: Purpose,
    now: i64,
) -> Result<ChainPolicy, PolicyViolation> {
    if ders.is_empty() {
        return Err(violation(
            "sign.cert.empty",
            format!(
                "{}: the certificate chain is empty, so there is no identity to sign with",
                purpose.label()
            ),
        ));
    }
    let certificates = cert_facts::facts_from_chain(ders, now).map_err(|message| {
        violation(
            "sign.cert.unreadable",
            format!("{}: {message}", purpose.label()),
        )
    })?;
    check_facts(&certificates, purpose)
}

/// The same check over certificates that were already parsed.
///
/// The material inspector parses once and then asks the policy about the facts it already
/// holds; a second parse would be a second answer waiting to disagree.
pub(crate) fn check_facts(
    certificates: &[CertFacts],
    purpose: Purpose,
) -> Result<ChainPolicy, PolicyViolation> {
    if certificates.is_empty() {
        return Err(violation(
            "sign.cert.empty",
            format!(
                "{}: the certificate chain is empty, so there is no identity to sign with",
                purpose.label()
            ),
        ));
    }
    let certificates = certificates.to_vec();
    let leaf_index = cert_facts::leaf_index(&certificates);
    let mut findings = Vec::new();

    for (index, certificate) in certificates.iter().enumerate() {
        let name = certificate
            .common_name
            .as_deref()
            .unwrap_or(&certificate.subject);
        if certificate.expired {
            return Err(violation(
                "sign.cert.expired",
                format!(
                    "{}: certificate #{index} ({name}) expired, so it cannot sign",
                    purpose.label()
                ),
            ));
        }
        if certificate.not_yet_valid {
            return Err(violation(
                "sign.cert.not-yet-valid",
                format!(
                    "{}: certificate #{index} ({name}) is not valid yet, so it cannot sign",
                    purpose.label()
                ),
            ));
        }
    }

    let leaf = &certificates[leaf_index];
    let leaf_name = leaf.common_name.as_deref().unwrap_or(&leaf.subject);

    // A CA certificate signs certificates; it must never be the key that signs a package.
    if leaf.is_ca() == Some(true) {
        return Err(violation(
            "sign.cert.is-ca",
            format!(
                "{}: the signing certificate {leaf_name} is a CA certificate (basicConstraints \
                 CA:TRUE), and a CA signs certificates, not packages or profiles",
                purpose.label()
            ),
        ));
    }

    // extendedKeyUsage: a present purpose must include code signing.
    match leaf.allows_code_signing() {
        Some(false) => {
            let declared = leaf
                .ext_key_usage
                .as_ref()
                .map(|purposes| purposes.join(", "))
                .unwrap_or_default();
            return Err(violation(
                "sign.cert.purpose",
                format!(
                    "{}: the signing certificate {leaf_name} declares extendedKeyUsage {declared}, \
                     which does not allow signing code; the certificate must name codeSignature \
                     ({})",
                    purpose.label(),
                    cert_facts::EXT_KEY_USAGE_CODE_SIGNING
                ),
            ));
        }
        Some(true) => {}
        None => findings.push(PolicyFinding {
            code: "sign.cert.purpose.absent",
            severity: "warning",
            message: format!(
                "the signing certificate {leaf_name} declares no extendedKeyUsage: accepted, as \
                 the OpenHarmony public test chain does, but a purpose-restricted certificate \
                 must name codeSignature"
            ),
        }),
    }

    // keyUsage: a present usage must include the digitalSignature bit.
    match leaf.allows_digital_signature() {
        Some(false) => {
            let declared = leaf
                .key_usage
                .map(|usage| usage.names().join(", "))
                .unwrap_or_default();
            return Err(violation(
                "sign.cert.usage",
                format!(
                    "{}: the signing certificate {leaf_name} declares keyUsage {declared}, which \
                     does not include digitalSignature; the key is not allowed to sign",
                    purpose.label()
                ),
            ));
        }
        Some(true) => {}
        None => findings.push(PolicyFinding {
            code: "sign.cert.usage.absent",
            severity: "info",
            message: format!(
                "the signing certificate {leaf_name} declares no keyUsage, so nothing restricts \
                 its key to signatures"
            ),
        }),
    }

    // Issuers: a certificate that issues must say it is a CA and, when it states key usage,
    // that it may sign certificates.
    for (index, certificate) in certificates.iter().enumerate() {
        if index == leaf_index {
            continue;
        }
        let name = certificate
            .common_name
            .as_deref()
            .unwrap_or(&certificate.subject);
        if certificate.is_ca() == Some(false) {
            return Err(violation(
                "sign.cert.issuer-not-ca",
                format!(
                    "{}: certificate #{index} ({name}) issues the next certificate in the chain but \
                     declares basicConstraints CA:FALSE",
                    purpose.label()
                ),
            ));
        }
        match certificate.key_usage {
            Some(usage) if !usage.key_cert_sign => {
                return Err(violation(
                    "sign.cert.issuer-usage",
                    format!(
                        "{}: certificate #{index} ({name}) issues the next certificate in the chain \
                         but its keyUsage ({}) omits certificateSignature",
                        purpose.label(),
                        usage.names().join(", ")
                    ),
                ));
            }
            None => findings.push(PolicyFinding {
                code: "sign.cert.issuer-silent",
                severity: "info",
                message: format!(
                    "certificate #{index} ({name}) issues the next certificate in the chain but \
                     declares no keyUsage, so its certificate-signing use is not stated"
                ),
            }),
            Some(_) => {}
        }
        if certificate.basic_constraints.is_none() {
            findings.push(PolicyFinding {
                code: "sign.cert.issuer-silent",
                severity: "info",
                message: format!(
                    "certificate #{index} ({name}) issues the next certificate in the chain but \
                     declares no basicConstraints, so its CA role is not stated"
                ),
            });
        }
    }

    Ok(ChainPolicy {
        purpose,
        leaf_index,
        certificates,
        findings,
    })
}

/// The chain's purpose contradiction, when it has one, as a finding the verify payloads carry.
///
/// The verify paths report what a signature carries; they do not refuse an input because an
/// extension contradicts its purpose (the signature is still mathematically valid), and they do
/// not repeat what the signing path refuses on: a signature that verifies is a signature that
/// verifies. What they add is the one observation the cryptographic check cannot make — a
/// certificate that was issued for another purpose signed this artifact. Absence of a purpose is
/// not reported here: "the certificate does not say" is a signing-time note, not a verify
/// finding, and the OpenHarmony public test chain would otherwise be reported on every verify.
pub(crate) fn contradiction(ders: &[Vec<u8>], now: i64) -> Option<PolicyFinding> {
    /// Codes that mean "the extensions contradict the purpose", as opposed to a date or shape
    /// failure the verify path already reports in its own words.
    const CONTRADICTIONS: &[&str] = &[
        "sign.cert.purpose",
        "sign.cert.usage",
        "sign.cert.is-ca",
        "sign.cert.issuer-not-ca",
        "sign.cert.issuer-usage",
    ];
    match check_chain(ders, Purpose::CodeSigning, now) {
        Ok(_) => None,
        Err(violation) if CONTRADICTIONS.contains(&violation.code) => Some(PolicyFinding {
            code: violation.code,
            severity: "warning",
            message: violation.message,
        }),
        Err(_) => None,
    }
}

/// Announce the identity a certificate file names, for a command that reports what it signs
/// with before it signs (SIG-01).
///
/// A file that cannot be read or parsed is reported, never fatal: the signer that follows states
/// the same problem with its own context and its own code, and a duplicate panic here would say
/// less.
pub(crate) fn describe_certificate_file(
    path: &Path,
    purpose: Purpose,
) -> (Vec<String>, Vec<String>) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                Vec::new(),
                vec![format!(
                    "certificate facts: cannot read {}: {error}",
                    path.display()
                )],
            )
        }
    };
    let chain = match cert_facts::chain_from_bytes(&bytes) {
        Ok(chain) => chain,
        Err(message) => {
            return (
                Vec::new(),
                vec![format!("certificate facts: {}: {message}", path.display())],
            )
        }
    };
    match check_chain(&chain, purpose, cert_facts::now_seconds()) {
        Ok(policy) => (policy.identity_lines(), summary_lines(&policy.findings)),
        Err(violation) => (
            Vec::new(),
            vec![format!(
                "certificate policy: [error] {}: {}",
                violation.code, violation.message
            )],
        ),
    }
}

/// One human line per policy finding, prefixed the way the summaries print them.
pub(crate) fn summary_lines(findings: &[PolicyFinding]) -> Vec<String> {
    findings
        .iter()
        .map(|finding| {
            let mut line = String::new();
            let _ = write!(
                line,
                "certificate policy: [{}] {}: {}",
                finding.severity, finding.code, finding.message
            );
            line
        })
        .collect()
}

fn violation(code: &'static str, message: String) -> PolicyViolation {
    PolicyViolation { code, message }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root CA plus a leaf whose extensions the test controls.
    struct Chain {
        ca_der: Vec<u8>,
        leaf_der: Vec<u8>,
    }

    fn chain(
        leaf_key_usages: Vec<rcgen::KeyUsagePurpose>,
        leaf_eku: Vec<rcgen::ExtendedKeyUsagePurpose>,
    ) -> Chain {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
        let ca_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("ca key");
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Policy Test CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let ca_der = ca_params
            .self_signed(&ca_key)
            .expect("ca cert")
            .der()
            .to_vec();
        let issuer = rcgen::Issuer::from_params(&ca_params, ca_key);

        let leaf_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("leaf key");
        let mut leaf_params = CertificateParams::new(Vec::<String>::new()).expect("leaf params");
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, "Policy Test Leaf");
        leaf_params.key_usages = leaf_key_usages;
        leaf_params.extended_key_usages = leaf_eku;
        let leaf = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf cert");
        Chain {
            ca_der,
            leaf_der: leaf.der().to_vec(),
        }
    }

    /// The two real-material shapes the policy has to accept.
    #[test]
    fn a_code_signing_leaf_passes_and_reports_who_it_is() {
        let fixture = chain(
            vec![rcgen::KeyUsagePurpose::DigitalSignature],
            vec![rcgen::ExtendedKeyUsagePurpose::CodeSigning],
        );
        let policy = check_chain(
            &[fixture.ca_der.clone(), fixture.leaf_der],
            Purpose::CodeSigning,
            cert_facts::now_seconds(),
        )
        .expect("code-signing identity is usable");
        assert_eq!(policy.leaf_index, 1);
        assert_eq!(
            policy.leaf().common_name.as_deref(),
            Some("Policy Test Leaf")
        );
        assert!(policy.findings.is_empty(), "{:?}", policy.findings);
        let lines = policy.identity_lines();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("signing certificate:"), "{}", lines[0]);
        assert!(lines[0].contains("Policy Test Leaf"), "{}", lines[0]);
    }

    /// The OpenHarmony test chain: `Digital Signature`, no `extendedKeyUsage` at all.
    #[test]
    fn a_leaf_without_extended_key_usage_is_accepted_with_a_warning() {
        let fixture = chain(vec![rcgen::KeyUsagePurpose::DigitalSignature], Vec::new());
        let policy = check_chain(
            &[fixture.leaf_der, fixture.ca_der],
            Purpose::CodeSigning,
            cert_facts::now_seconds(),
        )
        .expect("silence is not a contradiction");
        assert_eq!(policy.leaf_index, 0);
        let ids: Vec<&str> = policy.findings.iter().map(|finding| finding.code).collect();
        assert!(ids.contains(&"sign.cert.purpose.absent"), "{ids:?}");
        assert_eq!(policy.findings[0].severity, "warning");
    }

    /// A TLS identity is not a code-signing identity: refuse before any byte is touched.
    #[test]
    fn a_leaf_restricted_to_another_purpose_is_refused_with_the_declared_purposes() {
        let fixture = chain(
            vec![rcgen::KeyUsagePurpose::DigitalSignature],
            vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth],
        );
        let error = check_chain(
            &[fixture.leaf_der, fixture.ca_der],
            Purpose::CodeSigning,
            cert_facts::now_seconds(),
        )
        .expect_err("a server identity must not sign a package");
        assert_eq!(error.code, "sign.cert.purpose");
        assert!(error.message.contains("serverAuthentication"), "{error}");
        assert!(error.message.contains("codeSignature"), "{error}");
        assert!(error.message.contains("Policy Test Leaf"), "{error}");
    }

    /// A key that may only encrypt must not sign, even when the purpose is unconstrained.
    #[test]
    fn a_leaf_whose_key_usage_omits_digital_signature_is_refused() {
        let fixture = chain(
            vec![rcgen::KeyUsagePurpose::KeyEncipherment],
            vec![rcgen::ExtendedKeyUsagePurpose::CodeSigning],
        );
        let error = check_chain(
            &[fixture.leaf_der, fixture.ca_der],
            Purpose::CodeSigning,
            cert_facts::now_seconds(),
        )
        .expect_err("a key without digitalSignature must not sign");
        assert_eq!(error.code, "sign.cert.usage");
        assert!(error.message.contains("keyEncipherment"), "{error}");
        assert!(error.message.contains("digitalSignature"), "{error}");
    }

    /// A CA certificate is an issuer, and using one as the signing identity is a mistake the
    /// chain cannot catch on its own.
    #[test]
    fn a_ca_certificate_as_the_signing_identity_is_refused() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
        let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
        params
            .distinguished_name
            .push(DnType::CommonName, "Self Signed CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let der = params.self_signed(&key).expect("cert").der().to_vec();
        let error = check_chain(&[der], Purpose::CodeSigning, cert_facts::now_seconds())
            .expect_err("a CA must not sign");
        assert_eq!(error.code, "sign.cert.is-ca");
        assert!(error.message.contains("CA:TRUE"), "{error}");
    }

    /// An issuer that says `CA:FALSE` breaks the chain's meaning, not just its signatures.
    #[test]
    fn an_issuer_that_denies_being_a_ca_is_refused() {
        use rcgen::{CertificateParams, DnType, KeyPair, KeyUsagePurpose};
        let issuer_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("issuer key");
        let mut issuer_params = CertificateParams::new(Vec::<String>::new()).expect("issuer");
        issuer_params
            .distinguished_name
            .push(DnType::CommonName, "Not A CA");
        // A default leaf-shaped issuer: basicConstraints absent, keyUsage only for signatures.
        issuer_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        // The issuer states DigitalSignature but no certificateSignature: that is the
        // contradiction this test pins, so its DER is taken before the key moves into the
        // issuer handle.
        let issuer_der = issuer_params
            .self_signed(&issuer_key)
            .expect("issuer cert")
            .der()
            .to_vec();
        let issuer = rcgen::Issuer::from_params(&issuer_params, issuer_key);
        let leaf_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("leaf key");
        let mut leaf_params = CertificateParams::new(Vec::<String>::new()).expect("leaf");
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, "Leaf Under A Leaf");
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        let leaf = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf cert");
        let error = check_chain(
            &[leaf.der().to_vec(), issuer_der],
            Purpose::CodeSigning,
            cert_facts::now_seconds(),
        )
        .expect_err("an issuer that may not sign certificates must be refused");
        assert_eq!(error.code, "sign.cert.issuer-usage");
        assert!(error.message.contains("certificateSignature"), "{error}");
    }

    #[test]
    fn an_empty_chain_is_named_and_bounded() {
        let error = check_chain(&[], Purpose::ProfileSigning, cert_facts::now_seconds())
            .expect_err("nothing to sign with");
        assert_eq!(error.code, "sign.cert.empty");
        assert!(error.message.contains("provisioning profile"), "{error}");
    }

    #[test]
    fn an_expired_identity_is_refused_by_this_pass_too() {
        let fixture = chain(
            vec![rcgen::KeyUsagePurpose::DigitalSignature],
            vec![rcgen::ExtendedKeyUsagePurpose::CodeSigning],
        );
        let now = cert_facts::facts_from_der(&fixture.leaf_der, 0)
            .expect("facts")
            .not_after
            + 1;
        let error = check_chain(
            &[fixture.leaf_der, fixture.ca_der],
            Purpose::CodeSigning,
            now,
        )
        .expect_err("an expired identity cannot sign");
        assert_eq!(error.code, "sign.cert.expired");
    }

    /// The verify half: the same contradiction, reported instead of refused.
    #[test]
    fn the_verify_half_reports_a_purpose_conflict_as_a_warning() {
        let fixture = chain(
            vec![rcgen::KeyUsagePurpose::DigitalSignature],
            vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth],
        );
        let finding = contradiction(
            &[fixture.leaf_der, fixture.ca_der],
            cert_facts::now_seconds(),
        )
        .expect("a purpose conflict is worth a finding");
        assert_eq!(finding.code, "sign.cert.purpose");
        assert_eq!(finding.severity, "warning");
        assert!(summary_lines(std::slice::from_ref(&finding))[0]
            .contains("[warning] sign.cert.purpose"));
    }

    /// The verify half stays silent where the signing half only reports, and where it would
    /// repeat a failure the verify path already states: no purpose, an expired date.
    #[test]
    fn the_verify_half_reports_neither_absence_nor_the_failures_it_already_states() {
        let silent_purpose = chain(vec![rcgen::KeyUsagePurpose::DigitalSignature], Vec::new());
        assert!(contradiction(
            &[silent_purpose.leaf_der, silent_purpose.ca_der],
            cert_facts::now_seconds()
        )
        .is_none());

        let good = chain(
            vec![rcgen::KeyUsagePurpose::DigitalSignature],
            vec![rcgen::ExtendedKeyUsagePurpose::CodeSigning],
        );
        let now = cert_facts::facts_from_der(&good.leaf_der, 0)
            .expect("facts")
            .not_after
            + 1;
        assert!(
            contradiction(&[good.leaf_der, good.ca_der], now).is_none(),
            "an expired chain is the verifier's own finding, not a purpose contradiction"
        );
        assert!(contradiction(&[], cert_facts::now_seconds()).is_none());
    }
}
