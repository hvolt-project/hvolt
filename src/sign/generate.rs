//! generate: the creation half of the signing-material toolchain (SIG-01 / SIG-02).
//!
//! The read half lives in `materials` / `cert_facts` / `cert_policy`, which report what a
//! supplied material says. This module creates that material, in process: no JRE, no
//! `keytool`, no subprocess.
//!
//! Six recipes, matching the `hap-sign-tool.jar` family the capability matrix names:
//!
//! * `keypair` — RSA 2048/3072/4096 (`rsa`) and NIST P-256/P-384 (rcgen over ring); writes a PKCS#8 private key and the SPKI public key.
//! * `csr` — PKCS#10 for either kind: EC through rcgen's `CertificateParams::serialize_request`, RSA assembled from `x509-cert`'s request types and signed with PKCS#1 v1.5 (SHA-256, the `SHA256withRSA` arm).
//! * `ca` — a two-level chain: a self-signed root and the intermediate it signs.
//! * `app-cert`, `profile-cert`, `cert` — a leaf certificate issued by the stored intermediate, written as the leaf key, the leaf certificate and the leaf-first chain (`--cert`'s input).
//!
//! Upstream is the option surface those tools document (`generate-keypair -keyAlg RSA|ECC
//! -keySize …`, `generate-csr -signAlg SHA256withRSA|SHA384withRSA|SHA256withECDSA|
//! SHA384withECDSA`, `generate-ca -keyAlg -keySize -subject -validity`, the three
//! `generate-*-cert` verbs with `-outForm cert|certChain`). The algorithm names and the
//! `cert|certChain` output split are reproduced; the option *spelling* is hvolt's own
//! (`--generate <recipe>`), because the reference spells the recipe as a subcommand.
//!
//! Boundaries, recorded honestly rather than papered over:
//!
//! * A CA whose own key is RSA is not supported: X.509 `TBSCertificate` signing here goes
//!   through rcgen, whose ring backend signs EC/Ed25519 only. RSA keys can still be
//!   generated and can be the *subject* of a certificate (the EC CA signs them), which is
//!   the arm the tests pin.
//! * `csr` for an RSA key signs with SHA-256 (`SHA256withRSA`). The SHA-384 variants are a
//!   signature parameter upstream; the digest choice does not change the CSR shape.
//! * `generate-profile-cert` marks its leaf `extendedKeyUsage = codeSigning`, the purpose the
//!   in-tree `cert_policy` check accepts for both packages and profiles. Huawei's own
//!   profile-signing OID (1.3.6.1.4.1.2011.2.376.1.3) is not emitted: it is a server-side
//!   identity, and a locally issued certificate carrying it would claim an authority this
//!   build does not have.
//! * No PKCS#12 bundle is written. hapsigner (the in-tree keystore consumer) reads PBES2 /
//!   AES-256-CBC or plain safe bags; the `p12` crate in this dependency set can only write the
//!   PKCS#12-PBE (SHA-1 + 3DES) form, which its own encoder and hapsigner's legacy encoding
//!   disagree on (measured: `sign --materials --p12` on a generated bundle reports
//!   `shrouded key decryption failed for PBES2 and PKCS#12 PBE; no private key found`). Writing
//!   PBES2 needs AES/CBC/PBKDF2 primitives that are not direct dependencies, and `Cargo.toml`
//!   is outside this change's write scope. The certificate files this recipe writes are the
//!   `--cert` half of the same material set and are what `sign --materials --cert` reads back.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use base64::Engine as _;
use der::asn1::{Any, BitString};
use der::oid::ObjectIdentifier;
use der::{Decode, Encode};
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, PublicKeyData,
    PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_RSA_SHA256,
};
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::Pkcs1v15Sign;
use sha2::{Digest, Sha256};
use x509_cert::name::Name;
use x509_cert::request::{CertReq, CertReqInfo, Version};
use x509_cert::spki::{AlgorithmIdentifierOwned, SubjectPublicKeyInfoOwned};

use crate::sign::cert_facts::{self, CertFacts};

/// Default subject of an issued leaf certificate.
pub(crate) const DEFAULT_CERT_SUBJECT: &str = "CN=hvolt Local Signer,O=HVolt,C=CN";
/// Default subject of the generated root CA.
pub(crate) const DEFAULT_CA_SUBJECT: &str = "CN=hvolt Local CA,O=HVolt,C=CN";

const SHA256_WITH_RSA: &str = "1.2.840.113549.1.1.11";
const ECDSA_WITH_SHA256: &str = "1.2.840.10045.4.3.2";
const ECDSA_WITH_SHA384: &str = "1.2.840.10045.4.3.3";
const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";

/// The key algorithms the reference's `-keyAlg`/`-keySize` pair names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyAlgorithm {
    Rsa2048,
    Rsa3072,
    Rsa4096,
    EcP256,
    EcP384,
}

