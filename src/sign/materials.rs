//! SIG-01: report the signing material without signing with it.
//!
//! `sign --materials` is the read half of SIG-01. The SDK's own option surface is
//! `hap-sign-tool generate-keypair/generate-csr/generate-ca` (key algorithm and size) and the
//! `sign-app`/`sign-profile` material options (`-keystoreFile`, `-keyAlias`, `-appCertFile`,
//! `-signAlg`). hvolt consumes materials instead of minting them — `hvolt sign` provisions a
//! `.p12`/`.cer`/`.p7b` set, it does not invent keys — so the questions a caller actually has
//! are: *which* identity will sign, *by which fingerprint*, with *which key*, and would the
//! signer accept it?
//!
//! This module answers those questions in process and writes nothing:
//!
//! * the certificate chain, parsed once, with both fingerprints PKI tools print (SHA-256 in the
//!   payload form and in the colon form, plus the SHA-1 the keystore tools show);
//! * the leaf's SubjectPublicKeyInfo (algorithm, size, curve), the `keyUsage` /
//!   `extendedKeyUsage` names in the `hap-sign-tool` spelling, and `basicConstraints`;
//! * whether the p12 opens with the named alias and password (the one half of the material the
//!   certificate cannot prove);
//! * whether the `-signAlg` value is one the signer implements;
//! * the SIG-02 verdict: `usable_for_signing`, with the violations that made it false.
//!
//! What it does **not** do, because no in-tree upstream exists to do it with: mint a keypair, a
//! CSR or a CA certificate. `hapsigner` 0.2.0 has no key generation, the SDK's `generate-*`
//! leaves are a separate Java tool family, and hvolt's only key generator
//! (`agc-local/keytool.rs`) sits in the overlay and produces one ECC P-256 key for the AGC CSR.
//! The gap is stated in `work-reports/SIG-TAIL.md` instead of being faked.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::sign::cert_facts::{self, CertFacts};
use crate::sign::cert_policy::{self, PolicyFinding, PolicyViolation};

/// The payload version `sign --materials` carries in `data.schema`.
pub(crate) const MATERIALS_SCHEMA_V1: &str = "hvolt.sign.materials/v1";

/// Which errno the CLI answers with: a path that cannot be read is the input, a file that is not
/// signing material is the material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaterialsFailureClass {
    Input,
    Material,
}

impl MaterialsFailureClass {
    /// The registered error code text.
    pub(crate) fn code(self) -> &'static str {
        match self {
            MaterialsFailureClass::Input => "SIGN.INPUT",
            MaterialsFailureClass::Material => "SIGN.MATERIAL",
        }
    }
}

/// A material inspection that could not finish, classified for the CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MaterialsFailure {
    class: MaterialsFailureClass,
    message: String,
}

impl MaterialsFailure {
    fn input(message: String) -> MaterialsFailure {
        MaterialsFailure {
            class: MaterialsFailureClass::Input,
            message,
        }
    }

    fn material(message: String) -> MaterialsFailure {
        MaterialsFailure {
            class: MaterialsFailureClass::Material,
            message,
        }
    }

    pub(crate) fn class(&self) -> MaterialsFailureClass {
        self.class
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for MaterialsFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.class.code(), self.message)
    }
}

/// The p12 half of the material: whether a store was named, and whether it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyFacts {
    pub(crate) present: bool,
    pub(crate) opens: bool,
    /// Why the store did not open, or why it was not checked at all.
    pub(crate) message: Option<String>,
}

/// Everything one `sign --materials` run established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MaterialFacts {
    pub(crate) store_file: Option<PathBuf>,
    pub(crate) cert_chain_file: PathBuf,
    pub(crate) key_alias: String,
    pub(crate) sign_alg: String,
    pub(crate) key: KeyFacts,
    pub(crate) chain: Vec<CertFacts>,
    pub(crate) leaf_index: usize,
    pub(crate) findings: Vec<PolicyFinding>,
    /// Whether the material could sign right now: the purpose check passed and every named file
    /// opened. With no p12 named the key is not proven, so the verdict says so instead of
    /// guessing.
    pub(crate) usable: bool,
    /// What the purpose check judged (`code signing`), in the report's words.
    pub(crate) purpose: &'static str,
}

