//! `keygen` tests: FILE + FILE.pub, RSA-3072, 0600, and no silent overwrite.

use super::keygen::{self, KeygenError};

fn scratch_dir(label: &str) -> std::path::PathBuf {
    let base = std::env::var("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("hvolt-keygen-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

#[test]
fn keygen_writes_the_private_key_and_the_625_byte_public_half() {
    let dir = scratch_dir("pair");
    let file = dir.join("key");
    let report = keygen::generate(&file, false).expect("keygen");
    assert_eq!(report.bits, 3072);
    assert_eq!(report.public_pem_len, 625);
    let private = std::fs::read_to_string(&file).expect("private");
    assert!(private.contains("BEGIN PRIVATE KEY"));
    let public = std::fs::read_to_string(keygen::public_path(&file)).expect("public");
    assert!(public.starts_with("-----BEGIN PUBLIC KEY-----"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "private key mode");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_existing_pair_is_never_silently_replaced() {
    let dir = scratch_dir("overwrite");
    let file = dir.join("key");
    keygen::generate(&file, false).expect("first keygen");
    match keygen::generate(&file, false) {
        Err(KeygenError::Usage(text)) => assert!(text.contains("--force"), "{text}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    // `--force` is the deliberate replacement path.
    keygen::generate(&file, true).expect("forced keygen");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_directory_target_is_refused_before_anything_is_written() {
    let dir = scratch_dir("dirtarget");
    assert!(matches!(
        keygen::generate(&dir, false),
        Err(KeygenError::Usage(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}
