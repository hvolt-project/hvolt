// ELF code signing: write the trailing `elf sign block` in process, then read it back.
//
// `sign-app -inForm elf` writes the signature an ELF carries in its `elf sign block` trailer, and
// `verify-app -inForm elf` reads it. `hapsigner` implements both through
// `HapSigner::sign_application(InputFormat::Elf)` and
// `ApplicationVerifier::verify(InputFormat::Elf)` (including the fs-verity code-signature check
// behind it), so neither side spawns the SDK tools. This module adds only the gate `hapsigner`
// does not perform itself — the ELF magic — writes the result atomically, and projects the
// answer from the verifier into the handful of facts a caller reports.

use std::path::Path;

use hapsigner::{ApplicationVerifier, HapSigner, InputFormat, SignOptions, SigningMaterial};

/// The four bytes every ELF image starts with.
const ELF_MAGIC: &[u8; 4] = b"\x7fELF";

/// What the trailing sign block of a signed ELF proves, as `verify-app -inForm elf` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ElfSignatureInfo {
    /// True when the sign block verified; `inspect_elf_signature` never returns `Ok` otherwise.
    pub signed: bool,
    /// Input form `hapsigner` verified (`Elf`).
    pub format: String,
    /// CMS signature algorithm from the verified profile, in Hvigor spelling.
    pub algorithm: Option<String>,
    /// Number of certificates in the verified profile chain.
    pub certificate_count: usize,
    /// Whether the signed area carries a provisioning profile (block type 2).
    pub has_profile: bool,
    /// Signing-block version, absent for ELF (`verify-app` reports it for ZIP only).
    pub signing_block_version: Option<u32>,
    /// Number of optional property blocks the verifier returned (always zero for ELF).
    pub property_count: usize,
}

/// Verify `bytes` as a signed ELF and report what the sign block carries.
///
/// Fails loudly (never panics) for a non-ELF image, an unsigned or truncated image, and
/// a tampered image whose fs-verity digest no longer matches the one that was signed.
pub(crate) fn inspect_elf_signature(bytes: &[u8]) -> Result<ElfSignatureInfo, String> {
    if !bytes.starts_with(ELF_MAGIC) {
        return Err(non_elf(bytes));
    }
    let verification = ApplicationVerifier::new(bytes)
        .verify(InputFormat::Elf)
        .map_err(describe_verification_error)?;
    Ok(ElfSignatureInfo {
        signed: true,
        format: format!("{:?}", verification.format),
        algorithm: verification
            .algorithm
            .map(|algorithm| algorithm.hvigor_name().to_owned()),
        certificate_count: verification.certificates.len(),
        has_profile: verification.profile.is_some(),
        signing_block_version: verification.signing_block_version,
        property_count: verification.properties.len(),
    })
}

/// Sign one ELF image in process and read the bytes just written back through the verifier.
///
/// The material comes from the caller (`[app.signing]` or explicit files, loaded by
/// `native_sign`); this function never discovers a profile or invents one. A write that does not
/// verify is a signing failure, not a success payload.
pub(crate) fn sign_elf_bytes(
    material: SigningMaterial,
    unsigned: &[u8],
) -> Result<(Vec<u8>, ElfSignatureInfo), String> {
    if !unsigned.starts_with(ELF_MAGIC) {
        return Err(non_elf(unsigned));
    }
    let signed = HapSigner::new(material, SignOptions::default())
        .sign_application(unsigned, InputFormat::Elf)
        .map_err(|error| format!("sign ELF: {error}"))?;
    let info = inspect_elf_signature(&signed)?;
    Ok((signed, info))
}

/// SHA-256 of `bytes`, lower-case hex (the digest shape result artifacts carry).
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Write `bytes` to `path` atomically: hidden sibling, fsync, rename.
///
/// A failed write removes its partial file, so a reader never sees a half-signed ELF: the
/// destination is either the old file or the complete new one.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("create {}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("no file name: {}", path.display()))?;
    let part = parent.join(format!(
        ".{}.{}.part",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&part)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&part, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.map_err(|error| format!("write {}: {error}", path.display()))
}