impl MaterialFacts {
    /// The certificate that would sign.
    pub(crate) fn leaf(&self) -> &CertFacts {
        &self.chain[self.leaf_index]
    }
}

/// Inspect one material set. Read-only: nothing is written, no device is opened.
#[allow(clippy::too_many_arguments)] // one parameter per CLI flag, as in the clap variant
pub(crate) fn inspect(
    store_file: Option<PathBuf>,
    cert_chain_file: PathBuf,
    key_alias: &str,
    p12_password: &str,
    key_password: &str,
    sign_alg: &str,
) -> Result<MaterialFacts, MaterialsFailure> {
    let bytes = std::fs::read(&cert_chain_file).map_err(|error| {
        MaterialsFailure::input(format!(
            "cannot read `{}`: {error}",
            cert_chain_file.display()
        ))
    })?;
    let chain_der = cert_facts::chain_from_bytes(&bytes).map_err(|message| {
        MaterialsFailure::material(format!(
            "`{}` is not a certificate chain: {message}",
            cert_chain_file.display()
        ))
    })?;
    let now = cert_facts::now_seconds();
    let chain = cert_facts::facts_from_chain(&chain_der, now).map_err(|message| {
        MaterialsFailure::material(format!(
            "`{}` is not a certificate chain: {message}",
            cert_chain_file.display()
        ))
    })?;
    let leaf_index = cert_facts::leaf_index(&chain);

    let mut findings = Vec::new();
    let mut purpose_ok = true;
    match cert_policy::check_facts(&chain, cert_policy::Purpose::CodeSigning) {
        Ok(policy) => findings.extend(policy.findings),
        Err(violation) => {
            purpose_ok = false;
            findings.push(violation_finding(&violation));
        }
    }

    // The `-signAlg` option surface: the same list the signer maps, so a typo is named here
    // rather than half-way through a signing run.
    let mut algorithm_ok = true;
    if let Err(message) = crate::sign::native_sign::algorithm_from_flag(sign_alg) {
        algorithm_ok = false;
        findings.push(PolicyFinding {
            code: "sign.material.algorithm",
            severity: "error",
            message,
        });
    }

    let key = match store_file.as_ref() {
        Some(store) => inspect_store(store, key_alias, p12_password, key_password),
        None => KeyFacts {
            present: false,
            opens: false,
            message: Some(
                "no --p12 given: the certificate chain is reported, the private key is not \
                 checked"
                    .to_string(),
            ),
        },
    };
    let key_ok = if key.present {
        if key.opens {
            true
        } else {
            findings.push(PolicyFinding {
                code: "sign.material.keystore",
                severity: "error",
                message: key
                    .message
                    .clone()
                    .unwrap_or_else(|| "the keystore did not open".to_string()),
            });
            false
        }
    } else {
        // Not proving the key is not the same as failing to prove it: the verdict below carries
        // `key_checked: false` through `key.present`, and the purpose verdict stands on its own.
        true
    };
    Ok(MaterialFacts {
        store_file,
        cert_chain_file,
        key_alias: key_alias.to_string(),
        sign_alg: sign_alg.to_string(),
        key,
        chain,
        leaf_index,
        findings,
        usable: purpose_ok && algorithm_ok && key_ok,
        purpose: "code signing",
    })
}