impl KeyAlgorithm {
    /// Parse the CLI spelling. Both `rsa-2048` and the reference's `RSA`/`2048` split map here.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let normalised = text.trim().to_ascii_lowercase();
        match normalised.as_str() {
            "rsa-2048" | "rsa2048" | "rsa_2048" => Ok(Self::Rsa2048),
            "rsa-3072" | "rsa3072" | "rsa_3072" => Ok(Self::Rsa3072),
            "rsa-4096" | "rsa4096" | "rsa_4096" => Ok(Self::Rsa4096),
            "ec-p256" | "ecc-p256" | "nist-p-256" | "p256" => Ok(Self::EcP256),
            "ec-p384" | "ecc-p384" | "nist-p-384" | "p384" => Ok(Self::EcP384),
            _ => Err(format!(
                "unknown key algorithm '{text}' (expected rsa-2048, rsa-3072, rsa-4096, \
                 ec-p256 or ec-p384)"
            )),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Rsa2048 => "rsa-2048",
            Self::Rsa3072 => "rsa-3072",
            Self::Rsa4096 => "rsa-4096",
            Self::EcP256 => "ec-p256",
            Self::EcP384 => "ec-p384",
        }
    }

    pub(crate) fn bits(self) -> u32 {
        match self {
            Self::Rsa2048 => 2048,
            Self::Rsa3072 => 3072,
            Self::Rsa4096 => 4096,
            Self::EcP256 => 256,
            Self::EcP384 => 384,
        }
    }

    pub(crate) fn is_rsa(self) -> bool {
        matches!(self, Self::Rsa2048 | Self::Rsa3072 | Self::Rsa4096)
    }

    fn ec_algorithm(self) -> Result<&'static rcgen::SignatureAlgorithm, String> {
        match self {
            Self::EcP256 => Ok(&PKCS_ECDSA_P256_SHA256),
            Self::EcP384 => Ok(&PKCS_ECDSA_P384_SHA384),
            other => Err(format!("{} is not an EC algorithm", other.label())),
        }
    }
}

/// One generated key pair, kept alongside the handles that can sign with it.
pub(crate) struct KeyMaterial {
    pub(crate) private_der: Vec<u8>,
    pub(crate) public_spki_der: Vec<u8>,
    ec: Option<KeyPair>,
    rsa: Option<rsa::RsaPrivateKey>,
}

impl KeyMaterial {
    pub(crate) fn private_pem(&self) -> String {
        pem_encode("PRIVATE KEY", &self.private_der)
    }

    pub(crate) fn public_pem(&self) -> String {
        pem_encode("PUBLIC KEY", &self.public_spki_der)
    }

    pub(crate) fn spki_sha256(&self) -> String {
        cert_facts::hex_lower(&Sha256::digest(&self.public_spki_der))
    }
}

/// Generate a key pair in process.
pub(crate) fn generate_key(algorithm: KeyAlgorithm) -> Result<KeyMaterial, String> {
    if algorithm.is_rsa() {
        let mut rng = rand::rngs::OsRng;
        let key = rsa::RsaPrivateKey::new(&mut rng, algorithm.bits() as usize)
            .map_err(|error| format!("generate {}: {error}", algorithm.label()))?;
        let private_der = key
            .to_pkcs8_der()
            .map_err(|error| format!("encode {} private key: {error}", algorithm.label()))?
            .as_bytes()
            .to_vec();
        let public_spki_der = key
            .to_public_key()
            .to_public_key_der()
            .map_err(|error| format!("encode {} public key: {error}", algorithm.label()))?
            .as_bytes()
            .to_vec();
        Ok(KeyMaterial {
            private_der,
            public_spki_der,
            ec: None,
            rsa: Some(key),
        })
    } else {
        let ec = KeyPair::generate_for(algorithm.ec_algorithm()?)
            .map_err(|error| format!("generate {}: {error}", algorithm.label()))?;
        Ok(KeyMaterial {
            private_der: ec.serialize_der(),
            public_spki_der: ec.subject_public_key_info(),
            ec: Some(ec),
            rsa: None,
        })
    }
}

/// Load a private key the recipes wrote earlier (EC PKCS#8, or RSA PKCS#8/PKCS#1 PEM).
pub(crate) fn load_key(path: &Path) -> Result<KeyMaterial, String> {
    let pem = std::fs::read_to_string(path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    // rcgen parses PKCS#8 RSA keys too, so only take this branch when the curve is one of
    // the two EC algorithms this build generates; an RSA key falls through below.
    if let Ok(ec) = KeyPair::from_pem(&pem) {
        let ec_algorithm = ec.algorithm();
        if ec_algorithm == &PKCS_ECDSA_P256_SHA256 || ec_algorithm == &PKCS_ECDSA_P384_SHA384 {
            return Ok(KeyMaterial {
                private_der: ec.serialize_der(),
                public_spki_der: ec.subject_public_key_info(),
                ec: Some(ec),
                rsa: None,
            });
        }
    }
    let key = rsa::RsaPrivateKey::from_pkcs8_pem(&pem).map_err(|error| {
        format!(
            "{}: neither a supported EC key nor an RSA private key ({error})",
            path.display()
        )
    })?;
    let bits = key.n().bits() as u32;
    let algorithm = match bits {
        2048 => KeyAlgorithm::Rsa2048,
        3072 => KeyAlgorithm::Rsa3072,
        4096 => KeyAlgorithm::Rsa4096,
        _ => {
            return Err(format!(
                "{}: RSA modulus is {bits} bits (expected 2048, 3072 or 4096)",
                path.display()
            ))
        }
    };
    let private_der = key
        .to_pkcs8_der()
        .map_err(|error| format!("encode {} private key: {error}", algorithm.label()))?
        .as_bytes()
        .to_vec();
    let public_spki_der = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|error| format!("encode {} public key: {error}", algorithm.label()))?
        .as_bytes()
        .to_vec();
    Ok(KeyMaterial {
        private_der,
        public_spki_der,
        ec: None,
        rsa: Some(key),
    })
}

/// A PKCS#10 request and what its own signature says.
pub(crate) struct CsrMaterial {
    pub(crate) pem: String,
    pub(crate) verification: CsrVerification,
}

/// The signature algorithm a CSR names, and whether this build could verify it.
pub(crate) struct CsrVerification {
    pub(crate) algorithm: &'static str,
    pub(crate) verified: bool,
}