/// The one "this is not an ELF image" message, shared by signing and verification.
fn non_elf(bytes: &[u8]) -> String {
    format!(
        "not an ELF image: expected magic \\x7fELF, found {:02x?}",
        &bytes[..bytes.len().min(ELF_MAGIC.len())]
    )
}

/// Translate the verifier failures into the cases callers distinguish.
fn describe_verification_error(error: hapsigner::SignError) -> String {
    let detail = error.to_string();
    if detail.contains("ELF sign head is truncated") {
        return "ELF image is truncated: shorter than the 32-byte elf sign head".to_owned();
    }
    if detail.contains("ELF sign head magic or version is invalid") {
        return "ELF image is not signed (or its elf sign head is truncated)".to_owned();
    }
    format!("ELF signature verification failed: {detail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use hapsigner::{
        HapSigner, ProfileSigner, SignOptions, SigningAlgorithm, SigningKey, SigningMaterial,
    };

    const UNSIGNED_ELF: &[u8] =
        b"\x7fELF\x02\x01\x01\0hvolt elf fixture padded to thirty-two bytes";

    struct TestIdentity {
        key_der: Vec<u8>,
        key_pem: String,
        cert_der: Vec<u8>,
        cert_pem: String,
    }

    fn test_identity(name: &str) -> TestIdentity {
        let certified = rcgen::generate_simple_self_signed(vec![name.to_owned()])
            .expect("generate test identity");
        TestIdentity {
            key_der: certified.signing_key.serialize_der(),
            key_pem: certified.signing_key.serialize_pem(),
            cert_der: certified.cert.der().to_vec(),
            cert_pem: certified.cert.pem(),
        }
    }

    fn profileless_material(identity: &TestIdentity) -> SigningMaterial {
        let key =
            SigningKey::from_pem(&identity.key_pem, &identity.cert_pem).expect("load test key");
        SigningMaterial::without_profile(key, SigningAlgorithm::EcdsaSha256)
    }

    fn profile_material() -> SigningMaterial {
        let app = test_identity("hvolt elf app");
        let profile_signer = test_identity("hvolt elf profile");
        let profile = serde_json::json!({
            "type": "debug",
            "bundle-info": {
                "bundle-name": "com.example.hvolt.elf",
                "development-certificate": app.cert_pem.clone(),
            }
        });
        let profile_key = SigningKey::from_pem(&profile_signer.key_pem, &profile_signer.cert_pem)
            .expect("load profile key");
        let signed_profile = ProfileSigner::new(profile_key, SigningAlgorithm::EcdsaSha256)
            .sign(profile.to_string().as_bytes())
            .expect("sign test profile");
        SigningMaterial::from_der(
            app.key_der,
            vec![app.cert_der],
            signed_profile,
            SigningAlgorithm::EcdsaSha256,
        )
        .expect("build profile material")
    }

    fn sign_elf(material: SigningMaterial) -> Vec<u8> {
        HapSigner::new(material, SignOptions::default())
            .sign_application(UNSIGNED_ELF, InputFormat::Elf)
            .expect("sign test ELF")
    }

    /// A per-test directory under the build target, never `/tmp`.
    fn scratch(name: &str) -> std::path::PathBuf {
        let root = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().expect("cwd").join("target"));
        let dir = root
            .join("sig05-sign-tests")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    #[test]
    fn signed_profileless_elf_reports_its_signature() {
        let signed = sign_elf(profileless_material(&test_identity("hvolt elf app")));
        assert!(signed.len() > UNSIGNED_ELF.len());

        let info = inspect_elf_signature(&signed).expect("inspect signed ELF");
        assert!(info.signed);
        assert_eq!(info.format, "Elf");
        // The verifier reads the algorithm from the profile block; a profileless ELF has none.
        assert_eq!(info.algorithm, None);
        assert_eq!(info.certificate_count, 0);
        assert!(!info.has_profile);
        assert_eq!(info.signing_block_version, None);
        assert_eq!(info.property_count, 0);
    }

    #[test]
    fn signed_elf_reports_an_embedded_profile() {
        let signed = sign_elf(profile_material());

        let info = inspect_elf_signature(&signed).expect("inspect profile-signed ELF");
        assert!(info.signed);
        assert!(info.has_profile);
        assert_eq!(info.certificate_count, 1);
        assert_eq!(info.algorithm.as_deref(), Some("SHA256withECDSA"));
    }

    #[test]
    fn unsigned_elf_is_rejected() {
        let error = inspect_elf_signature(UNSIGNED_ELF).expect_err("unsigned ELF must fail");
        assert!(error.contains("not signed"), "{error}");
    }

    #[test]
    fn truncated_signed_elf_is_rejected() {
        let signed = sign_elf(profileless_material(&test_identity("hvolt elf app")));
        let truncated = &signed[..signed.len() / 2];

        let error = inspect_elf_signature(truncated).expect_err("truncated ELF must fail");
        assert!(
            error.contains("truncated") || error.contains("not signed"),
            "{error}"
        );
    }

    #[test]
    fn tampered_signed_elf_is_rejected() {
        let mut signed = sign_elf(profileless_material(&test_identity("hvolt elf app")));
        signed[5] ^= 0xff; // EI_DATA inside the area the fs-verity digest covers.

        let error = inspect_elf_signature(&signed).expect_err("tampered ELF must fail");
        assert!(error.contains("verification failed"), "{error}");
    }

    #[test]
    fn non_elf_input_is_rejected() {
        let error = inspect_elf_signature(b"PK\x03\x04not-an-elf").expect_err("ZIP must fail");
        assert!(error.contains("not an ELF image"), "{error}");

        let error = inspect_elf_signature(&[]).expect_err("empty input must fail");
        assert!(error.contains("not an ELF image"), "{error}");
    }

    #[test]
    fn signing_round_trips_through_the_shared_verifier() {
        let material = profileless_material(&test_identity("hvolt elf app"));
        let (signed, info) = sign_elf_bytes(material, UNSIGNED_ELF).expect("sign ELF");

        assert_eq!(
            info,
            inspect_elf_signature(&signed).expect("inspect signed ELF")
        );
        assert!(info.signed);
        assert_eq!(info.format, "Elf");
        assert!(signed.len() > UNSIGNED_ELF.len());
    }

    #[test]
    fn signing_rejects_non_elf_before_material_is_used() {
        let material = profileless_material(&test_identity("hvolt elf app"));
        let error = sign_elf_bytes(material, b"PK\x03\x04not-an-elf").unwrap_err();
        assert!(error.contains("not an ELF image"), "{error}");
    }

    #[test]
    fn signing_tamper_is_rejected_after_writing() {
        let material = profileless_material(&test_identity("hvolt elf app"));
        let (mut signed, _) = sign_elf_bytes(material, UNSIGNED_ELF).expect("sign ELF");
        signed[5] ^= 0xff;

        let error = inspect_elf_signature(&signed).expect_err("tampered output must fail");
        assert!(error.contains("verification failed"), "{error}");
    }

    #[test]
    fn atomic_write_replaces_the_destination_and_leaves_no_partial_file() {
        let dir = scratch("atomic-replace");
        let path = dir.join("libentry.so");
        std::fs::write(&path, b"old").expect("seed destination");

        write_atomic(&path, b"new").expect("atomic write");

        assert_eq!(std::fs::read(&path).expect("read back"), b"new");
        let partials: Vec<String> = std::fs::read_dir(&dir)
            .expect("list dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".part"))
            .collect();
        assert!(partials.is_empty(), "partial files left: {partials:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_creates_a_missing_output_directory() {
        let dir = scratch("atomic-mkdir");
        let path = dir.join("nested").join("libentry-signed.so");

        write_atomic(&path, b"signed").expect("atomic write");

        assert_eq!(std::fs::read(&path).expect("read back"), b"signed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
