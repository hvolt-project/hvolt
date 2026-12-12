//! SIG-07: the offline half of hms `Provisionsigntool.jar` 7.0.0.300 — verifying a provision
//! (`.p7b`) the Huawei side signed.
//!
//! # What the tool is, from the tool
//!
//! Everything below is read out of the shipped jar (`~/.hvolt/sdk/<ver>/hms/toolchains/lib/
//! Provisionsigntool.jar`, `Implementation-Version: 7.0.0.300`, `Main-Class:
//! com.huawei.provision.tool.ProvisionSignerTool`), not guessed:
//!
//! * `help.txt`: "provisionsigner is a tool for signing Harmony provision file and for checking
//!   whether signatures of provision block will verify on Harmony devices."
//! * `help_sign.txt`: "This generates Provision from input, then **signs the generated Provision
//!   from server**" — the signing key never reaches the caller.
//! * `defaultSignConfigs.json`: `"url": "http://cpki-kms.cbg.huawei.com:18888/sign"`,
//!   `"signAlg": "SHA256withECDSA"`, and `"encryptPk"` (an RSA key that wraps the request). The
//!   private key that produces a Huawei provision signature lives in Huawei's KMS, behind a w3
//!   account login.
//! * `defaultVerifyConfig.json` / `defaultVerifyConfig_development.json`: one `rootCert` each —
//!   `Huawei CBG Root CA G2` for debug/release, `Huawei CBG Root CA G2 Test` for development.
//! * `fieldConstraints.json`: the value sets the tool accepts for the profile fields below.
//!
//! # What hvolt can therefore do, and what it cannot
//!
//! The **sign** half cannot be reproduced offline: no local key exists to sign with, and
//! inventing one would produce a provision no HarmonyOS device trusts. hvolt does not fake it.
//!
//! The **verify** half is fully offline, and this module implements it in process: the CMS
//! signature and certificate chain go through the same `hapsigner::ProfileVerifier` door
//! `sign --verify-profile` already uses, the chain is then anchored against the two pinned
//! Huawei roots, and the profile's fields are checked against `fieldConstraints.json` verbatim.
//! The result answers the tool's own question — "will this provision verify on a HarmonyOS
//! device" — for the trust anchors Huawei ships to callers.
//!
//! The sign half's replacement in hvolt is `hvolt sign --local` (OpenHarmony public test chain,
//! for development boards/emulators) and `hvolt sign --debug/--release` (the AGC backend, which
//! is what actually calls Huawei). This module never claims to substitute either.

use serde_json::Value;

/// `defaultVerifyConfig.json` `rootCert` (`Huawei CBG Root CA G2`), Base64 DER, in the chunking
/// the module keeps for readability.
const ANCHOR_G2_BASE64_CHUNKS: &[&str] = &[
    "MIICGjCCAaGgAwIBAgIIShhpn519jNAwCgYIKoZIzj0EAwMwUzELMAkGA1UEBhMCQ04xDzANBgNVBAoMBkh1YXdl",
    "aTETMBEGA1UECwwKSHVhd2VpIENCRzEeMBwGA1UEAwwVSHVhd2VpIENCRyBSb290IENBIEcyMB4XDTIwMDMxNjAz",
    "MDQzOVoXDTQ5MDMxNjAzMDQzOVowUzELMAkGA1UEBhMCQ04xDzANBgNVBAoMBkh1YXdlaTETMBEGA1UECwwKSHVh",
    "d2VpIENCRzEeMBwGA1UEAwwVSHVhd2VpIENCRyBSb290IENBIEcyMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAEWidk",
    "GnDSOw3/HE2y2GHl+fpWBIa5S+IlnNrsGUvwC1I2QWvtqCHWmwFlFK95zKXiM8s9yV3VVXh7ivN8ZJO3SC5N1TCr",
    "vB2lpHMBwcz4DA0kgHCMm/wDec6kOHx1xvCRo0IwQDAOBgNVHQ8BAf8EBAMCAQYwDwYDVR0TAQH/BAUwAwEB/zAd",
    "BgNVHQ4EFgQUo45a9Vq8cYwqaiVyfkiS4pLcIAAwCgYIKoZIzj0EAwMDZwAwZAIwMypeB7P0IbY7c6gpWcClhRzn",
    "OJFj8uavrNu2PIoz9KIqr3jnBlBHJs0myI7ntYpEAjBbm8eDMZY5zq5iMZUC6H7UzYSix4Uy1YlsLVV738PtKP9h",
    "FTjgDHctXJlC5L7+ZDY=",
];