/// Build a PKCS#10 certificate request for `key`.
pub(crate) fn generate_csr(key: &KeyMaterial, subject: &str) -> Result<CsrMaterial, String> {
    if let Some(ec) = &key.ec {
        let mut params = CertificateParams::new(Vec::<String>::new())
            .map_err(|error| format!("certificate params: {error}"))?;
        params.distinguished_name = distinguished_name(subject)?;
        let request = params
            .serialize_request(ec)
            .map_err(|error| format!("build CSR: {error}"))?;
        let der = request.der().to_vec();
        let verification = verify_csr(&der)?;
        Ok(CsrMaterial {
            pem: request
                .pem()
                .map_err(|error| format!("encode CSR PEM: {error}"))?,
            verification,
        })
    } else {
        let rsa = key
            .rsa
            .as_ref()
            .ok_or_else(|| "RSA key material carries no signing key".to_string())?;
        let subject_name =
            Name::from_str(subject).map_err(|error| format!("subject '{subject}': {error}"))?;
        let public_key = SubjectPublicKeyInfoOwned::from_key(rsa.to_public_key())
            .map_err(|error| format!("encode RSA public key: {error}"))?;
        let info = CertReqInfo {
            version: Version::V1,
            subject: subject_name,
            public_key,
            attributes: Default::default(),
        };
        let signed_bytes = info
            .to_der()
            .map_err(|error| format!("encode certificationRequestInfo: {error}"))?;
        let digest = Sha256::digest(&signed_bytes);
        let signature = rsa
            .sign(Pkcs1v15Sign::new::<Sha256>(), &digest)
            .map_err(|error| format!("sign CSR: {error}"))?;
        let request = CertReq {
            info,
            algorithm: AlgorithmIdentifierOwned {
                oid: ObjectIdentifier::new_unwrap(SHA256_WITH_RSA),
                parameters: Some(Any::null()),
            },
            signature: BitString::from_bytes(&signature)
                .map_err(|error| format!("encode CSR signature: {error}"))?,
        };
        let der = request
            .to_der()
            .map_err(|error| format!("encode certificationRequest: {error}"))?;
        let verification = verify_csr(&der)?;
        Ok(CsrMaterial {
            pem: pem_encode("CERTIFICATE REQUEST", &der),
            verification,
        })
    }
}

/// Verify a CSR's self-signature where this build has the primitive; parse it always.
fn verify_csr(der: &[u8]) -> Result<CsrVerification, String> {
    let request =
        CertReq::from_der(der).map_err(|error| format!("parse certificationRequest: {error}"))?;
    let signed_bytes = request
        .info
        .to_der()
        .map_err(|error| format!("re-encode certificationRequestInfo: {error}"))?;
    let signature = request
        .signature
        .as_bytes()
        .ok_or_else(|| "CSR signature is not octet-aligned".to_string())?;
    let oid = request.algorithm.oid.to_string();
    match oid.as_str() {
        SHA256_WITH_RSA => {
            let public = rsa::RsaPublicKey::from_pkcs1_der(
                request.info.public_key.subject_public_key.raw_bytes(),
            )
            .map_err(|error| format!("decode RSA public key from CSR: {error}"))?;
            let digest = Sha256::digest(&signed_bytes);
            public
                .verify(Pkcs1v15Sign::new::<Sha256>(), &digest, signature)
                .map_err(|error| format!("CSR signature does not verify: {error}"))?;
            Ok(CsrVerification {
                algorithm: "SHA256withRSA",
                verified: true,
            })
        }
        ECDSA_WITH_SHA256 => {
            use p256::ecdsa::signature::Verifier as _;
            let verifying_key = p256::ecdsa::VerifyingKey::from_sec1_bytes(
                request.info.public_key.subject_public_key.raw_bytes(),
            )
            .map_err(|error| format!("decode P-256 public key from CSR: {error}"))?;
            let parsed = p256::ecdsa::Signature::from_der(signature)
                .map_err(|error| format!("decode ECDSA CSR signature: {error}"))?;
            verifying_key
                .verify(&signed_bytes, &parsed)
                .map_err(|error| format!("CSR signature does not verify: {error}"))?;
            Ok(CsrVerification {
                algorithm: "SHA256withECDSA",
                verified: true,
            })
        }
        ECDSA_WITH_SHA384 => Ok(CsrVerification {
            algorithm: "SHA384withECDSA",
            verified: false,
        }),
        other => Err(format!("CSR names signature algorithm OID {other}")),
    }
}

/// What the recipes write under the output directory.
#[derive(Clone, Debug)]
pub(crate) struct CaPaths {
    pub(crate) root_key: PathBuf,
    pub(crate) root_cert: PathBuf,
    pub(crate) intermediate_key: PathBuf,
    pub(crate) intermediate_cert: PathBuf,
    pub(crate) chain: PathBuf,
}

/// The on-disk half of a two-level CA, so a later invocation can issue leaves.
#[derive(serde::Serialize, serde::Deserialize)]
struct CaRecord {
    root_subject: String,
    intermediate_subject: String,
    algorithm: String,
    days: u32,
    not_before_day: i64,
}

/// A loaded or freshly generated root + intermediate chain.
pub(crate) struct CaMaterial {
    pub(crate) root_cert_der: Vec<u8>,
    pub(crate) intermediate_cert_der: Vec<u8>,
    pub(crate) root_cert_pem: String,
    pub(crate) intermediate_cert_pem: String,
    record: CaRecord,
    intermediate_params: CertificateParams,
    root_key: KeyPair,
    intermediate_key: KeyPair,
}