/// Open the p12 with the named alias and password, and keep nothing from it.
fn inspect_store(
    store: &Path,
    key_alias: &str,
    store_password: &str,
    key_password: &str,
) -> KeyFacts {
    let bytes = match std::fs::read(store) {
        Ok(bytes) => bytes,
        Err(error) => {
            return KeyFacts {
                present: true,
                opens: false,
                message: Some(format!("cannot read `{}`: {error}", store.display())),
            }
        }
    };
    match crate::sign::native_sign::probe_key(&bytes, store_password, key_alias, key_password) {
        Ok(()) => KeyFacts {
            present: true,
            opens: true,
            message: None,
        },
        Err(message) => KeyFacts {
            present: true,
            opens: false,
            message: Some(message),
        },
    }
}

/// A hard policy violation, as a finding with error severity.
fn violation_finding(violation: &PolicyViolation) -> PolicyFinding {
    PolicyFinding {
        code: violation.code,
        severity: "error",
        message: violation.message.clone(),
    }
}

/// One `hvolt.sign.materials/v1` payload.
pub(crate) fn payload(facts: &MaterialFacts) -> Value {
    json!({
        "schema": MATERIALS_SCHEMA_V1,
        "input": {
            "store_file": facts
                .store_file
                .as_ref()
                .map(|path| reported_path(path)),
            "cert_chain_file": reported_path(&facts.cert_chain_file),
            "key_alias": &facts.key_alias,
            "sign_alg": &facts.sign_alg,
        },
        "key": {
            "present": facts.key.present,
            "opens": facts.key.opens,
            "message": &facts.key.message,
        },
        "leaf": certificate_payload(facts.leaf()),
        "certificate_chain": {
            "count": facts.chain.len() as u64,
            "certificates": facts.chain.iter().map(certificate_payload).collect::<Vec<Value>>(),
        },
        "verdict": {
            "usable_for_signing": facts.usable,
            "purpose": facts.purpose,
            "findings": facts.findings.iter().map(|finding| json!({
                "id": finding.code,
                "severity": finding.severity,
                "message": finding.message,
            })).collect::<Vec<Value>>(),
        },
    })
}

/// One certificate as the payload states it. The facts are the shared ones, so the fingerprints
/// a report prints and the fingerprints a payload carries cannot drift.
fn certificate_payload(facts: &CertFacts) -> Value {
    let basic_constraints = facts.basic_constraints.map(|constraints| {
        json!({
            "ca": constraints.ca,
            "path_len": constraints.path_len,
            "critical": constraints.critical,
        })
    });
    json!({
        "subject": &facts.subject,
        "issuer": &facts.issuer,
        "common_name": &facts.common_name,
        "serial": &facts.serial,
        "not_before": facts.not_before,
        "not_after": facts.not_after,
        "expired": facts.expired,
        "not_yet_valid": facts.not_yet_valid,
        "sha256": &facts.fingerprint_sha256,
        "sha256_colon": facts.fingerprint_sha256_colon(),
        "sha1_colon": facts.fingerprint_sha1_colon(),
        "key_algorithm": &facts.spki.algorithm,
        "key_bits": facts.spki.bits.map(u64::from),
        "curve": &facts.spki.curve,
        "key_usage": facts.key_usage.map(|usage| usage.names()),
        "ext_key_usage": &facts.ext_key_usage,
        "basic_constraints": basic_constraints,
        "self_signed": facts.self_signed,
    })
}