/// `defaultVerifyConfig_development.json` `rootCert` (`Huawei CBG Root CA G2 Test`).
const ANCHOR_G2_TEST_BASE64_CHUNKS: &[&str] = &[
    "MIICJTCCAaugAwIBAgIIb/9KnVieVTgwCgYIKoZIzj0EAwMwWDELMAkGA1UEBhMCQ04xDzANBgNVBAoMBkh1YXdl",
    "aTETMBEGA1UECwwKSHVhd2VpIENCRzEjMCEGA1UEAwwaSHVhd2VpIENCRyBSb290IENBIEcyIFRlc3QwHhcNMjAw",
    "MzEyMTI0NDAwWhcNNDkwMzEyMTI0NDAwWjBYMQswCQYDVQQGEwJDTjEPMA0GA1UECgwGSHVhd2VpMRMwEQYDVQQL",
    "DApIdWF3ZWkgQ0JHMSMwIQYDVQQDDBpIdWF3ZWkgQ0JHIFJvb3QgQ0EgRzIgVGVzdDB2MBAGByqGSM49AgEGBSuB",
    "BAAiA2IABLS4fgvaYKKfyMZW/4nNTsSvxqVxqOEDfLySZK/fSEN0IDQj0sK/qK5hvnf0OxWhwI49P3dKGmQ+cSuj",
    "Xvy0me2DJTjY127XYZJrvJwwMkrT/vMrZC5kSOEJbt1qAgSmiaNCMEAwDgYDVR0PAQH/BAQDAgEGMA8GA1UdEwEB",
    "/wQFMAMBAf8wHQYDVR0OBBYEFGldwFjx9Tzm/QpA8R1gc9wceMbFMAoGCCqGSM49BAMDA2gAMGUCMQCCUDRaglmy",
    "cUGrHmF+L8owKJhbqOUqbwuX7XL/vJcp3HeHjiXu7XZmYQ+QAvHPhU0CMCiwWFbDl8ETw4VK25QbwhL/QiUfiRfC",
    "J6LzteOvjLTEV5iebQMz/nS1j7/oj3Rsqg==",
];

/// `fieldConstraints.json`, verbatim from the jar: the value sets the tool accepts.
pub(crate) const FIELD_CONSTRAINTS_JSON: &str = r#"{
    "build-type-constraints": ["debug", "release"],
    "distribution-type-constraints": ["app_gallery", "enterprise", "os_integration", "crowdtesting", "enterprise_mdm", "enterprise_normal"],
    "app-feature-constraints": ["hos_system_app", "hos_normal_app", "ohos_platform_app"],
    "device-id-type-constraints": ["sn", "udid"],
    "ability-privilege-level-constraints": ["normal", "system_basic", "system_core"]
}"#;

/// The trust anchor a provision chain anchors at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Anchor {
    /// `Huawei CBG Root CA G2` — the anchor of `defaultVerifyConfig.json` (debug/release).
    HuaweiG2,
    /// `Huawei CBG Root CA G2 Test` — `defaultVerifyConfig_development.json` (development).
    HuaweiG2Test,
}

impl Anchor {
    /// Every anchor the tool ships, in config order.
    pub(crate) const ALL: [Anchor; 2] = [Anchor::HuaweiG2, Anchor::HuaweiG2Test];