impl CaMaterial {
    /// Generate a self-signed root and an intermediate it signs.
    pub(crate) fn generate(
        subject: &str,
        algorithm: KeyAlgorithm,
        days: u32,
    ) -> Result<Self, String> {
        if algorithm.is_rsa() {
            return Err(format!(
                "generate-ca needs an EC key: {} cannot sign a certificate here (rcgen signs \
                 through ring, which has no RSA signer); use --generate-alg ec-p256 or ec-p384",
                algorithm.label()
            ));
        }
        let not_before_day = now_days();
        let root_key = KeyPair::generate_for(algorithm.ec_algorithm()?)
            .map_err(|error| format!("generate root key: {error}"))?;
        let mut root_params = ca_params(subject, false, not_before_day, days)?;
        root_params.distinguished_name = distinguished_name(subject)?;
        let root_cert = root_params
            .self_signed(&root_key)
            .map_err(|error| format!("self-sign root certificate: {error}"))?;

        let intermediate_subject = intermediate_subject(subject);
        let intermediate_key = KeyPair::generate_for(algorithm.ec_algorithm()?)
            .map_err(|error| format!("generate intermediate key: {error}"))?;
        let mut intermediate_params = ca_params(&intermediate_subject, true, not_before_day, days)?;
        intermediate_params.distinguished_name = distinguished_name(&intermediate_subject)?;
        let issuer = Issuer::from_params(&root_params, &root_key);
        let intermediate_cert = intermediate_params
            .signed_by(&intermediate_key, &issuer)
            .map_err(|error| format!("sign intermediate certificate: {error}"))?;

        Ok(CaMaterial {
            root_cert_der: root_cert.der().to_vec(),
            intermediate_cert_der: intermediate_cert.der().to_vec(),
            root_cert_pem: root_cert.pem(),
            intermediate_cert_pem: intermediate_cert.pem(),
            record: CaRecord {
                root_subject: subject.to_string(),
                intermediate_subject,
                algorithm: algorithm.label().to_string(),
                days,
                not_before_day,
            },
            intermediate_params,
            root_key,
            intermediate_key,
        })
    }

    /// Write the chain and the metadata a later invocation reloads.
    pub(crate) fn save(&self, dir: &Path) -> Result<CaPaths, String> {
        let ca_dir = dir.join("ca");
        let paths = CaPaths {
            root_key: ca_dir.join("root.key.pem"),
            root_cert: ca_dir.join("root.cert.pem"),
            intermediate_key: ca_dir.join("intermediate.key.pem"),
            intermediate_cert: ca_dir.join("intermediate.cert.pem"),
            chain: ca_dir.join("chain.pem"),
        };
        write_private(&paths.root_key, self.root_key.serialize_pem().as_bytes())?;
        write_file(&paths.root_cert, self.root_cert_pem.as_bytes())?;
        write_private(
            &paths.intermediate_key,
            self.intermediate_key.serialize_pem().as_bytes(),
        )?;
        write_file(
            &paths.intermediate_cert,
            self.intermediate_cert_pem.as_bytes(),
        )?;
        let chain = format!("{}{}", self.intermediate_cert_pem, self.root_cert_pem);
        write_file(&paths.chain, chain.as_bytes())?;
        let record = serde_json::to_string_pretty(&self.record)
            .map_err(|error| format!("encode ca.json: {error}"))?;
        write_file(&ca_dir.join("ca.json"), record.as_bytes())?;
        Ok(paths)
    }

    /// Reload a chain written by [`CaMaterial::save`].
    pub(crate) fn load(dir: &Path) -> Result<Self, String> {
        let ca_dir = dir.join("ca");
        let record_path = ca_dir.join("ca.json");
        let record_text = std::fs::read_to_string(&record_path).map_err(|error| {
            format!(
                "read {}: {error}; run `hvolt sign --generate ca` first",
                record_path.display()
            )
        })?;
        let record: CaRecord = serde_json::from_str(&record_text)
            .map_err(|error| format!("parse {}: {error}", record_path.display()))?;
        let algorithm = KeyAlgorithm::parse(&record.algorithm)?;
        if algorithm.is_rsa() {
            return Err(format!(
                "{}: stored CA algorithm {} cannot sign certificates",
                record_path.display(),
                record.algorithm
            ));
        }
        let root_key = load_ec_key(&ca_dir.join("root.key.pem"))?;
        let intermediate_key = load_ec_key(&ca_dir.join("intermediate.key.pem"))?;
        let root_cert_pem = read_text(&ca_dir.join("root.cert.pem"))?;
        let intermediate_cert_pem = read_text(&ca_dir.join("intermediate.cert.pem"))?;
        let intermediate_params = ca_params(
            &record.intermediate_subject,
            true,
            record.not_before_day,
            record.days,
        )?;
        Ok(CaMaterial {
            root_cert_der: pem_to_der(&root_cert_pem)?,
            intermediate_cert_der: pem_to_der(&intermediate_cert_pem)?,
            root_cert_pem,
            intermediate_cert_pem,
            record,
            intermediate_params,
            root_key,
            intermediate_key,
        })
    }

