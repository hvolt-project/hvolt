//! Certificate facts: the identity a signing material names, and what that certificate is
//! allowed to sign.
//!
//! Two jobs, one file:
//!
//! * **SIG-01 — the identity.** Every signing path has to be able to say which certificate it
//!   signs with, by the fingerprint every other PKI tool prints (SHA-256, and the SHA-1 the
//!   Android/HarmonyOS keystore tools still show). The facts here are the single place that is
//!   computed, so the human summary of `sign --elf`, `sign --local` and `sign --verify-profile`
//!   cannot disagree about what "the fingerprint" means.
//! * **SIG-02 — the purpose.** `keyUsage` and `extendedKeyUsage` are the extensions that say a
//!   certificate may sign code. Nothing in the signing path used to read them: the chain check
//!   in `hapsigner` proves signatures and dates, not purpose. [`CertFacts`] exposes both, and
//!   [`super::cert_policy`] turns them into the explicit check.
//!
//! Facts only. Nothing here decides a verdict, signs, or verifies a chain: the policy module and
//! the verify paths own those decisions, and the same numbers feed all of them.
//!
//! Extension spellings follow the `hap-sign-tool` help page (`codeSignature`,
//! `certificateSignature`, `crlSignature`, ...), so a report reads like the SDK documentation of
//! the same certificate rather than like an RFC.

use std::fmt::Write as _;

use base64::Engine as _;
use der::asn1::ObjectIdentifier;
use der::Decode;
use sha2::{Digest, Sha256};
use x509_cert::ext::pkix::{BasicConstraints, ExtendedKeyUsage, KeyUsage};
use x509_cert::Certificate;

/// `extendedKeyUsage` value that allows an identity to sign code (RFC 5280 §4.2.1.12).
pub(crate) const EXT_KEY_USAGE_CODE_SIGNING: &str = "1.3.6.1.5.5.7.3.3";

/// Key usage / extended key usage OIDs, as the `hap-sign-tool` help page spells them.
const KEY_USAGE_NAMES: &[(u16, &str)] = &[
    (1 << 0, "digitalSignature"),
    (1 << 1, "nonRepudiation"),
    (1 << 2, "keyEncipherment"),
    (1 << 3, "dataEncipherment"),
    (1 << 4, "keyAgreement"),
    (1 << 5, "certificateSignature"),
    (1 << 6, "crlSignature"),
    (1 << 7, "encipherOnly"),
    (1 << 8, "decipherOnly"),
];

/// `extendedKeyUsage` OIDs, in the help page's spelling (smartCardLogin keeps its vendor OID).
const EXT_KEY_USAGE_NAMES: &[(&str, &str)] = &[
    ("1.3.6.1.5.5.7.3.1", "serverAuthentication"),
    ("1.3.6.1.5.5.7.3.2", "clientAuthentication"),
    ("1.3.6.1.5.5.7.3.3", "codeSignature"),
    ("1.3.6.1.5.5.7.3.4", "emailProtection"),
    ("1.3.6.1.5.5.7.3.5", "ipsecEndSystem"),
    ("1.3.6.1.5.5.7.3.6", "ipsecTunnel"),
    ("1.3.6.1.5.5.7.3.7", "ipsecUser"),
    ("1.3.6.1.5.5.7.3.8", "timestamp"),
    ("1.3.6.1.5.5.7.3.9", "ocspSignature"),
    ("1.3.6.1.4.1.311.20.2.2", "smartCardLogin"),
];

/// The subject public key algorithm and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpkiFacts {
    /// `RSA`, `EC` or the OID when it is neither (the two the SDK supports).
    pub(crate) algorithm: String,
    /// Modulus/curve size in bits, when the algorithm states one.
    pub(crate) bits: Option<u32>,
    /// The named curve of an EC key (`prime256v1`, `secp384r1`), when it names one.
    pub(crate) curve: Option<String>,
}

