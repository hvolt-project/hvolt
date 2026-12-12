//! `device keygen FILE`: mint the RSA host key pair hdc keeps (`FILE` + `FILE.pub`).
//!
//! hdc's own `keygen` writes the private key and its public half next to each other
//! (`hdc.md`: "生成一个新的密钥对，并将私钥和公钥分别保存到FILE和FILE.pub"). hvolt already
//! mints the same RSA-3072 pair on first connect (`hdc_proto::HostIdentity::generate_in`,
//! which quotes `auth.cpp` and `daemon.cpp: AlreadyInKnownHosts`); this leaf exposes that
//! ability as an explicit command instead of a side effect of connecting.
//!
//! The public PEM is padded to `KNOWN_HOST_KEY_LEN = 625` bytes for the same reason the
//! automatic pair is: the daemon's known-host table compares against that length, and a shorter
//! encoding re-prompts on every connection. The private half is written 0600; an existing file
//! is never silently replaced (`--force` is required), because overwriting a paired identity
//! would strand every device that remembers the old key.

use std::path::{Path, PathBuf};

/// Length the daemon accepts as a known host key (`hdc_proto::KNOWN_HOST_KEY_LEN`).
pub(crate) const KEYGEN_BITS: usize = 3072;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeyPairReport {
    pub path: String,
    pub public_path: String,
    pub algorithm: String,
    pub bits: usize,
    pub private_bytes: u64,
    pub public_bytes: u64,
    pub public_pem_len: usize,
}

#[derive(Debug)]
pub(crate) enum KeygenError {
    Usage(String),
    Io(String),
    Crypto(String),
}

impl std::fmt::Display for KeygenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeygenError::Usage(text) | KeygenError::Io(text) | KeygenError::Crypto(text) => {
                f.write_str(text)
            }
        }
    }
}

/// Generate `file` and `file.pub`. `force` allows replacing both existing files.
pub(crate) fn generate(file: &Path, force: bool) -> Result<KeyPairReport, KeygenError> {
    if file.as_os_str().is_empty() {
        return Err(KeygenError::Usage("FILE must not be empty".to_string()));
    }
    if file.is_dir() {
        return Err(KeygenError::Usage(format!(
            "{} is a directory; FILE must name the private key file",
            file.display()
        )));
    }
    let public = public_path(file);
    for target in [file, public.as_path()] {
        if target.exists() && !force {
            return Err(KeygenError::Usage(format!(
                "{} already exists; pass --force to replace the pair",
                target.display()
            )));
        }
    }
    let (private_pem, public_pem) = mint()?;
    if let Some(parent) = file.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                KeygenError::Io(format!("create {}: {error}", parent.display()))
            })?;
        }
    }
    write_private(file, &private_pem)?;
    std::fs::write(&public, &public_pem)
        .map_err(|error| KeygenError::Io(format!("write {}: {error}", public.display())))?;
    Ok(KeyPairReport {
        path: file.display().to_string(),
        public_path: public.display().to_string(),
        algorithm: "RSA".to_string(),
        bits: KEYGEN_BITS,
        private_bytes: private_pem.len() as u64,
        public_bytes: public_pem.len() as u64,
        public_pem_len: public_pem.len(),
    })
}

/// `FILE.pub` beside `FILE` (hdc's naming).
pub(crate) fn public_path(file: &Path) -> PathBuf {
    let mut name = file
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".pub");
    match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

fn mint() -> Result<(String, String), KeygenError> {
    use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
    let mut rng = rand::thread_rng();
    let private_key = rsa::RsaPrivateKey::new(&mut rng, KEYGEN_BITS)
        .map_err(|error| KeygenError::Crypto(format!("generate RSA-{KEYGEN_BITS}: {error}")))?;
    let private_pem = private_key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|error| KeygenError::Crypto(format!("encode private key: {error}")))?
        .to_string();
    let mut public_pem = private_key
        .to_public_key()
        .to_public_key_pem(LineEnding::LF)
        .map_err(|error| KeygenError::Crypto(format!("encode public key: {error}")))?;
    // Same reason as `hdc_proto::generate_in`: `AlreadyInKnownHosts` compares 625 bytes.
    while public_pem.len() < crate::device::hdc_proto::KNOWN_HOST_KEY_LEN {
        public_pem.push('\n');
    }
    if public_pem.len() != crate::device::hdc_proto::KNOWN_HOST_KEY_LEN {
        return Err(KeygenError::Crypto(format!(
            "public PEM is {} bytes, the daemon expects {}",
            public_pem.len(),
            crate::device::hdc_proto::KNOWN_HOST_KEY_LEN
        )));
    }
    Ok((private_pem, public_pem))
}

/// Private keys are 0600 where the platform supports it.
fn write_private(path: &Path, pem: &str) -> Result<(), KeygenError> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| KeygenError::Io(format!("create {}: {error}", path.display())))?;
    file.write_all(pem.as_bytes())
        .map_err(|error| KeygenError::Io(format!("write {}: {error}", path.display())))?;
    file.flush()
        .map_err(|error| KeygenError::Io(format!("flush {}: {error}", path.display())))?;
    Ok(())
}

/// The `device.keygen.data` payload.
pub(crate) fn data(report: &KeyPairReport) -> serde_json::Value {
    serde_json::json!({
        "schema": "hvolt.keygen/v1",
        "path": report.path,
        "public_path": report.public_path,
        "algorithm": report.algorithm,
        "bits": report.bits,
        "private_bytes": report.private_bytes,
        "public_bytes": report.public_bytes,
        "public_pem_len": report.public_pem_len,
    })
}