    /// Issue a leaf certificate and the PKCS#12 bundle that carries its key.
    pub(crate) fn issue(
        &self,
        kind: CertKind,
        subject: &str,
        leaf_algorithm: KeyAlgorithm,
        days: u32,
    ) -> Result<IssuedMaterial, String> {
        let key = generate_key(leaf_algorithm)?;
        let mut params = CertificateParams::new(Vec::<String>::new())
            .map_err(|error| format!("certificate params: {error}"))?;
        params.distinguished_name = distinguished_name(subject)?;
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = kind.extended_key_usages();
        params.use_authority_key_identifier_extension = true;
        let not_before_day = now_days();
        set_validity(&mut params, not_before_day, days);
        let issuer = Issuer::from_params(&self.intermediate_params, &self.intermediate_key);
        let certificate = if let Some(ec) = &key.ec {
            params.signed_by(ec, &issuer)
        } else {
            let subject_key = RsaSubjectKey::from_spki(&key.public_spki_der)?;
            params.signed_by(&subject_key, &issuer)
        }
        .map_err(|error| format!("sign {} certificate: {error}", kind.label()))?;
        let cert_der = certificate.der().to_vec();
        let chain_pem = format!(
            "{}{}{}",
            certificate.pem(),
            self.intermediate_cert_pem,
            self.root_cert_pem
        );
        let facts = cert_facts::facts_from_der(&cert_der, cert_facts::now_seconds())?;
        let chain = cert_facts::chain_from_bytes(chain_pem.as_bytes())?;
        let chain_facts = cert_facts::facts_from_chain(&chain, cert_facts::now_seconds())?;
        Ok(IssuedMaterial {
            key,
            cert_pem: certificate.pem(),
            chain_pem,
            facts,
            chain_facts,
        })
    }
}

/// The three `generate-*-cert` verbs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CertKind {
    App,
    Profile,
    Custom,
}

impl CertKind {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        match text {
            "app-cert" => Ok(Self::App),
            "profile-cert" => Ok(Self::Profile),
            "cert" => Ok(Self::Custom),
            _ => Err(format!(
                "unknown certificate recipe '{text}' (expected app-cert, profile-cert or cert)"
            )),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::App => "app-cert",
            Self::Profile => "profile-cert",
            Self::Custom => "cert",
        }
    }

    fn file_stem(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Profile => "profile",
            Self::Custom => "custom",
        }
    }

    fn extended_key_usages(self) -> Vec<ExtendedKeyUsagePurpose> {
        match self {
            // The local check accepts `codeSigning` for packages and profiles alike; the
            // Huawei profile-signing OID is a server identity and is deliberately not claimed.
            Self::App | Self::Profile | Self::Custom => {
                vec![ExtendedKeyUsagePurpose::CodeSigning]
            }
        }
    }
}

/// One issued leaf plus the PKCS#12 that carries it.
pub(crate) struct IssuedMaterial {
    pub(crate) key: KeyMaterial,
    pub(crate) cert_pem: String,
    pub(crate) chain_pem: String,
    pub(crate) facts: CertFacts,
    pub(crate) chain_facts: Vec<CertFacts>,
}

/// `--generate keypair`'s result.
pub(crate) struct KeypairOutput {
    pub(crate) algorithm: KeyAlgorithm,
    pub(crate) key_path: PathBuf,
    pub(crate) public_path: PathBuf,
    pub(crate) spki_sha256: String,
}

/// `--generate csr`'s result.
pub(crate) struct CsrOutput {
    pub(crate) algorithm: KeyAlgorithm,
    pub(crate) subject: String,
    pub(crate) path: PathBuf,
    pub(crate) verification: CsrVerification,
}

/// `--generate ca`'s result.
pub(crate) struct CaOutput {
    pub(crate) algorithm: KeyAlgorithm,
    pub(crate) paths: CaPaths,
    pub(crate) root: CertFacts,
    pub(crate) intermediate: CertFacts,
}

/// `--generate app-cert|profile-cert|cert`'s result.
pub(crate) struct IssuedOutput {
    pub(crate) kind: CertKind,
    pub(crate) algorithm: KeyAlgorithm,
    pub(crate) key_path: PathBuf,
    pub(crate) cert_path: PathBuf,
    pub(crate) chain_path: PathBuf,
    pub(crate) facts: CertFacts,
    pub(crate) chain_facts: Vec<CertFacts>,
}

/// Write the key pair recipe: `<dir>/keypair/<alg>.{key,pub}.pem`.
pub(crate) fn keypair(dir: &Path, algorithm: KeyAlgorithm) -> Result<KeypairOutput, String> {
    let key = generate_key(algorithm)?;
    let key_dir = dir.join("keypair");
    let key_path = key_dir.join(format!("{}.key.pem", algorithm.label()));
    let public_path = key_dir.join(format!("{}.pub.pem", algorithm.label()));
    write_private(&key_path, key.private_pem().as_bytes())?;
    write_file(&public_path, key.public_pem().as_bytes())?;
    Ok(KeypairOutput {
        algorithm,
        key_path,
        public_path,
        spki_sha256: key.spki_sha256(),
    })
}

/// Write the CSR recipe, reading the key `keypair` wrote for the same algorithm.
pub(crate) fn csr(
    dir: &Path,
    subject: Option<&str>,
    algorithm: KeyAlgorithm,
) -> Result<CsrOutput, String> {
    let key_path = dir
        .join("keypair")
        .join(format!("{}.key.pem", algorithm.label()));
    let key = load_key(&key_path).map_err(|error| {
        format!(
            "{error}; run `hvolt sign --generate keypair --generate-alg {}` first",
            algorithm.label()
        )
    })?;
    let subject = subject.unwrap_or(DEFAULT_CERT_SUBJECT);
    let request = generate_csr(&key, subject)?;
    let path = dir
        .join("keypair")
        .join(format!("{}.csr.pem", algorithm.label()));
    write_file(&path, request.pem.as_bytes())?;
    Ok(CsrOutput {
        algorithm,
        subject: subject.to_string(),
        path,
        verification: request.verification,
    })
}