/// The `keyUsage` extension, as the bits a signing identity is judged by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyUsageFacts {
    pub(crate) digital_signature: bool,
    pub(crate) non_repudiation: bool,
    pub(crate) key_encipherment: bool,
    pub(crate) data_encipherment: bool,
    pub(crate) key_agreement: bool,
    pub(crate) key_cert_sign: bool,
    pub(crate) crl_sign: bool,
    pub(crate) encipher_only: bool,
    pub(crate) decipher_only: bool,
    /// Whether the CA marked the extension critical, as the certificate states it.
    pub(crate) critical: bool,
}

impl KeyUsageFacts {
    /// The set bits in the help page's spelling, in bit order.
    pub(crate) fn names(&self) -> Vec<&'static str> {
        let bits = [
            self.digital_signature,
            self.non_repudiation,
            self.key_encipherment,
            self.data_encipherment,
            self.key_agreement,
            self.key_cert_sign,
            self.crl_sign,
            self.encipher_only,
            self.decipher_only,
        ];
        bits.iter()
            .zip(KEY_USAGE_NAMES)
            .filter(|(set, _)| **set)
            .map(|(_, (_, name))| *name)
            .collect()
    }
}

/// The `basicConstraints` extension, when the certificate carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BasicConstraintsFacts {
    pub(crate) ca: bool,
    pub(crate) path_len: Option<u8>,
    pub(crate) critical: bool,
}

/// Everything one certificate states about itself that a signing report needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CertFacts {
    /// The RFC 4514 rendering of the subject.
    pub(crate) subject: String,
    /// The RFC 4514 rendering of the issuer.
    pub(crate) issuer: String,
    /// The subject's `commonName`, when it has one.
    pub(crate) common_name: Option<String>,
    /// The serial number, upper-case hex without separators.
    pub(crate) serial: String,
    /// `notBefore` / `notAfter` as Unix seconds.
    pub(crate) not_before: i64,
    pub(crate) not_after: i64,
    pub(crate) expired: bool,
    pub(crate) not_yet_valid: bool,
    /// The SHA-256 of the DER encoding, lower-case hex (the payload form).
    pub(crate) fingerprint_sha256: String,
    /// The SHA-1 of the DER encoding, lower-case hex (the keystore-tool form).
    pub(crate) fingerprint_sha1: String,
    pub(crate) spki: SpkiFacts,
    /// `None` when the certificate carries no `keyUsage` (v1 certificates, and some test chains).
    pub(crate) key_usage: Option<KeyUsageFacts>,
    /// The `extendedKeyUsage` purposes in the help page's spelling; `None` when absent.
    pub(crate) ext_key_usage: Option<Vec<String>>,
    /// Whether the CA marked `extendedKeyUsage` critical, when the extension is present.
    pub(crate) ext_key_usage_critical: bool,
    pub(crate) basic_constraints: Option<BasicConstraintsFacts>,
    /// Whether the certificate is signed by its own subject (a root).
    pub(crate) self_signed: bool,
}

impl CertFacts {
    /// The SHA-256 fingerprint in the colon-separated upper-case form every PKI tool prints.
    pub(crate) fn fingerprint_sha256_colon(&self) -> String {
        colon_hex(&self.fingerprint_sha256)
    }

    /// The SHA-1 fingerprint in the colon-separated upper-case form the keystore tools print.
    pub(crate) fn fingerprint_sha1_colon(&self) -> String {
        colon_hex(&self.fingerprint_sha1)
    }

    /// Whether the certificate may sign code: `Some(true)`/`Some(false)` when it states a
    /// purpose, `None` when it states none (which the OpenHarmony test chain does).
    pub(crate) fn allows_code_signing(&self) -> Option<bool> {
        self.ext_key_usage
            .as_ref()
            .map(|purposes| purposes.iter().any(|purpose| purpose == "codeSignature"))
    }

    /// Whether the certificate may produce digital signatures: the `keyUsage` bit an
    /// application certificate always sets. `None` when the certificate has no `keyUsage`.
    pub(crate) fn allows_digital_signature(&self) -> Option<bool> {
        self.key_usage.map(|usage| usage.digital_signature)
    }