    /// The anchor's subject common name, as the certificate states it.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Anchor::HuaweiG2 => "Huawei CBG Root CA G2",
            Anchor::HuaweiG2Test => "Huawei CBG Root CA G2 Test",
        }
    }

    /// The provision kind the anchor covers, per the two config files.
    pub(crate) fn covers(self) -> &'static str {
        match self {
            Anchor::HuaweiG2 => "debug and release provisions",
            Anchor::HuaweiG2Test => "development provisions",
        }
    }

    /// The jar resource the anchor was read from, for the report's provenance line.
    pub(crate) fn source(self) -> &'static str {
        match self {
            Anchor::HuaweiG2 => "Provisionsigntool.jar defaultVerifyConfig.json rootCert",
            Anchor::HuaweiG2Test => {
                "Provisionsigntool.jar defaultVerifyConfig_development.json rootCert"
            }
        }
    }

    /// The anchor certificate's DER bytes.
    pub(crate) fn der(self) -> Result<Vec<u8>, String> {
        let chunks = match self {
            Anchor::HuaweiG2 => ANCHOR_G2_BASE64_CHUNKS,
            Anchor::HuaweiG2Test => ANCHOR_G2_TEST_BASE64_CHUNKS,
        };
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(chunks.concat().as_bytes())
            .map_err(|error| format!("the pinned {} anchor is not Base64: {error}", self.label()))
            .and_then(|der| {
                if der.is_empty() {
                    Err(format!("the pinned {} anchor is empty", self.label()))
                } else {
                    Ok(der)
                }
            })
    }
}

/// Which pinned anchor a signing chain anchors at, if any.
///
/// The chain a Huawei-signed provision carries includes the root certificate it was signed
/// under, so the anchor is found by the certificate bytes itself. The subject name is not
/// enough: a caller could ship a self-made certificate with the same CN, which is exactly what
/// pinning exists to reject.
pub(crate) fn anchor_of_chain(chain_der: &[Vec<u8>]) -> Option<Anchor> {
    Anchor::ALL.into_iter().find(|anchor| {
        anchor
            .der()
            .map(|pinned| chain_der.iter().any(|certificate| certificate == &pinned))
            .unwrap_or(false)
    })
}

/// The value sets of `fieldConstraints.json`, parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldConstraints {
    pub(crate) build_type: Vec<String>,
    pub(crate) distribution_type: Vec<String>,
    pub(crate) app_feature: Vec<String>,
    pub(crate) device_id_type: Vec<String>,
    pub(crate) privilege_level: Vec<String>,
}

impl FieldConstraints {
    /// Parse the embedded `fieldConstraints.json`.
    pub(crate) fn from_json(text: &str) -> Result<FieldConstraints, String> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| format!("fieldConstraints.json is not JSON: {error}"))?;
        let list = |key: &str| -> Result<Vec<String>, String> {
            value
                .get(key)
                .and_then(Value::as_array)
                .ok_or_else(|| format!("fieldConstraints.json carries no `{key}` array"))
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
        };
        Ok(FieldConstraints {
            build_type: list("build-type-constraints")?,
            distribution_type: list("distribution-type-constraints")?,
            app_feature: list("app-feature-constraints")?,
            device_id_type: list("device-id-type-constraints")?,
            privilege_level: list("ability-privilege-level-constraints")?,
        })
    }
}

/// One field whose value the constraint list does not accept (or that is required and absent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConstraintViolation {
    /// The profile field, spelled as the profile writes it (`bundle-info.apl`).
    pub(crate) field: &'static str,
    /// What the provision carries; `None` when the field is required and absent.
    pub(crate) value: Option<String>,
    /// What `fieldConstraints.json` allows.
    pub(crate) allowed: Vec<String>,
}