/// The human summary: the option surface, then the identity, then the verdict.
pub(crate) fn summary(facts: &MaterialFacts) -> String {
    let mut lines = vec![
        format!(
            "signing materials: {} (alias `{}`, sign algorithm {})",
            reported_path(&facts.cert_chain_file),
            facts.key_alias,
            facts.sign_alg
        ),
        format!(
            "keystore: {}",
            match (&facts.store_file, facts.key.opens) {
                (Some(path), true) => format!("{} opens with the named alias", reported_path(path)),
                (Some(path), false) => format!(
                    "{} does not open: {}",
                    reported_path(path),
                    facts
                        .key
                        .message
                        .as_deref()
                        .unwrap_or("the key could not be loaded")
                ),
                (None, _) => "not given (the private key is not checked)".to_string(),
            }
        ),
    ];
    for (position, index) in std::iter::once(facts.leaf_index)
        .chain((0..facts.chain.len()).filter(|index| *index != facts.leaf_index))
        .enumerate()
    {
        let certificate = &facts.chain[index];
        let role = if position == 0 { "signing" } else { "chain" };
        let mut line = format!("{role}: {}", certificate.identity_line());
        if let Some(purposes) = certificate.ext_key_usage.as_ref() {
            if !purposes.is_empty() {
                line.push_str(&format!(", extendedKeyUsage {}", purposes.join(", ")));
            }
        }
        if let Some(usage) = certificate.key_usage {
            line.push_str(&format!(", keyUsage {}", usage.names().join(", ")));
        }
        lines.push(line);
    }
    lines.push(format!(
        "verdict: usable for signing: {}",
        if facts.usable { "yes" } else { "no" }
    ));
    if facts.findings.is_empty() {
        lines.push("findings: none".to_string());
    } else {
        for finding in &facts.findings {
            lines.push(format!(
                "findings: [{}] {}: {}",
                finding.severity, finding.code, finding.message
            ));
        }
    }
    lines.join("\n")
}

/// The path a payload shows: project-relative without a leading `./`.
fn reported_path(path: &Path) -> String {
    let shown = path.display().to_string();
    shown.strip_prefix("./").unwrap_or(&shown).to_string()
}

/// A synthetic `sign.materials` payload for the skill shape gate, built through the same
/// producer a real run uses so the sample cannot drift from the emitted JSON.
#[cfg(test)]
pub(crate) fn sample_payload() -> Value {
    let facts = MaterialFacts {
        store_file: Some(PathBuf::from("signing/debug/debug.p12")),
        cert_chain_file: PathBuf::from("signing/debug/debug.cer"),
        key_alias: "OpenHarmony Application Release".to_string(),
        sign_alg: "SHA256withECDSA".to_string(),
        key: KeyFacts {
            present: true,
            opens: true,
            message: None,
        },
        chain: vec![certificate_sample(CertificateSample {
            subject: "CN=HOS Profile Management Debug,OU=HOS AppGallery,O=Huawei,C=CN",
            issuer: "CN=Huawei CBG Software Signing Service CA,OU=Huawei CBG,O=Huawei,C=CN",
            common_name: "HOS Profile Management Debug",
            ext_key_usage: Some(vec!["codeSignature".to_string()]),
            key_usage: Some(vec!["digitalSignature".to_string()]),
            basic_constraints: None,
            not_before: 1_682_317_489,
            not_after: 1_840_170_289,
            sha256: "55385dcecfec59ededb1d0e6a99e51ef6616437a2a5fbe8546a1b10ec37b629a",
            sha1: "0f7b5c9d3e1a2b4c6d8e9f0a1b2c3d4e5f607182",
        })],
        leaf_index: 0,
        findings: Vec::new(),
        usable: true,
        purpose: "code signing",
    };
    payload(&facts)
}

/// The parameters of one synthetic certificate in the sample payload.
#[cfg(test)]
struct CertificateSample<'a> {
    subject: &'a str,
    issuer: &'a str,
    common_name: &'a str,
    ext_key_usage: Option<Vec<String>>,
    key_usage: Option<Vec<String>>,
    basic_constraints: Option<cert_facts::BasicConstraintsFacts>,
    not_before: i64,
    not_after: i64,
    sha256: &'a str,
    sha1: &'a str,
}