    /// Whether the certificate is a CA, when its `basicConstraints` say so.
    pub(crate) fn is_ca(&self) -> Option<bool> {
        self.basic_constraints.map(|constraints| constraints.ca)
    }

    /// The one-line identity a summary prints: subject, key, fingerprints.
    pub(crate) fn identity_line(&self) -> String {
        let name = self.common_name.as_deref().unwrap_or(&self.subject);
        format!(
            "{name} ({} {} bit, sha256 {}, sha1 {})",
            self.spki.algorithm,
            self.spki
                .bits
                .map(|bits| bits.to_string())
                .unwrap_or_else(|| "?".to_string()),
            self.fingerprint_sha256_colon(),
            self.fingerprint_sha1_colon()
        )
    }
}

/// Read a certificate chain out of a PEM file (one or more blocks) or a single DER certificate.
///
/// The order is the order the file writes it: AGC/DevEco export root first, the OpenHarmony
/// test chain ships root first too, and a bare DER file is a single certificate. Callers that
/// need leaf first (the signer does) reorder themselves; this function never guesses.
pub(crate) fn chain_from_bytes(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let text = String::from_utf8_lossy(bytes);
    if text.contains(BEGIN) {
        let mut chain = Vec::new();
        let mut rest = text.as_ref();
        while let Some(begin) = rest.find(BEGIN) {
            let body = &rest[begin + BEGIN.len()..];
            let end = body
                .find(END)
                .ok_or_else(|| "a PEM certificate block has no END line".to_string())?;
            let compact: String = body[..end].split_ascii_whitespace().collect();
            let der = base64::engine::general_purpose::STANDARD
                .decode(compact.as_bytes())
                .map_err(|error| format!("a PEM certificate block is not Base64: {error}"))?;
            chain.push(der);
            rest = &body[end + END.len()..];
        }
        if chain.is_empty() {
            return Err("no PEM certificate block".to_string());
        }
        return Ok(chain);
    }
    if bytes.is_empty() {
        return Err("it is empty".to_string());
    }
    if bytes[0] != 0x30 {
        return Err(format!(
            "it is neither a PEM certificate chain nor DER (leading byte 0x{:02X})",
            bytes[0]
        ));
    }
    Ok(vec![bytes.to_vec()])
}

/// The facts of one DER certificate, judged as of `now` (Unix seconds).
pub(crate) fn facts_from_der(der: &[u8], now: i64) -> Result<CertFacts, String> {
    let certificate =
        Certificate::from_der(der).map_err(|error| format!("not an X.509 certificate: {error}"))?;
    let tbs = &certificate.tbs_certificate;
    let subject = tbs.subject.to_string();
    let issuer = tbs.issuer.to_string();
    let not_before = unix_seconds(tbs.validity.not_before.to_system_time());
    let not_after = unix_seconds(tbs.validity.not_after.to_system_time());
    let mut key_usage = None;
    let mut ext_key_usage = None;
    let mut ext_key_usage_critical = false;
    let mut basic_constraints = None;
    for extension in tbs.extensions.iter().flatten() {
        let oid = extension.extn_id.to_string();
        let value = extension.extn_value.as_bytes();
        match oid.as_str() {
            // 2.5.29.15 keyUsage
            "2.5.29.15" => {
                let usage = KeyUsage::from_der(value)
                    .map_err(|error| format!("keyUsage is not a bit string: {error}"))?;
                key_usage = Some(key_usage_facts(&usage, extension.critical));
            }
            // 2.5.29.37 extKeyUsage
            "2.5.29.37" => {
                let purposes = ExtendedKeyUsage::from_der(value)
                    .map_err(|error| format!("extendedKeyUsage is not an OID list: {error}"))?;
                ext_key_usage = Some(
                    purposes
                        .0
                        .iter()
                        .map(|oid| ext_key_usage_name(&oid.to_string()))
                        .collect(),
                );
                ext_key_usage_critical = extension.critical;
            }
            // 2.5.29.19 basicConstraints
            "2.5.29.19" => {
                let constraints = BasicConstraints::from_der(value)
                    .map_err(|error| format!("basicConstraints is not a sequence: {error}"))?;
                basic_constraints = Some(BasicConstraintsFacts {
                    ca: constraints.ca,
                    path_len: constraints.path_len_constraint,
                    critical: extension.critical,
                });
            }
            _ => {}
        }
    }
    let self_signed = subject == issuer;
    Ok(CertFacts {
        subject,
        issuer,
        common_name: common_name(&tbs.subject),
        serial: hex_upper(tbs.serial_number.as_bytes()),
        not_before,
        not_after,
        expired: now > not_after,
        not_yet_valid: now < not_before,
        fingerprint_sha256: hex_lower(&Sha256::digest(der)),
        fingerprint_sha1: hex_lower(&sha1::Sha1::digest(der)),
        spki: spki_facts(&tbs.subject_public_key_info),
        key_usage,
        ext_key_usage,
        ext_key_usage_critical,
        basic_constraints,
        self_signed,
    })
}