/// Write the CA recipe: `<dir>/ca/` with root, intermediate, the chain and `ca.json`.
pub(crate) fn ca(
    dir: &Path,
    subject: Option<&str>,
    algorithm: KeyAlgorithm,
    days: u32,
) -> Result<CaOutput, String> {
    let subject = subject.unwrap_or(DEFAULT_CA_SUBJECT);
    let material = CaMaterial::generate(subject, algorithm, days)?;
    let paths = material.save(dir)?;
    let root = cert_facts::facts_from_der(&material.root_cert_der, cert_facts::now_seconds())?;
    let intermediate =
        cert_facts::facts_from_der(&material.intermediate_cert_der, cert_facts::now_seconds())?;
    Ok(CaOutput {
        algorithm,
        paths,
        root,
        intermediate,
    })
}

/// Write a leaf recipe, issuing from the CA `ca` wrote.
pub(crate) fn issue(
    dir: &Path,
    kind: CertKind,
    subject: Option<&str>,
    leaf_algorithm: KeyAlgorithm,
    days: u32,
) -> Result<IssuedOutput, String> {
    let ca = CaMaterial::load(dir)?;
    let subject = subject.unwrap_or(DEFAULT_CERT_SUBJECT);
    let issued = ca.issue(kind, subject, leaf_algorithm, days)?;
    let cert_dir = dir.join("certs");
    let stem = format!("{}-{}", kind.file_stem(), leaf_algorithm.label());
    let key_path = cert_dir.join(format!("{stem}.key.pem"));
    let cert_path = cert_dir.join(format!("{stem}.cert.pem"));
    let chain_path = cert_dir.join(format!("{stem}.chain.pem"));
    write_private(&key_path, issued.key.private_pem().as_bytes())?;
    write_file(&cert_path, issued.cert_pem.as_bytes())?;
    write_file(&chain_path, issued.chain_pem.as_bytes())?;
    Ok(IssuedOutput {
        kind,
        algorithm: leaf_algorithm,
        key_path,
        cert_path,
        chain_path,
        facts: issued.facts,
        chain_facts: issued.chain_facts,
    })
}

// ── certificate building blocks ───────────────────────────────────────────────

/// A subject public key whose private half lives in the `rsa` crate: rcgen can certify it but
/// cannot sign with it, which is exactly what an RSA leaf needs.
struct RsaSubjectKey {
    raw: Vec<u8>,
}

impl RsaSubjectKey {
    fn from_spki(spki_der: &[u8]) -> Result<Self, String> {
        let spki = SubjectPublicKeyInfoOwned::from_der(spki_der)
            .map_err(|error| format!("decode RSA subject public key: {error}"))?;
        if spki.algorithm.oid.to_string() != RSA_ENCRYPTION {
            return Err(format!(
                "subject public key algorithm is {}, not rsaEncryption",
                spki.algorithm.oid
            ));
        }
        Ok(Self {
            raw: spki.subject_public_key.raw_bytes().to_vec(),
        })
    }
}

impl PublicKeyData for RsaSubjectKey {
    fn der_bytes(&self) -> &[u8] {
        &self.raw
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &PKCS_RSA_SHA256
    }
}

/// The parameters shared by both CA levels.
fn ca_params(
    subject: &str,
    intermediate: bool,
    not_before_day: i64,
    days: u32,
) -> Result<CertificateParams, String> {
    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|error| format!("certificate params: {error}"))?;
    params.distinguished_name = distinguished_name(subject)?;
    params.is_ca = IsCa::Ca(if intermediate {
        BasicConstraints::Constrained(0)
    } else {
        BasicConstraints::Unconstrained
    });
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params.use_authority_key_identifier_extension = true;
    set_validity(&mut params, not_before_day, days);
    Ok(params)
}

/// Parse `CN=…,O=…,OU=…,C=…,L=…,ST=…` into an rcgen distinguished name.
fn distinguished_name(text: &str) -> Result<DistinguishedName, String> {
    let mut name = DistinguishedName::new();
    let mut entries = 0usize;
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (key, value) = part
            .split_once('=')
            .ok_or_else(|| format!("subject '{text}': expected KEY=VALUE, got '{part}'"))?;
        let tag = match key.trim().to_ascii_uppercase().as_str() {
            "CN" => DnType::CommonName,
            "O" => DnType::OrganizationName,
            "OU" => DnType::OrganizationalUnitName,
            "C" => DnType::CountryName,
            "L" => DnType::LocalityName,
            "ST" | "S" => DnType::StateOrProvinceName,
            other => {
                return Err(format!(
                    "subject '{text}': unsupported attribute '{other}' (CN/O/OU/C/L/ST)"
                ))
            }
        };
        name.push(tag, value.trim());
        entries += 1;
    }
    if entries == 0 {
        return Err(format!("subject '{text}': no attributes"));
    }
    Ok(name)
}

/// Append ` Intermediate` to the root's common name, keeping the rest of the DN.
fn intermediate_subject(root: &str) -> String {
    let mut parts = Vec::new();
    for part in root.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once('=') {
            Some((key, value)) if key.trim().eq_ignore_ascii_case("cn") => {
                parts.push(format!("CN={} Intermediate", value.trim()));
            }
            _ => parts.push(part.to_string()),
        }
    }
    if parts.is_empty() {
        root.to_string()
    } else {
        parts.join(",")
    }
}

fn set_validity(params: &mut CertificateParams, not_before_day: i64, days: u32) {
    let (year, month, day) = days_to_civil(not_before_day);
    params.not_before = date_time_ymd(year, month, day);
    let (year, month, day) = days_to_civil(not_before_day + i64::from(days));
    params.not_after = date_time_ymd(year, month, day);
}