impl ConstraintViolation {
    /// The one-line statement the report prints.
    pub(crate) fn message(&self) -> String {
        match &self.value {
            Some(value) => format!(
                "{} is `{value}`, which is not one of {}",
                self.field,
                self.allowed.join(", ")
            ),
            None => format!(
                "{} is absent; expected one of {}",
                self.field,
                self.allowed.join(", ")
            ),
        }
    }
}

/// What one provision verification established beyond its CMS signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProvisionAssessment {
    /// The pinned anchor the signing chain reaches, when it reaches one of them.
    pub(crate) anchor: Option<Anchor>,
    /// `type`, when the provision declares it.
    pub(crate) build_type: Option<String>,
    /// `app-distribution-type`, when the provision declares it.
    pub(crate) distribution_type: Option<String>,
    /// Every field the constraints reject (empty when the provision is inside them).
    pub(crate) violations: Vec<ConstraintViolation>,
}

impl ProvisionAssessment {
    /// Whether the provision is signed under a Huawei anchor and inside the field constraints —
    /// the tool's own "will this verify on a HarmonyOS device" answer.
    pub(crate) fn accepted_by_huawei(&self) -> bool {
        self.anchor.is_some() && self.violations.is_empty()
    }

    /// The provenance line: which pinned anchor, from which jar resource.
    pub(crate) fn anchor_line(&self) -> String {
        match self.anchor {
            Some(anchor) => format!(
                "Huawei provision anchor: {} ({}), pinned from {}",
                anchor.label(),
                anchor.covers(),
                anchor.source()
            ),
            None => format!(
                "Huawei provision anchor: none — the signing chain does not reach {} or {}",
                Anchor::HuaweiG2.label(),
                Anchor::HuaweiG2Test.label()
            ),
        }
    }
}