/// The facts of a whole chain, in the order the caller passes it.
pub(crate) fn facts_from_chain(ders: &[Vec<u8>], now: i64) -> Result<Vec<CertFacts>, String> {
    let mut facts = Vec::with_capacity(ders.len());
    for (index, der) in ders.iter().enumerate() {
        facts.push(
            facts_from_der(der, now)
                .map_err(|error| format!("certificate #{index} in the chain: {error}"))?,
        );
    }
    Ok(facts)
}

/// The leaf of a chain: the certificate no other certificate in the set was issued by.
///
/// Profiles and `.cer` files do not agree on chain order (the OpenHarmony test chain is written
/// root first, hvolt's signer wants leaf first), so the leaf is found by the chain relation, not
/// by position. A set that names no relation falls back to the first certificate.
pub(crate) fn leaf_index(facts: &[CertFacts]) -> usize {
    (0..facts.len())
        .find(|&index| {
            !facts.iter().enumerate().any(|(other, certificate)| {
                other != index && certificate.issuer == facts[index].subject
            })
        })
        .unwrap_or(0)
}

/// The current time as Unix seconds, the clock every fact in this module is judged against.
pub(crate) fn now_seconds() -> i64 {
    unix_seconds(std::time::SystemTime::now())
}

/// Unix seconds from a system time; a clock before the epoch reads as 0.
fn unix_seconds(time: std::time::SystemTime) -> i64 {
    time.duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// The `commonName` of a subject, when the name carries one.
fn common_name(name: &x509_cert::name::Name) -> Option<String> {
    const OID_COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
    name.0
        .iter()
        .flat_map(|set| set.0.iter())
        .find(|attribute| attribute.oid == OID_COMMON_NAME)
        .and_then(|attribute| std::str::from_utf8(attribute.value.value()).ok())
        .map(str::to_string)
}

/// Translate the `KeyUsage` bit flags into the facts a report states.
fn key_usage_facts(usage: &KeyUsage, critical: bool) -> KeyUsageFacts {
    use x509_cert::ext::pkix::KeyUsages as K;
    let bits = usage.0;
    KeyUsageFacts {
        digital_signature: bits.contains(K::DigitalSignature),
        non_repudiation: bits.contains(K::NonRepudiation),
        key_encipherment: bits.contains(K::KeyEncipherment),
        data_encipherment: bits.contains(K::DataEncipherment),
        key_agreement: bits.contains(K::KeyAgreement),
        key_cert_sign: bits.contains(K::KeyCertSign),
        crl_sign: bits.contains(K::CRLSign),
        encipher_only: bits.contains(K::EncipherOnly),
        decipher_only: bits.contains(K::DecipherOnly),
        critical,
    }
}

/// The help page's spelling of an extended-key-usage OID.
fn ext_key_usage_name(oid: &str) -> String {
    EXT_KEY_USAGE_NAMES
        .iter()
        .find(|(known, _)| *known == oid)
        .map(|(_, name)| (*name).to_string())
        .unwrap_or_else(|| format!("oid:{oid}"))
}

/// The public key algorithm and size, from the certificate's SubjectPublicKeyInfo.
fn spki_facts(spki: &x509_cert::spki::SubjectPublicKeyInfoOwned) -> SpkiFacts {
    const OID_RSA: &str = "1.2.840.113549.1.1.1";
    const OID_EC: &str = "1.2.840.10045.2.1";
    let oid = spki.algorithm.oid.to_string();
    if oid == OID_RSA {
        return SpkiFacts {
            algorithm: "RSA".to_string(),
            bits: rsa_modulus_bits(spki.subject_public_key.raw_bytes()),
            curve: None,
        };
    }
    if oid == OID_EC {
        let curve = spki
            .algorithm
            .parameters
            .clone()
            .and_then(|parameters| parameters.decode_as::<ObjectIdentifier>().ok())
            .map(|curve| curve.to_string());
        let bits = curve.as_deref().and_then(|curve| match curve {
            "1.2.840.10045.3.1.7" => Some(256),
            "1.3.132.0.34" => Some(384),
            "1.3.132.0.35" => Some(521),
            _ => None,
        });
        return SpkiFacts {
            algorithm: "EC".to_string(),
            bits: bits.or_else(|| ec_bits_from_point(spki.subject_public_key.raw_bytes())),
            curve: curve.map(|curve| curve_name(&curve)),
        };
    }
    SpkiFacts {
        algorithm: format!("oid:{oid}"),
        bits: None,
        curve: None,
    }
}

/// The modulus size of an RSA public key (`RSAPublicKey ::= SEQUENCE { modulus INTEGER, ... }`).
fn rsa_modulus_bits(der: &[u8]) -> Option<u32> {
    // RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }: take the sequence
    // body by its declared length, then the modulus by its own. A "skip the length bytes and
    // take what follows" walk would swallow the exponent as well, which is exactly the mistake
    // the 261-byte reading below pins.
    let body = der_tlv(der, 0x30)?;
    let modulus = der_tlv(body, 0x02)?;
    // DER integers are two's complement: a leading zero byte is the sign pad, not a bit.
    let leading_zeros = modulus.iter().take_while(|byte| **byte == 0).count();
    let significant = modulus.len().checked_sub(leading_zeros)?;
    u32::try_from(significant * 8).ok()
}

/// The content octets of one DER TLV, with the tag checked.
///
/// `bytes` starts at the tag; the length field and the declared content follow it.
fn der_tlv(bytes: &[u8], expected_tag: u8) -> Option<&[u8]> {
    let (tag, rest) = bytes.split_first()?;
    if *tag != expected_tag {
        return None;
    }
    der_body(rest)
}

/// The content octets of one DER TLV whose tag has already been read off, bounded by the
/// declared length.
///
/// `bytes` starts at the length field. Short form is the length itself; long form carries 1..=4
/// length bytes after the marker. The returned slice is exactly the declared content, so a
/// caller reading the modulus of an RSA public key stops where the integer stops instead of
/// running into the exponent.
fn der_body(bytes: &[u8]) -> Option<&[u8]> {
    let (first, rest) = bytes.split_first()?;
    if *first & 0x80 == 0 {
        return rest.get(..usize::from(*first));
    }
    let length_bytes = usize::from(*first & 0x7f);
    if length_bytes == 0 || length_bytes > 4 || rest.len() < length_bytes {
        return None;
    }
    let mut length = 0usize;
    for byte in &rest[..length_bytes] {
        length = (length << 8) | usize::from(*byte);
    }
    rest.get(length_bytes..)?.get(..length)
}

/// The bit size of an EC public key from its uncompressed point length, as a fallback.
fn ec_bits_from_point(point: &[u8]) -> Option<u32> {
    // 0x04 || X || Y: two coordinates of equal size.
    if point.first() != Some(&0x04) || (point.len() - 1) % 2 != 0 {
        return None;
    }
    let coordinate_bits = ((point.len() - 1) / 2 * 8) as u32;
    Some(coordinate_bits)
}

/// The curve name `openssl x509` prints for the OIDs the SDK material uses.
fn curve_name(oid: &str) -> String {
    match oid {
        "1.2.840.10045.3.1.7" => "prime256v1".to_string(),
        "1.3.132.0.34" => "secp384r1".to_string(),
        "1.3.132.0.35" => "secp521r1".to_string(),
        other => format!("oid:{other}"),
    }
}

/// Lower-case hex, no separators.
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Upper-case hex, no separators (the serial-number form).
fn hex_upper(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02X}");
    }
    text
}