#[cfg(test)]
fn certificate_sample(sample: CertificateSample<'_>) -> CertFacts {
    let usage = sample.key_usage.map(|names| {
        let has = |name: &str| names.iter().any(|candidate| candidate == name);
        cert_facts::KeyUsageFacts {
            digital_signature: has("digitalSignature"),
            non_repudiation: has("nonRepudiation"),
            key_encipherment: has("keyEncipherment"),
            data_encipherment: has("dataEncipherment"),
            key_agreement: has("keyAgreement"),
            key_cert_sign: has("certificateSignature"),
            crl_sign: has("crlSignature"),
            encipher_only: has("encipherOnly"),
            decipher_only: has("decipherOnly"),
            critical: true,
        }
    });
    CertFacts {
        subject: sample.subject.to_string(),
        issuer: sample.issuer.to_string(),
        common_name: Some(sample.common_name.to_string()),
        serial: "232C2C29A41D1959".to_string(),
        not_before: sample.not_before,
        not_after: sample.not_after,
        expired: false,
        not_yet_valid: false,
        fingerprint_sha256: sample.sha256.to_string(),
        fingerprint_sha1: sample.sha1.to_string(),
        spki: cert_facts::SpkiFacts {
            algorithm: "EC".to_string(),
            bits: Some(256),
            curve: Some("prime256v1".to_string()),
        },
        key_usage: usage,
        ext_key_usage: sample.ext_key_usage,
        ext_key_usage_critical: false,
        basic_constraints: sample.basic_constraints,
        self_signed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One material set built in process: a CA that issues a code-signing leaf, written to
    /// scratch files so the inspector reads them the way it reads real material.
    struct Fixture {
        cert_chain: PathBuf,
    }

    fn fixture(name: &str, purpose: Option<rcgen::ExtendedKeyUsagePurpose>) -> Fixture {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
        let dir = std::env::temp_dir().join(format!(
            "hvolt-sign-materials-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        let ca_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("ca key");
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Materials Test CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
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
            .push(DnType::CommonName, "Materials Test Leaf");
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.extended_key_usages = purpose.into_iter().collect();
        let leaf = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf cert");
        let mut pem = String::new();
        for der in [ca_der, leaf.der().to_vec()] {
            use base64::Engine as _;
            pem.push_str("-----BEGIN CERTIFICATE-----\n");
            pem.push_str(&base64::engine::general_purpose::STANDARD.encode(&der));
            pem.push_str("\n-----END CERTIFICATE-----\n");
        }
        let cert_chain = dir.join("test.cer");
        std::fs::write(&cert_chain, pem).expect("cert chain");
        Fixture { cert_chain }
    }

    #[test]
    fn a_code_signing_chain_is_reported_with_both_fingerprints_and_both_extension_sets() {
        let fixture = fixture("usable", Some(rcgen::ExtendedKeyUsagePurpose::CodeSigning));
        let facts = inspect(
            None,
            fixture.cert_chain.clone(),
            "OpenHarmony Application Release",
            "",
            "",
            "SHA256withECDSA",
        )
        .expect("inspect");
        assert!(facts.usable, "{:?}", facts.findings);
        assert_eq!(
            facts.leaf().common_name.as_deref(),
            Some("Materials Test Leaf")
        );
        assert_eq!(facts.chain.len(), 2);
        assert_eq!(facts.leaf_index, 1);
        assert_eq!(
            facts.chain[0].common_name.as_deref(),
            Some("Materials Test CA")
        );
        assert_eq!(
            facts.leaf().fingerprint_sha256_colon().len(),
            32 * 3 - 1,
            "the payload carries the colon form every PKI tool prints"
        );
        assert_eq!(
            facts.leaf().ext_key_usage.as_deref(),
            Some(["codeSignature".to_string()].as_slice())
        );
        assert_eq!(
            facts.leaf().key_usage.expect("keyUsage").names(),
            vec!["digitalSignature"]
        );
        assert!(
            !facts.key.present,
            "no --p12 was named, so the key is not checked"
        );
        let payload = payload(&facts);
        assert_eq!(payload["schema"], MATERIALS_SCHEMA_V1);
        assert_eq!(payload["verdict"]["usable_for_signing"], true);
        assert_eq!(payload["certificate_chain"]["count"], 2);
        assert_eq!(
            payload["leaf"]["sha256"],
            facts.leaf().fingerprint_sha256.as_str()
        );
        assert_eq!(
            payload["leaf"]["ext_key_usage"][0], "codeSignature",
            "the spelling follows the hap-sign-tool help page"
        );
    }

    #[test]
    fn a_chain_that_may_not_sign_code_is_reported_as_unusable_with_the_violation() {
        let fixture = fixture(
            "wrong-purpose",
            Some(rcgen::ExtendedKeyUsagePurpose::ServerAuth),
        );
        let facts = inspect(None, fixture.cert_chain, "alias", "", "", "SHA256withECDSA")
            .expect("inspection still answers");
        assert!(!facts.usable);
        assert_eq!(facts.findings[0].severity, "error");
        assert_eq!(facts.findings[0].code, "sign.cert.purpose");
        assert!(facts.findings[0].message.contains("serverAuthentication"));
        let summary = summary(&facts);
        assert!(
            summary.contains("verdict: usable for signing: no"),
            "{summary}"
        );
        assert!(summary.contains("sign.cert.purpose"), "{summary}");
    }

    #[test]
    fn an_unknown_sign_algorithm_is_named_before_anything_is_signed() {
        let fixture = fixture(
            "algorithm",
            Some(rcgen::ExtendedKeyUsagePurpose::CodeSigning),
        );
        let facts = inspect(None, fixture.cert_chain, "alias", "", "", "MD5withRSA")
            .expect("inspection still answers");
        assert!(!facts.usable);
        assert!(facts
            .findings
            .iter()
            .any(|finding| finding.code == "sign.material.algorithm"
                && finding.message.contains("SHA256withECDSA")));
    }

    #[test]
    fn a_missing_certificate_file_is_an_input_failure_with_the_path() {
        let failure = inspect(
            None,
            PathBuf::from("/nonexistent/test.cer"),
            "alias",
            "",
            "",
            "SHA256withECDSA",
        )
        .expect_err("no file, no facts");
        assert_eq!(failure.class(), MaterialsFailureClass::Input);
        assert_eq!(failure.class().code(), "SIGN.INPUT");
        assert!(failure.message().contains("/nonexistent/test.cer"));
        assert!(failure.to_string().starts_with("SIGN.INPUT:"));
    }

    #[test]
    fn a_file_that_is_not_a_certificate_is_a_material_failure() {
        let dir =
            std::env::temp_dir().join(format!("hvolt-sign-materials-{}-junk", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("junk.cer");
        std::fs::write(&path, b"not a certificate").expect("junk");
        let failure = inspect(None, path, "alias", "", "", "SHA256withECDSA")
            .expect_err("junk is not material");
        assert_eq!(failure.class(), MaterialsFailureClass::Material);
        assert_eq!(failure.class().code(), "SIGN.MATERIAL");
    }

    #[test]
    fn the_summary_states_the_option_surface_identity_and_verdict_in_that_order() {
        let fixture = fixture("summary", Some(rcgen::ExtendedKeyUsagePurpose::CodeSigning));
        let facts = inspect(
            None,
            fixture.cert_chain,
            "OpenHarmony Application Release",
            "",
            "",
            "SHA256withECDSA",
        )
        .expect("inspect");
        let summary = summary(&facts);
        let lines: Vec<&str> = summary.lines().collect();
        assert!(lines[0].starts_with("signing materials:"), "{summary}");
        assert!(lines[0].contains("OpenHarmony Application Release"));
        assert!(lines[0].contains("SHA256withECDSA"));
        assert!(lines[1].starts_with("keystore: not given"), "{summary}");
        assert!(
            lines[2].starts_with("signing: Materials Test Leaf"),
            "{summary}"
        );
        assert!(
            summary.contains("verdict: usable for signing: yes"),
            "{summary}"
        );
    }
}