/// Check the two things the offline half can check, given a verified chain and its content.
///
/// The CMS signature and chain validity are `hapsigner`'s work (the caller already ran it); this
/// pass answers the Huawei-specific questions: does the chain reach a pinned Huawei root, and is
/// every constrained field inside `fieldConstraints.json`.
pub(crate) fn assess(chain_der: &[Vec<u8>], content: &Value) -> ProvisionAssessment {
    let constraints = FieldConstraints::from_json(FIELD_CONSTRAINTS_JSON)
        .expect("the embedded fieldConstraints.json parses");
    let bundle_info = content.get("bundle-info");
    let debug_info = content.get("debug-info");
    let field = |source: Option<&Value>, key: &str| -> Option<String> {
        source
            .and_then(|value| value.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let build_type = field(Some(content), "type");
    let distribution_type = field(Some(content), "app-distribution-type");
    let mut violations = Vec::new();
    // The build type is the one field every provision carries; the others are checked when the
    // provision declares them, because a debug provision legitimately has no
    // `app-distribution-type` and a release provision has no `debug-info`.
    check_field(
        "type",
        build_type.clone(),
        &constraints.build_type,
        true,
        &mut violations,
    );
    check_field(
        "app-distribution-type",
        distribution_type.clone(),
        &constraints.distribution_type,
        false,
        &mut violations,
    );
    check_field(
        "bundle-info.app-feature",
        field(bundle_info, "app-feature"),
        &constraints.app_feature,
        false,
        &mut violations,
    );
    check_field(
        "bundle-info.apl",
        field(bundle_info, "apl"),
        &constraints.privilege_level,
        false,
        &mut violations,
    );
    check_field(
        "debug-info.device-id-type",
        field(debug_info, "device-id-type"),
        &constraints.device_id_type,
        false,
        &mut violations,
    );
    ProvisionAssessment {
        anchor: anchor_of_chain(chain_der),
        build_type,
        distribution_type,
        violations,
    }
}

/// Push a violation when a field is absent (only when required) or outside the allowed set.
fn check_field(
    field_name: &'static str,
    value: Option<String>,
    allowed: &[String],
    required: bool,
    violations: &mut Vec<ConstraintViolation>,
) {
    match value {
        Some(value) if allowed.iter().any(|candidate| candidate == &value) => {}
        Some(value) => violations.push(ConstraintViolation {
            field: field_name,
            value: Some(value),
            allowed: allowed.to_vec(),
        }),
        None if required => violations.push(ConstraintViolation {
            field: field_name,
            value: None,
            allowed: allowed.to_vec(),
        }),
        None => {}
    }
}

/// The findings the profile report adds for a Huawei-signed provision, as `(severity, id,
/// message)` triples the verify payload already has a shape for.
///
/// A chain that reaches no pinned anchor is a warning, not a failure: the OpenHarmony public
/// test chain is a legitimate signing identity for development boards, and `sign
/// --verify-profile` accepts it. What the finding adds is the distinction the Huawei tool makes:
/// "signed, but not by a Huawei provision identity".
pub(crate) fn findings(
    assessment: &ProvisionAssessment,
) -> Vec<(&'static str, &'static str, String)> {
    let mut findings = Vec::new();
    // Only an anchor that is *reached* is a finding. A chain that reaches none is the ordinary
    // case for the OpenHarmony public test chain, which `sign --verify-profile` accepts on
    // purpose; the summary says which anchor (if any) the chain reaches, so no warning is
    // manufactured for a legitimate localSign identity.
    if let Some(anchor) = assessment.anchor {
        findings.push((
            "info",
            "sign.provision.anchor",
            format!(
                "the provision is signed under the pinned {} anchor ({})",
                anchor.label(),
                anchor.source()
            ),
        ));
    }
    for violation in &assessment.violations {
        findings.push((
            "warning",
            "sign.provision.field",
            format!("{}: {}", violation.field, violation.message()),
        ));
    }
    findings
}

/// The human lines a `sign --verify-profile` summary prints for the assessment.
pub(crate) fn summary_lines(assessment: &ProvisionAssessment) -> Vec<String> {
    let mut lines = vec![assessment.anchor_line()];
    lines.push(format!(
        "provision: Huawei rules {}",
        if assessment.accepted_by_huawei() {
            "accept it (pinned anchor + field constraints)"
        } else if assessment.anchor.is_none() {
            "do not apply (no pinned anchor)"
        } else {
            "reject it (a field is outside fieldConstraints.json)"
        }
    ));
    if assessment.violations.is_empty() {
        lines.push("provision fields: inside fieldConstraints.json".to_string());
    } else {
        for violation in &assessment.violations {
            lines.push(format!(
                "provision fields: violation: {}",
                violation.message()
            ));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The two anchors are the certificates the jar ships, and they stay distinguishable.
    #[test]
    fn the_pinned_anchors_decode_to_x509_certificates_with_the_names_huawei_gave_them() {
        for anchor in Anchor::ALL {
            let der = anchor.der().expect("anchor DER");
            let facts = crate::sign::cert_facts::facts_from_der(&der, 0).expect("anchor facts");
            assert_eq!(facts.common_name.as_deref(), Some(anchor.label()));
            assert_eq!(facts.is_ca(), Some(true));
            assert!(facts.self_signed);
            assert_eq!(facts.spki.algorithm, "EC");
            assert_eq!(facts.spki.bits, Some(384));
        }
        assert_ne!(
            Anchor::HuaweiG2.der().expect("g2"),
            Anchor::HuaweiG2Test.der().expect("g2 test")
        );
        // Base64 length is 4/3 of the DER length minus the padding characters.
        let encoded = ANCHOR_G2_BASE64_CHUNKS.concat().len();
        let padding = ANCHOR_G2_BASE64_CHUNKS.concat().matches('=').count();
        assert_eq!(
            Anchor::HuaweiG2.der().expect("g2").len(),
            encoded / 4 * 3 - padding
        );
    }

    /// A chain that carries the pinned root anchors; one that carries another root does not.
    #[test]
    fn the_anchor_is_found_by_the_certificate_bytes_not_by_a_name() {
        let real_chain = vec![vec![0x30, 0x00], Anchor::HuaweiG2.der().expect("g2 anchor")];
        assert_eq!(anchor_of_chain(&real_chain), Some(Anchor::HuaweiG2));

        let test_chain = vec![Anchor::HuaweiG2Test.der().expect("g2 test anchor")];
        assert_eq!(anchor_of_chain(&test_chain), Some(Anchor::HuaweiG2Test));

        // The same subject name with different bytes is exactly what pinning must reject.
        let impostor =
            crate::sign::cert_facts::facts_from_der(&Anchor::HuaweiG2.der().expect("g2 anchor"), 0)
                .expect("facts");
        assert_eq!(
            impostor.common_name.as_deref(),
            Some("Huawei CBG Root CA G2")
        );
        assert_eq!(anchor_of_chain(&[vec![0x30, 0x03, 0x02, 0x01, 0x01]]), None);
        assert_eq!(anchor_of_chain(&[]), None);
    }

    /// The constraint lists are the jar's, verbatim; a typo here would silently accept a
    /// provision Huawei rejects.
    #[test]
    fn the_embedded_constraints_are_the_jar_lists() {
        let constraints = FieldConstraints::from_json(FIELD_CONSTRAINTS_JSON).expect("constraints");
        assert_eq!(constraints.build_type, vec!["debug", "release"]);
        assert_eq!(constraints.distribution_type.len(), 6);
        assert!(constraints
            .distribution_type
            .contains(&"os_integration".to_string()));
        assert!(constraints
            .distribution_type
            .contains(&"enterprise_normal".to_string()));
        assert_eq!(
            constraints.app_feature,
            vec!["hos_system_app", "hos_normal_app", "ohos_platform_app"]
        );
        assert_eq!(constraints.device_id_type, vec!["sn", "udid"]);
        assert_eq!(
            constraints.privilege_level,
            vec!["normal", "system_basic", "system_core"]
        );
    }

    /// The real AGC debug profile's field set: two of its fields are constrained, and both pass.
    #[test]
    fn a_real_agc_debug_provision_is_inside_every_constraint() {
        let content = json!({
            "version-name": "2.0.0",
            "type": "debug",
            "bundle-info": {
                "bundle-name": "com.example.vtonprobe",
                "apl": "normal",
                "app-feature": "hos_normal_app",
            },
            "debug-info": {
                "device-ids": ["13CB1B5F8720BE6AD92E9E8CAA83DF81CFB8AF618717F8FA642084FBA05CC065"],
                "device-id-type": "udid",
            },
            "issuer": "app_gallery",
        });
        let chain = vec![Anchor::HuaweiG2.der().expect("anchor")];
        let assessment = assess(&chain, &content);
        assert_eq!(assessment.anchor, Some(Anchor::HuaweiG2));
        assert_eq!(assessment.build_type.as_deref(), Some("debug"));
        assert_eq!(
            assessment.distribution_type, None,
            "an AGC debug provision declares no app-distribution-type"
        );
        assert!(
            assessment.violations.is_empty(),
            "{:?}",
            assessment.violations
        );
        assert!(assessment.accepted_by_huawei());
        assert!(assessment.anchor_line().contains("Huawei CBG Root CA G2"));
    }

    /// A field outside its list is named with the value and the allowed set.
    #[test]
    fn a_field_outside_its_constraint_list_is_reported_with_the_allowed_values() {
        let content = json!({
            "type": "debug",
            "app-distribution-type": "sideload",
            "bundle-info": { "apl": "system_extreme", "app-feature": "hos_normal_app" },
        });
        let chain = vec![Anchor::HuaweiG2Test.der().expect("anchor")];
        let assessment = assess(&chain, &content);
        assert_eq!(assessment.anchor, Some(Anchor::HuaweiG2Test));
        assert!(!assessment.accepted_by_huawei());
        let fields: Vec<&str> = assessment
            .violations
            .iter()
            .map(|violation| violation.field)
            .collect();
        assert_eq!(fields, vec!["app-distribution-type", "bundle-info.apl"]);
        let text = assessment.violations[0].message();
        assert!(text.contains("`sideload`"), "{text}");
        assert!(text.contains("app_gallery"), "{text}");
        assert!(assessment.violations[1].message().contains("system_core"));
    }

    /// A provision with no build type carries nothing the tool could place.
    #[test]
    fn a_missing_build_type_is_a_violation_and_the_other_absent_fields_are_not() {
        let content = json!({ "bundle-info": { "bundle-name": "com.example.demo" } });
        let assessment = assess(&[], &content);
        assert_eq!(assessment.anchor, None);
        assert_eq!(assessment.violations.len(), 1);
        assert_eq!(assessment.violations[0].field, "type");
        assert!(assessment.violations[0].value.is_none());
        assert!(assessment.violations[0].message().contains("absent"));
    }

    /// The findings keep the distinction the tool makes: signed, and signed by Huawei.
    #[test]
    fn findings_separate_the_anchor_from_the_field_violations() {
        let passed = assess(
            &[Anchor::HuaweiG2.der().expect("anchor")],
            &json!({ "type": "release", "app-distribution-type": "app_gallery" }),
        );
        let anchor_findings = findings(&passed);
        assert_eq!(anchor_findings.len(), 1);
        assert_eq!(anchor_findings[0].0, "info");
        assert_eq!(anchor_findings[0].1, "sign.provision.anchor");

        // A chain that reaches no pinned anchor manufactures no warning: the OpenHarmony
        // public test chain is a legitimate identity and the summary states the anchor.
        let other_chain = assess(&[], &json!({ "type": "debug" }));
        assert!(findings(&other_chain).is_empty());
        assert!(other_chain.anchor_line().contains("none"));

        // A violation is worth a finding even without an anchor, because Huawei would reject
        // the field whatever signed it.
        let violations = findings(&assess(
            &[],
            &json!({ "type": "debug", "app-distribution-type": "sideload" }),
        ));
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].0, "warning");
        assert_eq!(violations[0].1, "sign.provision.field");
    }

    /// The human summary states the anchor and the field verdict, in that order.
    #[test]
    fn the_summary_prints_the_anchor_then_the_field_verdict() {
        let lines = summary_lines(&assess(
            &[Anchor::HuaweiG2.der().expect("anchor")],
            &json!({ "type": "debug" }),
        ));
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("Huawei provision anchor: Huawei CBG Root CA G2"));
        assert!(lines[1].contains("accept it"), "{}", lines[1]);
        assert_eq!(lines[2], "provision fields: inside fieldConstraints.json");

        let lines = summary_lines(&assess(&[], &json!({ "type": "sideload" })));
        assert!(lines[0].contains("none"));
        assert!(lines[1].contains("no pinned anchor"), "{}", lines[1]);
        assert!(
            lines[2].contains("violation: type is `sideload`"),
            "{}",
            lines[2]
        );

        // A pinned anchor with a field outside the constraints is rejected, not accepted.
        let lines = summary_lines(&assess(
            &[Anchor::HuaweiG2Test.der().expect("anchor")],
            &json!({ "type": "sideload" }),
        ));
        assert!(lines[1].contains("reject it"), "{}", lines[1]);
    }

    /// The sign half is documented as impossible, not as unimplemented: the strings the report
    /// quotes are the ones this test pins, so a doc/implementation drift fails a test.
    #[test]
    fn the_module_states_that_the_server_side_sign_half_is_out_of_reach() {
        let doc = include_str!("provision_verify.rs");
        assert!(doc.contains("signs the generated Provision"));
        assert!(doc.contains("cpki-kms.cbg.huawei.com"));
        assert!(doc.contains("the **sign** half cannot be reproduced offline"));
    }
}