/// The colon-separated upper-case rendering of a lower-case hex fingerprint.
pub(crate) fn colon_hex(lower_hex: &str) -> String {
    let mut text = String::with_capacity(lower_hex.len() + lower_hex.len() / 2);
    for (index, pair) in lower_hex.as_bytes().chunks(2).enumerate() {
        if index > 0 {
            text.push(':');
        }
        for byte in pair {
            text.push(char::from(*byte).to_ascii_uppercase());
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One certificate built in process: the facts layer is tested against certificates this
    /// test generates, not against files a developer happens to have.
    struct Fixture {
        ca_der: Vec<u8>,
        leaf_der: Vec<u8>,
    }

    fn fixture() -> Fixture {
        use rcgen::{
            BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
            KeyUsagePurpose,
        };
        let ca_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("ca key");
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Test Root CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];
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
            .push(DnType::CommonName, "Test App Release");
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::CodeSigning];
        let leaf = leaf_params
            .signed_by(&leaf_key, &issuer)
            .expect("leaf cert");
        Fixture {
            ca_der,
            leaf_der: leaf.der().to_vec(),
        }
    }

    #[test]
    fn fingerprints_match_the_der_the_certificate_was_read_from() {
        let f = fixture();
        let facts = facts_from_der(&f.leaf_der, 0).expect("leaf facts");
        assert_eq!(
            facts.fingerprint_sha256,
            hex_lower(&Sha256::digest(&f.leaf_der))
        );
        assert_eq!(
            facts.fingerprint_sha1,
            hex_lower(&sha1::Sha1::digest(&f.leaf_der))
        );
        // The colon form is the same bytes, upper-case, two digits per group.
        assert_eq!(
            facts.fingerprint_sha256_colon(),
            facts
                .fingerprint_sha256
                .to_ascii_uppercase()
                .as_bytes()
                .chunks(2)
                .map(|pair| std::str::from_utf8(pair).expect("hex").to_string())
                .collect::<Vec<String>>()
                .join(":")
        );
        assert_eq!(facts.fingerprint_sha256_colon().len(), 32 * 3 - 1);
        assert_eq!(facts.fingerprint_sha1_colon().len(), 20 * 3 - 1);
    }

    #[test]
    fn a_leaf_names_its_code_signing_purpose_and_its_issuer() {
        let f = fixture();
        let facts = facts_from_der(&f.leaf_der, 0).expect("leaf facts");
        assert_eq!(facts.common_name.as_deref(), Some("Test App Release"));
        assert_eq!(facts.allows_code_signing(), Some(true));
        assert_eq!(facts.allows_digital_signature(), Some(true));
        assert_eq!(facts.is_ca(), None, "a leaf states no basicConstraints");
        assert_eq!(facts.spki.algorithm, "EC");
        assert_eq!(facts.spki.bits, Some(256));
        assert_eq!(facts.spki.curve.as_deref(), Some("prime256v1"));
        assert!(!facts.self_signed);
        assert!(facts.issuer.contains("Test Root CA"), "{}", facts.issuer);
    }

    #[test]
    fn a_ca_states_basic_constraints_and_certificate_signing() {
        let f = fixture();
        let facts = facts_from_der(&f.ca_der, 0).expect("ca facts");
        assert_eq!(facts.is_ca(), Some(true));
        assert!(facts.self_signed);
        assert_eq!(facts.spki.bits, Some(384));
        assert_eq!(facts.spki.curve.as_deref(), Some("secp384r1"));
        let usage = facts.key_usage.expect("keyUsage");
        assert!(usage.key_cert_sign);
        assert!(usage.crl_sign);
        assert_eq!(
            usage.names(),
            vec!["digitalSignature", "certificateSignature", "crlSignature"]
        );
    }

    #[test]
    fn the_chain_leaf_is_found_by_the_chain_relation_not_by_position() {
        let f = fixture();
        // The OpenHarmony test chain is written root first; the leaf is still the leaf.
        let root_first = vec![f.ca_der.clone(), f.leaf_der.clone()];
        let facts = facts_from_chain(&root_first, 0).expect("chain facts");
        assert_eq!(leaf_index(&facts), 1);
        let leaf_first = vec![f.leaf_der.clone(), f.ca_der.clone()];
        let facts = facts_from_chain(&leaf_first, 0).expect("chain facts");
        assert_eq!(leaf_index(&facts), 0);
    }

    #[test]
    fn a_pem_chain_is_read_in_file_order_and_der_as_one_certificate() {
        let f = fixture();
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n\
             -----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            wrap(&f.ca_der),
            wrap(&f.leaf_der)
        );
        let chain = chain_from_bytes(pem.as_bytes()).expect("pem chain");
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0], f.ca_der);
        assert_eq!(chain[1], f.leaf_der);

        let single = chain_from_bytes(&f.leaf_der).expect("der certificate");
        assert_eq!(single, vec![f.leaf_der.clone()]);
    }

    #[test]
    fn an_empty_or_foreign_file_is_named_not_guessed() {
        assert!(chain_from_bytes(b"").unwrap_err().contains("empty"));
        assert!(chain_from_bytes(b"\x00\x01").unwrap_err().contains("0x00"));
        assert!(chain_from_bytes(b"-----BEGIN CERTIFICATE-----\nzz\n")
            .unwrap_err()
            .contains("END"));
        let pem = "-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydA==\n-----END CERTIFICATE-----\n";
        assert!(
            chain_from_bytes(pem.as_bytes())
                .expect("base64 block")
                .len()
                == 1
        );
        assert!(facts_from_der(b"not a certificate", 0)
            .unwrap_err()
            .contains("X.509"));
    }

    #[test]
    fn validity_is_judged_at_the_instant_the_caller_passes() {
        let f = fixture();
        let facts = facts_from_der(&f.leaf_der, 0).expect("leaf facts");
        assert!(!facts.expired);
        assert!(facts.not_before > 0);
        // A clock after notAfter reads the same certificate as expired.
        let later = facts_from_der(&f.leaf_der, facts.not_after + 1).expect("leaf facts");
        assert!(later.expired);
        assert!(
            facts_from_der(&f.leaf_der, facts.not_before - 1)
                .expect("leaf facts")
                .not_yet_valid
        );
    }

    #[test]
    fn certificate_purpose_names_follow_the_sdk_help_page_spelling() {
        assert_eq!(ext_key_usage_name("1.3.6.1.5.5.7.3.3"), "codeSignature");
        assert_eq!(
            ext_key_usage_name("1.3.6.1.5.5.7.3.1"),
            "serverAuthentication"
        );
        assert_eq!(ext_key_usage_name("1.2.3.4"), "oid:1.2.3.4");
    }

    #[test]
    fn an_rsa_modulus_is_measured_without_the_der_sign_pad() {
        // RSAPublicKey ::= SEQUENCE { INTEGER modulus, INTEGER exponent }: a 2048-bit modulus is
        // 256 bytes plus the leading zero DER writes for a positive integer.
        let mut modulus = vec![0x00u8, 0x80];
        modulus.extend(std::iter::repeat_n(0x11u8, 255));
        let public_key = rsa_public_key_der(&modulus);
        assert_eq!(
            rsa_modulus_bits(&public_key),
            Some(2048),
            "the modulus is bounded by its own INTEGER length, not by the end of the sequence"
        );

        // A modulus whose top bit is clear needs no padding: same bits, one byte fewer.
        let unpadded: Vec<u8> = modulus[1..].to_vec();
        let public_key = rsa_public_key_der(&unpadded);
        assert_eq!(rsa_modulus_bits(&public_key), Some(2048));

        // 3072 and 4096 bits scale the same way.
        let modulus_3072 = vec![0x11u8; 384];
        assert_eq!(
            rsa_modulus_bits(&rsa_public_key_der(&modulus_3072)),
            Some(3072)
        );
        assert_eq!(rsa_modulus_bits(b"\x02\x01\x01"), None);
        assert_eq!(rsa_modulus_bits(b""), None);
    }

    /// Encode `RSAPublicKey ::= SEQUENCE { modulus INTEGER, publicExponent INTEGER }` by hand,
    /// with the DER length fields the parser has to walk.
    fn rsa_public_key_der(modulus: &[u8]) -> Vec<u8> {
        let integer = |bytes: &[u8]| {
            let mut out = vec![0x02u8];
            push_der_length(&mut out, bytes.len());
            out.extend(bytes);
            out
        };
        let mut body = integer(modulus);
        body.extend(integer(&[0x01, 0x00, 0x01]));
        let mut out = vec![0x30u8];
        push_der_length(&mut out, body.len());
        out.extend(body);
        out
    }

    /// A DER body is bounded by its declared length, in both length forms.
    #[test]
    fn a_der_body_ends_where_its_length_says_it_ends() {
        // Short form: tag, one length byte, three content bytes, then a byte that belongs to
        // the next element.
        assert_eq!(
            der_body(&[0x03, 0xaa, 0xbb, 0xcc, 0xdd]),
            Some(&[0xaa, 0xbb, 0xcc][..])
        );
        // Long form: 0x82 says two length bytes follow (0x01 0x02 = 258).
        let mut long = vec![0x82, 0x01, 0x02];
        long.extend(std::iter::repeat_n(0x11u8, 258));
        long.push(0xff);
        let body = der_body(&long).expect("258 content bytes");
        assert_eq!(body.len(), 258);
        assert_eq!(body[257], 0x11);
        // A declared length longer than the input is refused, not guessed.
        assert_eq!(der_body(&[0x82, 0x01, 0x02, 0x00]), None);
        assert_eq!(der_body(&[0x85, 0x00, 0x00, 0x00, 0x00, 0x01]), None);
        assert_eq!(der_body(&[]), None);
    }

    /// DER length: short form below 128, long form above (the case a 2048-bit key hits).
    fn push_der_length(out: &mut Vec<u8>, length: usize) {
        if length < 0x80 {
            out.push(length as u8);
        } else {
            let bytes = (length as u32).to_be_bytes();
            let start = bytes.iter().position(|byte| *byte != 0).unwrap_or(3);
            out.push(0x80 | (4 - start) as u8);
            out.extend(&bytes[start..]);
        }
    }

    #[test]
    fn the_identity_line_carries_both_fingerprints_and_the_key_size() {
        let f = fixture();
        let facts = facts_from_der(&f.leaf_der, 0).expect("leaf facts");
        let line = facts.identity_line();
        assert!(line.contains("Test App Release"), "{line}");
        assert!(line.contains("EC 256 bit"), "{line}");
        assert!(line.contains(&facts.fingerprint_sha256_colon()), "{line}");
        assert!(line.contains(&facts.fingerprint_sha1_colon()), "{line}");
    }

    /// Base64 of a DER blob in PEM-width lines.
    fn wrap(der: &[u8]) -> String {
        let text = base64::engine::general_purpose::STANDARD.encode(der);
        text.as_bytes()
            .chunks(64)
            .map(|line| std::str::from_utf8(line).expect("base64").to_string())
            .collect::<Vec<String>>()
            .join("\n")
    }
}