/// Days since the Unix epoch, UTC.
fn now_days() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64 / 86_400)
        .unwrap_or(0)
}

/// Howard Hinnant's civil-from-days conversion.
fn days_to_civil(days: i64) -> (i32, u8, u8) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u8;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u8;
    let year = if month <= 2 { year + 1 } else { year } as i32;
    (year, month, day)
}

// ── small IO / encoding helpers ───────────────────────────────────────────────

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|error| format!("write {}: {error}", path.display()))
}

/// Private keys are written `0600`.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_file(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path, permissions)
            .map_err(|error| format!("chmod {}: {error}", path.display()))?;
    }
    Ok(())
}

fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("read {}: {error}", path.display()))
}

fn load_ec_key(path: &Path) -> Result<KeyPair, String> {
    let pem = read_text(path)?;
    KeyPair::from_pem(&pem)
        .map_err(|error| format!("{}: not an EC private key ({error})", path.display()))
}

/// PEM-encode DER under `label`, 64 base64 characters per line.
pub(crate) fn pem_encode(label: &str, der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::with_capacity(body.len() + label.len() * 2 + 64);
    out.push_str("-----BEGIN ");
    out.push_str(label);
    out.push_str("-----\n");
    for chunk in body.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 output is ASCII"));
        out.push('\n');
    }
    out.push_str("-----END ");
    out.push_str(label);
    out.push_str("-----\n");
    out
}

/// Decode the first PEM block of `text` (the certificates we read back are single-block files).
fn pem_to_der(text: &str) -> Result<Vec<u8>, String> {
    let body: String = text
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(|error| format!("decode PEM: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hvolt-generate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    #[test]
    fn rsa_keypair_has_the_requested_modulus() {
        for (algorithm, bits) in [
            (KeyAlgorithm::Rsa2048, 2048u32),
            (KeyAlgorithm::Rsa3072, 3072),
        ] {
            let key = generate_key(algorithm).expect("generate RSA key");
            let parsed = rsa::RsaPrivateKey::from_pkcs8_der(&key.private_der)
                .expect("the written key is PKCS#8");
            assert_eq!(parsed.n().bits() as u32, bits);
            assert!(key.private_pem().contains("BEGIN PRIVATE KEY"));
            assert!(key.public_pem().contains("BEGIN PUBLIC KEY"));
        }
    }

    #[test]
    fn ec_keypair_uses_the_requested_curve() {
        for (algorithm, point_len) in [(KeyAlgorithm::EcP256, 65usize), (KeyAlgorithm::EcP384, 97)]
        {
            let key = generate_key(algorithm).expect("generate EC key");
            let spki = SubjectPublicKeyInfoOwned::from_der(&key.public_spki_der)
                .expect("the written public key is SubjectPublicKeyInfo");
            assert_eq!(
                spki.subject_public_key.raw_bytes().len(),
                point_len,
                "{} uncompressed point length",
                algorithm.label()
            );
            let algorithm_oid = spki.algorithm.oid.to_string();
            assert_eq!(algorithm_oid, "1.2.840.10045.2.1", "ecPublicKey");
        }
    }

    #[test]
    fn rsa_csr_self_verifies() {
        let key = generate_key(KeyAlgorithm::Rsa2048).expect("generate key");
        let request = generate_csr(&key, "CN=csr-test,O=HVolt,C=CN").expect("build CSR");
        assert_eq!(request.verification.algorithm, "SHA256withRSA");
        assert!(request.verification.verified);
        let der = pem_to_der(&request.pem).expect("CSR PEM decodes");
        let parsed = CertReq::from_der(&der).expect("CSR parses");
        assert_eq!(parsed.info.version, Version::V1);
        assert!(request.pem.contains("BEGIN CERTIFICATE REQUEST"));
        assert!(request.pem.contains("END CERTIFICATE REQUEST"));
    }

    #[test]
    fn p256_csr_self_verifies() {
        let key = generate_key(KeyAlgorithm::EcP256).expect("generate key");
        let request = generate_csr(&key, "CN=ec-csr,O=HVolt,C=CN").expect("build CSR");
        assert_eq!(request.verification.algorithm, "SHA256withECDSA");
        assert!(request.verification.verified);
    }

    #[test]
    fn p384_csr_parses_but_is_not_verified_here() {
        let key = generate_key(KeyAlgorithm::EcP384).expect("generate key");
        let request = generate_csr(&key, "CN=p384-csr,O=HVolt,C=CN").expect("build CSR");
        assert_eq!(request.verification.algorithm, "SHA384withECDSA");
        // p384 is not a direct dependency, so the self-signature is left to openssl in the
        // report's reading; parsing still proves the DER is a well-formed PKCS#10 request.
        assert!(!request.verification.verified);
    }

    #[test]
    fn ca_generates_a_linked_two_level_chain() {
        let ca = CaMaterial::generate("CN=test root,O=HVolt,C=CN", KeyAlgorithm::EcP256, 30)
            .expect("generate CA");
        let root = cert_facts::facts_from_der(&ca.root_cert_der, cert_facts::now_seconds())
            .expect("root facts");
        let intermediate =
            cert_facts::facts_from_der(&ca.intermediate_cert_der, cert_facts::now_seconds())
                .expect("intermediate facts");
        assert!(root.self_signed);
        assert!(root.basic_constraints.expect("root is a CA").ca);
        assert_eq!(
            root.basic_constraints.expect("root constraints").path_len,
            None
        );
        assert_eq!(intermediate.issuer, root.subject);
        assert_eq!(
            intermediate
                .basic_constraints
                .expect("intermediate is a CA")
                .path_len,
            Some(0)
        );
        assert!(!intermediate.self_signed);
    }

    #[test]
    fn ca_round_trips_through_disk_and_issues_a_leaf() {
        let dir = scratch("ca-round-trip");
        let generated = ca(&dir, None, KeyAlgorithm::EcP256, 30).expect("write the CA recipe");
        assert!(generated.paths.root_cert.is_file());
        assert!(generated.paths.chain.is_file());

        let loaded = CaMaterial::load(&dir).expect("reload the CA");
        let issued = loaded
            .issue(
                CertKind::App,
                "CN=test app,O=HVolt,C=CN",
                KeyAlgorithm::EcP256,
                30,
            )
            .expect("issue a leaf");
        assert_eq!(issued.facts.issuer, issued.chain_facts[1].subject);
        assert_eq!(issued.facts.allows_code_signing(), Some(true));
        assert_eq!(issued.facts.is_ca(), Some(false));
        assert_eq!(issued.chain_facts.len(), 3);
        assert_eq!(issued.chain_facts[0].issuer, issued.chain_facts[1].subject);
        assert_eq!(issued.chain_facts[1].issuer, issued.chain_facts[2].subject);
        assert!(issued.chain_facts[2].self_signed);

        std::fs::remove_dir_all(&dir).expect("clean scratch");
    }

    #[test]
    fn rsa_subject_is_certified_by_the_ec_ca() {
        let ca = CaMaterial::generate("CN=rsa-subject-root,O=HVolt,C=CN", KeyAlgorithm::EcP256, 30)
            .expect("generate CA");
        let issued = ca
            .issue(
                CertKind::Custom,
                "CN=rsa subject,O=HVolt,C=CN",
                KeyAlgorithm::Rsa2048,
                30,
            )
            .expect("issue an RSA-subject certificate");
        let chain =
            cert_facts::chain_from_bytes(issued.chain_pem.as_bytes()).expect("chain decodes");
        let certificate = x509_cert::Certificate::from_der(&chain[0]).expect("certificate parses");
        assert_eq!(
            certificate
                .tbs_certificate
                .subject_public_key_info
                .algorithm
                .oid
                .to_string(),
            RSA_ENCRYPTION
        );
        // The issuer signature is EC even though the subject key is RSA.
        assert_eq!(
            certificate.signature_algorithm.oid.to_string(),
            ECDSA_WITH_SHA256
        );
        assert_eq!(issued.facts.allows_code_signing(), Some(true));
    }

    #[test]
    fn keypair_and_csr_recipes_write_files() {
        let dir = scratch("keypair-csr");
        let keypair_output = keypair(&dir, KeyAlgorithm::EcP256).expect("write keypair");
        assert!(keypair_output.key_path.is_file());
        assert!(keypair_output.public_path.is_file());
        assert_eq!(keypair_output.spki_sha256.len(), 64);
        if cfg!(unix) {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&keypair_output.key_path)
                .expect("private key metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let csr_output =
            csr(&dir, Some("CN=disk-csr,O=HVolt,C=CN"), KeyAlgorithm::EcP256).expect("write CSR");
        assert!(csr_output.path.is_file());
        assert!(csr_output.verification.verified);
        std::fs::remove_dir_all(&dir).expect("clean scratch");
    }

    #[test]
    fn issue_recipe_reads_the_stored_ca() {
        let dir = scratch("issue-recipe");
        ca(
            &dir,
            Some("CN=recipe root,O=HVolt,C=CN"),
            KeyAlgorithm::EcP256,
            30,
        )
        .expect("write CA");
        let issued = issue(
            &dir,
            CertKind::Profile,
            Some("CN=recipe profile,O=HVolt,C=CN"),
            KeyAlgorithm::EcP256,
            30,
        )
        .expect("write leaf");
        assert!(issued.key_path.is_file());
        assert!(issued.cert_path.is_file());
        assert!(issued.chain_path.is_file());
        assert_eq!(issued.chain_facts.len(), 3);
        assert_eq!(
            issued.facts.ext_key_usage.as_deref(),
            Some(&["codeSignature".to_string()][..])
        );
        std::fs::remove_dir_all(&dir).expect("clean scratch");
    }

    #[test]
    fn intermediate_subject_appends_to_the_common_name() {
        assert_eq!(
            intermediate_subject("CN=Root,O=HVolt,C=CN"),
            "CN=Root Intermediate,O=HVolt,C=CN"
        );
        assert_eq!(intermediate_subject("O=HVolt,C=CN"), "O=HVolt,C=CN");
    }

    #[test]
    fn distinguished_name_rejects_unknown_attributes() {
        assert!(distinguished_name("CN=ok,O=HVolt,C=CN").is_ok());
        let error = distinguished_name("XX=nope").expect_err("unknown attribute is rejected");
        assert!(error.contains("unsupported attribute"));
        let error = distinguished_name("not-a-pair").expect_err("missing '=' is rejected");
        assert!(error.contains("expected KEY=VALUE"));
    }

    #[test]
    fn pem_round_trips() {
        let der = vec![0x30, 0x03, 0x02, 0x01, 0x00];
        let pem = pem_encode("TEST BLOCK", &der);
        assert!(pem.starts_with("-----BEGIN TEST BLOCK-----"));
        assert_eq!(pem_to_der(&pem).expect("decode"), der);
    }

    #[test]
    fn days_to_civil_matches_known_dates() {
        assert_eq!(days_to_civil(0), (1970, 1, 1));
        assert_eq!(days_to_civil(19_723), (2024, 1, 1));
        assert_eq!(days_to_civil(20_453), (2025, 12, 31));
    }
}
